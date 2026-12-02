# Key rate limits and subscription quotas

```bash
aix quota work
aix quota --all
aix quota work --json
```

With no selection, `quota` follows the usual profile selection rules. `--all`
checks configured profiles with bounded concurrency, in profile-name order.
One unavailable profile does not hide other results. Inspect each row's
status in automation; exit zero means the report was produced, not that every
profile reported limits.

For API-key profiles, aix queries the authenticated key-info endpoint
(`GET /v1/key/info`, falling back to LiteLLM's `GET /key/info` when the
first route is missing). It never passes a key selector. It only reports key
RPM (requests per minute) and TPM (tokens per minute) explicitly present as
nonnegative integers in the response. These are reported key-level caps, not
effective limits after model, team, or provider restrictions are applied. See
[LiteLLM's rate limit documentation](https://docs.litellm.ai/docs/proxy/users#set-rate-limits)
and [virtual key information](https://docs.litellm.ai/docs/proxy/virtual_keys#spend-tracking).

`unavailable` means the gateway did not report a usable value or the lookup
could not complete. Missing or null values never imply unlimited quota.
`unsupported` means no compatible key-info route is available, or that the
metric does not apply to the authentication type. This is a read-only
metadata request: aix does not make an inference request and does not
persist quota data.

ChatGPT subscription profiles report subscription quota as unavailable, without
opening the auth store or contacting a subscription endpoint. No local usage
or budget number is used to infer live counters, remaining allowance, or
reset times. Use your account's official usage surface for those figures.

## Local Codex login

```bash
aix quota --codex
aix quota --codex --json
```

This opt-in mode uses the existing Codex login on the machine running aix
(including its configured `CODEX_HOME`, if set). It does not load an aix config
or select an aix profile (including via `AIX_PROFILE`), and cannot be combined
with a profile argument, `--profile`, or `--all`. In particular, it does not
report quotas for separate aix-managed ChatGPT sessions.

It requires a trusted `codex` on PATH. aix starts `codex app-server --listen
stdio://` and sends the documented `initialize`, `initialized`, and
[`account/rateLimits/read`](https://learn.chatgpt.com/docs/app-server)
messages. Codex may contact the account service using its existing login.
aix does not open Codex's auth files, request login, run inference, consume
reset credits, or store the response. It returns only the reported Codex
primary and secondary usage percentages, window durations (minutes), and
reset times (Unix seconds in JSON); missing or invalid fields are not
estimated. The process is stopped after the response, timeout (at most
15 seconds), or malformed/over-limit output. An unavailable report is not
evidence of unlimited quota or of a limit having reset.

## Claude Code subscription snapshots

For local Claude Code, set your [Claude Code status line command](https://code.claude.com/docs/en/statusline)
to `aix quota --claude-statusline`. Claude Code supplies the status-line JSON on
stdin. AIX reads only the documented five-hour and seven-day usage percentages
and reset timestamps. It does not open credentials, call a provider, save the
input, or print unrelated status-line data.

The numbers are the last supplied snapshot, not a fresh provider query.
Missing, invalid, and expired windows are `unknown`, not zero. With
`--json`, the quota envelope contains `source: "claude_code_statusline"`,
`freshness: "last_provided_snapshot"`, and `five_hour` and `seven_day` objects
with `status`, `used_percentage`, and `resets_at` (Unix seconds).

## Google Antigravity CLI subscription snapshot

Pass your local [Antigravity CLI status-line JSON](https://antigravity.google/docs/cli/statusline/)
on redirected stdin to `aix quota --antigravity-statusline`. For example,
`aix quota --antigravity-statusline --json < snapshot.json`. This offline,
explicit mode does not load an AIX profile, launch Antigravity, retrieve credentials,
contact a server, or write a cache. It reads a single object up to 64 KiB and ignores
unrelated fields such as the account email and transcript path. Raw status-line
payloads can contain private information; pipe them directly when possible.

The snapshot age is unknown. A valid future absolute `reset_time` is required
before showing a bucket's reported remaining fraction or amount.
An elapsed reset yields `expired`; a missing or invalid reset yields `unknown`.
A countdown alone cannot establish the reset time of an older snapshot, and
`disabled` buckets never show remaining values. This is not a live quota check.

## Watch mode

```bash
aix quota work --watch
aix quota --all --watch --interval 30s --count 3 --json
```

The first snapshot is immediate. Later snapshots wait 60 seconds by default,
or the explicit `--interval` (10 seconds to 60 minutes), after the preceding
snapshot completes. Requests never overlap between snapshots. Stop the watch
with Ctrl-C, or pass `--count` to stop after that many snapshots. Temporary
gateway failures are shown as unavailable and retried at the regular
interval. ChatGPT profiles never make a subscription endpoint request.

In JSON watch mode, stdout uses newline-delimited JSON: one compact envelope
per completed snapshot, adding the 1-based `data.sample` and UTC
`data.observed_at` timestamp to the usual report. Without `--watch`, the
one-shot output is unchanged.

Provider-specific snapshot modes cannot be combined with watch.
