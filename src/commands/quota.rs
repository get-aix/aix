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

pub async fn run(
    options: GatewayRequestOptions,
    all: bool,
    config_path: Option<PathBuf>,
    json: bool,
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
    let profiles = stream::iter(names)
        .map(|name| inspect(Arc::clone(&cfg), name, timeout))
        .buffered(8)
        .collect()
        .await;
    let report = QuotaReport { profiles };
    if json {
        output::print_json("quota", report)?;
    } else {
        for row in report.profiles {
            print_profile(row);
        }
    }
    Ok(())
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

fn print_profile(row: ProfileQuota) {
    println!("{}", row.profile);
    if matches!(row.subscription, Availability::Unavailable) {
        println!("  Subscription quota: unavailable (not exposed by a supported source)");
    }
    let report = row.key_rate_limits;
    match report.status {
        Availability::Available => {
            println!(
                "  Key request cap: {}",
                per_minute(report.requests_per_minute)
            );
            println!("  Key token cap: {}", per_minute(report.tokens_per_minute));
            println!("  Live usage, remaining allowance and reset: unavailable");
        }
        Availability::Unavailable => println!("  Key rate limits: unavailable"),
        Availability::Unsupported => println!("  Key rate limits: unsupported"),
    }
}

fn per_minute(limit: Option<u64>) -> String {
    limit.map_or_else(|| "unavailable".into(), |limit| format!("{limit}/min"))
}
