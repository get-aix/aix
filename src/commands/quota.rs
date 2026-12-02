mod antigravity_statusline;
mod statusline_input;
pub use antigravity_statusline::run as run_antigravity_statusline;
mod claude_statusline;
pub mod codex;
pub use claude_statusline::run as run_claude_statusline;

use crate::commands::env::resolve_profile;
use crate::commands::GatewayRequestOptions;
use crate::config;
use crate::error::AixError;
use crate::gateway::{BudgetClient, KeyRateLimits};
use crate::output;
use color_eyre::Result;
use futures_util::{stream, StreamExt};
use serde::Serialize;
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Availability {
    Available,
    Unavailable,
    Unsupported,
}

#[derive(Serialize)]
struct RateReport {
    status: Availability,
    source: Option<&'static str>,
    requests_per_minute: Option<u64>,
    tokens_per_minute: Option<u64>,
}

impl RateReport {
    fn unknown(status: Availability) -> Self {
        Self {
            status,
            source: None,
            requests_per_minute: None,
            tokens_per_minute: None,
        }
    }

    fn from_key_info(limits: KeyRateLimits) -> Self {
        let reported = limits.requests_per_minute.is_some() || limits.tokens_per_minute.is_some();
        Self {
            status: if reported {
                Availability::Available
            } else {
                Availability::Unavailable
            },
            source: Some("key_info"),
            requests_per_minute: limits.requests_per_minute,
            tokens_per_minute: limits.tokens_per_minute,
        }
    }
}

#[derive(Serialize)]
struct ProfileQuota {
    profile: String,
    auth_type: &'static str,
    subscription: Availability,
    key_rate_limits: RateReport,
}

#[derive(Serialize)]
struct QuotaReport {
    profiles: Vec<ProfileQuota>,
}

#[derive(Serialize)]
struct QuotaSnapshot {
    sample: u64,
    observed_at: String,
    #[serde(flatten)]
    report: QuotaReport,
}

pub(crate) struct WatchOptions {
    pub(crate) interval: Duration,
    pub(crate) count: Option<NonZeroU32>,
}

pub async fn run(
    options: GatewayRequestOptions,
    all: bool,
    config_path: Option<PathBuf>,
    json: bool,
    watch: Option<WatchOptions>,
) -> Result<()> {
    let path = config::find_config_path(config_path.as_deref())?.ok_or(AixError::NoConfigFile)?;
    let cfg = config::load(&path)?;
    config::validate(&cfg)?;
    config::load_env_files(&cfg)?;
    let names = if all {
        let mut names: Vec<_> = cfg.profiles.keys().cloned().collect();
        names.sort();
        names
    } else {
        vec![resolve_profile(options.selection, &cfg)?]
    };
    for name in &names {
        if !cfg.profiles.contains_key(name) {
            return Err(AixError::ProfileNotFound {
                name: name.clone(),
                available_hint: config::format_available_profiles(&cfg),
            }
            .into());
        }
    }

    let cfg = Arc::new(cfg);
    let timeout = options.timeout;
    if let Some(watch) = watch {
        return watch_quota(cfg, &names, timeout, json, watch).await;
    }

    let report = collect_report(&cfg, &names, timeout).await;
    if json {
        output::print_json("quota", report)
    } else if all && output::human::enabled() {
        println!("{}", all_table(&report));
        println!("Configured API-key caps only; live use, remaining allowance and reset are unavailable.");
        Ok(())
    } else {
        Ok(print_report(&mut io::stdout().lock(), &report)?)
    }
}

async fn collect_report(
    cfg: &Arc<config::Config>,
    names: &[String],
    timeout: Duration,
) -> QuotaReport {
    let profiles = stream::iter(names.iter().cloned())
        .map(|name| inspect(Arc::clone(cfg), name, timeout))
        .buffered(8)
        .collect()
        .await;
    QuotaReport { profiles }
}

async fn watch_quota(
    cfg: Arc<config::Config>,
    names: &[String],
    timeout: Duration,
    json: bool,
    watch: WatchOptions,
) -> Result<()> {
    let mut sample = 1u64;
    loop {
        let report = collect_report(&cfg, names, timeout).await;
        let snapshot = QuotaSnapshot {
            sample,
            observed_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            report,
        };
        match print_snapshot(&snapshot, json) {
            // Pipelines such as head close stdout after consuming a sample.
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            Err(error) => return Err(error.into()),
            Ok(()) => {}
        }
        if watch
            .count
            .is_some_and(|count| sample == u64::from(count.get()))
        {
            return Ok(());
        }
        // Sleep after the report completes. Delayed requests never cause
        // a catch-up burst, and snapshots never overlap.
        tokio::time::sleep(watch.interval).await;
        sample = sample.saturating_add(1);
    }
}

fn print_snapshot(snapshot: &QuotaSnapshot, json: bool) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    if json {
        output::print_json_line_to("quota", snapshot, &mut stdout)?;
    } else {
        if snapshot.sample > 1 {
            writeln!(stdout)?;
        }
        writeln!(
            stdout,
            "Quota snapshot {} ({})",
            snapshot.sample, snapshot.observed_at
        )?;
        print_report(&mut stdout, &snapshot.report)?;
    }
    stdout.flush()
}

async fn inspect(cfg: Arc<config::Config>, profile: String, timeout: Duration) -> ProfileQuota {
    let gateway_profile = &cfg.profiles[&profile];
    let auth_type = gateway_profile.auth.auth_type();
    if gateway_profile.auth.is_chatgpt() {
        return ProfileQuota {
            profile,
            auth_type,
            // A ChatGPT subscription can have usage limits, but aix does not
            // have a supported source for this account's live counters.
            subscription: Availability::Unavailable,
            key_rate_limits: RateReport::unknown(Availability::Unsupported),
        };
    }

    let name = profile.clone();
    let credentials = tokio::task::spawn_blocking(move || {
        let profile = &cfg.profiles[&name];
        let endpoint = config::resolve_base_url(profile, &cfg.endpoint)?;
        let key = profile.resolve_api_key()?;
        Ok::<_, AixError>((endpoint, key))
    })
    .await;
    let key_rate_limits = match credentials {
        Ok(Ok((endpoint, key))) => {
            match BudgetClient::with_timeout(endpoint.expose_secret(), key.expose_secret(), timeout)
                .key_rate_limits()
                .await
            {
                Ok(limits) => RateReport::from_key_info(limits),
                Err(AixError::GatewayError {
                    status: 404 | 405 | 501,
                    ..
                }) => RateReport::unknown(Availability::Unsupported),
                // Do not leak credentials, endpoint URLs or response bodies in
                // a display that commonly scans multiple profiles at once.
                Err(_) => RateReport::unknown(Availability::Unavailable),
            }
        }
        _ => RateReport::unknown(Availability::Unavailable),
    };
    ProfileQuota {
        profile,
        auth_type,
        subscription: Availability::Unsupported,
        key_rate_limits,
    }
}

fn print_report(out: &mut impl Write, report: &QuotaReport) -> io::Result<()> {
    for row in &report.profiles {
        writeln!(out, "{}", row.profile)?;
        if matches!(row.subscription, Availability::Unavailable) {
            writeln!(
                out,
                "  Subscription quota: unavailable (not exposed by a supported source)"
            )?;
        }
        let limits = &row.key_rate_limits;
        match limits.status {
            Availability::Available => {
                writeln!(
                    out,
                    "  Key request cap: {}",
                    per_minute(limits.requests_per_minute)
                )?;
                writeln!(
                    out,
                    "  Key token cap: {}",
                    per_minute(limits.tokens_per_minute)
                )?;
                writeln!(
                    out,
                    "  Live usage, remaining allowance and reset: unavailable"
                )?;
            }
            Availability::Unavailable => writeln!(out, "  Key rate limits: unavailable")?,
            Availability::Unsupported => writeln!(out, "  Key rate limits: unsupported")?,
        }
    }
    Ok(())
}

fn per_minute(limit: Option<u64>) -> String {
    limit.map_or_else(|| "unavailable".into(), |limit| format!("{limit}/min"))
}

fn all_table(report: &QuotaReport) -> String {
    let rows = report
        .profiles
        .iter()
        .map(|row| {
            let limits = &row.key_rate_limits;
            let (requests, tokens) = match limits.status {
                Availability::Available => (
                    per_minute(limits.requests_per_minute),
                    per_minute(limits.tokens_per_minute),
                ),
                Availability::Unavailable => ("unavailable".into(), "unavailable".into()),
                Availability::Unsupported => ("—".into(), "—".into()),
            };
            let subscription = match row.subscription {
                Availability::Unavailable => "Unavailable",
                Availability::Unsupported => "—",
                Availability::Available => "Available",
            };
            vec![row.profile.clone(), requests, tokens, subscription.into()]
        })
        .collect::<Vec<_>>();
    output::human::table(
        &["Profile", "Request cap", "Token cap", "Subscription"],
        &rows,
    )
}

// Snapshot percentages and configured caps are deliberately rendered by
// different paths. Never derive utilization from a limit alone.
fn snapshot_bar(percent: f64, fraction_label: &str) -> String {
    let width = output::human::width().saturating_sub(24).clamp(8, 40);
    format!(
        "  {} {fraction_label}",
        output::human::bar(percent, 100.0, width)
    )
}
