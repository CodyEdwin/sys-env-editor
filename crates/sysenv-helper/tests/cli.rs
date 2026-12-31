//! Integration tests for the helper binary using its non-root test overrides.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use sysenv_core::helper::{
    ApplyRequest, HelperResponse, EXIT_CONFLICT, EXIT_INVALID, EXIT_OK, EXIT_PERMISSION,
};
use sysenv_core::sha256_hex;
use tempfile::TempDir;

fn run_helper(args: &[&str], stdin: Option<&[u8]>, envs: &[(&str, &Path)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sysenv-helper"));
    command
        .args(args)
        .env_remove("SYSENV_HELPER_ENV_FILE")
        .env_remove("SYSENV_HELPER_BACKUP_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn helper");
    if let Some(bytes) = stdin {
        child
            .stdin
            .take()
            .expect("stdin piped")
            .write_all(bytes)
            .expect("write stdin");
    }
    child.wait_with_output().expect("wait for helper")
}

fn parse_response(output: &Output) -> HelperResponse {
    HelperResponse::parse(&output.stdout).expect("helper stdout must be a JSON response")
}

#[test]
fn version_and_help_work() {
    let version = run_helper(&["--version"], None, &[]);
    assert!(version.status.success());
    let text = String::from_utf8(version.stdout).unwrap();
    assert!(text.starts_with("sysenv-helper 0.1.0"), "got {text}");

    let help = run_helper(&["--help"], None, &[]);
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).unwrap();
    assert!(text.contains("pkexec"));
    assert!(text.contains("/etc/environment"));
}

#[test]
fn unexpected_arguments_return_structured_invalid_request() {
    let output = run_helper(&["--apply"], None, &[]);
    assert_eq!(output.status.code(), Some(EXIT_INVALID));
    let response = parse_response(&output);
    assert!(!response.ok);
    assert_eq!(response.error.unwrap().code, "invalid_request");
}

#[test]
fn malformed_requests_return_structured_invalid_request() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("environment");
    let backups = dir.path().join("backups");
    let envs = [
        ("SYSENV_HELPER_ENV_FILE", target.as_path()),
        ("SYSENV_HELPER_BACKUP_DIR", backups.as_path()),
    ];

    for (stdin, needle) in [
        (&b"not json"[..], "malformed JSON"),
        (&b"{}"[..], "missing field"),
    ] {
        let output = run_helper(&[], Some(stdin), &envs);
        assert_eq!(output.status.code(), Some(EXIT_INVALID));
        let response = parse_response(&output);
        assert!(!response.ok);
        let error = response.error.unwrap();
        assert_eq!(error.code, "invalid_request");
        assert!(error.message.contains(needle), "message: {}", error.message);
    }
    assert!(!target.exists(), "invalid requests must not touch disk");
}

#[test]
fn applies_change_creates_backup_and_reports_conflicts() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("environment");
    let backups = dir.path().join("backups");
    fs::write(&target, "PATH=/usr/bin\n").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    let envs = [
        ("SYSENV_HELPER_ENV_FILE", target.as_path()),
        ("SYSENV_HELPER_BACKUP_DIR", backups.as_path()),
    ];

    let request = ApplyRequest::new(
        sha256_hex(b"PATH=/usr/bin\n"),
        "PATH=/usr/bin\nSYSENV_TEST=hello world\n",
    );
    let stdout = run_helper(&[], Some(&request.to_json().unwrap()), &envs);
    assert_eq!(stdout.status.code(), Some(EXIT_OK));
    let response = parse_response(&stdout);
    assert!(response.ok);
    assert_eq!(response.changed, Some(true));
    assert_eq!(
        response.sha256.as_deref(),
        Some(sha256_hex(b"PATH=/usr/bin\nSYSENV_TEST=hello world\n").as_str())
    );
    let backup = response.backup.expect("backup path");
    assert_eq!(fs::read_to_string(&backup).unwrap(), "PATH=/usr/bin\n");
    assert_eq!(
        fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "PATH=/usr/bin\nSYSENV_TEST=hello world\n"
    );

    // Replaying the stale request must fail with a conflict and leave the file alone.
    let stale = run_helper(&[], Some(&request.to_json().unwrap()), &envs);
    assert_eq!(stale.status.code(), Some(EXIT_CONFLICT));
    let stale_response = parse_response(&stale);
    assert!(!stale_response.ok);
    assert_eq!(stale_response.error.unwrap().code, "conflict");
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "PATH=/usr/bin\nSYSENV_TEST=hello world\n"
    );
}

#[test]
fn rejects_unsafe_content_without_writing() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("environment");
    let backups = dir.path().join("backups");
    fs::write(&target, "A=1\n").unwrap();
    let envs = [
        ("SYSENV_HELPER_ENV_FILE", target.as_path()),
        ("SYSENV_HELPER_BACKUP_DIR", backups.as_path()),
    ];

    let request = ApplyRequest::new(sha256_hex(b"A=1\n"), "A=2\nBROKEN LINE\n");
    let output = run_helper(&[], Some(&request.to_json().unwrap()), &envs);
    assert_eq!(output.status.code(), Some(EXIT_INVALID));
    let response = parse_response(&output);
    assert_eq!(response.error.unwrap().code, "invalid_content");
    assert_eq!(fs::read_to_string(&target).unwrap(), "A=1\n");
    assert!(!backups.exists());
}

#[test]
fn missing_override_without_root_is_denied() {
    // When no test override is supplied and the test suite runs unprivileged,
    // the helper must refuse before reading stdin. Skip if the suite runs as root.
    if fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("Uid:"))
                .and_then(|fields| fields.split_whitespace().nth(1))
                .and_then(|value| value.parse::<u32>().ok())
        })
        == Some(0)
    {
        return;
    }
    let output = run_helper(&[], Some(b"{}"), &[]);
    assert_eq!(output.status.code(), Some(EXIT_PERMISSION));
    let response = parse_response(&output);
    assert!(!response.ok);
    assert_eq!(response.error.unwrap().code, "permission");
}
