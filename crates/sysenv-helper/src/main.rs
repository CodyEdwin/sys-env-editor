//! `sysenv-helper`: the small privileged boundary for SysEnv Editor.
//!
//! The GTK app launches this binary through `pkexec` and sends exactly one
//! JSON [`ApplyRequest`] on stdin. The helper validates the request, checks the
//! current file digest, writes a private backup and atomically replaces
//! `/etc/environment`, then prints one JSON [`HelperResponse`].

use std::env;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use sysenv_core::helper::{
    apply_system_request, response_for_error, ApplyRequest, HelperResponse, EXIT_INVALID, EXIT_IO,
    EXIT_OK, EXIT_PERMISSION,
};
use sysenv_core::{MAX_FILE_BYTES, SYSTEM_BACKUP_DIR, SYSTEM_ENV_PATH};

/// Upper bound for stdin. JSON encoding can double characters such as
/// newlines, tabs, quotes and backslashes, so allow three times the maximum
/// file size plus request-envelope overhead.
const MAX_STDIN_BYTES: u64 = (MAX_FILE_BYTES * 3 + 64 * 1024) as u64;
/// Number of system backups retained after a successful change.
const RETAIN_BACKUPS: usize = 10;

fn main() -> ExitCode {
    let code = run();
    // Exit codes are small positive integers defined in sysenv-core.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    ExitCode::from(code as u8)
}

fn run() -> i32 {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    if args.len() == 1 {
        if args[0] == "--version" || args[0] == "-V" {
            println!("sysenv-helper {}", env!("CARGO_PKG_VERSION"));
            return EXIT_OK;
        }
        if args[0] == "--help" || args[0] == "-h" {
            print_help();
            return EXIT_OK;
        }
    }
    if !args.is_empty() {
        return emit(
            &HelperResponse::failure(
                "invalid_request",
                "sysenv-helper takes no arguments; send a version-1 ApplyRequest as JSON on stdin",
            ),
            EXIT_INVALID,
        );
    }

    // Root invocations always use the fixed system paths; environment
    // overrides are honored only for non-root test runs against files the
    // caller could already write. This means even a leaked environment through
    // pkexec cannot redirect a privileged write.
    let (target, backup_dir) = match resolve_paths(
        is_effective_root(),
        env_path("SYSENV_HELPER_ENV_FILE"),
        env_path("SYSENV_HELPER_BACKUP_DIR"),
    ) {
        Ok(paths) => paths,
        Err(message) => {
            return emit(
                &HelperResponse::failure("permission", message),
                EXIT_PERMISSION,
            );
        }
    };

    let mut input = Vec::new();
    let read_result = io::stdin()
        .lock()
        .take(MAX_STDIN_BYTES + 1)
        .read_to_end(&mut input);
    if let Err(error) = read_result {
        return emit(
            &HelperResponse::failure("io", format!("could not read stdin: {error}")),
            EXIT_IO,
        );
    }
    if input.len() as u64 > MAX_STDIN_BYTES {
        return emit(
            &HelperResponse::failure("invalid_request", "request body is too large"),
            EXIT_INVALID,
        );
    }

    let result = ApplyRequest::parse(&input)
        .and_then(|request| apply_system_request(&request, &target, &backup_dir, RETAIN_BACKUPS));
    match result {
        Ok(outcome) => emit(&HelperResponse::success(&outcome), EXIT_OK),
        Err(error) => {
            let (response, exit_code) = response_for_error(&error);
            emit(&response, exit_code)
        }
    }
}

fn env_path(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Resolves the target and backup paths for the current privilege level.
///
/// - Root: always `/etc/environment` and `/var/backups/sysenv-editor`, ignoring
///   `SYSENV_HELPER_ENV_FILE` and `SYSENV_HELPER_BACKUP_DIR`.
/// - Non-root: only permitted as a test mode when `SYSENV_HELPER_ENV_FILE` is
///   set; the caller can only write files its own account already controls.
fn resolve_paths(
    is_root: bool,
    env_file_override: Option<PathBuf>,
    backup_dir_override: Option<PathBuf>,
) -> Result<(PathBuf, PathBuf), &'static str> {
    let default_target = PathBuf::from(SYSTEM_ENV_PATH);
    let default_backup = PathBuf::from(SYSTEM_BACKUP_DIR);
    if is_root {
        return Ok((default_target, default_backup));
    }
    let Some(target) = env_file_override else {
        return Err("sysenv-helper must be run as root (normally through pkexec)");
    };
    Ok((target, backup_dir_override.unwrap_or(default_backup)))
}

/// Reads the effective UID from `/proc/self/status` without unsafe code.
fn is_effective_root() -> bool {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return false;
    };
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|fields| fields.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u32>().ok())
        == Some(0)
}

fn emit(response: &HelperResponse, exit_code: i32) -> i32 {
    let Ok(bytes) = response.to_json_line() else {
        return EXIT_IO;
    };
    let mut stdout = io::stdout().lock();
    if stdout
        .write_all(&bytes)
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return EXIT_IO;
    }
    exit_code
}

fn print_help() {
    println!(
        "\
sysenv-helper {version}

Privileged helper for SysEnv Editor. It is normally started by sysenv-editor
through pkexec and must not be run directly except for diagnostics.

Usage:
  sysenv-helper                 Read one ApplyRequest JSON object from stdin and apply it
  sysenv-helper --version       Print version information
  sysenv-helper --help          Show this help

The helper writes {env_file} atomically, creates a private backup in
{backup_dir}, verifies the caller's SHA-256 snapshot before writing and prints a single JSON response.
",
        version = env!("CARGO_PKG_VERSION"),
        env_file = SYSTEM_ENV_PATH,
        backup_dir = SYSTEM_BACKUP_DIR,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdin_cap_covers_worst_case_json_escaped_max_file() {
        // Content at the file-size limit can double under JSON escaping; the
        // cap must still leave envelope headroom on top of that.
        let worst_case_json = (MAX_FILE_BYTES as u64) * 2;
        assert!(MAX_STDIN_BYTES >= worst_case_json + 64 * 1024);
    }

    #[test]
    fn root_always_uses_fixed_system_paths() {
        let overrides = (
            Some(PathBuf::from("/tmp/evil-environment")),
            Some(PathBuf::from("/tmp/evil-backups")),
        );
        let (target, backups) =
            resolve_paths(true, overrides.0.clone(), overrides.1.clone()).unwrap();
        assert_eq!(target, PathBuf::from(SYSTEM_ENV_PATH));
        assert_eq!(backups, PathBuf::from(SYSTEM_BACKUP_DIR));

        let (target, backups) = resolve_paths(true, None, None).unwrap();
        assert_eq!(target, PathBuf::from(SYSTEM_ENV_PATH));
        assert_eq!(backups, PathBuf::from(SYSTEM_BACKUP_DIR));
    }

    #[test]
    fn non_root_without_override_is_refused_before_reading_stdin() {
        let error = resolve_paths(false, None, Some(PathBuf::from("/tmp/backups"))).unwrap_err();
        assert!(error.contains("must be run as root"));
    }

    #[test]
    fn non_root_test_mode_uses_explicit_paths() {
        let (target, backups) = resolve_paths(
            false,
            Some(PathBuf::from("/tmp/helper-test/environment")),
            Some(PathBuf::from("/tmp/helper-test/backups")),
        )
        .unwrap();
        assert_eq!(target, PathBuf::from("/tmp/helper-test/environment"));
        assert_eq!(backups, PathBuf::from("/tmp/helper-test/backups"));
    }

    #[test]
    fn non_root_test_mode_without_backup_override_uses_default_backup() {
        let (target, backups) = resolve_paths(
            false,
            Some(PathBuf::from("/tmp/helper-test/environment")),
            None,
        )
        .unwrap();
        assert_eq!(target, PathBuf::from("/tmp/helper-test/environment"));
        assert_eq!(backups, PathBuf::from(SYSTEM_BACKUP_DIR));
    }
}
