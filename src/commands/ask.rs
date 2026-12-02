use crate::commands::GatewayRequestOptions;
use crate::inference;
use color_eyre::Result;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Instant;

pub(crate) struct Options {
    pub(crate) model: Option<String>,
    pub(crate) system: Option<String>,
    pub(crate) files: Vec<PathBuf>,
    pub(crate) raw: bool,
    pub(crate) stream: bool,
    pub(crate) interactive: bool,
    pub(crate) session: Option<String>,
    pub(crate) continue_session: Option<String>,
    pub(crate) clear_session: Option<String>,
    pub(crate) stats: bool,
    pub(crate) prompt: Option<String>,
}

pub async fn run(
    request_options: GatewayRequestOptions,
    config_path: Option<PathBuf>,
    json_output: bool,
    options: Options,
) -> Result<()> {
    if let Some(name) = options.clear_session {
        return inference::named_session::clear(&name, json_output);
    }
    let continuation = options.continue_session.is_some();
    let named = options.session.or(options.continue_session);
    if !options.interactive && named.is_none() {
        inference::validate_input_shape(
            options.prompt.is_some(),
            !options.files.is_empty(),
            std::io::stdin().is_terminal(),
        )?;
    }
    let cfg = inference::load_config(config_path.as_deref())?;
    let request_options = inference::prepare_request_options(&cfg, request_options)?;
    if options.interactive {
        return inference::session::execute(
            &cfg,
            request_options,
            options.model.as_deref(),
            options.system,
            options.prompt,
            options.stats,
        )
        .await;
    }
    if let Some(name) = named {
        let prompt = options
            .prompt
            .ok_or(crate::error::AixError::AskInputRequired)?;
        let started = Instant::now();
        let reply = inference::named_session::execute(
            &cfg,
            request_options,
            options.model.as_deref(),
            inference::named_session::Turn {
                name,
                continuation,
                system: options.system,
                prompt,
            },
        )
        .await?;
        if options.stats {
            reply.print_stats(started.elapsed())?;
        }
        return if options.raw {
            reply.write_text(false)
        } else {
            inference::print_result("ask", json_output, reply)
        };
    }
    let messages = inference::collect_messages(options.system, options.prompt, &options.files)?;
    let started = Instant::now();
    if options.stream {
        let result = inference::stream::execute(
            &cfg,
            request_options,
            options.model.as_deref(),
            messages,
            !options.raw,
            options.stats,
        )
        .await?;
        if options.stats {
            result.print_stats(started.elapsed())?;
        }
        return Ok(());
    }
    let result =
        inference::execute(&cfg, request_options, options.model.as_deref(), messages).await?;
    if options.stats {
        result.print_stats(started.elapsed())?;
    }
    if options.raw {
        result.write_text(false)
    } else {
        inference::print_result("ask", json_output, result)
    }
}
