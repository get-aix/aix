use crate::cache::{prompt_budget, spend_history::Snapshot, Cache};
use crate::commands::env::resolve_profile;
use crate::commands::GatewayRequestOptions;
use crate::config;
use crate::error::AixError;
use crate::gateway::identity::{self, GatewayIdentity};
use crate::gateway::BudgetInfo;
use crate::output;
use color_eyre::Result;
use report::{lookup_budget, CachePolicy, SpendAvailability, SpendData};
use serde::Serialize;
use std::path::PathBuf;

mod all;
mod forecast;
mod history;
pub(crate) mod report;
mod watch;

pub(crate) use watch::WatchOptions;

pub(crate) enum Mode {
    Current {
        all: bool,
        record: bool,
        publish_segment: bool,
        policy: CachePolicy,
    },
    History {
        window_secs: u64,
    },
    Csv {
        window_secs: u64,
    },
    Forecast,
    Compare,
    Watch(WatchOptions),
}

pub async fn run(
    options: GatewayRequestOptions,
    config_path: Option<PathBuf>,
    json: bool,
    mode: Mode,
) -> Result<()> {
    let GatewayRequestOptions { selection, timeout } = options;
    let path = config::find_config_path(config_path.as_deref())?.ok_or(AixError::NoConfigFile)?;
    let publishing = matches!(
        mode,
        Mode::Current {
            publish_segment: true,
            ..
        }
    );
    let config_file = if publishing {
        Some(
            prompt_budget::ConfigFile::capture(&path)
                .ok_or(AixError::SegmentPublicationUnavailable)?,
        )
    } else {
        None
    };
    let cfg = config::load(
        config_file
            .as_ref()
            .map_or(path.as_path(), prompt_budget::ConfigFile::path),
    )?;
    config::validate(&cfg)?;
    config::load_env_files(&cfg)?;
    if let Mode::Current {
        all: true, policy, ..
    } = mode
    {
        return all::run(cfg, json, policy, timeout).await;
    }

    let profile_name = resolve_profile(selection, &cfg)?;
    let profile = cfg
        .profiles
        .get(&profile_name)
        .ok_or_else(|| AixError::ProfileNotFound {
            name: profile_name.clone(),
            available_hint: config::format_available_profiles(&cfg),
        })?;
    if publishing && (cfg.cache.disabled || !prompt_budget::has_stable_sources(&cfg, profile)) {
        return Err(AixError::SegmentPublicationUnavailable.into());
    }
    let label = profile
        .label
        .as_ref()
        .map(|label| label.resolve())
        .transpose()?
        .unwrap_or_else(|| profile_name.clone());

    let base_url = config::resolve_base_url(profile, &cfg.endpoint)?;
    let api_key = profile.resolve_api_key()?;
    let base_url = base_url.expose_secret();
    let api_key = api_key.expose_secret();
    let cache = Cache::from_config(&cfg.cache);
    let profile = ProfileData {
        name: profile_name,
        label,
    };
    let (policy, record) = match mode {
        Mode::Current { policy, record, .. } => (policy, record),
        Mode::History { window_secs } => {
            let format = if json {
                history::Format::Json
            } else {
                history::Format::Human
            };
            return history::run(&cache, base_url, api_key, profile, format, window_secs);
        }
        Mode::Csv { window_secs } => {
            return history::run(
                &cache,
                base_url,
                api_key,
                profile,
                history::Format::Csv,
                window_secs,
            );
        }
        Mode::Forecast => return forecast::run(&cache, base_url, api_key, profile, json),
        Mode::Compare => return forecast::compare(&cache, base_url, api_key, profile, json),
        Mode::Watch(options) => {
            return watch::run(
                &cfg.endpoint,
                base_url,
                api_key,
                &profile,
                timeout,
                json,
                options,
            )
            .await;
        }
    };

    // A gateway without the native budget endpoint is a capability gap, not a
    // failure: report it instead of failing scripts that scan spend across
    // profiles. Other gateway errors keep their exit codes.
    let lookup = lookup_budget(&cache, base_url, api_key, policy, timeout).await?;

    if let Some(config_file) = config_file {
        let binding = config_file.bind(&profile.name);
        let sample = lookup.as_ref().and_then(|lookup| {
            let window = forecast::key_window(&lookup.budget, lookup.fetched_at)?;
            Some(prompt_budget::Sample {
                observed_at: lookup.fetched_at,
                resets_at: window.end,
                remaining_usd: window.budget_usd - lookup.budget.key_spent_usd,
            })
        });
        cache
            .publish_prompt_budget(&binding, sample)
            .map_err(|_| AixError::SegmentPublicationUnavailable)?;
    }

    let gateway = identity::identify(
        &cfg.endpoint,
        base_url,
        lookup
            .as_ref()
            .and_then(|lookup| lookup.budget.gateway.as_deref()),
    );
    let key_fingerprint = identity::key_fingerprint(base_url, api_key);

    let Some(lookup) = lookup else {
        if json {
            output::print_json(
                "spend",
                SpendJson {
                    summary: None,
                    details: SpendData::unavailable(SpendAvailability::Unsupported),
                    profile,
                    key_fingerprint,
                    gateway,
                },
            )?;
        } else {
            println!("Spend unsupported by this gateway");
        }
        return Ok(());
    };

    let summary = SpendSummary::from_budget(&lookup.budget)?;
    if record && lookup.source == report::SpendSource::Live {
        // History is best-effort, just like the normal response cache. Do
        // not let a local cache error turn a live spend query into a failure.
        let _ = cache.record_spend_snapshot(
            base_url,
            api_key,
            Snapshot {
                observed_at: lookup.fetched_at,
                key_spent_usd: lookup.budget.key_spent_usd,
                key_budget_window: forecast::key_window(&lookup.budget, lookup.fetched_at),
            },
        );
    }
    if json {
        output::print_json(
            "spend",
            SpendJson {
                summary: Some(summary),
                details: SpendData::available(&lookup),
                profile,
                key_fingerprint,
                gateway,
            },
        )?;
    } else {
        let cached_at = (lookup.source == report::SpendSource::Cache).then_some(lookup.fetched_at);
        print_human(&summary, cached_at);
    }
    Ok(())
}

/// `spend.data`: the original `spend`/`max_budget` summary (present only when
/// a budget is available) plus the same budget object as `status.data.spend`,
/// and the non-secret profile, key, and gateway identity.
#[derive(Serialize)]
struct SpendJson {
    #[serde(flatten)]
    summary: Option<SpendSummary>,
    #[serde(flatten)]
    details: SpendData,
    profile: ProfileData,
    key_fingerprint: String,
    gateway: GatewayIdentity,
}

#[derive(Serialize)]
pub(crate) struct ProfileData {
    pub(crate) name: String,
    pub(crate) label: String,
}

#[derive(Serialize)]
struct SpendSummary {
    spend: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_budget: Option<f64>,
}

impl SpendSummary {
    fn from_budget(budget: &BudgetInfo) -> Result<Self, AixError> {
        if budget.remaining_usd.is_none() {
            return Ok(Self {
                spend: budget.key_spent_usd,
                max_budget: None,
            });
        }

        // Keep one coherent spent/limit pair. Never combine key spend with a
        // shared layer's remaining balance to invent a maximum budget.
        let layer = budget
            .layers
            .iter()
            .find(|layer| {
                Some(layer.scope.as_str()) == budget.limited_by.as_deref()
                    && layer.budget_usd.is_some()
            })
            .ok_or(AixError::GatewayProtocolError(
                "gateway did not report the limiting budget layer",
            ))?;
        Ok(Self {
            spend: layer.spent_usd,
            max_budget: layer.budget_usd,
        })
    }
}

fn print_human(summary: &SpendSummary, cached_at: Option<u64>) {
    let cache_suffix = cached_at.map_or(String::new(), |time| {
        let age = crate::cache::now_secs().saturating_sub(time);
        format!("  ·  cached {}", format_age(age))
    });

    for line in display::spend_lines(summary.spend, summary.max_budget, &cache_suffix) {
        println!("{line}");
    }
}

pub(crate) fn format_age(age_secs: u64) -> String {
    match age_secs {
        0..=59 => format!("{age_secs}s ago"),
        60..=3599 => format!("{}m ago", age_secs / 60),
        3600..=86399 => format!("{}h ago", age_secs / 3600),
        _ => format!("{}d ago", age_secs / 86400),
    }
}
pub(crate) mod display;
