use super::{display_count, LocalBillingStatus, LocalUsageMetrics, LocalUsageReport};
use crate::output::human::{bar, sanitize, sparkline, table};
use chrono::{Days, NaiveDate};
use std::fmt::Write as _;

const MAX_TREND_DAYS: u64 = 30;
const BAR_WIDTH: usize = 10;

impl LocalUsageReport {
    pub(in crate::commands::usage) fn render_visual(&self) -> String {
        let mut out = String::new();
        let profile = self
            .profile
            .as_deref()
            .map_or_else(|| "all locally recorded profiles".to_owned(), sanitize);
        let _ = writeln!(
            out,
            "Usage · {profile}\n{} through {}",
            self.start_date, self.end_date
        );
        if let Some(message) = &self.message {
            let _ = writeln!(out, "{message}");
        }

        let counts = &self.metrics;
        let _ = writeln!(
            out,
            "\nRequests: {} · Tokens: {} · Success: {}\n{} successful · {} failed · {} incomplete",
            counts.request_count,
            display_count(counts.total_tokens),
            percent(counts.successful_requests, counts.request_count),
            counts.successful_requests,
            counts.failed_requests,
            counts.incomplete_requests
        );
        self.render_tokens(&mut out);
        if self.comparison.is_some() {
            self.render_comparison(&mut out);
        } else if !self.daily.is_empty() {
            let history = recent_daily(self);
            let max = peak(&history);
            let trend = chart(&history, max);
            let scale = display_count(max);
            let _ = writeln!(
                out,
                "\nDaily tokens · last {} days (max {scale})\n  {trend}\n  · = no known count",
                history.len()
            );
            let rows = self
                .daily
                .iter()
                .map(|row| {
                    vec![
                        row.date.clone(),
                        row.metrics.request_count.to_string(),
                        display_count(row.metrics.total_tokens),
                    ]
                })
                .collect::<Vec<_>>();
            out.push_str(&section(
                "Daily observations",
                &["DATE", "REQUESTS", "TOKENS"],
                &rows,
            ));
        }

        if let Some(grouped) = &self.grouped {
            let rows = breakdown(
                grouped
                    .rows()
                    .map(|(key, metrics)| (key.unwrap_or("(unattributed)"), metrics)),
                counts,
                false,
            );
            out.push_str(&section(
                &format!("Grouped by {}", grouped.dimension()),
                &["GROUP", "REQUESTS", "TOKENS", "REQ SHARE"],
                &rows,
            ));
        } else {
            let models = breakdown(
                self.models
                    .iter()
                    .map(|row| (row.model.as_deref().unwrap_or("unknown"), &row.metrics)),
                counts,
                true,
            );
            out.push_str(&section(
                "By model",
                &["MODEL", "REQUESTS", "TOKENS", "TOK SHARE"],
                &models,
            ));
            let tools = breakdown(
                self.tools
                    .iter()
                    .map(|row| (row.tool.as_str(), &row.metrics)),
                counts,
                false,
            );
            out.push_str(&section(
                "By tool",
                &["TOOL", "REQUESTS", "TOKENS", "REQ SHARE"],
                &tools,
            ));
            let protocols = self
                .protocols
                .iter()
                .map(|row| vec![row.protocol.clone(), row.metrics.request_count.to_string()])
                .collect::<Vec<_>>();
            out.push_str(&section(
                "By protocol",
                &["PROTOCOL", "REQUESTS"],
                &protocols,
            ));
            let runs = self
                .runs
                .iter()
                .map(|row| {
                    vec![
                        row.run_id.as_deref().unwrap_or("unscoped").to_owned(),
                        row.metrics.request_count.to_string(),
                        display_count(row.metrics.total_tokens),
                    ]
                })
                .collect::<Vec<_>>();
            out.push_str(&section("By run", &["RUN", "REQUESTS", "TOKENS"], &runs));
        }
        let completeness = &counts.usage_completeness;
        let billing = match self.billing.status {
            LocalBillingStatus::NotApplicable => "not applicable (ChatGPT plan)".to_owned(),
            LocalBillingStatus::Unavailable => "unavailable".to_owned(),
            LocalBillingStatus::Available => format!(
                "${:.6} ({})",
                self.billing.actual_spend.unwrap_or_default(),
                sanitize(
                    self.billing
                        .source
                        .as_deref()
                        .unwrap_or("authoritative source")
                )
            ),
        };
        let _ = writeln!(out, "\nUsage reporting: {} complete · {} partial · {} unavailable\nActual spend: {billing}\nSource: locally observed gateway and bridge events; direct traffic is not included.",
            completeness.complete_requests, completeness.partial_requests, completeness.unavailable_requests);
        out
    }

    fn render_tokens(&self, out: &mut String) {
        let counts = &self.metrics;
        let known_total = counts
            .input_tokens_total
            .zip(counts.output_tokens)
            .map(|(input, output)| input.saturating_add(output));
        let distribution = [
            ("Input", counts.input_tokens_total),
            ("Output", counts.output_tokens),
            ("Uncached input", counts.input_tokens_uncached),
            ("Cache read", counts.cache_read_input_tokens),
            ("Cache write", counts.cache_write_input_tokens),
        ];
        let rows: Vec<_> = distribution
            .into_iter()
            .enumerate()
            .map(|(index, (label, count))| {
                let share = if index < 2 {
                    count
                        .zip(known_total)
                        .map(|(count, total)| share(count, total))
                        .unwrap_or_else(|| "—".to_owned())
                } else {
                    "—".to_owned()
                };
                vec![label.to_owned(), display_count(count), share]
            })
            .collect();
        out.push_str(&section(
            "Token distribution",
            &["CATEGORY", "TOKENS", "IN/OUT SHARE"],
            &rows,
        ));
    }

    fn render_comparison(&self, out: &mut String) {
        let Some(comparison) = &self.comparison else {
            return;
        };
        let previous = &comparison.previous;
        let _ = writeln!(
            out,
            "\nUsage comparison · previous {} through {}",
            previous.start_date, previous.end_date
        );
        if let Some(message) = &previous.message {
            let _ = writeln!(out, "{message}");
        }
        let trustworthy = comparison.request_change.is_some();
        let changes = |prev, curr| {
            if trustworthy {
                Option::<u64>::zip(prev, curr)
                    .map(|(prev, curr)| i128::from(curr) - i128::from(prev))
            } else {
                None
            }
        };
        let prev = &previous.metrics;
        let curr = &self.metrics;
        let rows: Vec<_> = [
            (
                "Requests",
                Some(prev.request_count),
                Some(curr.request_count),
                comparison.request_change,
            ),
            (
                "Input tokens",
                prev.input_tokens_total,
                curr.input_tokens_total,
                changes(prev.input_tokens_total, curr.input_tokens_total),
            ),
            (
                "Output tokens",
                prev.output_tokens,
                curr.output_tokens,
                changes(prev.output_tokens, curr.output_tokens),
            ),
            (
                "Total tokens",
                prev.total_tokens,
                curr.total_tokens,
                comparison.total_token_change,
            ),
        ]
        .into_iter()
        .map(|(label, prior, current, delta)| {
            vec![
                label.to_owned(),
                display_count(prior),
                display_count(current),
                display_delta(delta, prior),
            ]
        })
        .collect();
        let _ = writeln!(
            out,
            "{}",
            table(&["METRIC", "PREVIOUS", "CURRENT", "CHANGE"], &rows).trim_end()
        );
        let prior = recent_daily(previous);
        let current = recent_daily(self);
        let max = peak(&prior).max(peak(&current));
        let scale = display_count(max);
        let _ = writeln!(out, "\nDaily tokens · last {} days per period (shared max {scale})\n  Previous  {}\n  Current   {}\n  · = no known count",
            current.len(), chart(&prior, max), chart(&current, max));
    }
}

fn section(title: &str, headers: &[&str], rows: &[Vec<String>]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    format!("\n{title}\n{}\n", table(headers, rows).trim_end())
}

fn display_delta(delta: Option<i128>, previous: Option<u64>) -> String {
    match (delta, previous) {
        (Some(delta), Some(prior)) if prior > 0 => {
            format!("{delta:+} ({:+.1}%)", 100.0 * delta as f64 / prior as f64)
        }
        (Some(delta), _) => format!("{delta:+}"),
        _ => "unavailable".to_owned(),
    }
}

fn breakdown<'a>(
    entries: impl Iterator<Item = (&'a str, &'a LocalUsageMetrics)>,
    totals: &LocalUsageMetrics,
    by_tokens: bool,
) -> Vec<Vec<String>> {
    let count = |metrics: &LocalUsageMetrics| {
        if by_tokens {
            metrics.total_tokens
        } else {
            Some(metrics.request_count)
        }
    };
    let mut entries: Vec<_> = entries.collect();
    entries.sort_by(|(left_name, left), (right_name, right)| {
        count(right)
            .cmp(&count(left))
            .then_with(|| left_name.cmp(right_name))
    });
    entries
        .into_iter()
        .map(|(name, metrics)| {
            let part = count(metrics)
                .zip(count(totals))
                .map(|(value, max)| share(value, max))
                .unwrap_or_else(|| "—".to_owned());
            vec![
                name.to_owned(),
                metrics.request_count.to_string(),
                display_count(metrics.total_tokens),
                part,
            ]
        })
        .collect()
}

fn percent(part: u64, whole: u64) -> String {
    if whole == 0 {
        "—".to_owned()
    } else {
        format!("{:.1}%", 100.0 * part as f64 / whole as f64)
    }
}

fn share(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "—".to_owned();
    }
    format!(
        "{} {}",
        bar(part as f64, whole as f64, BAR_WIDTH),
        percent(part, whole)
    )
}

fn peak(values: &[Option<u64>]) -> Option<u64> {
    values.iter().flatten().copied().max()
}

fn chart(values: &[Option<u64>], maximum: Option<u64>) -> String {
    sparkline(values, maximum.unwrap_or_default())
        .chars()
        .zip(values)
        .map(|(bar, value)| if value.is_some() { bar } else { '·' })
        .collect()
}

fn recent_daily(report: &LocalUsageReport) -> Vec<Option<u64>> {
    let parse = |value| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok();
    let (Some(first), Some(last)) = (parse(&report.start_date), parse(&report.end_date)) else {
        return vec![];
    };
    let days = (last - first)
        .num_days()
        .saturating_add(1)
        .clamp(0, MAX_TREND_DAYS as i64) as u64;
    let observed = report
        .daily
        .iter()
        .filter_map(|row| parse(&row.date).map(|date| (date, row.metrics.total_tokens)))
        .collect::<std::collections::BTreeMap<_, _>>();
    (0..days)
        .rev()
        .map(|ago| {
            last.checked_sub_days(Days::new(ago))
                .and_then(|date| observed.get(&date).copied().flatten())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::usage::local::{DailyUsage, LocalReportStatus, LocalUsageContext};

    fn report(first: &str, last: &str, observations: &[(&str, Option<u64>)]) -> LocalUsageReport {
        let date = |value| NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap();
        let mut report = LocalUsageReport::from_events(
            vec![],
            LocalUsageContext {
                start_date: date(first),
                end_date: date(last),
                profile: None,
                group_by: None,
                is_chatgpt: false,
                storage_unavailable: false,
                scan_incomplete: false,
                model_filter: None,
            },
        );
        report.status = LocalReportStatus::Available;
        report.message = None;
        report.daily = observations
            .iter()
            .map(|(day, total_tokens)| DailyUsage {
                date: (*day).to_owned(),
                metrics: LocalUsageMetrics {
                    total_tokens: *total_tokens,
                    ..LocalUsageMetrics::default()
                },
            })
            .collect();
        report
    }

    #[test]
    fn trend_respects_calendar_gaps_and_keeps_known_zero() {
        let report = report(
            "2026-09-01",
            "2026-09-05",
            &[("2026-09-02", Some(0)), ("2026-09-04", Some(8))],
        );
        let values = recent_daily(&report);
        assert_eq!(values, [None, Some(0), None, Some(8), None]);
        assert_eq!(chart(&values, peak(&values)), "·▁·█·");
    }

    #[test]
    fn compared_series_use_a_shared_maximum() {
        let mut current = report("2026-09-04", "2026-09-06", &[("2026-09-05", Some(8))]);
        let previous = report("2026-09-01", "2026-09-03", &[("2026-09-02", Some(4))]);
        current.compare_with(previous);

        let visible = current.render_visual();
        assert!(visible.contains("shared max 8"), "{visible}");
        assert!(visible.contains("Previous  ·▅·"), "{visible}");
        assert!(visible.contains("Current   ·█·"), "{visible}");
    }

    #[test]
    fn unavailable_or_zero_baseline_never_produces_a_percentage() {
        assert_eq!(display_delta(Some(4), Some(0)), "+4");
        assert_eq!(display_delta(None, Some(2)), "unavailable");
        assert_eq!(display_delta(Some(-5), Some(10)), "-5 (-50.0%)");
    }
}
