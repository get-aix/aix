use crate::cli::BenchSuite;
use crate::commands::env::resolve_profile;
use crate::commands::GatewayRequestOptions;
use crate::config;
use crate::error::AixError;
use crate::gateway::catalog::CatalogClient;
use crate::gateway::OpenAiClient;
use crate::output;
use color_eyre::Result;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

mod display;
mod streaming;

const MAX_MODELS: usize = 3;
const ESTIMATED_INPUT_TOKENS: u64 = 256;
const MAX_COMPLETION_TOKENS: u64 = 64;

#[derive(Serialize)]
struct Report {
    profile: String,
    suite: BenchSuite,
    models: Vec<String>,
    requests_planned: usize,
    executed: bool,
    estimated_input_tokens_per_request: u64,
    max_completion_tokens_per_request: u64,
    estimated_total_usd: Option<f64>,
    samples: Vec<Sample>,
}

#[derive(Serialize)]
struct Sample {
    model: String,
    outcome: Outcome,
    elapsed_ms: u64,
    reported_input_tokens: Option<u64>,
    reported_output_tokens: Option<u64>,
    estimated_cost_from_reported_tokens_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    streaming: Option<streaming::Metrics>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Pass,
    AnswerMismatch,
    RequestFailed,
    StreamUnavailable,
    StreamIncomplete,
}

impl Outcome {
    fn description(&self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::AnswerMismatch => "answer did not match",
            Self::RequestFailed => "request failed",
            Self::StreamUnavailable => "stream unavailable",
            Self::StreamIncomplete => "stream incomplete",
        }
    }
}

#[derive(Clone, Copy)]
struct Price {
    input: f64,
    output: f64,
}

impl Price {
    fn cost(self, input: u64, output: u64) -> Option<f64> {
        let cost = input as f64 / 1e6 * self.input + output as f64 / 1e6 * self.output;
        cost.is_finite().then_some(cost)
    }
}

pub(crate) async fn run(
    options: GatewayRequestOptions,
    config_path: Option<PathBuf>,
    json: bool,
    requested_models: Vec<String>,
    suite: BenchSuite,
    samples: u8,
    ceiling: Option<f64>,
) -> Result<()> {
    if !(1..=MAX_MODELS).contains(&requested_models.len())
        || requested_models.iter().any(|model| model.trim().is_empty())
    {
        return Err(AixError::InvalidBenchModels.into());
    }
    let path = config::find_config_path(config_path.as_deref())?.ok_or(AixError::NoConfigFile)?;
    let cfg = config::load(&path)?;
    // Planning never opens a picker or evaluates credential, label, and
    // dotenv sources. Callers must provide or configure a profile.
    let mut selection = options.selection;
    selection.non_interactive = true;
    let profile_name = resolve_profile(selection, &cfg)?;
    let profile = cfg
        .profiles
        .get(&profile_name)
        .ok_or_else(|| AixError::ProfileNotFound {
            name: profile_name.clone(),
            available_hint: String::new(),
        })?;
    let models = requested_models
        .iter()
        .map(|model| config::resolve_model(Some(model), &cfg, profile))
        .collect::<Result<Vec<_>, _>>()?;
    if models.iter().collect::<HashSet<_>>().len() != models.len() {
        return Err(AixError::InvalidBenchModels.into());
    }
    let mut report = Report {
        profile: profile_name,
        suite,
        requests_planned: usize::from(samples) * models.len(),
        executed: false,
        models,
        estimated_input_tokens_per_request: ESTIMATED_INPUT_TOKENS,
        max_completion_tokens_per_request: MAX_COMPLETION_TOKENS,
        estimated_total_usd: None,
        samples: Vec::new(),
    };
    if let Some(ceiling) = ceiling {
        config::load_env_files(&cfg)?;
        let base = config::resolve_base_url(profile, &cfg.endpoint)?;
        let key = profile.resolve_api_key()?;
        let (base, key) = (base.expose_secret(), key.expose_secret());
        let client = CatalogClient::with_timeout(base, key, options.timeout);
        let catalog = client
            .fetch()
            .await
            .map_err(|_| AixError::BenchPricingUnavailable {
                model: report.models[0].clone(),
            })?;
        let prices = report
            .models
            .iter()
            .map(|name| {
                let finite =
                    |value: Option<f64>| value.filter(|value| value.is_finite() && *value >= 0.0);
                let price = catalog
                    .models
                    .iter()
                    .find(|row| row.id == *name)
                    .and_then(|row| row.pricing.as_ref())
                    .and_then(|pricing| {
                        Some(Price {
                            input: finite(pricing.input_per_million)?,
                            output: finite(pricing.output_per_million)?,
                        })
                    });
                price.ok_or_else(|| AixError::BenchPricingUnavailable {
                    model: name.clone(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let estimate: f64 = prices
            .iter()
            .map(|price| {
                price
                    .cost(ESTIMATED_INPUT_TOKENS, MAX_COMPLETION_TOKENS)
                    .unwrap_or(f64::INFINITY)
                    * f64::from(samples)
            })
            .sum();
        if !estimate.is_finite() || estimate > ceiling {
            return Err(AixError::BenchEstimateExceeded { estimate, ceiling }.into());
        }
        report.estimated_total_usd = Some(estimate);
        report.executed = true;
        let client = OpenAiClient::with_timeout(base, key, options.timeout);
        for (model, price) in report.models.iter().zip(prices) {
            for _ in 0..samples {
                report
                    .samples
                    .push(probe(&client, model, price, suite).await);
            }
        }
    }

    if json {
        return output::print_json("bench", report);
    }
    if output::human::enabled() {
        print!("{}", display::render(&report));
        return Ok(());
    }
    println!("Benchmark: {:?} · {}", suite, report.profile);
    println!(
        "Planned requests: {} ({} models)",
        report.requests_planned,
        report.models.len()
    );
    println!("Models: {}", report.models.join(", "));
    if !report.executed {
        println!("Plan only. No gateway was contacted.");
    } else {
        println!(
            "Total preflight estimate: ${:.8} (not billed cost)",
            report.estimated_total_usd.unwrap_or_default()
        );
        for sample in report.samples {
            let estimate = sample.estimated_cost_from_reported_tokens_usd.map_or_else(
                || "cost unavailable".to_owned(),
                |cost| format!("estimated ${cost:.8}"),
            );
            let stream = sample
                .streaming
                .as_ref()
                .map_or_else(String::new, |metrics| {
                    format!(" · {}", metrics.description())
                });
            println!(
                "  {} · {} · {}ms · {estimate}{stream}",
                sample.model,
                sample.outcome.description(),
                sample.elapsed_ms
            );
        }
    }
    Ok(())
}

async fn probe(client: &OpenAiClient, model: &str, price: Price, suite: BenchSuite) -> Sample {
    let (prompt, matches): (&str, fn(&str) -> bool) = match suite {
        BenchSuite::Latency => ("Reply with exactly OK.", |text| text.trim() == "OK"),
        BenchSuite::StructuredOutput => (
            r#"Reply with only the JSON object {"ok":true}. No markdown."#,
            |text| serde_json::from_str::<Value>(text).ok() == Some(json!({"ok": true})),
        ),
        BenchSuite::Streaming => return streaming::probe(client, model, price).await,
    };
    let request = json!({
        "model": model,
        "max_completion_tokens": MAX_COMPLETION_TOKENS,
        "messages": [{"role": "user", "content": prompt}],
    });
    let start = Instant::now();
    let result = client.chat_completions(&request).await;
    let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    let response = result.as_ref().ok();
    let content = response
        .and_then(|body| body.pointer("/choices/0/message/content"))
        .and_then(Value::as_str);
    let matches = content.is_some_and(matches);
    let reported_input_tokens = response
        .and_then(|body| body.pointer("/usage/prompt_tokens"))
        .and_then(Value::as_u64);
    let reported_output_tokens = response
        .and_then(|body| body.pointer("/usage/completion_tokens"))
        .and_then(Value::as_u64);
    let estimate = reported_input_tokens
        .zip(reported_output_tokens)
        .and_then(|(input, output)| price.cost(input, output));
    Sample {
        model: model.to_owned(),
        outcome: match (response, matches) {
            (None, _) => Outcome::RequestFailed,
            (Some(_), true) => Outcome::Pass,
            (Some(_), false) => Outcome::AnswerMismatch,
        },
        elapsed_ms,
        reported_input_tokens,
        reported_output_tokens,
        estimated_cost_from_reported_tokens_usd: estimate,
        streaming: None,
    }
}
