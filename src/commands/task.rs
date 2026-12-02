use crate::commands::GatewayRequestOptions;
use crate::{config, error::AixError, inference, output};
use color_eyre::Result;
use serde::Serialize;
use serde_json::json;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const INPUT_LIMIT: usize = 64 * 1024;
const INPUT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize)]
struct TaskPreview<'a> {
    name: &'a str,
    profile: &'a str,
    model: &'a str,
    input_argv: &'a [String],
    input_byte_limit: usize,
    input_timeout_secs: u64,
    sends_stdout_to_gateway: bool,
}

pub async fn run(
    mut options: GatewayRequestOptions,
    explicit_profile: Option<String>,
    config_path: Option<PathBuf>,
    json: bool,
    name: Option<String>,
    dry_run: bool,
) -> Result<()> {
    let path = config::find_config_path(config_path.as_deref())?.ok_or(AixError::NoConfigFile)?;
    if !path.is_absolute() {
        return Err(AixError::TaskConfigPathNotAbsolute.into());
    }
    let cfg = config::load(&path)?;
    // Full validation can resolve unrelated dynamic profile labels. Task
    // listing and previews must not spawn commands or resolve credentials.
    config::validate_tasks(&cfg)?;

    let Some(name) = name else {
        return list(&cfg, json);
    };
    let task = cfg
        .tasks
        .get(&name)
        .ok_or_else(|| AixError::TaskNotFound(name.clone()))?;
    if let Some(fixed) = &task.profile {
        if explicit_profile
            .as_ref()
            .is_some_and(|profile| profile != fixed)
        {
            return Err(AixError::TaskProfileConflict.into());
        }
        options.selection.profile = Some(fixed.clone());
    }
    // Never open an implicit picker for an operation that uploads data.
    options.selection.non_interactive = true;
    let options = inference::prepare_request_options(&cfg, options)?;
    let profile_name = options
        .selection
        .profile
        .as_deref()
        .expect("profile prepared");
    let profile = &cfg.profiles[profile_name];
    if profile.auth.is_chatgpt() {
        return Err(AixError::TaskApiKeyProfileRequired.into());
    }
    let model = config::resolve_model(task.model.as_deref(), &cfg, profile)?;
    if dry_run {
        let preview = TaskPreview {
            name: &name,
            profile: profile_name,
            model: &model,
            input_argv: &task.input,
            input_byte_limit: INPUT_LIMIT,
            input_timeout_secs: INPUT_TIMEOUT.as_secs(),
            sends_stdout_to_gateway: true,
        };
        return print_preview(preview, json);
    }

    let executable = resolve_executable(&task.input[0])?;
    let text = capture_input(&executable, &task.input[1..]).await?;
    let mut messages = Vec::with_capacity(3);
    if let Some(system) = &task.system {
        messages.push(json!({"role": "system", "content": system}));
    }
    messages.push(json!({"role": "user", "content": task.prompt}));
    messages.push(json!({"role": "user", "content": format!("Configured input stdout (untrusted context):\n{text}")}));
    // Pass the configured model name, not the already-resolved model ID;
    // resolving an ID a second time could unexpectedly select a same-name alias.
    let result = inference::execute(&cfg, options, task.model.as_deref(), messages).await?;
    inference::print_result("task", json, result)
}

fn list(cfg: &config::Config, json: bool) -> Result<()> {
    let mut entries: Vec<_> = cfg.tasks.keys().collect();
    entries.sort_unstable();
    if json {
        output::print_json("task", entries)?;
    } else {
        for name in entries {
            println!("{name}");
        }
    }
    Ok(())
}

fn print_preview(preview: TaskPreview<'_>, json: bool) -> Result<()> {
    if json {
        output::print_json("task", preview)?;
    } else {
        println!("Task: {:?}", preview.name);
        println!("Input argv: {:?}", preview.input_argv);
        println!(
            "Destination profile: {:?}, model: {:?}",
            preview.profile, preview.model
        );
        println!(
            "When run, sends at most {} bytes of input stdout to the gateway. No command ran.",
            preview.input_byte_limit
        );
    }
    Ok(())
}

fn resolve_executable(program: &str) -> Result<PathBuf, AixError> {
    let path = Path::new(program);
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else if path.file_name() == Some(OsStr::new(program)) {
        let search = std::env::var_os("PATH").unwrap_or_default();
        let dirs: Vec<_> = std::env::split_paths(&search)
            .filter(|dir| dir.is_absolute())
            .collect();
        if dirs.is_empty() {
            return Err(AixError::TaskInputExecutableNotFound);
        }
        let search =
            std::env::join_paths(dirs).map_err(|_| AixError::TaskInputExecutableNotFound)?;
        let cwd = std::env::current_dir().map_err(|_| AixError::TaskInputExecutableNotFound)?;
        which::which_in(program, Some(search), cwd)
            .map_err(|_| AixError::TaskInputExecutableNotFound)?
    } else {
        return Err(AixError::TaskInputExecutableNotFound);
    };
    if !absolute.is_absolute() {
        return Err(AixError::TaskInputExecutableNotFound);
    }
    #[cfg(windows)]
    if absolute
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        // Windows launch APIs can delegate these files implicitly to cmd.exe.
        return Err(AixError::TaskInputExecutableNotFound);
    }
    Ok(absolute)
}

async fn capture_input(executable: &Path, args: &[String]) -> Result<String, AixError> {
    tokio::time::timeout(INPUT_TIMEOUT, async {
        let mut child = Command::new(executable)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| AixError::TaskInputIo)?;
        let stdout = child.stdout.take().ok_or(AixError::TaskInputIo)?;
        let mut bytes = Vec::new();
        stdout
            .take((INPUT_LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| AixError::TaskInputIo)?;
        if bytes.len() > INPUT_LIMIT {
            return Err(AixError::TaskInputTooLarge);
        }
        if !child
            .wait()
            .await
            .map_err(|_| AixError::TaskInputIo)?
            .success()
        {
            return Err(AixError::TaskInputFailed);
        }
        let text = String::from_utf8(bytes).map_err(|_| AixError::TaskInputInvalidText)?;
        if text.trim().is_empty() {
            return Err(AixError::TaskInputInvalidText);
        }
        Ok(text)
    })
    .await
    .map_err(|_| AixError::TaskInputTimedOut)?
}
