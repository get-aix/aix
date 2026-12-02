# JSON output and exit codes

The global `--json` flag is currently supported by `current`, `segment`, `profiles`, `capabilities`, `policies`, `policy`, `spend`, `quota`, `models`, `status`, `doctor`, `gate`, `usage`, `ask`, `cmd`, `fix`, `explain`, `prompt`, `task`, `runs`, and `auth status`. It can appear before or after the command. Existing JSON forms remain supported. Other commands with their own output options, such as `aix env --format json`, keep those existing formats; using the global `--json` flag with an unsupported command is a validation error.

JSON mode writes exactly one JSON document to stdout on success unless a watch mode explicitly documents newline-delimited output. Errors and diagnostics go to stderr, and a failed JSON command leaves stdout empty; `doctor` sends its failed-check report to stderr so callers can inspect the findings there. The envelope is owned by `aix`:

```json
{
  "schema_version": 1,
  "command": "profiles",
  "data": [
    { "name": "work", "label": "Work" }
  ]
}
```

`schema_version` is an integer that starts at `1`; `command` is the canonical command name. `current.data` contains `name`, `label`, and `source` (`flag`, `env`, `workspace`, `default`, or `none`); without a selection, `name` and `label` are `null`. With `current --explain --json`, a workspace selection also reports the configured `workspace` path. `segment.data` contains the exact `profile` name (or `null`) and `source`, without labels or budgets. `profiles.data` contains profile names and labels only. `spend.data` preserves the original spend/budget summary and adds the full budget object; `status.data.spend` holds the same budget object (see [Budget fields](#budget-fields)). `models.data` contains sorted `{ "id" }` entries and the requested `filter` (or `null` when no filter was used); `--detailed` adds metadata (see [Detailed models](#detailed-models)). `status.data` also includes profile and gateway-probe information. `doctor.data.checks` contains ordered check objects with `name`, `status`, `message`, and `duration_ms`; failed doctor reports go to stderr so automation can inspect the findings there. Cache source is `live`, `cache`, or `none`. `usage.data` contains a local date range, observed request/token metrics, daily and attribution breakdowns, and billing status as described in [Local usage](gateway.md#local-usage). `prompt --list` returns sorted `{ "name", "model", "has_system" }` entries without preset bodies; prompt execution returns the same resolved `model`, assistant `content`, and `usage` fields as `ask`. `runs.data` contains non-secret records only; `runs show` returns one complete record. These commands do not expose credentials, prompts, or raw upstream inference responses.

## Capabilities

`capabilities.data` contains `source: "configuration"` and a `profiles` array
sorted by name. Each row has `name`, `auth` (`api_key` or `chatgpt`),
`endpoint` (`profile`, `shared`, `unconfigured`, or `not_applicable`), a
`default_model` status, and a `capabilities` object. Its keys are
`model_discovery`, `model_pricing`, `inference`, `budget`, `quota`,
`rate_limits`, `usage`, and `token_counting`. Statuses are `configured`,
`unconfigured`, `runtime_dependent`, `local`, `unknown`, `not_supported`,
or `not_applicable`. No value asserts a live provider's readiness.

## Multi-profile status

`aix status --all --json` uses the same `status` envelope and schema version.
Instead of the single-profile data fields, `data.profiles` contains an
array ordered by profile name. Each row has `name` and `status`:

- `reachable` rows include `label`, `gateway` and `spend` (the same gateway
  and budget objects as single-profile status).
- `unsupported` and `failed` rows include a machine-readable `code`, such as
  `chatgpt_unsupported` or `gateway_auth_failed`, but no upstream response
  bodies or credential metadata.

Use each row's `status` to check for failed probes. An emitted report is a
successful command even when one or more rows failed. The single-profile JSON
shape does not change. With `--offline`, its `gateway.status` and
`gateway.authentication_status` are `not_checked` and
`gateway.latency_ms` is `null`. In an all-profile offline report,
a usable profile's row status is also `not_checked`, with the same
label, gateway, and spend fields as a reachable row.

## Spend history

`aix spend --history 7d --json` returns the usual `spend` envelope, with a
different `data` object: `profile`, `window_secs`, `coverage`, and
`snapshots`. Each snapshot has a UTC `observed_at` timestamp and a numeric
`key_spent_usd` cumulative counter. `coverage` is `observed_snapshots`,
`no_snapshots`, `cache_disabled`, or `local_history_unavailable`.
Snapshots are not daily costs or a complete transaction history. The
ordinary `aix spend --json` response is unchanged.

## Spend forecast

`aix spend --forecast --json` returns the usual `spend` envelope and a
`data.profile` plus a `data.status` of `estimated` or `insufficient_data`.
Estimated results include the observed date range, reset timestamp,
sample count, the last key spend and key budget, and a linear estimate
(`estimated_at_reset_usd`, `estimated_over_budget`). An unavailable estimate
contains a machine-readable `reason`, not a fabricated price or limit.

With `aix spend --compare --json`, `data.status` is `observed` or
`insufficient_data`. An observed result includes `observed_from`,
`observed_until`, `first_key_spent_usd`, `last_key_spent_usd`,
`observed_increase_usd` and `samples`. The increase is a difference between
observed cumulative counters within one known key-budget series, not a bill.

## All-profile doctor

`aix doctor --all --json` returns the `doctor` envelope and a `data` object
with `config_checks` plus a sorted `profiles` array. Each row has `name`,
`status` (`passed`, `failed`, or `unsupported`), and its diagnostic
`checks`. A completed report uses stdout and exits zero even with failed
profile rows. A shared config loading failure uses stderr, an empty
`profiles` array, and a config error exit.

## Doctor support reports

`aix doctor --report --json` returns the `doctor` envelope and an allowlisted
`data` object with `mode: "support_report"`, the aix version, OS, CPU
architecture, `config_status`, and an optional `inventory`.
`config_status` is `parsed`, `missing`, `unreadable`, or `invalid`; a parsed
config is not necessarily fully valid. `gateway_checks` and
`credential_checks` are `not_run`, not pass or fail. The inventory includes
counts and states but no names, labels, paths, or credentials.
This mode prints the report on stdout even if config parsing fails.

## Task workflows

`aix task --list --json` returns the sorted names. `aix task NAME --dry-run
--json` returns the configured input argument vector, resolved profile and
model, input limits, and whether stdout is sent when the task runs. An actual
task run uses the same `model`, `content`, and `usage` data as `ask`, with
`command: "task"`. It does not include raw command stdout as a separate field.
See [Tasks](tasks.md).

## Budget fields

`spend.data` keeps its original `{ "spend": 41.53, "max_budget": 100.0 }`
summary; `max_budget` is omitted when unlimited. The full budget object is
added beside those two fields, so a caller can read the budget without the
gateway probe that `status` performs. `status.data.spend` holds the same budget
object without the summary, profile, fingerprint, or gateway fields.

```json
{
  "schema_version": 1,
  "command": "spend",
  "data": {
    "spend": 159.04,
    "max_budget": 175.0,
    "status": "available",
    "key_spent_usd": 159.04,
    "remaining_usd": 15.96,
    "limited_by": "key",
    "layers": [
      {
        "scope": "key",
        "budget_usd": 175.0,
        "spent_usd": 159.04,
        "remaining_usd": 15.96,
        "period_start": "2026-11-01T00:00:00Z",
        "resets_at": "2026-12-01T00:00:00Z",
        "budget_duration": "1mo",
        "reset_source": "inferred_monthly"
      }
    ],
    "expires_at": null,
    "project_id": "proj-123",
    "cache": { "source": "cache", "age_seconds": 42, "fetched_at": "2026-11-19T14:29:40Z" },
    "profile": { "name": "work", "label": "Work" },
    "key_fingerprint": "9c1e0d6f2b7a4e58a3d0c6b1f4e2a7d95b8c3f0e1a6d2b4c7e9f0a3b5d8c1e2f",
    "gateway": { "gateway": "aihub", "provider": null, "detected_from": "response" }
  }
}
```

- `status` is `available`, `unsupported` (the gateway has no budget endpoint;
  exit code `0`), or `unavailable` (`status` only, when the budget lookup failed
  but the probe succeeded). When it is not `available`, the budget fields are
  `null`, `cache.source` is `none`, and `spend` and `max_budget` are absent.
- `layers[].resets_at` is when the layer's window resets (RFC 3339, UTC), and
  `budget_duration` is the window length (`7d`, `30d`, `1mo`, …). `reset_source`
  is `gateway` when the gateway reported the reset or the duration, or
  `inferred_monthly` when the gateway only reported a period start on the first
  of a month at midnight UTC and aix assumes a calendar-month window. All three
  are `null` when neither applies.
- `project_id` is the gateway's project identifier, or `null`.
- `cache.source` is `live`, `cache`, or `none`. `age_seconds` is `null` for live
  reads, and `fetched_at` is when the gateway answered.
- `key_fingerprint` (also in `status.data`) is a stable, non-secret identifier
  for the endpoint and key: the hex SHA-256 of a domain-separated encoding of
  the base URL and API key. Use it to tell keys apart or to key a caller-side
  cache; it cannot be reversed into the key.
- `gateway.gateway` and `gateway.provider` (also in `status.data.gateway`) come
  from the profile's `gateway`/`provider` config first, then from the gateway
  kind the budget endpoint reported, then from well-known hosts
  (`api.openai.com`, `api.anthropic.com`). `detected_from` is `config`,
  `response`, `base_url`, or `null`.

Gateway-reported budget exhaustion uses exit code `6`; failed JSON commands
leave stdout empty and report the error on stderr.

### Spend watch snapshots

`aix spend --watch --json` emits one compact JSON envelope per completed
snapshot, adding the 1-based `data.sample` and RFC 3339 UTC
`data.observed_at`. An unavailable snapshot may additionally contain a
redacted `data.error_code`; it does not print the upstream error body.
See [Watch current spend](gateway.md#watch-current-spend).

## Quota reports

`quota.data.profiles` is an array of rows with `profile`, `auth_type`,
`subscription`, and `key_rate_limits`. The latter contains `status`, `source`
(`key_info` when a response was interpreted, otherwise `null`),
`requests_per_minute`, and `tokens_per_minute`. Missing or unrecognized caps
are `null`, never zero or unlimited by assumption. A row is `available` if
any key cap was reported, `unavailable` if none could be read, or
`unsupported` if no supported route or authentication type applies.
`subscription` is currently `unavailable` for ChatGPT profiles and
`unsupported` for API-key profiles. `quota --watch --json` emits one compact
envelope per line, adding the 1-based `data.sample` and the RFC 3339 UTC
`data.observed_at` timestamp. See [Quota](quota.md).

`quota --codex` instead returns `source: "codex_app_server"`,
`scope: "local_codex_login"`, `status`, optional `reason`, and `windows`.
The nullable `windows.primary` and `windows.secondary` each contain
`used_percent`, `window_duration_minutes`, and `resets_at_unix_seconds` when
reported. This explicitly separate mode does not query aix profiles.

## Detailed models

`aix models --detailed --json` keeps `models[].id` and `filter` and adds
metadata to each entry, plus `wildcard_routes`, `sources`, and `cache`:

```json
{
  "schema_version": 1,
  "command": "models",
  "data": {
    "models": [
      {
        "id": "claude-opus-5-5",
        "route": "claude-opus-5-5*",
        "mode": "chat",
        "provider": "google",
        "display_name": null,
        "deployments": 1,
        "context_tokens": 1000000,
        "max_output_tokens": 128000,
        "capabilities": {},
        "reasoning": { "efforts": ["low", "medium", "high", "xhigh", "max"], "default_effort": null },
        "pricing": {
          "input_per_million": 4.0,
          "output_per_million": 20.0,
          "cache_read_per_million": 0.2,
          "cache_write_per_million": 5.0
        }
      }
    ],
    "filter": null,
    "wildcard_routes": ["openai/*"],
    "sources": { "model_info": true, "model_group_info": false },
    "cache": { "source": "live", "age_seconds": null, "fetched_at": "2026-11-19T17:04:07Z" }
  }
}
```

- `route` is the gateway route when it differs from `id` (a passthrough
  wildcard); send `id` as the model.
- `mode` is reported as-is (`chat`, `responses`, `embedding`,
  `image_generation`, …), so callers choose which modes to offer. Every listed
  model is included.
- `capabilities` holds the gateway's `supports_*` flags without the prefix
  (`vision`, `function_calling`, `pdf_input`, …), excluding reasoning flags.
- `reasoning` is `null` when the model does not reason. `efforts` is ordered
  `none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, and is empty when
  the model reasons without an effort setting.
- `pricing` is USD per million tokens; it and each of its fields are `null`
  when unknown or when deployments disagree.
- `deployments` is `0` when the gateway has no metadata for a listed ID.

## Errors

By default a failed command writes human-readable text to stderr. Pass the
global `--error-format json` to get one JSON line instead, for any command
(including `aix env --format json` and argument errors that clap rejects):

```json
{"schema_version":1,"command":"status","error":{"code":"profile_not_found","category":"config","exit_code":2,"message":"profile \"missing\" is not defined\n\nAvailable profiles:\n  work"}}
```

`category` names the exit code (`internal`, `config`, `secret`,
`authentication`, `network`, `budget`, or `timeout`). `message` is the same
text the human format prints. `code` is stable and only gains new values;
treat an unknown code like its category. `doctor` and `gate` keep writing their
failed-check report to stderr.

| `code` | Meaning |
|---|---|
| `config_not_found` | No config file was found |
| `profile_not_found` | The named profile is not defined |
| `no_profile_selected` | No profile argument, `AIX_PROFILE`, workspace match, or `default_profile`, and no picker |
| `selection_cancelled` | The interactive picker was cancelled |
| `chatgpt_unsupported` | The command needs an API-key profile, or the profile is not a ChatGPT profile |
| `chatgpt_tool_unsupported` | The tool is not configured to use ChatGPT-plan credentials |
| `chatgpt_login_required` | ChatGPT credentials are missing or invalid; run `aix auth login` |
| `chatgpt_auth_failed` | ChatGPT sign-in or token refresh failed |
| `auth_store_unavailable` | Local ChatGPT credential storage could not be read or written |
| `secret_unavailable` | The API key could not be resolved from its secret source |
| `gateway_auth_failed` | The gateway answered HTTP 401 or 403 |
| `budget_exceeded` | The gateway answered HTTP 402 |
| `gateway_rate_limited` | The gateway answered HTTP 429 |
| `gateway_http_error` | The gateway answered another HTTP error |
| `gateway_protocol_error` | The gateway answered with an unexpected payload |
| `gateway_timeout` | The request exceeded `--timeout` |
| `gateway_unreachable` | The request failed before an HTTP answer |
| `prompt_not_found`, `policy_not_found`, `run_not_found` | The named item does not exist |
| `policy_violation`, `policy_duration_reached` | A run policy refused or stopped the run |
| `executable_not_found` | The tool or command to launch was not found |
| `json_unsupported` | `--json` was used with a command that has no JSON output |
| `command_removed` | The command was removed from aix |
| `doctor_checks_failed`, `gate_checks_failed` | Reserved; these commands print their own report |
| `invalid_arguments` | Command-line arguments were rejected (`command` is `aix`) |
| `invalid_input` | Other configuration or input validation failures |
| `internal` | Anything else |

## Exit codes

Process exit codes are stable:

| Code | Meaning |
|---:|---|
| `0` | Success |
| `1` | Uncategorized or internal failure |
| `2` | CLI or configuration validation failure |
| `3` | Secret resolution failure |
| `4` | Authentication or authorization failure |
| `5` | Network or gateway failure |
| `6` | Gateway-reported budget or policy failure |


### Segment budget observations

`aix segment --format budget --json` adds `data.budget` with `status` equal to
`observed`, `stale`, or `unavailable`. Only `observed` contains
`remaining_usd` and a UTC `observed_at`. An observed amount is a signed value
from an explicitly published key-budget snapshot, not a balance fetched just
now. The ordinary `segment --json` schema is unchanged.
