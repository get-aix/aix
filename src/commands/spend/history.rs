use super::report::format_unix;
use super::ProfileData;
use crate::cache::{now_secs, Cache};
use crate::output;
use color_eyre::Result;
use serde::Serialize;

mod plot;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Coverage {
    ObservedSnapshots,
    NoSnapshots,
    CacheDisabled,
    LocalHistoryUnavailable,
}

#[derive(Serialize)]
struct HistoryReport {
    profile: ProfileData,
    window_secs: u64,
    coverage: Coverage,
    snapshots: Vec<HistoryPoint>,
}

#[derive(Serialize)]
struct HistoryPoint {
    observed_at: String,
    key_spent_usd: f64,
}

pub(super) enum Format {
    Human,
    Json,
    Csv,
}

pub(super) fn run(
    cache: &Cache,
    base_url: &str,
    api_key: &str,
    profile: ProfileData,
    format: Format,
    window_secs: u64,
) -> Result<()> {
    let now = now_secs();
    let start = now.saturating_sub(window_secs);
    let mut snapshots = Vec::new();
    let coverage = match cache.read_spend_history(base_url, api_key) {
        Ok(Some(entries)) => {
            snapshots.extend(entries.into_iter().filter_map(|entry| {
                (start..=now)
                    .contains(&entry.observed_at)
                    .then(|| format_unix(entry.observed_at))
                    .flatten()
                    .map(|observed_at| HistoryPoint {
                        observed_at,
                        key_spent_usd: entry.key_spent_usd,
                    })
            }));
            if snapshots.is_empty() {
                Coverage::NoSnapshots
            } else {
                Coverage::ObservedSnapshots
            }
        }
        Ok(None) => Coverage::CacheDisabled,
        Err(_) => Coverage::LocalHistoryUnavailable,
    };
    let report = HistoryReport {
        profile,
        window_secs,
        coverage,
        snapshots,
    };
    match format {
        Format::Json => output::print_json("spend", report)?,
        Format::Human => print_human(&report),
        Format::Csv => {
            // Timestamps and numbers are already canonical: no profile
            // labels, upstream strings, or spreadsheet formula inputs.
            println!("observed_at,key_spent_usd");
            for snapshot in report.snapshots {
                println!("{},{}", snapshot.observed_at, snapshot.key_spent_usd);
            }
            if matches!(report.coverage, Coverage::LocalHistoryUnavailable) {
                eprintln!("The local spend history could not be read.");
            }
        }
    }
    Ok(())
}

fn print_human(report: &HistoryReport) {
    let rich = output::human::enabled();
    let name = if rich {
        output::human::sanitize(&report.profile.name)
    } else {
        report.profile.name.clone()
    };
    println!("Observed key spend · {name}");
    match report.coverage {
        Coverage::NoSnapshots => println!(
            "No live spend snapshots in this window. Run `aix spend <PROFILE> --record --refresh` to record one."
        ),
        Coverage::CacheDisabled => {
            println!("Spend history is disabled because caching is disabled.")
        }
        Coverage::LocalHistoryUnavailable => println!("The local spend history could not be read."),
        Coverage::ObservedSnapshots => {
            if rich {
                if let Some(chart) = plot::overview(&report.snapshots, output::human::width()) {
                    println!("{chart}");
                    return;
                }
            }
            println!("Timestamp (UTC)             Key spend");
            for snapshot in &report.snapshots {
                println!(
                    "  {}        ${:.2}",
                    snapshot.observed_at, snapshot.key_spent_usd
                );
            }
            println!();
            println!("Observed cumulative gateway counters only. Resets can lower values; these are not daily totals.");
        }
    }
}
