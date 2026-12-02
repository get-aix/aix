use crate::{error::AixError, output};
use chrono::{DateTime, SecondsFormat, Utc};
use color_eyre::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Input {
    quota: Option<BTreeMap<String, Value>>,
}

#[derive(Serialize)]
struct Bucket {
    status: &'static str,
    remaining_fraction: Option<f64>,
    remaining_amount: Option<f64>,
    reset_time: Option<String>,
}

impl Bucket {
    fn from_input(input: &Value, now: DateTime<Utc>) -> Self {
        let mut bucket = Self {
            status: "unknown",
            remaining_fraction: None,
            remaining_amount: None,
            reset_time: None,
        };
        match input.get("disabled") {
            Some(Value::Bool(true)) => {
                bucket.status = "disabled";
                return bucket;
            }
            Some(Value::Bool(false)) | Some(Value::Null) | None => {}
            Some(_) => return bucket,
        }
        let Some(reset) = input
            .get("reset_time")
            .and_then(Value::as_str)
            .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
            .map(|value| value.with_timezone(&Utc))
        else {
            // A relative countdown is not safe to interpret without capture time.
            return bucket;
        };
        bucket.reset_time = Some(reset.to_rfc3339_opts(SecondsFormat::AutoSi, true));
        if reset <= now {
            bucket.status = "expired";
            return bucket;
        }
        bucket.remaining_fraction = input
            .get("remaining_fraction")
            .and_then(Value::as_f64)
            .filter(|value| (0.0..=1.0).contains(value));
        bucket.remaining_amount = input
            .get("remaining_amount")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 0.0);
        if bucket.remaining_fraction.is_some() || bucket.remaining_amount.is_some() {
            bucket.status = "reported";
        }
        bucket
    }

    fn print(&self, id: &str) {
        print!("{id}:");
        if self.status == "reported" {
            if let Some(fraction) = self.remaining_fraction {
                print!(" {:.2}% remaining", fraction * 100.0);
            }
            if let Some(amount) = self.remaining_amount {
                print!(" {amount} reported remaining amount");
            }
        } else {
            print!(" {}", self.status);
        }
        if let Some(reset) = &self.reset_time {
            print!(" (reset {reset})");
        }
        println!();
        if output::human::enabled() && self.status == "reported" {
            if let Some(fraction) = self.remaining_fraction {
                let used = (1.0 - fraction) * 100.0;
                println!("{}", super::snapshot_bar(used, &format!("{used:.1}% used")));
            }
        }
    }
}

#[derive(Serialize)]
struct Snapshot {
    source: &'static str,
    freshness: &'static str,
    buckets: BTreeMap<String, Bucket>,
}

pub fn run(json: bool) -> Result<()> {
    let input: Input = super::statusline_input::read(|| AixError::InvalidAntigravityStatusline)?;
    let now = Utc::now();
    let snapshot = Snapshot {
        source: "antigravity_cli_statusline",
        freshness: "last_provided_snapshot_age_unknown",
        buckets: input
            .quota
            .unwrap_or_default()
            .iter()
            .filter(|(id, _)| {
                !id.is_empty()
                    && id.len() <= 80
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
            .map(|(id, value)| (id.clone(), Bucket::from_input(value, now)))
            .collect(),
    };
    if json {
        output::print_json("quota", snapshot)
    } else {
        println!("Google Antigravity CLI quota (last provided snapshot; age unknown)");
        if snapshot.buckets.is_empty() {
            println!("No quota buckets reported.");
        }
        for (id, bucket) in &snapshot.buckets {
            bucket.print(id);
        }
        Ok(())
    }
}
