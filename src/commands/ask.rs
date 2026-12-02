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
    pub(crate) stats: bool,
    pub(crate) prompt: Option<String>,
}

pub async fn run(
    request_options: GatewayRequestOptions,
    config_path: Option<PathBuf>,
    json_output: bool,
    options: Options,
) -> Result<()> {
    if !options.interactive {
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
