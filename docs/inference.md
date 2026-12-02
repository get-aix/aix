# One-shot inference

Model names and aliases resolve through the [model configuration](configuration.md#model-defaults-and-aliases).

`aix ask` sends one instruction and any explicitly supplied text context to the selected profile's OpenAI-compatible `/v1/chat/completions` endpoint. `aix prompt NAME` sends the configured preset instruction, optional system message, and explicit context through the same inference pipeline. Neither command caches prompts or responses.

```sh
# Diagnose a service log; stdin becomes explicit context.
journalctl -u nginx -n 100 | aix ask "Identify the likely failure and suggest the next diagnostic step"

# Summarize a document from a pipe.
cat contract.txt | aix ask "Summarize the obligations and deadlines"

# Add one or more explicitly named files as context.
aix ask --file notes.md "Turn these notes into a concise summary"

# Select a profile and model alias.
aix --profile work ask --model smart "Explain TCP slow start"
```

The optional `--system TEXT` is sent as the only system message. Repeated `--file PATH` values are sent after piped stdin, in command-line order, with file boundaries that include each supplied path. If there is no instruction, non-empty piped stdin becomes the user message; file context alone requires an instruction. By default, `aix ask` does not start an interactive chat.

Input to `ask` and `prompt` is sent to the configured gateway. Only the instruction, non-TTY stdin, and paths passed through `--file` are read. **aix does not inspect the current project or coding harness, inspect Git state, discover neighboring files, or infer project context.** These are domain-agnostic inference commands; pipes and files are ordinary user-supplied context.

Human output contains only the assistant's text and a trailing newline. Use `--json` for the stable aix JSON envelope, which includes the resolved model, assistant content, and token usage (null when the gateway omits a field).

Use `aix ask --raw` for exactly the assistant text (no added newline); it cannot
be combined with `--json`. Use `aix ask --stats` to print the selected model,
elapsed request time and gateway-reported token counts to stderr. Stats can be
combined with raw or JSON output, leaving stdout unchanged. Missing counts are
shown as unavailable; aix does not estimate tokens or costs.

```sh
aix ask --raw --stats "Output only the identifier" > identifier.txt
aix ask --json --stats "Summarize this request" | jq '.data.content'
```

Use `aix ask --stream` to print text deltas immediately from an
OpenAI-compatible event stream. It works with `--raw`, but not with `--json`.
A failed stream may already have written partial text to stdout; scripts should
check the exit status. With `--stats`, aix asks for usage using
`stream_options.include_usage`; omit `--stats` if the gateway rejects that
optional request field. Streaming does not persist any conversation.

```sh
aix ask --stream "Explain TCP slow start"
```

### Temporary conversations

Use `aix ask --interactive` for a short conversation in one process. Enter one
user message per line; optional positional text starts the first turn.
Blank lines are ignored, and EOF (Ctrl+D in most Unix shells) ends the
conversation. Prompts are shown on stderr only when reading a terminal.

Each request sends the previous messages of this session back to the same
configured gateway. History is kept in memory only: aix writes no session
file and cannot resume after exit. The gateway may retain what you send
according to its own policy. Sessions are limited to 64 KiB per input line,
1 MiB of conversation text, and 64 turns. An input over these bounds fails
without sending it. For one-shot mode, omit `--interactive`.

```sh
aix ask --interactive "Help me understand these build errors"
```

`--interactive` supports `--system`, `--model`, and `--stats`, but cannot be
combined with `--file`, `--stream`, `--raw`, or `--json`.

### Named local conversations (opt-in)

```sh
aix ask --session notes "Help me outline my notes"
aix ask --continue notes "Make the outline shorter"
aix ask --clear-session notes
```

On Unix, these explicit flags start, continue, or remove a named local
conversation. Use names with 1–64 lowercase letters, digits, hyphens, or
underscores, starting with a letter or digit. Creating a name that already
exists fails instead of implicitly resuming or replacing it. Named calls
send only the explicit positional instruction and, for continuation, saved
messages; stdin and file context are not read. Named calls cannot use
`--interactive` or `--stream`. Use the separate RAM-only `--interactive`
mode when you do not want local data retention.

Saved conversations are **plaintext** in private owner-only files at
`<local data>/aix/ask-sessions` (for example
`~/.local/share/aix/ask-sessions` on Linux with default XDG paths).
They are not saved as part of ordinary `aix ask`. Continuing sends the
saved conversation to the same resolved profile, endpoint, credential,
and model. A change to any of them is refused before sending saved
content, and named calls do not follow HTTP redirects. The gateway may
retain what it receives according to its own policy.

A session expires 24 hours after its last saved turn and is removed when
you try to continue it. Unused expired files are not proactively deleted;
clear them explicitly when no longer needed. The store permits 32 named
sessions, 32 turns per conversation, up to 1 MiB of message text, and up to
2 MiB of serialized data per session. Clearing removes the local file,
not provider logs or backup copies.

## Reusable prompt presets

Define named instructions under `[prompts.<name>]` to reuse them with `aix prompt`:

```toml
[prompts.summarize]
prompt = "Summarize the supplied material clearly and concisely."

[prompts.diagnose]
prompt = "Analyze the supplied diagnostic output and suggest the next verification step."
system = "Be precise and distinguish evidence from inference."
model = "smart"

[prompts.extract-actions]
prompt = "Extract concrete actions, owners, dates, and unresolved questions from the supplied notes."

# An optional user-defined code-oriented preset is ordinary prompt text too.
[prompts.review-code]
prompt = "Review the supplied change for correctness, regressions, and security issues."
```

`prompt` is required and non-empty. `system` and `model` are optional and must
be non-empty when present. A model can be an alias or raw model ID. Selection
uses `--model`, then the preset's model, then the selected profile's default,
then the global default. Aliases resolve through the same model configuration
as `aix ask`.

```sh
# Presets are user-defined; aix ships no prompt catalog.
aix prompt --list
aix prompt --json --list

# Only explicitly piped or named-file context is supplied.
cat meeting-notes.txt | aix prompt summarize
journalctl -u nginx -n 100 | aix prompt diagnose
aix prompt extract-actions --file notes.txt
git diff | aix prompt review-code --model smart
```

`--file` can be repeated. Stdin and files are passed as opaque context with the
same boundaries and ordering as `aix ask`. Preset text is sent literally: there
is no template substitution, shell execution, or environment expansion. Listing
sorts names and shows only model overrides; JSON entries contain `name`,
`model`, and `has_system`, never prompt or system bodies. Presets do not inspect
the working directory, Git state, project files, or a coding harness.

Home Manager exposes the same settings declaratively:

```nix
programs.aix.prompts = {
  summarize.prompt = "Summarize the supplied material clearly and concisely.";
  diagnose = {
    prompt = "Analyze the supplied diagnostic output.";
    system = "Distinguish evidence from inference.";
    model = "smart";
  };
};
```
