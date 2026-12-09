use crate::{alerts::Snapshot, bark::Config};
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
    let mut next = previous.clone();
    let mut messages = Vec::new();
    if config.account_alerts {
        next.account(account, &mut messages);
    }
    let mut quota_error = None;
    if config.quota_alerts && account.enabled {
        match host
            .quota_facts(QuotaFactsQuery {
                account_id: key.clone(),
            })
            .await
        {
            Ok(quota) if quota.account_id == *key => {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(|_| invalid())?;
                next.quota(
                    &quota,
                    config.threshold,
                    i64::try_from(now.as_millis()).map_err(|_| invalid())?,
                    &mut messages,
                );
            }
            Ok(_) => quota_error = Some(invalid()),
            Err(error) => quota_error = Some(error),
        }
    }
    if !messages.is_empty() {
        let name = if account.name.is_empty() {
            key
        } else {
            &account.name
        };
        let mut body = format!(
            "{} · {}\n{}",
            account.provider_id,
            name,
            messages.join("\n")
        );
        // 给 Bark / APNs 的标题、分组和 JSON 封装留出空间。
        if body.len() > 2048 {
            body.truncate(body.floor_char_boundary(2048));
            body.push_str("…（更多窗口见宿主额度页）");
        }
        config.send(host, &body).await?;
    }
    if next != previous {
        let params =
            json!({"namespace":"alerts", "key":key, "expected_version":version, "value":next});
        let reply = host
            .call(host::STATE_PUT, params, vec![])
            .await
            .map_err(SessionError::into_plugin_fault)?;
        let _: StatePutResult = serde_json::from_value(reply.result).map_err(|_| invalid())?;
    }
    quota_error.map_or(Ok(()), Err)
}
