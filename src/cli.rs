use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "aix",
    version,
    about = "profile-aware AI gateway client and tool launcher"
)]
pub struct Cli {
    /// Profile to use (overrides AIX_PROFILE env var)
    #[arg(long, short, global = true)]
    pub profile: Option<String>,

    /// Do not open an interactive profile picker
    #[arg(long, global = true)]
    pub non_interactive: bool,

    /// Maximum duration for each aix-owned HTTP request (for example, 750ms or 5s)
    #[arg(long, global = true, value_name = "DURATION", default_value = "30s", value_parser = parse_duration)]
    pub timeout: Duration,

    /// Path to config file (overrides AIX_CONFIG env var)
    #[arg(long, global = true, env = "AIX_CONFIG")]
    pub config: Option<PathBuf>,

    /// Emit a stable JSON envelope when supported by the command
    #[arg(long, global = true)]
    pub json: bool,

    /// Keep the original human-readable text instead of rich terminal output
    #[arg(long, global = true)]
    pub plain: bool,

    /// Report a failed command on stderr as text or as one JSON object
    #[arg(
        long,
        global = true,
        value_enum,
        value_name = "FORMAT",
        default_value = "text"
    )]
    pub error_format: ErrorFormat,

    #[command(subcommand)]
    pub command: Command,
}

/// Cache age limit in whole seconds: `0`, a bare number of seconds, or a
/// number with `s`, `m`, `h`, or `d`.
fn parse_max_age(value: &str) -> Result<u64, String> {
    let invalid = || "expected a cache age such as 0, 60s, 5m, 1h, or 1d".to_string();
    let (number, multiplier) = match value.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        None => (value, 1),
        Some((index, _)) => {
            let multiplier = match &value[index..] {
                "s" => 1,
                "m" => 60,
                "h" => 60 * 60,
                "d" => 24 * 60 * 60,
                _ => return Err(invalid()),
            };
            (&value[..index], multiplier)
        }
    };
    number
        .parse::<u64>()
        .ok()
        .and_then(|amount| amount.checked_mul(multiplier))
        .ok_or_else(invalid)
}

fn parse_duration(value: &str) -> Result<Duration, String> {
    let (number, unit) = if let Some(number) = value.strip_suffix("ms") {
        (number, "ms")
    } else if let Some(number) = value.strip_suffix('s') {
        (number, "s")
    } else if let Some(number) = value.strip_suffix('m') {
        (number, "m")
    } else {
        return Err("expected a duration such as 750ms, 5s, or 2m".to_string());
    };
    let amount = number
        .parse::<u64>()
        .map_err(|_| "duration must be a positive whole number with ms, s, or m".to_string())?;
    if amount == 0 {
        return Err("duration must be greater than zero".to_string());
    }

    match unit {
        "ms" => Ok(Duration::from_millis(amount)),
        "s" => Ok(Duration::from_secs(amount)),
        "m" => amount
            .checked_mul(60)
            .map(Duration::from_secs)
            .ok_or_else(|| "duration is too large".to_string()),
        _ => unreachable!("unit is selected above"),
    }
}

fn parse_spend_history_window(value: &str) -> Result<u64, String> {
    use crate::duration::{parse_litellm_duration, LiteLlmDuration};
    match parse_litellm_duration(value) {
        Some(LiteLlmDuration::FixedSeconds(seconds))
            if seconds <= crate::cache::spend_history::MAX_AGE_SECONDS =>
        {
            Ok(seconds)
        }
        _ => Err("expected a positive history window of at most 90d, such as 12h or 7d".into()),
    }
}

fn parse_status_watch_interval(value: &str) -> Result<Duration, String> {
    let interval = parse_duration(value)?;
    if !(Duration::from_secs(1)..=Duration::from_secs(86_400)).contains(&interval) {
        return Err("expected a watch interval between 1s and 1440m".into());
    }
    Ok(interval)
}

fn parse_spend_watch_interval(value: &str) -> Result<Duration, String> {
    let duration = parse_duration(value)?;
    if !(Duration::from_secs(10)..=Duration::from_secs(3600)).contains(&duration) {
        return Err("spend watch interval must be between 10s and 60m".into());
    }
    Ok(duration)
}

fn parse_quota_interval(value: &str) -> Result<Duration, String> {
    let duration = parse_duration(value)?;
    if !(Duration::from_secs(10)..=Duration::from_secs(3600)).contains(&duration) {
        return Err("quota watch interval must be between 10s and 60m".into());
    }
    Ok(duration)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ErrorFormat {
    Text,
    Json,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum SpendExportFormat {
    Csv,
}

#[derive(Subcommand)]
pub enum Command {
    /// Print shell code that installs the aix shell wrapper
    Init {
        /// Shell to generate integration code for
        shell: Shell,
        /// Add the opt-in Bash aix-track wrapper for session-only diagnostics
        #[arg(long)]
        capture_last: bool,
    },
    /// Select or clear the active shell profile
    Use {
        /// Profile name to select
        #[arg(required_unless_present = "clear", conflicts_with = "clear")]
        profile: Option<String>,
        /// Unset AIX_PROFILE in the current shell
        #[arg(long)]
        clear: bool,
        /// Shell syntax for the assignment (defaults to sh)
        #[arg(long, value_enum, conflicts_with = "format")]
        shell: Option<Shell>,
        /// Output encoding instead of shell assignment syntax
        #[arg(long, value_enum, conflicts_with = "shell")]
        format: Option<UseFormat>,
    },
    /// Show the effective profile without opening the interactive picker
    Current {
        /// Output format; `short` is the same one-line output as the default
        #[arg(long, value_enum, conflicts_with = "explain")]
        format: Option<CurrentFormat>,
        /// Show why the effective profile was selected
        #[arg(long)]
        explain: bool,
    },
    /// Print a prompt segment without network access or secret resolution
    Segment {
        /// Segment output format
        #[arg(long, value_enum, default_value_t = SegmentFormat::Compact)]
        format: SegmentFormat,
    },
    /// Show configured and runtime-dependent capabilities without contacting gateways
    Capabilities {
        /// Profile to inspect (overrides the global --profile flag)
        profile_name: Option<String>,
        /// Show capabilities across all configured profiles
        #[arg(long, conflicts_with = "profile_name")]
        all: bool,
    },
    /// List available profiles
    Profiles,
    /// List configured run policies
    Policies,
    /// Inspect a configured run policy
    Policy {
        #[command(subcommand)]
        action: PolicyAction,
    },
    /// Print environment variables for the selected profile
    Env {
        /// Profile name (positional; overrides the global --profile flag)
        profile: Option<String>,
        /// Output format
        #[arg(long, value_enum, default_value = "sh")]
        format: EnvFormat,
    },
    /// Launch a shell with profile environment set
    Shell {
        /// Profile name (positional; overrides the global --profile flag)
        profile: Option<String>,
        /// Print the shell command and variable names that would be set, without running
        #[arg(long)]
        dry_run: bool,
        /// Arguments after -- are not accepted; use `aix exec` to run a command directly
        #[arg(last = true, hide = true)]
        extra_args: Vec<String>,
    },
    /// Execute a command with profile environment set
    Exec {
        /// Profile name (positional; overrides the global --profile flag)
        profile: Option<String>,
        /// Print the command and variable names that would be set, without running
        #[arg(long)]
        dry_run: bool,
        /// Command and arguments to run (after --)
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Manage configuration
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Manage ChatGPT authentication for a profile
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },
    /// Show current key spend and budget information from the gateway
    Spend {
        /// Profile name (positional; overrides the global --profile flag)
        #[arg(id = "spend_profile", value_name = "PROFILE")]
        profile: Option<String>,
        /// Show key-scoped spend across configured API-key profiles without summing budgets
        #[arg(long, conflicts_with_all = ["spend_profile", "profile", "history", "record", "forecast", "compare", "export", "watch", "publish_segment"])]
        all: bool,
        /// Show locally observed key-spend snapshots within a window (for example 7d)
        #[arg(long, value_name = "DURATION", value_parser = parse_spend_history_window, conflicts_with_all = ["no_cache", "max_age"])]
        history: Option<u64>,
        /// Record the key-spend snapshot if the response is live (use --refresh to force a fetch)
        #[arg(long, conflicts_with = "history")]
        record: bool,
        /// Estimate key spend at the gateway's next reset from locally recorded observations
        #[arg(long, conflicts_with_all = ["history", "record", "no_cache", "max_age"])]
        forecast: bool,
        /// Compare the endpoints of the latest continuous recorded key-budget series
        #[arg(long, conflicts_with_all = ["history", "record", "forecast", "export", "no_cache", "max_age"])]
        compare: bool,
        /// Export local snapshots on stdout (defaults to the most recent 7d)
        #[arg(long, value_enum, conflicts_with_all = ["record", "forecast", "compare", "no_cache", "max_age", "json"])]
        export: Option<SpendExportFormat>,
        /// Repeat the live budget report until interrupted; never record history
        #[arg(long, conflicts_with_all = ["history", "forecast", "compare", "export", "record", "no_cache", "max_age"])]
        watch: bool,
        /// Pause between completed lookups (10s to 60m, defaults to 60s)
        #[arg(long, requires = "watch", value_parser = parse_spend_watch_interval, value_name = "DURATION")]
        interval: Option<Duration>,
        /// Stop after this many snapshots when watching
        #[arg(long, requires = "watch", value_name = "N")]
        count: Option<std::num::NonZeroU32>,
        /// Publish an expiring local key-budget snapshot for the shell prompt
        #[arg(long, conflicts_with_all = ["history", "forecast", "compare", "export", "max_age", "watch"])]
        publish_segment: bool,
        /// Always fetch fresh data, bypassing the cache (result is still cached)
        #[arg(long, visible_alias = "refresh", conflicts_with = "max_age")]
        no_cache: bool,
        /// Use cached budget data only if younger than this (for example 60s, 5m, 1h; 0 always refreshes)
        #[arg(long, value_name = "DURATION", value_parser = parse_max_age)]
        max_age: Option<u64>,
    },
    /// Show reported key rate limits and subscription quota availability
    Quota {
        /// Profile name (positional; overrides the global --profile flag)
        #[arg(id = "quota_profile", value_name = "PROFILE")]
        profile: Option<String>,
        /// Query all configured profiles
        #[arg(long, conflicts_with = "quota_profile")]
        all: bool,
        /// Read ChatGPT quota from the existing local Codex login (not an AIX profile)
        #[arg(long, conflicts_with_all = ["quota_profile", "all"])]
        codex: bool,
        /// Read the last Claude Code status-line snapshot from piped stdin (no network)
        #[arg(long, conflicts_with_all = ["quota_profile", "all", "codex"])]
        claude_statusline: bool,
        /// Read the last Google Antigravity CLI status-line snapshot from piped stdin (no network)
        #[arg(long, conflicts_with_all = ["quota_profile", "all", "claude_statusline", "codex"])]
        antigravity_statusline: bool,
        /// Repeat the read-only report until interrupted
        #[arg(long, conflicts_with_all = ["codex", "claude_statusline", "antigravity_statusline"])]
        watch: bool,
        /// Pause between completed lookups (10s to 60m, defaults to 60s)
        #[arg(long, requires = "watch", value_parser = parse_quota_interval, value_name = "DURATION")]
        interval: Option<Duration>,
        /// Stop after this many snapshots when watching
        #[arg(long, requires = "watch", value_name = "N")]
        count: Option<std::num::NonZeroU32>,
    },
    /// Show profile, gateway connectivity, and budget status
    Status {
        /// Profile name (positional; overrides the global --profile flag)
        #[arg(id = "status_profile", value_name = "PROFILE")]
        profile: Option<String>,
        /// Show gateway and budget status across all configured profiles
        #[arg(long, conflicts_with_all = ["status_profile", "profile"])]
        all: bool,
        /// Read local cached spend without checking connectivity
        #[arg(long, conflicts_with_all = ["refresh", "max_age"])]
        offline: bool,
        /// Render one line per profile without printing key metadata
        #[arg(long)]
        compact: bool,
        /// Repeat the status report until stopped (default interval: 30s)
        #[arg(long, require_equals = true, num_args = 0..=1, default_missing_value = "30s", value_name = "INTERVAL", value_parser = parse_status_watch_interval)]
        watch: Option<Duration>,
        /// Stop after this many watch iterations
        #[arg(long, requires = "watch")]
        watch_count: Option<std::num::NonZeroUsize>,
        /// Refresh spend data instead of using a cached response
        #[arg(long, visible_alias = "no-cache", conflicts_with = "max_age")]
        refresh: bool,
        /// Use cached budget data only if younger than this (for example 60s, 5m, 1h; 0 always refreshes)
        #[arg(long, value_name = "DURATION", value_parser = parse_max_age)]
        max_age: Option<u64>,
    },
    /// Check whether a configured run policy can execute right now
    Gate {
        /// Run policy to preflight
        #[arg(long, required = true)]
        policy: String,
    },
    /// Diagnose config, credentials, gateway capabilities, and cache access
    Doctor {
        /// Profile name (positional; overrides the global --profile flag)
        #[arg(id = "doctor_profile", value_name = "PROFILE")]
        profile: Option<String>,
        /// Also diagnose a tool's launcher and profile-specific configuration
        #[arg(long, value_name = "NAME")]
        tool: Option<String>,
        /// Print a shareable local report without resolving secrets or contacting a gateway
        #[arg(long, conflicts_with = "tool")]
        report: bool,
        /// Diagnose every configured profile independently without probing the cache
        #[arg(long, conflicts_with_all = ["doctor_profile", "profile", "tool", "report"])]
        all: bool,
    },
    /// List model IDs exposed by the selected OpenAI-compatible gateway
    Models {
        /// Profile name (positional; overrides the global --profile flag)
        profile: Option<String>,
        /// Filter model IDs by a case-insensitive substring
        #[arg(long, value_name = "TEXT")]
        filter: Option<String>,
        /// Include limits, pricing, reasoning efforts, and capabilities
        /// (LiteLLM `/v2/model/info`; cached like budget data)
        #[arg(long)]
        detailed: bool,
        /// Fetch fresh model metadata (with --detailed); the result is still cached
        #[arg(
            long,
            visible_alias = "no-cache",
            requires = "detailed",
            conflicts_with = "max_age"
        )]
        refresh: bool,
        /// Use cached model metadata only if younger than DURATION (with --detailed)
        #[arg(long, value_name = "DURATION", value_parser = parse_max_age, requires = "detailed")]
        max_age: Option<u64>,
    },
    /// Recommend a model from the selected profile without running inference
    Recommend {
        #[command(flatten)]
        criteria: RecommendationArgs,
        /// Fetch fresh model metadata rather than using a fresh cached result
        #[arg(long)]
        refresh: bool,
    },
    /// Plan or explicitly execute bounded synthetic model benchmarks
    Bench {
        /// One to three model IDs or aliases (comma separated)
        #[arg(long, required = true, value_delimiter = ',')]
        models: Vec<String>,
        /// Synthetic benchmark suite
        #[arg(long, value_enum)]
        suite: BenchSuite,
        /// Requests per model (1–5)
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=5))]
        samples: u8,
        /// Send requests only after comparing their estimated cost against the cap
        #[arg(long, requires = "max_estimated_usd")]
        execute: bool,
        /// Maximum permitted estimate in USD (not a gateway billing limit)
        #[arg(long, requires = "execute", value_parser = parse_recommendation_cost)]
        max_estimated_usd: Option<f64>,
    },
    /// Preview the configured profile and model for a task; never launches a tool
    Route {
        /// Name of the route in the central configuration
        name: String,
        /// Allow trying the route's explicitly configured fallback profiles
        #[arg(long)]
        allow_fallback: bool,
        /// Emit a managed-launch argument vector for the configured tool (requires --profile and --json)
        #[arg(long, value_name = "TOOL", conflicts_with = "allow_fallback")]
        emit: Option<String>,
        /// Fetch fresh catalog and budget metadata
        #[arg(long)]
        refresh: bool,
    },
    /// Show locally observed usage; no upstream history is requested
    Usage {
        /// Profile name (positional; overrides the global --profile flag)
        #[arg(value_name = "PROFILE")]
        usage_profile: Option<String>,
        /// Include all profiles in the local event store, bypassing profile selection
        #[arg(long = "all")]
        all_profiles: bool,
        /// Focus the report on one locally recorded dimension
        #[arg(long, value_enum)]
        group_by: Option<UsageGroupBy>,
        /// Export the local usage report for import into a spreadsheet
        #[arg(long, value_enum)]
        export: Option<UsageExport>,
        /// Compare the last N local calendar days with the preceding N days (for example 7d)
        #[arg(long, value_name = "DURATION", conflicts_with_all = ["since", "start", "end", "export"])]
        compare: Option<String>,
        #[command(flatten)]
        date_range: UsageRangeArgs,
        /// Filter usage to an exact model ID
        #[arg(long)]
        model: Option<String>,
        /// Filter local events to an exact API protocol
        #[arg(long)]
        protocol: Option<String>,
        /// Filter local events to an exact logical tool name
        #[arg(long)]
        tool: Option<String>,
        /// Filter local events to an exact run ID
        #[arg(long = "run")]
        run_id: Option<String>,
    },
    /// Send a one-shot text request to the configured AI gateway
    Ask {
        /// Model name, alias, or raw model ID (defaults to the configured model)
        #[arg(long)]
        model: Option<String>,
        /// Optional system message sent before the user content
        #[arg(long)]
        system: Option<String>,
        /// Explicit file to include as context (may be repeated)
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<PathBuf>,
        /// Write assistant text exactly as received, without adding a trailing newline
        #[arg(long, conflicts_with = "json")]
        raw: bool,
        /// Stream assistant text as it arrives (OpenAI-compatible SSE)
        #[arg(long, conflicts_with = "json")]
        stream: bool,
        /// Start a temporary line-by-line conversation; nothing is saved
        #[arg(long, conflicts_with_all = ["json", "raw", "stream", "files"])]
        interactive: bool,
        /// Start a new named conversation using opt-in local storage (Unix only)
        #[arg(long, value_name = "NAME", requires = "prompt", conflicts_with_all = ["interactive", "stream", "files", "continue_session", "clear_session"])]
        session: Option<String>,
        /// Continue a saved named conversation with an explicit instruction
        #[arg(long = "continue", value_name = "NAME", requires = "prompt", conflicts_with_all = ["interactive", "stream", "files", "system", "session", "clear_session"])]
        continue_session: Option<String>,
        /// Delete a named conversation from local storage
        #[arg(long, value_name = "NAME", conflicts_with_all = ["interactive", "stream", "files", "model", "system", "raw", "stats", "prompt", "session", "continue_session"])]
        clear_session: Option<String>,
        /// Write model, token usage, and request duration to stderr
        #[arg(long)]
        stats: bool,
        /// User instruction
        prompt: Option<String>,
    },
    /// Suggest a shell command as text; never execute it
    Cmd {
        /// Model name, alias, or raw model ID (defaults to the configured model)
        #[arg(long)]
        model: Option<String>,
        /// Shell dialect for the suggestion
        #[arg(long, value_enum, default_value_t = Shell::Sh)]
        shell: Shell,
        /// Describe the command you want (sent to the selected gateway)
        instruction: String,
    },
    /// Diagnose explicitly provided terminal output; never execute a fix
    Fix(ShellDiagnosticArgs),
    /// Explain an explicitly provided command, message, or terminal excerpt
    Explain(ShellDiagnosticArgs),
    /// Run a configured reusable prompt preset, or list available presets
    Prompt {
        /// Preset name
        #[arg(
            value_name = "NAME",
            required_unless_present = "list",
            conflicts_with = "list"
        )]
        name: Option<String>,
        /// List configured presets without printing their prompt text
        #[arg(long, conflicts_with_all = ["name", "model", "files"])]
        list: bool,
        /// Override the preset model (alias or raw model ID)
        #[arg(long, requires = "name")]
        model: Option<String>,
        /// Explicit file to include as context (may be repeated)
        #[arg(long = "file", value_name = "PATH", requires = "name")]
        files: Vec<PathBuf>,
    },
    /// Run a configured local-input workflow, or preview available workflows
    Task {
        /// Configured task name
        #[arg(
            value_name = "NAME",
            required_unless_present = "list",
            conflicts_with = "list"
        )]
        name: Option<String>,
        /// List task names without running input commands
        #[arg(long)]
        list: bool,
        /// Inspect the configured input and destination without executing or uploading
        #[arg(long, requires = "name")]
        dry_run: bool,
    },
    /// Run a command with profile credentials and durable run history
    Run {
        /// Apply a declarative run policy with locally enforceable constraints
        #[arg(long)]
        policy: Option<String>,
        /// Optional human-readable run name
        #[arg(long)]
        name: Option<String>,
        /// Workflow label for this invocation
        #[arg(long)]
        workflow: Option<String>,
        /// External task or ticket identifier
        #[arg(long)]
        task_id: Option<String>,
        /// Repeatable run tag
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// Lower the policy's maximum run duration, such as 30m or 2h
        #[arg(long, requires = "policy")]
        duration: Option<String>,
        /// Narrow the policy's allowed model IDs or aliases (repeatable)
        #[arg(long = "allow-model", requires = "policy")]
        allow_models: Vec<String>,
        /// Validate and describe policy enforcement without running the child
        #[arg(long, requires = "policy")]
        dry_run: bool,
        /// Command and arguments to run (after --)
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Inspect durable run history
    Runs {
        /// Show only the newest N records
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[command(subcommand)]
        action: Option<RunsAction>,
    },
    /// Upgrade aix using its saved release target and installation method
    #[command(alias = "update", args_conflicts_with_subcommands = true)]
    Upgrade {
        #[command(subcommand)]
        action: Option<UpgradeAction>,
        /// Show how aix was installed and what an upgrade would do, without changing anything
        #[arg(long)]
        check: bool,
        /// Reinstall even when the saved target is already installed
        /// (standalone and .deb/.rpm installs only)
        #[arg(long, conflicts_with = "check")]
        force: bool,
    },
    /// Manage the local response cache
    Cache {
        #[command(subcommand)]
        action: CacheAction,
    },
    /// Run an AI tool using configured launch wiring or the legacy credential-format fallback.
    /// Usage: aix <tool> [PROFILE] [--dry-run] [-- TOOL_ARGS...]
    /// For the logical `opencode` tool, profiles may select native
    /// `tool_configs.opencode.config_file` and `cli_config_file` sources.
    /// Profile-selected sources are checked against OpenCode v2.0.20; see the
    /// Home Manager option descriptions for path and replacement behavior.
    #[command(external_subcommand)]
    Tool(Vec<String>),
}

#[derive(Subcommand)]
pub enum UpgradeAction {
    /// Choose which release `aix upgrade` follows on standalone installs
    Set {
        /// Release channel to follow (stable or nightly)
        #[arg(long, value_enum, conflicts_with = "release")]
        channel: Option<UpgradeChannel>,
        /// Pin to a specific stable release tag (for example, v1.0.1)
        #[arg(long, value_name = "TAG", conflicts_with = "channel")]
        release: Option<String>,
        /// Confirm the target change without prompting
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum UpgradeChannel {
    Stable,
    Nightly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageGroupBy {
    Model,
    Tool,
    Profile,
    Project,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum UsageExport {
    Csv,
}

#[derive(Args, Default)]
pub struct UsageRangeArgs {
    /// Number of calendar days to include, ending today (for example, 7d)
    #[arg(long, conflicts_with_all = ["start", "end"])]
    pub since: Option<String>,
    /// Inclusive start date in YYYY-MM-DD format (requires --end)
    #[arg(long, requires = "end", conflicts_with = "since")]
    pub start: Option<String>,
    /// Inclusive end date in YYYY-MM-DD format (requires --start)
    #[arg(long, requires = "start", conflicts_with = "since")]
    pub end: Option<String>,
}

#[derive(Clone, Copy, Debug, ValueEnum, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RecommendationTask {
    Coding,
    Text,
    Reasoning,
    Vision,
    Embedding,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum RecommendationBudget {
    Low,
}

#[derive(clap::Args, Clone, Debug)]
pub(crate) struct RecommendationArgs {
    /// Require the declared model mode or capability for this task
    #[arg(long, value_enum)]
    pub(crate) task: Option<RecommendationTask>,
    /// Require an explicitly advertised capability (repeatable)
    #[arg(long)]
    pub(crate) capability: Vec<String>,
    /// Require at least this many input context tokens
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) context: Option<u64>,
    /// Prefer model IDs or configured aliases, in order (repeatable)
    #[arg(long = "prefer-model")]
    pub(crate) prefer_models: Vec<String>,
    /// Only consider known prices; prefer lowest estimated cost
    #[arg(long, conflicts_with = "budget")]
    pub(crate) cheapest: bool,
    /// Price preference; low is equivalent to --cheapest
    #[arg(long, value_enum)]
    pub(crate) budget: Option<RecommendationBudget>,
    /// Estimated request input tokens for comparing prices
    #[arg(long, default_value_t = 1000)]
    pub(crate) input_tokens: u64,
    /// Estimated request output tokens for comparing prices
    #[arg(long, default_value_t = 500)]
    pub(crate) output_tokens: u64,
    /// Exclude models without a known estimate at or below this USD amount
    #[arg(long, value_parser = parse_recommendation_cost)]
    pub(crate) max_cost_usd: Option<f64>,
}

fn parse_recommendation_cost(value: &str) -> Result<f64, String> {
    value
        .parse::<f64>()
        .ok()
        .filter(|cost| cost.is_finite() && *cost >= 0.0)
        .ok_or_else(|| "expected a finite nonnegative USD amount".to_string())
}

#[derive(Clone, Copy, Debug, ValueEnum, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BenchSuite {
    Latency,
    StructuredOutput,
    Streaming,
}

impl Command {
    pub fn supports_json(&self) -> bool {
        matches!(
            self,
            Self::Current { .. }
                | Self::Segment { .. }
                | Self::Profiles
                | Self::Capabilities { .. }
                | Self::Policies
                | Self::Policy { .. }
                | Self::Spend { .. }
                | Self::Quota { .. }
                | Self::Status { .. }
                | Self::Doctor { .. }
                | Self::Gate { .. }
                | Self::Models { .. }
                | Self::Recommend { .. }
                | Self::Bench { .. }
                | Self::Route { .. }
                | Self::Usage { .. }
                | Self::Ask { .. }
                | Self::Cmd { .. }
                | Self::Fix(_)
                | Self::Explain(_)
                | Self::Prompt { .. }
                | Self::Task { .. }
                | Self::Runs { .. }
                | Self::Auth {
                    action: AuthAction::Status { .. }
                }
        )
    }

    /// The `command` field of this command's JSON envelope.
    pub fn json_name(&self) -> &'static str {
        match self {
            Self::Init { .. } => "init",
            Self::Use { .. } => "use",
            Self::Current { .. } => "current",
            Self::Segment { .. } => "segment",
            Self::Profiles => "profiles",
            Self::Capabilities { .. } => "capabilities",
            Self::Policies => "policies",
            Self::Policy { .. } => "policy show",
            Self::Env { .. } => "env",
            Self::Shell { .. } => "shell",
            Self::Exec { .. } => "exec",
            Self::Config { .. } => "config",
            Self::Auth {
                action: AuthAction::Status { .. },
            } => "auth status",
            Self::Auth {
                action: AuthAction::Login { .. },
            } => "auth login",
            Self::Auth {
                action: AuthAction::Logout { .. },
            } => "auth logout",
            Self::Spend { .. } => "spend",
            Self::Quota { .. } => "quota",
            Self::Status { .. } => "status",
            Self::Gate { .. } => "gate",
            Self::Doctor { .. } => "doctor",
            Self::Models { .. } => "models",
            Self::Recommend { .. } => "recommend",
            Self::Bench { .. } => "bench",
            Self::Route { .. } => "route",
            Self::Usage { .. } => "usage",
            Self::Ask { .. } => "ask",
            Self::Cmd { .. } => "cmd",
            Self::Fix(_) => "fix",
            Self::Explain(_) => "explain",
            Self::Prompt { .. } => "prompt",
            Self::Task { .. } => "task",
            Self::Run { .. } => "run",
            Self::Runs {
                action: Some(RunsAction::Show { .. }),
                ..
            } => "runs show",
            Self::Runs { .. } => "runs",
            Self::Upgrade { .. } => "upgrade",
            Self::Cache { .. } => "cache",
            Self::Tool(_) => "tool",
        }
    }
}

#[derive(Subcommand)]
pub enum AuthAction {
    /// Sign a ChatGPT account into a profile using the system browser
    Login {
        /// Profile name (positional; overrides global --profile and AIX_PROFILE)
        profile: Option<String>,
    },
    /// Show local authentication state without making network requests
    Status {
        /// Profile name (positional; overrides global --profile and AIX_PROFILE)
        profile: Option<String>,
    },
    /// Revoke and clear ChatGPT credentials for a profile
    Logout {
        /// Profile name (positional; overrides global --profile and AIX_PROFILE)
        profile: Option<String>,
    },
}

#[derive(Args)]
pub struct ShellDiagnosticArgs {
    /// Model name, alias, or raw model ID (defaults to the configured model)
    #[arg(long)]
    pub model: Option<String>,
    /// Explicitly read up to 16 KiB of UTF-8 data from redirected stdin
    #[arg(long)]
    pub stdin: bool,
    /// Include the last command name and exit code explicitly recorded by aix-track
    #[arg(long)]
    pub last: bool,
    /// Explicit text to send to the selected gateway
    #[arg(required_unless_present_any = ["stdin", "last"], conflicts_with = "stdin")]
    pub text: Option<String>,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Shell {
    Sh,
    Bash,
    Zsh,
    Fish,
    Nu,
    Powershell,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum UseFormat {
    Json,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum CurrentFormat {
    Short,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum SegmentFormat {
    Compact,
    Profile,
    Budget,
    Json,
}

#[derive(Subcommand)]
pub enum RunsAction {
    /// Show one complete run record
    Show { run_id: String },
}

#[derive(Subcommand)]
pub enum PolicyAction {
    /// Show the complete configuration for one policy
    Show { name: String },
}

#[derive(Subcommand)]
pub enum ConfigAction {
    /// Print the resolved config file path
    Path,
    /// Validate the config file
    Validate,
}

#[derive(Subcommand)]
pub enum CacheAction {
    /// Delete all cached response files
    Clear,
}

#[derive(ValueEnum, Clone, Debug)]
pub enum EnvFormat {
    Sh,
    Json,
    Nu,
    Fish,
    Powershell,
    Cmd,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn parses_global_timeout_units() {
        let cli = Cli::try_parse_from(["aix", "--timeout", "750ms", "profiles"]).unwrap();
        assert_eq!(cli.timeout, std::time::Duration::from_millis(750));

        let cli = Cli::try_parse_from(["aix", "profiles", "--timeout", "5s"]).unwrap();
        assert_eq!(cli.timeout, std::time::Duration::from_secs(5));
    }

    #[test]
    fn plain_is_global_but_does_not_consume_forwarded_tool_arguments() {
        for args in [
            ["aix", "--plain", "profiles"],
            ["aix", "profiles", "--plain"],
        ] {
            assert!(Cli::try_parse_from(args).unwrap().plain);
        }

        let cli = Cli::try_parse_from(["aix", "example-tool", "--", "--plain"]).unwrap();
        assert!(!cli.plain);
        let Command::Tool(raw) = cli.command else {
            panic!("expected external tool");
        };
        assert_eq!(raw, ["example-tool", "--", "--plain"]);

        let cli = Cli::try_parse_from(["aix", "run", "--", "example-tool", "--plain"]).unwrap();
        assert!(!cli.plain);
        let Command::Run { args, .. } = cli.command else {
            panic!("expected explicit run");
        };
        assert_eq!(args, ["example-tool", "--plain"]);
    }

    #[test]
    fn global_timeout_defaults_to_thirty_seconds() {
        let cli = Cli::try_parse_from(["aix", "profiles"]).unwrap();
        assert_eq!(cli.timeout, std::time::Duration::from_secs(30));
    }

    #[test]
    fn timeout_must_be_a_positive_supported_duration() {
        for timeout in ["", "0s", "-1s", "750", "1msx"] {
            assert!(
                Cli::try_parse_from(["aix", "--timeout", timeout, "profiles"]).is_err(),
                "accepted invalid timeout {timeout:?}"
            );
        }
    }

    #[test]
    fn parses_budget_max_age_and_refresh_aliases() {
        for (value, seconds) in [("0", 0), ("90", 90), ("60s", 60), ("5m", 300), ("1h", 3600)] {
            let cli = Cli::try_parse_from(["aix", "status", "--max-age", value]).unwrap();
            let Command::Status { max_age, .. } = cli.command else {
                panic!("expected status");
            };
            assert_eq!(max_age, Some(seconds), "{value}");
        }
        for value in ["", "-1", "5x", "1mo", "s"] {
            assert!(
                Cli::try_parse_from(["aix", "spend", "--max-age", value]).is_err(),
                "accepted invalid max age {value:?}"
            );
        }
        assert!(Cli::try_parse_from(["aix", "spend", "--refresh"]).is_ok());
        assert!(Cli::try_parse_from(["aix", "status", "--no-cache"]).is_ok());
        assert!(Cli::try_parse_from(["aix", "spend", "--no-cache", "--max-age", "60s"]).is_err());
    }

    #[test]
    fn parses_non_interactive_global_flag_before_or_after_command() {
        assert!(
            Cli::try_parse_from(["aix", "--non-interactive", "profiles"])
                .unwrap()
                .non_interactive
        );
        assert!(
            Cli::try_parse_from(["aix", "profiles", "--non-interactive"])
                .unwrap()
                .non_interactive
        );
    }
}
