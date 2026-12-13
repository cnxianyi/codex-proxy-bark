use crate::{bark::Config, state::Checkpoint};
use gateway_plugin_sdk::{
    ErrorCode, PluginFault,
    call::middleware::http::Version,
    client::{HostClient, HttpBody, HttpFrame, HttpRequest},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use tokio::sync::Mutex;
use url::form_urlencoded;

#[derive(Deserialize)]
struct Response {
    code: u32,
    data: AccountData,
}

#[derive(Deserialize)]
struct AccountData {
    account: Account,
}

#[derive(Deserialize)]
struct Account {
    id: String,
    name: String,
    provider: String,
    quota: Quota,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Quota {
    rate_limit_reason: Option<String>,
    rate_limited_until: Option<String>,
    recovery_probe_required: bool,
    protection_rules: Vec<Rule>,
}

#[derive(Deserialize)]
struct Rule {
    id: String,
    name: String,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct Protection {
    rules: BTreeSet<String>,
    until: Option<String>,
}

impl Quota {
    fn active(&self) -> Option<Protection> {
        // 其他账号状态可能遮住限流原因，宿主仍保留触发时的规则快照。
        let reason = self.rate_limit_reason.as_deref();
        if reason != Some("error_protection") && self.protection_rules.is_empty() {
            return None;
        }
        Some(Protection {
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

fn invalid() -> PluginFault {
    PluginFault::new(ErrorCode::Fault, "无法读取宿主账号的错误保护状态")
}

/// 通过宿主签发的插件身份读取当前账号，普通额度事实没有保护规则快照。
async fn read_account(host: &HostClient, id: &str) -> Result<Account, PluginFault> {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("accountId", id)
        .finish();
    let mut response = host
        .dispatch_http(HttpRequest {
            method: "GET".into(),
            uri: format!("/api/admin/accounts/quota?{query}"),
            settings: serde_json::Value::Null,
            version: Version::Http11,
            timeout_ms: Some(5_000),
            headers: vec![],
            body: HttpBody::empty(),
        })
        .await?;
    if response.status != 200 {
        let _ = response.body.close().await;
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    while let Some(frame) = response.body.read().await? {
        if let HttpFrame::Data(data) = frame {
            if bytes.len() + data.len() > 2 * 1024 * 1024 {
                let _ = response.body.close().await;
                return Err(invalid());
            }
            bytes.extend(data);
        }
    }
    let reply: Response = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if reply.code != 200 || reply.data.account.id != id {
        return Err(invalid());
    }
    Ok(reply.data.account)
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
        let Some(id) = id.filter(|_| config.protection_alerts) else {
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
    let Some(current) = account.quota.active() else {
        return saved.save(&None).await;
    };
    if let Some(previous) = &saved.value
        && previous.rules == current.rules
    {
        // 其他状态可能暂时遮住截止时间，只在明确换了一次冻结时重发。
        if current.until.is_none() || previous.until == current.until {
            return Ok(());
        }
        if previous.until.is_none() {
            return saved.save(&Some(current)).await;
        }
    }
    let name = if account.name.trim().is_empty() {
        id
    } else {
        &account.name
    };
    let body = config
        .template
        .render(name, &account.quota.message(), &account.provider);
    config.send(host, &body).await?;
    saved.save(&Some(current)).await
}
