# Shell integration

This page covers selecting a profile for the current shell (`aix init` / `aix use` / `aix current`), exporting credentials explicitly with `aix env`, and running commands or a subshell with a profile via `aix exec` and `aix shell`.

## Profile switching

Install the lightweight shell wrapper once. It intercepts `aix use` to set only
`AIX_PROFILE` in the current shell; every other invocation is passed to the aix
binary unchanged. Switching profiles checks profile names only and does not
resolve API keys, base URLs, or custom profile variables.

### POSIX sh / bash / zsh

```sh
# Pick the shell matching your current session.
eval "$(command aix init zsh)"

aix use work
aix current                 # prints: work
aix current --format short  # same one-line output, suitable for prompts
aix use --clear             # unsets AIX_PROFILE
```

Use `command aix init sh` or `command aix init bash` for those shells.

### Fish

```fish
command aix init fish | source
aix use work
aix current
```

### Nushell

Nushell's `source` command needs a file path, so save the generated wrapper once:

```nu
mkdir ~/.config/aix
^aix init nu | save --force ~/.config/aix/init.nu
source ~/.config/aix/init.nu

aix use work
aix current
```

### PowerShell

```powershell
aix init powershell | Invoke-Expression
aix use work
aix current
```

`aix current --json` uses the standard JSON envelope and returns `name`, `label`,
and `source` (`flag`, `env`, `workspace`, `default`, or `none`) in `data`. If no valid profile is
selected, human output is `none` and the JSON `name` and `label` are `null`.

Without shell initialization, `aix use work` prints a POSIX `sh` assignment;
source or eval that output in the current shell if desired. The shell wrapper
selects the correct output format explicitly. Direct calls can choose one with
`--shell sh|bash|zsh|fish|nu|powershell`; `--format json` prints an object with
`AIX_PROFILE` set to the selected name or `null` when cleared. For example:

```sh
aix use work --shell fish
aix use --clear --shell fish
```

## Prompt segment

Use `aix segment` in a shell prompt instead of resolving credentials or doing
a network-dependent budget check on each render:

```sh
aix segment                  # [work]
aix segment --format profile # work
aix segment --format json    # standard JSON envelope; exact profile and source
```

The selection follows `--profile`, `AIX_PROFILE`, the closest configured
workspace, then the default profile. No selection yields empty text (or
`profile: null` in JSON). Human output replaces characters other than letters,
numbers, `-`, `_`, and `.` with underscores so it can be used as prompt text.
The JSON output preserves the exact configured name. Do not evaluate the JSON
as shell code.

Normal segment rendering only reads the main config. It never fetches a budget
online, runs credential commands, resolves labels, or loads env files.

For a separate, optional budget segment, publish an observation explicitly:

```sh
aix spend --publish-segment
aix segment --format budget
aix segment --format budget --json
```

Publication forces a live spend lookup and saves just the observed key-budget
amount and timestamps. The amount is not a current balance. The offline
segment only displays it for the same profile and unchanged config, and only
until the known reset or 15 minutes after publication, whichever comes first.
A shorter non-zero cache TTL takes precedence. Expired and missing records
produce `stale` and `unavailable` respectively, without a dollar amount.
Credentials and gateway URLs are not stored in these records. `aix cache clear`
removes them.

Only statically configured API-key and gateway sources can be safely bound
offline. Dynamic credential or endpoint sources, disabled caching, and
unknown key-budget windows produce no amount. Do not move credentials from
a secret manager into config merely to enable this display.

Example Starship custom module:

```toml
[custom.aix]
command = "aix segment --format profile"
when = "command -v aix >/dev/null 2>&1"
format = '[$output]($style) '
```

## Command suggestions

`aix cmd` sends your explicit instruction to the AI gateway selected by your
profile and prints one command as text. It never executes, copies, evaluates,
or inserts the suggestion into your shell. Review it before running anything.

```sh
aix cmd "find files larger than 500 MiB under the current directory"
aix cmd --shell bash --model fast "show the five processes using the most memory"
aix cmd --json "print the working directory"
```

The default dialect is POSIX `sh`; use `--shell` to choose another supported
shell. The command does not read shell history, stdin, or project files.
Do not include credentials or private data in the instruction. A multiline
response, terminal control sequence, or unsupported suggestion is rejected
instead of being printed. JSON uses the standard inference response envelope
with the command suggestion in `data.content`.

## Explain or diagnose a terminal excerpt

`aix fix` and `aix explain` accept either a text argument or explicit
`--stdin`. They send at most 16 KiB of selected UTF-8 input to the gateway
for your profile. Neither reads shell history, opens logs automatically, or executes a
suggested fix. A Bash-only opt-in metadata mode is explained below.

```sh
aix explain "git status --short --branch"
aix fix "error: could not locate the configuration file"
# With an already reviewed excerpt:
aix fix --stdin < reviewed-error.txt
```

Check or redact log excerpts before sending them. Input and output are not
stored by these commands; the selected gateway has its own data and logging
policies. JSON reports use the same inference envelope as `aix ask`.


### Diagnose an explicitly tracked command in Bash

Bash can keep one command's **name and exit code** in the current shell.
Opt in for this shell and prefix only commands you want to track:

```bash
eval "$(command aix init bash --capture-last)"
aix-track ls ./missing
aix fix --last
aix explain --last
# Optionally add an excerpt that you've reviewed and redacted:
aix fix --last --stdin < reviewed-error.txt
```

`aix-track` runs the command you explicitly supplied, passes its output
straight through, and returns its exit code. It does not invoke an AI
service. It tracks only commands prefixed with `aix-track`, not every
command typed in your shell. It keeps one short, bare command name
(or omits the name for a path or unusual name) and the exit code in
unexported shell variables. It does not inspect history, args, environment,
output, or the working directory, and does not write these values to disk.
Your shell's own ordinary history behavior is unchanged.

Only `aix fix --last` or `aix explain --last` sends the recorded name and
code to the selected gateway. Extra context is sent only if you pass it as
text or explicitly select `--stdin`. Neither command executes the suggested
steps. Another tracked command replaces the record; exiting the shell clears
it. This integration is Bash-only; explicit excerpt mode works in other
supported shells.
## Explicit credential export with `aix env`

`aix env` is available for workflows that intentionally need credential
variables in the current shell. Unlike `aix use`, it resolves and prints those
credentials.

### POSIX sh / bash / zsh

```sh
# Emit and eval (current shell)
eval "$(aix env work)"

# Explicitly request sh format
eval "$(aix env work --format sh)"

# Use default profile
eval "$(aix env)"
```

### Nushell

```nu
# JSON is the simplest approach — no temp file needed
aix env work --format json | from json | load-env

# Alternatively, use the Nushell format and source a file
# (source requires a literal path, so save first)
aix env work --format nu | save --force /tmp/aix-env.nu
source /tmp/aix-env.nu
```

### Fish

```fish
# Fish format uses set -x KEY 'value' syntax
aix env work --format fish | source
```

> **Note:** `eval (aix env work --format fish)` does **not** work. Fish command substitution splits output on newlines into separate list elements, and `eval` then joins them with spaces — collapsing all the `set -x` lines into a single malformed `set` call. Use `| source` instead.

### PowerShell

```powershell
# PowerShell format uses $env:KEY = 'value' syntax
aix env work --format powershell | Invoke-Expression
```

### Windows Command Prompt (cmd.exe)

```cmd
REM Save to a temp file and call it in the current session
aix env work --format cmd > "%TEMP%\aix-env.cmd" && call "%TEMP%\aix-env.cmd"

REM Use default profile
aix env --format cmd > "%TEMP%\aix-env.cmd" && call "%TEMP%\aix-env.cmd"
```

> **Note:** Values containing `%` are safe — the output doubles them to `%%` so `SET` interprets them correctly. Values containing `"` use a `""` encoding that works on modern Windows 10/11 cmd.exe but is not guaranteed on all NT versions. If your API key or base URL contains a literal double-quote (rare in practice), use `--format powershell` instead.

### Inspect without loading (JSON)

```bash
# Useful for scripting or debugging — outputs a JSON object
aix env work --format json | jq .
```

`aix env` also exports `AIX_GATEWAY_KIND` (for example `litellm` or `aihub`)
in every format when the kind is known: from the endpoint's `gateway` config,
from a budget response already in the cache, or from a well-known host. It
never contacts the gateway to find out, and a profile `env` entry with the same
name wins. The variable is omitted when the kind is unknown.

## Running commands with a profile

For launching AI tools such as `claude`, `codex`, or `opencode`, see [Running AI tools](tools.md). `aix exec` and `aix shell` below are the generic, stateless wrappers; use [`aix run`](runs.md) when you need run history.

### `aix exec` — one-shot command

Run any command with the profile environment set. Arguments after `--` are passed through unchanged.

```bash
# Run curl with work credentials
aix exec work -- curl -s https://ai-hub.example.com/health

# Use default profile
aix exec -- my-ai-tool --prompt "Hello"

# Dry-run: print what would run without running it (no secrets in output)
aix exec work --dry-run -- my-ai-tool
```

### `aix shell` — interactive shell session

Opens an interactive shell with the profile environment pre-loaded. Shell detection order: `$SHELL` env var → `NU_VERSION` (Nushell, if on `$PATH`) → `sh` fallback.

```bash
# Work profile
aix shell work

# Default profile
aix shell

# See what shell would be launched
aix shell work --dry-run
```
