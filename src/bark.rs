use gateway_plugin_sdk::{ErrorCode, PluginFault, call::host::HttpRequest, client::HostClient};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Error, ErrorKind};
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    device_key: String,
    #[serde(default = "default_endpoint")]
    endpoint: String,
    #[serde(default = "default_threshold")]
    pub threshold: u8,
    #[serde(default = "enabled")]
    pub account_alerts: bool,
    #[serde(default = "enabled")]
    pub quota_alerts: bool,
}

fn default_endpoint() -> String {
    "https://api.day.app/push".into()
}
const fn default_threshold() -> u8 {
    90
}
const fn enabled() -> bool {
    true
}

impl Config {
    pub fn parse(value: Value) -> Result<Self, Error> {
        let bad_config = || Error::new(ErrorKind::InvalidInput, "Bark 插件配置无效");
        // serde 的错误文本可能包含输入值。
        let config: Self = serde_json::from_value(value).map_err(|_| bad_config())?;
        let url = Url::parse(&config.endpoint).map_err(|_| bad_config())?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || config.device_key.is_empty()
            || config.device_key.len() > 256
            || config
                .device_key
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            || !(1..=100).contains(&config.threshold)
        {
            return Err(bad_config());
        }
        Ok(config)
    }

    pub async fn send(&self, host: &HostClient, body: &str) -> Result<(), PluginFault> {
        let request = HttpRequest {
            method: "POST".into(),
            url: self.endpoint.clone(),
            headers: vec![(
                "content-type".into(),
                b"application/json; charset=utf-8".to_vec(),
            )],
        };
        let data = json!({
            "device_key": self.device_key, "group": "Codex Proxy",
            "title": "Codex Proxy 账号监控", "body": body
        });
        let response = host
            .http(request, data.to_string().into_bytes())
            .await
            .map_err(|_| PluginFault::new(ErrorCode::Upstream, "Bark 推送接口连接失败"))?;
        if !(200..300).contains(&response.status) {
            let status = response.status;
            let mut body = response.body;
            let _ = body.close().await;
            return Err(PluginFault::new(
                ErrorCode::Upstream,
                format!("Bark 返回 HTTP {status}"),
            ));
        }
        let bytes = response.body.collect(8192).await?;
        #[derive(Deserialize)]
        struct Receipt {
            code: i32,
        }
        let receipt: Receipt = serde_json::from_slice(&bytes)
            .map_err(|_| PluginFault::new(ErrorCode::Upstream, "Bark 回执格式无效"))?;
        if receipt.code != 200 {
            return Err(PluginFault::new(
                ErrorCode::Upstream,
                format!("Bark 返回错误码 {}", receipt.code),
            ));
        }
        Ok(())
    }
}
