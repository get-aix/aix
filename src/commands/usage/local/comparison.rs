use super::{display_count, LocalReportStatus, LocalUsageReport};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Comparison {
    pub(super) previous: Box<LocalUsageReport>,
    pub(super) request_change: Option<i128>,
    pub(super) total_token_change: Option<i128>,
}

impl LocalUsageReport {
    pub(crate) fn compare_with(&mut self, previous: Self) {
        let readable = |status: &LocalReportStatus| {
            matches!(
                status,
                LocalReportStatus::Available | LocalReportStatus::Empty
            )
        };
        let reliable = readable(&self.status) && readable(&previous.status);
        let (request_change, total_token_change) = if reliable {
            (
                Some(
                    i128::from(self.metrics.request_count)
                        - i128::from(previous.metrics.request_count),
                ),
                self.metrics
                    .total_tokens
                    .zip(previous.metrics.total_tokens)
                    .map(|(current, prior)| i128::from(current) - i128::from(prior)),
            )
        } else {
            (None, None)
        };
        self.comparison = Some(Comparison {
            previous: Box::new(previous),
            request_change,
            total_token_change,
        });
    }
}

impl Comparison {
    pub(super) fn print_human(&self) {
        println!(
            "Previous {} through {}",
            self.previous.start_date, self.previous.end_date
        );
        if let Some(message) = &self.previous.message {
            println!("  {message}");
        }
        println!(
            "  {} requests, {} total tokens",
            self.previous.metrics.request_count,
            display_count(self.previous.metrics.total_tokens)
        );
        println!(
            "  Observed change: {} requests, {} total tokens",
            display_change(self.request_change),
            display_change(self.total_token_change)
        );
    }
}

fn display_change(change: Option<i128>) -> String {
    change.map_or_else(|| "unavailable".into(), |value| format!("{value:+}"))
}
