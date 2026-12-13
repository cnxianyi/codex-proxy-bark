use crate::{bark::Config, monitor::now_ms, state::Checkpoint};
use gateway_plugin_sdk::{ErrorCode, PluginFault, client::HostClient};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use tokio::sync::Mutex;

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
struct Queue {
    pending: VecDeque<(String, String)>,
    sent: BTreeMap<String, u64>,
}

impl Queue {
    fn expire(&mut self, now: u64, minutes: u16) {
        self.sent
            .retain(|_, at| now.saturating_sub(*at) < u64::from(minutes) * 60_000);
    }

    fn first_batch(&self, limit: usize) -> (String, usize) {
        let mut body = String::new();
        let mut count = 0;
        for (_, message) in self.pending.iter().take(limit) {
            if count > 0 {
                if body.len() + message.len() + 2 > 2048 {
                    break;
                }
                body.push_str("\n\n");
            }
            body.push_str(message);
            count += 1;
        }
        (body, count)
    }
}

#[derive(Default)]
pub struct Delivery {
    writing: Mutex<()>,
}

pub fn fingerprint(key: impl AsRef<[u8]>) -> String {
    let digest = Sha256::digest(key);
    digest[..10].iter().map(|b| format!("{b:02x}")).collect()
}

impl Config {
    /// 合并开启时先持久化完整正文，调用方可安全提交自己的观测进度。
    pub async fn notify(
        &self,
        host: &HostClient,
        key: impl Serialize,
        body: &str,
    ) -> Result<(), PluginFault> {
        if !self.options.merge_notifications {
            return self.push(host, body).await;
        }
        let key = fingerprint(
            serde_json::to_vec(&key)
                .map_err(|_| PluginFault::new(ErrorCode::Fault, "通知标识编码失败"))?,
        );
        let _guard = self.delivery.writing.lock().await;
        let mut saved = Checkpoint::<Queue>::load(host, "delivery", "queue").await?;
        let mut queue = saved.value.clone();
        queue.expire(now_ms()?, self.options.cooldown_minutes);
        if queue.sent.contains_key(&key) || queue.pending.iter().any(|(id, _)| *id == key) {
            return Ok(());
        }
        queue.pending.push_back((key, body.to_owned()));
        if serde_json::to_vec(&queue).map_or(true, |bytes| bytes.len() > 240 * 1024) {
            return Err(PluginFault::new(
                ErrorCode::Capacity,
                "Bark 待发送通知已满，请检查推送服务",
            ));
        }
        saved.save(&queue).await
    }

    pub async fn flush(&self, host: &HostClient) -> Result<(), PluginFault> {
        // 只在维护调用中出队。发送时允许观察回调追加消息，回执仅移除已投递的前缀。
        let (mut remaining, mut batch) = {
            let _guard = self.delivery.writing.lock().await;
            let mut saved = Checkpoint::<Queue>::load(host, "delivery", "queue").await?;
            let mut queue = saved.value.clone();
            queue.expire(now_ms()?, self.options.cooldown_minutes);
            if queue.pending.is_empty() {
                return saved.save(&queue).await;
            }
            (queue.pending.len(), queue.first_batch(queue.pending.len()))
        };
        while remaining > 0 {
            let (body, count) = batch;
            self.push(host, &body).await?;
            let _guard = self.delivery.writing.lock().await;
            let mut saved = Checkpoint::<Queue>::load(host, "delivery", "queue").await?;
            let mut queue = saved.value.clone();
            if count == 0 || queue.first_batch(count) != (body, count) {
                return Err(PluginFault::new(ErrorCode::Conflict, "待发送通知发生变化"));
            }
            let now = now_ms()?;
            for (key, _) in queue.pending.drain(..count) {
                if self.options.merge_notifications && self.options.cooldown_minutes > 0 {
                    queue.sent.insert(key, now);
                }
            }
            while queue.sent.len() > 1024 {
                if let Some((id, _)) = queue.sent.iter().min_by_key(|(_, time)| **time) {
                    queue.sent.remove(&id.clone());
                }
            }
            saved.save(&queue).await?;
            remaining = remaining.saturating_sub(count);
            batch = queue.first_batch(remaining);
        }
        Ok(())
    }
}
