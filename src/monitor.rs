use crate::{
    alerts::{Snapshot, quota_message},
    bark::Config,
};
use gateway_plugin_sdk::{
    ErrorCode, PluginFault,
    call::{
        data::QuotaFactsQuery,
        host::{
            self, AuthListRequest, AuthListResult, AuthRuntimeAccount, StateGetResult,
            StatePutResult,
        },
    },
    client::{HostClient, SessionError},
};
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};

fn invalid() -> PluginFault {
    PluginFault::new(ErrorCode::Fault, "宿主返回的账号或插件状态无效")
}

pub async fn scan(
    host: &HostClient,
    config: &Config,
    cursor: &mut Option<String>,
) -> Result<(), PluginFault> {
    if !config.account_alerts && !config.quota_alerts {
        return Ok(());
    }
    let query = AuthListRequest {
        provider_id: None,
        cursor: cursor.clone(),
        limit: 25,
    };
    let reply = host
        .call(
            host::AUTH_LIST,
            json!({}),
            serde_json::to_vec(&query).map_err(|_| invalid())?,
        )
        .await
        .map_err(SessionError::into_plugin_fault)?;
    if reply.result != json!({}) {
        return Err(invalid());
    }
    let page: AuthListResult = serde_json::from_slice(&reply.payload).map_err(|_| invalid())?;
    let mut first_error = None;
    for account in page.accounts {
        // 维护预算耗尽时，下轮从后续账号继续，慢账号不会饿死整个列表。
        *cursor = Some(account.account_id.clone());
        if let Err(error) = inspect(host, config, &account).await {
            first_error.get_or_insert(error);
        }
    }
    *cursor = page.next_cursor;
    first_error.map_or(Ok(()), Err)
}

async fn inspect(
    host: &HostClient,
    config: &Config,
    account: &AuthRuntimeAccount,
) -> Result<(), PluginFault> {
    let key = &account.account_id;
    let reply = host
        .call(
            host::STATE_GET,
            json!({"namespace":"alerts", "key": key}),
            vec![],
        )
        .await
        .map_err(SessionError::into_plugin_fault)?;
    let stored: StateGetResult = serde_json::from_value(reply.result).map_err(|_| invalid())?;
    let version = stored.record.as_ref().map(|r| r.version);
    let previous: Snapshot = match stored.record {
        Some(record) => serde_json::from_value(record.value).map_err(|_| invalid())?,
        None => Snapshot::default(),
    };
    let mut state = previous.clone();
    let mut saved = Checkpoint {
        host,
        key,
        version,
        value: previous,
    };
    let name = if account.name.trim().is_empty() {
        key
    } else {
        &account.name
    };
    let render = |content: &str| config.template.render(name, content, &account.provider_id);

    if config.account_alerts {
        if let Some(message) = state.account(account) {
            config.send(host, &render(message)).await?;
        }
        saved.save(&state).await?;
    }
    if !config.quota_alerts || !account.enabled {
        return Ok(());
    }
    let quota = host
        .quota_details(QuotaFactsQuery {
            account_id: key.clone(),
        })
        .await?;
    if quota.account_id != *key {
        return Err(invalid());
    }
    let Some(observed) = quota.observed_at_ms else {
        return Ok(());
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid())?;
    let now = i64::try_from(now.as_millis()).map_err(|_| invalid())?;
    for fact in quota.windows {
        let mut window = state.windows.get(&fact.key).cloned().unwrap_or_default();
        let Some(used) = window.observe(&fact, observed, now) else {
            continue;
        };
        for &level in config.thresholds.for_window(fact.window_seconds) {
            if used >= f64::from(level) && window.notified.insert(level) {
                let content = quota_message(&fact, used, level);
                config.send(host, &render(&content)).await?;
                // 逐条确认。下一条推送失败时，本条已送达的档位仍能去重。
                state.windows.insert(fact.key.clone(), window.clone());
                saved.save(&state).await?;
            }
        }
        state.windows.insert(fact.key, window);
    }
    saved.save(&state).await
}

struct Checkpoint<'a> {
    host: &'a HostClient,
    key: &'a str,
    version: Option<u64>,
    value: Snapshot,
}

impl Checkpoint<'_> {
    async fn save(&mut self, state: &Snapshot) -> Result<(), PluginFault> {
        if *state == self.value {
            return Ok(());
        }
        let params = json!({"namespace": "alerts", "key": self.key, "expected_version": self.version, "value": state});
        let reply = self
            .host
            .call(host::STATE_PUT, params, vec![])
            .await
            .map_err(SessionError::into_plugin_fault)?;
        let result: StatePutResult = serde_json::from_value(reply.result).map_err(|_| invalid())?;
        self.version = Some(result.version);
        self.value.clone_from(state);
        Ok(())
    }
}
