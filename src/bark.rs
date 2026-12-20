use gateway_plugin_sdk::{ErrorCode, PluginFault, call::host::HttpRequest, client::HostClient};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Error, ErrorKind};
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    device_key: String,
    #[serde(default = "default_endpoint")]
    endpoint: String,
    #[serde(default = "default_body_template")]
    body_template: String,
    #[serde(flatten)]
    levels: crate::thresholds::Fields,
    #[serde(flatten)]
    daily: crate::daily::Fields,
    #[serde(flatten)]
    options: crate::options::Options,
    #[serde(default = "enabled")]
    account_alerts: bool,
    #[serde(default = "enabled")]
    quota_alerts: bool,
    #[serde(default)]
    error_alerts: bool,
    #[serde(default)]
    protection_alerts: bool,
}

fn default_endpoint() -> String {
    "https://api.day.app/push".into()
}
fn default_body_template() -> String {
    "{account_name}\n{content}".into()
}

pub struct Config {
    device_key: String,
    endpoint: String,
    pub thresholds: crate::thresholds::Thresholds,
    pub daily: Option<crate::daily::Schedule>,
    pub template: crate::template::Template,
    pub account_alerts: bool,
    pub quota_alerts: bool,
    pub error_alerts: bool,
    pub protection_alerts: bool,
    pub options: crate::options::Options,
    pub delivery: crate::delivery::Delivery,
}
const fn enabled() -> bool {
    true
}

impl Config {
    pub fn parse(value: Value) -> Result<Self, Error> {
        let bad_config = || Error::new(ErrorKind::InvalidInput, "Bark 插件配置无效");
        // serde 的错误文本可能包含输入值。
        let config: Settings = serde_json::from_value(value).map_err(|_| bad_config())?;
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
        {
            return Err(bad_config());
        }
        config.options.validate()?;
        Ok(Self {
            device_key: config.device_key,
            endpoint: config.endpoint,
            account_alerts: config.account_alerts,
            quota_alerts: config.quota_alerts,
            error_alerts: config.error_alerts,
            protection_alerts: config.protection_alerts,
            options: config.options,
            delivery: crate::delivery::Delivery::default(),
            thresholds: config.levels.try_into()?,
            daily: config.daily.schedule()?,
            template: crate::template::Template::parse(&config.body_template)?,
        })
    }

    pub fn watch_protection(&self) -> bool {
        self.protection_alerts || self.options.protection_recovery_alerts
    }

    pub async fn push(&self, host: &HostClient, body: &str) -> Result<(), PluginFault> {
        self.push_with_title(host, "Codex Proxy 账号监控", body)
            .await
    }

    pub async fn push_with_title(
        &self,
        host: &HostClient,
        title: &str,
        body: &str,
    ) -> Result<(), PluginFault> {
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
            "title": title, "body": body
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_inherit_shared_levels_or_use_their_override() {
        let config = Config::parse(json!({"device_key":"test", "threshold":50,
            "additional_thresholds":"95, 80，50,80", "weekly_thresholds":"70, 90"}))
        .unwrap();
        assert_eq!(config.thresholds.for_window(Some(18_000)), &[50, 80, 95]);
        assert_eq!(config.thresholds.for_window(Some(604_800)), &[70, 90]);
        let config = Config::parse(
            json!({"device_key":"test", "threshold":50, "five_hour_thresholds":"80"}),
        )
        .unwrap();
        assert_eq!(config.thresholds.for_window(Some(18_000)), &[80]);
        assert_eq!(config.thresholds.for_window(None), &[50]);
    }

    #[test]
    fn removal_always_leaves_a_valid_base_level() {
        for text in ["100,0", "50,,80", "-4", "2.5", "101", "xx", "+50", "050"] {
            assert!(
                Config::parse(json!({"device_key":"test","additional_thresholds":text})).is_err()
            );
        }
        assert!(Config::parse(json!({"device_key":"test","threshold":0})).is_err());
        let config = Config::parse(
            json!({"device_key":"test","additional_thresholds":"", "weekly_thresholds":""}),
        )
        .unwrap();
        assert_eq!(config.thresholds.for_window(Some(604_800)), &[90]);
    }

    #[test]
    fn rejects_invalid_template_and_misspelled_configuration() {
        assert!(
            Config::parse(json!({"device_key":"test","body_template":"{account_name}"})).is_err()
        );
        assert!(Config::parse(json!({"device_key":"test","week_thresholds":"85"})).is_err());
    }
}
