use assert_cmd::Command;
use assert_fs::prelude::*;
use serde_json::Value;
use wiremock::MockServer;

fn cmd(path: &std::path::Path) -> Command {
    let mut cmd = Command::cargo_bin("aix").expect("binary exists");
    cmd.env_remove("AIX_PROFILE").arg("--config").arg(path);
    cmd
}

#[tokio::test]
async fn capabilities_all_reports_configuration_without_resolving_dynamic_sources() {
    let server = MockServer::start().await;
    let config = assert_fs::NamedTempFile::new("aix.toml").unwrap();
    config
        .write_str(&format!(
            r#"
env_files = ["/nonexistent/aix-capabilities-env-file"]

[endpoint]
base_url = "{}"

[profiles.z_key]
api_key = "private-fixture-key"

[profiles.z_key.models]
default = "private-fixture-model"

[profiles.a_chatgpt]
label = {{ env = "AIX_CAPABILITIES_MISSING_LABEL" }}
auth = {{ type = "chatgpt" }}

[profiles.override]
base_url = {{ env = "AIX_CAPABILITIES_MISSING_URL" }}
api_key = {{ env = "AIX_CAPABILITIES_MISSING_KEY" }}
"#,
            server.uri()
        ))
        .unwrap();

    let output = cmd(config.path())
        .env_remove("AIX_CAPABILITIES_MISSING_LABEL")
        .env_remove("AIX_CAPABILITIES_MISSING_URL")
        .env_remove("AIX_CAPABILITIES_MISSING_KEY")
        .args(["capabilities", "--all", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert!(output.stderr.is_empty());
    let serialized = String::from_utf8_lossy(&output.stdout);
    for value in [
        "private-fixture-key",
        "private-fixture-model",
        "AIX_CAPABILITIES_MISSING",
        &server.uri(),
    ] {
        assert!(!serialized.contains(value));
    }
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["command"], "capabilities");
    assert_eq!(report["data"]["source"], "configuration");
    let profiles = report["data"]["profiles"].as_array().unwrap();
    assert_eq!(profiles.len(), 3);
    assert_eq!(profiles[0]["name"], "a_chatgpt");
    assert_eq!(profiles[0]["auth"], "chatgpt");
    assert_eq!(profiles[0]["endpoint"], "not_applicable");
    assert_eq!(profiles[0]["capabilities"]["budget"], "not_applicable");
    assert_eq!(
        profiles[0]["capabilities"]["model_discovery"],
        "not_supported"
    );
    assert_eq!(profiles[1]["name"], "override");
    assert_eq!(profiles[1]["endpoint"], "profile");
    assert_eq!(profiles[1]["default_model"], "unconfigured");
    assert_eq!(profiles[2]["name"], "z_key");
    assert_eq!(profiles[2]["auth"], "api_key");
    assert_eq!(profiles[2]["endpoint"], "shared");
    assert_eq!(profiles[2]["default_model"], "configured");
    assert_eq!(
        profiles[2]["capabilities"]["inference"],
        "runtime_dependent"
    );
    assert_eq!(profiles[2]["capabilities"]["quota"], "unknown");
    assert_eq!(profiles[2]["capabilities"]["usage"], "local");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn capabilities_selected_profile_uses_normal_precedence_and_no_picker() {
    let config = assert_fs::NamedTempFile::new("aix.toml").unwrap();
    config
        .write_str(
            r#"
default_profile = "default"

[profiles.default]
api_key = "dummy"

[profiles.other]
auth = { type = "chatgpt" }
"#,
        )
        .unwrap();
    let output = cmd(config.path())
        .args(["capabilities", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let profile = &report["data"]["profiles"][0];
    assert_eq!(profile["name"], "default");
    assert_eq!(profile["endpoint"], "unconfigured");
    assert_eq!(profile["capabilities"]["inference"], "unconfigured");

    let output = cmd(config.path())
        .env("AIX_PROFILE", "default")
        .args(["--profile", "default", "capabilities", "other"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("other (chatgpt)"));
    assert!(!text.contains("default (api_key)"));
}

#[test]
fn capabilities_unknown_profile_does_not_resolve_available_profile_labels() {
    let config = assert_fs::NamedTempFile::new("aix.toml").unwrap();
    config
        .write_str(
            r#"
[profiles.configured]
label = { env = "AIX_CAPABILITIES_MISSING_LABEL" }
auth = { type = "chatgpt" }
"#,
        )
        .unwrap();
    let output = cmd(config.path())
        .env_remove("AIX_CAPABILITIES_MISSING_LABEL")
        .args(["capabilities", "unknown"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unknown"));
    assert!(stderr.contains("configured"));
    assert!(!stderr.contains("AIX_CAPABILITIES_MISSING_LABEL"));
}
