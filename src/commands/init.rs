use crate::cli::Shell;
use crate::error::AixError;
use color_eyre::Result;

pub fn run(shell: Shell, capture_last: bool) -> Result<()> {
    if capture_last && !matches!(shell, Shell::Bash) {
        return Err(AixError::ShellAssistantInput(
            "last-command capture currently supports Bash only",
        )
        .into());
    }
    print!("{}", integration(shell));
    if capture_last {
        print!("{BASH_CAPTURE_LAST}");
    }
    Ok(())
}

fn integration(shell: Shell) -> &'static str {
    match shell {
        Shell::Sh => POSIX_SH,
        Shell::Bash => BASH,
        Shell::Zsh => ZSH,
        Shell::Fish => FISH,
        Shell::Nu => NU,
        Shell::Powershell => POWERSHELL,
    }
}

const POSIX_SH: &str = r#"aix() {
  if [ "${1-}" = "use" ]; then
    shift
    __aix_use_code=$(command aix use --shell sh "$@")
    __aix_use_status=$?
    if [ "$__aix_use_status" -eq 0 ]; then
      eval "$__aix_use_code"
      __aix_use_status=$?
    fi
    set -- "$__aix_use_status"
    unset __aix_use_code __aix_use_status
    return "$1"
  fi
  command aix "$@"
}
"#;

const BASH: &str = r#"aix() {
  if [ "${1-}" = "use" ]; then
    shift
    __aix_use_code=$(command aix use --shell bash "$@")
    __aix_use_status=$?
    if [ "$__aix_use_status" -eq 0 ]; then
      eval "$__aix_use_code"
      __aix_use_status=$?
    fi
    set -- "$__aix_use_status"
    unset __aix_use_code __aix_use_status
    return "$1"
  fi
  if [ "${__aix_track_enabled-}" = 1 ]; then
    local __aix_arg __aix_after_option= __aix_diagnostic=
    for __aix_arg in "$@"; do
      if [ -n "$__aix_after_option" ]; then
        __aix_after_option=
        continue
      fi
      case "$__aix_arg" in
        --) break ;;
        --profile|-p|--timeout|--config|--error-format|--model)
          __aix_after_option=1 ;;
        --*=*|-p?*|--json|--non-interactive|--stdin) ;;
        fix|explain) __aix_diagnostic=1 ;;
        --last)
          if [ -n "$__aix_diagnostic" ]; then
            AIX_TRACKED_COMMAND="${__aix_track_command-}" AIX_TRACKED_EXIT="${__aix_track_exit-}" command aix "$@"
            return $?
          fi ;;
        *) [ -n "$__aix_diagnostic" ] || break ;;
      esac
    done
  fi
  command aix "$@"
}
"#;

const BASH_CAPTURE_LAST: &str = r#"
unset __aix_track_enabled __aix_track_command __aix_track_exit
__aix_track_enabled=1
aix-track() {
  if [ "$#" -eq 0 ]; then
    printf '%s\n' 'Usage: aix-track COMMAND [ARGUMENT ...]' >&2
    return 2
  fi
  local __aix_name="$1" __aix_status
  if "$@"; then
    __aix_status=0
  else
    __aix_status=$?
  fi
  # Only keep a short bare command name, never a path, argument, or expansion.
  if [[ "${#__aix_name}" -le 64 && "$__aix_name" =~ ^[A-Za-z0-9][A-Za-z0-9._+-]*$ ]]; then
    __aix_track_command="$__aix_name"
  else
    __aix_track_command=""
  fi
  __aix_track_exit="$__aix_status"
  return "$__aix_status"
}
"#;

const ZSH: &str = r#"aix() {
  if [ "${1-}" = "use" ]; then
    shift
    __aix_use_code=$(command aix use --shell zsh "$@")
    __aix_use_status=$?
    if [ "$__aix_use_status" -eq 0 ]; then
      eval "$__aix_use_code"
      __aix_use_status=$?
    fi
    set -- "$__aix_use_status"
    unset __aix_use_code __aix_use_status
    return "$1"
  fi
  command aix "$@"
}
"#;

const FISH: &str = r#"function aix
    if test "$argv[1]" = use
        set --local use_args $argv[2..-1]
        set --local use_code (command aix use --shell fish $use_args)
        or return $status
        eval $use_code
    else
        command aix $argv
    end
end
"#;

const NU: &str = r#"def --env --wrapped aix [...args] {
    if ($args | is-empty) {
        ^aix ...$args
    } else if ($args | first) == "use" {
        let result = (^aix use --format json ...($args | skip 1) | complete)
        if $result.exit_code != 0 {
            print -e $result.stderr
            $env.LAST_EXIT_CODE = $result.exit_code
            return
        }
        let selection = ($result.stdout | from json)
        if $selection.AIX_PROFILE == null {
            hide-env --ignore-errors AIX_PROFILE
        } else {
            $env.AIX_PROFILE = $selection.AIX_PROFILE
        }
    } else {
        ^aix ...$args
    }
}
"#;

const POWERSHELL: &str = r#"function aix {
    if ($args.Count -gt 0 -and $args[0] -eq 'use') {
        $useArgs = @($args | Select-Object -Skip 1)
        $aixExecutable = (Get-Command aix -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
        $useScript = & $aixExecutable use --shell powershell @useArgs
        if ($LASTEXITCODE -ne 0) { return }
        Invoke-Expression ($useScript -join [Environment]::NewLine)
    } else {
        $aixExecutable = (Get-Command aix -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
        & $aixExecutable @args
    }
}
"#;
