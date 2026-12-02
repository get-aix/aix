use crate::cache::{prompt_budget, Cache};
use crate::cli::SegmentFormat;
use crate::commands::current::{self, CurrentSource};
use crate::{config, output};
use color_eyre::Result;
use serde::Serialize;
use std::path::PathBuf;

pub fn run(
    config_path: Option<PathBuf>,
    explicit_profile: Option<&str>,
    json: bool,
    format: SegmentFormat,
) -> Result<()> {
    // Never run full validation, load env files, or resolve labels/secrets.
    let path = config::find_config_path(config_path.as_deref())?;
    let include_budget = matches!(format, SegmentFormat::Budget);
    let config_file = if include_budget {
        path.as_deref().and_then(prompt_budget::ConfigFile::capture)
    } else {
        None
    };
    let cfg = config_file
        .as_ref()
        .map(prompt_budget::ConfigFile::path)
        .or(path.as_deref())
        .map(config::load)
        .transpose()?;
    if let Some(cfg) = &cfg {
        config::validate_workspace_profiles(cfg)?;
    }
    let selection = cfg
        .as_ref()
        .and_then(|cfg| current::select(cfg, explicit_profile));
    let budget = include_budget.then(|| {
        let observation = cfg
            .as_ref()
            .zip(selection.as_ref())
            .zip(config_file)
            .filter(|((cfg, selected), _)| {
                prompt_budget::has_stable_sources(cfg, &cfg.profiles[selected.name])
            })
            .map_or(
                prompt_budget::Observation::Unavailable,
                |((cfg, selected), file)| {
                    Cache::from_config(&cfg.cache).prompt_budget(&file.bind(selected.name))
                },
            );
        Budget::from(observation)
    });

    if json || matches!(format, SegmentFormat::Json) {
        output::print_json(
            "segment",
            SegmentData {
                profile: selection.as_ref().map(|selected| selected.name),
                source: selection.map_or(CurrentSource::None, |selected| selected.source),
                budget,
            },
        )?;
    } else if let Some(budget) = budget {
        match budget {
            Budget::Observed {
                remaining_usd,
                observed_at,
            } if remaining_usd < 0.0 => {
                println!(
                    "Observed ${:.2} over key budget at {observed_at}",
                    -remaining_usd
                );
            }
            Budget::Observed {
                remaining_usd,
                observed_at,
            } => {
                println!("Observed ${remaining_usd:.2} key budget remaining at {observed_at}");
            }
            Budget::Stale => println!("Budget snapshot stale"),
            Budget::Unavailable => println!("Budget snapshot unavailable"),
        }
    } else if let Some(selected) = selection {
        let safe_name = prompt_safe_name(selected.name);
        match format {
            SegmentFormat::Compact => println!("[{safe_name}]"),
            SegmentFormat::Profile => println!("{safe_name}"),
            SegmentFormat::Budget | SegmentFormat::Json => unreachable!("handled above"),
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct SegmentData<'a> {
    profile: Option<&'a str>,
    source: CurrentSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    budget: Option<Budget>,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Budget {
    Observed {
        remaining_usd: f64,
        observed_at: String,
    },
    Stale,
    Unavailable,
}

impl From<prompt_budget::Observation> for Budget {
    fn from(observation: prompt_budget::Observation) -> Self {
        match observation {
            prompt_budget::Observation::Available(sample) => {
                let Some(observed_at) = super::spend::report::format_unix(sample.observed_at)
                else {
                    return Self::Unavailable;
                };
                Self::Observed {
                    remaining_usd: sample.remaining_usd,
                    observed_at,
                }
            }
            prompt_budget::Observation::Stale => Self::Stale,
            prompt_budget::Observation::Unavailable => Self::Unavailable,
        }
    }
}

/// Exclude shell prompt expansion metacharacters, terminal escape sequences,
/// and line breaks. JSON retains the exact configured name for consumers.
fn prompt_safe_name(name: &str) -> String {
    name.chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}
