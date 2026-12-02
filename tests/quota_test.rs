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
