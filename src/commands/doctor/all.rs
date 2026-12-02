use super::failure::safe_load_failure;
use super::report::{print_human, print_visual, DoctorCheck, DoctorReport};
use super::{check_gateway, check_sources, elapsed_ms};
use crate::config::{self, Config};
use crate::error::{AixError, DoctorFailureCategory};
use crate::output;
use color_eyre::Result;
use futures_util::{stream, StreamExt};
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_CONCURRENT_PROFILES: usize = 8;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ProfileStatus {
    Passed,
    Failed,
    Unsupported,
}

impl ProfileStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Passed => "PASS",
            Self::Failed => "FAIL",
            Self::Unsupported => "N/A",
        }
    }
}

#[derive(Serialize)]
struct ProfileChecks {
    name: String,
    status: ProfileStatus,
    checks: Vec<DoctorCheck>,
}

#[derive(Serialize)]
struct AllOutput<'a> {
    config_checks: &'a [DoctorCheck],
    profiles: &'a [ProfileChecks],
}

fn load_config(path: Option<&Path>, report: &mut DoctorReport) -> Option<Config> {
    let path = match config::find_config_path(path) {
        Ok(Some(path)) => path,
        _ => {
            report.fail(
                "config_discovery",
                "config could not be located",
                "pass --config <PATH> or set AIX_CONFIG",
                None,
                DoctorFailureCategory::Config,
            );
            return None;
        }
    };
    report.pass("config_discovery", "config file found", None);
    let config = match config::load(&path) {
        Ok(config) => config,
        Err(error) => {
            report.fail_with("config_loading", safe_load_failure(&error), None);
            return None;
        }
    };
    if config.profiles.is_empty() {
        report.fail(
            "config_loading",
            "config defines no profiles",
            "define at least one profile under [profiles]",
            None,
            DoctorFailureCategory::Config,
        );
        return None;
    }
    // Do not validate global defaults or resolve dynamic labels for a health
    // scan. An unrelated profile or selector should not suppress healthy checks.
    if config::load_env_files(&config).is_err() {
        report.fail(
            "config_loading",
            "a configured environment file could not be loaded",
            "check that configured env files exist and are readable",
            None,
            DoctorFailureCategory::Config,
        );
        return None;
    }
    report.pass("config_loading", "config parsed and env files loaded", None);
    Some(config)
}

async fn check_one(config: Arc<Config>, name: String, timeout: Duration) -> ProfileChecks {
    let mut report = DoctorReport::new();
    if config.profiles[&name].auth.is_chatgpt() {
        report.not_applicable("gateway_auth", "doctor requires an API-key profile");
        return ProfileChecks {
            name,
            status: ProfileStatus::Unsupported,
            checks: report.checks,
        };
    }

    // Configured key/URL sources may read files or invoke subprocesses. Run
    // those off the executor that drives the other profile probes.
    let lookup_name = name.clone();
    let started = Instant::now();
    let resolved = tokio::task::spawn_blocking(move || {
        let (key, endpoint) = check_sources(
            &mut report,
            config.profiles.get(&lookup_name),
            Some(&config),
            true,
        );
        (report, key, endpoint)
    })
    .await;
    let (mut report, key, endpoint) = match resolved {
        Ok(resolved) => resolved,
        Err(_) => {
            let mut report = DoctorReport::new();
            report.fail(
                "profile_sources",
                "profile source checks could not complete",
                "run aix doctor for this profile individually",
                Some(elapsed_ms(started.elapsed())),
                DoctorFailureCategory::Internal,
            );
            return ProfileChecks {
                name,
                status: ProfileStatus::Failed,
                checks: report.checks,
            };
        }
    };
    check_gateway(&mut report, key.as_ref(), endpoint.as_ref(), timeout).await;
    ProfileChecks {
        name,
        status: if report.failure_category.is_some() {
            ProfileStatus::Failed
        } else {
            ProfileStatus::Passed
        },
        checks: report.checks,
    }
}

pub(crate) async fn run(path: Option<PathBuf>, json: bool, timeout: Duration) -> Result<()> {
    let mut shared = DoctorReport::new();
    let config = load_config(path.as_deref(), &mut shared);
    let mut profiles = Vec::new();
    if let Some(config) = config {
        let config = Arc::new(config);
        let names: Vec<_> = config.profiles.keys().cloned().collect();
        profiles = stream::iter(names)
            .map(|name| check_one(Arc::clone(&config), name, timeout))
            .buffer_unordered(MAX_CONCURRENT_PROFILES)
            .collect()
            .await;
        profiles.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    }

    let report = AllOutput {
        config_checks: &shared.checks,
        profiles: &profiles,
    };
    if let Some(category) = shared.failure_category {
        let mut stderr = std::io::stderr().lock();
        if json {
            output::print_json_to("doctor", report, &mut stderr)?;
        } else {
            print_all(&report, &mut stderr, crate::output::human::enabled_stderr())?;
        }
        return Err(AixError::DoctorChecksFailed { category }.into());
    }
    if json {
        output::print_json("doctor", report)?;
    } else {
        print_all(
            &report,
            &mut std::io::stdout().lock(),
            crate::output::human::enabled(),
        )?;
    }
    Ok(())
}

fn print_all(report: &AllOutput<'_>, output: &mut impl Write, visual: bool) -> std::io::Result<()> {
    let print_checks = if visual { print_visual } else { print_human };
    if visual {
        writeln!(output, "Diagnostics · all profiles")?;
    }
    print_checks(report.config_checks, output)?;
    for profile in report.profiles {
        // Debug quoting prevents profile names from emitting control sequences.
        writeln!(
            output,
            "\n{} profile {:?}",
            profile.status.label(),
            profile.name
        )?;
        print_checks(&profile.checks, output)?;
    }
    Ok(())
}
