use super::report::DoctorReport;
use crate::commands::launch;
use crate::config::{Config, Profile};
use crate::error::DoctorFailureCategory;
use std::path::Path;

pub(super) fn diagnose(
    report: &mut DoctorReport,
    name: &str,
    config: Option<&Config>,
    profile: Option<&Profile>,
    config_path: Option<&Path>,
) {
    // Match the named launcher: a configured command wins; otherwise the
    // logical tool name is the binary. Never run the binary or print its path.
    if let Some(config) = config {
        let program = config
            .tools
            .get(name)
            .and_then(|tool| tool.command.as_deref())
            .unwrap_or(name);
        if launch::validate_executable(program).is_ok() {
            report.pass("tool_executable", "tool launcher was found", None);
        } else {
            report.fail(
                "tool_executable",
                "tool launcher was not found",
                "install the binary on PATH or configure the command under [tools.<name>]",
                None,
                DoctorFailureCategory::Config,
            );
        }
    } else {
        report.skipped("tool_executable", "the AIX config could not be validated");
    }

    if name != "codex" {
        return;
    }
    let Some((profile, config_path)) = profile.zip(config_path) else {
        report.skipped(
            "tool_config_dir",
            "a valid profile and AIX config are required",
        );
        return;
    };
    let Some(codex) = &profile.tool_configs.codex else {
        report.not_applicable(
            "tool_config_dir",
            "no profile-specific Codex directory configured",
        );
        return;
    };
    match launch::expand_codex_config_dir(config_path, &codex.config_dir)
        .and_then(|path| launch::check_codex_config_dir(&path))
    {
        Ok(()) => report.pass("tool_config_dir", "profile-specific Codex directory is readable", None),
        Err(reason) => report.fail(
            "tool_config_dir",
            format!("profile-specific Codex directory {reason}; launch would use standard configuration"),
            "check [profiles.<name>.tool_configs.codex].config_dir",
            None,
            DoctorFailureCategory::Config,
        ),
    }
}
