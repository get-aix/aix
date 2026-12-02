use assert_cmd::Command;
use assert_fs::prelude::*;
use assert_fs::TempDir;
use chrono::{DateTime, Duration, Local, NaiveDate, Utc};
use serde_json::{json, Value};
use wiremock::MockServer;

fn write_config(dir: &TempDir, base_url: &str, gateway: Option<&str>) -> std::path::PathBuf {
    let file = dir.child("aix.toml");
    let gateway = gateway.map_or(String::new(), |gateway| format!("gateway = \"{gateway}\""));
    file.write_str(&format!(
        r#"
[endpoint]
base_url = "{base_url}"
{gateway}

[profiles.test]
api_key = "usage-test-key"
"#
    ))
    .unwrap();
    file.path().to_path_buf()
}

fn write_chatgpt_config(dir: &TempDir) -> std::path::PathBuf {
    let file = dir.child("chatgpt.toml");
    file.write_str("[profiles.personal]\nlabel = 'Personal'\nauth = { type = 'chatgpt' }\n")
        .unwrap();
    file.path().to_path_buf()
}

struct LocalEventFixture<'a> {
    event_id: &'a str,
    profile: &'a str,
    tool: &'a str,
    run_id: Option<&'a str>,
    model: Option<&'a str>,
    protocol: &'a str,
    outcome: &'a str,
    input_total: Option<u64>,
    input_uncached: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    output: Option<u64>,
    total: Option<u64>,
}

fn write_local_event(state_dir: &std::path::Path, date: NaiveDate, event: LocalEventFixture<'_>) {
    let started_at = date
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_local_timezone(Local)
        .single()
        .unwrap()
        .timestamp_millis();
    let utc_date = DateTime::<Utc>::from_timestamp_millis(started_at)
        .unwrap()
        .format("%Y-%m-%d")
        .to_string();
    let directory = state_dir.join("usage/events").join(utc_date);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join(format!("{}.json", event.event_id)),
        serde_json::to_vec(&json!({
            "schema_version": 1,
            "event_id": event.event_id,
            "started_at_unix_ms": started_at as u64,
            "finished_at_unix_ms": started_at as u64 + 10,
            "duration_ms": 10,
            "profile": event.profile,
            "logical_tool_name": event.tool,
            "run_id": event.run_id,
            "run_policy": null,
            "protocol": event.protocol,
            "model": event.model,
            "outcome": event.outcome,
            "http_status": if event.outcome == "succeeded" { 200 } else { 500 },
            "error_category": null,
            "input_tokens_total": event.input_total,
            "input_tokens_uncached": event.input_uncached,
            "cache_read_input_tokens": event.cache_read,
            "cache_write_input_tokens": event.cache_write,
            "output_tokens": event.output,
            "total_tokens": event.total,
            "request_count": 1,
            "usage_completeness": if event.input_total.is_some() && event.output.is_some() { "complete" } else { "unavailable" },
            "actual_cost_usd": null,
            "cost_source": null,
            "prompt": "private prompt content must never appear in reports"
        }))
        .unwrap(),
    )
    .unwrap();
}

fn run_local_usage(
    config: &std::path::Path,
    state_dir: &std::path::Path,
    start: &str,
    end: &str,
    filters: &[&str],
) -> std::process::Output {
    Command::cargo_bin("aix")
        .unwrap()
        .args([
            "--config",
            config.to_str().unwrap(),
            "usage",
            "personal",
            "--start",
            start,
            "--end",
            end,
            "--json",
        ])
        .args(filters)
        .env("AIX_STATE_DIR", state_dir)
        .output()
        .unwrap()
}

#[test]
fn usage_rejects_invalid_or_conflicting_date_arguments() {
    let dir = TempDir::new().unwrap();
    let config = write_config(&dir, "http://127.0.0.1:1", None);

    let invalid = [
        vec!["--since", "0d"],
        vec!["--since", "seven days"],
        vec!["--start", "2026-09-02", "--end", "2026-09-01"],
        vec!["--start", "2026-9-01", "--end", "2026-09-02"],
        vec!["--start", "2026-09-01"],
        vec![
            "--since",
            "7d",
            "--start",
            "2026-09-01",
            "--end",
            "2026-09-02",
        ],
    ];

    for args in invalid {
        let mut command = Command::cargo_bin("aix").unwrap();
        let output = command
            .arg("--config")
            .arg(config.to_str().unwrap())
            .arg("usage")
            .arg("test")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn chatgpt_usage_reports_local_events_and_filters_normalized_usage() {
    let dir = TempDir::new().unwrap();
    let config = write_chatgpt_config(&dir);
    let state = dir.path().join("state");
    let today = Local::now().date_naive();
    let yesterday = today - Duration::days(1);
    let before_range = yesterday - Duration::days(1);

    write_local_event(
        &state,
        today,
        LocalEventFixture {
            event_id: "00000000-0000-4000-8000-000000000001",
            profile: "personal",
            tool: "opencode",
            run_id: Some("run-openai"),
            model: Some("gpt-test"),
            protocol: "openai_responses",
            outcome: "succeeded",
            input_total: Some(100),
            input_uncached: Some(70),
            cache_read: Some(30),
            cache_write: Some(0),
            output: Some(10),
            total: Some(110),
        },
    );
    write_local_event(
        &state,
        yesterday,
        LocalEventFixture {
            event_id: "00000000-0000-4000-8000-000000000002",
            profile: "personal",
            tool: "codex",
            run_id: Some("run-anthropic"),
            model: Some("claude-test"),
            protocol: "anthropic_messages",
            outcome: "failed",
            input_total: Some(50),
            input_uncached: Some(15),
            cache_read: Some(30),
            cache_write: Some(5),
            output: Some(20),
            total: Some(70),
        },
    );
    write_local_event(
        &state,
        before_range,
        LocalEventFixture {
            event_id: "00000000-0000-4000-8000-000000000003",
            profile: "personal",
            tool: "opencode",
            run_id: Some("old-run"),
            model: Some("gpt-test"),
            protocol: "openai_responses",
            outcome: "succeeded",
            input_total: Some(999),
            input_uncached: Some(999),
            cache_read: Some(0),
            cache_write: Some(0),
            output: Some(999),
            total: Some(1998),
        },
    );
    write_local_event(
        &state,
        today,
        LocalEventFixture {
            event_id: "00000000-0000-4000-8000-000000000004",
            profile: "other",
            tool: "opencode",
            run_id: Some("other-run"),
            model: Some("gpt-test"),
            protocol: "openai_responses",
            outcome: "succeeded",
            input_total: Some(999),
            input_uncached: Some(999),
            cache_read: Some(0),
            cache_write: Some(0),
            output: Some(999),
            total: Some(1998),
        },
    );

    let start = yesterday.format("%Y-%m-%d").to_string();
    let end = today.format("%Y-%m-%d").to_string();
    let output = run_local_usage(&config, &state, &start, &end, &[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: Value = serde_json::from_str(&stdout).unwrap();
    let data = &parsed["data"];
    assert_eq!(data["source"], "local_gateway");
    assert_eq!(data["status"], "available");
    assert_eq!(data["profile"], "personal");
    assert_eq!(data["metrics"]["request_count"], 2);
    assert_eq!(data["metrics"]["successful_requests"], 1);
    assert_eq!(data["metrics"]["failed_requests"], 1);
    assert_eq!(data["metrics"]["input_tokens_total"], 150);
    assert_eq!(data["metrics"]["input_tokens_uncached"], 85);
    assert_eq!(data["metrics"]["cache_read_input_tokens"], 60);
    assert_eq!(data["metrics"]["cache_write_input_tokens"], 5);
    assert_eq!(data["metrics"]["output_tokens"], 30);
    assert_eq!(data["metrics"]["total_tokens"], 180);
    assert_eq!(data["daily"].as_array().unwrap().len(), 2);
    assert_eq!(data["models"].as_array().unwrap().len(), 2);
    assert_eq!(data["tools"].as_array().unwrap().len(), 2);
    assert_eq!(data["protocols"].as_array().unwrap().len(), 2);
    assert_eq!(data["runs"].as_array().unwrap().len(), 2);
    assert_eq!(data["billing"]["status"], "not_applicable");
    assert!(data["billing"]["actual_spend"].is_null());
    assert!(!stdout.contains("private prompt content"));
    assert!(!stdout.contains(state.to_str().unwrap()));

    for filter in [
        vec!["--model", "gpt-test"],
        vec!["--tool", "codex"],
        vec!["--run", "run-anthropic"],
        vec!["--protocol", "anthropic_messages"],
    ] {
        let filtered = run_local_usage(&config, &state, &start, &end, &filter);
        assert!(
            filtered.status.success(),
            "{}",
            String::from_utf8_lossy(&filtered.stderr)
        );
        let data: Value = serde_json::from_slice(&filtered.stdout).unwrap();
        assert_eq!(data["data"]["metrics"]["request_count"], 1);
        let (breakdown, dimension) = match filter[0] {
            "--model" => ("models", "model"),
            "--tool" => ("tools", "tool"),
            "--run" => ("runs", "run_id"),
            _ => ("protocols", "protocol"),
        };
        assert_eq!(data["data"][breakdown][0][dimension], filter[1]);
    }
}

#[test]
fn local_usage_without_events_returns_a_safe_empty_report() {
    let dir = TempDir::new().unwrap();
    let config = write_chatgpt_config(&dir);
    let state = dir.path().join("empty-state");
    let today = Local::now().date_naive();
    let date = today.format("%Y-%m-%d").to_string();
    let output = run_local_usage(&config, &state, &date, &date, &[]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["data"]["status"], "empty");
    assert_eq!(parsed["data"]["metrics"]["request_count"], 0);
    assert_eq!(parsed["data"]["billing"]["status"], "not_applicable");
    assert!(stdout.contains("No local usage events"));
    assert!(!stdout.contains(state.to_str().unwrap()));
}

#[test]
fn local_usage_marks_malformed_event_neighbors_as_partial_without_leaking_paths() {
    let dir = TempDir::new().unwrap();
    let config = write_chatgpt_config(&dir);
    let state = dir.path().join("state");
    let today = Local::now().date_naive();
    let date = today.format("%Y-%m-%d").to_string();
    write_local_event(
        &state,
        today,
        LocalEventFixture {
            event_id: "00000000-0000-4000-8000-000000000008",
            profile: "personal",
            tool: "opencode",
            run_id: Some("partial-run"),
            model: Some("gpt-test"),
            protocol: "openai_responses",
            outcome: "succeeded",
            input_total: Some(10),
            input_uncached: Some(10),
            cache_read: Some(0),
            cache_write: Some(0),
            output: Some(4),
            total: Some(14),
        },
    );
    let event_day = std::fs::read_dir(state.join("usage/events"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(event_day.join("malformed.json"), b"not-json").unwrap();

    let output = run_local_usage(&config, &state, &date, &date, &[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["data"]["status"], "partial");
    assert_eq!(parsed["data"]["metrics"]["request_count"], 1);
    assert!(parsed["data"]["message"]
        .as_str()
        .unwrap()
        .contains("totals may be incomplete"));
    assert!(!stdout.contains(state.to_str().unwrap()));
}

#[tokio::test]
async fn local_usage_filters_use_observed_events_without_http() {
    let server = MockServer::start().await;
    let today = Local::now().date_naive();
    let date = today.format("%Y-%m-%d").to_string();
    let dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), None);
    let state = dir.path().join("state");
    write_local_event(
        &state,
        today,
        LocalEventFixture {
            event_id: "00000000-0000-4000-8000-000000000006",
            profile: "test",
            tool: "opencode",
            run_id: Some("local-only-run"),
            model: Some("gpt-local"),
            protocol: "openai_responses",
            outcome: "succeeded",
            input_total: Some(12),
            input_uncached: Some(12),
            cache_read: Some(0),
            cache_write: Some(0),
            output: Some(3),
            total: Some(15),
        },
    );
    let output = Command::cargo_bin("aix")
        .unwrap()
        .args([
            "--config",
            config.to_str().unwrap(),
            "usage",
            "test",
            "--tool",
            "opencode",
            "--start",
            &date,
            "--end",
            &date,
            "--json",
        ])
        .env("AIX_STATE_DIR", &state)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(parsed["data"]["source"], "local_gateway");
    assert_eq!(parsed["data"]["metrics"]["request_count"], 1);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn api_key_usage_needs_no_gateway_or_key_secret_and_reports_unknown_cost_safely() {
    let server = MockServer::start().await;
    let dir = TempDir::new().unwrap();
    let today = Local::now().date_naive();
    let date = today.format("%Y-%m-%d").to_string();
    let config = dir.child("api-key.toml");
    config
        .write_str(&format!(
            "[endpoint]\nbase_url = '{}'\n\n[profiles.test]\napi_key = {{ env = 'AIX_USAGE_MISSING_KEY' }}\nbase_url = {{ env = 'AIX_USAGE_MISSING_PROFILE_URL' }}\n",
            server.uri()
        ))
        .unwrap();
    let state = dir.path().join("state");
    write_local_event(
        &state,
        today,
        LocalEventFixture {
            event_id: "00000000-0000-4000-8000-000000000007",
            profile: "test",
            tool: "codex",
            run_id: Some("local-api-key-run"),
            model: Some("model-api-key"),
            protocol: "anthropic_messages",
            outcome: "succeeded",
            input_total: Some(30),
            input_uncached: Some(25),
            cache_read: Some(5),
            cache_write: Some(0),
            output: Some(8),
            total: Some(38),
        },
    );

    let output = Command::cargo_bin("aix")
        .unwrap()
        .args([
            "--config",
            config.to_str().unwrap(),
            "usage",
            "test",
            "--model",
            "model-api-key",
            "--tool",
            "codex",
            "--protocol",
            "anthropic_messages",
            "--run",
            "local-api-key-run",
            "--start",
            &date,
            "--end",
            &date,
            "--json",
        ])
        .env("AIX_STATE_DIR", &state)
        .env_remove("AIX_USAGE_MISSING_KEY")
        .env_remove("AIX_USAGE_MISSING_PROFILE_URL")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let parsed: Value = serde_json::from_str(&stdout).unwrap();
    let data = &parsed["data"];
    assert_eq!(data["source"], "local_gateway");
    assert_eq!(data["status"], "available");
    assert_eq!(data["profile"], "test");
    assert_eq!(data["start_date"], date);
    assert_eq!(data["end_date"], date);
    assert_eq!(data["metrics"]["request_count"], 1);
    assert_eq!(data["metrics"]["total_tokens"], 38);
    assert_eq!(data["model_filter"], "model-api-key");
    assert_eq!(data["models"][0]["model"], "model-api-key");
    assert_eq!(data["tools"][0]["tool"], "codex");
    assert_eq!(data["protocols"][0]["protocol"], "anthropic_messages");
    assert_eq!(data["runs"][0]["run_id"], "local-api-key-run");
    assert_eq!(data["billing"]["status"], "unavailable");
    assert!(data["billing"]["actual_spend"].is_null());
    assert!(!stdout.contains("private prompt content"));
    assert!(!stdout.contains("AIX_USAGE_MISSING_KEY"));
    assert!(!stdout.contains("AIX_USAGE_MISSING_PROFILE_URL"));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn usage_groups_only_observed_events_and_explicit_projects() {
    let dir = TempDir::new().unwrap();
    let state = dir.path().join("state");
    let today = Local::now().date_naive();
    let date = today.format("%Y-%m-%d").to_string();
    let run_id = "00000000-0000-4000-8000-000000000033";
    let recorded_run = state.join("runs").join(run_id);
    std::fs::create_dir_all(&recorded_run).unwrap();
    std::fs::write(
        recorded_run.join("1.json"),
        serde_json::to_vec(&json!({
            "schema_version": 3,
            "run_id": run_id,
            "tags": ["unrelated-private-tag", "project:client"],
            "profile": "work",
            "logical_tool_name": "codex",
            "executable_name": "codex",
            "started_at_unix_ms": 1,
            "status": "succeeded"
        }))
        .unwrap(),
    )
    .unwrap();

    for (date, id, profile, tool, model, input) in [
        (
            today,
            "00000000-0000-4000-8000-000000000011",
            "work",
            "codex",
            Some("model-a"),
            10,
        ),
        (
            today,
            "00000000-0000-4000-8000-000000000012",
            "personal",
            "opencode",
            None,
            20,
        ),
        (
            today - Duration::days(1),
            "00000000-0000-4000-8000-000000000013",
            "work",
            "codex",
            Some("model-a"),
            30,
        ),
    ] {
        write_local_event(
            &state,
            date,
            LocalEventFixture {
                event_id: id,
                profile,
                tool,
                // Both profiles reference this run, but only the matching profile can use its tag.
                run_id: Some(run_id),
                model,
                protocol: "openai_responses",
                outcome: "succeeded",
                input_total: Some(input),
                input_uncached: Some(input),
                cache_read: Some(0),
                cache_write: Some(0),
                output: Some(1),
                total: Some(input + 1),
            },
        );
    }

    for (dimension, first, second) in [
        ("model", Value::Null, json!("model-a")),
        ("tool", json!("codex"), json!("opencode")),
        ("profile", json!("personal"), json!("work")),
        ("project", Value::Null, json!("client")),
    ] {
        let output = Command::cargo_bin("aix")
            .unwrap()
            .args([
                "usage",
                "--all",
                "--start",
                &date,
                "--end",
                &date,
                "--group-by",
                dimension,
                "--json",
            ])
            .env("AIX_CONFIG", dir.path().join("missing"))
            .env("AIX_PROFILE", "work")
            .env("AIX_STATE_DIR", &state)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let data = &report["data"];
        assert_eq!(data["coverage"], "observed_local_gateway_and_bridge_only");
        assert_eq!(data["profile"], Value::Null);
        assert_eq!(data["metrics"]["request_count"], 2);
        assert_eq!(data["grouped"]["by"], dimension);
        let rows = data["grouped"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["key"], first);
        assert_eq!(rows[1]["key"], second);
        assert_eq!(rows[0]["metrics"]["request_count"], 1);
        assert_eq!(rows[1]["metrics"]["request_count"], 1);
        assert!(!String::from_utf8_lossy(&output.stdout).contains("unrelated-private-tag"));
    }
}

#[test]
fn usage_all_rejects_explicit_profiles_regardless_of_flag_position() {
    for args in [
        vec!["usage", "work", "--all"],
        vec!["--profile", "work", "usage", "--all"],
        vec!["usage", "--all", "--profile", "work"],
    ] {
        Command::cargo_bin("aix")
            .unwrap()
            .args(args)
            .assert()
            .code(2)
            .stderr(predicates::str::contains("cannot be combined"));
    }
}

#[test]
fn usage_csv_exports_only_local_rows_and_protects_spreadsheet_labels() {
    let dir = TempDir::new().unwrap();
    let today = Local::now().date_naive();
    let date = today.format("%Y-%m-%d").to_string();
    write_local_event(
        dir.path(),
        today,
        LocalEventFixture {
            event_id: "00000000-0000-4000-8000-000000000022",
            profile: "personal",
            tool: "codex",
            run_id: None,
            model: Some("=2+2,\"model\""),
            protocol: "openai_responses",
            outcome: "succeeded",
            input_total: Some(12),
            input_uncached: None,
            cache_read: None,
            cache_write: None,
            output: Some(5),
            total: Some(17),
        },
    );

    for (group, key) in [
        (Some("model"), "\"'=2+2,\"\"model\"\"\"".to_string()),
        (None, format!("\"{date}\"")),
    ] {
        let mut command = Command::cargo_bin("aix").unwrap();
        command
            .args([
                "usage", "--all", "--start", &date, "--end", &date, "--export", "csv",
            ])
            .env("AIX_CONFIG", dir.path().join("not-used"))
            .env("AIX_STATE_DIR", dir.path());
        if let Some(group) = group {
            command.args(["--group-by", group]);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.starts_with("coverage,start_date,end_date,profile,group_by,key,attributed,"));
        let row = stdout.trim_end().lines().nth(1).unwrap();
        assert_eq!(
            row,
            format!(
                "observed_local_gateway_and_bridge_only,{date},{date},,{},{key},true,1,1,0,0,12,,,,5,17",
                group.unwrap_or("date")
            )
        );
        assert!(!stdout.contains("private prompt"));
    }
}

#[test]
fn usage_csv_rejects_json_and_keeps_empty_diagnostics_out_of_csv() {
    let dir = TempDir::new().unwrap();
    Command::cargo_bin("aix")
        .unwrap()
        .args(["--json", "usage", "--all", "--export", "csv"])
        .env("AIX_STATE_DIR", dir.path())
        .assert()
        .code(2)
        .stderr(predicates::str::contains("cannot be combined"));

    let empty = Command::cargo_bin("aix")
        .unwrap()
        .args(["usage", "--all", "--export", "csv"])
        .env("AIX_STATE_DIR", dir.path())
        .output()
        .unwrap();
    assert!(empty.status.success());
    assert_eq!(String::from_utf8_lossy(&empty.stdout).lines().count(), 1);
    assert!(String::from_utf8_lossy(&empty.stderr).contains("No local usage events"));
}

#[test]
fn usage_compares_equal_calendar_windows_without_losing_coverage() {
    let dir = TempDir::new().unwrap();
    let today = Local::now().date_naive();
    let prior = today - Duration::days(1);
    let earlier = today - Duration::days(2);
    for (date, id, model, input) in [
        (
            today,
            "00000000-0000-4000-8000-000000000041",
            "kept",
            Some(5),
        ),
        (
            today,
            "00000000-0000-4000-8000-000000000042",
            "kept",
            Some(9),
        ),
        (prior, "00000000-0000-4000-8000-000000000043", "kept", None),
        (
            earlier,
            "00000000-0000-4000-8000-000000000044",
            "kept",
            Some(8),
        ),
        (
            prior,
            "00000000-0000-4000-8000-000000000045",
            "excluded",
            Some(7),
        ),
    ] {
        write_local_event(
            dir.path(),
            date,
            LocalEventFixture {
                event_id: id,
                profile: "personal",
                tool: "codex",
                run_id: None,
                model: Some(model),
                protocol: "openai_responses",
                outcome: "succeeded",
                input_total: input,
                input_uncached: input,
                cache_read: None,
                cache_write: None,
                output: Some(1),
                total: input.map(|count| count + 1),
            },
        );
    }

    let report = || {
        let output = Command::cargo_bin("aix")
            .unwrap()
            .args([
                "usage",
                "--all",
                "--compare",
                "1d",
                "--model",
                "kept",
                "--group-by",
                "model",
                "--json",
            ])
            .env("AIX_STATE_DIR", dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let observed = report();
    let data = &observed["data"];
    let earlier = &data["comparison"]["previous"];
    assert_eq!(data["start_date"], today.to_string());
    assert_eq!(data["end_date"], today.to_string());
    assert_eq!(data["metrics"]["request_count"], 2);
    assert_eq!(earlier["start_date"], prior.to_string());
    assert_eq!(earlier["end_date"], prior.to_string());
    assert_eq!(earlier["metrics"]["request_count"], 1);
    assert_eq!(earlier["grouped"]["rows"][0]["key"], "kept");
    assert_eq!(data["comparison"]["request_change"], 1);
    assert_eq!(data["comparison"]["total_token_change"], Value::Null);

    let utc_prior = prior
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_local_timezone(Local)
        .single()
        .unwrap()
        .with_timezone(&Utc)
        .date_naive();
    let bad = dir
        .path()
        .join("usage/events")
        .join(utc_prior.to_string())
        .join("00000000-0000-4000-8000-000000000046.json");
    std::fs::write(bad, "bad fixture").unwrap();
    let partial = report();
    assert_eq!(
        partial["data"]["comparison"]["previous"]["status"],
        "partial"
    );
    assert_eq!(partial["data"]["comparison"]["request_change"], Value::Null);
}

#[test]
fn usage_comparison_rejects_conflicting_or_invalid_options() {
    for args in [
        vec!["--compare", "0d"],
        vec!["--compare", "1m"],
        vec!["--compare", "999999999999999d"],
        vec!["--compare", "1d", "--since", "2d"],
        vec!["--compare", "1d", "--export", "csv"],
    ] {
        Command::cargo_bin("aix")
            .unwrap()
            .args(["usage", "--all"])
            .args(args)
            .assert()
            .code(2)
            .stderr(predicates::str::contains("--compare"));
    }
}

#[test]
#[cfg(unix)]
fn usage_terminal_visual_is_colorless_with_no_color_and_preserves_pipe_and_plain() {
    use nix::pty::{openpty, Winsize};
    use std::fs::File;
    use std::io::Read;

    let state = TempDir::new().unwrap();
    let date = NaiveDate::from_ymd_opt(2026, 9, 2).unwrap();
    write_local_event(
        state.path(),
        date,
        LocalEventFixture {
            event_id: "00000000-0000-4000-8000-000000000001",
            profile: "test",
            tool: "codex",
            run_id: None,
            model: Some("example/model"),
            protocol: "openai_chat_completions",
            outcome: "succeeded",
            input_total: Some(40),
            input_uncached: Some(40),
            cache_read: Some(0),
            cache_write: Some(0),
            output: Some(10),
            total: Some(50),
        },
    );
    let command = || {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_aix"));
        cmd.env("AIX_STATE_DIR", state.path())
            .env("TERM", "xterm-256color")
            .env("NO_COLOR", "1")
            .args([
                "usage",
                "--all",
                "--start",
                "2026-09-01",
                "--end",
                "2026-09-03",
            ]);
        cmd
    };
    let run_terminal = |extra: &[&str]| {
        let size = Winsize {
            ws_row: 24,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let terminal = openpty(Some(&size), None).unwrap();
        let mut child = command()
            .args(extra)
            .stdout(File::from(terminal.slave))
            .spawn()
            .unwrap();
        let mut bytes = vec![];
        if let Err(error) = File::from(terminal.master).read_to_end(&mut bytes) {
            // Linux PTYs report EIO instead of EOF when the slave closes.
            assert_eq!(error.raw_os_error(), Some(nix::libc::EIO));
        }
        assert!(child.wait().unwrap().success());
        String::from_utf8(bytes).unwrap().replace("\r\n", "\n")
    };
    let rich = run_terminal(&[]);
    assert!(
        rich.contains("Usage · all locally recorded profiles"),
        "{rich}"
    );
    assert!(
        rich.contains("Requests: 1 · Tokens: 50 · Success: 100.0%"),
        "{rich}"
    );
    for expected in [
        "Daily tokens",
        "Token distribution",
        "By model",
        "example/model",
        "By tool",
        "codex",
    ] {
        assert!(rich.contains(expected), "{rich}");
    }
    assert!(!rich.contains('\x1b'), "{rich:?}");
    assert!(!rich.contains("private prompt content"), "{rich}");

    let piped = command().output().unwrap();
    assert!(piped.status.success());
    let piped = String::from_utf8(piped.stdout).unwrap();
    assert!(piped.starts_with("Usage 2026-09-01 through 2026-09-03\n"));
    assert_eq!(run_terminal(&["--plain"]), piped);

    let json: Value = serde_json::from_str(&run_terminal(&["--json"])).unwrap();
    assert_eq!(json["data"]["metrics"]["total_tokens"], 50);
}
