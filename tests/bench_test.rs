use assert_cmd::Command;
use assert_fs::{prelude::*, TempDir};
use serde_json::{json, Value};
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "bench-fixture-private-key";

fn config(dir: &TempDir, endpoint: &str) -> std::path::PathBuf {
    let path = dir.child("aix.toml");
    path.write_str(&format!(
        r#"
default_profile = "test"
[endpoint]
base_url = "{endpoint}"
[profiles.test]
api_key = "{SECRET}"
[profiles.test.models.aliases]
fast = "synthetic-model"
"#
    ))
    .unwrap();
    path.path().to_owned()
}

fn run(path: &std::path::Path, args: &[&str]) -> Command {
    run_suite(path, "structured-output", args)
}

fn run_suite(path: &std::path::Path, suite: &str, args: &[&str]) -> Command {
    let mut command = Command::cargo_bin("aix").unwrap();
    command
        .env_remove("AIX_PROFILE")
        .arg("--config")
        .arg(path)
        .args(["bench", "--suite", suite, "--json"])
        .args(args);
    command
}

fn report(cmd: &mut Command) -> Value {
    let output = cmd.assert().success().get_output().stdout.clone();
    let text = String::from_utf8_lossy(&output);
    assert!(!text.contains(SECRET));
    assert!(!text.contains("untrusted response text"));
    serde_json::from_slice::<Value>(&output).unwrap()["data"].clone()
}

async fn catalog(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data":[{"id":"synthetic-model"}]
        })))
        .mount(server)
        .await;
    Mock::given(method("GET")).and(path("/v2/model/info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data":[{"model_name":"synthetic-model","litellm_params":{"model":"synthetic-model"},"model_info":{
                "mode":"chat","input_cost_per_token":0.000001,"output_cost_per_token":0.000002
            }}],"current_page":1,"total_pages":1
        }))).mount(server).await;
    Mock::given(method("GET"))
        .and(path("/model_group/info"))
        .respond_with(ResponseTemplate::new(404))
        .mount(server)
        .await;
}

#[tokio::test]
async fn plan_contacts_nothing_and_caps_request_count() {
    let server = MockServer::start().await;
    let dir = TempDir::new().unwrap();
    let path = config(&dir, &server.uri());
    let data = report(&mut run(
        &path,
        &["--models", "fast,second,third", "--samples", "5"],
    ));
    assert_eq!(data["requests_planned"], 15);
    assert_eq!(data["models"][0], "synthetic-model");
    assert_eq!(data["executed"], false);
    assert_eq!(data["estimated_total_usd"], Value::Null);
    run(&path, &["--models", "first,second,third,fourth"])
        .assert()
        .failure();
    run(&path, &["--models", "fast,synthetic-model"])
        .assert()
        .failure();
    run(&path, &["--models", "fast", "--execute"])
        .assert()
        .failure();
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn cost_ceiling_is_checked_before_inference() {
    let server = MockServer::start().await;
    catalog(&server).await;
    let dir = TempDir::new().unwrap();
    let path = config(&dir, &server.uri());
    let output = run(
        &path,
        &[
            "--models",
            "fast",
            "--execute",
            "--max-estimated-usd",
            "0",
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
    assert_eq!(error["error"]["code"], "bench_estimate_exceeded");
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method == "GET"));
}

#[tokio::test]
async fn authorized_synthetic_samples_report_capped_traffic_and_no_raw_output() {
    let server = MockServer::start().await;
    catalog(&server).await;
    Mock::given(method("POST")).and(path("/v1/chat/completions"))
        .and(header("Authorization", format!("Bearer {SECRET}")))
        .and(body_json(json!({
            "model":"synthetic-model","max_completion_tokens":64,
            "messages":[{"role":"user","content":"Reply with only the JSON object {\"ok\":true}. No markdown."}]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices":[{"message":{"content":"{\"ok\":true}"}}],
            "usage":{"prompt_tokens":12,"completion_tokens":6},
            "other":"untrusted response text"
        }))).expect(2).mount(&server).await;
    let dir = TempDir::new().unwrap();
    let path = config(&dir, &server.uri());
    let data = report(&mut run(
        &path,
        &[
            "--models",
            "fast",
            "--samples",
            "2",
            "--execute",
            "--max-estimated-usd",
            "0.01",
        ],
    ));
    assert_eq!(data["executed"], true);
    assert_eq!(data["samples"].as_array().unwrap().len(), 2);
    assert_eq!(data["samples"][0]["outcome"], "pass");
    assert_eq!(data["samples"][0]["reported_input_tokens"], 12);
    assert!((data["estimated_total_usd"].as_f64().unwrap() - 0.000768).abs() < 1e-10);
    assert!(
        (data["samples"][0]["estimated_cost_from_reported_tokens_usd"]
            .as_f64()
            .unwrap()
            - 0.000024)
            .abs()
            < 1e-10
    );
}

#[tokio::test]
async fn missing_prices_fail_closed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data":[{"id":"synthetic-model"}]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v2/model/info"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let path = config(&dir, &server.uri());
    let output = run(
        &path,
        &[
            "--models",
            "fast",
            "--execute",
            "--max-estimated-usd",
            "1",
            "--error-format",
            "json",
        ],
    )
    .assert()
    .failure()
    .get_output()
    .stderr
    .clone();
    assert_eq!(
        serde_json::from_slice::<Value>(&output).unwrap()["error"]["code"],
        "bench_pricing_unavailable"
    );
    assert!(server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method == "GET"));
}

#[tokio::test]
async fn streaming_uses_reported_output_tokens_and_hides_stream_contents() {
    let server = MockServer::start().await;
    catalog(&server).await;
    let sse = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"untrusted response text\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":15,\"completion_tokens\":7}}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("Authorization", format!("Bearer {SECRET}")))
        .and(header("Accept", "text/event-stream"))
        .and(body_json(json!({
            "model":"synthetic-model","max_completion_tokens":64,
            "messages":[{"role":"user","content":"Count from 1 to 12, separated by commas. Output only the numbers."}],
            "stream":true,"stream_options":{"include_usage":true}
        })))
        .respond_with(ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream"))
        .expect(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let path = config(&dir, &server.uri());
    let data = report(&mut run_suite(
        &path,
        "streaming",
        &[
            "--models",
            "fast",
            "--execute",
            "--max-estimated-usd",
            "0.01",
        ],
    ));
    let row = &data["samples"][0];
    assert_eq!(data["suite"], "streaming");
    assert_eq!(row["outcome"], "pass");
    assert_eq!(row["reported_input_tokens"], 15);
    assert_eq!(row["reported_output_tokens"], 7);
    assert!(
        row["streaming"]["time_to_first_text_ms"].as_u64().unwrap()
            <= row["elapsed_ms"].as_u64().unwrap()
    );
    assert!(
        row["streaming"]["reported_output_tokens_per_second"]
            .as_f64()
            .unwrap()
            > 0.0
    );
    assert!(
        (row["estimated_cost_from_reported_tokens_usd"]
            .as_f64()
            .unwrap()
            - 0.000029)
            .abs()
            < 1e-10
    );
}

#[tokio::test]
async fn streaming_does_not_invent_usage_or_retry_unavailable_streams() {
    let replies = [
        (
            ResponseTemplate::new(200).set_body_raw(
                concat!(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"1\"}}]}\n\n",
                    "data: [DONE]\n\n"
                ),
                "text/event-stream"
            ),
            "pass", true,
        ),
        (
            ResponseTemplate::new(400).set_body_string("untrusted response text"),
            "stream_unavailable", false,
        ),
        (
            ResponseTemplate::new(200).set_body_raw(
                concat!("data: {\"choices\":[{\"delta\":{\"content\":\"1\"}}]}\n\n",
                        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\n"),
                "text/event-stream"
            ),
            "stream_incomplete", false,
        ),
    ];
    for (response, outcome, has_ttft) in replies {
        let server = MockServer::start().await;
        catalog(&server).await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(response)
            .expect(1)
            .mount(&server)
            .await;
        let dir = TempDir::new().unwrap();
        let path = config(&dir, &server.uri());
        let data = report(&mut run_suite(
            &path,
            "streaming",
            &[
                "--models",
                "fast",
                "--execute",
                "--max-estimated-usd",
                "0.01",
            ],
        ));
        let row = &data["samples"][0];
        assert_eq!(row["outcome"], outcome);
        assert_eq!(row["streaming"]["time_to_first_text_ms"].is_u64(), has_ttft);
        assert!(row["streaming"]["reported_output_tokens_per_second"].is_null());
        assert!(row["reported_output_tokens"].is_null());
        assert!(row["estimated_cost_from_reported_tokens_usd"].is_null());
    }
}

#[cfg(unix)]
#[test]
fn benchmark_plan_uses_rich_tty_and_preserves_plain_explicitly() {
    use nix::pty::openpty;
    use nix::sys::termios::{cfmakeraw, tcgetattr, tcsetattr, SetArg};
    use std::fs::File;
    use std::io::Read;
    use std::process::{Command as StdCommand, Stdio};

    let dir = TempDir::new().unwrap();
    let path = config(&dir, "http://127.0.0.1:1");
    let run = |plain: bool| {
        let pty = openpty(None, None).unwrap();
        let mut settings = tcgetattr(&pty.slave).unwrap();
        cfmakeraw(&mut settings);
        tcsetattr(&pty.slave, SetArg::TCSANOW, &settings).unwrap();
        let mut command = StdCommand::new(env!("CARGO_BIN_EXE_aix"));
        command
            .env("TERM", "xterm")
            .env("NO_COLOR", "1")
            .env_remove("AIX_PROFILE")
            .arg("--config")
            .arg(&path)
            .args(["bench", "--suite", "streaming", "--models", "fast"])
            .stdout(Stdio::from(File::from(pty.slave)));
        if plain {
            command.arg("--plain");
        }
        let status = command.status().unwrap();
        assert!(status.success());
        drop(command);
        let mut master = File::from(pty.master);
        let mut output = Vec::new();
        // On Linux the master reports EIO after the last slave closes.
        match master.read_to_end(&mut output) {
            Ok(_) => {}
            Err(err) if err.raw_os_error() == Some(nix::libc::EIO) => {}
            Err(err) => panic!("read terminal: {err}"),
        }
        String::from_utf8(output).unwrap()
    };

    let rich = run(false);
    assert!(rich.contains("Benchmark · streaming · test"), "{rich}");
    assert!(rich.contains("Plan only. No gateway was contacted."));
    assert!(!rich.contains('\x1b'));

    let plain = run(true);
    assert!(plain.contains("Benchmark: Streaming · test"), "{plain}");
    assert!(plain.contains("Plan only. No gateway was contacted."));
}
