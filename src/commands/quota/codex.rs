use crate::output;
use color_eyre::Result;
use serde::Serialize;
use serde_json::Value;
use std::io;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

const MAX_STDOUT: u64 = 256 * 1024;
const MAX_WAIT: Duration = Duration::from_secs(15);

#[derive(Serialize)]
struct Window {
    used_percent: f64,
    window_duration_minutes: Option<u64>,
    resets_at_unix_seconds: Option<i64>,
}

#[derive(Default, Serialize)]
struct Windows {
    primary: Option<Window>,
    secondary: Option<Window>,
}

impl Windows {
    fn available(&self) -> bool {
        self.primary.is_some() || self.secondary.is_some()
    }
}

#[derive(Serialize)]
struct Report {
    source: &'static str,
    scope: &'static str,
    status: &'static str,
    reason: Option<&'static str>,
    windows: Windows,
}

pub async fn run(timeout: Duration, json: bool) -> Result<()> {
    let (windows, reason) = match tokio::time::timeout(timeout.min(MAX_WAIT), probe()).await {
        Ok(Ok(windows)) if windows.available() => (windows, None),
        Ok(Ok(windows)) => (windows, Some("no_reported_windows")),
        Ok(Err(reason)) => (Windows::default(), Some(reason)),
        Err(_) => (Windows::default(), Some("timed_out")),
    };
    let report = Report {
        source: "codex_app_server",
        scope: "local_codex_login",
        status: if reason.is_none() {
            "available"
        } else {
            "unavailable"
        },
        reason,
        windows,
    };
    if json {
        return output::print_json("quota", report);
    }

    println!("ChatGPT quota (local Codex login)");
    if let Some(reason) = reason {
        let detail = match reason {
            "codex_not_found" => "Codex was not found on PATH.",
            "request_rejected" => {
                "Codex could not read ChatGPT limits. Check the existing Codex login."
            }
            "no_reported_windows" => "Codex did not report valid quota windows.",
            "timed_out" => "The Codex quota request timed out.",
            _ => "Could not read the Codex App Server response.",
        };
        println!("Unavailable: {detail}");
    } else {
        for (label, window) in [
            ("Primary", report.windows.primary),
            ("Secondary", report.windows.secondary),
        ] {
            if let Some(window) = window {
                print!("{label}: {:.1}% used", window.used_percent);
                if let Some(duration) = window.window_duration_minutes {
                    print!(" ({duration} min window)");
                }
                if let Some(time) = window
                    .resets_at_unix_seconds
                    .and_then(|reset| chrono::DateTime::from_timestamp(reset, 0))
                {
                    print!(
                        ", reported reset at {} UTC",
                        time.format("%Y-%m-%d %H:%M:%S")
                    );
                }
                println!();
                if output::human::enabled() {
                    let remaining = 100.0 - window.used_percent;
                    println!(
                        "{}",
                        super::snapshot_bar(
                            window.used_percent,
                            &format!("{remaining:.1}% remaining")
                        )
                    );
                }
            }
        }
    }
    Ok(())
}

async fn probe() -> std::result::Result<Windows, &'static str> {
    let mut child = Command::new("codex")
        .args(["app-server", "--listen", "stdio://"])
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("CODEX_ACCESS_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                "codex_not_found"
            } else {
                "start_failed"
            }
        })?;
    let mut out = BufReader::new(
        child
            .stdout
            .take()
            .ok_or("protocol_failed")?
            .take(MAX_STDOUT),
    );
    let mut input = child.stdin.take().ok_or("protocol_failed")?;
    input
        .write_all(
            concat!(
                r#"{"method":"initialize","id":1,"params":{"clientInfo":{"name":"aix","version":""#,
                env!("CARGO_PKG_VERSION"),
                "\"}}}\n",
            )
            .as_bytes(),
        )
        .await
        .map_err(|_| "protocol_failed")?;
    if !response(&mut out, 1).await?.is_object() {
        return Err("protocol_failed");
    }
    input
        .write_all(
            concat!(
                "{\"method\":\"initialized\"}\n",
                "{\"method\":\"account/rateLimits/read\",\"id\":2}\n",
            )
            .as_bytes(),
        )
        .await
        .map_err(|_| "protocol_failed")?;
    let result = response(&mut out, 2).await?;
    Ok(parse_windows(&result))
}

async fn response(
    out: &mut (impl AsyncBufRead + Unpin),
    id: u64,
) -> std::result::Result<Value, &'static str> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = out
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| "protocol_failed")?;
        if size == 0 || line.last() != Some(&b'\n') {
            return Err("protocol_failed");
        }
        let value: Value = serde_json::from_slice(&line).map_err(|_| "protocol_failed")?;
        if value.get("method").is_some() || value["id"].as_u64() != Some(id) {
            continue;
        }
        if value.get("error").is_some() {
            return Err("request_rejected");
        }
        return value.get("result").cloned().ok_or("protocol_failed");
    }
}

fn parse_windows(result: &Value) -> Windows {
    let legacy = &result["rateLimits"];
    let bucket = if let Some(buckets) = result["rateLimitsByLimitId"].as_object() {
        let Some(codex) = buckets.get("codex") else {
            return Windows::default();
        };
        codex
    } else {
        legacy
    };
    if !matches!(bucket.get("limitId"), None | Some(Value::Null))
        && bucket["limitId"].as_str() != Some("codex")
    {
        return Windows::default();
    }

    Windows {
        primary: parse_window(&bucket["primary"]),
        secondary: parse_window(&bucket["secondary"]),
    }
}

fn parse_window(value: &Value) -> Option<Window> {
    let used_percent = value["usedPercent"].as_f64()?;
    if !(0.0..=100.0).contains(&used_percent) {
        return None;
    }
    Some(Window {
        used_percent,
        window_duration_minutes: value["windowDurationMins"]
            .as_u64()
            .filter(|n| (1..=525_600).contains(n)),
        resets_at_unix_seconds: value["resetsAt"]
            .as_i64()
            .filter(|n| (1..=253_402_300_799).contains(n)),
    })
}
