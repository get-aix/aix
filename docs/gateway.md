# Gateway commands

These commands inspect the gateway behind a profile, or what aix observed locally: `aix models`, `aix spend`, `aix status`, `aix doctor`, `aix usage`, and the `aix cache` that backs spend, status, and detailed models.

## Capability inventory

`aix capabilities --all` reports each configured profile in sorted order.
To inspect one, use `aix capabilities PROFILE` or omit the profile to use the
active environment, workspace, or default selection. This command never opens
a profile picker; if no profile is selected, pass a name or `--all`.

This is a structural report, not a check of whether you are signed in, a
gateway is reachable, or its key can call a capability. It reads only the
main configuration: no dynamic labels, credentials, endpoint values, or
configured env files are resolved and no network request is made.

- A configured API endpoint makes model discovery, catalog pricing, direct
  inference, and budget paths **runtime-dependent**. A profile without an
  endpoint is **unconfigured** for those operations.
- ChatGPT authentication does not offer the API-key model catalog, pricing, or
  direct inference commands through this profile. API budget is **not
  applicable**.
- Quota and rate limits are **unknown** from configuration alone. **Local**
  usage means aix can report already observed local events, not that it has
  collected all usage. Standalone token counting is **not supported** by this
  inventory; gateways may still return usage counts for a request.

Use `aix capabilities --all --json` for script-friendly output.

## Model discovery

`aix models` fetches model IDs live from the selected profile's OpenAI-compatible `/v1/models` endpoint. Plain `aix models` does not cache the response or assume provider-specific metadata; see [Detailed model metadata](#detailed-model-metadata) for limits, pricing, and reasoning efforts.

Every authenticated request also carries `anthropic-version: 2023-06-01`, so a
profile whose `base_url` points at a native Anthropic endpoint (for example
`https://api.anthropic.com`) can be listed too: Anthropic's `/v1/models`
requires that header, while OpenAI-compatible gateways ignore it. No
`provider`/`gateway` metadata value selects this behavior; the header is always
sent and inert where it is unknown.

```bash
# List model IDs for the default or selected profile
aix models work

# Filter IDs by a case-insensitive substring
aix models work --filter gpt

# Emit the stable JSON envelope for scripts
aix --json models work
```

Human output contains one sorted model ID per line. If no IDs match a filter, the command succeeds with empty output. Use `--filter <TEXT>` rather than a second positional argument so the profile position remains unambiguous.

### Detailed model metadata

`aix models --detailed` adds limits, pricing, reasoning efforts, and
capabilities from a LiteLLM-compatible gateway. It reads three endpoints:

- `GET /v1/models?return_wildcard_routes=true` for the listed IDs,
- `GET /v2/model/info?page=N&size=100` for per-deployment metadata. aix follows
  `total_pages` and fails with a protocol error (exit `5`) when the pages are
  inconsistent.
- `GET /model_group/info` (optional) for each group's
  `supported_reasoning_efforts`.

```bash
aix models work --detailed
aix models work --detailed --json
aix models work --detailed --max-age 1h   # cache younger than an hour is fine
aix models work --detailed --refresh      # always fetch; --no-cache is an alias
```

```text
gpt-6-sol  chat · 922K ctx · 128K out · reasoning none..max · $2.40/$12.00 per 1M
```

The result is cached per endpoint and key like budget data, using the same
`[cache]` TTL. `--max-age` and `--refresh` work as they do for `aix spend` and
need `--detailed`. A gateway without `/v2/model/info` still lists its IDs with
no metadata, and `sources.model_info` is `false`.

aix merges deployments of the same model conservatively. Limits use the
smallest value. Provider, mode, pricing, and each capability are reported only
when every deployment agrees. Reasoning efforts are the ones every deployment
supports, unless the group endpoint lists them. A passthrough wildcard route
such as `claude-opus-5-5*` is reported as the selectable ID `claude-opus-5-5`
with `route` set. Routes that do not name one model, such as `*`, `openai/*`, or
a wildcard that routes to a different model, are listed in `wildcard_routes`.
Only the normalized fields leave aix; deployment parameters such as upstream
keys and API bases are never printed or cached.

Pricing is USD per million tokens, converted from LiteLLM's per-token
`input_cost_per_token`, `output_cost_per_token`, `cache_read_input_token_cost`,
and `cache_creation_input_token_cost`. When the gateway reports it, this is the
price the gateway charges. Callers can use it in place of LiteLLM's public
`model_prices_and_context_window.json`, which lists list prices for upstream
providers and does not know gateway-specific models or markups.

## Spend and budget

`aix spend` fetches the selected key's current spend and budget information from
the gateway's native `GET /v1/key/info` endpoint and presents the values the
gateway reports. It does not create or select another key.

The output is unchanged: one spend/budget summary and one colored progress bar,
with two-decimal USD amounts and the existing cache-age suffix. For layered
budgets, the native `limited_by` scope selects the actual spent/limit pair;
aix never invents a maximum by adding key spend to a shared balance. If nothing
caps the key, it prints the original `spent (no budget set)` summary without a
bar. For example:

```text
$41.53 of $100.00  ·  $58.47 available (58%)
[█████████████████░░░░░░░░░░░░░░░░░░░░░░░░░]  42% used
```

```bash
# Show spend for the default or selected profile
aix spend work

# Original JSON summary: spend and an optional max_budget
aix spend work --json

# The global flag is also accepted before the command
aix --json spend work

# Always fetch fresh data (result is still cached for future calls)
aix spend work --no-cache   # --refresh is an alias

# Use the cache only if it is younger than 5 minutes
aix spend work --max-age 5m
```

Responses are cached locally for 1 hour by default (configurable via `[cache]`).
Use `--no-cache` to bypass the cache for one call; the fresh response is still
written to cache for subsequent calls. `--max-age DURATION` replaces the
configured TTL for one call: a younger cached record is used, an older one is
refetched and written back. It accepts seconds (`90`) or a number with `s`, `m`,
`h`, or `d`; `--max-age 0` behaves like `--no-cache`. The endpoint is a gateway
capability and does not require a `gateway = "litellm"` metadata value.

aix reads the native layered shape (`key_spent_usd`, `remaining_usd`,
`limited_by`, `layers`) and the older LiteLLM shape
(`{ "info": { "spend", "max_budget", "budget_duration", "budget_reset_at" } }`).
When `/v1/key/info` is missing, aix also tries `/key/info`, which older LiteLLM
proxies serve without the `/v1` prefix. A LiteLLM key budget becomes a single
`key` layer.

`aix spend --json` reports the full budget object, including each layer's
reset time, the project id, a non-secret key fingerprint, and the detected
gateway kind, without the connectivity probe that `aix status` makes. See
[Budget fields](json-output.md#budget-fields). Each layer shows its reset date
in human output when it is known. When the gateway reports only a period start
on the first of a month, aix assumes a calendar-month window and marks the
reset as `inferred_monthly`.

A gateway that does not implement the endpoint (`404`, `405`, or `501`) is a
missing capability, not a failure: `aix spend` prints
`Spend unsupported by this gateway` and exits `0`, matching what `aix status`
reports for the same endpoint. The unsupported result is not cached, and real
failures (authentication, server errors, timeouts, malformed payloads) still
exit non-zero. Native Anthropic endpoints, for example, have no `/v1/key/info`.

### Watch current spend

```bash
aix spend work --watch
aix spend work --watch --interval 30s --count 3 --json
```

Watch mode makes read-only requests for current key-budget metadata. The
first snapshot is immediate. Later snapshots wait 60 seconds by default,
or the explicit `--interval` (10 seconds to 60 minutes), after the preceding
request completes. Stop with Ctrl-C or pass `--count` to stop after that
many snapshots. Temporary errors show as unavailable with a redacted error
code; a missing budget endpoint is unsupported. Neither is reported as
zero spend.

Watch mode bypasses the response cache without updating it or recording spend
history. It cannot be combined with history, forecast, recording, or cache
options. In JSON, each completed snapshot emits one compact envelope with
`data.sample` (1-based) and UTC `data.observed_at` alongside the usual budget
fields. One-shot spend output is unchanged.

### Spend across profiles

```bash
aix spend --all
aix spend --all --refresh --json
```

`--all` reports key-scoped spend across configured API-key profiles, including
an explicitly available key budget and remaining amount. Project, organization,
and subscription spending are not included. It queries each configured
endpoint/key combination once; extra profiles for that combination are listed
as aliases of the alphabetically first profile. No combined total is reported:
different keys can still share billing or project limits. Unsupported and
failed profiles are isolated; JSON marks them with a stable `status` and
`code`. No endpoint, credential, or upstream error body is included. This
view does not record history and cannot be combined with watch, forecast,
comparison, export, or single-profile prompt-budget publication.

### Spend history

```bash
aix spend work --record --refresh  # opt in and fetch a new observation
aix spend work --history 7d  # read recorded observations without querying the gateway
aix spend work --history 7d --json
```

Successful live `aix spend --record` calls record the observation time (UTC) and the
gateway's cumulative **key** spend, not project, user, or organization
totals. Ordinary spend calls, cached responses, and other commands do not
produce observations. Add `--refresh` to ensure the response is live.
History starts with the first recorded response; it does not backfill usage.
Counters can decrease after a reset, and snapshots are not daily totals,
spend deltas, or a forecast.

History is stored in the local aix cache, isolated by the selected endpoint
and key. Changing either selects a different history; profile aliases with
the same endpoint and key share one. The journal stores numeric timestamps, spend, and any usable key-budget
window and cap, not the credential, gateway response, or prompts. It keeps
up to 2,048 observations per key and prunes observations older than 90 days
when a new observation is recorded. `aix cache clear` deletes local history,
and `[cache] disabled = true` disables recording and reading it.

Requested windows must be positive, fixed durations up to 90 days. The read
does not contact the gateway, but aix still resolves the selected profile
and its configured credential to identify the right local journal.
`--history` cannot be combined with `--record`, `--refresh`, or `--max-age`.

### Spend forecast

`aix spend work --forecast` reads local observations without contacting the
gateway. It produces an estimate only when there are at least three distinct
observations spanning at least 24 hours within the same active key-budget
window and cap. The latest observation must be no more than 24 hours old.
The start and reset must come from gateway budget metadata (possibly from an
explicit gateway duration), not a calendar guess. No project, tenant, or
organization cap is substituted for the key budget.

The estimate extends the average rate between the oldest and newest usable
observations to the reset. It is not a prediction of actual spend or an
enforcement limit. A decrease in the counter within the same known window
or a gap in usable metadata prevents comparing across it. Old records
without budget-window metadata remain usable for history but not forecasts.
Use `aix spend work --record --refresh` to collect new observations.

### Spend comparison and CSV export

`aix spend work --compare` compares the first and last observations in the
latest continuous key-budget series. It needs two distinct observations
with the same key-budget window and cap and never reports a difference
across a counter decrease or a change in window metadata. Its result is an
observed counter increase, not a daily total, forecast, or bill.

`aix spend work --export csv` writes two CSV columns (`observed_at` and
`key_spent_usd`) for the last seven days. Combine it with
`--history 30d` to change the window. The export only writes CSV to stdout,
with no profile labels or credentials, and cannot be combined with `--json`.
Comparison and export read only local snapshots.

## Gateway status

`aix status` gives a one-screen overview of the selected profile, a live
authenticated gateway probe, and any available current-key budget information
from `GET /v1/key/info`:

```bash
# Use the default profile or select one explicitly
aix status
aix status work

# Inspect every configured profile without choosing a profile
aix status --all

# Refresh budget data instead of using the cache (--no-cache is an alias)
aix status work --refresh

# Use cached budget data only if it is younger than 5 minutes
aix status work --max-age 5m

# Inspect the last cached budget without making a gateway request
aix status --all --offline

# Show one line for a selected profile
aix status work --compact

# Emit the shared JSON envelope
aix --json status work
```

With the default live status mode, the OpenAI-compatible `GET /v1/models` probe runs even when
budget data comes from cache. `--refresh` and `--max-age` apply only to the
budget cache; a successful probe reports its latency and authenticated state. The header
handling described under model discovery applies here as well, so native
Anthropic endpoints report `reachable · authenticated` with
`Spend unsupported`. The output shows the gateway kind and provider (from config, then from the
budget response, then from well-known hosts) and
only the API key's final four characters (short keys are fully redacted). The
resolved gateway URL and full key are never printed. If native budget
information is unsupported or unavailable, status reports that separately
without hiding a successful connectivity/authentication result.

`aix status --all` prints one row per configured profile, sorted by name.
It probes up to eight profiles concurrently and reports failures per profile,
so an unreachable or unauthenticated gateway does not discard the other
rows. ChatGPT-auth profiles are shown as unsupported without contacting
ChatGPT. A report exits successfully even if individual profiles have failed;
config errors still fail the command. Do not combine `--all` with an explicit
profile. The overview does not show key suffixes or fingerprints.
See [JSON output](json-output.md#multi-profile-status) for machine-readable
results.

Use `--offline` to skip model and budget HTTP requests and read only cached
budget data, at any available age. The report marks connectivity and
authentication as not checked and shows the age of any cached budget.
A missing or disabled cache shows unavailable spend, not a confirmed budget
or gateway failure. The selected profile's configured credential source is
still resolved to identify its cache entry. `--offline` cannot be combined
with `--refresh` or `--max-age`.

`--compact` prints one line per profile without key metadata. It affects
text output only; the all-profile text view is already compact.

Use `--watch` to print a status report immediately, then repeat after 30
seconds until interrupted. Set a different interval with `--watch=5s`
and an optional sample limit with `--watch-count 3`. Reports never overlap.
For example: `aix status --all --watch=5s --watch-count 3`.
In JSON mode, each sample is a separate JSON line. A failed single-profile
probe is reported on stderr and retried on the next sample; a failed last
sample returns its usual error and exit code.

## Diagnostics

`aix doctor [PROFILE]` runs read-only checks for config discovery and validation, profile and secret resolution, gateway authentication and model discovery, native budget information, and cache-directory writability. It never opens the profile picker. If no profile is available from the positional argument, `--profile`/`AIX_PROFILE`, a workspace match, or `default_profile`, the profile check fails instead of prompting.

Pass `aix doctor --tool codex --profile work` to also look for the configured
Codex launcher and verify that the profile's Codex configuration directory
is readable. Other tool names check the configured launcher or the name on
`PATH`. The checks do not start a tool, read tool configuration contents,
or print private paths. The optional tool checks do not replace the ordinary
gateway checks. A configured Codex directory that is missing or unreadable
is reported as a configuration failure, even though a normal launch can
fall back to Codex's standard configuration.

```bash
# Human-readable checks
aix doctor
aix doctor work

# Stable JSON report (global --json may appear before or after the command)
aix doctor work --json
aix --json doctor work
```

Each row has one of four statuses: `PASS` means the check succeeded; `FAIL` includes a remediation hint; `SKIP` means a prerequisite failed; and `N/A` means the check does not apply (for example `budget_info` on a gateway that answers `404` for `/v1/key/info`). The checks run in this order:

| Check | What it verifies |
|---|---|
| `config_discovery` | A config path can be found from `--config`, `AIX_CONFIG`, or the platform config directory. |
| `config_validation` | The config can be parsed and structurally validated, and its configured `env_files` can be loaded. |
| `profile_selection` | The requested/global/default profile exists; no interactive picker is used. |
| `tool_executable` (with `--tool`) | The configured tool launcher can be located. |
| `tool_config_dir` (with `--tool codex`) | The configured Codex directory, if any, is readable. |
| `api_key` | The selected profile's API-key source resolves to a non-empty value. The value is never displayed. |
| `base_url` | The profile or endpoint base-URL source resolves to a non-empty value. The value is never displayed. |
| `gateway_auth` | An authenticated OpenAI-compatible request to the gateway succeeds. |
| `model_discovery` | `/v1/models` returns a parseable model list with non-empty string IDs. |
| `budget_info` | The gateway's native `GET /v1/key/info` endpoint returns valid current-key budget information. |
| `cache_directory` | The configured/default cache directory can be created and a temporary write probe succeeds; existing data is not deleted. |

Checks that do not require the network have `duration_ms: null`; network checks report elapsed milliseconds. `doctor --json` uses the shared JSON envelope with an ordered `data.checks` array. Successful reports go to stdout; if any check fails, the report goes to stderr so failed commands leave stdout empty. Scripts can inspect failed checks from stderr. The process exits `0` only when every applicable check passes; otherwise it uses the exit category for the first failing layer (config `2`, secret `3`, authentication `4`, gateway/network `5`, cache/internal `1`, or budget/policy `6`). Skipped and not-applicable checks do not fail the command by themselves.

Neither mode prints API keys, resolved secret-backed URLs, secret-file contents, secret-command stdout, or raw upstream error bodies.

### Checking all profiles

`aix doctor --all` checks configured API-key profiles independently, running
up to eight at once and reporting each profile by name. It resolves configured
key and endpoint sources, and makes the same read-only model and budget
requests as ordinary doctor; it does not run inference, open a picker, or
probe cache writability. ChatGPT profiles are marked unsupported. Secrets,
raw gateway errors, and resolved URLs or paths are not printed.

An invalid default selector or a failing profile does not prevent other
profiles from being checked. Aix must still be able to parse the shared
config and load its environment files. This is a health scan, not full
config validation. It cannot be combined with a specific profile,
`--tool`, or `--report`; an environment profile override is ignored.

A completed scan exits zero and writes the report to stdout even when
individual profiles fail. Inspect the row statuses in that report. A
shared configuration loading failure produces a report on stderr and
exits with the config error code.

### Support reports

Use `aix doctor --report` (or add `--json`) when you need diagnostics you can
review and share manually. It prints the aix version, OS family, CPU
architecture, and a static config inventory with counts and a few states.
If you request a profile, the report says only whether it exists. Nothing
is uploaded or sent to support.

This mode does not perform ordinary doctor checks: it never contacts a
gateway, resolves credential or label sources, loads configured environment
files, runs tools, or probes the cache. It does not emit paths, profile or
tool names, hostnames, commands, raw errors, or credentials. A parsed
configuration is not proof that full validation would pass. The report
prints even when configuration is absent or invalid; inspect its config
status rather than treating a zero exit as a health check. `--tool` cannot
be combined with `--report`.

## Local usage

`aix usage` reports locally observed request and token activity for the selected
profile, or across all recorded profiles with `--all`. It reads aix's local
usage and run metadata only: it does not contact a
gateway, resolve API keys or gateway URLs, or fetch upstream history. For current
gateway-reported budget information, use `aix spend`.

aix only sees traffic that passes through it, so events are recorded for:

- API-key tools with [`local_gateway = true`](tools.md#local-gateway-for-api-key-tools)
- ChatGPT-plan tools that go through a local bridge: the `opencode` binding and
  Codex app-server with `transport = "local_gateway"` (see
  [ChatGPT plan integrations](tools.md#chatgpt-plan-integrations))

A tool that talks to the gateway directly (the default for API-key tools) is
not counted; use `aix spend` for those.

```bash
# Default: the last 30 local calendar dates, including today
aix usage work

# Last seven calendar dates, including today
aix usage work --since 7d

# Inclusive explicit date range
aix usage work --start 2026-09-01 --end 2026-09-30

# Filter observed events by model, protocol, tool, or managed run ID
aix usage work --model gpt-6-luna
aix usage work --protocol openai_responses
aix usage work --tool opencode
aix usage work --run RUN_ID

# Group observations across all recorded profiles
aix usage --all --since 7d --group-by profile
aix usage work --since 7d --group-by model
aix usage --all --group-by tool
aix usage --all --group-by project --json

# Explicitly attach a project label to a managed run
aix run --tag project:my-app -- codex

# CSV: daily rows by default, or a requested grouping
aix usage work --since 7d --export csv
aix usage --all --group-by project --export csv

# Compare equal local calendar windows
aix usage --all --compare 7d

# Stable JSON envelope
aix usage work --json
```

`--since Nd` requires a positive whole number of days and cannot be combined
with `--start`/`--end`. Explicit dates must both be supplied as inclusive
`YYYY-MM-DD` dates, with the end on or after the start. Model, protocol, tool,
and run filters match exact IDs/names. The default range is the last 30 local
calendar dates, including today. `--all` reads all profiles in the selected local
state directory without loading config, including records from profiles that no
longer exist. It cannot be combined with an explicit profile.

`--group-by` shows totals by model, tool, profile, or project. Project attribution
requires an existing matching managed-run record with one unambiguous
`project:NAME` tag; use up to 64 ASCII letters, digits, dots, underscores or
hyphens. No paths or repository names are inferred. Missing attribution is shown
as `(unattributed)` (JSON: `null`). The grouped view has the same coverage limits
as the original report.

`--export csv` writes only data and a header to stdout (diagnostics go to
stderr). Missing numbers or labels are blank; the `attributed` column indicates
whether a group label is known. Costs are not exported. A leading apostrophe
protects formula-like labels in spreadsheet apps. CSV cannot be combined with
`--json`.

`--compare Nd` compares the last N local calendar dates, including today,
with the preceding N dates using the same profile and filters. It cannot be
combined with other date options or CSV. Today may be incomplete; totals are
local observations, not estimates of upstream activity or full-day forecasts.
Changes are unavailable if the scanned records are partial or unreadable.
Token changes also require known totals in both windows.

JSON output uses the shared envelope. `usage.data` contains the selected date
range, local request/token metrics, daily and model/tool/protocol/run
breakdowns, and billing status. A cost is shown only when observed events carry
an authoritative cost; unknown cost is reported as unavailable, and ChatGPT
plan usage is not treated as USD spend. The `model_filter` field is included
when `--model` is applied. Local reports contain no prompts, secret values, or
upstream response fields. `coverage` makes the observed-local-only scope explicit.
With `--all`, `profile` is null; if `--group-by` is supplied, `grouped` contains
`by` and `rows` (each with `key` and `metrics`). Comparison output adds
`comparison.previous` (the full prior period), `request_change`, and
`total_token_change`. Changes are signed current-minus-prior values, or
`null` when unavailable.

## Cache

`aix spend` and `aix status` cache native gateway budget information in the platform cache directory to avoid redundant requests. `aix status` still performs its gateway probe on every invocation:

| Platform | Default cache directory |
|----------|------------------------|
| Linux    | `~/.cache/aix/`        |
| macOS    | `~/Library/Caches/aix/` |
| Windows  | `%LOCALAPPDATA%\aix\cache\` |

Override the directory for all invocations:

```bash
export AIX_CACHE_DIR=/tmp/aix-cache
```

Cache entries are replaced atomically so an interrupted write does not corrupt the previous entry. On Unix, aix restricts cache directories to owner access and cache files to owner read/write access; other platforms use their available filesystem defaults.

### Cache configuration

Caching is enabled by default with a 1-hour TTL. Add an optional `[cache]` block to your config to tune behaviour:

```toml
[cache]
ttl_secs = 3600  # cached entries older than this are treated as stale (0 = never expire)
disabled = false # set to true to always fetch live data (equivalent to always passing --no-cache)
```

### Clearing the cache

```bash
aix cache clear
```

Deletes all cached response files and prints a count of removed files.

## Model recommendations

```bash
aix --profile work recommend --task coding --budget low
aix recommend --context 64000 --capability vision --prefer-model fast
aix recommend --max-cost-usd 0.01 --input-tokens 2000 --output-tokens 1000 --json
```

`recommend` uses the selected profile's model catalog. It reads cached
metadata or makes the same catalog requests as `aix models --detailed`; it
never sends an inference request. Use `--refresh` to refresh catalog metadata.

Candidates must meet every requested mode, capability, context, and cost
constraint. Unknown metadata cannot satisfy a constraint. Coding and text
select advertised chat or responses models, not measured coding quality.
Explicit `--prefer-model` IDs or configured aliases are tried in order,
followed by the configured default, then known estimated costs and model IDs.
`--budget low` and `--cheapest` rank by known estimated cost first and exclude
unpriced candidates. Estimates multiply advertised input and output prices by
the supplied token counts and do not account for cached tokens, add-ons or
remaining quota. The defaults are 1,000 input and 500 output tokens; for
embedding models, pass `--output-tokens 0` to estimate input-only pricing.
An empty result means no catalog model met the supplied criteria. JSON
returns up to ten ranked rows and the total matching count.

## Synthetic model benchmarks

```bash
aix --profile work bench --models fast,smart --suite latency --samples 3
aix --profile work bench --models fast,smart --suite structured-output \
  --samples 2 --execute --max-estimated-usd 0.02 --json
aix --profile work bench --models fast --suite streaming \
  --execute --max-estimated-usd 0.02 --json
```

The default is an offline plan. It does not resolve credentials or contact a
gateway. Select one to three model IDs or aliases and one to five samples per
model (at most 15 sequential requests). Execution requires both `--execute`
and an explicit estimate ceiling. It reads advertised prices and refuses
inference if pricing is missing or the estimate exceeds the ceiling.

The latency and structured-output suites measure end-to-end response latency
and check their expected short response. The streaming suite measures time
until the first nonempty text delta (TTFT as visible to the client) and reports
provider-reported output tokens per elapsed request second when available. That
is an end-to-end rate, not pure decoding speed; provider counters can include
non-visible output. If a valid stream omits usage, the output-token rate and
cost are unavailable rather than guessed. If the gateway rejects streaming
with usage or the stream ends before completion, the streaming metrics are
unavailable and the request is not retried. No suite measures model quality.
All suites use fixed synthetic prompts. The benchmark does not read files or
stdin, execute model output, or store response content. Each request
asks for at most 64 completion tokens. The preflight estimate uses 256 input
tokens and that requested output cap, not tokenization or a provider-enforced
limit. It excludes gateway fees, discounts and other charges and is **not** a
billing cap. The report estimates sample costs only when the gateway supplied
both token counters; these estimates are not billed costs.

## Route previews

A route lists the only profiles eligible for a particular workflow. Add it to the
trusted central configuration, not to a project-controlled file:

```toml
[routes.coding]
profiles = ["work", "work-backup"]
model = "smart"
min_remaining_usd = 5
```

```bash
aix route coding
aix route coding --allow-fallback --json
aix --profile work-backup route coding
```

By default only the first profile is checked. `--allow-fallback` allows checks
of the other listed profiles in order, and checking stops at the first viable
one. Only put profiles allowed to handle the same data in a route; no fallback is
inferred from a workspace, shell environment, or default profile. An explicit
`--profile` must be on the route and limits the run to that single profile.

A viable candidate must advertise the resolved model (the route model alias/ID,
or, when omitted, that profile's configured default). If a minimum remaining
budget is configured, missing or insufficient effective gateway budget is a
skip, never treated as unlimited. The checks use cached or read-only catalog and
budget metadata; `--refresh` requests fresh data. Profiles without usable API-key
catalog access cannot pass this preview. It does not check subscription quotas,
send prompts, persist a profile switch, or launch any tool. In JSON, a preview
with no match has `selected: null`; `profiles` records why each candidate was
skipped or selected. The Home Manager module does not yet generate this block.

### Prepare a managed launch

To integrate route validation with a script, opt in to one configured
local-gateway tool and a named [managed run policy](runs.md#run-policies):

```toml
[routes.coding]
profiles = ["work", "work-backup"]
model = "smart"
min_remaining_usd = 5
launch = { tool = "codex", policy = "coding" }
```

```bash
aix --profile work route coding --emit codex --json
```

This checks only the explicitly selected, allowlisted profile. Fallback is
incompatible with `--emit`. No tool is started by `route`: on success
`data.managed_argv` is an argument vector for `aix run`, with the config
path, profile, policy, selected model selector and exactly the configured
tool pinned. Pass the array directly to a process-spawning API if you want to
launch it; do not join it into shell text. Policy profile mismatches and models
outside its allowlist fail closed.

The resulting managed run enforces the named policy and single model on AIX's
local gateway, with no route retry. It does not sandbox a tool: allowlist only
tools and tool configurations you trust to use that gateway. Managed run
re-resolves the selected profile from the configuration at execution time;
regenerate the vector after changing the config or its secret sources. A
preview's budget check is not a reservation or a provider billing cap.
