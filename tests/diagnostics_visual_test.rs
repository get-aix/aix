#![cfg(unix)]

use assert_fs::prelude::*;
use nix::pty::openpty;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

fn command(path: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_aix"));
    command
        .arg("--config")
        .arg(path)
        .env("TERM", "xterm-256color")
        .env("NO_COLOR", "1")
        .env_remove("AIX_PROFILE")
        .env("AIX_CACHE_DIR", path.parent().unwrap().join("cache"));
    command
}

fn on_terminal(mut command: Command, stderr: bool) -> (bool, String) {
    let terminal = openpty(
        Some(&nix::pty::Winsize {
            ws_row: 24,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        }),
        None,
    )
    .unwrap();
    let slave = std::fs::File::from(terminal.slave);
    command.stdin(Stdio::null());
    if stderr {
        command.stdout(slave.try_clone().unwrap()).stderr(slave);
    } else {
        command.stdout(slave).stderr(Stdio::null());
    }
    let mut child = command.spawn().unwrap();
    drop(command);
    let mut master = std::fs::File::from(terminal.master);
    let mut bytes = Vec::new();
    if let Err(error) = master.read_to_end(&mut bytes) {
        assert_eq!(error.raw_os_error(), Some(nix::libc::EIO));
    }
    (
        child.wait().unwrap().success(),
        String::from_utf8(bytes).unwrap().replace("\r\n", "\n"),
    )
}

fn config() -> (assert_fs::TempDir, assert_fs::fixture::ChildPath) {
    let dir = assert_fs::TempDir::new().unwrap();
    let config = dir.child("aix.toml");
    config
        .write_str(
            r#"
default_profile = "work"
[endpoint]
base_url = "http://127.0.0.1:1"
[profiles.work]
api_key = "synthetic-1234"
[profiles.other]
api_key = { env = "AIX_VISUAL_TEST_MISSING_KEY" }
[routes.coding]
profiles = ["other", "work"]
model = "safe-model"
"#,
        )
        .unwrap();
    (dir, config)
}

#[test]
fn current_visual_is_opt_in_for_explain_and_plain_is_stable() {
    let (_dir, config) = config();
    let mut rich = command(config.path());
    rich.args(["current", "--explain"]);
    let (success, rendered) = on_terminal(rich, false);
    assert!(success, "{rendered}");
    assert!(rendered.contains("Profile resolution"), "{rendered}");
    assert!(rendered.contains("✓ default_profile → work"), "{rendered}");
    assert!(rendered.contains("Effective profile → work"), "{rendered}");
    assert!(!rendered.contains('\u{1b}'), "{rendered}");

    let mut plain = command(config.path());
    plain.args(["current", "--explain", "--plain"]);
    let (success, rendered) = on_terminal(plain, false);
    assert!(success, "{rendered}");
    assert_eq!(rendered, "work\nSource: default_profile\n");

    let out = command(config.path())
        .args(["current", "--explain"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, rendered.as_bytes());
}

#[test]
fn status_shows_offline_and_failure_truthfully_without_budget() {
    let (_dir, config) = config();
    let mut cmd = command(config.path());
    cmd.env_remove("AIX_VISUAL_TEST_MISSING_KEY");
    cmd.args(["status", "--all", "--offline"]);
    let (success, rendered) = on_terminal(cmd, false);
    assert!(success, "{rendered}");
    for expected in [
        "Profiles · gateway status",
        "Not checked (offline)",
        "Failed",
        "Unavailable",
        "0 reachable · 1 not checked · 0 unsupported · 1 failed",
    ] {
        assert!(rendered.contains(expected), "{rendered}");
    }
    assert!(!rendered.contains('█'), "{rendered}");
    assert!(!rendered.contains("synthetic-1234"), "{rendered}");
}

#[test]
fn route_is_rendered_as_preview_without_enabling_fallback() {
    let (_dir, config) = config();
    let mut cmd = command(config.path());
    cmd.env_remove("AIX_VISUAL_TEST_MISSING_KEY");
    cmd.args(["route", "coding"]);
    let (success, rendered) = on_terminal(cmd, false);
    assert!(success, "{rendered}");
    assert!(
        rendered.contains("× other · profile credentials unavailable"),
        "{rendered}"
    );
    assert!(
        rendered.contains("— work · fallback disabled"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Preview only · no tool launched"),
        "{rendered}"
    );
}

#[test]
fn doctor_failure_uses_rich_stderr_but_retains_failure_exit() {
    let (_dir, config) = config();
    let missing = config.path().with_file_name("nonexistent.toml");
    let mut cmd = command(&missing);
    cmd.arg("doctor");
    let (success, rendered) = on_terminal(cmd, true);
    assert!(!success, "{rendered}");
    assert!(rendered.contains("Diagnostics"), "{rendered}");
    assert!(rendered.contains("Configuration"), "{rendered}");
    assert!(rendered.contains("× Fail"), "{rendered}");
    assert!(rendered.contains("1 failed"), "{rendered}");
}
