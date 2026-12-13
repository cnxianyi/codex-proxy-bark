use crate::{
    admin::{Quota, read_account},
    bark::Config,
    monitor::now_ms,
    state::Checkpoint,
};
use gateway_plugin_sdk::{
    ErrorCode, PluginFault,
    call::host::{StateMigrationChange, StateMigrationRequest, StateMigrationResult},
    client::HostClient,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use tokio::sync::Mutex;

#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct Protection {
    rules: BTreeSet<String>,
    until: Option<String>,
    #[serde(default)]
    names: Vec<String>,
    #[serde(default)]
    since_ms: Option<u64>,
}

impl Quota {
    fn active(&self) -> Option<Protection> {
        // 其他账号状态可能遮住限流原因，宿主仍保留触发时的规则快照。
        let reason = self.rate_limit_reason.as_deref();
        if reason != Some("error_protection") && self.protection_rules.is_empty() {
            return None;
        }
        Some(Protection {
            names: self
                .protection_rules
                .iter()
                .map(|rule| rule.name.clone())
                .collect(),
            since_ms: None,
            rules: self
                .protection_rules
                .iter()
                .map(|rule| rule.id.clone())
                .collect(),
            // 探测失败会顺延下次探测时间，同一次保护只通知一次。
            until: if self.recovery_probe_required || reason != Some("error_protection") {
                None
            } else {
                self.rate_limited_until.clone()
            },
        })
    }

    fn message(&self) -> String {
        let mut message = "账号已触发错误保护".to_owned();
        if !self.protection_rules.is_empty() {
            let rules = self
                .protection_rules
                .iter()
                .map(|rule| rule.name.as_str())
                .collect::<Vec<_>>();
            message.push_str(&format!("，命中规则「{}」", rules.join("」「")));
        }
        if self.recovery_probe_required {
            message.push_str("，等待探测成功后恢复");
        }
        message
    }
}

#[derive(Default)]
pub struct ProtectionMonitor {
    checking: Mutex<()>,
}

impl ProtectionMonitor {
    pub async fn check(
        &self,
        host: &HostClient,
        config: &Config,
        id: &str,
    ) -> Result<(), PluginFault> {
        let _guard = self.checking.lock().await;
        inspect(host, config, id).await
    }

    pub async fn on_error(
        &self,
        host: &HostClient,
        config: &Config,
        id: Option<&str>,
    ) -> Result<(), PluginFault> {
        let Some(id) = id.filter(|_| config.watch_protection()) else {
            return Ok(());
        };
        // 突发报错期间限制并发查询，维护巡检补查重试换号或未及时观测到的保护。
        let Ok(_guard) = self.checking.try_lock() else {
            return Ok(());
        };
        inspect(host, config, id).await
    }
}

async fn inspect(host: &HostClient, config: &Config, id: &str) -> Result<(), PluginFault> {
    let account = read_account(host, id).await?;
    let mut saved = Checkpoint::<Option<Protection>>::load(host, "protection", id).await?;
    let name = if account.name.trim().is_empty() {
        id
    } else {
        &account.name
    };
    let render = |content: &str| config.template.render(name, content, &account.provider);
    let Some(mut current) = account.quota.active() else {
        if config.options.protection_recovery_alerts
            && let Some(previous) = &saved.value
        {
            let mut content = "错误保护已解除".to_owned();
            if !previous.names.is_empty() {
                content.push_str(&format!("，原规则「{}」", previous.names.join("」「")));
            }
            if let Some(since) = previous.since_ms {
                let seconds = now_ms()?.saturating_sub(since) / 1000;
                content.push_str(&format!(
                    "\n从首次发现到解除约 {} 分 {} 秒",
                    seconds / 60,
                    seconds % 60
                ));
            }
            content.push_str(&format!("\n{}", account.status_message()));
            config
                .notify(
                    host,
                    ("protection-ended", id, &previous.rules),
                    &render(&content),
                )
                .await?;
        }
        return saved.save(&None).await;
    };
    if let Some(previous) = &saved.value
        && previous.rules == current.rules
    {
        // 账号状态可能暂时遮住截止时间，探测延期同样属于原来的冻结。
        if current.until.is_none() || previous.until.is_none() || previous.until == current.until {
            current.since_ms = previous.since_ms;
            current.until = current.until.or_else(|| previous.until.clone());
            return saved.save(&Some(current)).await;
        }
    }
    current.since_ms = Some(now_ms()?);
    if config.protection_alerts {
        config
            .notify(
                host,
                ("protection", id, &current.rules),
                &render(&account.quota.message()),
            )
            .await?;
    }
    saved.save(&Some(current)).await
}

pub fn migrate(request: StateMigrationRequest) -> Result<StateMigrationResult, PluginFault> {
    let invalid = || PluginFault::new(ErrorCode::InvalidInput, "无法迁移错误保护记录");
    if request.from_schema_version != 1 || request.to_schema_version != 2 {
        return Err(invalid());
    }
    let mut changes = Vec::with_capacity(request.records.len());
    for record in request.records {
        let previous: Protection = serde_json::from_value(record.value).map_err(|_| invalid())?;
        changes.push(StateMigrationChange::Replace {
            key: record.key,
            value: serde_json::to_value(previous).map_err(|_| invalid())?,
        });
    }
    Ok(StateMigrationResult { changes })
}
