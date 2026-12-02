# Reusable tasks

A task defines a local input program and the instruction to send with its output
to an explicitly selected or configured API-key profile. It is not a shell
macro, coding agent, or tool that applies suggestions.

```toml
[tasks.review]
input = ["git", "--no-pager", "diff", "--no-ext-diff", "--no-textconv", "--staged"]
prompt = "Review the supplied change. Report concrete correctness and test gaps."
profile = "work"
model = "smart"
```

```sh
aix task --list
aix task review --dry-run
aix task review
aix task review --json
```

`--list` and `--dry-run` do not execute input programs, load environment
files, resolve credentials, or contact the gateway. A dry run prints the exact
configured argument vector plus the selected profile, resolved model, and
input limit. To run a task, invoke it by name without `--dry-run`; the
configured program's stdout then becomes context sent to that profile's gateway
with the configured `prompt` and optional `system` message. Review the
potential contents before running a task, including diffs and logs that could
contain secrets. A missing input, unsuccessful program, non-UTF-8 output,
output exceeding 64 KiB, or a program taking longer than 15 seconds prevents
the inference request. The input program receives no stdin; stderr is
discarded. Standard output and the gateway's answer are not saved by aix.
The answer goes to stdout in the same format as `aix ask`.

Define tasks in the usual user configuration, or explicitly point to a trusted
file using an absolute `--config` or `AIX_CONFIG` path. aix does not discover
task configuration in the working directory. The trusted configuration must
name an absolute executable or a bare program from absolute PATH entries.
aix passes the configured argument vector directly rather than invoking a shell
to interpolate or expand it. Commands still run with the current working
directory and inherited environment: configure only programs you trust there,
and do not point to project-supplied executable scripts unless you trust them.
Windows batch files are not accepted as task executables.

A task's configured `profile` is fixed and overrides inherited
`AIX_PROFILE`; a conflicting explicit `--profile` is rejected. Without a
fixed profile the normal explicit, environment and default settings apply, but
task never opens an interactive profile picker. `model` uses normal alias
and profile/global default resolution. ChatGPT subscription targets are not
supported by this one-shot inference path.
