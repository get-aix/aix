#![cfg(unix)]

use assert_cmd::Command;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use tempfile::TempDir;

fn fixture(script: &str) -> (TempDir, Command) {
    let dir = TempDir::new().unwrap();
    let codex = dir.path().join("codex");
    fs::write(&codex, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(codex, fs::Permissions::from_mode(0o700)).unwrap();
    let mut command = Command::cargo_bin("aix").unwrap();
    command
        .env("PATH", dir.path())
        .env("CODEX_HOME", dir.path())
        .env("AIX_PROFILE", "ignored")
        .env("AIX_CONFIG", dir.path().join("does-not-exist.toml"))
        .env("OPENAI_API_KEY", "synthetic-should-not-be-forwarded");
    (dir, command)
}

#[test]
fn existing_local_account_is_queried_over_stdio_without_profile_selection() {
    let (_dir, mut command) = fixture(
        r#"
[ "$*" = "app-server --listen stdio://" ] && [ -z "${OPENAI_API_KEY}" ] || exit 1
IFS= read -r msg || exit 2
case "$msg" in
  '{"method":"initialize","id":1,"params":{"clientInfo":{"name":"aix","version":"'*'"}}}') ;;
  *) exit 3 ;;
esac
printf '%s\n' '{"id":1,"result":{}}'
IFS= read -r msg && [ "$msg" = '{"method":"initialized"}' ] || exit 4
IFS= read -r msg && [ "$msg" = '{"method":"account/rateLimits/read","id":2}' ] || exit 5
echo 'private stderr from child' >&2
printf '%s\n' '{"method":"account/rateLimits/updated","params":{"usedPercent":99}}'
printf '%s\n' '{"id":2,"result":{"rateLimits":{"limitId":"other","primary":{"usedPercent":98}},"rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":23,"windowDurationMins":300,"resetsAt":9730947200},"secondary":{"usedPercent":101}}},"rateLimitResetCredits":{"credits":[{"id":"private_reset_id"}]}}}'
"#,
    );
    let response = command
        .args(["quota", "--codex", "--json"])
        .assert()
        .success();
    let output = response.get_output();
    assert!(output.stderr.is_empty());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("private_reset_id"));
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    let data = &json["data"];
    assert_eq!(json["command"], "quota");
    assert_eq!(data["source"], "codex_app_server");
    assert_eq!(data["scope"], "local_codex_login");
    assert_eq!(data["status"], "available");
    assert_eq!(
        data["windows"]["primary"]["used_percent"].as_f64(),
        Some(23.0)
    );
    assert_eq!(data["windows"]["primary"]["window_duration_minutes"], 300);
    assert_eq!(
        data["windows"]["primary"]["resets_at_unix_seconds"],
        9_730_947_200_i64
    );
    assert!(data["windows"]["secondary"].is_null());
}

#[test]
fn errors_are_unavailable_without_leaking_server_details() {
    let (_dir, mut command) = fixture(
        r#"
IFS= read -r msg || exit 1
printf '%s\n' '{"id":1,"result":{}}'
IFS= read -r msg && IFS= read -r msg || exit 2
printf '%s\n' '{"id":2,"error":{"code":-32600,"message":"private account details"}}'
"#,
    );
    let response = command
        .args(["quota", "--codex", "--json"])
        .assert()
        .success();
    let output = &response.get_output().stdout;
    assert!(!String::from_utf8_lossy(output).contains("private"));
    let json: Value = serde_json::from_slice(output).unwrap();
    assert_eq!(json["data"]["status"], "unavailable");
    assert_eq!(json["data"]["reason"], "request_rejected");
}

#[test]
fn codex_mode_rejects_profile_and_all_options() {
    for args in [
        &["--profile", "work", "quota", "--codex"][..],
        &["quota", "--codex", "--profile", "work"],
        &["quota", "--codex", "work"],
        &["quota", "--codex", "--all"],
    ] {
        let (_dir, mut command) = fixture("exit 101");
        command.args(args).assert().code(2);
    }
}

#[test]
fn silent_server_hits_the_callers_timeout() {
    let (_dir, mut command) = fixture("IFS= read -r msg; IFS= read -r msg");
    let response = command
        .args(["quota", "--codex", "--timeout", "100ms", "--json"])
        .assert()
        .success();
    let json: Value = serde_json::from_slice(&response.get_output().stdout).unwrap();
    assert_eq!(json["data"]["reason"], "timed_out");
}

#[test]
fn caps_protocol_output_even_when_server_never_writes_newline() {
    let (_dir, mut command) =
        fixture("trap '' PIPE; while printf '%032768d' 0 2>/dev/null; do :; done");
    let response = command
        .args(["quota", "--codex", "--timeout", "3s", "--json"])
        .assert()
        .success();
    let json: Value = serde_json::from_slice(&response.get_output().stdout).unwrap();
    assert_eq!(json["data"]["reason"], "protocol_failed");
}

#[test]
fn accepts_legacy_codex_shape_but_drops_false_metadata() {
    let (_dir, mut command) = fixture(
        r#"
IFS= read -r msg || exit 1
printf '%s\n' '{"id":1,"result":{}}'
IFS= read -r msg && IFS= read -r msg || exit 2
printf '%s\n' '{"id":2,"result":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":0,"windowDurationMins":0,"resetsAt":-1}}}}'
"#,
    );
    let response = command
        .args(["quota", "--codex", "--json"])
        .assert()
        .success();
    let json: Value = serde_json::from_slice(&response.get_output().stdout).unwrap();
    let primary = &json["data"]["windows"]["primary"];
    assert_eq!(primary["used_percent"].as_f64(), Some(0.0));
    assert!(primary["window_duration_minutes"].is_null());
    assert!(primary["resets_at_unix_seconds"].is_null());
}
