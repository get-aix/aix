use crate::cache::Cache;
use crate::cli::ErrorFormat;
use crate::commands::env::resolve_profile;
use crate::commands::spend::format_age;
use crate::commands::spend::report::{
    cached_budget, lookup_budget, CachePolicy, SpendAvailability, SpendData, SpendSource,
};
use crate::commands::spend::ProfileData;
use crate::commands::GatewayRequestOptions;
use crate::config;
use crate::error::AixError;
use crate::gateway::identity::{self, DetectedFrom};
use crate::gateway::openai::OpenAiClient;
use crate::output::{self, human};
use crate::secrets::SecretString;
use color_eyre::Result;
use serde::Serialize;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod all;

pub(crate) struct DisplayOptions {
    pub(crate) all: bool,
    pub(crate) compact: bool,
    pub(crate) watch: Option<Duration>,
    pub(crate) watch_count: Option<NonZeroUsize>,
    pub(crate) error_format: ErrorFormat,
}

#[derive(Clone, Copy)]
pub(crate) enum Probe {
    Live(CachePolicy),
    Offline,
}

pub async fn run(
    options: GatewayRequestOptions,
    display: DisplayOptions,
    config_path: Option<PathBuf>,
    json_output: bool,
    probe: Probe,
) -> Result<()> {
    let GatewayRequestOptions { selection, timeout } = options;
    let path = config::find_config_path(config_path.as_deref())?.ok_or(AixError::NoConfigFile)?;
    let cfg = config::load(&path)?;
    config::validate(&cfg)?;
    config::load_env_files(&cfg)?;

    let profile = (!display.all)
        .then(|| resolve_profile(selection, &cfg))
        .transpose()?;
    let cfg = Arc::new(cfg);
    let mut remaining = display.watch_count.map(NonZeroUsize::get);
    let watch = display.watch.is_some();

    loop {
        if watch && !json_output {
            let at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            println!("Status at {at}");
        }
        let result = if let Some(profile) = &profile {
            run_one(
                &cfg,
                profile,
                json_output,
                watch,
                display.compact,
                probe,
                timeout,
            )
            .await
        } else {
            all::run(Arc::clone(&cfg), json_output, watch, probe, timeout).await
        };

        if let Some(count) = &mut remaining {
            *count -= 1;
        }
        let Some(interval) = display.watch.filter(|_| remaining != Some(0)) else {
            return result;
        };
        if let Err(error) = result {
            if display.error_format == ErrorFormat::Json {
                output::print_json_error("status", &error);
            } else {
                eprintln!(
                    "Status sample failed ({}); will retry",
                    crate::error::error_code(&error)
                );
            }
        }
        // Wait after the request finishes so slow gateways cannot create a
        // backlog of overlapping probes.
        tokio::time::sleep(interval).await;
    }
}

async fn run_one(
    cfg: &config::Config,
    profile: &str,
    json_output: bool,
    json_lines: bool,
    compact: bool,
    probe: Probe,
    timeout: Duration,
) -> Result<()> {
    let credentials = resolve_credentials(cfg, profile)?;
    let status = inspect_profile(cfg, credentials, probe, timeout).await?;
    if json_output {
        print_status_json(status, json_lines)?;
    } else if compact {
        println!(
            "{}",
            compact_line(
                &status.profile.name,
                &status.profile.label,
                &status.gateway,
                &status.spend
            )
        );
    } else if human::enabled() {
        print_visual(&status);
    } else {
        print_human(&status);
    }
    Ok(())
}

fn print_status_json<T: Serialize>(data: T, json_lines: bool) -> Result<()> {
    if json_lines {
        output::print_json_line("status", data)
    } else {
        output::print_json("status", data)
    }
}

struct Credentials {
    profile: ProfileData,
    base_url: SecretString,
    api_key: SecretString,
}

fn resolve_credentials(cfg: &config::Config, profile_name: &str) -> Result<Credentials, AixError> {
    let profile = cfg
        .profiles
        .get(profile_name)
        .ok_or_else(|| AixError::ProfileNotFound {
            name: profile_name.to_owned(),
            available_hint: config::format_available_profiles(cfg),
        })?;
    let label = profile
        .label
        .as_ref()
        .map(|label| label.resolve())
        .transpose()?
        .unwrap_or_else(|| profile_name.to_owned());
    Ok(Credentials {
        profile: ProfileData {
            name: profile_name.to_owned(),
            label,
        },
        base_url: config::resolve_base_url(profile, &cfg.endpoint)?,
        api_key: profile.resolve_api_key()?,
    })
}

async fn inspect_profile(
    cfg: &config::Config,
    credentials: Credentials,
    probe: Probe,
    timeout: Duration,
) -> Result<StatusData, AixError> {
    let base_url = credentials.base_url.expose_secret();
    let api_key = credentials.api_key.expose_secret();

    let cache = Cache::from_config(&cfg.cache);
    let (latency_ms, lookup) = match probe {
        Probe::Offline => (
            None,
            Ok(cached_budget(
                &cache,
                base_url,
                api_key,
                crate::cache::Freshness::AnyAge,
            )),
        ),
        Probe::Live(policy) => {
            let started_at = Instant::now();
            OpenAiClient::with_timeout(base_url, api_key, timeout)
                .models()
                .await?;
            let latency_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
            (
                Some(latency_ms),
                lookup_budget(&cache, base_url, api_key, policy, timeout).await,
            )
        }
    };
    let (spend, reported_gateway) = match lookup {
        Ok(Some(lookup)) => (SpendData::available(&lookup), lookup.budget.gateway.clone()),
        Ok(None) if latency_ms.is_some() => {
            (SpendData::unavailable(SpendAvailability::Unsupported), None)
        }
        Ok(None) => (SpendData::unavailable(SpendAvailability::Unavailable), None),
        Err(AixError::HttpError(error)) if error.is_timeout() => {
            return Err(AixError::HttpError(error))
        }
        Err(AixError::GatewayProtocolError(message)) => {
            return Err(AixError::GatewayProtocolError(message))
        }
        Err(_) => (SpendData::unavailable(SpendAvailability::Unavailable), None),
    };
    let gateway = identity::identify(&cfg.endpoint, base_url, reported_gateway.as_deref());
    Ok(StatusData {
        profile: credentials.profile,
        gateway: GatewayData {
            gateway: gateway.gateway,
            provider: gateway.provider,
            detected_from: gateway.detected_from,
            status: if latency_ms.is_some() {
                "reachable"
            } else {
                "not_checked"
            },
            authentication_status: if latency_ms.is_some() {
                "authenticated"
            } else {
                "not_checked"
            },
            latency_ms,
        },
        key_suffix: key_suffix(api_key),
        key_fingerprint: identity::key_fingerprint(base_url, api_key),
        spend,
    })
}

#[derive(Serialize)]
struct StatusData {
    profile: ProfileData,
    gateway: GatewayData,
    key_suffix: Option<String>,
    key_fingerprint: String,
    spend: SpendData,
}

#[derive(Serialize)]
struct GatewayData {
    gateway: Option<String>,
    provider: Option<String>,
    detected_from: Option<DetectedFrom>,
    status: &'static str,
    authentication_status: &'static str,
    latency_ms: Option<u64>,
}

fn key_suffix(api_key: &str) -> Option<String> {
    let mut characters = api_key.chars().rev();
    let suffix: String = characters
        .by_ref()
        .take(4)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    (characters.next().is_some()).then_some(suffix)
}

fn print_visual(status: &StatusData) {
    let name = &status.profile.name;
    let label = &status.profile.label;
    println!("Gateway status · {}", human::sanitize(name));
    let gateway = &status.gateway;
    let mut rows = vec![vec![
        "Gateway".into(),
        if gateway.latency_ms.is_some() {
            "✓ Reachable".into()
        } else {
            "— Not checked (offline)".into()
        },
    ]];
    if name != label {
        rows.push(vec!["Profile label".into(), label.clone()]);
    }
    if let Some(kind) = &gateway.gateway {
        rows.push(vec!["Gateway type".into(), kind.clone()]);
    }
    if let Some(provider) = &gateway.provider {
        rows.push(vec!["Provider".into(), provider.clone()]);
    }
    if let Some(latency) = gateway.latency_ms {
        rows.push(vec!["Latency".into(), format!("{latency} ms")]);
        rows.push(vec!["Authentication".into(), "✓ Authenticated".into()]);
    }
    rows.push(vec![
        "Key".into(),
        status
            .key_suffix
            .as_ref()
            .map_or_else(|| "Redacted".into(), |suffix| format!("sk-...{suffix}")),
    ]);
    let spend = &status.spend;
    rows.push(vec!["Key spend".into(), key_budget(spend, 16)]);
    if let Some(amount) = spend.remaining_usd {
        let scope = spend.limited_by.as_deref().unwrap_or("scope not reported");
        let value = if amount.is_sign_negative() {
            format!("Over by ${:.2} · {scope}", -amount)
        } else {
            format!("${amount:.2} available · {scope}")
        };
        rows.push(vec!["Available".into(), value]);
    }
    if let Some(expires_at) = &spend.expires_at {
        rows.push(vec!["Expires".into(), expires_at.clone()]);
    }
    if let Some(source) = budget_source(spend) {
        rows.push(vec!["Budget source".into(), source]);
    }
    println!("{}", human::table(&["Check", "Result"], &rows));
}

// Do not derive key utilization from available spend: its limiting layer may be
// the project or tenant budget. Both sides of the ratio must be from the key.
fn key_budget(spend: &SpendData, width: usize) -> String {
    match spend.status {
        SpendAvailability::Available => {}
        SpendAvailability::Unsupported => return "Unsupported".into(),
        SpendAvailability::Unavailable => return "Unavailable".into(),
    }
    let Some(spent) = spend.key_spent_usd.filter(|spent| spent.is_finite()) else {
        return "Unavailable".into();
    };
    let key = spend
        .layers
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|layer| layer.scope == "key");
    let Some((budget, key_spent)) = key.and_then(|key| {
        key.budget_usd
            .filter(|cap| {
                cap.is_finite() && *cap > 0.0 && key.spent_usd.is_finite() && key.spent_usd >= 0.0
            })
            .map(|cap| (cap, key.spent_usd))
    }) else {
        return format!("${spent:.2} spent");
    };
    let percentage = key_spent / budget * 100.0;
    if !percentage.is_finite() {
        return format!("${key_spent:.2} / ${budget:.2} · Over budget");
    }
    let bar = human::bar(key_spent, budget, width);
    format!(
        "{} · ${key_spent:.2} / ${budget:.2} · {percentage:.0}%{}",
        bar,
        if key_spent > budget { " (over)" } else { "" }
    )
}

fn budget_source(spend: &SpendData) -> Option<String> {
    match spend.cache.source {
        SpendSource::Cache => Some(format!(
            "Cached {}",
            format_age(spend.cache.age_seconds.unwrap_or_default())
        )),
        SpendSource::Live => Some("Live".into()),
        SpendSource::None => None,
    }
}

fn print_human(status: &StatusData) {
    let profile = if status.profile.name == status.profile.label {
        status.profile.name.clone()
    } else {
        format!("{} · {}", status.profile.name, status.profile.label)
    };
    println!("Profile     {profile}");

    let mut metadata = Vec::new();
    if let Some(gateway) = &status.gateway.gateway {
        metadata.push(gateway.clone());
    }
    if let Some(provider) = &status.gateway.provider {
        metadata.push(format!("provider={provider}"));
    }
    let metadata = if metadata.is_empty() {
        String::new()
    } else {
        format!("{} · ", metadata.join(" · "))
    };
    if let Some(latency_ms) = status.gateway.latency_ms {
        println!(
            "Gateway     {metadata}{} · {} · {latency_ms}ms",
            status.gateway.status, status.gateway.authentication_status,
        );
    } else {
        println!("Gateway     {metadata}not checked (offline)");
    }

    match &status.key_suffix {
        Some(suffix) => println!("Key         sk-...{suffix}"),
        None => println!("Key         redacted"),
    }

    match status.spend.status {
        SpendAvailability::Available => print_spend_human(&status.spend),
        SpendAvailability::Unsupported => println!("Spend       unsupported"),
        SpendAvailability::Unavailable => println!("Spend       unavailable"),
    }
}

fn compact_line(name: &str, label: &str, gateway: &GatewayData, spend: &SpendData) -> String {
    let profile = if name == label {
        name.to_owned()
    } else {
        format!("{name} · {label}")
    };
    let gateway_kind = gateway
        .gateway
        .as_deref()
        .map_or_else(String::new, |kind| format!("{kind} · "));
    let health = gateway.latency_ms.map_or_else(
        || "not checked (offline)".into(),
        |latency| format!("reachable · {latency}ms"),
    );
    let budget = match spend.status {
        SpendAvailability::Available => match (spend.key_spent_usd, spend.remaining_usd) {
            (Some(spent), Some(remaining)) => {
                format!("${spent:.2} spent · ${remaining:.2} remaining")
            }
            (Some(spent), None) => format!("${spent:.2} spent"),
            _ => "spend unavailable".into(),
        },
        SpendAvailability::Unsupported => "spend unsupported".into(),
        SpendAvailability::Unavailable => "spend unavailable".into(),
    };
    let freshness = if spend.cache.source == SpendSource::Cache {
        format!(
            " · cached {}",
            format_age(spend.cache.age_seconds.unwrap_or_default())
        )
    } else {
        String::new()
    };
    format!("{profile}: {gateway_kind}{health} · {budget}{freshness}")
}

fn print_spend_human(spend: &SpendData) {
    let cache_suffix = match spend.cache.source {
        SpendSource::Cache => format!(
            " · cached {}",
            format_age(spend.cache.age_seconds.unwrap_or_default())
        ),
        SpendSource::Live => " · live".to_string(),
        SpendSource::None => String::new(),
    };

    let Some(key_spent_usd) = spend.key_spent_usd else {
        println!("Spend       unavailable");
        return;
    };
    println!();
    for line in crate::commands::spend::display::budget_lines(
        key_spent_usd,
        spend.remaining_usd,
        spend.limited_by.as_deref(),
        spend.layers.as_deref().unwrap_or_default(),
        spend.expires_at.as_deref(),
        &cache_suffix,
    ) {
        println!("{line}");
    }
}
