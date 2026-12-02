use crate::error::GateFailureCategory;
use crate::output::{self, human};
use color_eyre::Result;
use serde::Serialize;
use serde_json::Value;
use std::io::{self, Write};

pub(super) struct GateReport {
    pub(super) checks: Vec<GateCheck>,
    pub(super) failure_category: Option<GateFailureCategory>,
}

impl GateReport {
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
        details: Option<Value>,
    ) {
        self.checks
            .push(GateCheck::new(name, CheckStatus::Pass, message, details));
    }

    pub(super) fn fail(
        &mut self,
        name: &'static str,
        message: impl Into<String>,
        details: Option<Value>,
        category: GateFailureCategory,
    ) {
        if self.failure_category.is_none() {
            self.failure_category = Some(category);
        }
        self.checks
            .push(GateCheck::new(name, CheckStatus::Fail, message, details));
    }

    pub(super) fn skipped(&mut self, name: &'static str, reason: &str) {
        self.checks.push(GateCheck::new(
            name,
            CheckStatus::Skipped,
            format!("skipped: {reason}"),
            None,
        ));
    }

    pub(super) fn not_applicable(&mut self, name: &'static str, reason: &str) {
        self.checks.push(GateCheck::new(
            name,
            CheckStatus::NotApplicable,
            format!("not applicable: {reason}"),
            None,
        ));
    }
}

#[derive(Serialize)]
pub(super) struct GateOutput<'a> {
    pub(super) checks: &'a [GateCheck],
}

#[derive(Serialize)]
pub(super) struct GateCheck {
    name: &'static str,
    status: CheckStatus,
    message: String,
    details: Option<Value>,
}

impl GateCheck {
    fn new(
        name: &'static str,
        status: CheckStatus,
        message: impl Into<String>,
        details: Option<Value>,
    ) -> Self {
        Self {
            name,
            status,
            message: message.into(),
            details,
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

pub(super) fn print_report(report: &GateReport, json: bool, policy: &str) -> Result<()> {
    let failed = report.failure_category.is_some();
    if json {
        let output_data = GateOutput {
            checks: &report.checks,
        };
        if failed {
            let mut stderr = std::io::stderr().lock();
            output::print_json_to("gate", output_data, &mut stderr)?;
        } else {
            output::print_json("gate", output_data)?;
        }
    } else if failed {
        let mut stderr = std::io::stderr().lock();
        if human::enabled_stderr() {
            print_visual(report, policy, &mut stderr)?;
        } else {
            print_human(&report.checks, &mut stderr)?;
        }
    } else {
        let mut stdout = std::io::stdout().lock();
        if human::enabled() {
            print_visual(report, policy, &mut stdout)?;
        } else {
            print_human(&report.checks, &mut stdout)?;
        }
    }
    Ok(())
}

fn print_visual(report: &GateReport, policy: &str, output: &mut impl Write) -> io::Result<()> {
    writeln!(output, "Policy preflight · {}", human::sanitize(policy))?;
    for (index, check) in report.checks.iter().enumerate() {
        let branch = if index + 1 == report.checks.len() {
            "└─"
        } else {
            "├─"
        };
        let status = match check.status {
            CheckStatus::Pass => "✓ Pass",
            CheckStatus::Fail => "× Fail",
            CheckStatus::Skipped => "— Skip",
            CheckStatus::NotApplicable => "— N/A",
        };
        let detail = policy_detail(check);
        writeln!(
            output,
            "{branch} {status} · {}: {}{detail}",
            check.name.replace('_', " "),
            human::sanitize(&check.message)
        )?;
    }
    writeln!(
        output,
        "{}",
        if report.failure_category.is_some() {
            "× Preflight failed"
        } else {
            "✓ Preflight passed"
        }
    )
}

// Allow only known policy metadata. Never dump arbitrary check details into
// a terminal: other check details may describe gateway or credential probes.
fn policy_detail(check: &GateCheck) -> String {
    let Some(details) = &check.details else {
        return String::new();
    };
    let value = match check.name {
        "profile" => details["name"]
            .as_str()
            .or_else(|| details["effective_profile"].as_str())
            .map(human::sanitize),
        "duration" => details["max_duration"].as_str().map(human::sanitize),
        "models" => details["required"].as_array().map(|models| {
            models
                .iter()
                .filter_map(Value::as_str)
                .map(human::sanitize)
                .collect::<Vec<_>>()
                .join(", ")
        }),
        _ => None,
    };
    value
        .filter(|value| !value.is_empty())
        .map_or_else(String::new, |value| format!(" · {value}"))
}

fn print_human(checks: &[GateCheck], output: &mut impl Write) -> io::Result<()> {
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
