use super::{execute_prepared, prepare_call};
use crate::commands::GatewayRequestOptions;
use crate::config;
use crate::error::AixError;
use color_eyre::Result;
use serde_json::{json, Value};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::time::Instant;

const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_CONTEXT_BYTES: usize = 1024 * 1024;
const MAX_TURNS: usize = 64;

pub(crate) async fn execute(
    cfg: &config::Config,
    options: GatewayRequestOptions,
    requested_model: Option<&str>,
    system: Option<String>,
    mut first_prompt: Option<String>,
    stats: bool,
) -> Result<()> {
    let tty = std::io::stdin().is_terminal();
    let mut history: Vec<Value> = Vec::new();
    let mut context_bytes = 0;
    if let Some(system) = system {
        context_bytes = system.len();
        if context_bytes > MAX_CONTEXT_BYTES {
            return Err(AixError::AskSessionLimit.into());
        }
        history.push(json!({ "role": "system", "content": system }));
    }

    let mut connection = None;
    let mut options = Some(options);
    let mut turns = 0;
    loop {
        let prompt = match first_prompt.take() {
            Some(prompt) => prompt,
            None => {
                if tty {
                    let mut stderr = std::io::stderr().lock();
                    write!(stderr, "aix> ")?;
                    stderr.flush()?;
                }
                let Some(line) = read_line(&mut std::io::stdin().lock())? else {
                    return Ok(());
                };
                line
            }
        };
        if prompt.trim().is_empty() {
            continue;
        }
        if turns == MAX_TURNS
            || prompt.len() > MAX_LINE_BYTES
            || context_bytes.saturating_add(prompt.len()) > MAX_CONTEXT_BYTES
        {
            return Err(AixError::AskSessionLimit.into());
        }
        context_bytes += prompt.len();
        history.push(json!({ "role": "user", "content": prompt }));

        if let Some(options) = options.take() {
            connection = Some(prepare_call(cfg, options, requested_model)?);
        }
        let (client, model) = connection.as_ref().expect("initialized for the first turn");
        let started = Instant::now();
        let reply = execute_prepared(client, model, &history).await?;
        reply.write_text(true)?;
        if stats {
            reply.print_stats(started.elapsed())?;
        }

        turns += 1;
        context_bytes = context_bytes.saturating_add(reply.content.len());
        if context_bytes <= MAX_CONTEXT_BYTES && turns < MAX_TURNS {
            history.push(json!({ "role": "assistant", "content": reply.content }));
        } else {
            // No later turn will use this history. Drop it immediately.
            history.clear();
        }
    }
}

fn read_line(reader: &mut impl BufRead) -> Result<Option<String>> {
    let mut line = Vec::new();
    reader
        .take((MAX_LINE_BYTES + 2) as u64)
        .read_until(b'\n', &mut line)
        .map_err(|source| AixError::AskStdinRead { source })?;
    if line.is_empty() {
        return Ok(None);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
    }
    if line.len() > MAX_LINE_BYTES {
        return Err(AixError::AskSessionLimit.into());
    }
    String::from_utf8(line)
        .map(Some)
        .map_err(|_| AixError::AskSessionEncoding.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_input_handles_crlf_eof_and_line_limit() {
        let mut input = &b"first\r\nsecond\nlast"[..];
        assert_eq!(read_line(&mut input).unwrap().as_deref(), Some("first"));
        assert_eq!(read_line(&mut input).unwrap().as_deref(), Some("second"));
        assert_eq!(read_line(&mut input).unwrap().as_deref(), Some("last"));
        assert!(read_line(&mut input).unwrap().is_none());

        let oversized = vec![b'x'; MAX_LINE_BYTES + 1];
        assert!(read_line(&mut oversized.as_slice()).is_err());
    }
}
