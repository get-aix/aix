#![cfg(unix)]

use assert_cmd::Command;
use assert_fs::prelude::*;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn cmd(root: &Path) -> Command {
    let mut command = Command::cargo_bin("aix").expect("binary exists");
    command
        .env_remove("AIX_PROFILE")
        .env("XDG_DATA_HOME", root)
        .arg("--config")
        .arg(root.join("aix.toml"));
    command
}

fn write_config(root: &Path, gateway: &str, key: &str, model: &str) {
    std::fs::write(
        root.join("aix.toml"),
        format!(
            r#"
default_profile = "personal"

[endpoint]
base_url = "{gateway}"

[profiles.personal]
api_key = "{key}"

[profiles.other]
api_key = "{key}"

[models]
default = "{model}"
"#,
        ),
    )
    .unwrap();
}

fn fixture_response() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .set_body_json(json!({ "choices": [{ "message": { "content": "first reply" } }] }))
}

#[tokio::test]
async fn named_session_only_saves_on_explicit_creation_and_continuation() {
    let root = assert_fs::TempDir::new().unwrap();
    let gateway = MockServer::start().await;
    write_config(
        root.path(),
        &gateway.uri(),
        "secret-fixture-key",
        "chosen-model",
    );
    for (messages, reply) in [
        (json!([{"role":"user","content":"one shot"}]), "unsaved"),
        (
            json!([{"role":"system","content":"guidance"},{"role":"user","content":"first instruction"}]),
            "first reply",
        ),
        (
            json!([{"role":"system","content":"guidance"},{"role":"user","content":"first instruction"},{"role":"assistant","content":"first reply"},{"role":"user","content":"follow-up"}]),
            "second reply",
        ),
    ] {
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_json(
                json!({ "model": "chosen-model", "messages": messages }),
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "choices": [{ "message": { "content": reply } }] })),
            )
            .expect(1)
            .mount(&gateway)
            .await;
    }

    let dir = root.child("aix/ask-sessions");
    cmd(root.path())
        .args(["ask", "one shot"])
        .assert()
        .success();
    assert!(!dir.path().exists());

    cmd(root.path())
        .args([
            "ask",
            "--session",
            "work-1",
            "--system",
            "guidance",
            "first instruction",
        ])
        .write_stdin("not explicit")
        .assert()
        .success()
        .stdout("first reply\n");
    let file = dir.child("work-1.json");
    let text = std::fs::read_to_string(file.path()).unwrap();
    assert!(text.contains("first instruction"));
    for secret in [
        "secret-fixture-key",
        &gateway.uri(),
        "chosen-model",
        "personal",
        "not explicit",
    ] {
        assert!(!text.contains(secret));
    }
    assert_eq!(
        dir.path().metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        file.path().metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );

    cmd(root.path())
        .args(["ask", "--session", "work-1", "should not overwrite"])
        .assert()
        .code(2);
    cmd(root.path())
        .args(["ask", "--continue", "work-1", "follow-up"])
        .assert()
        .success()
        .stdout("second reply\n");

    std::fs::remove_file(root.child("aix.toml").path()).unwrap();
    cmd(root.path())
        .args(["ask", "--clear-session", "work-1"])
        .assert()
        .success()
        .stdout("Saved conversation cleared.\n");
    assert!(!file.path().exists());
}

#[tokio::test]
async fn named_session_refuses_changed_identity_and_redirects_without_disclosing_history() {
    let root = assert_fs::TempDir::new().unwrap();
    let original = MockServer::start().await;
    let other = MockServer::start().await;
    write_config(root.path(), &original.uri(), "first-key", "first-model");
    let first = Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(fixture_response())
        .expect(1)
        .mount_as_scoped(&original)
        .await;
    cmd(root.path())
        .args(["ask", "--session", "resume", "private turn"])
        .assert()
        .success();
    drop(first);

    for (endpoint, key, model, profile) in [
        (other.uri(), "first-key", "first-model", "personal"),
        (original.uri(), "other-key", "first-model", "personal"),
        (original.uri(), "first-key", "other-model", "personal"),
        (original.uri(), "first-key", "first-model", "other"),
    ] {
        write_config(root.path(), &endpoint, key, model);
        let output = cmd(root.path())
            .args([
                "--profile",
                profile,
                "ask",
                "--continue",
                "resume",
                "another turn",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("no history was sent"), "{error}");
        assert!(!error.contains("private turn"));
    }
    assert!(other.received_requests().await.unwrap().is_empty());
    assert_eq!(original.received_requests().await.unwrap().len(), 1);

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(307)
                .insert_header("Location", format!("{}/capture", other.uri())),
        )
        .expect(1)
        .mount(&original)
        .await;
    write_config(root.path(), &original.uri(), "first-key", "first-model");
    cmd(root.path())
        .args(["ask", "--continue", "resume", "do not redirect"])
        .assert()
        .failure();
    assert!(other.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn named_session_enforces_expiry_permissions_and_size_before_requests() {
    let root = assert_fs::TempDir::new().unwrap();
    let gateway = MockServer::start().await;
    write_config(root.path(), &gateway.uri(), "secret", "model");
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(fixture_response())
        .expect(1)
        .mount(&gateway)
        .await;
    cmd(root.path())
        .args(["ask", "--session", "bounded", "one"])
        .assert()
        .success();
    let file = root.child("aix/ask-sessions/bounded.json");
    let original = std::fs::read(file.path()).unwrap();
    std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
    cmd(root.path())
        .args(["ask", "--continue", "bounded", "two"])
        .assert()
        .code(2);
    std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(file.path(), vec![b'x'; 2 * 1024 * 1024 + 1]).unwrap();
    cmd(root.path())
        .args(["ask", "--continue", "bounded", "two"])
        .assert()
        .code(2);

    let mut expired: Value = serde_json::from_slice(&original).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    expired["updated_at"] = json!(now - 24 * 60 * 60 - 1);
    std::fs::write(file.path(), serde_json::to_vec(&expired).unwrap()).unwrap();
    cmd(root.path())
        .args(["ask", "--continue", "bounded", "two"])
        .assert()
        .code(2);
    assert!(!file.path().exists());
    assert_eq!(gateway.received_requests().await.unwrap().len(), 1);
}
