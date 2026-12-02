use super::{report::format_unix, ProfileData};
use crate::cache::{
    now_secs,
    spend_history::{KeyBudgetWindow, Snapshot},
    Cache,
};
use crate::gateway::{BudgetInfo, ResetSource};
use crate::output;
use color_eyre::Result;
use serde::Serialize;

const DAY: u64 = 86_400;
const MIN_SNAPSHOTS: usize = 3;

pub(super) fn key_window(budget: &BudgetInfo, observed_at: u64) -> Option<KeyBudgetWindow> {
    let layer = budget.layers.iter().find(|layer| layer.scope == "key")?;
    // Do not infer the key's accounting window from a project/tenant limit,
    // a calendar heuristic, or a separately reported counter.
    if layer.reset_source != Some(ResetSource::Gateway) || layer.spent_usd != budget.key_spent_usd {
        return None;
    }
    let timestamp = |value: &str| {
        u64::try_from(
            chrono::DateTime::parse_from_rfc3339(value)
                .ok()?
                .timestamp(),
        )
        .ok()
    };
    let start = timestamp(layer.period_start.as_deref()?)?;
    let end = timestamp(layer.resets_at.as_deref()?)?;
    let budget_usd = layer.budget_usd.filter(|limit| *limit > 0.0)?;
    (start <= observed_at && observed_at < end).then_some(KeyBudgetWindow {
        start,
        end,
        budget_usd,
    })
}

#[derive(Serialize)]
struct ForecastReport {
    profile: ProfileData,
    #[serde(flatten)]
    outcome: Outcome,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Outcome {
    Estimated {
        observed_from: String,
        observed_until: String,
        resets_at: String,
        samples: usize,
        key_spent_usd: f64,
        key_budget_usd: f64,
        estimated_at_reset_usd: f64,
        estimated_over_budget: bool,
    },
    InsufficientData {
        reason: &'static str,
    },
}

struct Series<'a> {
    first: &'a Snapshot,
    latest: &'a Snapshot,
    window: KeyBudgetWindow,
    samples: usize,
}

fn latest_series(entries: &[Snapshot]) -> Option<Series<'_>> {
    let latest = entries.last()?;
    let window = latest.key_budget_window?;

    // Only the most recent contiguous series with the same known window
    // and cap is usable. Never step over unknown or changed metadata.
    let mut previous = latest;
    let mut samples = 1;
    for entry in entries.iter().rev().skip(1) {
        if entry.key_budget_window != Some(window) {
            break;
        }
        if entry.observed_at > previous.observed_at || entry.key_spent_usd > previous.key_spent_usd
        {
            return None;
        }
        if entry.observed_at != previous.observed_at {
            samples += 1;
        } else if entry.key_spent_usd != previous.key_spent_usd {
            return None;
        }
        previous = entry;
    }
    Some(Series {
        first: previous,
        latest,
        window,
        samples,
    })
}

fn estimate(entries: &[Snapshot], now: u64) -> Option<Outcome> {
    let Series {
        first,
        latest,
        window,
        samples,
    } = latest_series(entries)?;
    if latest.observed_at > now || now >= window.end || now - latest.observed_at > DAY {
        return None;
    }
    let span = latest.observed_at - first.observed_at;
    if samples < MIN_SNAPSHOTS || span < DAY {
        return None;
    }
    let rate = (latest.key_spent_usd - first.key_spent_usd) / span as f64;
    let estimated_at_reset_usd =
        latest.key_spent_usd + rate * (window.end - latest.observed_at) as f64;
    if !estimated_at_reset_usd.is_finite() {
        return None;
    }
    Some(Outcome::Estimated {
        observed_from: format_unix(first.observed_at)?,
        observed_until: format_unix(latest.observed_at)?,
        resets_at: format_unix(window.end)?,
        samples,
        key_spent_usd: latest.key_spent_usd,
        key_budget_usd: window.budget_usd,
        estimated_at_reset_usd,
        estimated_over_budget: estimated_at_reset_usd > window.budget_usd,
    })
}

pub(super) fn run(
    cache: &Cache,
    base_url: &str,
    api_key: &str,
    profile: ProfileData,
    json: bool,
) -> Result<()> {
    let outcome = match cache.read_spend_history(base_url, api_key) {
        Ok(Some(entries)) => estimate(&entries, now_secs()).unwrap_or(Outcome::InsufficientData {
            reason: "need_recent_consistent_key_window",
        }),
        Ok(None) => Outcome::InsufficientData {
            reason: "cache_disabled",
        },
        Err(_) => Outcome::InsufficientData {
            reason: "local_history_unavailable",
        },
    };
    if json {
        output::print_json("spend", ForecastReport { profile, outcome })?;
    } else {
        let rich = output::human::enabled();
        let name = if rich {
            output::human::sanitize(&profile.name)
        } else {
            profile.name
        };
        println!("Observed key-spend forecast · {name}");
        match outcome {
            Outcome::Estimated {
                observed_from,
                observed_until,
                resets_at,
                samples,
                key_spent_usd,
                key_budget_usd,
                estimated_at_reset_usd,
                estimated_over_budget,
            } => {
                println!("Observations   {samples} · {observed_from} to {observed_until}");
                println!(
                    "Key spend      ${key_spent_usd:.2} of ${key_budget_usd:.2} last observed"
                );
                println!("Resets         {resets_at}");
                println!(
                    "At reset       ~${estimated_at_reset_usd:.2} if the observed rate continues"
                );
                if rich {
                    let width = output::human::width().saturating_sub(15).clamp(8, 40);
                    println!(
                        "
Key budget scale ($0 to ${key_budget_usd:.2})"
                    );
                    println!(
                        "Current        {}",
                        output::human::bar(key_spent_usd, key_budget_usd, width)
                    );
                    println!(
                        "At reset       {}",
                        output::human::bar(estimated_at_reset_usd, key_budget_usd, width)
                    );
                    if estimated_over_budget {
                        println!(
                            "Estimate above the key budget by ${:.2}.",
                            estimated_at_reset_usd - key_budget_usd
                        );
                    } else {
                        println!(
                            "Estimated remaining at reset: ${:.2}.",
                            key_budget_usd - estimated_at_reset_usd
                        );
                    }
                } else if estimated_over_budget {
                    println!("Estimate above the key budget.");
                }
            }
            Outcome::InsufficientData { reason } => {
                println!("Insufficient data for a forecast ({reason}).");
                if reason == "need_recent_consistent_key_window" {
                    println!("Record at least three live observations spanning 24 hours within one known key-budget window.");
                }
            }
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct ComparisonReport {
    profile: ProfileData,
    #[serde(flatten)]
    outcome: Comparison,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Comparison {
    Observed {
        observed_from: String,
        observed_until: String,
        first_key_spent_usd: f64,
        last_key_spent_usd: f64,
        observed_increase_usd: f64,
        samples: usize,
    },
    InsufficientData {
        reason: &'static str,
    },
}

fn compare_observations(entries: &[Snapshot], now: u64) -> Option<Comparison> {
    let Series {
        first,
        latest,
        samples,
        ..
    } = latest_series(entries)?;
    if samples < 2 || latest.observed_at > now {
        return None;
    }
    Some(Comparison::Observed {
        observed_from: format_unix(first.observed_at)?,
        observed_until: format_unix(latest.observed_at)?,
        first_key_spent_usd: first.key_spent_usd,
        last_key_spent_usd: latest.key_spent_usd,
        observed_increase_usd: latest.key_spent_usd - first.key_spent_usd,
        samples,
    })
}

pub(super) fn compare(
    cache: &Cache,
    base_url: &str,
    api_key: &str,
    profile: ProfileData,
    json: bool,
) -> Result<()> {
    let outcome = match cache.read_spend_history(base_url, api_key) {
        Ok(Some(entries)) => {
            compare_observations(&entries, now_secs()).unwrap_or(Comparison::InsufficientData {
                reason: "need_two_consistent_key_window_observations",
            })
        }
        Ok(None) => Comparison::InsufficientData {
            reason: "cache_disabled",
        },
        Err(_) => Comparison::InsufficientData {
            reason: "local_history_unavailable",
        },
    };
    if json {
        output::print_json("spend", ComparisonReport { profile, outcome })?;
    } else {
        println!("Observed key-spend comparison · {}", profile.name);
        match outcome {
            Comparison::Observed {
                observed_from,
                observed_until,
                first_key_spent_usd,
                last_key_spent_usd,
                observed_increase_usd,
                samples,
            } => {
                println!("Observations   {samples} · {observed_from} to {observed_until}");
                println!("Key counter    ${first_key_spent_usd:.2} → ${last_key_spent_usd:.2}");
                println!("Difference     +${observed_increase_usd:.2} between observations; not a billing total");
            }
            Comparison::InsufficientData { reason } => {
                println!("Insufficient data for comparison ({reason}).");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1_800_000_000;
    const NOW: u64 = START + 2 * DAY;
    const WINDOW: KeyBudgetWindow = KeyBudgetWindow {
        start: START,
        end: START + 5 * DAY,
        budget_usd: 100.0,
    };

    fn observation(offset: u64, spend: f64) -> Snapshot {
        Snapshot {
            observed_at: START + offset,
            key_spent_usd: spend,
            key_budget_window: Some(WINDOW),
        }
    }

    fn consistent() -> [Snapshot; 3] {
        [
            observation(0, 0.0),
            observation(DAY, 25.0),
            observation(2 * DAY, 50.0),
        ]
    }

    #[test]
    fn estimate_projects_only_after_three_consistent_key_window_observations() {
        let series = consistent();
        let Some(Outcome::Estimated {
            estimated_at_reset_usd,
            estimated_over_budget,
            samples,
            ..
        }) = estimate(&series, NOW)
        else {
            panic!("expected estimate")
        };
        assert_eq!(samples, 3);
        assert_eq!(estimated_at_reset_usd, 125.0);
        assert!(estimated_over_budget);
        assert!(estimate(&series[1..], NOW).is_none());
    }

    #[test]
    fn estimate_rejects_resets_counter_drops_changed_caps_and_stale_observations() {
        let mut series = consistent();
        assert!(estimate(&series, NOW + DAY + 1).is_none());
        assert!(estimate(&series, WINDOW.end).is_none());
        series[1].key_spent_usd = 51.0;
        assert!(estimate(&series, NOW).is_none());

        let mut series = consistent();
        series[0].key_budget_window.as_mut().unwrap().end -= DAY;
        assert!(estimate(&series, NOW).is_none());
        series[0].key_budget_window = Some(WINDOW);
        series[0].key_budget_window.as_mut().unwrap().budget_usd = 80.0;
        assert!(estimate(&series, NOW).is_none());
        series[0].key_budget_window = Some(WINDOW);
        series[1].key_budget_window = None;
        assert!(estimate(&series, NOW).is_none());
    }

    #[test]
    fn comparison_never_crosses_a_window_or_a_counter_decrease() {
        let mut series = consistent();
        assert!(compare_observations(&series, NOW).is_some());
        // The middle observation is from another scope, so neither the
        // earlier nor the middle point can be used as the start of the series.
        series[1].key_budget_window.as_mut().unwrap().end -= DAY;
        assert!(compare_observations(&series, NOW).is_none());
        series[1].key_budget_window = Some(WINDOW);
        series[1].key_spent_usd = 99.0;
        assert!(compare_observations(&series, NOW).is_none());
    }

    #[test]
    fn duplicates_do_not_count_as_distinct_observations() {
        let series = consistent();
        assert!(estimate(&[series[0], series[0], series[2]], NOW).is_none());
        let mut conflicting = series[0];
        conflicting.key_spent_usd = 1.0;
        assert!(estimate(&[series[0], conflicting, series[1], series[2]], NOW).is_none());
    }
}
