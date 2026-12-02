//! Support reports deliberately use an allowlist of scalars and enums.
//! Do not reuse the output of normal checks, which may evolve independently.

use crate::config::{self, Config};
use crate::error::AixError;
use crate::output;
use color_eyre::Result;
use serde::Serialize;
use std::io;
use std::path::PathBuf;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ConfigStatus {
    Missing,
    Unreadable,
    Invalid,
    Parsed,
}

impl ConfigStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Unreadable => "unreadable",
            Self::Invalid => "invalid",
            Self::Parsed => "parsed (not fully validated)",
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ProfileReference {
    Unset,
    Defined,
    Undefined,
}

impl ProfileReference {
    fn resolve(config: &Config, name: Option<&str>) -> Self {
        match name {
            None => Self::Unset,
            Some(name) if config.profiles.contains_key(name) => Self::Defined,
            Some(_) => Self::Undefined,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Unset => "unset",
            Self::Defined => "defined",
            Self::Undefined => "references a missing profile",
        }
    }
}

#[derive(Serialize)]
struct Inventory {
    profiles: usize,
    api_key_profiles: usize,
    chatgpt_profiles: usize,
    configured_tools: usize,
    workspace_rules: usize,
    default_profile: ProfileReference,
    requested_profile: ProfileReference,
    cache_enabled: bool,
}

impl Inventory {
    fn from_config(config: &Config, requested_profile: Option<&str>) -> Self {
        let profiles = config.profiles.len();
        let chatgpt_profiles = config
            .profiles
            .values()
            .filter(|profile| profile.auth.is_chatgpt())
            .count();
        Self {
            profiles,
            api_key_profiles: profiles - chatgpt_profiles,
            chatgpt_profiles,
            configured_tools: config.tools.len(),
            workspace_rules: config.workspaces.len(),
            default_profile: ProfileReference::resolve(config, config.default_profile.as_deref()),
            requested_profile: ProfileReference::resolve(config, requested_profile),
            cache_enabled: !config.cache.disabled,
        }
    }
}

#[derive(Serialize)]
struct SupportReport {
    mode: &'static str,
    aix_version: &'static str,
    os: &'static str,
    arch: &'static str,
    config_status: ConfigStatus,
    inventory: Option<Inventory>,
    gateway_checks: &'static str,
    credential_checks: &'static str,
}

fn collect_inventory(
    config_path: Option<PathBuf>,
    requested_profile: Option<&str>,
) -> (ConfigStatus, Option<Inventory>) {
    let path = match config::find_config_path(config_path.as_deref()) {
        Ok(Some(path)) => path,
        Ok(None) => return (ConfigStatus::Missing, None),
        Err(_) => return (ConfigStatus::Unreadable, None),
    };
    // Do not open a FIFO or device as a configuration input.
    match path.metadata() {
        Ok(metadata) if metadata.is_file() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return (ConfigStatus::Missing, None);
        }
        _ => return (ConfigStatus::Unreadable, None),
    }
    match config::load(&path) {
        Ok(config) => (
            ConfigStatus::Parsed,
            Some(Inventory::from_config(&config, requested_profile)),
        ),
        Err(AixError::ParseError { source, .. }) if source.is::<io::Error>() => {
            (ConfigStatus::Unreadable, None)
        }
        Err(_) => (ConfigStatus::Invalid, None),
    }
}

pub(crate) fn run(
    config_path: Option<PathBuf>,
    requested_profile: Option<&str>,
    json: bool,
) -> Result<()> {
    let (config_status, inventory) = collect_inventory(config_path, requested_profile);
    let report = SupportReport {
        mode: "support_report",
        aix_version: env!("CARGO_PKG_VERSION"),
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        config_status,
        inventory,
        gateway_checks: "not_run",
        credential_checks: "not_run",
    };
    if json {
        output::print_json("doctor", report)?;
    } else {
        println!("aix support report");
        println!("Version    {}", report.aix_version);
        println!("Platform   {} / {}", report.os, report.arch);
        println!("Config     {}", report.config_status.label());
        if let Some(inventory) = report.inventory {
            println!(
                "Profiles   {} ({} API-key, {} ChatGPT)",
                inventory.profiles, inventory.api_key_profiles, inventory.chatgpt_profiles
            );
            println!("Default    {}", inventory.default_profile.label());
            println!("Requested  {}", inventory.requested_profile.label());
            println!("Tools      {} configured", inventory.configured_tools);
            println!("Workspace  {} rules", inventory.workspace_rules);
            println!(
                "Cache      {}",
                if inventory.cache_enabled {
                    "enabled"
                } else {
                    "disabled"
                }
            );
        }
        println!("Secrets and gateway connectivity were not checked.");
    }
    Ok(())
}
