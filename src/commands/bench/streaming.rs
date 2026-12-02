use super::{Outcome, Price, Sample, MAX_COMPLETION_TOKENS};
use crate::gateway::OpenAiClient;
use crate::usage_observer::sse::{SseDecoder, SseFrame};
use serde::Serialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

#[derive(Default, Serialize)]
pub(super) struct Metrics {
    pub(super) time_to_first_text_ms: Option<u64>,
    pub(super) reported_output_tokens_per_second: Option<f64>,
}

impl Metrics {
    pub(super) fn description(&self) -> String {
        let first = self
            .time_to_first_text_ms
            .map_or_else(|| "TTFT unavailable".into(), |ms| format!("TTFT {ms}ms"));
        let rate = self.reported_output_tokens_per_second.map_or_else(
            || "throughput unavailable".into(),
            |rate| format!("{rate:.2} reported output tokens/s (end-to-end)"),
        );
        format!("{first} · {rate}")
    }
}

pub(super) async fn probe(client: &OpenAiClient, model: &str, price: Price) -> Sample {
    let request = json!({
        "model": model,
        "max_completion_tokens": MAX_COMPLETION_TOKENS,
        "messages": [{"role": "user", "content": "Count from 1 to 12, separated by commas. Output only the numbers."}],
        "stream": true,
        "stream_options": {"include_usage": true},
    });

    let started = Instant::now();
    let mut sample = Sample {
        model: model.to_owned(),
        outcome: Outcome::StreamUnavailable,
        elapsed_ms: 0,
        reported_input_tokens: None,
        reported_output_tokens: None,
        estimated_cost_from_reported_tokens_usd: None,
        streaming: Some(Metrics::default()),
    };
    let Ok(mut response) = client.chat_completions_stream(&request).await else {
        sample.elapsed_ms = millis(started.elapsed());
        return sample;
    };

    let observed = observe(&mut response, started).await;
    let elapsed = started.elapsed();
    sample.elapsed_ms = millis(elapsed);
    let Some(observed) = observed else {
        sample.outcome = Outcome::StreamIncomplete;
        return sample;
    };
    sample.outcome = if observed.first_text.is_some() {
        Outcome::Pass
    } else {
        Outcome::AnswerMismatch
    };
    sample.reported_input_tokens = observed.input_tokens;
    sample.reported_output_tokens = observed.output_tokens;
    sample.estimated_cost_from_reported_tokens_usd = observed
        .input_tokens
        .zip(observed.output_tokens)
        .and_then(|(input, output)| price.cost(input, output));
    // Provider counts can include reasoning or other output not visible in
    // text deltas. Report an end-to-end rate, not a pure decoding speed.
    let rate = observed
        .first_text
        .zip(observed.output_tokens)
        .map(|(_, tokens)| tokens as f64 / elapsed.as_secs_f64())
        .filter(|rate| rate.is_finite());
    sample.streaming = Some(Metrics {
        time_to_first_text_ms: observed.first_text.map(millis),
        reported_output_tokens_per_second: rate,
    });
    sample
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[derive(Default)]
struct Observation {
    first_text: Option<Duration>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    done: bool,
    finish_reason: bool,
    invalid: bool,
}

impl Observation {
    fn receive(&mut self, frame: SseFrame, started: Instant) {
        if self.done || self.invalid {
            return;
        }
        if frame.event.as_deref() == Some("error") {
            self.invalid = true;
            return;
        }
        if frame.data == b"[DONE]" {
            self.done = true;
            return;
        }
        let Ok(value) = serde_json::from_slice::<Value>(&frame.data) else {
            self.invalid = true;
            return;
        };
        if value.get("error").is_some_and(|error| !error.is_null()) {
            self.invalid = true;
            return;
        }
        if value.get("usage").is_some_and(Value::is_object) {
            self.input_tokens = value
                .pointer("/usage/prompt_tokens")
                .and_then(Value::as_u64);
            self.output_tokens = value
                .pointer("/usage/completion_tokens")
                .and_then(Value::as_u64);
        }
        if let Some(choice) = value
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| {
                choices.iter().enumerate().find_map(|(position, choice)| {
                    (choice.get("index").and_then(Value::as_u64) == Some(0)
                        || (position == 0 && choice.get("index").is_none()))
                    .then_some(choice)
                })
            })
        {
            self.finish_reason |= choice["finish_reason"].is_string();
            if choice
                .pointer("/delta/content")
                .and_then(Value::as_str)
                .is_some_and(|text| !text.is_empty())
            {
                self.first_text.get_or_insert_with(|| started.elapsed());
            }
        }
    }
}

async fn observe(response: &mut reqwest::Response, started: Instant) -> Option<Observation> {
    let mut decoder = SseDecoder::default();
    let mut observation = Observation::default();
    loop {
        let chunk = response.chunk().await.ok()?;
        let mut receive = |frame| observation.receive(frame, started);
        match &chunk {
            Some(data) => decoder.push(data, &mut receive),
            None => decoder.finish(&mut receive),
        }
        if decoder.discarded() || observation.invalid {
            return None;
        }
        if observation.done || chunk.is_none() {
            break;
        }
    }
    (observation.done || observation.finish_reason).then_some(observation)
}
