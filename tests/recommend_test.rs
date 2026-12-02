use assert_cmd::Command;
use assert_fs::prelude::*;
use assert_fs::TempDir;
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const API_KEY: &str = "sk-recommend-secret";

fn config(dir: &TempDir, endpoint: &str) -> std::path::PathBuf {
    let file = dir.child("aix.toml");
    file.write_str(&format!(
        r#"
default_profile = "test"

[endpoint]
base_url = "{endpoint}"

[profiles.test]
api_key = "{API_KEY}"

[profiles.test.models]
default = "z-preferred"

[profiles.test.models.aliases]
fast = "a-cheap"
"#
    ))
    .unwrap();
    file.path().to_path_buf()
}

fn run(config: &std::path::Path, cache: &std::path::Path, args: &[&str]) -> Value {
    let output = Command::cargo_bin("aix")
        .unwrap()
        .env_remove("AIX_PROFILE")
        .env("AIX_CACHE_DIR", cache)
        .arg("--config")
        .arg(config)
        .args(["recommend", "--json"])
        .args(args)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = std::str::from_utf8(&output).unwrap();
    assert!(!text.contains(API_KEY));
    assert!(!text.contains("internal-gateway-secret"));
    serde_json::from_slice::<Value>(&output).unwrap()
}

fn model(name: &str, data: Value) -> Value {
    json!({
        "model_name": name,
        "litellm_params": { "model": name, "api_key": "internal-gateway-secret" },
        "model_info": data
    })
}

#[tokio::test]
async fn ranking_is_deterministic_and_metadata_filters_fail_closed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("Authorization", format!("Bearer {API_KEY}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [
                {"id": "z-preferred"}, {"id": "a-cheap"}, {"id": "unknown"},
                {"id": "embedding"}, {"id": "unpriced"}
            ]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let metadata = json!({
        "data": [
            model("z-preferred", json!({
                "mode": "chat", "max_input_tokens": 64000, "supports_vision": true,
                "input_cost_per_token": 0.000005, "output_cost_per_token": 0.000010
            })),
            model("a-cheap", json!({
                "mode": "responses", "max_input_tokens": 128000, "supports_vision": true,
                "input_cost_per_token": 0.000001, "output_cost_per_token": 0.000002
            })),
            model("embedding", json!({"mode": "embedding", "input_cost_per_token": 0.0})),
            model("unpriced", json!({"mode": "chat", "max_input_tokens": 128000}))
        ],
        "current_page": 1, "total_pages": 1
    });
    Mock::given(method("GET"))
        .and(path("/v2/model/info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(metadata))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/model_group/info"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;

    let dir = TempDir::new().unwrap();
    let cache = TempDir::new().unwrap();
    let config = config(&dir, &server.uri());
    let report = run(&config, cache.path(), &["--task", "coding"]);
    assert_eq!(report["command"], "recommend");
    assert_eq!(report["data"]["candidate_count"], 3);
    assert_eq!(report["data"]["candidates"][0]["model"], "z-preferred");
    assert_eq!(
        report["data"]["candidates"][0]["preference"],
        "configured_default"
    );

    let report = run(
        &config,
        cache.path(),
        &["--task", "vision", "--budget", "low"],
    );
    assert_eq!(report["data"]["cache"]["source"], "cache");
    assert_eq!(report["data"]["candidate_count"], 2);
    assert_eq!(report["data"]["candidates"][0]["model"], "a-cheap");
    assert_eq!(report["data"]["candidates"][0]["estimated_cost_usd"], 0.002);

    let report = run(
        &config,
        cache.path(),
        &[
            "--prefer-model",
            "fast",
            "--context",
            "64000",
            "--max-cost-usd",
            "0.003",
        ],
    );
    assert_eq!(report["data"]["candidate_count"], 1);
    assert_eq!(report["data"]["candidates"][0]["preference"], "explicit");

    let report = run(&config, cache.path(), &["--capability", "unadvertised"]);
    assert_eq!(report["data"]["candidate_count"], 0);
    for request in server.received_requests().await.unwrap() {
        assert_eq!(request.method, "GET");
    }
}
