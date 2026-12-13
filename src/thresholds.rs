use std::io::{Error, ErrorKind};

use serde::Deserialize;

pub struct Thresholds {
    pub legacy: u8,
    shared: Vec<u8>,
    five_hour: Vec<u8>,
    weekly: Vec<u8>,
}

#[derive(Deserialize)]
pub struct Fields {
    #[serde(default = "default_threshold")]
    threshold: u8,
    #[serde(default)]
    additional_thresholds: String,
    #[serde(default)]
    five_hour_thresholds: String,
    #[serde(default)]
    weekly_thresholds: String,
}

const fn default_threshold() -> u8 {
    90
}

fn parse_list(value: &str) -> Result<Vec<u8>, Error> {
    let invalid = || {
        Error::new(
            ErrorKind::InvalidInput,
            "阈值须为 1 至 100 的整数，多档用逗号分隔",
        )
    };
    if value.chars().count() > 512 {
        return Err(invalid());
    }
    if value.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut levels = value
        .split([',', '，'])
        .map(|field| {
            let field = field.trim();
            if !matches!(field.as_bytes().first(), Some(b'1'..=b'9')) {
                return Err(invalid());
            }
            field
                .parse::<u8>()
                .ok()
                .filter(|n| *n <= 100)
                .ok_or_else(invalid)
        })
        .collect::<Result<Vec<_>, _>>()?;
    levels.sort_unstable();
    levels.dedup();
    Ok(levels)
}

impl TryFrom<Fields> for Thresholds {
    type Error = Error;

    fn try_from(fields: Fields) -> Result<Self, Error> {
        if !(1..=100).contains(&fields.threshold) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "请保留一个 1 至 100 的基础阈值",
            ));
        }
        let mut shared = parse_list(&fields.additional_thresholds)?;
        if let Err(i) = shared.binary_search(&fields.threshold) {
            shared.insert(i, fields.threshold);
        }
        Ok(Self {
            legacy: fields.threshold,
            shared,
            five_hour: parse_list(&fields.five_hour_thresholds)?,
            weekly: parse_list(&fields.weekly_thresholds)?,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Period {
    FiveHour,
    Weekly,
    Other,
}

pub fn period(seconds: Option<u64>) -> Period {
    match seconds {
        Some(17_100..=18_900) => Period::FiveHour,
        Some(574_560..=635_040) => Period::Weekly,
        _ => Period::Other,
    }
}

impl Thresholds {
    pub fn for_window(&self, seconds: Option<u64>) -> &[u8] {
        // 与目标宿主 OpenAI Provider 的时长分类一致，主／次槽位本身不代表周期。
        match period(seconds) {
            Period::FiveHour if !self.five_hour.is_empty() => &self.five_hour,
            Period::Weekly if !self.weekly.is_empty() => &self.weekly,
            _ => &self.shared,
        }
    }
}
