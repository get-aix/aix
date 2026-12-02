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
    // Deliberately do not run full config validation: it can resolve profile
    // labels. Prompt rendering also never loads env files or opens the cache.
    let cfg = config::find_config_path(config_path.as_deref())?
        .as_deref()
        .map(config::load)
        .transpose()?;
    if let Some(cfg) = &cfg {
        config::validate_workspace_profiles(cfg)?;
    }
    let selection = cfg
        .as_ref()
        .and_then(|cfg| current::select(cfg, explicit_profile));
    if json || matches!(format, SegmentFormat::Json) {
        output::print_json(
            "segment",
            SegmentData {
                profile: selection.as_ref().map(|selected| selected.name),
                source: selection.map_or(CurrentSource::None, |selected| selected.source),
            },
        )?;
    } else if let Some(selected) = selection {
        let safe_name = prompt_safe_name(selected.name);
        match format {
            SegmentFormat::Compact => println!("[{safe_name}]"),
            SegmentFormat::Profile => println!("{safe_name}"),
            SegmentFormat::Json => unreachable!("JSON is handled above"),
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct SegmentData<'a> {
    profile: Option<&'a str>,
    source: CurrentSource,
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
