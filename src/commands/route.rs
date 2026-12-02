use crate::cache::Cache;
use crate::commands::models::lookup_catalog;
use crate::commands::spend::report::{lookup_budget, CachePolicy};
use crate::config::{self, Config, Route, RouteLaunch};
use crate::error::AixError;
use crate::output::{self, human};
use color_eyre::Result;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Serialize)]
struct RouteReport<'a> {
    route: &'a str,
    fallback_enabled: bool,
    selected: Option<Selection<'a>>,
    profiles: Vec<ProfileDecision<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    managed_argv: Option<Vec<String>>,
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

pub(crate) struct RouteOptions {
    pub config_path: Option<PathBuf>,
    pub explicit_profile: Option<String>,
    pub json: bool,
    pub name: String,
    pub allow_fallback: bool,
    pub emit: Option<String>,
    pub policy: CachePolicy,
    pub timeout: Duration,
}

pub(crate) async fn run(options: RouteOptions) -> Result<()> {
    let RouteOptions {
        config_path,
        explicit_profile,
        json,
        name,
        allow_fallback,
        emit,
        policy,
        timeout,
    } = options;
    let name = name.as_str();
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
    let launch = emit
        .as_deref()
        .map(|tool| launch_binding(&cfg, route, tool, explicit_profile.as_deref(), json))
        .transpose()?;
    config::load_env_files(&cfg)?;

    let mut report = RouteReport {
        route: name,
        // A single explicitly chosen profile prevents other probes even if
        // the caller also passed the flag.
        fallback_enabled: allow_fallback && explicit_profile.is_none(),
        selected: None,
        profiles: Vec::new(),
        managed_argv: None,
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

    if let Some(launch) = launch {
        let selection = report.selected.as_ref().ok_or_else(|| {
            unavailable("the explicitly requested profile did not pass route checks; preview without --emit for details")
        })?;
        report.managed_argv = Some(managed_argv(&path, &cfg, route, launch, selection)?);
    }
    if json {
        return output::print_json("route", report);
    }
    if human::enabled() {
        print_visual(&report);
        return Ok(());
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

fn print_visual(report: &RouteReport<'_>) {
    println!("Route preview · {}", human::sanitize(report.route));
    for (index, row) in report.profiles.iter().enumerate() {
        let branch = if index + 1 == report.profiles.len() {
            "└─"
        } else {
            "├─"
        };
        let mark = match row.outcome {
            Outcome::Selected => "✓",
            Outcome::FallbackDisabled | Outcome::NotRequested | Outcome::AlreadySelected => "—",
            _ => "×",
        };
        println!(
            "{branch} {mark} {} · {}",
            human::sanitize(row.profile),
            row.outcome.description()
        );
    }
    if let Some(selected) = &report.selected {
        println!(
            "Selected → {} / {}",
            human::sanitize(selected.profile),
            human::sanitize(&selected.model)
        );
    } else {
        println!("No eligible profile.");
    }
    println!("Preview only · no tool launched");
}

fn unavailable(reason: &'static str) -> AixError {
    AixError::RouteLaunchUnavailable { reason }
}

fn launch_binding<'a>(
    cfg: &Config,
    route: &'a Route,
    tool: &str,
    profile: Option<&str>,
    json: bool,
) -> Result<&'a RouteLaunch, AixError> {
    let profile = profile.ok_or_else(|| unavailable("--emit requires an explicit --profile"))?;
    if !json {
        return Err(unavailable("--emit requires --json"));
    }
    let launch = route
        .launch
        .as_ref()
        .filter(|launch| launch.tool == tool)
        .ok_or_else(|| unavailable("tool is not explicitly enabled for this route"))?;
    let policy = &cfg.run_policies[&launch.policy];
    if policy
        .profile
        .as_deref()
        .is_some_and(|allowed| allowed != profile)
    {
        return Err(unavailable("the managed policy binds a different profile"));
    }
    Ok(launch)
}

fn managed_argv(
    path: &Path,
    cfg: &Config,
    route: &Route,
    launch: &RouteLaunch,
    selected: &Selection<'_>,
) -> Result<Vec<String>> {
    let profile = &cfg.profiles[selected.profile];
    let model_arg = route.model.as_deref().unwrap_or(&selected.model);
    // A configured default is a raw ID; do not emit it if an identically
    // named alias would send managed run to another model.
    if config::resolve_model(Some(model_arg), cfg, profile)? != selected.model {
        return Err(unavailable("the selected model is shadowed by a local alias").into());
    }
    let policy = &cfg.run_policies[&launch.policy];
    crate::commands::launch::resolve_allowed_models(
        policy.allowed_models.as_ref(),
        vec![selected.model.clone()],
        cfg,
        profile,
    )
    .map_err(|_| unavailable("the managed policy does not allow the selected model"))?;
    let absolute_path = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    let config_arg = absolute_path
        .into_os_string()
        .into_string()
        .map_err(|_| unavailable("the config path cannot be represented as UTF-8 argument data"))?;
    Ok(vec![
        "aix".into(),
        "--config".into(),
        config_arg,
        format!("--profile={}", selected.profile),
        "run".into(),
        format!("--policy={}", launch.policy),
        format!("--allow-model={model_arg}"),
        "--".into(),
        launch.tool.clone(),
    ])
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
