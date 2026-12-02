use assert_cmd::assert::OutputAssertExt;
use assert_cmd::Command;
use assert_fs::prelude::*;
use assert_fs::TempDir;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const API_KEY: &str = "sk-native-budget-secret-0011";

fn write_config(dir: &TempDir, base_url: &str, api_key: &str) -> std::path::PathBuf {
    let file = dir.child("aix.toml");
    file.write_str(&format!(
        r#"
[endpoint]
base_url = "{base_url}"

[profiles.test]
api_key = "{api_key}"
"#
    ))
    .unwrap();
    file.path().to_path_buf()
}

fn native_budget() -> Value {
    json!({
        "key_spent_usd": "41.53",
        "remaining_usd": "12.00",
        "limited_by": "project",
        "layers": [
            {
                "scope": "key",
                "budget_usd": "100.00",
                "spent_usd": "41.53",
                "remaining_usd": "58.47",
                "period_start": "2026-11-01T00:00:00Z"
            },
            {
                "scope": "project",
                "budget_usd": "20.00",
                "spent_usd": "8.00",
                "remaining_usd": "12.00",
                "period_start": "2026-11-01T00:00:00Z"
            }
        ],
        "expires_at": "2026-12-01T00:00:00Z",
        "key": "raw-server-key-secret",
        "key_id": "private-key-id-secret",
        "name": "private-name-secret",
        "metadata": { "api_key": "nested-key-secret" }
    })
}

async fn mount_budget(server: &MockServer, body: Value, expected: u64) {
    Mock::given(method("GET"))
        .and(path("/v1/key/info"))
        .and(header("Authorization", format!("Bearer {API_KEY}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .expect(expected)
        .mount(server)
        .await;
}

fn invoke(
    config: &std::path::Path,
    cache_dir: &std::path::Path,
    args: &[&str],
) -> std::process::Output {
    Command::cargo_bin("aix")
        .unwrap()
        .env("AIX_CACHE_DIR", cache_dir)
        .args(["--config", config.to_str().unwrap()])
        .args(args)
        .output()
        .unwrap()
}

#[tokio::test]
async fn spend_json_preserves_the_original_spend_and_max_budget_fields() {
    let server = MockServer::start().await;
    mount_budget(&server, native_budget(), 1).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    let output = invoke(&config, cache_dir.path(), &["spend", "test", "--json"]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["command"], "spend");
    assert_original_summary(&report["data"], 8.0, Some(20.0));
    for secret in [
        API_KEY,
        "raw-server-key-secret",
        "private-key-id-secret",
        "private-name-secret",
        "nested-key-secret",
        "metadata",
    ] {
        assert!(!stdout.contains(secret), "leaked {secret}: {stdout}");
    }
}

#[tokio::test]
async fn spend_maps_a_key_limit_without_fabricating_or_expanding_the_summary() {
    let server = MockServer::start().await;
    let mut body = native_budget();
    body["limited_by"] = json!("key");
    body["remaining_usd"] = json!("58.47");
    mount_budget(&server, body, 1).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    let output = invoke(&config, cache_dir.path(), &["spend", "test", "--json"]);
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_original_summary(&report["data"], 41.53, Some(100.0));
}

#[tokio::test]
async fn missing_limiting_layer_fails_instead_of_inventing_a_budget() {
    let server = MockServer::start().await;
    let mut body = native_budget();
    body["layers"] = json!([]);
    mount_budget(&server, body, 1).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    let output = invoke(&config, cache_dir.path(), &["spend", "test", "--json"]);
    assert_eq!(output.status.code(), Some(5));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("limiting budget layer"));
}

#[tokio::test]
async fn spend_human_output_is_only_the_original_summary_and_single_bar() {
    let server = MockServer::start().await;
    mount_budget(&server, native_budget(), 1).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    let expected = format!(
        "$8.00 of $20.00  ·  $12.00 available (60%)\n[{}{}]  40% used\n",
        "█".repeat(16),
        "░".repeat(24),
    );
    invoke(&config, cache_dir.path(), &["spend", "test"])
        .assert()
        .success()
        .stdout(expected);
}

#[tokio::test]
async fn spend_shows_only_one_progress_bar_for_the_limiting_budget() {
    let server = MockServer::start().await;
    mount_budget(&server, native_budget(), 1).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    let output = invoke(&config, cache_dir.path(), &["spend", "test"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("42% used"), "{stdout}");
    assert!(stdout.contains("40% used"), "{stdout}");
    assert_eq!(
        stdout.matches('░').count() + stdout.matches('█').count(),
        40
    );
    assert!(
        !stdout.contains('\u{1b}'),
        "redirected output must not contain ANSI codes"
    );
}

#[tokio::test]
async fn spend_omits_an_unlimited_budget_and_displays_the_original_no_budget_summary() {
    let server = MockServer::start().await;
    let mut body = native_budget();
    body["remaining_usd"] = Value::Null;
    body["limited_by"] = Value::Null;
    body["layers"] = json!([{
        "scope": "tenant",
        "budget_usd": null,
        "spent_usd": "41.53",
        "remaining_usd": null,
        "period_start": "2026-11-01T00:00:00Z"
    }]);
    mount_budget(&server, body, 2).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    let output = invoke(&config, cache_dir.path(), &["spend", "test", "--json"]);
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_original_summary(&report["data"], 41.53, None);

    let human = invoke(&config, cache_dir.path(), &["spend", "test", "--no-cache"]);
    assert!(human.status.success());
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert_eq!(stdout, "$41.53 spent  (no budget set)\n");
}

#[tokio::test]
async fn spend_reports_unsupported_endpoints_without_failing() {
    for status in [404, 405, 501] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/key/info"))
            .and(header("Authorization", format!("Bearer {API_KEY}")))
            .respond_with(ResponseTemplate::new(status).set_body_string("not found"))
            .expect(2)
            .mount(&server)
            .await;
        let dir = TempDir::new().unwrap();
        let cache_dir = TempDir::new().unwrap();
        let config = write_config(&dir, &server.uri(), API_KEY);

        // Unsupported responses are not cached, so both invocations probe the
        // gateway; the mock's `expect(2)` keeps that explicit.
        let human = invoke(&config, cache_dir.path(), &["spend", "test"]);
        assert!(
            human.status.success(),
            "HTTP {status}: {}",
            String::from_utf8_lossy(&human.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&human.stdout),
            "Spend unsupported by this gateway\n"
        );

        let output = invoke(&config, cache_dir.path(), &["spend", "test", "--json"]);
        assert!(
            output.status.success(),
            "HTTP {status}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["schema_version"], 1);
        assert_eq!(report["command"], "spend");
        assert_eq!(report["data"]["status"], "unsupported");
        assert!(report["data"].get("spend").is_none());
        assert_eq!(report["data"]["cache"]["source"], "none");
    }
}

#[tokio::test]
async fn malformed_native_fields_fail_as_protocol_errors_instead_of_zeroes() {
    let server = MockServer::start().await;
    let mut body = native_budget();
    body["key_spent_usd"] = json!("NaN");
    mount_budget(&server, body, 1).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    let output = invoke(&config, cache_dir.path(), &["spend", "test", "--json"]);
    assert_eq!(output.status.code(), Some(5));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("malformed native budget information"),
        "{stderr}"
    );
    assert!(!stderr.contains(API_KEY));
}

#[tokio::test]
async fn cache_is_key_scoped_secret_safe_and_legacy_records_are_refetched() {
    let server = MockServer::start().await;
    mount_budget(&server, native_budget(), 2).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    let first = invoke(&config, cache_dir.path(), &["spend", "test", "--json"]);
    assert!(first.status.success());

    let cache_file = std::fs::read_dir(cache_dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .flat_map(|entry| {
            std::fs::read_dir(entry.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    name.starts_with("key-") && name.ends_with(".json")
                })
                .map(|entry| entry.path())
                .collect::<Vec<_>>()
        })
        .next()
        .expect("budget cache data file");
    let mut cached: Value =
        serde_json::from_str(&std::fs::read_to_string(&cache_file).unwrap()).unwrap();
    cached["data"] = json!({ "spend": 41.53, "max_budget": 100.0 });
    std::fs::write(&cache_file, serde_json::to_vec(&cached).unwrap()).unwrap();

    let second = invoke(&config, cache_dir.path(), &["spend", "test", "--json"]);
    assert!(second.status.success());
    let report: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_original_summary(&report["data"], 8.0, Some(20.0));

    for entry in std::fs::read_dir(cache_dir.path()).unwrap() {
        let endpoint = entry.unwrap().path();
        if endpoint.is_dir() {
            for file in std::fs::read_dir(endpoint).unwrap() {
                let contents = std::fs::read_to_string(file.unwrap().path()).unwrap();
                for private in [
                    API_KEY,
                    "raw-server-key-secret",
                    "private-key-id-secret",
                    "private-name-secret",
                    "nested-key-secret",
                    "metadata",
                ] {
                    assert!(!contents.contains(private), "cached {private}: {contents}");
                }
            }
        }
    }
}

#[tokio::test]
async fn cache_hit_uses_no_second_budget_request() {
    let server = MockServer::start().await;
    mount_budget(&server, native_budget(), 1).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    let first = invoke(&config, cache_dir.path(), &["spend", "test"]);
    let second = invoke(&config, cache_dir.path(), &["spend", "test"]);
    assert!(first.status.success());
    assert!(second.status.success());
    assert!(String::from_utf8_lossy(&second.stdout).contains("cached"));
}

#[tokio::test]
async fn spend_auth_failure_does_not_leak_credentials_or_upstream_metadata() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/key/info"))
        .and(header("Authorization", format!("Bearer {API_KEY}")))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "message": format!("credential {API_KEY} rejected"),
            "access_token": "upstream-token-secret"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    let output = invoke(&config, cache_dir.path(), &["spend", "test", "--json"]);
    assert_eq!(output.status.code(), Some(4));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("403"), "{stderr}");
    assert!(!stderr.contains(API_KEY), "leaked API key: {stderr}");
    assert!(
        !stderr.contains("upstream-token-secret"),
        "leaked token: {stderr}"
    );
}

#[tokio::test]
async fn no_cache_forces_each_request() {
    let server = MockServer::start().await;
    mount_budget(&server, native_budget(), 2).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    for _ in 0..2 {
        let output = invoke(&config, cache_dir.path(), &["spend", "test", "--no-cache"]);
        assert!(output.status.success());
    }
}

/// The original `spend`/`max_budget` summary stays in `spend.data`; newer
/// fields are added beside it.
fn assert_original_summary(data: &Value, spend: f64, max_budget: Option<f64>) {
    assert_eq!(data["spend"], spend, "{data}");
    match max_budget {
        Some(max_budget) => assert_eq!(data["max_budget"], max_budget, "{data}"),
        None => assert!(data.get("max_budget").is_none(), "{data}"),
    }
    assert_eq!(data["status"], "available", "{data}");
}

#[tokio::test]
async fn spend_history_is_local_key_scoped_and_preserves_counter_resets() {
    let server = MockServer::start().await;
    mount_budget(&server, native_budget(), 2).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);

    for args in [&["spend", "test"][..], &["spend", "test", "--record"][..]] {
        assert!(invoke(&config, cache_dir.path(), args).status.success());
        assert!(!cache_dir.path().join("spend-history").exists());
    }
    assert!(invoke(
        &config,
        cache_dir.path(),
        &["spend", "test", "--record", "--refresh"],
    )
    .status
    .success());
    server.verify().await;
    server.reset().await;
    let mut after_reset = native_budget();
    after_reset["key_spent_usd"] = json!("2.50");
    mount_budget(&server, after_reset, 1).await;
    assert!(invoke(
        &config,
        cache_dir.path(),
        &["spend", "test", "--record", "--refresh"]
    )
    .status
    .success());

    let history = || {
        invoke(
            &config,
            cache_dir.path(),
            &["spend", "test", "--history", "7d", "--json"],
        )
    };
    let output = history();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(payload["command"], "spend");
    let report = &payload["data"];
    assert_eq!(report["coverage"], "observed_snapshots");
    assert_eq!(report["window_secs"], 7 * 86400);
    let snapshots = report["snapshots"].as_array().unwrap();
    assert_eq!(snapshots.len(), 2);
    assert_eq!(snapshots[0]["key_spent_usd"], 41.53);
    assert_eq!(snapshots[1]["key_spent_usd"], 2.50);
    assert!(snapshots[0]["observed_at"].as_str().unwrap().ends_with('Z'));
    assert!(report.get("total").is_none());
    let json = String::from_utf8_lossy(&output.stdout);
    assert!(!json.contains(API_KEY));
    assert!(!json.contains("private-key-id-secret"));
    assert!(!json.contains(&server.uri()));

    // Verify history made no request, even with the gateway offline afterwards.
    server.verify().await;
    let base_url = server.uri();
    drop(server);
    let output = history();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, json.as_bytes());

    let other_key_dir = TempDir::new().unwrap();
    let other_key = write_config(&other_key_dir, &base_url, "sk-unrelated");
    let other_endpoint_dir = TempDir::new().unwrap();
    let other_endpoint = write_config(&other_endpoint_dir, "http://127.0.0.1:1", API_KEY);
    for unavailable in [&other_key, &other_endpoint] {
        let output = invoke(
            unavailable,
            cache_dir.path(),
            &["spend", "test", "--history", "7d", "--json"],
        );
        assert!(output.status.success(), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["data"]["coverage"], "no_snapshots");
        assert_eq!(report["data"]["snapshots"], json!([]));
    }

    assert!(invoke(&config, cache_dir.path(), &["cache", "clear"])
        .status
        .success());
    let cleared: Value = serde_json::from_slice(&history().stdout).unwrap();
    assert_eq!(cleared["data"]["coverage"], "no_snapshots");
}

#[tokio::test]
async fn disabling_the_cache_hides_existing_spend_history() {
    let server = MockServer::start().await;
    mount_budget(&server, native_budget(), 1).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);
    assert!(
        invoke(&config, cache_dir.path(), &["spend", "test", "--record"])
            .status
            .success()
    );
    assert!(cache_dir.path().join("spend-history").exists());

    let existing = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{existing}\n[cache]\ndisabled = true\n")).unwrap();
    let output = invoke(
        &config,
        cache_dir.path(),
        &["spend", "test", "--history", "7d", "--json"],
    );
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["data"]["coverage"], "cache_disabled");
    assert_eq!(report["data"]["snapshots"], json!([]));
    server.verify().await;
}

#[test]
fn spend_history_rejects_live_only_flags_and_invalid_windows() {
    for args in [
        vec!["spend", "--history", "7d", "--refresh"],
        vec!["spend", "--history", "7d", "--record"],
        vec!["spend", "--compare", "--forecast"],
        vec!["spend", "--export", "csv", "--record"],
        vec!["--json", "spend", "--export", "csv"],
        vec!["spend", "--export", "csv", "--json"],
        vec!["spend", "--history", "7d", "--max-age", "5m"],
        vec!["spend", "--history", "0d"],
        vec!["spend", "--history", "91d"],
        vec!["spend", "--history", "1mo"],
    ] {
        Command::cargo_bin("aix")
            .unwrap()
            .args(args)
            .assert()
            .code(2);
    }
}

#[tokio::test]
async fn spend_forecast_uses_only_recorded_key_budget_and_reads_locally() {
    let server = MockServer::start().await;
    let now = chrono::Utc::now().timestamp();
    let timestamp = |value| {
        chrono::DateTime::from_timestamp(value, 0)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    };
    let mut budget = native_budget();
    budget["layers"][0]["period_start"] = json!(timestamp(now - 3 * 86_400));
    budget["layers"][0]["resets_at"] = json!(timestamp(now + 3 * 86_400));
    mount_budget(&server, budget, 1).await;

    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);
    assert!(invoke(
        &config,
        cache_dir.path(),
        &["spend", "test", "--record", "--refresh"]
    )
    .status
    .success());
    server.verify().await;
    drop(server);

    let forecast = || {
        let output = invoke(
            &config,
            cache_dir.path(),
            &["spend", "test", "--forecast", "--json"],
        );
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    assert_eq!(forecast()["data"]["status"], "insufficient_data");

    // Seed two earlier observations using the exact on-disk window metadata
    // recorded by the real CLI against the local fake gateway.
    let journal = std::fs::read_dir(cache_dir.path().join("spend-history"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let entries: Vec<Value> = serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
    let latest = entries.last().unwrap();
    let last_time = latest["observed_at"].as_i64().unwrap();
    let window = &latest["key_budget_window"];
    assert_eq!(window["budget_usd"], 100.0); // project cap is $20
    std::fs::write(&journal, serde_json::to_vec(&json!([
        {"observed_at": last_time - 2 * 86_400, "key_spent_usd": 1.53, "key_budget_window": window},
        {"observed_at": last_time - 86_400, "key_spent_usd": 21.53, "key_budget_window": window},
        latest
    ])).unwrap()).unwrap();
    let outcome = forecast();
    let data = &outcome["data"];
    assert_eq!(data["status"], "estimated");
    assert_eq!(data["samples"], 3);
    assert_eq!(data["key_budget_usd"], 100.0);
    assert!(data["estimated_at_reset_usd"].as_f64().unwrap() > 101.0);
    assert_eq!(data["estimated_over_budget"], true);
    assert!(!outcome.to_string().contains(API_KEY));
    let compared = invoke(
        &config,
        cache_dir.path(),
        &["spend", "test", "--compare", "--json"],
    );
    assert!(compared.status.success(), "{compared:?}");
    let compared: Value = serde_json::from_slice(&compared.stdout).unwrap();
    assert_eq!(compared["data"]["status"], "observed");
    assert_eq!(compared["data"]["first_key_spent_usd"], 1.53);
    assert_eq!(compared["data"]["last_key_spent_usd"], 41.53);
    assert_eq!(compared["data"]["observed_increase_usd"], 40.0);

    let exported = invoke(
        &config,
        cache_dir.path(),
        &["spend", "test", "--history", "7d", "--export", "csv"],
    );
    assert!(exported.status.success(), "{exported:?}");
    let csv = String::from_utf8(exported.stdout).unwrap();
    let rows: Vec<_> = csv.lines().collect();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0], "observed_at,key_spent_usd");
    assert!(rows[1].ends_with("Z,1.53"));
    assert!(rows[2].ends_with("Z,21.53"));
    assert!(rows[3].ends_with("Z,41.53"));
    assert!(!csv.contains(API_KEY));
}

#[tokio::test]
async fn spend_watch_retries_unavailable_metadata_without_persisting_and_emits_ndjson() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use wiremock::Request;

    let server = MockServer::start().await;
    let counter = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&counter);
    Mock::given(method("GET"))
        .and(path("/v1/key/info"))
        .and(header("Authorization", format!("Bearer {API_KEY}")))
        .respond_with(move |_: &Request| {
            if calls.fetch_add(1, Ordering::Relaxed) == 0 {
                ResponseTemplate::new(503).set_body_string(API_KEY)
            } else {
                ResponseTemplate::new(200).set_body_json(native_budget())
            }
        })
        .expect(2)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);
    let started = Instant::now();
    let result = Command::cargo_bin("aix")
        .unwrap()
        .env("AIX_CACHE_DIR", cache_dir.path())
        .arg("--config")
        .arg(&config)
        .args([
            "spend",
            "test",
            "--watch",
            "--interval",
            "10s",
            "--count",
            "2",
            "--json",
        ])
        .timeout(Duration::from_secs(30))
        .assert()
        .success();

    let stdout = std::str::from_utf8(&result.get_output().stdout).unwrap();
    assert!(!stdout.contains(API_KEY));
    assert!(!stdout.contains("raw-server-key-secret"));
    assert!(!stdout.contains(&server.uri()));
    let reports: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(reports.len(), 2);
    assert_eq!(counter.load(Ordering::Relaxed), 2);
    assert!(started.elapsed() >= Duration::from_secs(10));
    assert!(std::fs::read_dir(cache_dir.path())
        .unwrap()
        .next()
        .is_none());
    for (index, row) in reports.iter().enumerate() {
        assert_eq!(row["schema_version"], 1);
        assert_eq!(row["command"], "spend");
        assert_eq!(row["data"]["sample"], index + 1);
        assert!(
            chrono::DateTime::parse_from_rfc3339(row["data"]["observed_at"].as_str().unwrap())
                .is_ok()
        );
    }
    assert_eq!(reports[0]["data"]["status"], "unavailable");
    assert_eq!(reports[0]["data"]["error_code"], "gateway_http_error");
    assert_eq!(reports[0]["data"]["cache"]["source"], "none");
    assert!(reports[0]["data"].get("spend").is_none());
    assert_eq!(reports[1]["data"]["status"], "available");
    assert_original_summary(&reports[1]["data"], 8.0, Some(20.0));
    assert_eq!(reports[1]["data"]["cache"]["source"], "live");
}

#[test]
fn spend_watch_rejects_unscoped_or_conflicting_options() {
    for args in [
        ["spend", "test", "--interval", "10s"].as_slice(),
        ["spend", "test", "--count", "1"].as_slice(),
        ["spend", "test", "--watch", "--interval", "9999ms"].as_slice(),
        ["spend", "test", "--watch", "--count", "0"].as_slice(),
        ["spend", "test", "--watch", "--history", "7d"].as_slice(),
        ["spend", "test", "--watch", "--forecast"].as_slice(),
        ["spend", "test", "--watch", "--compare"].as_slice(),
        ["spend", "test", "--watch", "--export", "csv"].as_slice(),
        ["spend", "test", "--watch", "--record"].as_slice(),
        ["spend", "test", "--watch", "--refresh"].as_slice(),
        ["spend", "test", "--watch", "--max-age", "5m"].as_slice(),
    ] {
        Command::cargo_bin("aix")
            .unwrap()
            .args(args)
            .timeout(std::time::Duration::from_secs(2))
            .assert()
            .code(2)
            .stderr(predicates::str::starts_with("error:"));
    }
}

#[tokio::test]
async fn spend_watch_one_human_snapshot_is_immediate() {
    let server = MockServer::start().await;
    mount_budget(&server, native_budget(), 1).await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config = write_config(&dir, &server.uri(), API_KEY);
    Command::cargo_bin("aix")
        .unwrap()
        .env("AIX_CACHE_DIR", cache_dir.path())
        .arg("--config")
        .arg(config)
        .args(["spend", "test", "--watch", "--count", "1"])
        .timeout(std::time::Duration::from_secs(5))
        .assert()
        .success()
        .stdout(predicates::str::contains("Spend snapshot 1 ("));
}

#[tokio::test]
async fn spend_all_deduplicates_shared_keys_without_project_totals_or_subscription_requests() {
    let server = MockServer::start().await;
    mount_budget(&server, native_budget(), 1).await;
    Mock::given(method("GET"))
        .and(path("/v1/key/info"))
        .and(header("Authorization", "Bearer failure-secret"))
        .respond_with(
            ResponseTemplate::new(403).set_body_json(json!({"error": "private-upstream-body"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let cache_dir = TempDir::new().unwrap();
    let config_file = dir.child("spend-all.toml");
    config_file
        .write_str(&format!(
            r#"
[endpoint]
base_url = "{}"

[profiles.alpha]
api_key = "{API_KEY}"

[profiles.alias]
api_key = "{API_KEY}"

[profiles.broken]
api_key = "failure-secret"

[profiles.unknown]
api_key = {{ env = "AIX_SPEND_NONEXISTENT_TEST_KEY" }}

[profiles.subscription]
auth = {{ type = "chatgpt" }}
"#,
            server.uri()
        ))
        .unwrap();

    let result = invoke(
        config_file.path(),
        cache_dir.path(),
        &["spend", "--all", "--json"],
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = String::from_utf8(result.stdout).unwrap();
    let parsed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["command"], "spend");
    let data = &parsed["data"];
    assert_eq!(data["scope"], "configured_keys");
    assert!(data.get("total").is_none());
    let rows = data["profiles"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(
        rows[0],
        json!({"profile":"alias","status":"available","key_spent_usd":41.53,"key_budget_usd":100.0,"key_remaining_usd":58.47,"source":"live","fetched_at":rows[0]["fetched_at"]})
    );
    assert!(rows[0]["fetched_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        rows[1],
        json!({"profile":"alpha","status":"shared_key","primary_profile":"alias"})
    );
    assert_eq!(
        rows[2],
        json!({"profile":"broken","status":"failed","code":"gateway_auth_failed"})
    );
    assert_eq!(
        rows[3],
        json!({"profile":"subscription","status":"unsupported","code":"subscription_account"})
    );
    assert_eq!(
        rows[4],
        json!({"profile":"unknown","status":"failed","code":"secret_unavailable"})
    );
    for secret in [
        API_KEY,
        "failure-secret",
        "private-upstream-body",
        server.uri().as_str(),
    ] {
        assert!(
            !stdout.contains(secret),
            "unexpected sensitive field: {stdout}"
        );
    }
    assert!(result.stderr.is_empty());
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[test]
fn spend_all_rejects_profile_and_history_arguments() {
    for args in [
        vec!["spend", "work", "--all"],
        vec!["--profile", "work", "spend", "--all"],
        vec!["spend", "--all", "--profile", "work"],
        vec!["spend", "--all", "--record"],
        vec!["spend", "--all", "--history", "7d"],
        vec!["spend", "--all", "--forecast"],
        vec!["spend", "--all", "--compare"],
        vec!["spend", "--all", "--export", "csv"],
        vec!["spend", "--all", "--watch"],
        vec!["spend", "--all", "--publish-segment"],
        vec!["spend", "--publish-segment", "--all"],
    ] {
        Command::cargo_bin("aix")
            .unwrap()
            .args(args)
            .assert()
            .code(2)
            .stderr(predicates::str::is_match("cannot be (used|combined)").unwrap());
    }
}
