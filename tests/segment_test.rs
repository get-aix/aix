use assert_cmd::Command;
use assert_fs::prelude::*;

fn aix() -> Command {
    let mut command = Command::cargo_bin("aix").unwrap();
    command.env_remove("AIX_PROFILE").env_remove("AIX_CONFIG");
    command
}

#[test]
fn segment_selects_workspace_without_resolving_secrets_or_loading_env_files() {
    let tmp = assert_fs::TempDir::new().unwrap();
    let repo = tmp.child("repo");
    repo.create_dir_all().unwrap();
    let config_file = tmp.child("aix.toml");
    let path = serde_json::to_string(repo.path()).unwrap();
    config_file
        .write_str(&format!(
            r#"default_profile = "personal"
env_files = ["must-not-load.env"]
[[workspaces]]
path = {path}
profile = "work"
[endpoint]
base_url = {{ command = "must-not-resolve-endpoint" }}
[profiles.work]
label = {{ command = "must-not-resolve-label" }}
api_key = {{ command = "must-not-resolve-key" }}
[profiles.personal]
api_key = {{ command = "must-not-resolve-personal-key" }}
"#
        ))
        .unwrap();
    let command = || {
        let mut command = aix();
        command
            .env("AIX_CONFIG", config_file.path())
            .current_dir(repo.path());
        command
    };

    command()
        .arg("segment")
        .assert()
        .success()
        .stdout("[work]\n");
    command()
        .env("AIX_PROFILE", "personal")
        .args(["segment", "--format", "profile"])
        .assert()
        .success()
        .stdout("personal\n");
    let output = command()
        .env("AIX_PROFILE", "work")
        .args(["--profile", "personal", "segment", "--format", "json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
        serde_json::json!({"schema_version": 1, "command": "segment", "data": {"profile": "personal", "source": "flag"}}),
    );
}

#[test]
fn segment_text_sanitizes_prompt_metacharacters_but_json_preserves_the_name() {
    let config_file = assert_fs::NamedTempFile::new("aix.toml").unwrap();
    config_file
        .write_str(
            r#"default_profile = "équipe%\u001b[0m\n$(bad)"
[profiles."équipe%\u001b[0m\n$(bad)"]
api_key = "test-key"
"#,
        )
        .unwrap();
    aix()
        .env("AIX_CONFIG", config_file.path())
        .args(["segment", "--format", "profile"])
        .assert()
        .success()
        .stdout("équipe___0m___bad_\n");
    let output = aix()
        .env("AIX_CONFIG", config_file.path())
        .args(["--json", "segment"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let data: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(data["data"]["profile"], "équipe%\u{001b}[0m\n$(bad)");
    assert_eq!(data["data"]["source"], "default");
}

#[test]
fn segment_without_a_profile_is_empty_and_never_prompts() {
    let config_file = assert_fs::NamedTempFile::new("aix.toml").unwrap();
    config_file
        .write_str("[profiles.work]\napi_key = \"test-key\"\n")
        .unwrap();
    aix()
        .env("AIX_CONFIG", config_file.path())
        .arg("segment")
        .assert()
        .success()
        .stdout("");
    let output = aix()
        .env("AIX_CONFIG", config_file.path())
        .args(["segment", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let data: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(
        data["data"],
        serde_json::json!({"profile":null,"source":"none"})
    );
}

#[tokio::test]
async fn prompt_budget_is_a_local_expiring_opt_in_observation_for_only_its_profile() {
    use serde_json::{json, Value};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let now = chrono::Utc::now();
    let reset = now + chrono::Duration::minutes(10);
    Mock::given(method("GET"))
        .and(path("/v1/key/info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "key_spent_usd": "6.00",
            "limited_by": "project",
            "remaining_usd": "2.00",
            "layers": [
                {"scope":"key", "budget_usd":"20.00", "spent_usd":"6.00", "remaining_usd":"14.00",
                 "period_start":(now-chrono::Duration::minutes(25)).to_rfc3339(), "resets_at":reset.to_rfc3339()},
                {"scope":"project", "budget_usd":"99.00", "spent_usd":"97.00", "remaining_usd":"2.00",
                 "period_start":(now-chrono::Duration::minutes(25)).to_rfc3339(), "resets_at":reset.to_rfc3339()}
            ]
        })))
        // Normal spend populates the unrelated response cache. Explicit publication
        // must fetch live again; segment reads must perform no requests.
        .expect(2)
        .mount(&server)
        .await;
    let dir = assert_fs::TempDir::new().unwrap();
    let cache_dir = dir.child("cache");
    let file = dir.child("aix.toml");
    let config = format!(
        "default_profile = \"work\"\n[endpoint]\nbase_url = \"{}\"\n[profiles.work]\napi_key = \"fake-shared-key\"\n[profiles.other]\napi_key = \"fake-shared-key\"\n",
        server.uri()
    );
    file.write_str(&config).unwrap();
    let command = || {
        let mut command = aix();
        command
            .env("AIX_CONFIG", file.path())
            .env("AIX_CACHE_DIR", cache_dir.path());
        command
    };
    let get = |profile: &str| {
        let stdout = command()
            .args([
                "segment",
                "--format",
                "budget",
                "--json",
                "--profile",
                profile,
            ])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice::<Value>(&stdout).unwrap()
    };

    command().arg("spend").assert().success();
    assert_eq!(get("work")["data"]["budget"]["status"], "unavailable");
    command()
        .args(["spend", "--publish-segment"])
        .assert()
        .success();

    let data = get("work");
    assert_eq!(data["data"]["budget"]["status"], "observed");
    assert_eq!(data["data"]["budget"]["remaining_usd"], 14.0);
    assert!(data["data"]["budget"]["observed_at"].is_string());
    assert_eq!(get("other")["data"]["budget"]["status"], "unavailable");

    let out = command()
        .args(["segment", "--format", "budget"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert!(String::from_utf8_lossy(&out).starts_with("Observed $14.00 key budget remaining at "));

    let record = std::fs::read_dir(cache_dir.path().join("prompt-budgets"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let raw = std::fs::read_to_string(&record).unwrap();
    assert!(!raw.contains("fake-shared-key") && !raw.contains(&server.uri()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            record.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let mut stored: Value = serde_json::from_str(&raw).unwrap();
    stored["sample"]["observed_at"] = json!(now.timestamp() - 901);
    std::fs::write(&record, stored.to_string()).unwrap();
    let stale = get("work");
    assert_eq!(stale["data"]["budget"]["status"], "stale");
    assert!(stale["data"]["budget"].get("remaining_usd").is_none());

    stored["sample"]["observed_at"] = json!(now.timestamp() - 60);
    stored["sample"]["resets_at"] = json!(now.timestamp() - 1);
    std::fs::write(&record, stored.to_string()).unwrap();
    let reset = get("work");
    assert_eq!(reset["data"]["budget"]["status"], "stale");
    assert!(reset["data"]["budget"].get("remaining_usd").is_none());

    std::fs::write(&record, raw).unwrap();
    file.write_str(&format!("{config}\n# changed binding\n"))
        .unwrap();
    assert_eq!(get("work")["data"]["budget"]["status"], "unavailable");
}

#[test]
fn prompt_budget_fails_closed_for_dynamic_credential_sources() {
    let dir = assert_fs::TempDir::new().unwrap();
    let file = dir.child("aix.toml");
    file.write_str(
        r#"default_profile = "work"
[endpoint]
base_url = "https://gateway.invalid"
[profiles.work]
api_key = { command = "this-command-must-not-run" }
"#,
    )
    .unwrap();
    let command = || {
        let mut command = aix();
        command.env("AIX_CONFIG", file.path());
        command
    };
    command()
        .args(["segment", "--format", "budget"])
        .assert()
        .success()
        .stdout("Budget snapshot unavailable\n")
        .stderr("");
    command()
        .args(["spend", "--publish-segment"])
        .assert()
        .code(2)
        .stdout("")
        .stderr(predicates::str::contains(
            "stable configured key and endpoint sources",
        ));
}

#[test]
fn prompt_budget_publication_cannot_be_combined_with_watch() {
    aix()
        .args(["spend", "--watch", "--publish-segment", "--count", "1"])
        .assert()
        .code(2)
        .stdout("")
        .stderr(predicates::str::contains("cannot be used with"));
}
