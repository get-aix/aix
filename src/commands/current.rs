use crate::cli::CurrentFormat;
use crate::config;
use crate::error::AixError;
use crate::output::{self, human};
use color_eyre::Result;
use serde::Serialize;
use std::path::{Path, PathBuf};

pub fn run(
    config_path: Option<PathBuf>,
    explicit_profile: Option<String>,
    json: bool,
    _format: Option<CurrentFormat>,
    explain: bool,
) -> Result<()> {
    let config_path = config::find_config_path(config_path.as_deref())?;
    let selected = match config_path {
        Some(path) => {
            let cfg = config::load(&path)?;
            config::validate_workspace_profiles(&cfg)?;
            if let Some(name) = explicit_profile.as_ref() {
                if !cfg.profiles.contains_key(name) {
                    return Err(AixError::ProfileNotFound {
                        name: name.clone(),
                        available_hint: config::format_available_profiles(&cfg),
                    }
                    .into());
                }
            }
            let selected = select(&cfg, explicit_profile.as_deref());
            match selected {
                Some(selection) => {
                    let name = selection.name;
                    let label = if json {
                        let profile = &cfg.profiles[name];
                        Some(match &profile.label {
                            Some(value) => value.resolve()?,
                            None => name.to_owned(),
                        })
                    } else {
                        None
                    };
                    Some(CurrentProfile {
                        name: name.to_owned(),
                        label,
                        source: selection.source,
                        workspace: selection.workspace.map(Path::to_path_buf),
                    })
                }
                None => None,
            }
        }
        None if explicit_profile.is_some() => return Err(AixError::NoConfigFile.into()),
        None => None,
    };

    if json {
        let data = CurrentData {
            name: selected.as_ref().map(|profile| profile.name.clone()),
            label: selected.as_ref().and_then(|profile| profile.label.clone()),
            source: selected
                .as_ref()
                .map(|profile| profile.source)
                .unwrap_or(CurrentSource::None),
            workspace: explain
                .then(|| {
                    selected
                        .as_ref()
                        .and_then(|profile| profile.workspace.clone())
                })
                .flatten(),
        };
        output::print_json("current", data)?;
    } else if explain && human::enabled() {
        print_resolution(selected.as_ref());
    } else if let Some(profile) = selected {
        println!("{}", profile.name);
        if explain {
            if let Some(path) = profile.workspace {
                println!("Source: workspace {path:?}");
            } else {
                println!("Source: {}", profile.source.description());
            }
        }
    } else {
        println!("none");
        if explain {
            println!("Source: no configured profile selected");
        }
    }

    Ok(())
}

fn print_resolution(profile: Option<&CurrentProfile>) {
    let source = profile.map(|profile| profile.source);
    let steps = [
        CurrentSource::Flag,
        CurrentSource::Env,
        CurrentSource::Workspace,
        CurrentSource::Default,
    ];
    let mut selected = false;
    println!("Profile resolution");
    for (index, step) in steps.into_iter().enumerate() {
        let branch = if index + 1 == steps.len() {
            "└─"
        } else {
            "├─"
        };
        let label = step.description();
        if let Some(profile) = profile.filter(|_| source == Some(step)) {
            selected = true;
            if let Some(path) = &profile.workspace {
                println!(
                    "{branch} ✓ {label} {:?} → {}",
                    path,
                    human::sanitize(&profile.name)
                );
            } else {
                println!("{branch} ✓ {label} → {}", human::sanitize(&profile.name));
            }
        } else if selected {
            println!("{branch} — {label} · not needed");
        } else {
            println!("{branch} — {label} · no matching selection");
        }
    }
    println!(
        "Effective profile → {}",
        profile.map_or_else(|| "none".into(), |profile| human::sanitize(&profile.name))
    );
}

/// Resolve an offline, non-interactive profile without evaluating credentials or
/// labels. Callers may decide how to report an invalid explicit selection.
pub(super) fn select<'a>(cfg: &'a config::Config, explicit: Option<&str>) -> Option<Selection<'a>> {
    let named = |name: &str, source| {
        cfg.profiles.get_key_value(name).map(|(name, _)| Selection {
            name,
            source,
            workspace: None,
        })
    };
    if let Some(name) = explicit {
        return named(name, CurrentSource::Flag);
    }
    std::env::var("AIX_PROFILE")
        .ok()
        .and_then(|name| named(&name, CurrentSource::Env))
        .or_else(|| {
            config::workspace_profile(cfg).map(|workspace| Selection {
                name: &workspace.profile,
                source: CurrentSource::Workspace,
                workspace: Some(&workspace.path),
            })
        })
        .or_else(|| named(cfg.default_profile.as_deref()?, CurrentSource::Default))
}

pub(super) struct Selection<'a> {
    pub(super) name: &'a str,
    pub(super) source: CurrentSource,
    workspace: Option<&'a Path>,
}

struct CurrentProfile {
    name: String,
    label: Option<String>,
    source: CurrentSource,
    workspace: Option<PathBuf>,
}

#[derive(Serialize)]
struct CurrentData {
    name: Option<String>,
    label: Option<String>,
    source: CurrentSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum CurrentSource {
    Flag,
    Env,
    Workspace,
    Default,
    None,
}

impl CurrentSource {
    fn description(self) -> &'static str {
        match self {
            Self::Flag => "--profile",
            Self::Env => "AIX_PROFILE",
            Self::Workspace => "workspace",
            Self::Default => "default_profile",
            Self::None => "no configured profile selected",
        }
    }
}
