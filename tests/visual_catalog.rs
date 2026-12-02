#![cfg(unix)]

use assert_fs::prelude::*;
use nix::pty::{openpty, Winsize};
use serde_json::json;
use std::fs::File;
use std::io::Read;
use std::process::{Command, Stdio};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn aix() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aix"));
    command.env("TERM", "xterm-256color").env("NO_COLOR", "1");
    command
}

fn terminal_output(mut command: Command, columns: u16) -> String {
    let winsize = Winsize {
        ws_row: 24,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let pty = openpty(Some(&winsize), None).unwrap();
    let child = command
        .stdout(File::from(pty.slave))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(command);
    let mut bytes = Vec::new();
    if let Err(error) = File::from(pty.master).read_to_end(&mut bytes) {
        // Linux reports EIO when the slave closes; other Unix platforms may
        // signal EOF instead.
        assert_eq!(error.raw_os_error(), Some(nix::libc::EIO));
    }

    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(bytes).unwrap().replace("\r\n", "\n");
    assert!(!text.contains('\u{1b}'), "unexpected ANSI output: {text}");
    text
}

#[tokio::test]
async fn detailed_catalog_is_responsive_and_never_guesses_capabilities() {
    let mock = MockServer::start().await;
    for (route, response) in [
        ("/v1/models", json!({ "data": [{ "id": "sample-model" }] })),
        (
            "/v2/model/info",
            json!({ "data": [{
                "model_name": "sample-model",
                "litellm_params": {"model": "sample-model"},
                "model_info": {
                    "max_input_tokens": 400_000,
                    "max_output_tokens": 32_000,
                    "input_cost_per_token": 0.0000025,
                    "supports_vision": false
                }
            }], "total_pages": 1, "current_page": 1 }),
        ),
    ] {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(response))
            .mount(&mock)
            .await;
    }
    let dir = assert_fs::TempDir::new().unwrap();
    let config = dir.child("aix.toml");
    config
        .write_str(&format!(
            r#"
[endpoint]
base_url = "{}"
[profiles.work]
api_key = "fixture"
"#,
            mock.uri()
        ))
        .unwrap();

    let command = |plain: bool| {
        let mut command = aix();
        command
            .env("AIX_CACHE_DIR", dir.path().join("cache"))
            .arg("--config")
            .arg(config.path())
            .args(["models", "work", "--detailed"]);
        if plain {
            command.arg("--plain");
        }
        command
    };
    let wide = terminal_output(command(false), 128);
    for expected in [
        "Model catalog · work",
        "sample-model",
        "400K",
        "32K",
        "$2.50",
        "Vision",
        "No",
    ] {
        assert!(wide.contains(expected), "missing {expected}: {wide}");
    }
    for not_reported in ["Tools", "Streaming"] {
        assert!(!wide.contains(not_reported), "{wide}");
    }
    let narrow = terminal_output(command(false), 52);
    for expected in ["sample-model", "400K", "$2.50"] {
        assert!(narrow.contains(expected), "missing {expected}: {narrow}");
    }
    let plain = terminal_output(command(true), 128);
    assert!(!plain.contains("Model catalog"), "{plain}");
    let piped = command(false).output().unwrap();
    assert!(piped.status.success());
    assert_eq!(piped.stdout, plain.as_bytes());
}

#[test]
fn capability_matrix_distinguishes_states_and_uses_configuration_only() {
    let dir = assert_fs::TempDir::new().unwrap();
    let config = dir.child("aix.toml");
    config
        .write_str(
            r#"
env_files = ["/nonexistent/aix-visual-matrix-env-file"]
[profiles.work]
base_url = { env = "AIX_VISUAL_MATRIX_MISSING_URL" }
api_key = { env = "AIX_VISUAL_MATRIX_MISSING_KEY" }
[profiles.chat]
auth = { type = "chatgpt" }
[profiles.bare]
api_key = "fixture"
"#,
        )
        .unwrap();
    let mut command = aix();
    command
        .env_remove("AIX_VISUAL_MATRIX_MISSING_URL")
        .env_remove("AIX_VISUAL_MATRIX_MISSING_KEY")
        .arg("--config")
        .arg(config.path())
        .args(["capabilities", "--all"]);
    let text = terminal_output(command, 100);
    for expected in [
        "Capability inventory",
        "no network checks",
        "bare",
        "chat",
        "work",
        "◇ Runtime-dependent",
        "● Local",
        "? Unknown",
        "× Unsupported",
        "— Not applicable",
    ] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
    assert!(!text.contains("AIX_VISUAL_MATRIX_MISSING"));
    assert!(!text.contains("fixture"));
}

#[test]
fn narrow_run_history_keeps_ids_usable_and_escapes_control_characters() {
    let dir = assert_fs::TempDir::new().unwrap();
    let id = "39d65e7e-e91c-4c8b-925a-409f21546b09";
    let record = dir.child(format!("runs/{id}/00000000000000000001.json"));
    record
        .write_str(
            &json!({
                "schema_version": 3,
                "run_id": id,
                "tags": [],
                "profile": "work",
                "executable_name": "terminal\u{1b}[2Jfixture",
                "started_at_unix_ms": 1_764_639_600_000_u64,
                "duration_ms": 65_000,
                "status": "succeeded",
                "usage": {
                    "request_count": 2,
                    "successful_requests": 2,
                    "failed_requests": 0,
                    "total_tokens": 10_200,
                    "models": [],
                    "protocols": []
                }
            })
            .to_string(),
        )
        .unwrap();

    let mut command = aix();
    command.env("AIX_STATE_DIR", dir.path()).arg("runs");
    let text = terminal_output(command, 52);
    for expected in [id, "✓ Succeeded", "1m 5s", "2 requests", "10.2k tokens"] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
    let show = aix()
        .env("AIX_STATE_DIR", dir.path())
        .args(["runs", "show", id, "--json"])
        .output()
        .unwrap();
    assert!(show.status.success());
    let json: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(json["data"]["run_id"], id);
}
