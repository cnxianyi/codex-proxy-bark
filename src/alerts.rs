use gateway_plugin_sdk::{
    ErrorCode, PluginFault,
    call::{
        data::QuotaWindowDetails,
        host::{
            AuthRuntimeAccount, StateMigrationChange, StateMigrationRequest, StateMigrationResult,
        },
    },
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
pub struct Snapshot {
    status: Option<String>,
    pub windows: BTreeMap<String, Window>,
}

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
pub struct Window {
    pub reset_at_ms: Option<i64>,
    pub observed_at_ms: Option<i64>,
    pub notified: BTreeSet<u8>,
    #[serde(default)]
    pub activity: crate::activity::Activity,
}

impl Snapshot {
    pub fn account(&mut self, account: &AuthRuntimeAccount, now: i64) -> Option<&'static str> {
        let token_expired = account
            .access_token_expires_at_ms
            .is_some_and(|at| at <= now);
        let (status, label) = match (account.enabled, account.credential_state.as_str()) {
            (false, _) | (_, "disabled") => ("disabled", "账号已停用"),
            // CPR 等待续期时凭据仍可为 ready，后续确认凭据过期也只提醒一次
            (true, "ready") if token_expired => ("expired", "账号访问令牌已过期"),
            (true, "expired") => ("expired", "账号凭据已过期"),
            (true, "banned") => ("banned", "账号已被封禁"),
            (true, "invalid") => ("invalid", "账号凭据无效"),
            (true, "ready") => ("ready", "账号已就绪"),
            _ => return None,
        };
        if self.status.as_deref() == Some(status) {
            return None;
        }
        let notify = self.status.is_some() || status != "ready";
        self.status = Some(status.to_owned());
        notify.then_some(label)
    }
}

impl Window {
    /// 缺少重置信息时，仅用更新且有效的低读数重新布防。
    pub fn observe(&mut self, fact: &QuotaWindowDetails, observed: i64, now: i64) -> Option<f64> {
        let used = fact.used_percent?;
        if !(0.0..=100.0).contains(&used)
            || observed > now
            || self.observed_at_ms.is_some_and(|last| observed < last)
        {
            return None;
        }
        let max_age_seconds = fact.window_seconds.unwrap_or(86_400).clamp(1, 86_400) as i64;
        if fact.reset_at_ms.is_some_and(|end| end <= now)
            || self
                .reset_at_ms
                .is_some_and(|end| observed < end && end <= now)
            || (fact.reset_at_ms.is_none() && now.saturating_sub(observed) > max_age_seconds * 1000)
        {
            return None;
        }
        if self.reset_at_ms.is_some_and(|end| observed >= end) {
            self.notified.clear();
            self.reset_at_ms = None;
        }
        self.reset_at_ms = fact.reset_at_ms.or(self.reset_at_ms);
        if self.reset_at_ms.is_none() && self.observed_at_ms.is_none_or(|last| observed > last) {
            self.notified.retain(|level| used >= f64::from(*level));
        }
        self.observed_at_ms = Some(observed);
        Some(used)
    }
}

pub fn quota_label(fact: &QuotaWindowDetails) -> String {
    let label = if fact.label.is_empty() {
        &fact.key
    } else {
        &fact.label
    };
    let limit = fact.limit_name.as_deref().filter(|name| !name.is_empty());
    match limit {
        Some(name) => format!("{name} · {label}"),
        None => label.clone(),
    }
}

pub fn quota_message(fact: &QuotaWindowDetails, used: f64, level: u8) -> String {
    format!("{}已用 {used:.1}%（达到 {level}%）", quota_label(fact))
}

pub fn migrate(
    request: StateMigrationRequest,
    old_level: u8,
) -> Result<StateMigrationResult, PluginFault> {
    #[derive(Deserialize)]
    struct Previous {
        status: Option<String>,
        windows: BTreeMap<String, Option<i64>>,
    }
    let invalid = || PluginFault::new(ErrorCode::InvalidInput, "无法迁移 Bark 告警记录");
    if request.namespace == "protection" {
        return crate::protection::migrate(request);
    }
    if request.namespace != "alerts"
        || !matches!(request.from_schema_version, 1 | 2)
        || request.to_schema_version != 3
    {
        return Err(invalid());
    }
    let mut changes = Vec::with_capacity(request.records.len());
    for record in request.records {
        let snapshot: Snapshot = if request.from_schema_version == 2 {
            serde_json::from_value(record.value).map_err(|_| invalid())?
        } else {
            let old: Previous = serde_json::from_value(record.value).map_err(|_| invalid())?;
            let windows = old
                .windows
                .into_iter()
                .map(|(key, reset_at_ms)| {
                    (
                        key,
                        Window {
                            reset_at_ms,
                            observed_at_ms: None,
                            notified: BTreeSet::from([old_level]),
                            activity: Default::default(),
                        },
                    )
                })
                .collect();
            Snapshot {
                status: old.status,
                windows,
            }
        };
        let value = serde_json::to_value(snapshot).map_err(|_| invalid())?;
        changes.push(StateMigrationChange::Replace {
            key: record.key,
            value,
        });
    }
    Ok(StateMigrationResult { changes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fact(used: Option<f64>, end: Option<i64>) -> QuotaWindowDetails {
        serde_json::from_value(json!({
            "key":"codex:18000s", "label":"5小时额度", "group":"shortTerm",
            "used_percent":used, "reset_at_ms":end, "window_seconds":18000, "limit_reached":false
        }))
        .unwrap()
    }

    #[test]
    fn known_cycle_survives_dips_drift_and_old_samples() {
        let mut window = Window::default();
        window.observe(&fact(Some(85.0), Some(100)), 10, 10);
        window.notified.extend([50, 80]);
        window.observe(&fact(Some(5.0), Some(102)), 15, 16);
        window.observe(&fact(Some(1.0), None), 12, 16);
        assert_eq!(window.notified, BTreeSet::from([50, 80]));
        assert_eq!(window.observe(&fact(Some(85.0), None), 15, 110), None);
        assert_eq!(window.observe(&fact(Some(85.0), Some(200)), 15, 110), None);
        assert_eq!(
            window.observe(&fact(Some(85.0), Some(200)), 104, 110),
            Some(85.0)
        );
        assert!(window.notified.is_empty());
        assert_eq!(window.observe(&fact(Some(10.0), Some(160)), 98, 110), None);
        assert_eq!(window.reset_at_ms, Some(200));
    }

    #[test]
    fn missing_reset_rearms_only_the_levels_with_a_new_valid_low_reading() {
        let mut window = Window::default();
        window.observe(&fact(Some(85.0), None), 5, 5);
        window.notified.extend([50, 80]);
        for (used, observed, now) in [(None, 6, 6), (Some(0.0), 7, 20_000_000), (Some(1.0), 4, 8)] {
            assert_eq!(window.observe(&fact(used, None), observed, now), None);
        }
        assert_eq!(window.notified, BTreeSet::from([50, 80]));
        window.observe(&fact(Some(55.0), None), 10, 10);
        assert_eq!(window.notified, BTreeSet::from([50]));
    }
}
