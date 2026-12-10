use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct UsageWindow {
    pub status: Option<String>,
    pub percent: Option<f64>,
    pub resets_at: Option<DateTime<Utc>>,
}

impl UsageWindow {
    pub fn percent_text(&self) -> String {
        match self.percent {
            Some(percent) if percent.is_finite() => format!("{}%", percent.round() as i64),
            _ => "--".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageSnapshot {
    pub rolling: UsageWindow,
    pub weekly: UsageWindow,
    pub monthly: UsageWindow,
    pub fetched_at: DateTime<Utc>,
}

pub fn parse_usage(data: &[u8], now: DateTime<Utc>) -> Option<UsageSnapshot> {
    let root: Value = serde_json::from_slice(data).ok()?;
    let usage = root.get("usage")?.as_object()?;
    Some(UsageSnapshot {
        rolling: parse_window(usage.get("rolling")?)?,
        weekly: parse_window(usage.get("weekly")?)?,
        monthly: parse_window(usage.get("monthly")?)?,
        fetched_at: now,
    })
}

fn parse_window(value: &Value) -> Option<UsageWindow> {
    let object = value.as_object()?;
    let percent = object
        .get("percent")
        .and_then(Value::as_f64)
        .map(|percent| percent.clamp(0.0, 100.0));
    Some(UsageWindow {
        status: object
            .get("status")
            .and_then(Value::as_str)
            .map(str::to_string),
        percent,
        resets_at: object.get("resetsAt").and_then(parse_date),
    })
}

fn parse_date(value: &Value) -> Option<DateTime<Utc>> {
    if let Some(number) = value.as_f64() {
        let seconds = if number > 10_000_000_000.0 {
            number / 1_000.0
        } else {
            number
        };
        return Utc.timestamp_opt(seconds as i64, 0).single();
    }
    let text = value.as_str()?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|date| date.with_timezone(&Utc))
}
