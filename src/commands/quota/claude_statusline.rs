use crate::{error::AixError, output};
use color_eyre::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, IsTerminal, Read};

const MAX_INPUT_BYTES: u64 = 64 * 1024;

// Deserialize only the documented subscription fields. Unrelated status-line metadata
// is skipped, and input bytes are never included in an error or persisted.
#[derive(Deserialize)]
struct Input {
    rate_limits: Option<RateLimits>,
}

#[derive(Deserialize)]
struct RateLimits {
    five_hour: Option<WindowInput>,
    seven_day: Option<WindowInput>,
}

#[derive(Deserialize)]
struct WindowInput {
    used_percentage: Option<Value>,
    resets_at: Option<Value>,
}

#[derive(Serialize)]
struct Window {
    status: &'static str,
    used_percentage: Option<f64>,
    resets_at: Option<i64>,
}

impl Window {
    fn from_input(input: Option<WindowInput>, now: i64) -> Self {
        let reported = input.and_then(|window| {
            let percent = window.used_percentage?.as_f64()?;
            let reset = window.resets_at?.as_i64()?;
            if !(0.0..=100.0).contains(&percent) || reset <= now {
                return None;
            }
            chrono::DateTime::from_timestamp(reset, 0)?;
            Some((percent, reset))
        });
        Self {
            status: if reported.is_some() {
                "reported"
            } else {
                "unknown"
            },
            used_percentage: reported.map(|(percent, _)| percent),
            resets_at: reported.map(|(_, reset)| reset),
        }
    }

    fn print(&self, label: &str) {
        if let Some((percent, reset)) = self.used_percentage.zip(self.resets_at) {
            let reset = chrono::DateTime::from_timestamp(reset, 0)
                .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
                .unwrap_or_default();
            println!("{label}: {percent}% used (resets {reset})");
        } else {
            println!("{label}: unknown");
        }
    }
}

#[derive(Serialize)]
struct Snapshot {
    source: &'static str,
    freshness: &'static str,
    five_hour: Window,
    seven_day: Window,
}

pub fn run(json: bool) -> Result<()> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return Err(AixError::InvalidClaudeStatusline.into());
    }
    let mut bytes = Vec::new();
    stdin
        .lock()
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| AixError::InvalidClaudeStatusline)?;
    // Reject arrays (struct deserialization also accepts positional arrays).
    if bytes.len() as u64 > MAX_INPUT_BYTES
        || bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{')
    {
        return Err(AixError::InvalidClaudeStatusline.into());
    }
    let input: Input =
        serde_json::from_slice(&bytes).map_err(|_| AixError::InvalidClaudeStatusline)?;
    let (five_hour, seven_day) = input
        .rate_limits
        .map_or((None, None), |limits| (limits.five_hour, limits.seven_day));
    let now = chrono::Utc::now().timestamp();
    let snapshot = Snapshot {
        source: "claude_code_statusline",
        freshness: "last_provided_snapshot",
        five_hour: Window::from_input(five_hour, now),
        seven_day: Window::from_input(seven_day, now),
    };
    if json {
        output::print_json("quota", snapshot)
    } else {
        println!("Claude Code subscription quota (last provided snapshot)");
        snapshot.five_hour.print("5-hour window");
        snapshot.seven_day.print("7-day window");
        Ok(())
    }
}
