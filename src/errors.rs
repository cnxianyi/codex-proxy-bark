use crate::{bark::Config, monitor::now_ms, state::Checkpoint};
use gateway_plugin_sdk::{
    PluginFault,
    call::{
        host::{self, AuthGetRequest, AuthRuntimeAccount},
        observation::RequestCompleted,
    },
    client::HostClient,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Mutex;

const WINDOW_MS: u64 = 60_000;
const TRIGGER: usize = 6;

#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct Failure {
    id: String,
    at: u64,
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct Notice {
    id: String,
    at: u64,
    account_id: Option<String>,
    provider: Option<String>,
    status: Option<u16>,
}

#[derive(Clone, Default, PartialEq, Deserialize, Serialize)]
struct Window {
    recent: Vec<Failure>,
    pending: Option<Notice>,
}

impl Window {
    fn expire(&mut self, now: u64) {
        self.recent
            .retain(|entry| now.saturating_sub(entry.at) < WINDOW_MS);
        if self.recent.len() < TRIGGER
            && self
                .pending
                .as_ref()
                .is_some_and(|notice| now.saturating_sub(notice.at) >= WINDOW_MS)
        {
            self.pending = None;
        }
    }

    fn record(&mut self, request: &RequestCompleted, now: u64) -> bool {
        let at = request.completed_at_ms;
        if at > now
            || now - at >= WINDOW_MS
            || self.recent.iter().any(|entry| entry.id == request.event_id)
        {
            return false;
        }
        // 宿主可并发投递。只保留按完成时间最新的六条，即可判断下一次是否重新越线。
        let already_high = self.recent.len() == TRIGGER;
        let pos = self.recent.partition_point(|entry| entry.at >= at);
        self.recent.insert(
            pos,
            Failure {
                id: request.event_id.clone(),
                at,
            },
        );
        self.recent.truncate(TRIGGER);
        if already_high || self.recent.len() < TRIGGER {
            return false;
        }
        self.pending = Some(Notice {
            id: request.event_id.clone(),
            at: now,
            account_id: request.account_id.clone(),
            provider: request.provider.clone(),
            status: request
                .terminal
                .client_status_code
                .filter(|code| (400..600).contains(code)),
        });
        true
    }
}

impl Notice {
    async fn send(&self, host: &HostClient, config: &Config) -> Result<(), PluginFault> {
        let mut name = self
            .account_id
            .as_deref()
            .unwrap_or("未分配账号")
            .to_owned();
        let mut provider = self.provider.as_deref().unwrap_or("未知平台").to_owned();
        if let Some(id) = &self.account_id
            && let Some(account) = lookup_account(host, id).await
        {
            if !account.name.trim().is_empty() {
                name = account.name;
            }
            provider = account.provider_id;
        }
        let mut content = format!("监控范围内 60 秒有 {TRIGGER} 个请求报错");
        if let Some(status) = self.status {
            content.push_str(&format!("，触发请求返回 HTTP {status}"));
        }
        config
            .notify(
                host,
                "request-errors",
                &config.template.render(&name, &content, &provider),
            )
            .await
    }
}

// 账号可能在请求完成后被删除，此时仍按事件中的 ID 发送。
async fn lookup_account(host: &HostClient, id: &str) -> Option<AuthRuntimeAccount> {
    let query = AuthGetRequest {
        account_id: id.to_owned(),
    };
    let reply = host
        .call(
            host::AUTH_GET_RUNTIME,
            json!({}),
            serde_json::to_vec(&query).ok()?,
        )
        .await
        .ok()?;
    let account: AuthRuntimeAccount = serde_json::from_slice(&reply.payload).ok()?;
    (account.account_id == id).then_some(account)
}

#[derive(Default)]
pub struct ErrorMonitor {
    update: Mutex<()>,
    delivery: Mutex<()>,
}

impl ErrorMonitor {
    /// 完成事件在第六条时立即投递，维护调用仅重试尚未确认的通知。
    pub async fn process(
        &self,
        host: &HostClient,
        config: &Config,
        request: Option<&RequestCompleted>,
    ) -> Result<(), PluginFault> {
        if !config.error_alerts {
            return Ok(());
        }
        let writing = self.update.lock().await;
        let mut saved = Checkpoint::<Window>::load(host, "errors", "requests").await?;
        let mut window = saved.value.clone();
        let now = now_ms()?;
        window.expire(now);
        let due = request.is_none_or(|event| window.record(event, now));
        saved.save(&window).await?;
        let Some(notice) = window.pending.filter(|_| due) else {
            return Ok(());
        };
        let Ok(_sending) = self.delivery.try_lock() else {
            return Ok(());
        };
        drop(writing);
        notice.send(host, config).await?;

        // Bark 等待期间允许继续计数，只确认当前投递的那条通知。
        let _writing = self.update.lock().await;
        let mut saved = Checkpoint::<Window>::load(host, "errors", "requests").await?;
        if saved.value.pending.as_ref() == Some(&notice) {
            let mut acknowledged = saved.value.clone();
            acknowledged.pending = None;
            saved.save(&acknowledged).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(id: u64, at: u64) -> RequestCompleted {
        serde_json::from_value(json!({
            "event_id": id.to_string(), "request_id": id.to_string(), "operation": "responses",
            "completed_at_ms": at, "config_revision": 1,
            "terminal": {"outcome": "failed", "send_state": "sent", "attempt_count": 3}, "usage": {}
        }))
        .unwrap()
    }

    #[test]
    fn excludes_the_exact_sixty_second_boundary_and_duplicate_ids() {
        let mut window = Window::default();
        for id in 1..=5 {
            assert!(!window.record(&failure(id, id), 5));
        }
        assert!(!window.record(&failure(3, 3), 6));
        window.expire(60_001);
        assert!(!window.record(&failure(6, 60_001), 60_001));
        assert!(!window.record(&failure(7, 1), 60_001));
        assert!(window.record(&failure(8, 60_001), 60_001));
        assert!(!window.record(&failure(9, 60_001), 60_001));
    }

    #[test]
    fn late_delivery_keeps_the_latest_six_and_rearms_after_expiry() {
        let mut window = Window::default();
        for id in [10, 9, 6, 7, 8, 5, 4] {
            window.record(&failure(id, id), 10);
        }
        assert_eq!(window.recent.last().unwrap().at, 5);
        window.pending = None;
        window.expire(60_004);
        assert!(!window.record(&failure(11, 60_004), 60_004));
        window.expire(60_006);
        assert!(window.record(&failure(12, 60_006), 60_006));
    }
}
