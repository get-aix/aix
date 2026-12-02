use super::{display, report, ProfileData, SpendAvailability, SpendData, SpendSummary};
use crate::config::Endpoint;
use crate::gateway::identity::{self, GatewayIdentity};
use crate::output;
use color_eyre::Result;
use serde::Serialize;
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::time::Duration;

pub(crate) struct WatchOptions {
    pub(crate) interval: Duration,
    pub(crate) count: Option<NonZeroU32>,
}

#[derive(Serialize)]
struct Snapshot<'a> {
    sample: u64,
    observed_at: String,
    profile: &'a ProfileData,
    key_fingerprint: &'a str,
    gateway: GatewayIdentity,
    #[serde(flatten)]
    summary: Option<SpendSummary>,
    #[serde(flatten)]
    details: SpendData,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<&'static str>,
}

pub(super) async fn run(
    endpoint: &Endpoint,
    base_url: &str,
    api_key: &str,
    profile: &ProfileData,
    timeout: Duration,
    json: bool,
    options: WatchOptions,
) -> Result<()> {
    let key_fingerprint = identity::key_fingerprint(base_url, api_key);
    let mut sample = 1u64;
    loop {
        let outcome = report::fetch_budget(base_url, api_key, timeout).await;
        let gateway = identity::identify(
            endpoint,
            base_url,
            outcome
                .as_ref()
                .ok()
                .and_then(Option::as_ref)
                .and_then(|lookup| lookup.budget.gateway.as_deref()),
        );
        let (summary, details, error_code) = match outcome {
            Ok(Some(lookup)) => match SpendSummary::from_budget(&lookup.budget) {
                Ok(summary) => (Some(summary), SpendData::available(&lookup), None),
                Err(error) => (
                    None,
                    SpendData::unavailable(SpendAvailability::Unavailable),
                    Some(error.code()),
                ),
            },
            Ok(None) => (
                None,
                SpendData::unavailable(SpendAvailability::Unsupported),
                None,
            ),
            Err(error) => (
                None,
                SpendData::unavailable(SpendAvailability::Unavailable),
                Some(error.code()),
            ),
        };
        let report = Snapshot {
            sample,
            observed_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            profile,
            key_fingerprint: &key_fingerprint,
            gateway,
            summary,
            details,
            error_code,
        };
        if let Err(error) = emit(&report, json) {
            if is_broken_pipe(&error) {
                return Ok(());
            }
            return Err(error);
        }
        if options
            .count
            .is_some_and(|count| sample == u64::from(count.get()))
        {
            return Ok(());
        }
        // Never start the next poll before the previous one completes.
        tokio::time::sleep(options.interval).await;
        sample = sample.saturating_add(1);
    }
}

fn emit(report: &Snapshot<'_>, json: bool) -> Result<()> {
    if json {
        output::print_json_line("spend", report)
    } else {
        let mut out = io::stdout().lock();
        if report.sample > 1 {
            writeln!(out)?;
        }
        writeln!(
            out,
            "Spend snapshot {} ({})",
            report.sample, report.observed_at
        )?;
        if let Some(summary) = &report.summary {
            for line in display::spend_lines(summary.spend, summary.max_budget, "") {
                writeln!(out, "{line}")?;
            }
        } else if let Some(error_code) = report.error_code {
            writeln!(out, "Spend unavailable ({error_code})")?;
        } else {
            writeln!(out, "Spend unsupported by this gateway")?;
        }
        out.flush()?;
        Ok(())
    }
}

fn is_broken_pipe(error: &color_eyre::Report) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
        || error
            .downcast_ref::<serde_json::Error>()
            .is_some_and(|error| error.io_error_kind() == Some(io::ErrorKind::BrokenPipe))
}
