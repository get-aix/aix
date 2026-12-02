use super::failure::CheckFailure;
use crate::error::DoctorFailureCategory;
use crate::output::human;
use serde::Serialize;
use std::io::{self, Write};

pub(super) struct DoctorReport {
    pub(super) checks: Vec<DoctorCheck>,
    pub(super) failure_category: Option<DoctorFailureCategory>,
}

impl DoctorReport {
    pub(super) fn new() -> Self {
        Self {
            checks: Vec::with_capacity(9),
            failure_category: None,
        }
    }

    pub(super) fn pass(
        &mut self,
        name: &'static str,
        message: impl Into<String>,
        duration_ms: Option<u64>,
    ) {
        self.checks.push(DoctorCheck::new(
            name,
            CheckStatus::Pass,
            message,
            duration_ms,
        ));
    }

    pub(super) fn fail(
        &mut self,
        name: &'static str,
        message: impl Into<String>,
        hint: &'static str,
        duration_ms: Option<u64>,
        category: DoctorFailureCategory,
    ) {
        self.fail_with(
            name,
            CheckFailure::new(message, hint, category),
            duration_ms,
        );
    }

    pub(super) fn fail_with(
        &mut self,
        name: &'static str,
        failure: CheckFailure,
        duration_ms: Option<u64>,
    ) {
        if self.failure_category.is_none() {
            self.failure_category = Some(failure.category);
        }
        self.checks.push(DoctorCheck::new(
            name,
            CheckStatus::Fail,
            format!("{}; hint: {}", failure.message, failure.hint),
            duration_ms,
        ));
    }

    pub(super) fn skipped(&mut self, name: &'static str, reason: &str) {
        self.checks.push(DoctorCheck::new(
            name,
            CheckStatus::Skipped,
            format!("skipped: {reason}"),
            None,
        ));
    }

    pub(super) fn not_applicable(&mut self, name: &'static str, reason: &str) {
        self.checks.push(DoctorCheck::new(
            name,
            CheckStatus::NotApplicable,
            format!("not applicable: {reason}"),
            None,
        ));
    }
}

#[derive(Serialize)]
pub(super) struct DoctorOutput<'a> {
    pub(super) checks: &'a [DoctorCheck],
}

#[derive(Serialize)]
pub(super) struct DoctorCheck {
    name: &'static str,
    status: CheckStatus,
    message: String,
    duration_ms: Option<u64>,
}

impl DoctorCheck {
    fn new(
        name: &'static str,
        status: CheckStatus,
        message: impl Into<String>,
        duration_ms: Option<u64>,
    ) -> Self {
        Self {
            name,
            status,
            message: message.into(),
            duration_ms,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum CheckStatus {
    Pass,
    Fail,
    Skipped,
    NotApplicable,
}

pub(super) fn print_command(
    checks: &[DoctorCheck],
    output: &mut impl Write,
    visual: bool,
) -> io::Result<()> {
    if visual {
        writeln!(output, "Diagnostics")?;
        print_visual(checks, output)
    } else {
        print_human(checks, output)
    }
}

pub(super) fn print_visual(checks: &[DoctorCheck], output: &mut impl Write) -> io::Result<()> {
    let sections = ["Configuration", "Credentials", "Gateway", "Tools", "Other"];
    let mut totals = [0; 4];
    for section in sections {
        let group: Vec<_> = checks
            .iter()
            .filter(|check| section_for(check.name) == section)
            .collect();
        if group.is_empty() {
            continue;
        }
        writeln!(output, "{section}")?;
        for (index, check) in group.iter().enumerate() {
            let branch = if index + 1 == group.len() {
                "└─"
            } else {
                "├─"
            };
            let (category, status) = match check.status {
                CheckStatus::Pass => (0, "✓ Pass"),
                CheckStatus::Fail => (1, "× Fail"),
                CheckStatus::Skipped => (2, "— Skip"),
                CheckStatus::NotApplicable => (3, "— N/A"),
            };
            totals[category] += 1;
            let duration = check
                .duration_ms
                .map_or_else(String::new, |ms| format!(" · {ms} ms"));
            writeln!(
                output,
                "{branch} {status} · {}: {}{duration}",
                check.name.replace('_', " "),
                human::sanitize(&check.message),
            )?;
        }
    }
    let [passed, failed, skipped, na] = totals;
    writeln!(
        output,
        "{passed} passed · {failed} failed · {skipped} skipped · {na} not applicable"
    )
}

fn section_for(name: &str) -> &'static str {
    match name {
        "config_discovery" | "config_loading" | "config_validation" | "profile_selection"
        | "cache_directory" => "Configuration",
        "api_key" | "base_url" => "Credentials",
        "gateway_auth" | "model_discovery" | "budget_info" => "Gateway",
        "tool_executable" | "tool_config_dir" => "Tools",
        _ => "Other",
    }
}

pub(super) fn print_human(checks: &[DoctorCheck], output: &mut impl Write) -> io::Result<()> {
    for check in checks {
        let status = match check.status {
            CheckStatus::Pass => "PASS",
            CheckStatus::Fail => "FAIL",
            CheckStatus::Skipped => "SKIP",
            CheckStatus::NotApplicable => "N/A",
        };
        writeln!(output, "{status:4} {} — {}", check.name, check.message)?;
    }
    Ok(())
}
