use super::report::{format_unix, lookup_budget, CachePolicy, SpendSource};
use crate::cache::Cache;
use crate::config;
use crate::error::AixError;
use crate::gateway::identity::key_fingerprint;
use crate::output;
use crate::secrets::SecretString;
use color_eyre::Result;
use futures_util::{stream, StreamExt};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const MAX_CONCURRENT_PROFILES: usize = 8;

struct ScopedKey {
    base_url: SecretString,
    api_key: SecretString,
}

#[derive(Serialize)]
struct AllSpend {
    scope: &'static str,
    profiles: Vec<ProfileSpend>,
}

#[derive(Serialize)]
struct ProfileSpend {
    profile: String,
    #[serde(flatten)]
    outcome: Outcome,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Outcome {
    Available {
        key_spent_usd: f64,
        key_budget_usd: Option<f64>,
        key_remaining_usd: Option<f64>,
        source: SpendSource,
        fetched_at: Option<String>,
    },
    SharedKey {
        primary_profile: String,
    },
    Unsupported {
        code: &'static str,
    },
    Failed {
        code: &'static str,
    },
}

pub(super) async fn run(
    cfg: config::Config,
    json: bool,
    policy: CachePolicy,
    timeout: Duration,
) -> Result<()> {
    let cache = Cache::from_config(&cfg.cache);
    let cfg = Arc::new(cfg);
    let resolved = stream::iter(cfg.profiles.keys().cloned())
        .map(|name| {
            let cfg = Arc::clone(&cfg);
            async move {
                let profile = name.clone();
                let result = tokio::task::spawn_blocking(move || resolve(&cfg, &profile)).await;
                let selection = match result {
                    Ok(Ok(key)) => Ok(key),
                    Ok(Err(AixError::ChatGptAuthUnsupported)) => Err(Outcome::Unsupported {
                        code: "subscription_account",
                    }),
                    Ok(Err(error)) => Err(Outcome::Failed { code: error.code() }),
                    Err(_) => Err(Outcome::Failed { code: "internal" }),
                };
                (name, selection)
            }
        })
        .buffer_unordered(MAX_CONCURRENT_PROFILES)
        .collect::<BTreeMap<_, _>>()
        .await;

    let mut profiles = Vec::new();
    let mut unique = BTreeMap::<String, (String, ScopedKey)>::new();
    // The ordered map chooses the same primary profile regardless of task timing.
    for (profile, result) in resolved {
        match result {
            Err(outcome) => profiles.push(ProfileSpend { profile, outcome }),
            Ok(key) => {
                let identity =
                    key_fingerprint(key.base_url.expose_secret(), key.api_key.expose_secret());
                match unique.entry(identity) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert((profile, key));
                    }
                    std::collections::btree_map::Entry::Occupied(entry) => {
                        profiles.push(ProfileSpend {
                            profile,
                            outcome: Outcome::SharedKey {
                                primary_profile: entry.get().0.clone(),
                            },
                        });
                    }
                }
            }
        }
    }

    let mut fetched = stream::iter(unique.into_values())
        .map(|(profile, key)| {
            let cache = &cache;
            async move {
                let outcome = match lookup_budget(
                    cache,
                    key.base_url.expose_secret(),
                    key.api_key.expose_secret(),
                    policy,
                    timeout,
                )
                .await
                {
                    Ok(Some(lookup)) => {
                        let key_layer = lookup
                            .budget
                            .layers
                            .iter()
                            .find(|layer| layer.scope == "key");
                        Outcome::Available {
                            key_spent_usd: lookup.budget.key_spent_usd,
                            key_budget_usd: key_layer.and_then(|layer| layer.budget_usd),
                            key_remaining_usd: key_layer.and_then(|layer| layer.remaining_usd),
                            source: lookup.source,
                            fetched_at: format_unix(lookup.fetched_at),
                        }
                    }
                    Ok(None) => Outcome::Unsupported {
                        code: "budget_endpoint_unavailable",
                    },
                    // Error codes do not expose credentials, endpoint URLs or response bodies.
                    Err(error) => Outcome::Failed { code: error.code() },
                };
                ProfileSpend { profile, outcome }
            }
        })
        .buffer_unordered(MAX_CONCURRENT_PROFILES)
        .collect::<Vec<_>>()
        .await;
    profiles.append(&mut fetched);
    profiles.sort_unstable_by(|a, b| a.profile.cmp(&b.profile));

    let report = AllSpend {
        scope: "configured_keys",
        profiles,
    };
    if json {
        output::print_json("spend", report)?;
    } else {
        report.print_human();
    }
    Ok(())
}

fn resolve(cfg: &config::Config, profile_name: &str) -> Result<ScopedKey, AixError> {
    let profile = &cfg.profiles[profile_name];
    // Skip subscription profiles before evaluating endpoint secret sources.
    let api_key = profile.resolve_api_key()?;
    let base_url = config::resolve_base_url(profile, &cfg.endpoint)?;
    Ok(ScopedKey { base_url, api_key })
}

impl AllSpend {
    fn print_human(&self) {
        println!("Spend by configured API key (no combined total)");
        if output::human::enabled() {
            let rows = self
                .profiles
                .iter()
                .map(|row| {
                    let (amount, limit, detail) = match &row.outcome {
                        Outcome::Available {
                            key_spent_usd,
                            key_budget_usd,
                            source,
                            ..
                        } => {
                            let amount = format!("${key_spent_usd:.2}");
                            let limit = key_budget_usd
                                .map_or_else(|| "—".into(), |limit| format!("${limit:.2}"));
                            let detail = match key_budget_usd {
                                Some(limit) if *key_spent_usd > *limit => format!(
                                    "{} · over by ${:.2}",
                                    origin(*source),
                                    key_spent_usd - limit
                                ),
                                Some(limit) if *limit > 0.0 => format!(
                                    "{} · {:.0}% used",
                                    origin(*source),
                                    100.0 * key_spent_usd / limit
                                ),
                                _ => origin(*source).into(),
                            };
                            (amount, limit, detail)
                        }
                        Outcome::SharedKey { primary_profile } => (
                            "—".into(),
                            "—".into(),
                            format!("same key as {primary_profile}"),
                        ),
                        Outcome::Unsupported { code } => {
                            ("—".into(), "—".into(), format!("unsupported ({code})"))
                        }
                        Outcome::Failed { code } => {
                            ("—".into(), "—".into(), format!("failed ({code})"))
                        }
                    };
                    vec![row.profile.clone(), amount, limit, detail]
                })
                .collect::<Vec<_>>();
            println!(
                "{}",
                output::human::table(&["Profile", "Key spend", "Key budget", "State"], &rows)
            );
            return;
        }
        for row in &self.profiles {
            let detail = match &row.outcome {
                Outcome::Available {
                    key_spent_usd,
                    key_budget_usd,
                    source,
                    ..
                } => {
                    let budget = key_budget_usd.map_or(String::new(), |v| format!(" / ${v:.2}"));
                    let origin = if *source == SpendSource::Cache {
                        "cached"
                    } else {
                        "live"
                    };
                    format!("${key_spent_usd:.2}{budget} ({origin})")
                }
                Outcome::SharedKey { primary_profile } => format!("same key as {primary_profile}"),
                Outcome::Unsupported { code } => format!("unsupported ({code})"),
                Outcome::Failed { code } => format!("failed ({code})"),
            };
            println!("  {}: {detail}", row.profile);
        }
    }
}

fn origin(source: SpendSource) -> &'static str {
    if source == SpendSource::Cache {
        "cached"
    } else {
        "live"
    }
}
