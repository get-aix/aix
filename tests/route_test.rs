use assert_cmd::Command;
use assert_fs::prelude::*;
use assert_fs::TempDir;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn run(dir: &TempDir, config: &std::path::Path, args: &[&str]) -> Command {
    let mut command = Command::cargo_bin("aix").unwrap();
    command
        .env("AIX_PROFILE", "unlisted")
        .env_remove("AIX_ROUTE_UNLISTED_LABEL_NOT_SET")
        .env("AIX_CACHE_DIR", dir.path().join("cache"))
        .arg("--config")
        .arg(config)
        .args(args);
    command
}

async fn mount_gateway(server: &MockServer, key: &str, budget: u64, catalog: bool) {
    Mock::given(method("GET"))
        .and(path("/v1/key/info"))
        .and(header("Authorization", format!("Bearer {key}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "info": {"spend": 0.0, "max_budget": budget}
        })))
        .expect(1)
        .mount(server)
        .await;
    if catalog {
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("Authorization", format!("Bearer {key}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"id": "safe-model"}]
            })))
            .expect(1)
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v2/model/info"))
            .and(header("Authorization", format!("Bearer {key}")))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(server)
            .await;
    }
}

fn report(cmd: &mut Command) -> Value {
    let output = cmd.assert().success().get_output().stdout.clone();
    assert!(!String::from_utf8_lossy(&output).contains("-private-key"));
    serde_json::from_slice::<Value>(&output).unwrap()["data"].clone()
}

#[tokio::test]
async fn fallback_requires_explicit_opt_in_and_never_uses_unlisted_secrets() {
    let low = MockServer::start().await;
    let healthy = MockServer::start().await;
    let unlisted = MockServer::start().await;
    mount_gateway(&low, "primary-private-key", 1, false).await;
    mount_gateway(&healthy, "fallback-private-key", 10, true).await;

    let dir = TempDir::new().unwrap();
    let config = dir.child("aix.toml");
    config
        .write_str(&format!(
            r#"
[profiles.primary]
api_key = "primary-private-key"
base_url = "{}"
[profiles.fallback]
api_key = "fallback-private-key"
base_url = "{}"
[profiles.unlisted]
label = {{ env = "AIX_ROUTE_UNLISTED_LABEL_NOT_SET" }}
api_key = "unlisted-private-key"
base_url = "{}"
[profiles.fallback.models.aliases]
fast = "safe-model"
[routes.coding]
profiles = ["primary", "fallback"]
model = "fast"
min_remaining_usd = 5
"#,
            low.uri(),
            healthy.uri(),
            unlisted.uri()
        ))
        .unwrap();

    let preview = report(&mut run(
        &dir,
        config.path(),
        &["route", "coding", "--json"],
    ));
    assert_eq!(preview["selected"], Value::Null);
    assert_eq!(preview["profiles"][0]["outcome"], "budget_below_minimum");
    assert_eq!(preview["profiles"][1]["outcome"], "fallback_disabled");
    assert!(healthy.received_requests().await.unwrap().is_empty());

    let preview = report(&mut run(
        &dir,
        config.path(),
        &["route", "coding", "--allow-fallback", "--json"],
    ));
    assert_eq!(
        preview["selected"],
        json!({ "profile": "fallback", "model": "safe-model" })
    );
    assert_eq!(preview["profiles"][1]["outcome"], "selected");

    let output = run(
        &dir,
        config.path(),
        &[
            "--profile",
            "unlisted",
            "route",
            "coding",
            "--error-format",
            "json",
        ],
    )
    .assert()
    .failure()
    .get_output()
    .stderr
    .clone();
    let error = serde_json::from_slice::<Value>(&output).unwrap();
    assert_eq!(error["error"]["code"], "route_profile_not_allowed");
    assert!(unlisted.received_requests().await.unwrap().is_empty());
}

#[test]
fn routes_validate_in_all_config_formats() {
    let dir = TempDir::new().unwrap();
    let configs = [
        ("toml", r#"[endpoint]
base_url = "https://example.test"
[profiles.work]
api_key = "test-key"
[routes.coding]
profiles = ["work"]
model = "example"
min_remaining_usd = 5
"#),
        ("yaml", "endpoint:\n  base_url: https://example.test\nprofiles:\n  work:\n    api_key: test-key\nroutes:\n  coding:\n    profiles: [work]\n    model: example\n    min_remaining_usd: 5\n"),
        ("json", r#"{"endpoint":{"base_url":"https://example.test"},"profiles":{"work":{"api_key":"test-key"}},"routes":{"coding":{"profiles":["work"],"model":"example","min_remaining_usd":5}}}"#),
        ("json5", "{endpoint:{base_url:'https://example.test'},profiles:{work:{api_key:'test-key'}},routes:{coding:{profiles:['work'],model:'example',min_remaining_usd:5}}}"),
    ];
    for (ext, content) in configs {
        let config = dir.child(format!("config.{ext}"));
        config.write_str(content).unwrap();
        run(&dir, config.path(), &["config", "validate"])
            .assert()
            .success();
    }
}

#[test]
fn invalid_route_is_rejected_before_credentials() {
    let dir = TempDir::new().unwrap();
    let config = dir.child("aix.toml");
    config
        .write_str(
            r#"
[profiles.work]
api_key = { env = "MISSING_ROUTE_TEST_SECRET" }
[routes.coding]
profiles = ["work", "work"]
model = "example"
"#,
        )
        .unwrap();
    let output = run(
        &dir,
        config.path(),
        &["route", "coding", "--error-format", "json"],
    )
    .assert()
    .failure()
    .get_output()
    .stderr
    .clone();
    let error = serde_json::from_slice::<Value>(&output).unwrap();
    assert_eq!(error["error"]["code"], "invalid_route");
}

#[tokio::test]
async fn emit_produces_a_pinned_managed_launch_without_running_a_child() {
    let primary = MockServer::start().await;
    let fallback = MockServer::start().await;
    mount_gateway(&primary, "emit-private-key", 10, true).await;

    let dir = TempDir::new().unwrap();
    let config_file = dir.child("launch config.toml");
    let tool_command = serde_json::to_string(env!("CARGO_BIN_EXE_aix")).unwrap();
    config_file
        .write_str(&format!(
            r#"
[profiles.primary]
api_key = "emit-private-key"
base_url = "{}"
[profiles.primary.models.aliases]
fast = "safe-model"
[profiles.fallback]
api_key = "fallback-private-key"
base_url = "{}"
[tools.ai-tool]
command = {tool_command}
api_format = "openai"
local_gateway = true
[run_policies.coding]
profile = "primary"
max_duration = "10m"
allowed_models = ["fast"]
[routes.coding]
profiles = ["primary", "fallback"]
model = "fast"
min_remaining_usd = 5
launch = {{ tool = "ai-tool", policy = "coding" }}
"#,
            primary.uri(),
            fallback.uri()
        ))
        .unwrap();

    for args in [
        vec!["route", "coding", "--json", "--emit", "ai-tool"],
        vec![
            "--profile",
            "primary",
            "route",
            "coding",
            "--emit",
            "ai-tool",
        ],
        vec![
            "--profile",
            "primary",
            "route",
            "coding",
            "--json",
            "--emit",
            "wrong-tool",
        ],
        vec![
            "--profile",
            "fallback",
            "route",
            "coding",
            "--json",
            "--emit",
            "ai-tool",
        ],
        vec![
            "--profile",
            "primary",
            "route",
            "coding",
            "--json",
            "--emit",
            "ai-tool",
            "--allow-fallback",
        ],
    ] {
        run(&dir, config_file.path(), &args).assert().failure();
    }
    assert!(primary.received_requests().await.unwrap().is_empty());
    assert!(fallback.received_requests().await.unwrap().is_empty());

    let result = report(&mut run(
        &dir,
        config_file.path(),
        &[
            "--profile",
            "primary",
            "route",
            "coding",
            "--json",
            "--emit",
            "ai-tool",
        ],
    ));
    assert_eq!(
        result["selected"],
        json!({ "profile": "primary", "model": "safe-model" })
    );
    assert_eq!(result["fallback_enabled"], false);
    let argv: Vec<String> = serde_json::from_value(result["managed_argv"].clone()).unwrap();
    assert_eq!(&argv[..2], ["aix", "--config"]);
    assert_eq!(std::path::Path::new(&argv[2]), config_file.path());
    assert_eq!(
        &argv[3..],
        [
            "--profile=primary",
            "run",
            "--policy=coding",
            "--allow-model=fast",
            "--",
            "ai-tool"
        ]
    );
    let mut dry_run = Command::cargo_bin("aix").unwrap();
    dry_run
        .args(&argv[1..7])
        .arg("--dry-run")
        .args(&argv[7..])
        .assert()
        .success();
    assert!(fallback.received_requests().await.unwrap().is_empty());
    assert!(primary
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method == "GET"));

    let preview = report(&mut run(
        &dir,
        config_file.path(),
        &["--profile", "primary", "route", "coding", "--json"],
    ));
    assert!(preview.get("managed_argv").is_none());
}
