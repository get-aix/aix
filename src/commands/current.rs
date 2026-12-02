use crate::cli::CurrentFormat;
use crate::config;
use crate::error::AixError;
use crate::output;
use color_eyre::Result;
use serde::Serialize;
use std::path::PathBuf;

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
            let workspace = config::workspace_profile(&cfg);
            let env_profile = std::env::var("AIX_PROFILE").ok();
            let selected = if let Some(name) = explicit_profile {
                if !cfg.profiles.contains_key(&name) {
                    return Err(AixError::ProfileNotFound {
                        name,
                        available_hint: config::format_available_profiles(&cfg),
                    }
                    .into());
                }
                Some((name, CurrentSource::Flag))
            } else {
                env_profile
                    .filter(|name| cfg.profiles.contains_key(name))
                    .map(|name| (name, CurrentSource::Env))
                    .or_else(|| {
                        workspace.map(|entry| (entry.profile.clone(), CurrentSource::Workspace))
                    })
                    .or_else(|| {
                        cfg.default_profile
                            .as_ref()
                            .filter(|name| cfg.profiles.contains_key(*name))
                            .map(|name| (name.clone(), CurrentSource::Default))
                    })
            };
            match selected {
                Some((name, source)) => {
                    let label = if json {
                        let profile = &cfg.profiles[&name];
                        Some(match &profile.label {
                            Some(value) => value.resolve()?,
                            None => name.clone(),
                        })
                    } else {
                        None
                    };
                    let workspace = workspace
                        .filter(|_| matches!(source, CurrentSource::Workspace))
                        .map(|workspace| workspace.path.clone());
                    Some(CurrentProfile {
                        name,
                        label,
                        source,
                        workspace,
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

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum CurrentSource {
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
