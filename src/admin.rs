use gateway_plugin_sdk::{
    ErrorCode, PluginFault,
    call::middleware::http::Version,
    client::{HostClient, HttpBody, HttpFrame, HttpRequest},
};
use serde::{Deserialize, de::DeserializeOwned};
use url::form_urlencoded;

#[derive(Deserialize)]
struct Response<T> {
    code: u32,
    data: T,
}

pub fn invalid() -> PluginFault {
    PluginFault::new(ErrorCode::Fault, "无法读取完整的宿主账号状态")
}

/// 宿主内部只读管理请求，不携带用户 Cookie 或外部服务凭据。
pub async fn get<T: DeserializeOwned>(host: &HostClient, uri: String) -> Result<T, PluginFault> {
    let mut response = host
        .dispatch_http(HttpRequest {
            method: "GET".into(),
            uri,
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
            if bytes.len() + data.len() > 8 * 1024 * 1024 {
                let _ = response.body.close().await;
                return Err(invalid());
            }
            bytes.extend(data);
        }
    }
    let reply: Response<T> = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if reply.code != 200 {
        return Err(invalid());
    }
    Ok(reply.data)
}

#[derive(Deserialize)]
struct AccountData {
    account: Account,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub status: String,
    pub enabled: bool,
    pub schedule_duty: Option<String>,
    pub quota: Quota,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quota {
    pub rate_limit_reason: Option<String>,
    pub rate_limited_until: Option<String>,
    pub recovery_probe_required: bool,
    pub protection_rules: Vec<Rule>,
    pub model_rate_limits: Vec<ModelLimit>,
    pub paused_windows: Vec<String>,
    #[serde(default)]
    pub windows: Vec<Reset>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reset {
    pub key: String,
    pub reset_at: Option<String>,
    pub stale: bool,
    pub account_wide: bool,
    pub limit_reached: bool,
    pub used_percent: Option<f64>,
}

#[derive(Deserialize)]
pub struct ModelLimit {
    pub model: String,
}

#[derive(Deserialize)]
pub struct Rule {
    pub id: String,
    pub name: String,
}

impl Account {
    pub fn restriction(&self, model: &str) -> Option<&'static str> {
        if !self.enabled || self.status == "disabled" {
            return Some("已停用");
        }
        match self.status.as_str() {
            "error" => return Some("凭据异常"),
            "quota_exhausted" => return Some("额度耗尽"),
            "quota_paused" => return Some("额度暂停"),
            "normal" | "rate_limited" => (),
            _ => return Some("状态未知"),
        }
        let quota = &self.quota;
        if !quota.protection_rules.is_empty()
            || quota.rate_limit_reason.as_deref() == Some("error_protection")
        {
            return Some("错误保护");
        }
        if quota.rate_limit_reason.is_some() || quota.rate_limited_until.is_some() {
            return Some("账号限流");
        }
        if !quota.paused_windows.is_empty() {
            return Some("额度暂停");
        }
        if self
            .schedule_duty
            .as_deref()
            .is_some_and(|duty| duty != "onDuty")
        {
            return Some("排班限制");
        }
        // 宿主将部分模型受限也显示为 rate_limited，其他模型仍可用。
        if !model.is_empty()
            && quota
                .model_rate_limits
                .iter()
                .any(|limit| limit.model == model)
        {
            return Some("模型限流");
        }
        if self.status == "rate_limited" && quota.model_rate_limits.is_empty() {
            return Some("账号限流");
        }
        None
    }

    pub fn status_message(&self) -> String {
        match self.restriction("") {
            None if !self.quota.model_rate_limits.is_empty() => "部分模型仍限流".into(),
            None => "账号状态正常".into(),
            Some(reason) => format!("当前状态为{reason}"),
        }
    }
}

pub async fn read_account(host: &HostClient, id: &str) -> Result<Account, PluginFault> {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("accountId", id)
        .finish();
    let data: AccountData = get(host, format!("/api/admin/accounts/quota?{query}")).await?;
    if data.account.id != id {
        return Err(invalid());
    }
    Ok(data.account)
}
