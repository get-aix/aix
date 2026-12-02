use crate::cli::Shell;
use crate::commands::GatewayRequestOptions;
use crate::{error::AixError, inference};
use color_eyre::Result;
use serde_json::json;
use std::path::PathBuf;

const MAX_INPUT_BYTES: usize = 16 * 1024;
const MAX_SUGGESTION_BYTES: usize = 4 * 1024;

pub async fn suggest(
    options: GatewayRequestOptions,
    config_path: Option<PathBuf>,
    json: bool,
    model: Option<String>,
    shell: Shell,
    instruction: String,
) -> Result<()> {
    let instruction = bounded_input(&instruction)?;
    let shell = match shell {
        Shell::Sh => "POSIX sh",
        Shell::Bash => "Bash",
        Shell::Zsh => "Zsh",
        Shell::Fish => "Fish",
        Shell::Nu => "Nushell",
        Shell::Powershell => "PowerShell",
    };
    let messages = vec![
        json!({
            "role": "system",
            "content": format!(
                "Suggest one shell command for {shell}. Return a single line of plain command text; no Markdown, explanations, or prompts. Prefer the least destructive approach and do not invent credentials or machine-specific paths. If no suitable command can be suggested, return NO_COMMAND. This is a suggestion for manual review; no command is executed."
            )
        }),
        json!({ "role": "user", "content": instruction }),
    ];
    let cfg = inference::load_config(config_path.as_deref())?;
    let request = inference::prepare_request_options(&cfg, options)?;
    let mut result = inference::execute(&cfg, request, model.as_deref(), messages).await?;
    result.content = validate_suggestion(&result.content)?.to_owned();
    inference::print_result("cmd", json, result)
}

fn bounded_input(input: &str) -> Result<&str, AixError> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(AixError::ShellAssistantInput("input exceeds 16 KiB"));
    }
    let input = input.trim();
    if input.is_empty() {
        return Err(AixError::ShellAssistantInput(
            "provide a non-empty instruction",
        ));
    }
    Ok(input)
}

fn validate_suggestion(suggestion: &str) -> Result<&str, AixError> {
    let suggestion = suggestion.trim_matches([' ', '\n', '\r', '\t']);
    if suggestion == "NO_COMMAND"
        || suggestion.is_empty()
        || suggestion.len() > MAX_SUGGESTION_BYTES
        || suggestion.starts_with("```")
        || suggestion.chars().any(|ch| {
            ch.is_control()
                || (ch.is_whitespace() && ch != ' ')
                || matches!(ch, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
    {
        return Err(AixError::GatewayProtocolError(
            "gateway did not return a single plain-text command suggestion",
        ));
    }
    Ok(suggestion)
}
