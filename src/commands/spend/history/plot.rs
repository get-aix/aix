use super::HistoryPoint;
use chrono::{DateTime, Utc};
use std::fmt::Write as _;
use textplots::{Chart, LabelBuilder, LabelFormat, Plot, Shape};

pub(super) fn overview(samples: &[HistoryPoint], width: usize) -> Option<String> {
    // At narrow widths the original exact-value list is more useful.
    if width < 46 || samples.len() < 2 {
        return None;
    }
    let mut observations = samples
        .iter()
        .map(|sample| {
            let time = DateTime::parse_from_rfc3339(&sample.observed_at).ok()?;
            Some((time.timestamp(), sample.key_spent_usd))
        })
        .collect::<Option<Vec<_>>>()?;
    observations.sort_by_key(|(time, _)| *time);

    let &(first_time, first_amount) = observations.first()?;
    let &(last_time, last_amount) = observations.last()?;
    let elapsed = last_time - first_time;
    if elapsed == 0 {
        return None;
    }
    let max = observations
        .iter()
        .map(|(_, amount)| *amount)
        .fold(0.01_f64, f64::max);
    // Keep coordinate math bounded even for gateway counters above f32::MAX.
    let points = normalized_points(&observations, first_time, elapsed, max);
    let shape = Shape::Points(&points);
    let columns = width.saturating_sub(14).clamp(24, 76);
    let mut chart = Chart::new_with_y_range((columns * 2) as u32, 24, 0.0, 1.0, 0.0, 1.0);
    let chart = chart
        .x_label_format(LabelFormat::Custom(Box::new(move |x| {
            let timestamp = if x == 0.0 { first_time } else { last_time };
            DateTime::<Utc>::from_timestamp(timestamp, 0)
                .map(|time| time.format("%b %d %H:%M").to_string())
                .unwrap_or_default()
        })))
        .y_label_format(LabelFormat::Custom(Box::new(move |y| {
            let value = f64::from(y) * max;
            if value >= 1.0e8 {
                format!("${value:.2e}")
            } else {
                format!("${value:.2}")
            }
        })))
        .lineplot(&shape);
    chart.axis();
    chart.figures();
    let mut rendered = format!(
        "Cumulative key spend · observations on a linear UTC time axis\n{chart}\nFirst observed ${first_amount:.2} · last observed ${last_amount:.2} · {} observations",
        observations.len()
    );
    let drops = observations
        .windows(2)
        .filter(|pair| pair[1].1 < pair[0].1)
        .collect::<Vec<_>>();
    if !drops.is_empty() {
        let _ = write!(
            rendered,
            "\nCounter decreases (possible resets): {}",
            drops.len()
        );
        for pair in drops.iter().rev().take(3).rev() {
            if let Some(time) = DateTime::<Utc>::from_timestamp(pair[1].0, 0) {
                let _ = write!(
                    rendered,
                    "\n  {}: ${:.2} → ${:.2}",
                    time.format("%Y-%m-%d %H:%M UTC"),
                    pair[0].1,
                    pair[1].1
                );
            }
        }
        if drops.len() > 3 {
            rendered.push_str("\n  Latest 3 shown. All observations: --plain or --export csv.");
        }
    }
    rendered.push_str("\nObserved gateway counters only; not daily billing totals.");
    Some(rendered)
}

fn normalized_points(
    observations: &[(i64, f64)],
    first_time: i64,
    elapsed: i64,
    max: f64,
) -> Vec<(f32, f32)> {
    observations
        .iter()
        .map(|(time, amount)| {
            (
                ((*time - first_time) as f64 / elapsed as f64) as f32,
                (amount / max) as f32,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chart_positions_reflect_time_not_sample_index() {
        assert_eq!(
            normalized_points(&[(100, 10.0), (110, 30.0), (200, 1.0)], 100, 100, 40.0),
            vec![(0.0, 0.25), (0.1, 0.75), (1.0, 0.025)]
        );
    }

    #[test]
    fn distinguishes_counter_decreases_from_billing() {
        let samples = [
            ("2026-09-10T09:00:00Z", 5.0),
            ("2026-09-10T12:00:00Z", 28.0),
            ("2026-09-11T09:00:00Z", 2.0),
        ]
        .map(|(observed_at, key_spent_usd)| HistoryPoint {
            observed_at: observed_at.into(),
            key_spent_usd,
        });
        let result = overview(&samples, 80).unwrap();
        assert!(result.contains("Sep 10 09:00"));
        assert!(result.contains("Sep 11 09:00"));
        assert!(result.contains("Counter decreases (possible resets): 1"));
        assert!(result.contains("$28.00 → $2.00"));
        assert!(result.contains("not daily billing totals"));
        assert!(overview(&samples, 38).is_none());
    }
}
