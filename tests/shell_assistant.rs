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

#[test]
fn init_capture_last_is_opt_in_and_bash_only() {
    Command::cargo_bin("aix")
        .unwrap()
        .args(["init", "bash"])
        .assert()
        .success()
        .stdout(predicates::str::contains("aix-track()").not());
    Command::cargo_bin("aix")
        .unwrap()
        .args(["init", "zsh", "--capture-last"])
        .assert()
        .code(2)
        .stdout("")
        .stderr(predicates::str::contains("Bash only"));
}

#[tokio::test]
async fn fix_last_no_metadata_has_no_gateway_side_effect() {
    let server = MockServer::start().await;
    let dir = assert_fs::TempDir::new().unwrap();
    let file = config(&dir, &server.uri());
    aix(&file)
        .env_remove("AIX_TRACKED_EXIT")
        .args(["fix", "--last"])
        .assert()
        .code(2)
        .stdout("")
        .stderr(predicates::str::contains("no tracked command"));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn fix_last_copies_only_valid_metadata_and_an_explicit_excerpt() {
    let server = MockServer::start().await;
    mock_reply(&server, "Review the command.").await;
    let dir = assert_fs::TempDir::new().unwrap();
    let file = config(&dir, &server.uri());
    aix(&file)
        .env("AIX_TRACKED_COMMAND", "/my/private/path")
        .env("AIX_TRACKED_EXIT", "126")
        .args(["fix", "--last", "--stdin"])
        .write_stdin("  reviewed input  \n")
        .assert()
        .success();
    let requests = server.received_requests().await.unwrap();
    let payload: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let input = payload["messages"][1]["content"].as_str().unwrap();
    assert!(input.starts_with("Recorded command name: (omitted)\nExit code: 126"));
    assert!(input.ends_with("Explicit excerpt:\nreviewed input"));
    assert!(!input.contains("/my/private/path"));
}

#[cfg(unix)]
#[tokio::test]
async fn bash_capture_only_sends_name_and_exit_on_explicit_fix() {
    use std::path::Path;
    use std::process::Command as Process;

    if Process::new("bash").arg("--version").output().is_err() {
        return;
    }
    let server = MockServer::start().await;
    mock_reply(&server, "touch must-not-exist").await;
    let dir = assert_fs::TempDir::new().unwrap();
    let file = config(&dir, &server.uri());
    let bin = Path::new(env!("CARGO_BIN_EXE_aix")).parent().unwrap();
    let paths = std::env::join_paths(std::iter::once(bin.to_path_buf()).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .unwrap();
    let output = Process::new("bash")
        .args(["--noprofile", "--norc", "-c"])
        .arg(
            r#"
eval "$(command aix init bash --capture-last)" || exit 98
recorded_demo() {
  test -z "${AIX_TRACKED_COMMAND+x}" || return 98
  printf '%s\n' 'PRIVATE-CHILD-OUTPUT' >&2
  return 17
}
aix-track recorded_demo 'PRIVATE-ARGUMENT'
[ "$?" = 17 ] || exit 98
[ -z "${AIX_TRACKED_COMMAND+x}" ] || exit 98
printf 'PRIVATE-AMBIENT-STDIN' | aix --profile work fix --last
"#,
        )
        .env("PATH", paths)
        .env("AIX_CONFIG", file.path())
        .env_remove("BASH_ENV")
        .env_remove("AIX_TRACKED_COMMAND")
        .env_remove("AIX_TRACKED_EXIT")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"touch must-not-exist\n");
    dir.child("must-not-exist")
        .assert(predicates::path::missing());
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let payload: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let input = payload["messages"][1]["content"].as_str().unwrap();
    assert!(input.starts_with("Recorded command name: recorded_demo\nExit code: 17"));
    assert!(!input.contains("PRIVATE-"));
}
