use crate::commands::env::resolve_profile;
use crate::commands::GatewayRequestOptions;
use crate::config;
use crate::error::AixError;
use crate::gateway::openai::OpenAiClient;
use crate::output;
use color_eyre::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

pub(crate) mod named_session;
pub(crate) mod session;
pub(crate) mod stream;

#[derive(Serialize)]
pub(crate) struct InferenceOutput {
    model: String,
    pub(crate) content: String,
    usage: Usage,
}

#[derive(Default, Deserialize, Serialize)]
struct Usage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    total_tokens: Option<u64>,
}

impl Usage {
    fn from_response(response: &Value) -> Self {
        response
            .get("usage")
            .cloned()
            .and_then(|usage| serde_json::from_value(usage).ok())
            .unwrap_or_default()
    }
}

pub(crate) fn load_config(config_path: Option<&Path>) -> Result<config::Config> {
    let path = config::find_config_path(config_path)?.ok_or(AixError::NoConfigFile)?;
    let cfg = config::load(&path)?;
    config::validate(&cfg)?;
    Ok(cfg)
}

pub(crate) fn prepare_request_options(
    cfg: &config::Config,
    mut options: GatewayRequestOptions,
) -> Result<GatewayRequestOptions> {
    let profile_name = resolve_profile(options.selection.clone(), cfg)?;
    if !cfg.profiles.contains_key(&profile_name) {
        return Err(AixError::ProfileNotFound {
            name: profile_name.clone(),
            available_hint: config::format_available_profiles(cfg),
        }
        .into());
    }
    options.selection.profile = Some(profile_name);
    Ok(options)
}

pub(crate) async fn execute(
    cfg: &config::Config,
    options: GatewayRequestOptions,
    requested_model: Option<&str>,
    messages: Vec<Value>,
) -> Result<InferenceOutput> {
    let (client, resolved_model) = prepare_call(cfg, options, requested_model)?;
    execute_prepared(&client, &resolved_model, &messages).await
}

async fn execute_prepared(
    client: &OpenAiClient,
    model: &str,
    messages: &[Value],
) -> Result<InferenceOutput> {
    let request = json!({ "model": model, "messages": messages });
    let response = client
        .chat_completions(&request)
        .await
        .map_err(|error| match error {
            AixError::GatewayError { status, .. } => AixError::GatewayRequestFailed { status },
            error => error,
        })?;

    Ok(InferenceOutput {
        model: model.to_owned(),
        content: assistant_content(&response)?,
        usage: Usage::from_response(&response),
    })
}

fn prepare_call(
    cfg: &config::Config,
    options: GatewayRequestOptions,
    requested_model: Option<&str>,
) -> Result<(OpenAiClient, String)> {
    let (client, model, _) = resolve_call(cfg, options, requested_model, false)?;
    Ok((client, model))
}

type Call = (OpenAiClient, String, Option<String>);

fn resolve_call(
    cfg: &config::Config,
    options: GatewayRequestOptions,
    requested_model: Option<&str>,
    bound_session: bool,
) -> Result<Call> {
    config::load_env_files(cfg)?;
    let GatewayRequestOptions { selection, timeout } = options;
    let profile_name = resolve_profile(selection, cfg)?;
    let profile = cfg
        .profiles
        .get(&profile_name)
        .ok_or_else(|| AixError::ProfileNotFound {
            name: profile_name.clone(),
            available_hint: config::format_available_profiles(cfg),
        })?;
    let resolved_model = config::resolve_model(requested_model, cfg, profile)?;
    let base_url = config::resolve_base_url(profile, &cfg.endpoint)?;
    let api_key = profile.resolve_api_key()?;

    let base_url = base_url.expose_secret();
    let api_key = api_key.expose_secret();
    let (client, binding) = if bound_session {
        (
            OpenAiClient::with_timeout_without_redirects(base_url, api_key, timeout),
            Some(session_binding(
                &profile_name,
                base_url,
                api_key,
                &resolved_model,
            )),
        )
    } else {
        (OpenAiClient::with_timeout(base_url, api_key, timeout), None)
    };
    Ok((client, resolved_model, binding))
}

fn session_binding(profile: &str, endpoint: &str, key: &str, model: &str) -> String {
    use sha2::{Digest, Sha256};

    let mut digest = Sha256::new();
    for field in [
        "aix-named-ask-v1",
        profile,
        endpoint.trim_end_matches('/'),
        key,
        model,
    ] {
        digest.update((field.len() as u64).to_be_bytes());
        digest.update(field.as_bytes());
    }
    format!("{:x}", digest.finalize())
}

impl InferenceOutput {
    pub(crate) fn write_text(&self, trailing_newline: bool) -> Result<()> {
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(self.content.as_bytes())?;
        if trailing_newline && !self.content.ends_with('\n') {
            stdout.write_all(b"\n")?;
        }
        Ok(())
    }

    pub(crate) fn print_stats(&self, elapsed: std::time::Duration) -> Result<()> {
        print_stats(&self.model, &self.usage, elapsed)
    }
}

fn print_stats(model: &str, usage: &Usage, elapsed: std::time::Duration) -> Result<()> {
    fn count(value: Option<u64>) -> String {
        value.map_or_else(|| "unavailable".into(), |value| value.to_string())
    }

    // Debug formatting escapes terminal control characters in arbitrary model IDs.
    let mut stderr = std::io::stderr().lock();
    writeln!(
        stderr,
        "aix ask: model={:?} duration_ms={} input_tokens={} output_tokens={} total_tokens={}",
        model,
        elapsed.as_millis(),
        count(usage.prompt_tokens),
        count(usage.completion_tokens),
        count(usage.total_tokens),
    )?;
    Ok(())
}

pub(crate) fn print_result(
    command: &str,
    json_output: bool,
    result: InferenceOutput,
) -> Result<()> {
    if json_output {
        output::print_json(command, result)?;
    } else {
        result.write_text(true)?;
    }
    Ok(())
}

pub(crate) fn collect_messages(
    system: Option<String>,
    prompt: Option<String>,
    files: &[PathBuf],
) -> Result<Vec<Value>, AixError> {
    let stdin = std::io::stdin();
    let stdin_is_terminal = stdin.is_terminal();
    validate_input_shape(prompt.is_some(), !files.is_empty(), stdin_is_terminal)?;

    let stdin_context = if stdin_is_terminal {
        None
    } else {
        let mut contents = String::new();
        stdin
            .lock()
            .read_to_string(&mut contents)
            .map_err(|source| AixError::AskStdinRead { source })?;
        (!contents.is_empty()).then_some(contents)
    };

    if prompt.is_none() && stdin_context.is_none() {
        return Err(AixError::AskInputRequired);
    }

    let mut messages = Vec::new();
    if let Some(system) = system {
        messages.push(json!({ "role": "system", "content": system }));
    }
    if let Some(prompt) = prompt {
        messages.push(json!({ "role": "user", "content": prompt }));
        if let Some(context) = stdin_context {
            messages.push(json!({
                "role": "user",
                "content": format!("Context from stdin:\n{context}")
            }));
        }
    } else if let Some(context) = stdin_context {
        messages.push(json!({ "role": "user", "content": context }));
    }
    for path in files {
        let contents = std::fs::read_to_string(path).map_err(|source| AixError::AskFileRead {
            path: path.clone(),
            source,
        })?;
        let name = path.display();
        messages.push(json!({
            "role": "user",
            "content": format!("--- Begin file: {name} ---\n{contents}\n--- End file: {name} ---")
        }));
    }

    Ok(messages)
}

pub(crate) fn validate_input_shape(
    has_prompt: bool,
    has_files: bool,
    stdin_is_terminal: bool,
) -> Result<(), AixError> {
    if !has_prompt && has_files {
        return Err(AixError::AskInstructionRequired);
    }
    if !has_prompt && stdin_is_terminal {
        return Err(AixError::AskInputRequired);
    }
    Ok(())
}

fn assistant_content(response: &Value) -> Result<String> {
    response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| {
            message
                .get("content")
                .and_then(Value::as_str)
                .filter(|content| !content.trim().is_empty())
                .or_else(|| {
                    message
                        .get("refusal")
                        .and_then(Value::as_str)
                        .filter(|refusal| !refusal.trim().is_empty())
                })
                .map(str::to_string)
        })
        .ok_or_else(|| {
            AixError::GatewayProtocolError("response contained no assistant text").into()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_instruction_on_terminal_fails_with_usage_guidance() {
        assert!(matches!(
            validate_input_shape(false, false, true),
            Err(AixError::AskInputRequired)
        ));
    }

    #[test]
    fn files_without_instruction_require_one_even_if_stdin_is_piped() {
        assert!(matches!(
            validate_input_shape(false, true, false),
            Err(AixError::AskInstructionRequired)
        ));
    }
}
