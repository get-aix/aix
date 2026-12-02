use super::{
    budget_source, compact_line, inspect_profile, key_budget, print_status_json,
    resolve_credentials, GatewayData, Probe,
};
use crate::commands::spend::report::SpendData;
use crate::config;
use crate::error::AixError;
use crate::output::human;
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
    NotChecked {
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
    cfg: Arc<config::Config>,
    json_output: bool,
    json_lines: bool,
    probe: Probe,
    timeout: Duration,
) -> Result<()> {
    let mut names: Vec<_> = cfg.profiles.keys().cloned().collect();
    names.sort_unstable();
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
                    Ok(Ok(credentials)) => inspect_profile(&cfg, credentials, probe, timeout).await,
                    Ok(Err(error)) => Err(error),
                    Err(_) => {
                        return ProfileStatus {
                            name,
                            outcome: ProfileOutcome::Failed { code: "internal" },
                        };
                    }
                };
                let outcome = match result {
                    Ok(status) if status.gateway.latency_ms.is_none() => {
                        ProfileOutcome::NotChecked {
                            label: status.profile.label,
                            gateway: status.gateway,
                            spend: Box::new(status.spend),
                        }
                    }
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
        print_status_json(status, json_lines)?;
    } else if human::enabled() {
        print_all_visual(&status);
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
            }
            | ProfileOutcome::NotChecked {
                label,
                gateway,
                spend,
            } => {
                println!("  {}", compact_line(&row.name, label, gateway, spend));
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

fn print_all_visual(status: &AllStatusData) {
    let mut reachable = 0;
    let mut unchecked = 0;
    let mut unsupported = 0;
    let mut failed = 0;
    let rows = status
        .profiles
        .iter()
        .map(|row| match &row.outcome {
            ProfileOutcome::Reachable {
                label,
                gateway,
                spend,
            }
            | ProfileOutcome::NotChecked {
                label,
                gateway,
                spend,
            } => {
                let (health, latency) = if let Some(latency) = gateway.latency_ms {
                    reachable += 1;
                    ("✓ Reachable", format!("{latency} ms"))
                } else {
                    unchecked += 1;
                    ("— Not checked (offline)", "—".into())
                };
                let profile = if label == &row.name {
                    row.name.clone()
                } else {
                    format!("{} · {label}", row.name)
                };
                let budget = key_budget(spend, 8);
                let mut value = budget_source(spend)
                    .map_or(budget.clone(), |source| format!("{budget} · {source}"));
                if let Some(amount) = spend.remaining_usd {
                    if amount < 0.0 {
                        let scope = spend.limited_by.as_deref().unwrap_or("scope not reported");
                        value.push_str(&format!(" · ${:.2} over ({scope})", -amount));
                    } else {
                        let scope = spend.limited_by.as_deref().unwrap_or("scope not reported");
                        value.push_str(&format!(" · ${amount:.2} available ({scope})"));
                    }
                }
                let health = gateway
                    .gateway
                    .as_ref()
                    .map_or_else(|| health.into(), |kind| format!("{health} · {kind}"));
                vec![profile, health, latency, value]
            }
            ProfileOutcome::Unsupported { .. } => {
                unsupported += 1;
                vec![
                    row.name.clone(),
                    "— Unsupported (ChatGPT profile)".into(),
                    "—".into(),
                    "—".into(),
                ]
            }
            ProfileOutcome::Failed { code } => {
                failed += 1;
                vec![
                    row.name.clone(),
                    format!("× Failed ({code})"),
                    "—".into(),
                    "—".into(),
                ]
            }
        })
        .collect::<Vec<_>>();
    println!("Profiles · gateway status");
    if !rows.is_empty() {
        println!(
            "{}",
            human::table(&["Profile", "Gateway", "Latency", "Spend / budget"], &rows)
        );
    }
    println!("{reachable} reachable · {unchecked} not checked · {unsupported} unsupported · {failed} failed");
}
