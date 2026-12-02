use super::{Outcome, Report};
use crate::cli::BenchSuite;
use crate::output::human::{bar, sanitize, table, width};
use std::fmt::Write as _;

pub(super) fn render(report: &Report) -> String {
    let suite = match report.suite {
        BenchSuite::Latency => "latency",
        BenchSuite::StructuredOutput => "structured output",
        BenchSuite::Streaming => "streaming",
    };
    let mut output = format!("Benchmark · {suite} · {}\n", sanitize(&report.profile));
    let _ = writeln!(
        output,
        "{} planned requests · {} models · max {} completion tokens/request",
        report.requests_planned,
        report.models.len(),
        report.max_completion_tokens_per_request,
    );

    if !report.executed {
        let models = report
            .models
            .iter()
            .map(|name| sanitize(name))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            output,
            "Models: {models}\nPlan only. No gateway was contacted."
        );
        return output;
    }

    if let Some(estimate) = report.estimated_total_usd {
        let _ = writeln!(
            output,
            "Total preflight estimate: ${estimate:.8} (not billed cost)"
        );
    }

    if matches!(report.suite, BenchSuite::Streaming) {
        let latency: Vec<_> = report
            .samples
            .iter()
            .map(|sample| {
                sample
                    .streaming
                    .as_ref()
                    .and_then(|m| m.time_to_first_text_ms)
            })
            .collect();
        let throughput: Vec<_> = report
            .samples
            .iter()
            .map(|sample| {
                sample
                    .streaming
                    .as_ref()
                    .and_then(|m| m.reported_output_tokens_per_second)
            })
            .collect();
        append_metric(
            &mut output,
            report,
            "Time to first text (lower is better)",
            latency
                .into_iter()
                .map(|value| value.map(|ms| (ms as f64, format!("{ms} ms")))),
        );
        append_metric(
            &mut output,
            report,
            "Reported output tokens/s, end-to-end (higher is better)",
            throughput
                .into_iter()
                .map(|value| value.map(|rate| (rate, format!("{rate:.2} tok/s")))),
        );
    }

    let rows = report
        .samples
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            vec![
                (index + 1).to_string(),
                sample.model.clone(),
                format!("{} ms", sample.elapsed_ms),
                sample
                    .estimated_cost_from_reported_tokens_usd
                    .map_or_else(|| "—".into(), |cost| format!("${cost:.8}")),
                if matches!(sample.outcome, Outcome::Pass) {
                    "✓ Passed".into()
                } else {
                    format!("× {}", sample.outcome.description())
                },
            ]
        })
        .collect::<Vec<_>>();
    let _ = writeln!(output, "\nResults");
    output.push_str(&table(
        &["#", "Model", "Total", "Est. cost", "Result"],
        &rows,
    ));
    output.push('\n');
    output
}

fn append_metric(
    output: &mut String,
    report: &Report,
    heading: &str,
    values: impl Iterator<Item = Option<(f64, String)>>,
) {
    let values: Vec<_> = values.collect();
    let scale = values
        .iter()
        .flatten()
        .map(|(value, _)| *value)
        .fold(0.0, f64::max);
    let bar_width = (width() / 4).clamp(5, 24);
    let rows: Vec<_> = report
        .samples
        .iter()
        .zip(values)
        .enumerate()
        .map(|(index, (sample, metric))| {
            let (value, chart) = metric.map_or_else(
                || ("unavailable".into(), "—".into()),
                |(value, label)| (label, bar(value, scale, bar_width)),
            );
            vec![(index + 1).to_string(), sample.model.clone(), value, chart]
        })
        .collect();
    let _ = writeln!(output, "\n{heading}");
    output.push_str(&table(&["#", "Model", "Value", "Scale"], &rows));
    output.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::bench::{streaming::Metrics, Sample};

    #[test]
    fn streaming_reports_exact_metric_meaning_and_omits_missing_bars() {
        let sample = |model: &str, metrics, outcome| Sample {
            model: model.to_owned(),
            outcome,
            elapsed_ms: 115,
            reported_input_tokens: None,
            reported_output_tokens: None,
            estimated_cost_from_reported_tokens_usd: None,
            streaming: metrics,
        };
        let report = Report {
            profile: "test\x1b[2J".to_owned(),
            suite: BenchSuite::Streaming,
            models: vec!["ok".into(), "failed".into()],
            requests_planned: 2,
            executed: true,
            estimated_input_tokens_per_request: 256,
            max_completion_tokens_per_request: 64,
            estimated_total_usd: Some(0.01),
            samples: vec![
                sample(
                    "ok",
                    Some(Metrics {
                        time_to_first_text_ms: Some(42),
                        reported_output_tokens_per_second: Some(80.0),
                    }),
                    Outcome::Pass,
                ),
                sample("failed", None, Outcome::StreamIncomplete),
            ],
        };

        let display = render(&report);
        assert!(display.contains("Time to first text (lower is better)"));
        assert!(display.contains("Reported output tokens/s, end-to-end"));
        assert!(display.contains("42 ms"));
        assert!(display.contains("80.00 tok/s"));
        assert_eq!(display.matches("unavailable").count(), 2);
        assert!(display.contains("stream incomplete"));
        assert!(!display.contains('\x1b'));
        assert!(display.ends_with('\n'));
    }
}
