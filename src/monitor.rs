use crate::{
    activity::Reading,
    alerts::{Snapshot, quota_message},
    bark::Config,
    errors::ErrorMonitor,
    protection::ProtectionMonitor,
    state::Checkpoint,
};
use gateway_plugin_sdk::{
    ErrorCode, PluginFault,
    call::{
        data::QuotaFactsQuery,
        host::{self, AuthListRequest, AuthListResult, AuthRuntimeAccount},
        observation::{Event, RequestOutcome},
    },
    client::{HostClient, SessionError},
};
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

pub struct Monitor {
    config: Config,
    cursor: Mutex<Option<String>>,
    errors: ErrorMonitor,
    protection: ProtectionMonitor,
}

impl Monitor {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            cursor: Mutex::new(None),
            errors: ErrorMonitor::default(),
            protection: ProtectionMonitor::default(),
        }
    }

    pub async fn observe(&self, host: &HostClient, event: Event) -> Result<(), PluginFault> {
        let Event::RequestCompleted(request) = event else {
            return Ok(());
        };
        if matches!(
            request.terminal.outcome,
            RequestOutcome::Succeeded | RequestOutcome::Cancelled
        ) {
            return Ok(());
        }
        let (burst, protection) = tokio::join!(
            self.errors.process(host, &self.config, Some(&request)),
            self.protection
                .on_error(host, &self.config, request.account_id.as_deref()),
        );
        burst.and(protection)
    }

    pub async fn reconcile(&self, host: &HostClient) -> Result<(), PluginFault> {
        let mut cursor = self.cursor.lock().await;
        let (retry, accounts, directory) = tokio::join!(
            self.errors.process(host, &self.config, None),
            scan(host, &self.config, &mut cursor, &self.protection),
            crate::directory::scan(host, &self.config),
        );
        let delivery = self.config.flush(host).await;
        retry.and(accounts).and(directory).and(delivery)
    }
}

fn invalid() -> PluginFault {
    PluginFault::new(ErrorCode::Fault, "宿主返回的账号或额度无效")
}

async fn scan(
    host: &HostClient,
    config: &Config,
    cursor: &mut Option<String>,
    protection: &ProtectionMonitor,
) -> Result<(), PluginFault> {
    let watch_accounts =
        config.account_alerts || config.quota_alerts || config.options.watch_activity();
    if !watch_accounts && !config.watch_protection() {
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
    let listed_at = i64::try_from(now_ms()?).map_err(|_| invalid())?;
    let mut first_error = None;
    for account in page.accounts {
        // 维护预算耗尽时，下轮从后续账号继续，慢账号不会饿死整个列表。
        *cursor = Some(account.account_id.clone());
        if config.watch_protection()
            && let Err(error) = protection.check(host, config, &account.account_id).await
        {
            first_error.get_or_insert(error);
        }
        if watch_accounts && let Err(error) = inspect(host, config, &account, listed_at).await {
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
    listed_at: i64,
) -> Result<(), PluginFault> {
    let key = &account.account_id;
    let mut saved = Checkpoint::<Snapshot>::load(host, "alerts", key).await?;
    let mut state = saved.value.clone();
    let name = if account.name.trim().is_empty() {
        key
    } else {
        &account.name
    };
    let render = |content: &str| config.template.render(name, content, &account.provider_id);

    if config.account_alerts {
        if let Some(message) = state.account(account, listed_at) {
            config
                .notify(host, ("status", key, message), &render(message))
                .await?;
        }
        saved.save(&state).await?;
    }
    if (!config.quota_alerts && !config.options.watch_activity()) || !account.enabled {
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
    let now = i64::try_from(now_ms()?).map_err(|_| invalid())?;
    for fact in &quota.windows {
        let previous = state.windows.get(&fact.key).cloned().unwrap_or_default();
        let mut window = previous.clone();
        let Some(used) = window.observe(fact, observed, now) else {
            continue;
        };
        if config.options.watch_activity() {
            let reading = Reading {
                fact,
                quota: &quota,
                used,
                at: observed,
                now,
            };
            reading
                .check(host, config, account, &previous, &mut window)
                .await?;
            state.windows.insert(fact.key.clone(), window.clone());
            saved.save(&state).await?;
        } else {
            window.activity = Default::default();
        }
        if !config.quota_alerts {
            continue;
        }
        for &level in config.thresholds.for_window(fact.window_seconds) {
            if used >= f64::from(level) && window.notified.insert(level) {
                let content = quota_message(fact, used, level);
                config
                    .notify(
                        host,
                        ("level", key, &fact.key, window.reset_at_ms, level),
                        &render(&content),
                    )
                    .await?;
                // 逐条确认。下一条推送失败时，本条已送达的档位仍能去重。
                state.windows.insert(fact.key.clone(), window.clone());
                saved.save(&state).await?;
            }
        }
        state.windows.insert(fact.key.clone(), window);
    }
    saved.save(&state).await
}

pub fn now_ms() -> Result<u64, PluginFault> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid())?;
    u64::try_from(now.as_millis()).map_err(|_| invalid())
}
