use serde::Deserialize;
use std::io::{Error, ErrorKind};

#[derive(Deserialize)]
#[serde(default)]
pub struct Options {
    pub pool_alerts: bool,
    pub pool_thresholds: String,
    pub pool_model: String,
    pub five_hour_recovery_alerts: bool,
    pub weekly_recovery_alerts: bool,
    pub protection_recovery_alerts: bool,
    pub consumption_alerts: bool,
    pub consumption_minutes: u16,
    pub consumption_percent: u8,
    pub batch_alerts: bool,
    pub batch_minutes: u16,
    pub batch_threshold: u16,
    pub merge_notifications: bool,
    pub cooldown_minutes: u16,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            pool_alerts: false,
            pool_thresholds: "5,3,1".into(),
            pool_model: String::new(),
            five_hour_recovery_alerts: false,
            weekly_recovery_alerts: false,
            protection_recovery_alerts: false,
            consumption_alerts: false,
            consumption_minutes: 10,
            consumption_percent: 20,
            batch_alerts: false,
            batch_minutes: 5,
            batch_threshold: 3,
            merge_notifications: false,
            cooldown_minutes: 10,
        }
    }
}

impl Options {
    pub fn watch_activity(&self) -> bool {
        self.five_hour_recovery_alerts || self.weekly_recovery_alerts || self.consumption_alerts
    }

    pub fn validate(&self) -> Result<(), Error> {
        self.pool_levels()?;
        if !(1..=60).contains(&self.consumption_minutes)
            || !(1..=99).contains(&self.consumption_percent)
            || !(1..=60).contains(&self.batch_minutes)
            || !(1..=100).contains(&self.batch_threshold)
            || self.cooldown_minutes > 1440
            || self.pool_model.len() > 256
            || self.pool_model.trim() != self.pool_model
            || self.pool_model.chars().any(char::is_control)
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "请检查监控时间、阈值及上游模型 ID",
            ));
        }
        Ok(())
    }

    pub fn pool_levels(&self) -> Result<Vec<usize>, Error> {
        let invalid = || {
            Error::new(
                ErrorKind::InvalidInput,
                "账号池阈值须为 1 至 10000 的整数，多档用逗号分隔",
            )
        };
        let mut levels = vec![0];
        if self.pool_thresholds.chars().count() > 512 {
            return Err(invalid());
        }
        for part in self.pool_thresholds.split([',', '，']) {
            let value = part.trim();
            let level = value.parse::<usize>().map_err(|_| invalid())?;
            if !(1..=10000).contains(&level) || value.starts_with(['+', '0']) {
                return Err(invalid());
            }
            levels.push(level);
        }
        levels.sort_unstable();
        levels.dedup();
        Ok(levels)
    }
}
