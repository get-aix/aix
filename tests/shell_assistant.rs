use assert_cmd::Command;
use assert_fs::prelude::*;
use predicates::prelude::PredicateBooleanExt;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn config(dir: &assert_fs::TempDir, url: &str) -> assert_fs::fixture::ChildPath {
    let file = dir.child("aix.toml");
    file.write_str(&format!(
        r#"default_profile = "work"
[endpoint]
base_url = "{url}"
[profiles.work]
api_key = "mock-key"
[models]
default = "mock-model"
"#
    ))
    .unwrap();
    file
}

fn aix(file: &assert_fs::fixture::ChildPath) -> Command {
    let mut command = Command::cargo_bin("aix").unwrap();
    command
        .env_remove("AIX_PROFILE")
        .env("AIX_CONFIG", file.path());
    command
}

async fn mock_reply(server: &MockServer, response: &str) {
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"message": {"content": response}}]
        })))
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn cmd_requests_one_shell_command_and_prints_without_running_it() {
    let server = MockServer::start().await;
    mock_reply(&server, "touch must-not-exist").await;
    let dir = assert_fs::TempDir::new().unwrap();
    let file = config(&dir, &server.uri());
    aix(&file)
        .current_dir(dir.path())
        .args(["cmd", "--shell", "bash", "create the named marker"])
        .write_stdin("UNRELATED-PIPED-TEXT")
        .assert()
        .success()
        .stdout("touch must-not-exist\n");
    dir.child("must-not-exist")
        .assert(predicates::path::missing());
    let requests = server.received_requests().await.unwrap();
    let request: &Request = requests.first().unwrap();
    let json: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(json["model"], "mock-model");
    assert_eq!(json["messages"][1]["content"], "create the named marker");
    assert!(json["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Bash"));
    assert!(!json.to_string().contains("UNRELATED-PIPED-TEXT"));
}

#[tokio::test]
async fn cmd_json_uses_standard_envelope() {
    let server = MockServer::start().await;
    mock_reply(&server, "printf hello").await;
    let dir = assert_fs::TempDir::new().unwrap();
    let file = config(&dir, &server.uri());
    let output = aix(&file)
        .args(["cmd", "--json", "say hello"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let data: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(data["command"], "cmd");
    assert_eq!(data["data"]["content"], "printf hello");
}

#[tokio::test]
async fn cmd_rejects_multiline_or_terminal_control_responses_without_echoing_them() {
    for reply in [
        "printf hidden-fragment\nrm hidden-fragment",
        "\x1b[31mhidden-fragment",
        "echo \u{202e}hidden-fragment",
    ] {
        let server = MockServer::start().await;
        mock_reply(&server, reply).await;
        let dir = assert_fs::TempDir::new().unwrap();
        let file = config(&dir, &server.uri());
        aix(&file)
            .args(["cmd", "ask for a command"])
            .assert()
            .code(5)
            .stdout("")
            .stderr(predicates::str::contains(
                "single plain-text command suggestion",
            ))
            .stderr(predicates::str::contains("hidden-fragment").not());
    }
}

#[tokio::test]
async fn fix_sends_only_explicitly_piped_excerpt_and_returns_diagnostic_text() {
    let server = MockServer::start().await;
    mock_reply(&server, "File not found.\nCheck the path.").await;
    let dir = assert_fs::TempDir::new().unwrap();
    let file = config(&dir, &server.uri());
    aix(&file)
        .args(["fix", "--stdin"])
        .write_stdin("error: cannot open ./missing\n")
        .assert()
        .success()
        .stdout("File not found.\nCheck the path.\n");
    let requests = server.received_requests().await.unwrap();
    let payload: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(
        payload["messages"][1]["content"],
        "error: cannot open ./missing"
    );
    assert!(payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Diagnose"));
}

#[tokio::test]
async fn explain_preserves_explicit_text_but_ignores_unselected_stdin() {
    let server = MockServer::start().await;
    mock_reply(&server, "The command lists files.").await;
    let dir = assert_fs::TempDir::new().unwrap();
    let file = config(&dir, &server.uri());
    let output = aix(&file)
        .args(["explain", "--json", "ls -la"])
        .write_stdin("UNSELECTED-PRIVATE-INPUT")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let output: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(output["command"], "explain");
    let requests = server.received_requests().await.unwrap();
    let payload: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(payload["messages"][1]["content"], "ls -la");
    assert!(!payload.to_string().contains("UNSELECTED-PRIVATE-INPUT"));
}

#[tokio::test]
async fn fix_rejects_oversized_input_before_contacting_the_gateway() {
    let server = MockServer::start().await;
    let dir = assert_fs::TempDir::new().unwrap();
    let file = config(&dir, &server.uri());
    aix(&file)
        .args(["fix", "--stdin"])
        .write_stdin(vec![b'x'; 16 * 1024 + 1])
        .assert()
        .code(2)
        .stdout("")
        .stderr(predicates::str::contains("input exceeds 16 KiB"));
    assert!(server.received_requests().await.unwrap().is_empty());
}
