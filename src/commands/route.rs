use crate::cache::Cache;
use crate::commands::models::lookup_catalog;
use crate::commands::spend::report::{lookup_budget, CachePolicy};
use crate::config::{self, Config, Route};
use crate::error::AixError;
use crate::output;
use color_eyre::Result;
use serde::Serialize;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Serialize)]
struct RouteReport<'a> {
    route: &'a str,
    fallback_enabled: bool,
    selected: Option<Selection<'a>>,
    profiles: Vec<ProfileDecision<'a>>,
}

#[derive(Serialize)]
struct Selection<'a> {
    profile: &'a str,
    model: String,
}

#[derive(Serialize)]
struct ProfileDecision<'a> {
    profile: &'a str,
    outcome: Outcome,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Selected,
    FallbackDisabled,
    NotRequested,
    AlreadySelected,
    CredentialsUnavailable,
    MissingModel,
    BudgetUnavailable,
    BudgetBelowMinimum,
    CatalogUnavailable,
    ModelNotAdvertised,
}

impl Outcome {
    fn description(&self) -> &'static str {
        match self {
            Self::Selected => "selected",
            Self::FallbackDisabled => "fallback disabled",
            Self::NotRequested => "different profile explicitly selected",
            Self::AlreadySelected => "a higher-priority profile matched",
            Self::CredentialsUnavailable => "profile credentials unavailable",
            Self::MissingModel => "no model configured",
            Self::BudgetUnavailable => "required budget data unavailable",
            Self::BudgetBelowMinimum => "remaining budget below minimum",
            Self::CatalogUnavailable => "model catalog unavailable",
            Self::ModelNotAdvertised => "configured model not advertised by this profile",
        }
    }
}

pub(crate) async fn run(
    config_path: Option<PathBuf>,
    explicit_profile: Option<String>,
    json: bool,
    name: &str,
    allow_fallback: bool,
    policy: CachePolicy,
    timeout: Duration,
) -> Result<()> {
    let path = config::find_config_path(config_path.as_deref())?.ok_or(AixError::NoConfigFile)?;
    let cfg = config::load(&path)?;
    config::validate_for_route(&cfg)?;
    let route = cfg
        .routes
        .get(name)
        .ok_or_else(|| AixError::RouteNotFound {
            name: name.to_owned(),
        })?;
    if let Some(profile) = &explicit_profile {
        if !route.profiles.contains(profile) {
            return Err(AixError::RouteProfileNotAllowed {
                name: name.to_owned(),
                profile: profile.clone(),
            }
            .into());
        }
    }
    config::load_env_files(&cfg)?;

    let mut report = RouteReport {
        route: name,
        // A single explicitly chosen profile prevents other probes even if
        // the caller also passed the flag.
        fallback_enabled: allow_fallback && explicit_profile.is_none(),
        selected: None,
        profiles: Vec::new(),
    };
    let cache = Cache::from_config(&cfg.cache);
    for (index, profile) in route.profiles.iter().enumerate() {
        let outcome = if explicit_profile
            .as_ref()
            .is_some_and(|name| name != profile)
        {
            Outcome::NotRequested
        } else if explicit_profile.is_none() && index > 0 && !report.fallback_enabled {
            Outcome::FallbackDisabled
        } else if report.selected.is_some() {
            Outcome::AlreadySelected
        } else {
            match check_profile(&cfg, route, &cache, profile, policy, timeout).await {
                Ok(model) => {
                    report.selected = Some(Selection { profile, model });
                    Outcome::Selected
                }
                Err(reason) => reason,
            }
        };
        report.profiles.push(ProfileDecision { profile, outcome });
    }

    if json {
        return output::print_json("route", report);
    }
    println!("Route preview: {name}");
    for row in report.profiles {
        println!("  {} · {}", row.profile, row.outcome.description());
    }
    match report.selected {
        Some(selected) => println!("Selected: {} · {}", selected.profile, selected.model),
        None => println!("No eligible profile. No tool was launched."),
    }
    Ok(())
}

async fn check_profile(
    cfg: &Config,
    route: &Route,
    cache: &Cache,
    name: &str,
    policy: CachePolicy,
    timeout: Duration,
) -> Result<String, Outcome> {
    let profile = cfg
        .profiles
        .get(name)
        .ok_or(Outcome::CredentialsUnavailable)?;
    let model = config::resolve_model(route.model.as_deref(), cfg, profile)
        .map_err(|_| Outcome::MissingModel)?;
    let endpoint = config::resolve_base_url(profile, &cfg.endpoint)
        .map_err(|_| Outcome::CredentialsUnavailable)?;
    let key = profile
        .resolve_api_key()
        .map_err(|_| Outcome::CredentialsUnavailable)?;
    let endpoint = endpoint.expose_secret();
    let key = key.expose_secret();
    if let Some(minimum) = route.min_remaining_usd {
        let remaining = lookup_budget(cache, endpoint, key, policy, timeout)
            .await
            .ok()
            .flatten()
            .and_then(|lookup| lookup.budget.remaining_usd)
            .filter(|value| value.is_finite())
            .ok_or(Outcome::BudgetUnavailable)?;
        if remaining < minimum {
            return Err(Outcome::BudgetBelowMinimum);
        }
    }
    let (catalog, _) = lookup_catalog(cache, endpoint, key, policy, timeout)
        .await
        .map_err(|_| Outcome::CatalogUnavailable)?;
    if !catalog.models.iter().any(|candidate| candidate.id == model) {
        return Err(Outcome::ModelNotAdvertised);
    }
    Ok(model)
}
