use crate::cli::{Cli, Command};
use crate::commands::spend::report::CachePolicy;
use crate::commands::{GatewayRequestOptions, ProfileSelection};
use clap::Parser;
use std::process::ExitCode;

pub async fn run() -> ExitCode {
    if let Err(error) = color_eyre::config::HookBuilder::default()
        .display_env_section(false)
        .install()
    {
        eprintln!("{error:?}");
        return ExitCode::from(1);
    }

    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let code = error.exit_code();
            if code != 0 && json_errors_requested(std::env::args().skip(1)) {
                let message = error.render().to_string().trim_end().to_string();
                crate::output::print_json_usage_error(code, message);
            } else {
                let _ = error.print();
            }
            return ExitCode::from(code as u8);
        }
    };

    crate::output::human::initialize(cli.plain || cli.json);
    let json_error_command =
        (cli.error_format == crate::cli::ErrorFormat::Json).then(|| cli.command.json_name());
    match dispatch(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let code = crate::error::exit_code(&error);
            // Doctor and gate have already written their failed report to stderr.
            if matches!(
                error.downcast_ref::<crate::error::AixError>(),
                Some(
                    crate::error::AixError::DoctorChecksFailed { .. }
                        | crate::error::AixError::GateChecksFailed { .. }
                )
            ) {
            } else if let Some(command) = json_error_command {
                crate::output::print_json_error(command, &error);
            } else {
                eprintln!("{error:?}");
            }
            ExitCode::from(code as u8)
        }
    }
}

async fn dispatch(cli: Cli) -> color_eyre::Result<()> {
    if let Command::Tool(raw) = &cli.command {
        let command = match raw.first().map(String::as_str) {
            Some("lease") => Some("lease"),
            Some("leases") => Some("leases"),
            _ => None,
        };
        if let Some(command) = command {
            return Err(crate::error::AixError::RemovedCommand { command }.into());
        }
    }
    if cli.json && !cli.command.supports_json() {
        return Err(crate::error::AixError::JsonUnsupportedCommand.into());
    }

    let json = cli.json;
    let explicit_global_profile = cli.profile;
    let global_profile = explicit_global_profile
        .clone()
        .or_else(|| std::env::var("AIX_PROFILE").ok());
    let non_interactive = cli.non_interactive;
    let timeout = cli.timeout;
    let config_path = cli.config;
    let selection_for = |profile: Option<String>, selection_is_non_interactive| ProfileSelection {
        profile: profile.or_else(|| global_profile.clone()),
        non_interactive: selection_is_non_interactive,
    };
    let request_options_for = |profile| GatewayRequestOptions {
        selection: selection_for(profile, non_interactive),
        timeout,
    };
    match cli.command {
        Command::Init {
            shell,
            capture_last,
        } => crate::commands::init::run(shell, capture_last),
        Command::Use {
            profile,
            clear,
            shell,
            format,
        } => crate::commands::use_profile::run(profile, clear, shell, format, config_path),
        Command::Current { format, explain } => crate::commands::current::run(
            config_path,
            explicit_global_profile,
            json,
            format,
            explain,
        ),
        Command::Segment { format } => crate::commands::segment::run(
            config_path,
            explicit_global_profile.as_deref(),
            json,
            format,
        ),
        Command::Capabilities { profile_name, all } => crate::commands::capabilities::run(
            selection_for(profile_name, true),
            config_path,
            json,
            all,
        ),
        Command::Profiles => crate::commands::profiles::run(config_path, json),
        Command::Policies => crate::commands::policies::list(config_path, json),
        Command::Policy { action } => match action {
            crate::cli::PolicyAction::Show { name } => {
                crate::commands::policies::show(config_path, json, &name)
            }
        },
        Command::Env { profile, format } => {
            crate::commands::env::run(selection_for(profile, non_interactive), config_path, format)
        }
        Command::Shell {
            profile,
            dry_run,
            extra_args,
        } => {
            if !extra_args.is_empty() {
                return Err(crate::error::AixError::ShellExtraArgs.into());
            }
            crate::commands::shell::run(
                selection_for(profile, non_interactive),
                config_path,
                dry_run,
            )
        }
        Command::Exec {
            profile,
            dry_run,
            args,
        } => crate::commands::exec::run(
            selection_for(profile, non_interactive),
            config_path,
            dry_run,
            args,
        ),
        Command::Config { action } => crate::commands::config::run(action, config_path),
        Command::Auth { action } => {
            crate::commands::auth::run(
                action,
                selection_for(None, non_interactive),
                config_path,
                json,
                timeout,
            )
            .await
        }
        Command::Spend {
            profile,
            all,
            history,
            record,
            forecast,
            compare,
            export,
            watch,
            interval,
            count,
            publish_segment,
            no_cache,
            max_age,
        } => {
            if all && explicit_global_profile.is_some() {
                return Err(crate::error::AixError::SpendAllProfileConflict.into());
            }

            use crate::commands::spend::Mode;

            let mode = if export.is_some() {
                if json {
                    // Clap propagates global flags after validating the subcommand.
                    return Err(crate::error::AixError::SpendExportJsonConflict.into());
                }
                Mode::Csv {
                    window_secs: history.unwrap_or(7 * 86_400),
                }
            } else if let Some(window_secs) = history {
                Mode::History { window_secs }
            } else if forecast {
                Mode::Forecast
            } else if compare {
                Mode::Compare
            } else if watch {
                Mode::Watch(crate::commands::spend::WatchOptions {
                    interval: interval.unwrap_or(std::time::Duration::from_secs(60)),
                    count,
                })
            } else {
                Mode::Current {
                    all,
                    record,
                    publish_segment,
                    policy: CachePolicy::from_flags(no_cache || publish_segment, max_age),
                }
            };
            crate::commands::spend::run(request_options_for(profile), config_path, json, mode).await
        }
        Command::Quota {
            profile,
            all,
            codex,
            claude_statusline,
            antigravity_statusline,
            watch,
            interval,
            count,
        } => {
            if codex {
                if explicit_global_profile.is_some() {
                    return Err(crate::error::AixError::QuotaCodexProfileConflict.into());
                }
                return crate::commands::quota::codex::run(timeout, json).await;
            }
            if antigravity_statusline {
                if explicit_global_profile.is_some() {
                    return Err(crate::error::AixError::AntigravityStatuslineProfileConflict.into());
                }
                return crate::commands::quota::run_antigravity_statusline(json);
            }
            if claude_statusline {
                if explicit_global_profile.is_some() {
                    return Err(crate::error::AixError::ClaudeStatuslineProfileConflict.into());
                }
                return crate::commands::quota::run_claude_statusline(json);
            }
            if all && explicit_global_profile.is_some() {
                return Err(crate::error::AixError::QuotaAllProfileConflict.into());
            }
            let watch = watch.then(|| crate::commands::quota::WatchOptions {
                interval: interval.unwrap_or(std::time::Duration::from_secs(60)),
                count,
            });
            crate::commands::quota::run(request_options_for(profile), all, config_path, json, watch)
                .await
        }
        Command::Status {
            profile,
            all,
            offline,
            compact,
            watch,
            watch_count,
            refresh,
            max_age,
        } => {
            // Clap handles conflicts on the subcommand, but a global flag
            // supplied before it is propagated after subcommand validation.
            if all && explicit_global_profile.is_some() {
                return Err(crate::error::AixError::StatusAllProfileConflict.into());
            }
            crate::commands::status::run(
                request_options_for(profile),
                crate::commands::status::DisplayOptions {
                    all,
                    compact,
                    watch,
                    watch_count,
                    error_format: cli.error_format,
                },
                config_path,
                json,
                if offline {
                    crate::commands::status::Probe::Offline
                } else {
                    crate::commands::status::Probe::Live(CachePolicy::from_flags(refresh, max_age))
                },
            )
            .await
        }
        Command::Gate { policy } => {
            crate::commands::gate::run(crate::commands::gate::GateOptions {
                selection: selection_for(None, true),
                explicit_profile: explicit_global_profile,
                timeout,
                config_path,
                policy,
                json,
            })
            .await
        }
        Command::Doctor {
            profile,
            tool,
            report,
            all,
        } => {
            if all {
                // Global flags before the subcommand are propagated after Clap's conflict check.
                if explicit_global_profile.is_some() {
                    return Err(crate::error::AixError::DoctorAllProfileConflict.into());
                }
                crate::commands::doctor::diagnose_all(config_path, json, timeout).await
            } else if report {
                crate::commands::doctor::support_report(
                    config_path,
                    selection_for(profile, true).profile.as_deref(),
                    json,
                )
            } else {
                crate::commands::doctor::run(request_options_for(profile), config_path, json, tool)
                    .await
            }
        }
        Command::Models {
            profile,
            filter,
            detailed,
            refresh,
            max_age,
        } => {
            let detail = detailed.then(|| CachePolicy::from_flags(refresh, max_age));
            crate::commands::models::run(
                request_options_for(profile),
                config_path,
                json,
                filter,
                detail,
            )
            .await
        }
        Command::Recommend { criteria, refresh } => {
            crate::commands::recommend::run(
                request_options_for(None),
                config_path,
                json,
                criteria,
                CachePolicy::from_flags(refresh, None),
            )
            .await
        }
        Command::Bench {
            models,
            suite,
            samples,
            execute: _,
            max_estimated_usd,
        } => {
            crate::commands::bench::run(
                request_options_for(None),
                config_path,
                json,
                models,
                suite,
                samples,
                max_estimated_usd,
            )
            .await
        }
        Command::Route {
            name,
            allow_fallback,
            emit,
            refresh,
        } => {
            crate::commands::route::run(crate::commands::route::RouteOptions {
                config_path,
                explicit_profile: explicit_global_profile,
                json,
                name,
                allow_fallback,
                emit,
                policy: CachePolicy::from_flags(refresh, None),
                timeout,
            })
            .await
        }
        Command::Usage {
            usage_profile,
            all_profiles,
            group_by,
            export,
            compare,
            date_range,
            model,
            protocol,
            tool,
            run_id,
        } => {
            if all_profiles && (usage_profile.is_some() || explicit_global_profile.is_some()) {
                return Err(crate::error::AixError::UsageProfileConflict.into());
            }
            if json && export.is_some() {
                return Err(crate::error::AixError::UsageExportConflict.into());
            }
            crate::commands::usage::run(crate::commands::usage::UsageOptions {
                request: request_options_for(usage_profile),
                config_path,
                all_profiles,
                group_by,
                export,
                compare,
                json,
                date_range,
                model_filter: model,
                protocol_filter: protocol,
                tool_filter: tool,
                run_filter: run_id,
            })
            .await
        }
        Command::Ask {
            model,
            system,
            files,
            raw,
            stream,
            interactive,
            session,
            continue_session,
            clear_session,
            stats,
            prompt,
        } => {
            crate::commands::ask::run(
                request_options_for(None),
                config_path,
                json,
                crate::commands::ask::Options {
                    model,
                    system,
                    files,
                    raw,
                    stream,
                    interactive,
                    session,
                    continue_session,
                    clear_session,
                    stats,
                    prompt,
                },
            )
            .await
        }
        Command::Cmd {
            model,
            shell,
            instruction,
        } => {
            crate::commands::shell_assistant::suggest(
                request_options_for(None),
                config_path,
                json,
                model,
                shell,
                instruction,
            )
            .await
        }
        Command::Fix(args) => {
            crate::commands::shell_assistant::diagnose(
                crate::commands::shell_assistant::Diagnostic::Fix,
                request_options_for(None),
                config_path,
                json,
                args,
            )
            .await
        }
        Command::Explain(args) => {
            crate::commands::shell_assistant::diagnose(
                crate::commands::shell_assistant::Diagnostic::Explain,
                request_options_for(None),
                config_path,
                json,
                args,
            )
            .await
        }
        Command::Prompt {
            name,
            list,
            model,
            files,
        } => {
            crate::commands::prompt::run(
                request_options_for(None),
                config_path,
                json,
                name,
                list,
                model,
                files,
            )
            .await
        }
        Command::Task {
            name,
            list,
            dry_run,
        } => {
            crate::commands::task::run(
                request_options_for(None),
                explicit_global_profile,
                config_path,
                json,
                name.filter(|_| !list),
                dry_run,
            )
            .await
        }
        Command::Run {
            policy,
            name,
            workflow,
            task_id,
            tags,
            duration,
            allow_models,
            dry_run,
            args,
        } => {
            crate::commands::run::run(crate::commands::run::RunOptions {
                selection: selection_for(None, non_interactive),
                timeout,
                explicit_profile: explicit_global_profile.clone(),
                config_path,
                metadata: crate::commands::run::RunMetadata {
                    name,
                    workflow,
                    task_id,
                    tags,
                },
                policy,
                duration,
                requested_models: allow_models,
                dry_run,
                args,
            })
            .await
        }
        Command::Runs { limit, action } => crate::commands::runs::run(action, limit, json),
        Command::Cache { action } => crate::commands::cache::run(action, config_path),
        Command::Upgrade {
            action,
            check,
            force,
        } => match action {
            Some(crate::cli::UpgradeAction::Set {
                channel,
                release,
                yes,
            }) => {
                crate::commands::upgrade::set_target(
                    channel,
                    release,
                    yes,
                    non_interactive,
                    timeout,
                )
                .await
            }
            None => crate::commands::upgrade::run(check, force, timeout).await,
        },
        Command::Tool(raw) => {
            let tool = raw[0].clone();
            let rest = &raw[1..];

            let sep = rest.iter().position(|arg| arg == "--");
            let (pre, tool_args) = match sep {
                Some(index) => (&rest[..index], rest[index + 1..].to_vec()),
                None => (rest, vec![]),
            };

            let dry_run = pre.iter().any(|arg| arg == "--dry-run");
            let profile = pre.iter().find(|arg| !arg.starts_with('-')).cloned();
            let tool_non_interactive = tool_non_interactive(non_interactive, pre);

            crate::commands::launch::run_named_tool(
                &tool,
                selection_for(profile, tool_non_interactive),
                config_path,
                dry_run,
                tool_args,
                timeout,
            )
            .await
        }
    }
}

/// Whether `--error-format json` appears before any `--` separator. Used only
/// when clap could not parse the command line.
fn json_errors_requested(args: impl IntoIterator<Item = String>) -> bool {
    let mut previous_was_flag = false;
    for arg in args {
        if arg == "--" {
            return false;
        }
        if arg == "--error-format=json" || (previous_was_flag && arg == "json") {
            return true;
        }
        previous_was_flag = arg == "--error-format";
    }
    false
}

fn tool_non_interactive(global_flag: bool, pre_separator_args: &[String]) -> bool {
    global_flag
        || pre_separator_args
            .iter()
            .any(|arg| arg == "--non-interactive")
}

#[cfg(test)]
mod tests {
    use super::{json_errors_requested, tool_non_interactive};

    #[test]
    fn json_error_format_is_detected_without_a_successful_parse() {
        let args = |list: &[&str]| list.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert!(json_errors_requested(args(&[
            "--error-format",
            "json",
            "x"
        ])));
        assert!(json_errors_requested(args(&["x", "--error-format=json"])));
        assert!(!json_errors_requested(args(&["--error-format", "text"])));
        assert!(!json_errors_requested(args(&[
            "exec",
            "--",
            "--error-format=json"
        ])));
        assert!(!json_errors_requested(args(&["json"])));
    }

    #[test]
    fn named_tool_selection_honors_non_interactive_before_separator() {
        let rest = [
            "--non-interactive".to_string(),
            "work".to_string(),
            "--".to_string(),
            "--non-interactive".to_string(),
        ];
        let separator = rest.iter().position(|arg| arg == "--").unwrap();

        assert!(tool_non_interactive(false, &rest[..separator]));
        assert!(!tool_non_interactive(false, &[]));
        assert!(tool_non_interactive(true, &[]));
    }
}
