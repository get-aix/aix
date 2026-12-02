use super::{prepare_call, print_stats, Usage};
use crate::commands::GatewayRequestOptions;
use crate::config;
use crate::error::AixError;
use crate::usage_observer::sse::{SseDecoder, SseFrame};
use color_eyre::Result;
use serde_json::{json, Value};
use std::io::Write;
use std::time::Duration;

pub(crate) struct StreamResult {
    model: String,
    usage: Usage,
}

impl StreamResult {
    pub(crate) fn print_stats(&self, elapsed: Duration) -> Result<()> {
        print_stats(&self.model, &self.usage, elapsed)
    }
}

pub(crate) async fn execute(
    cfg: &config::Config,
    options: GatewayRequestOptions,
    requested_model: Option<&str>,
    messages: Vec<Value>,
    trailing_newline: bool,
    stats: bool,
) -> Result<StreamResult> {
    let (client, model) = prepare_call(cfg, options, requested_model)?;
    let mut request = json!({ "model": model, "messages": messages, "stream": true });
    if stats {
        request["stream_options"] = json!({ "include_usage": true });
    }

    let mut response = client.chat_completions_stream(&request).await?;
    let mut writer = std::io::stdout().lock();
    let mut decoder = SseDecoder::default();
    let mut state = Reply::default();
    loop {
        let chunk = response
            .chunk()
            .await
            .map_err(|error| AixError::HttpError(error.without_url()))?;
        let mut result = Ok(());
        let mut receive = |frame| {
            if result.is_ok() && !state.done {
                result = state.receive(&mut writer, frame);
            }
        };
        match &chunk {
            Some(data) => decoder.push(data, &mut receive),
            None => decoder.finish(&mut receive),
        }
        result?;
        if decoder.discarded() {
            return Err(AixError::GatewayProtocolError(
                "an event in the stream exceeded its size limit",
            )
            .into());
        }
        if state.done || chunk.is_none() {
            break;
        }
    }

    if !(state.done || state.finish_reason) {
        return Err(AixError::GatewayProtocolError("event stream ended before completion").into());
    }
    if !state.wrote_text {
        return Err(
            AixError::GatewayProtocolError("event stream did not contain assistant text").into(),
        );
    }
    if trailing_newline && !state.ends_with_newline {
        writer.write_all(b"\n")?;
        writer.flush()?;
    }
    Ok(StreamResult {
        model,
        usage: state.usage,
    })
}

#[derive(Default)]
struct Reply {
    usage: Usage,
    done: bool,
    finish_reason: bool,
    wrote_text: bool,
    ends_with_newline: bool,
}

impl Reply {
    fn receive(&mut self, writer: &mut impl Write, frame: SseFrame) -> Result<()> {
        if frame.event.as_deref() == Some("error") {
            return Err(AixError::GatewayProtocolError("gateway sent a streaming error").into());
        }
        if frame.data == b"[DONE]" {
            self.done = true;
            return Ok(());
        }
        let response: Value = serde_json::from_slice(&frame.data)
            .map_err(|_| AixError::GatewayProtocolError("invalid JSON in event stream"))?;
        if response.get("error").is_some_and(|error| !error.is_null()) {
            return Err(AixError::GatewayProtocolError("gateway sent a streaming error").into());
        }
        if response.get("usage").is_some_and(Value::is_object) {
            self.usage = Usage::from_response(&response);
        }

        if let Some(choices) = response.get("choices").and_then(Value::as_array) {
            if let Some(choice) = choices.iter().enumerate().find_map(|(position, choice)| {
                (choice.get("index").and_then(Value::as_u64) == Some(0)
                    || (position == 0 && choice.get("index").is_none()))
                .then_some(choice)
            }) {
                self.finish_reason |= choice["finish_reason"].is_string();
                let delta = &choice["delta"];
                if let Some(text) = delta["content"]
                    .as_str()
                    .or_else(|| delta["refusal"].as_str())
                    .filter(|text| !text.is_empty())
                {
                    writer.write_all(text.as_bytes())?;
                    writer.flush()?;
                    self.wrote_text = true;
                    self.ends_with_newline = text.ends_with('\n');
                }
            }
        }
        Ok(())
    }
}
