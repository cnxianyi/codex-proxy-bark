use gateway_plugin_sdk::call::{data::QuotaFacts, host::AuthRuntimeAccount};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 每个账号只保存已确认的状态和处于告警中的窗口。
#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
pub struct Snapshot {
    status: Option<String>,
    windows: BTreeMap<String, Option<i64>>,
}

impl Snapshot {
    pub fn account(&mut self, account: &AuthRuntimeAccount, messages: &mut Vec<String>) {
        let status = if account.enabled {
            &account.credential_state
        } else {
            "disabled"
        };
        let label = match status {
            "disabled" => "账号已停用",
            "expired" => "账号凭据已过期",
            "banned" => "账号已被封禁",
            "invalid" => "账号凭据无效",
            "ready" => "账号已就绪",
            _ => return, // 未知状态不能作为恢复的依据。
        };
        if self.status.as_deref() == Some(status) {
            return;
        }
        if self.status.is_some() || status != "ready" {
            messages.push(label.into());
        }
        self.status = Some(status.to_owned());
    }

    pub fn quota(
        &mut self,
        quota: &QuotaFacts,
        threshold: u8,
        now_ms: i64,
        messages: &mut Vec<String>,
    ) {
        let Some(observed) = quota.observed_at_ms else {
            return;
        };
        for window in &quota.windows {
            let Some(used) = window.used_percent else {
                continue;
            };
            if observed > now_ms
                || window.reset_at_ms.is_some_and(|end| end <= now_ms)
                || (window.reset_at_ms.is_none() && now_ms.saturating_sub(observed) > 86_400_000)
            {
                continue;
            }
            if used < f64::from(threshold) {
                self.windows.remove(&window.key);
                continue;
            }
            let previous = self.windows.get(&window.key);
            // Provider 可能微调预计重置时间。只有观测时间已跨过上次重置点才算新周期。
            if previous.is_none()
                || previous
                    .copied()
                    .flatten()
                    .is_some_and(|end| observed >= end)
            {
                messages.push(format!(
                    "{} 额度已用 {used:.1}%（阈值 {threshold}%）",
                    window.key
                ));
            }
            let end = window
                .reset_at_ms
                .or_else(|| previous.copied().flatten().filter(|end| *end > observed));
            self.windows.insert(window.key.clone(), end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gateway_plugin_sdk::call::data::QuotaWindowFacts;

    fn observe(
        state: &mut Snapshot,
        observed: Option<i64>,
        reset: Option<i64>,
        used: Option<f64>,
        now: i64,
    ) -> usize {
        let quota = QuotaFacts {
            schema_version: 1,
            account_id: "a".into(),
            observed_at_ms: observed,
            windows: vec![QuotaWindowFacts {
                key: "5h".into(),
                used_percent: used,
                reset_at_ms: reset,
                window_seconds: Some(18000),
            }],
        };
        let mut alerts = vec![];
        state.quota(&quota, 90, now, &mut alerts);
        alerts.len()
    }

    #[test]
    fn threshold_rearms_after_a_valid_low_reading() {
        let mut state = Snapshot::default();
        let alerts: Vec<_> = [
            Some(89.0),
            Some(90.0),
            None,
            Some(99.0),
            Some(3.0),
            Some(92.0),
        ]
        .into_iter()
        .map(|used| observe(&mut state, Some(10), Some(200), used, 11))
        .collect();
        assert_eq!(alerts, [0, 1, 0, 0, 0, 1]);
    }

    #[test]
    fn adjusted_reset_time_does_not_duplicate_a_window() {
        let mut state = Snapshot::default();
        assert_eq!(observe(&mut state, Some(10), Some(100), Some(91.0), 10), 1);
        assert_eq!(observe(&mut state, Some(20), Some(101), Some(92.0), 20), 0);
        assert_eq!(observe(&mut state, Some(101), None, Some(95.0), 101), 1);
        assert_eq!(observe(&mut state, Some(101), None, Some(95.0), 102), 0);
    }

    #[test]
    fn stale_or_unknown_quota_does_not_clear_an_alert() {
        let mut state = Snapshot::default();
        observe(&mut state, Some(1), None, Some(92.0), 2);
        for (at, end) in [(None, None), (Some(1), None), (Some(1), Some(99))] {
            observe(&mut state, at, end, Some(0.0), 90_000_000);
        }
        assert_eq!(
            observe(&mut state, Some(90_000_000), None, Some(95.0), 90_000_001),
            0
        );
    }
}
