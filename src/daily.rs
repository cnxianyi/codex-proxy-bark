//! 按日报时区划分自然日，收到 Bark 回执后记录最近发送的统计日期

use crate::{bark::Config, state::Checkpoint, usage};
use chrono::{DateTime, Days, FixedOffset, NaiveTime, Utc};
use gateway_plugin_sdk::{PluginFault, call::services::usage::UsageMetric, client::HostClient};
use serde::Deserialize;
use std::{
    io::{Error, ErrorKind},
    time::SystemTime,
};

#[derive(Deserialize)]
#[serde(default)]
pub struct Fields {
    daily_report: bool,
    daily_report_time: String,
    daily_report_utc_offset: String,
}

impl Default for Fields {
    fn default() -> Self {
        Self {
            daily_report: false,
            daily_report_time: "09:00".into(),
            daily_report_utc_offset: "+08:00".into(),
        }
    }
}

impl Fields {
    pub fn schedule(self) -> Result<Option<Schedule>, Error> {
        let time = NaiveTime::parse_from_str(&self.daily_report_time, "%H:%M")
            .ok()
            .filter(|t| t.format("%H:%M").to_string() == self.daily_report_time)
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "日报发送时间请填写 HH:MM"))?;
        let offset = self
            .daily_report_utc_offset
            .parse::<FixedOffset>()
            .ok()
            .filter(|tz| {
                tz.local_minus_utc().abs() <= 14 * 3600
                    && (tz.to_string() == self.daily_report_utc_offset
                        || self.daily_report_utc_offset == "-00:00")
            })
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::InvalidInput,
                    "日报时区请填写 UTC 偏移，例如 +08:00",
                )
            })?;
        Ok(self.daily_report.then_some(Schedule { time, offset }))
    }
}

pub struct Schedule {
    time: NaiveTime,
    offset: FixedOffset,
}

struct Period {
    date: String,
    start: DateTime<FixedOffset>,
    end: DateTime<FixedOffset>,
}

impl Schedule {
    fn period(&self, now: DateTime<Utc>) -> Option<Period> {
        let local = now.with_timezone(&self.offset);
        if local.time() < self.time {
            return None;
        }
        let end = local.with_time(NaiveTime::MIN).single()?;
        let start = end.checked_sub_days(Days::new(1))?;
        Some(Period {
            date: start.date_naive().to_string(),
            start,
            end,
        })
    }
}

pub struct Pending<'a> {
    period: Period,
    saved: Checkpoint<'a, String>,
}

pub async fn pending<'a>(
    host: &'a HostClient,
    config: &Config,
) -> Result<Option<Pending<'a>>, PluginFault> {
    let Some(period) = config
        .daily
        .as_ref()
        .and_then(|schedule| schedule.period(SystemTime::now().into()))
    else {
        return Ok(None);
    };
    let saved = Checkpoint::<String>::load(host, "daily", "last_date").await?;
    Ok((saved.value < period.date).then_some(Pending { period, saved }))
}

impl Pending<'_> {
    pub async fn send(
        mut self,
        host: &HostClient,
        config: &Config,
        accounts: &str,
    ) -> Result<(), PluginFault> {
        let period = self.period;
        let summary = usage::read(
            host,
            None,
            period.start.timestamp_millis(),
            period.end.timestamp_millis(),
        )
        .await?;
        let name = format!("{}（UTC{}）", period.date, period.start.offset());
        let content = format!("{}\n\n{accounts}", describe(&summary));
        let body = config.template.render(&name, &content, "全站");
        // 日报单独投递，不占用实时告警的合并队列和冷却时间
        config
            .push_with_title(host, "Codex Proxy 日报", &body)
            .await?;
        self.saved.save(&period.date).await
    }
}

fn describe(summary: &usage::Summary) -> String {
    use UsageMetric::*;
    let metrics = &summary.metrics;
    let values = &metrics.values;
    let mut requests = format!("请求 {} 次", summary.requests);
    if summary.requests > 0
        && let Some(success) = values.get(&SuccessCount)
    {
        let rate = success.get() as f64 / summary.requests as f64 * 100.0;
        requests.push_str(&format!("，成功率 {rate:.1}%"));
    }
    let mut lines = vec![requests];
    let outcomes = [
        (SuccessCount, "成功"),
        (FailureCount, "失败"),
        (IncompleteCount, "未完成"),
        (CancelledCount, "取消"),
    ]
    .into_iter()
    .filter_map(|(metric, label)| values.get(&metric).map(|n| format!("{label} {n}")))
    .collect::<Vec<_>>();
    if !outcomes.is_empty() {
        lines.push(outcomes.join(" · "));
    }
    let mut tokens = values
        .get(&TotalTokens)
        .map_or_else(|| "Token 总量未知".into(), |n| format!("已统计 Token {n}"));
    for (metric, label) in [(InputTokens, "输入"), (OutputTokens, "输出")] {
        if let Some(n) = values.get(&metric) {
            tokens.push_str(&format!(" · {label} {n}"));
        }
    }
    lines.push(tokens);
    if !metrics.costs.is_empty() {
        let amounts = metrics
            .costs
            .iter()
            .map(|cost| format!("{} {}", cost.amount, cost.currency))
            .collect::<Vec<_>>();
        lines.push(format!("已统计费用 {}", amounts.join("、")));
    }
    if let Some((count, model)) = &summary.top {
        lines.push(format!("主要模型 {model}（{count} 次）"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn schedule_is_opt_in_and_uses_the_previous_local_calendar_day() {
        assert!(
            Config::parse(json!({"device_key":"test"}))
                .unwrap()
                .daily
                .is_none()
        );
        let schedule = Config::parse(json!({"device_key":"test", "daily_report":true}))
            .unwrap()
            .daily
            .unwrap();
        let at = |utc: &str| schedule.period(utc.parse().unwrap());
        assert!(at("2027-01-01T00:59:59.999Z").is_none());
        let day = at("2027-01-01T01:00:00Z").unwrap();
        assert_eq!(day.date, "2026-12-31");
        assert_eq!(
            day.start.to_utc(),
            "2026-12-30T16:00:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert_eq!(
            day.end.to_utc(),
            "2026-12-31T16:00:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert_eq!(at("2027-01-01T15:59:59Z").unwrap().date, day.date);
        assert!(at("2027-01-01T16:00:00Z").is_none());
        assert_eq!(at("2027-01-02T01:00:00Z").unwrap().date, "2027-01-01");
    }

    #[test]
    fn supports_offset_minutes_and_rejects_ambiguous_settings() {
        let config = |time: &str, offset: &str| {
            Config::parse(json!({
                "device_key":"test", "daily_report":true, "daily_report_time":time,
                "daily_report_utc_offset":offset
            }))
        };
        let schedule = config("00:00", "-03:30").unwrap().daily.unwrap();
        let day = schedule
            .period("2028-03-01T03:30:00Z".parse().unwrap())
            .unwrap();
        assert_eq!(day.date, "2028-02-29");
        assert_eq!(day.start.to_rfc3339(), "2028-02-29T00:00:00-03:30");
        for time in ["24:00", "09:60", "9:00", "09:00:00", " 09:00"] {
            assert!(config(time, "+08:00").is_err());
        }
        for offset in ["+14:01", "08:00", "+0800", "UTC+8", "+08:60", "+08:00x"] {
            assert!(config("09:00", offset).is_err());
        }
    }

    #[test]
    fn zero_requests_do_not_create_a_success_rate_or_invent_token_usage() {
        let mut summary = usage::Summary {
            requests: 0,
            metrics: Default::default(),
            top: None,
        };
        summary
            .metrics
            .values
            .insert(UsageMetric::SuccessCount, 0.into());
        let text = describe(&summary);
        assert!(text.contains("请求 0 次") && !text.contains("成功率"));
        assert!(text.contains("Token 总量未知") && !text.contains("费用"));
        summary
            .metrics
            .values
            .insert(UsageMetric::TotalTokens, 0.into());
        assert!(describe(&summary).contains("已统计 Token 0"));
    }
}
