mod grouped;
mod local;
mod range;

use crate::cli::{UsageExport, UsageGroupBy, UsageRangeArgs};
use crate::commands::env::resolve_profile;
use crate::commands::GatewayRequestOptions;
use crate::config;
use crate::error::AixError;
use crate::output;
use crate::usage_store::{UsageEventFilter, UsageStore};
use chrono::Local;
use color_eyre::Result;
use std::path::PathBuf;

pub struct UsageOptions {
    pub request: GatewayRequestOptions,
    pub config_path: Option<PathBuf>,
    pub json: bool,
    pub all_profiles: bool,
    pub group_by: Option<UsageGroupBy>,
    pub export: Option<UsageExport>,
    pub date_range: UsageRangeArgs,
    pub model_filter: Option<String>,
    pub protocol_filter: Option<String>,
    pub tool_filter: Option<String>,
    pub run_filter: Option<String>,
}

pub async fn run(command: UsageOptions) -> Result<()> {
    let UsageOptions {
        request,
        config_path,
        json,
        all_profiles,
        group_by,
        export,
        date_range,
        model_filter,
        protocol_filter,
        tool_filter,
        run_filter,
    } = command;
    let GatewayRequestOptions { selection, .. } = request;
    let range = range::UsageRange::from_args(&date_range, Local::now().date_naive())?;
    let (profile_name, is_chatgpt) = if all_profiles {
        (None, false)
    } else {
        let path =
            config::find_config_path(config_path.as_deref())?.ok_or(AixError::NoConfigFile)?;
        let cfg = config::load(&path)?;
        config::validate(&cfg)?;
        config::load_env_files(&cfg)?;

        let profile_name = resolve_profile(selection, &cfg)?;
        let profile = cfg
            .profiles
            .get(&profile_name)
            .ok_or_else(|| AixError::ProfileNotFound {
                name: profile_name.clone(),
                available_hint: config::format_available_profiles(&cfg),
            })?;
        (
            Some(profile_name),
            profile.auth.local_usage_cost_is_not_applicable(),
        )
    };

    let (start_unix_ms, end_unix_ms) = range.local_unix_millis_bounds()?;
    let filter = UsageEventFilter {
        start_unix_ms,
        end_unix_ms,
        profile: profile_name.clone(),
        logical_tool_name: tool_filter,
        model: model_filter.clone(),
        protocol: protocol_filter,
        run_id: run_filter,
    };
    let (events, storage_unavailable, scan_incomplete) =
        match UsageStore::from_environment().and_then(|store| store.scan_events(&filter)) {
            Ok(scan) => (scan.events, false, scan.incomplete),
            Err(_) => (Vec::new(), true, false),
        };
    let local_report = local::LocalUsageReport::from_events(
        events,
        local::LocalUsageContext {
            start_date: range.start,
            end_date: range.end,
            profile: profile_name,
            is_chatgpt,
            group_by,
            storage_unavailable,
            scan_incomplete,
            model_filter,
        },
    );

    if matches!(export, Some(UsageExport::Csv)) {
        local_report.print_csv()?;
    } else if json {
        output::print_json("usage", local_report)?;
    } else {
        local_report.print_human();
    }
    Ok(())
}
