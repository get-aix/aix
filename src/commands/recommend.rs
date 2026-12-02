use crate::cache::Cache;
use crate::cli::{RecommendationArgs, RecommendationTask};
use crate::commands::env::resolve_profile;
use crate::commands::models::lookup_catalog;
use crate::commands::spend::report::{CachePolicy, SpendCacheData};
use crate::commands::GatewayRequestOptions;
use crate::config::{self, Config, Profile};
use crate::error::AixError;
use crate::gateway::catalog::{CatalogModel, CatalogSources};
use crate::output;
use color_eyre::Result;
use serde::Serialize;
use std::cmp::Ordering;
use std::path::PathBuf;
use std::time::Duration;

mod display;

#[derive(Serialize)]
pub(super) struct Candidate {
    pub(super) model: String,
    context_tokens: Option<u64>,
    estimated_cost_usd: Option<f64>,
    preference: Preference,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Preference {
    Explicit,
    ConfiguredDefault,
    None,
}

struct Ranked {
    candidate: Candidate,
    preferred_index: Option<usize>,
    configured_default: bool,
}

#[derive(Serialize)]
pub(super) struct Recommendation {
    pub(super) profile: String,
    task: Option<RecommendationTask>,
    input_tokens: u64,
    output_tokens: u64,
    candidate_count: usize,
    pub(super) candidates: Vec<Candidate>,
    sources: CatalogSources,
    cache: SpendCacheData,
}

pub async fn run(
    options: GatewayRequestOptions,
    config_path: Option<PathBuf>,
    json: bool,
    criteria: RecommendationArgs,
    policy: CachePolicy,
) -> Result<()> {
    let path = config::find_config_path(config_path.as_deref())?.ok_or(AixError::NoConfigFile)?;
    let cfg = config::load(&path)?;
    config::validate(&cfg)?;
    config::load_env_files(&cfg)?;
    let name = resolve_profile(options.selection, &cfg)?;
    let result = for_profile(&cfg, name, &criteria, policy, options.timeout).await?;
    if json {
        return output::print_json("recommend", result);
    }
    if output::human::enabled() {
        print!("{}", display::render(&result, &criteria));
        return Ok(());
    }
    println!("Profile: {}", result.profile);
    if result.candidates.is_empty() {
        println!("No model matches the requested catalog requirements.");
        if !result.sources.model_info {
            println!("The gateway does not expose detailed model metadata.");
        }
    } else {
        println!("Recommendation: {}", result.candidates[0].model);
        println!(
            "Estimated prices use {} input and {} output tokens.",
            result.input_tokens, result.output_tokens
        );
        for model in result.candidates {
            let cost = model
                .estimated_cost_usd
                .map_or_else(|| "unknown price".to_owned(), |cost| format!("${cost:.6}"));
            let preference = match model.preference {
                Preference::Explicit => " · explicitly preferred",
                Preference::ConfiguredDefault => " · configured default",
                Preference::None => "",
            };
            println!("  {} · {cost}{preference}", model.model);
        }
    }
    Ok(())
}

pub(super) async fn for_profile(
    cfg: &Config,
    name: String,
    criteria: &RecommendationArgs,
    policy: CachePolicy,
    timeout: Duration,
) -> Result<Recommendation, AixError> {
    let profile = cfg
        .profiles
        .get(&name)
        .ok_or_else(|| AixError::ProfileNotFound {
            name: name.clone(),
            available_hint: config::format_available_profiles(cfg),
        })?;
    let base_url = config::resolve_base_url(profile, &cfg.endpoint)?;
    let key = profile.resolve_api_key()?;
    let (catalog, cache) = lookup_catalog(
        &Cache::from_config(&cfg.cache),
        base_url.expose_secret(),
        key.expose_secret(),
        policy,
        timeout,
    )
    .await?;
    let (candidates, candidate_count) = rank(catalog.models, cfg, profile, criteria);
    Ok(Recommendation {
        profile: name,
        task: criteria.task,
        input_tokens: criteria.input_tokens,
        output_tokens: criteria.output_tokens,
        candidate_count,
        candidates,
        sources: catalog.sources,
        cache,
    })
}

fn rank(
    models: Vec<CatalogModel>,
    cfg: &Config,
    profile: &Profile,
    args: &RecommendationArgs,
) -> (Vec<Candidate>, usize) {
    let preferred: Vec<_> = args
        .prefer_models
        .iter()
        .filter_map(|name| config::resolve_model(Some(name), cfg, profile).ok())
        .collect();
    let default = config::resolve_model(None, cfg, profile).ok();
    let cheapest = args.cheapest || args.budget.is_some();
    let mut ranked: Vec<_> = models
        .into_iter()
        .filter_map(|model| {
            if !args.task.is_none_or(|task| matches_task(&model, task))
                || !args
                    .context
                    .is_none_or(|min| model.context_tokens.is_some_and(|tokens| tokens >= min))
                || args
                    .capability
                    .iter()
                    .any(|capability| model.capabilities.get(capability) != Some(&true))
            {
                return None;
            }
            let cost = estimate(&model, args);
            if cheapest && cost.is_none()
                || args
                    .max_cost_usd
                    .is_some_and(|cap| !cost.is_some_and(|cost| cost <= cap))
            {
                return None;
            }
            let preferred_index = preferred.iter().position(|name| name == &model.id);
            let configured_default = default.as_ref() == Some(&model.id);
            let preference = if preferred_index.is_some() {
                Preference::Explicit
            } else if configured_default {
                Preference::ConfiguredDefault
            } else {
                Preference::None
            };
            Some(Ranked {
                preferred_index,
                configured_default,
                candidate: Candidate {
                    model: model.id,
                    context_tokens: model.context_tokens,
                    estimated_cost_usd: cost,
                    preference,
                },
            })
        })
        .collect();
    ranked.sort_by(|a, b| {
        let preference = || {
            a.preferred_index
                .unwrap_or(usize::MAX)
                .cmp(&b.preferred_index.unwrap_or(usize::MAX))
                .then_with(|| b.configured_default.cmp(&a.configured_default))
        };
        let cost = || {
            compare_cost(
                a.candidate.estimated_cost_usd,
                b.candidate.estimated_cost_usd,
            )
        };
        let ranking = if cheapest {
            cost().then_with(preference)
        } else {
            preference().then_with(cost)
        };
        ranking.then_with(|| a.candidate.model.cmp(&b.candidate.model))
    });
    let count = ranked.len();
    (
        ranked
            .into_iter()
            .take(10)
            .map(|row| row.candidate)
            .collect(),
        count,
    )
}

fn matches_task(model: &CatalogModel, task: RecommendationTask) -> bool {
    let text = matches!(model.mode.as_deref(), Some("chat" | "responses"));
    match task {
        RecommendationTask::Coding | RecommendationTask::Text => text,
        RecommendationTask::Reasoning => {
            text && (model.reasoning.is_some()
                || model.capabilities.get("reasoning") == Some(&true))
        }
        RecommendationTask::Vision => text && model.capabilities.get("vision") == Some(&true),
        RecommendationTask::Embedding => model.mode.as_deref() == Some("embedding"),
    }
}

fn estimate(model: &CatalogModel, args: &RecommendationArgs) -> Option<f64> {
    let pricing = model.pricing.as_ref()?;
    let side = |tokens: u64, price: Option<f64>| match tokens {
        0 => Some(0.0),
        _ => price
            .filter(|price| price.is_finite() && *price >= 0.0)
            .map(|price| tokens as f64 / 1_000_000.0 * price),
    };
    let value = side(args.input_tokens, pricing.input_per_million)?
        + side(args.output_tokens, pricing.output_per_million)?;
    value.is_finite().then_some(value)
}

fn compare_cost(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.total_cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}
