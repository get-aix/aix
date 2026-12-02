use super::{inspect_profile, resolve_credentials, GatewayData};
use crate::commands::spend::report::{CachePolicy, SpendAvailability, SpendData};
use crate::config;
use crate::error::AixError;
use crate::output;
use color_eyre::Result;
use futures_util::{stream, StreamExt};
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;

const MAX_CONCURRENT_PROFILES: usize = 8;

#[derive(Serialize)]
struct AllStatusData {
    profiles: Vec<ProfileStatus>,
}

#[derive(Serialize)]
struct ProfileStatus {
    name: String,
    #[serde(flatten)]
    outcome: ProfileOutcome,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum ProfileOutcome {
    Reachable {
        label: String,
        gateway: GatewayData,
        spend: Box<SpendData>,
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
    json_output: bool,
    policy: CachePolicy,
    timeout: Duration,
) -> Result<()> {
    let mut names: Vec<_> = cfg.profiles.keys().cloned().collect();
    names.sort_unstable();
    let cfg = Arc::new(cfg);
    let mut profiles: Vec<_> = stream::iter(names)
        .map(|name| {
            let cfg = Arc::clone(&cfg);
            async move {
                // Configured secret sources can read files or invoke subprocesses.
                // Keep this work off the executor that drives the other probes.
                let config_for_secrets = Arc::clone(&cfg);
                let name_for_secrets = name.clone();
                let credentials = tokio::task::spawn_blocking(move || {
                    resolve_credentials(&config_for_secrets, &name_for_secrets)
                })
                .await;
                let result = match credentials {
                    Ok(Ok(credentials)) => {
                        inspect_profile(&cfg, credentials, policy, timeout).await
                    }
                    Ok(Err(error)) => Err(error),
                    Err(_) => {
                        return ProfileStatus {
                            name,
                            outcome: ProfileOutcome::Failed { code: "internal" },
                        };
                    }
                };
                let outcome = match result {
                    Ok(status) => ProfileOutcome::Reachable {
                        label: status.profile.label,
                        gateway: status.gateway,
                        spend: Box::new(status.spend),
                    },
                    Err(error @ AixError::ChatGptAuthUnsupported) => {
                        ProfileOutcome::Unsupported { code: error.code() }
                    }
                    // Do not print upstream response bodies, endpoint URLs,
                    // or commands used to look up secrets in the overview.
                    Err(error) => ProfileOutcome::Failed { code: error.code() },
                };
                ProfileStatus { name, outcome }
            }
        })
        .buffer_unordered(MAX_CONCURRENT_PROFILES)
        .collect()
        .await;

    profiles.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    let status = AllStatusData { profiles };
    if json_output {
        output::print_json("status", status)?;
    } else {
        print_all_human(&status);
    }
    Ok(())
}

fn print_all_human(status: &AllStatusData) {
    println!("Profile status");
    for row in &status.profiles {
        match &row.outcome {
            ProfileOutcome::Reachable {
                label,
                gateway,
                spend,
            } => {
                let profile = if row.name == *label {
                    row.name.clone()
                } else {
                    format!("{} · {label}", row.name)
                };
                let gateway_kind = gateway
                    .gateway
                    .as_deref()
                    .map_or_else(String::new, |kind| format!("{kind} · "));
                let budget = match spend.status {
                    SpendAvailability::Available => {
                        match (spend.key_spent_usd, spend.remaining_usd) {
                            (Some(spent), Some(remaining)) => {
                                format!("${spent:.2} spent · ${remaining:.2} remaining")
                            }
                            (Some(spent), None) => format!("${spent:.2} spent"),
                            _ => "spend unavailable".into(),
                        }
                    }
                    SpendAvailability::Unsupported => "spend unsupported".into(),
                    SpendAvailability::Unavailable => "spend unavailable".into(),
                };
                println!(
                    "  {profile}: {gateway_kind}reachable · {}ms · {budget}",
                    gateway.latency_ms
                );
            }
            ProfileOutcome::Unsupported { .. } => {
                println!("  {}: unsupported (ChatGPT profile)", row.name);
            }
            ProfileOutcome::Failed { code } => {
                println!("  {}: failed ({code})", row.name);
            }
        }
    }
}
