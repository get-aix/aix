use crate::commands::env::resolve_profile;
use crate::commands::ProfileSelection;
use crate::config::{self, Config, Profile};
use crate::error::AixError;
use crate::output;
use color_eyre::Result;
use serde::Serialize;
use std::path::PathBuf;

pub(crate) fn run(
    selection: ProfileSelection,
    config_path: Option<PathBuf>,
    json: bool,
    all: bool,
) -> Result<()> {
    let path = config::find_config_path(config_path.as_deref())?.ok_or(AixError::NoConfigFile)?;
    let cfg = config::load(&path)?;
    // Full validation resolves dynamic labels, including shell commands.
    // This report intentionally uses only structural configuration.
    if cfg.profiles.is_empty() {
        return Err(AixError::NoProfilesConfigured.into());
    }
    let mut names: Vec<_> = cfg.profiles.keys().map(String::as_str).collect();
    names.sort_unstable();
    let selected;
    if !all {
        selected = resolve_profile(selection, &cfg)?;
        if !cfg.profiles.contains_key(&selected) {
            return Err(AixError::ProfileNotFound {
                name: selected,
                available_hint: format!("  {}", names.join(", ")),
            }
            .into());
        }
        names = vec![selected.as_str()];
    }

    let report = Report {
        source: "configuration",
        profiles: names
            .into_iter()
            .map(|name| ProfileReport::new(name, &cfg, &cfg.profiles[name]))
            .collect(),
    };
    if json {
        output::print_json("capabilities", report)?;
    } else {
        print_text(&report);
    }
    Ok(())
}

#[derive(Serialize)]
struct Report<'a> {
    source: &'static str,
    profiles: Vec<ProfileReport<'a>>,
}

#[derive(Serialize)]
struct ProfileReport<'a> {
    name: &'a str,
    auth: &'static str,
    endpoint: EndpointSource,
    default_model: Availability,
    capabilities: Capabilities,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum EndpointSource {
    Profile,
    Shared,
    Unconfigured,
    NotApplicable,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Availability {
    Configured,
    Unconfigured,
    RuntimeDependent,
    Local,
    Unknown,
    NotSupported,
    NotApplicable,
}

#[derive(Serialize)]
struct Capabilities {
    model_discovery: Availability,
    model_pricing: Availability,
    inference: Availability,
    budget: Availability,
    quota: Availability,
    rate_limits: Availability,
    usage: Availability,
    token_counting: Availability,
}

impl<'a> ProfileReport<'a> {
    fn new(name: &'a str, cfg: &Config, profile: &Profile) -> Self {
        use Availability::*;
        let chatgpt = profile.auth.is_chatgpt();
        let endpoint = if chatgpt {
            EndpointSource::NotApplicable
        } else if profile.base_url.is_some() {
            EndpointSource::Profile
        } else if cfg.endpoint.base_url.is_some() {
            EndpointSource::Shared
        } else {
            EndpointSource::Unconfigured
        };
        let gateway = match endpoint {
            EndpointSource::Profile | EndpointSource::Shared => RuntimeDependent,
            EndpointSource::Unconfigured => Unconfigured,
            EndpointSource::NotApplicable => NotSupported,
        };
        let default_model = if profile.models.default.is_some() || cfg.models.default.is_some() {
            Configured
        } else {
            Unconfigured
        };
        Self {
            name,
            auth: profile.auth.auth_type(),
            endpoint,
            default_model,
            capabilities: Capabilities {
                model_discovery: gateway,
                model_pricing: gateway,
                inference: gateway,
                budget: if chatgpt { NotApplicable } else { gateway },
                quota: Unknown,
                rate_limits: Unknown,
                usage: Local,
                token_counting: NotSupported,
            },
        }
    }
}

fn print_text(report: &Report<'_>) {
    println!("Capabilities from configuration (no network checks)");
    for profile in &report.profiles {
        // Escape any control characters in user-defined names before printing to terminals.
        let mut name = String::new();
        for ch in profile.name.chars() {
            if ch.is_control() {
                name.extend(ch.escape_default());
            } else {
                name.push(ch);
            }
        }
        let capabilities = &profile.capabilities;
        println!();
        println!("{name} ({})", profile.auth);
        println!("  Endpoint         {}", profile.endpoint.display());
        for (label, state) in [
            ("Default model", profile.default_model),
            ("Model discovery", capabilities.model_discovery),
            ("Model pricing", capabilities.model_pricing),
            ("Direct inference", capabilities.inference),
            ("Budget", capabilities.budget),
            ("Quota", capabilities.quota),
            ("Rate limits", capabilities.rate_limits),
            ("Observed usage", capabilities.usage),
            ("Token counting", capabilities.token_counting),
        ] {
            println!("  {label:<16} {}", state.display());
        }
    }
}

impl Availability {
    fn display(self) -> &'static str {
        match self {
            Self::Configured => "configured",
            Self::Unconfigured => "unconfigured",
            Self::RuntimeDependent => "runtime-dependent",
            Self::Local => "local",
            Self::Unknown => "unknown",
            Self::NotSupported => "not supported",
            Self::NotApplicable => "not applicable",
        }
    }
}

impl EndpointSource {
    fn display(self) -> &'static str {
        match self {
            Self::Profile => "profile override configured",
            Self::Shared => "shared endpoint configured",
            Self::Unconfigured => "unconfigured",
            Self::NotApplicable => "not applicable",
        }
    }
}
