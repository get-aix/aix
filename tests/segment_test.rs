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
