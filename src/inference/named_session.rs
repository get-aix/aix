use crate::commands::GatewayRequestOptions;
use crate::config;
use crate::error::AixError;
use color_eyre::Result;

#[cfg(unix)]
mod store;

pub(crate) struct Turn {
    pub(crate) name: String,
    pub(crate) continuation: bool,
    pub(crate) system: Option<String>,
    pub(crate) prompt: String,
}

#[cfg(unix)]
pub(crate) async fn execute(
    cfg: &config::Config,
    options: GatewayRequestOptions,
    requested_model: Option<&str>,
    turn: Turn,
) -> Result<super::InferenceOutput> {
    use serde_json::json;

    let Turn {
        name,
        continuation,
        system,
        prompt,
    } = turn;
    if prompt.trim().is_empty() {
        return Err(AixError::AskNamedSession("provide a non-empty instruction").into());
    }
    let store = store::Store::open(&name, !continuation)?
        .ok_or(AixError::AskNamedSession("session not found"))?;
    let previous = if continuation {
        Some(store.load()?)
    } else {
        store.require_available()?;
        None
    };

    let (client, model, binding) = super::resolve_call(cfg, options, requested_model, true)?;
    let binding = binding.expect("requested named-session binding");
    let mut entry = match previous {
        Some(entry) if entry.binding == binding => entry,
        Some(_) => {
            return Err(AixError::AskNamedSession(
                "profile, endpoint, credential or model changed; no history was sent",
            )
            .into());
        }
        None => store::Record::new(binding, system),
    };
    entry
        .messages
        .push(json!({ "role": "user", "content": prompt }));
    entry.check_request_limits()?;
    let reply = super::execute_prepared(&client, &model, &entry.messages).await?;
    entry
        .messages
        .push(json!({ "role": "assistant", "content": &reply.content }));
    store.save(entry)?;
    Ok(reply)
}

#[cfg(unix)]
pub(crate) fn clear(name: &str, json: bool) -> Result<()> {
    let removed = match store::Store::open(name, false)? {
        Some(store) => store.clear()?,
        None => false,
    };
    if json {
        crate::output::print_json("ask", serde_json::json!({ "session_cleared": removed }))?;
    } else if removed {
        println!("Saved conversation cleared.");
    } else {
        println!("No saved conversation found.");
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) async fn execute(
    _: &config::Config,
    _: GatewayRequestOptions,
    _: Option<&str>,
    turn: Turn,
) -> Result<super::InferenceOutput> {
    let Turn {
        name,
        continuation,
        system,
        prompt,
    } = turn;
    drop((name, continuation, system, prompt));
    Err(unsupported().into())
}

#[cfg(not(unix))]
pub(crate) fn clear(_: &str, _: bool) -> Result<()> {
    Err(unsupported().into())
}

#[cfg(not(unix))]
fn unsupported() -> AixError {
    AixError::AskNamedSession(
        "saved sessions require Unix owner-only file permissions; use --interactive instead",
    )
}
