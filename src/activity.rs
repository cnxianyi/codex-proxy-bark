use crate::{
    admin,
    alerts::{Window, quota_label},
    bark::Config,
    options::Options,
    thresholds::{Period, period},
};
use gateway_plugin_sdk::{
    PluginFault,
    call::{
        data::{QuotaDetails, QuotaWindowDetails},
        host::AuthRuntimeAccount,
        services::usage::{
            QueryUsageStatistics, UsageGrouping, UsageMetric, UsageReadFilter, UsageReadItem,
            UsageRecordFilter,
        },
    },
    client::HostClient,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
pub struct Activity {
    plan: Option<String>,
    last_used: Option<f64>,
    exhausted: bool,
    lows: VecDeque<(i64, f64)>,
}

impl Activity {
    /// 保留仍可能是区间最低值的样本，每个样本最多进出队列一次。
    fn increase(&mut self, at: i64, used: f64, options: &Options) -> Option<(i64, f64)> {
        let start = at.saturating_sub(i64::from(options.consumption_minutes) * 60_000);
        while self.lows.front().is_some_and(|(time, _)| *time < start) {
            self.lows.pop_front();
        }
        let threshold = f64::from(options.consumption_percent) + 1e-9;
        // 旧低点过期后，下一条读数可能恰好再次越线。
        let already_high = self
            .lows
            .front()
            .is_some_and(|(_, low)| self.last_used.is_some_and(|last| last - low > threshold));
        while self.lows.back().is_some_and(|(_, value)| *value >= used) {
            self.lows.pop_back();
        }
        self.lows.push_back((at, used));
        if self.lows.len() > 128 {
            self.lows.remove(1);
        }
        let &(time, low) = self.lows.front()?;
        (!already_high && used - low > threshold).then_some((time, low))
    }
}

fn remaining(fact: &QuotaWindowDetails, used: f64) -> String {
    format!("{}剩余 {:.1}%", quota_label(fact), 100.0 - used)
}

async fn usage(host: &HostClient, id: &str, start_ms: i64, end_ms: i64) -> Option<String> {
    let filter = UsageReadFilter {
        records: UsageRecordFilter {
            start_ms,
            end_ms,
            account_ref: Some(id.to_owned()),
            provider: None,
            model: None,
            client_key_ref: None,
        },
        routing_group_ref: None,
    };
    let mut reader = host
        .query_usage_statistics(QueryUsageStatistics {
            filter,
            group_by: UsageGrouping::Model,
            batch_size: None,
        })
        .await
        .ok()?;
    let mut total = None;
    let mut top = None;
    while let Some(batch) = reader.next_batch().await.ok()? {
        for item in batch.items {
            let UsageReadItem::Statistics(row) = item else {
                continue;
            };
            let Some(count) = row.metrics.values.get(&UsageMetric::RequestCount) else {
                continue;
            };
            if let Some(group) = row.group {
                if let Some(model) = group.model
                    && count.get() > 0
                    && top.as_ref().is_none_or(|(n, _)| count.get() > *n)
                {
                    top = Some((count.get(), model));
                }
            } else {
                total = Some(count.get());
            }
        }
        if batch.complete {
            let mut detail = format!("同期已统计 {} 次请求", total?);
            if let Some((_, model)) = top {
                detail.push_str(&format!("，主要模型 {model}"));
            }
            return Some(detail);
        }
    }
    None
}

pub struct Reading<'a> {
    pub fact: &'a QuotaWindowDetails,
    pub quota: &'a QuotaDetails,
    pub used: f64,
    pub at: i64,
    pub now: i64,
}

impl Reading<'_> {
    pub async fn check(
        &self,
        host: &HostClient,
        config: &Config,
        account: &AuthRuntimeAccount,
        previous: &Window,
        window: &mut Window,
    ) -> Result<(), PluginFault> {
        if previous.observed_at_ms.is_some_and(|last| last >= self.at) {
            return Ok(());
        }
        let options = &config.options;
        let id = &account.account_id;
        let name = if account.name.trim().is_empty() {
            id
        } else {
            &account.name
        };
        let render = |text: &str| config.template.render(name, text, &account.provider_id);
        let current = period(self.fact.window_seconds);
        let recovery = match current {
            Period::FiveHour => options.five_hour_recovery_alerts,
            Period::Weekly => options.weekly_recovery_alerts,
            Period::Other => false,
        };
        let plan_changed = previous
            .activity
            .plan
            .as_ref()
            .zip(account.plan_type.as_ref())
            .is_some_and(|(old, new)| old != new);
        let last = previous
            .activity
            .last_used
            .or_else(|| previous.notified.last().copied().map(f64::from));
        let reset = previous.reset_at_ms.is_some_and(|end| self.at >= end);
        let exhausted = self.fact.limit_reached || self.used >= 100.0;
        let released = (previous.activity.exhausted || last == Some(100.0)) && !exhausted;
        let lower = last.is_some_and(|used| self.used < used);
        let activity = &mut window.activity;
        if reset || (lower && previous.reset_at_ms.is_none()) || released || plan_changed {
            *activity = Activity::default();
        }
        if let Some(plan) = &account.plan_type {
            activity.plan = Some(plan.clone());
        }
        activity.exhausted = exhausted;
        if recovery && !plan_changed && !exhausted && (released || (reset && lower)) {
            let mut text = format!(
                "{}已恢复，剩余 {:.1}%",
                quota_label(self.fact),
                100.0 - self.used
            );
            for other in &self.quota.windows {
                if other.limit_id == self.fact.limit_id
                    && period(other.window_seconds) != current
                    && period(other.window_seconds) != Period::Other
                    && other.reset_at_ms.is_none_or(|end| end > self.now)
                    && let Some(used) = other
                        .used_percent
                        .filter(|used| (0.0..=100.0).contains(used))
                {
                    text.push_str(&format!("\n{}", remaining(other, used)));
                }
            }
            if let Ok(status) = admin::read_account(host, id).await {
                text.push_str(&format!("\n{}", status.status_message()));
            }
            config
                .notify(host, ("quota-recovery", id, &self.fact.key), &render(&text))
                .await?;
        }
        if options.consumption_alerts
            && self.now.saturating_sub(self.at) <= i64::from(options.consumption_minutes) * 60_000
        {
            if let Some((start, low)) = activity.increase(self.at, self.used, options) {
                let mut text = format!(
                    "{}消耗异常\n{} 分钟内已用 {low:.1}% → {:.1}%，增加 {:.1} 个百分点",
                    quota_label(self.fact),
                    options.consumption_minutes,
                    self.used,
                    self.used - low
                );
                if let Some(detail) = usage(host, id, start, self.at.saturating_add(1)).await {
                    text.push_str(&format!("\n{detail}"));
                }
                config
                    .notify(host, ("consumption", id, &self.fact.key), &render(&text))
                    .await?;
            }
        } else {
            activity.lows.clear();
        }
        activity.last_used = Some(self.used);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_increase_observes_strict_boundary_and_rearms_on_expiry() {
        let mut activity = Activity::default();
        let options = Options::default();
        let mut sample = |at, used| {
            let result = activity.increase(at, used, &options);
            activity.last_used = Some(used);
            result
        };
        assert_eq!(sample(0, 10.0), None);
        assert_eq!(sample(30_000, 30.0), None);
        assert_eq!(sample(600_000, 31.0), Some((0, 10.0)));
        assert_eq!(sample(600_001, 52.0), Some((30_000, 30.0)));
        assert_eq!(sample(605_000, 70.0), None);
        assert_eq!(sample(1_206_000, 100.0), None);
    }
}
