use assert_cmd::Command;
use assert_fs::prelude::*;
use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEST_KEY: &str = "sk-private-never-show-this";

fn config(endpoint: &str) -> assert_fs::NamedTempFile {
    let file = assert_fs::NamedTempFile::new("aix.toml").unwrap();
    file.write_str(&format!(
        r#"
default_profile = "work"
[endpoint]
base_url = "{endpoint}"
[profiles.work]
api_key = "{TEST_KEY}"
[profiles.account]
auth = {{ type = "chatgpt" }}
"#
    ))
    .unwrap();
    file
}

fn cli(config: &assert_fs::NamedTempFile) -> Command {
    let mut command = Command::cargo_bin("aix").unwrap();
    command
        .env_remove("AIX_PROFILE")
        .arg("--config")
        .arg(config.path());
    command
}

fn json_output(config: &assert_fs::NamedTempFile, args: &[&str]) -> Value {
    let result = cli(config).args(args).arg("--json").assert().success();
    let output = &result.get_output().stdout;
    assert!(!String::from_utf8_lossy(output).contains(TEST_KEY));
    serde_json::from_slice(output).unwrap()
}

async fn key_info(server: &MockServer, route: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(route))
        .and(header("Authorization", format!("Bearer {TEST_KEY}")))
        .respond_with(response)
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn quota_all_reports_key_caps_and_unknown_subscription_without_network() {
    let server = MockServer::start().await;
    key_info(
        &server,
        "/v1/key/info",
        ResponseTemplate::new(200).set_body_json(json!({
            "info": {
                "rpm_limit": 42,
                "tpm_limit": 12345,
                "team_rpm_limit": 54321,
                "key": TEST_KEY
            }
        })),
    )
    .await;
    let result = json_output(&config(&server.uri()), &["quota", "--all"]);
    assert_eq!(result["command"], "quota");
    assert_eq!(
        result["data"]["profiles"],
        json!([
            {
                "profile": "account",
                "auth_type": "chatgpt",
                "subscription": "unavailable",
                "key_rate_limits": {
                    "status": "unsupported",
                    "source": null,
                    "requests_per_minute": null,
                    "tokens_per_minute": null
                }
            },
            {
                "profile": "work",
                "auth_type": "api_key",
                "subscription": "unsupported",
                "key_rate_limits": {
                    "status": "available",
                    "source": "key_info",
                    "requests_per_minute": 42,
                    "tokens_per_minute": 12345
                }
            }
        ])
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url.query(), None);
}

#[tokio::test]
async fn null_or_malformed_caps_are_unavailable_not_unlimited() {
    let server = MockServer::start().await;
    key_info(
        &server,
        "/v1/key/info",
        ResponseTemplate::new(200).set_body_json(json!({
            "rpm_limit": null,
            "tpm_limit": -1
        })),
    )
    .await;
    let result = json_output(&config(&server.uri()), &["quota"]);
    let rate = &result["data"]["profiles"][0]["key_rate_limits"];
    assert_eq!(rate["status"], "unavailable");
    assert_eq!(rate["source"], "key_info");
    assert!(rate["requests_per_minute"].is_null());
    assert!(rate["tokens_per_minute"].is_null());
}

#[tokio::test]
async fn unsupported_route_and_gateway_failure_are_distinct() {
    let unsupported = MockServer::start().await;
    key_info(&unsupported, "/v1/key/info", ResponseTemplate::new(404)).await;
    key_info(&unsupported, "/key/info", ResponseTemplate::new(501)).await;
    let result = json_output(&config(&unsupported.uri()), &["quota", "work"]);
    assert_eq!(
        result["data"]["profiles"][0]["key_rate_limits"]["status"],
        "unsupported"
    );

    let failure = MockServer::start().await;
    key_info(
        &failure,
        "/v1/key/info",
        ResponseTemplate::new(403).set_body_string(TEST_KEY),
    )
    .await;
    let result = json_output(&config(&failure.uri()), &["quota", "work"]);
    assert_eq!(
        result["data"]["profiles"][0]["key_rate_limits"]["status"],
        "unavailable"
    );
    assert_eq!(failure.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn legacy_route_can_report_partial_limits() {
    let server = MockServer::start().await;
    key_info(&server, "/v1/key/info", ResponseTemplate::new(404)).await;
    key_info(
        &server,
        "/key/info",
        ResponseTemplate::new(200).set_body_json(json!({"info": {"rpm_limit": 20}})),
    )
    .await;
    cli(&config(&server.uri()))
        .args(["quota", "work"])
        .assert()
        .success()
        .stdout(contains("Key request cap: 20/min"))
        .stdout(contains("Key token cap: unavailable"))
        .stdout(contains(
            "Live usage, remaining allowance and reset: unavailable",
        ));
}

#[test]
fn all_cannot_be_combined_with_a_profile() {
    let config = config("http://127.0.0.1:1");
    for args in [
        ["quota", "--all", "account"].as_slice(),
        ["--profile", "account", "quota", "--all"].as_slice(),
        ["quota", "--all", "--profile", "account"].as_slice(),
    ] {
        cli(&config).args(args).assert().failure();
    }
}

#[test]
fn claude_statusline_filters_metadata_and_handles_expired_windows() {
    let absent_config = assert_fs::TempDir::new().unwrap();
    let reset = chrono::Utc::now().timestamp() + 120;
    let input = json!({
        "transcript_path": "/private/never-surface-this",
        "rate_limits": {
            "five_hour": {"used_percentage": 23.5, "resets_at": reset},
            "seven_day": {"used_percentage": 40, "resets_at": 1},
            "spend_limit": {"used_percentage": 88}
        }
    });
    let result = Command::cargo_bin("aix")
        .unwrap()
        .arg("--config")
        .arg(absent_config.path().join("does-not-exist.toml"))
        .args(["quota", "--claude-statusline", "--json"])
        .write_stdin(input.to_string())
        .assert()
        .success();
    let output = &result.get_output().stdout;
    assert!(!String::from_utf8_lossy(output).contains("never-surface-this"));
    let report: Value = serde_json::from_slice(output).unwrap();
    assert_eq!(
        report["data"],
        json!({
            "source": "claude_code_statusline",
            "freshness": "last_provided_snapshot",
            "five_hour": {"status": "reported", "used_percentage": 23.5, "resets_at": reset},
            "seven_day": {"status": "unknown", "used_percentage": null, "resets_at": null}
        })
    );
}

#[test]
fn claude_statusline_reports_missing_windows_and_bounds_input() {
    let command = || {
        let mut command = Command::cargo_bin("aix").unwrap();
        command.args(["quota", "--claude-statusline"]);
        command
    };
    command()
        .write_stdin("{}")
        .assert()
        .success()
        .stdout(contains("5-hour window: unknown"))
        .stdout(contains("7-day window: unknown"));
    for input in [" ".repeat(65_537), "{not-json: private}".into()] {
        command()
            .write_stdin(input)
            .assert()
            .code(2)
            .stdout("")
            .stderr(contains("piped JSON object of at most 64 KiB"))
            .stderr(predicates::str::is_match("private").unwrap().not());
    }
}

#[test]
fn antigravity_statusline_is_offline_and_reports_only_valid_buckets() {
    let invalid_config = assert_fs::NamedTempFile::new("not-config.toml").unwrap();
    invalid_config.write_str("not valid AIX config").unwrap();
    let result = cli(&invalid_config)
        .env("AIX_PROFILE", "ignored")
        .args(["quota", "--antigravity-statusline", "--json"])
        .write_stdin(
            json!({
                "email": "private@example.test",
                "transcript_path": "/prv/private",
                "quota": {
                    "gemini-weekly": {
                        "remaining_fraction": 0.9378,
                        "reset_time": "2999-07-06T09:50:32+02:00"
                    },
                    "ai-credits": {"remaining_amount": 120.5, "reset_time": "2999-07-06T07:50:32Z"},
                    "expired": {"remaining_fraction": 0.42, "reset_time": "2000-01-01T00:00:00Z"},
                    "disabled": {"disabled": true, "remaining_amount": 3},
                    "invalid": {"remaining_fraction": 1.1, "remaining_amount": -3, "reset_time": "2999-07-06T07:50:32Z"},
                    "relative-only": {"remaining_fraction": 0.1, "reset_in_seconds": 500},
                    "bad-reset": {"remaining_fraction": 0.1, "reset_time": "private@example.test"},
                    "bad\nname": {"disabled": true}
                }
            })
            .to_string(),
        )
        .assert()
        .success()
        .stdout(contains("private").not());
    let envelope: Value = serde_json::from_slice(&result.get_output().stdout).unwrap();
    let data = &envelope["data"];
    assert_eq!(data["source"], "antigravity_cli_statusline");
    assert_eq!(data["freshness"], "last_provided_snapshot_age_unknown");
    let buckets = &data["buckets"];
    assert_eq!(buckets["gemini-weekly"]["remaining_fraction"], 0.9378);
    assert_eq!(
        buckets["gemini-weekly"]["reset_time"],
        "2999-07-06T07:50:32Z"
    );
    assert_eq!(buckets["ai-credits"]["remaining_amount"], 120.5);
    assert_eq!(buckets["disabled"]["status"], "disabled");
    assert_eq!(buckets["expired"]["status"], "expired");
    for id in ["invalid", "relative-only", "bad-reset"] {
        assert_eq!(buckets[id]["status"], "unknown");
    }
    for id in [
        "invalid",
        "relative-only",
        "bad-reset",
        "disabled",
        "expired",
    ] {
        assert!(buckets[id]["remaining_amount"].is_null());
        assert!(buckets[id]["remaining_fraction"].is_null());
    }
    assert!(buckets.get("bad\nname").is_none());
}

#[test]
fn antigravity_statusline_rejects_bad_input_and_conflicts() {
    let missing_config = assert_fs::NamedTempFile::new("missing.toml").unwrap();
    for input in ["[]".to_string(), "{private".to_string(), " ".repeat(65_537)] {
        cli(&missing_config)
            .args(["quota", "--antigravity-statusline"])
            .write_stdin(input)
            .assert()
            .failure()
            .stderr(contains("status-line JSON").and(contains("private").not()));
    }
    for arg in ["--claude-statusline", "--codex", "--all", "work"] {
        cli(&missing_config)
            .args(["quota", "--antigravity-statusline", arg])
            .assert()
            .failure()
            .stderr(contains("cannot be used with"));
    }
    cli(&missing_config)
        .args(["--profile", "work", "quota", "--antigravity-statusline"])
        .assert()
        .failure()
        .stderr(contains("cannot be combined with --profile"));
}

#[tokio::test]
async fn quota_watch_repeats_read_only_probes_and_emits_ndjson() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use wiremock::Request;

    let server = MockServer::start().await;
    let counter = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&counter);
    Mock::given(method("GET"))
        .and(path("/v1/key/info"))
        .and(header("Authorization", format!("Bearer {TEST_KEY}")))
        .respond_with(move |_: &Request| {
            if calls.fetch_add(1, Ordering::Relaxed) == 0 {
                ResponseTemplate::new(503).set_body_string(TEST_KEY)
            } else {
                ResponseTemplate::new(200).set_body_json(json!({"info": {"rpm_limit": 42}}))
            }
        })
        .expect(2)
        .mount(&server)
        .await;

    let started = std::time::Instant::now();
    let result = cli(&config(&server.uri()))
        .args([
            "quota",
            "--all",
            "--watch",
            "--count",
            "2",
            "--interval",
            "10s",
            "--json",
        ])
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .success();
    let output = String::from_utf8_lossy(&result.get_output().stdout);
    assert!(!output.contains(TEST_KEY));
    let rows: Vec<Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(counter.load(Ordering::Relaxed), 2);
    assert!(started.elapsed() >= std::time::Duration::from_secs(10));
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["schema_version"], 1);
        assert_eq!(row["command"], "quota");
        assert_eq!(row["data"]["sample"], index + 1);
        assert!(
            chrono::DateTime::parse_from_rfc3339(row["data"]["observed_at"].as_str().unwrap())
                .is_ok()
        );
        assert_eq!(row["data"]["profiles"][0]["subscription"], "unavailable");
        assert_eq!(
            row["data"]["profiles"][0]["key_rate_limits"]["status"],
            "unsupported"
        );
    }
    assert_eq!(
        rows[0]["data"]["profiles"][1]["key_rate_limits"]["status"],
        "unavailable"
    );
    assert_eq!(
        rows[1]["data"]["profiles"][1]["key_rate_limits"]["status"],
        "available"
    );
    assert_eq!(
        rows[1]["data"]["profiles"][1]["key_rate_limits"]["requests_per_minute"],
        42
    );
}

#[test]
fn quota_watch_rejects_too_fast_or_unscoped_options() {
    let conf = config("http://127.0.0.1:1");
    for args in [
        ["quota", "--interval", "10s"].as_slice(),
        ["quota", "--count", "1"].as_slice(),
        ["quota", "--watch", "--interval", "9999ms"].as_slice(),
        ["quota", "--watch", "--interval", "61m"].as_slice(),
        ["quota", "--watch", "--count", "0"].as_slice(),
    ] {
        cli(&conf).args(args).assert().failure();
    }
}

#[tokio::test]
async fn quota_watch_count_one_is_immediate_and_has_human_timestamp() {
    let server = MockServer::start().await;
    cli(&config(&server.uri()))
        .args(["quota", "account", "--watch", "--count", "1"])
        .timeout(std::time::Duration::from_secs(5))
        .assert()
        .success()
        .stdout(contains("Quota snapshot 1 ("))
        .stdout(contains("Subscription quota: unavailable"));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn quota_watch_rejects_all_provider_snapshot_modes() {
    for mode in ["--codex", "--claude-statusline", "--antigravity-statusline"] {
        Command::cargo_bin("aix")
            .unwrap()
            .args(["quota", "--watch", mode, "--count", "1"])
            .assert()
            .code(2)
            .stdout("")
            .stderr(contains("cannot be used with"));
    }
}
