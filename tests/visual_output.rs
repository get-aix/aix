#![cfg(unix)]

use assert_fs::prelude::*;
use nix::pty::{openpty, Winsize};
use std::io::Read;
use std::process::{Command, Stdio};

fn command(path: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_aix"));
    cmd.env_remove("AIX_PROFILE")
        .env_remove("CLICOLOR")
        .env_remove("CLICOLOR_FORCE")
        .env("TERM", "xterm-256color")
        .env("NO_COLOR", "1")
        .args(["--config"])
        .arg(path)
        .args(["capabilities", "--all"]);
    cmd
}

fn on_pty(mut cmd: Command) -> Vec<u8> {
    let pty = openpty(
        Some(&Winsize {
            ws_row: 24,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        }),
        None,
    )
    .unwrap();
    cmd.stdout(Stdio::from(pty.slave));
    let mut child = cmd.spawn().unwrap();
    drop(cmd);
    let mut bytes = Vec::new();
    // Linux PTYs return EIO once the last writer closes; other Unix targets can return EOF.
    if let Err(error) = std::fs::File::from(pty.master).read_to_end(&mut bytes) {
        assert_eq!(error.raw_os_error(), Some(nix::libc::EIO));
    }
    assert!(child.wait().unwrap().success());
    String::from_utf8(bytes)
        .unwrap()
        .replace("\r\n", "\n")
        .into_bytes()
}

#[test]
fn rich_terminal_output_leaves_plain_redirection_and_json_unchanged() {
    let config = assert_fs::NamedTempFile::new("aix.toml").unwrap();
    config
        .write_str(
            r#"
[endpoint]
base_url = "https://example.invalid"

[profiles.test]
api_key = "private-fixture-key"

[profiles.chat]
auth = { type = "chatgpt" }
"#,
        )
        .unwrap();
    let redirected = command(config.path()).output().unwrap();
    assert!(redirected.status.success());
    let mut plain = command(config.path());
    plain.arg("--plain");
    assert_eq!(on_pty(plain), redirected.stdout);
    let mut dumb = command(config.path());
    dumb.env("TERM", "dumb");
    assert_eq!(on_pty(dumb), redirected.stdout);

    let terminal = on_pty(command(config.path()));
    assert_ne!(terminal, redirected.stdout);
    assert!(!terminal.contains(&0x1b), "NO_COLOR must not emit escapes");
    let readable = String::from_utf8(terminal).unwrap();
    assert!(readable.contains("test") && readable.contains("chat"));
    assert!(!readable.contains("private-fixture-key"));

    let mut json = command(config.path());
    json.arg("--json");
    let expected = json.output().unwrap();
    assert!(expected.status.success());
    assert_eq!(on_pty(json), expected.stdout);
}
