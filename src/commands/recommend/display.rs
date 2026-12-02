use super::{Preference, Recommendation};
use crate::cli::{RecommendationArgs, RecommendationTask};
use crate::output::human::{bar, sanitize, table, width};
use std::fmt::Write as _;

pub(super) fn render(result: &Recommendation, criteria: &RecommendationArgs) -> String {
    let mut output = format!(
        "Recommended models · {}\n{} matching models · {} shown\n",
        sanitize(&result.profile),
        result.candidate_count,
        result.candidates.len(),
    );
    let filters = filters(criteria);
    if !filters.is_empty() {
        let _ = writeln!(output, "Requirements: {}", filters.join(" · "));
    }
    let ranking = if criteria.cheapest || criteria.budget.is_some() {
        "Lowest known estimated cost, then model preferences"
    } else {
        "Model preferences, then estimated cost"
    };
    let _ = writeln!(output, "Ranking: {ranking}");

    let Some(top) = result.candidates.first() else {
        output.push_str("No model matches the requested catalog requirements.\n");
        if !result.sources.model_info {
            output.push_str("The gateway does not expose detailed model metadata.\n");
        }
        return output;
    };

    let _ = writeln!(output, "\n★ {}", sanitize(&top.model));
    let scale = result
        .candidates
        .iter()
        .filter_map(|row| row.estimated_cost_usd)
        .fold(0.0, f64::max);
    let bar_width = (width() / 5).clamp(5, 20);
    let rows = result
        .candidates
        .iter()
        .enumerate()
        .map(|(index, model)| {
            let (estimate, relative) = model.estimated_cost_usd.map_or_else(
                || ("unknown".into(), "—".into()),
                |cost| (format!("${cost:.6}"), bar(cost, scale, bar_width)),
            );
            let preference = match model.preference {
                Preference::Explicit => "Explicit",
                Preference::ConfiguredDefault => "Default",
                Preference::None => "—",
            };
            vec![
                (index + 1).to_string(),
                model.model.clone(),
                model
                    .context_tokens
                    .map_or_else(|| "—".into(), |n| n.to_string()),
                estimate,
                relative,
                preference.into(),
            ]
        })
        .collect::<Vec<_>>();
    output.push_str(&table(
        &[
            "#",
            "Model",
            "Context",
            "Est. cost",
            "Relative cost",
            "Preference",
        ],
        &rows,
    ));
    let _ = writeln!(
        output,
        "\nEstimates use {} input / {} output tokens. Bars compare known prices of shown models.",
        result.input_tokens, result.output_tokens,
    );
    output
}

fn filters(criteria: &RecommendationArgs) -> Vec<String> {
    let mut filters = Vec::new();
    if let Some(task) = criteria.task {
        let name = match task {
            RecommendationTask::Coding => "coding",
            RecommendationTask::Text => "text",
            RecommendationTask::Reasoning => "reasoning",
            RecommendationTask::Vision => "vision",
            RecommendationTask::Embedding => "embedding",
        };
        filters.push(format!("task: {name}"));
    }
    if let Some(context) = criteria.context {
        filters.push(format!("context ≥ {context} tokens"));
    }
    if !criteria.capability.is_empty() {
        let names = criteria
            .capability
            .iter()
            .map(|value| sanitize(value))
            .collect::<Vec<_>>();
        filters.push(format!("capabilities: {}", names.join(", ")));
    }
    if let Some(max) = criteria.max_cost_usd {
        filters.push(format!("estimated cost ≤ ${max}"));
    }
    filters
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::recommend::Candidate;
    use crate::commands::spend::report::{SpendCacheData, SpendSource};
    use crate::gateway::catalog::CatalogSources;

    #[test]
    fn ranking_uses_actual_order_and_labels_unknown_price() {
        let args = RecommendationArgs {
            task: Some(RecommendationTask::Vision),
            capability: vec!["vision".into()],
            context: Some(64_000),
            prefer_models: vec!["preferred".into()],
            cheapest: false,
            budget: None,
            input_tokens: 1000,
            output_tokens: 500,
            max_cost_usd: None,
        };
        let result = Recommendation {
            profile: "work".into(),
            task: args.task,
            input_tokens: args.input_tokens,
            output_tokens: args.output_tokens,
            candidate_count: 12,
            candidates: vec![
                Candidate {
                    model: "preferred".into(),
                    context_tokens: Some(128_000),
                    estimated_cost_usd: None,
                    preference: Preference::Explicit,
                },
                Candidate {
                    model: "priced".into(),
                    context_tokens: Some(64_000),
                    estimated_cost_usd: Some(0.01),
                    preference: Preference::None,
                },
            ],
            sources: CatalogSources {
                model_info: true,
                model_group_info: false,
            },
            cache: SpendCacheData {
                source: SpendSource::None,
                age_seconds: None,
                fetched_at: None,
            },
        };

        let display = render(&result, &args);
        assert!(display.contains("12 matching models · 2 shown"));
        assert!(display.contains("Model preferences, then estimated cost"));
        assert!(display.contains("task: vision"));
        assert!(display.contains("context ≥ 64000 tokens"));
        assert!(display.contains("★ preferred"));
        assert!(display.contains("unknown"));
        assert!(display.contains("$0.010000"));
        assert!(display.contains("1000 input / 500 output"));
    }
}
