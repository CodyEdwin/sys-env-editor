//! Filesystem and privilege backend for SysEnv Editor.
//!
//! User-scope writes happen directly through the core atomic writer. System
//! writes are delegated to `sysenv-helper` launched through `pkexec`; the
//! helper receives one JSON request on stdin and returns one JSON response.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sysenv_core::helper::{is_sha256_hex, ApplyOutcome, ApplyRequest, HelperResponse};
use sysenv_core::{
    apply_content, read_file_state, runtime_backup_dir, runtime_helper_path, runtime_system_path,
    runtime_user_backup_dir, runtime_user_path, validate_content, CoreError, EnvDocument, Scope,
    SYSTEM_ENV_PATH,
};

use crate::state::LoadedScope;

/// Number of backups retained for each scope.
pub const RETAIN_BACKUPS: usize = 10;

/// Paths used by a [`FilesystemBackend`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendPaths {
    pub system_env: PathBuf,
    pub user_env: PathBuf,
    pub helper: PathBuf,
    pub system_backups: PathBuf,
    pub user_backups: PathBuf,
}

impl BackendPaths {
    /// Production paths, including development overrides read from the
    /// environment (see `sysenv_core::paths`).
    #[must_use]
    pub fn runtime() -> Self {
        Self {
            system_env: runtime_system_path(),
            user_env: runtime_user_path(),
            helper: runtime_helper_path(),
            system_backups: runtime_backup_dir(),
            user_backups: runtime_user_backup_dir(),
        }
    }
}

/// Captured result of launching the helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Abstraction over launching the helper so tests can avoid real `pkexec`.
pub trait HelperLauncher: Send + Sync {
    /// Runs `helper`, sending `request` on stdin.
    ///
    /// # Errors
    /// Returns an error if the launcher process cannot be started or waited on.
    fn launch(&self, helper: &Path, request: &[u8]) -> Result<ProcessOutput, CoreError>;
}

impl<T: HelperLauncher + ?Sized> HelperLauncher for std::sync::Arc<T> {
    fn launch(&self, helper: &Path, request: &[u8]) -> Result<ProcessOutput, CoreError> {
        (**self).launch(helper, request)
    }
}

/// Launches the installed helper via `pkexec`.
#[derive(Debug, Clone)]
pub struct PkexecLauncher {
    pkexec: PathBuf,
}

impl PkexecLauncher {
    /// Resolves `pkexec`. Release builds always use the absolute
    /// `/usr/bin/pkexec` and ignore `SYSENV_PKEXEC_PATH`, so neither `PATH` nor
    /// the environment can redirect the authentication prompt. Debug builds
    /// may use `SYSENV_PKEXEC_PATH` for UI development and tests.
    #[must_use]
    pub fn system() -> Self {
        let system_pkexec = PathBuf::from("/usr/bin/pkexec");
        let pkexec = if cfg!(debug_assertions) {
            std::env::var_os("SYSENV_PKEXEC_PATH")
                .filter(|value| !value.is_empty())
                .map_or(system_pkexec, PathBuf::from)
        } else {
            system_pkexec
        };
        Self { pkexec }
    }

    /// Creates a launcher using an explicit `pkexec` path or program name.
    #[must_use]
    pub fn new(pkexec: impl Into<PathBuf>) -> Self {
        Self {
            pkexec: pkexec.into(),
        }
    }
}

impl HelperLauncher for PkexecLauncher {
    fn launch(&self, helper: &Path, request: &[u8]) -> Result<ProcessOutput, CoreError> {
        let mut command = Command::new(&self.pkexec);
        // pkexec runs the helper as root after authenticating. The helper takes
        // no arguments, so there is no argument-injection surface.
        command
            .arg(helper)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| CoreError::from_io(&self.pkexec, error))?;
        let write_result = match child.stdin.take() {
            Some(mut stdin) => stdin.write_all(request),
            None => Ok(()),
        };
        let output = child.wait_with_output().map_err(|error| {
            CoreError::IoOther(format!(
                "waiting for {} to finish: {error}",
                self.pkexec.display()
            ))
        })?;
        // A broken pipe usually means pkexec exited before reading the request
        // (for example because no polkit agent is available); its stderr/status
        // is more useful than the write error in that case.
        if let Err(error) = write_result {
            if output.status.success() {
                return Err(CoreError::from_io("pkexec stdin", error));
            }
        }
        Ok(ProcessOutput {
            status: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

/// Backend contract consumed by the UI and its tests.
pub trait EnvironmentBackend: Send + Sync {
    /// Paths used for display and diagnostics.
    fn paths(&self) -> &BackendPaths;

    /// Loads a scope's current file state (or a header-only document if absent).
    ///
    /// # Errors
    /// Returns I/O, permission or content errors.
    fn load(&self, scope: Scope) -> Result<LoadedScope, CoreError>;

    /// Returns the current process environment, sorted by variable name.
    fn runtime_environment(&self) -> Vec<(String, String)>;

    /// Applies a user-scope file body with optimistic concurrency checking.
    ///
    /// # Errors
    /// Returns validation, conflict, permission or I/O errors.
    fn apply_user(&self, content: &str, expected_sha256: &str) -> Result<ApplyOutcome, CoreError>;

    /// Applies a system-scope file body through the privileged helper.
    ///
    /// # Errors
    /// Returns validation, authentication/cancellation, conflict, protocol or
    /// I/O errors.
    fn apply_system(&self, content: &str, expected_sha256: &str)
        -> Result<ApplyOutcome, CoreError>;
}

/// Production backend combining local user writes with pkexec system writes.
pub struct FilesystemBackend {
    paths: BackendPaths,
    launcher: Box<dyn HelperLauncher>,
    retain_backups: usize,
    /// Set by [`FilesystemBackend::system`] when `SYSENV_SYSTEM_ENV_PATH` points
    /// somewhere other than `/etc/environment`. The app then reads a test file
    /// while the installed helper still writes the real `/etc/environment`, so
    /// system apply is blocked to avoid writing a draft built against a fixture.
    system_override_guard: Option<String>,
}

impl std::fmt::Debug for FilesystemBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FilesystemBackend")
            .field("paths", &self.paths)
            .field("retain_backups", &self.retain_backups)
            .field("system_override_guard", &self.system_override_guard)
            .finish_non_exhaustive()
    }
}

impl FilesystemBackend {
    /// Builds the production backend from runtime paths and `pkexec`.
    #[must_use]
    pub fn system() -> Self {
        let paths = BackendPaths::runtime();
        let guard = system_override_reason(&paths.system_env);
        Self {
            paths,
            launcher: Box::new(PkexecLauncher::system()),
            retain_backups: RETAIN_BACKUPS,
            system_override_guard: guard,
        }
    }

    /// Builds a backend with explicit paths, launcher and retention.
    #[must_use]
    pub fn with_launcher(
        paths: BackendPaths,
        launcher: Box<dyn HelperLauncher>,
        retain_backups: usize,
    ) -> Self {
        Self {
            paths,
            launcher,
            retain_backups,
            system_override_guard: None,
        }
    }
}

fn system_override_reason(path: &Path) -> Option<String> {
    if path == Path::new(SYSTEM_ENV_PATH) {
        return None;
    }
    Some(format!(
        "System changes are disabled while SYSENV_SYSTEM_ENV_PATH points to {}. This override is for read-only UI and smoke tests; unset it and restart SysEnv Editor to edit /etc/environment. No files were modified.",
        path.display()
    ))
}

impl Default for FilesystemBackend {
    fn default() -> Self {
        Self::system()
    }
}

fn load_scope_file(scope: Scope, path: &Path) -> Result<LoadedScope, CoreError> {
    let state = read_file_state(path)?;
    let document = match state.bytes {
        Some(bytes) => {
            let text = String::from_utf8(bytes).map_err(|_| {
                CoreError::Content(format!(
                    "{} is not valid UTF-8 and cannot be edited safely",
                    path.display()
                ))
            })?;
            EnvDocument::parse(scope, &text)
        }
        None => EnvDocument::with_header(scope),
    };
    Ok(LoadedScope {
        document,
        sha256: state.sha256,
    })
}

fn runtime_environment() -> Vec<(String, String)> {
    let mut variables: Vec<(String, String)> = std::env::vars_os()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect();
    variables.sort_by(|left, right| left.0.cmp(&right.0));
    variables
}

fn stderr_snippet(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut snippet: String = trimmed.chars().take(400).collect();
    if trimmed.chars().count() > 400 {
        snippet.push('…');
    }
    format!(": {snippet}")
}

fn interpret_helper_output(output: &ProcessOutput) -> Result<ApplyOutcome, CoreError> {
    let status = output.status;
    let parsed = if output.stdout.is_empty() {
        None
    } else {
        Some(HelperResponse::parse(&output.stdout))
    };

    match parsed {
        Some(Ok(response)) => {
            let outcome = response.into_outcome()?;
            if status == Some(0) {
                return Ok(outcome);
            }
            return Err(CoreError::Helper {
                code: "failed".into(),
                message: format!(
                    "Privileged helper reported success but exited with status {}",
                    status.map_or_else(|| "signal".into(), |code| code.to_string())
                ),
            });
        }
        Some(Err(parse_error)) => {
            // Non-zero exits often write diagnostics to stderr while stdout is
            // empty or noisy; keep the parse error only for unexpected success.
            if status == Some(0) {
                return Err(parse_error);
            }
        }
        None => {}
    }

    match status {
        Some(126 | 127) => Err(CoreError::Helper {
            code: "cancelled".into(),
            message: "Administrator authentication was cancelled or is unavailable. No system changes were made.".into(),
        }),
        Some(0) => Err(CoreError::Helper {
            code: "invalid_response".into(),
            message: "Privileged helper exited successfully without a valid JSON response.".into(),
        }),
        Some(code) => Err(CoreError::Helper {
            code: "failed".into(),
            message: format!(
                "Privileged helper failed (exit code {code}){}",
                stderr_snippet(&output.stderr)
            ),
        }),
        None => Err(CoreError::Helper {
            code: "crashed".into(),
            message: "Privileged helper was terminated by a signal before completing. No system changes were made.".into(),
        }),
    }
}

impl EnvironmentBackend for FilesystemBackend {
    fn paths(&self) -> &BackendPaths {
        &self.paths
    }

    fn load(&self, scope: Scope) -> Result<LoadedScope, CoreError> {
        let path = match scope {
            Scope::System => &self.paths.system_env,
            Scope::User => &self.paths.user_env,
        };
        load_scope_file(scope, path)
    }

    fn runtime_environment(&self) -> Vec<(String, String)> {
        runtime_environment()
    }

    fn apply_user(&self, content: &str, expected_sha256: &str) -> Result<ApplyOutcome, CoreError> {
        apply_content(
            Scope::User,
            &self.paths.user_env,
            expected_sha256,
            content,
            Some(&self.paths.user_backups),
            self.retain_backups,
        )
    }

    fn apply_system(
        &self,
        content: &str,
        expected_sha256: &str,
    ) -> Result<ApplyOutcome, CoreError> {
        if let Some(reason) = &self.system_override_guard {
            return Err(CoreError::Helper {
                code: "override".into(),
                message: reason.clone(),
            });
        }
        if !is_sha256_hex(expected_sha256) {
            return Err(CoreError::Protocol(
                "expected SHA-256 digest is malformed".into(),
            ));
        }
        validate_content(Scope::System, content)?;
        let request = ApplyRequest::new(expected_sha256, content);
        let json = request.to_json()?;
        let output = self.launcher.launch(&self.paths.helper, &json)?;
        interpret_helper_output(&output)
    }
}

/// Environment variable names used by fake launchers in tests.
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    use sysenv_core::helper::{EXIT_CONFLICT, EXIT_INVALID, EXIT_PERMISSION};
    use sysenv_core::sha256_hex;
    use tempfile::TempDir;

    type Responder = dyn Fn(&Path, &[u8]) -> Result<ProcessOutput, CoreError> + Send + Sync;

    struct FakeLauncher {
        calls: Mutex<Vec<(PathBuf, Vec<u8>)>>,
        responder: Box<Responder>,
    }

    impl FakeLauncher {
        fn new(
            responder: impl Fn(&Path, &[u8]) -> Result<ProcessOutput, CoreError> + Send + Sync + 'static,
        ) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                responder: Box::new(responder),
            })
        }

        fn calls(&self) -> Vec<(PathBuf, Vec<u8>)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl HelperLauncher for FakeLauncher {
        fn launch(&self, helper: &Path, request: &[u8]) -> Result<ProcessOutput, CoreError> {
            self.calls
                .lock()
                .unwrap()
                .push((helper.to_path_buf(), request.to_vec()));
            (self.responder)(helper, request)
        }
    }

    fn success_output(sha: &str) -> ProcessOutput {
        let response = HelperResponse {
            ok: true,
            changed: Some(true),
            sha256: Some(sha.to_owned()),
            backup: Some("/var/backups/sysenv-editor/environment.bak".into()),
            error: None,
        };
        ProcessOutput {
            status: Some(0),
            stdout: response.to_json_line().unwrap(),
            stderr: Vec::new(),
        }
    }

    fn test_paths(dir: &Path) -> BackendPaths {
        BackendPaths {
            system_env: dir.join("etc/environment"),
            user_env: dir.join("config/environment.d/90-sysenv-editor.conf"),
            helper: dir.join("libexec/sysenv-helper"),
            system_backups: dir.join("backups/system"),
            user_backups: dir.join("backups/user"),
        }
    }

    #[test]
    fn load_returns_header_document_for_missing_files() {
        let dir = TempDir::new().unwrap();
        let backend = FilesystemBackend::system();
        let _ = backend;
        for scope in Scope::ALL {
            let loaded = load_scope_file(scope, &dir.path().join("missing")).unwrap();
            assert_eq!(
                loaded.document,
                EnvDocument::with_header(scope),
                "{scope} missing file"
            );
            assert_eq!(loaded.sha256, sha256_hex(b""));
        }
    }

    #[test]
    fn load_parses_existing_file_and_hashes_raw_bytes() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("environment");
        let text = "# keep\nA=1\n";
        fs::write(&path, text).unwrap();
        let loaded = load_scope_file(Scope::System, &path).unwrap();
        assert_eq!(loaded.document.get("A"), Some("1"));
        assert_eq!(loaded.sha256, sha256_hex(text.as_bytes()));
        assert_eq!(loaded.document.to_text().unwrap(), text);
    }

    #[test]
    fn load_rejects_invalid_utf8_without_panicking() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("environment");
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        let err = load_scope_file(Scope::System, &path).unwrap_err();
        assert!(matches!(err, CoreError::Content(_)));
        assert!(err.to_string().contains("UTF-8"));
    }

    #[test]
    fn system_apply_sends_protocol_request_to_helper() {
        let dir = TempDir::new().unwrap();
        let paths = test_paths(dir.path());
        let digest = sha256_hex(b"A=1\n");
        let expected_output_sha = sha256_hex(b"A=2\n");
        let launcher = FakeLauncher::new(move |_helper, request| {
            let parsed = ApplyRequest::parse(request).expect("valid request from backend");
            assert_eq!(parsed.version, 1);
            assert_eq!(parsed.expected_sha256, digest);
            assert_eq!(parsed.content, "A=2\n");
            Ok(success_output(&expected_output_sha))
        });
        let expected_helper = paths.helper.clone();
        let backend = FilesystemBackend::with_launcher(paths, Box::new(Arc::clone(&launcher)), 3);

        let outcome = backend
            .apply_system("A=2\n", &sha256_hex(b"A=1\n"))
            .unwrap();
        assert!(outcome.changed);
        assert_eq!(outcome.sha256, sha256_hex(b"A=2\n"));
        assert_eq!(
            outcome.backup_path.as_deref(),
            Some(Path::new("/var/backups/sysenv-editor/environment.bak"))
        );
        let calls = launcher.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, expected_helper);
    }

    #[test]
    fn system_apply_validates_content_before_launching_helper() {
        let dir = TempDir::new().unwrap();
        let launcher = FakeLauncher::new(|_helper, _request| panic!("helper must not be launched"));
        let backend = FilesystemBackend::with_launcher(
            test_paths(dir.path()),
            Box::new(Arc::clone(&launcher)),
            3,
        );
        let err = backend
            .apply_system("not valid\n", &sha256_hex(b""))
            .unwrap_err();
        assert!(matches!(err, CoreError::Content(_)));
        let err = backend.apply_system("A=1\n", "not-a-digest").unwrap_err();
        assert!(matches!(err, CoreError::Protocol(_)));
        assert!(launcher.calls().is_empty());
    }

    #[test]
    fn system_apply_surfaces_helper_conflict() {
        let dir = TempDir::new().unwrap();
        let launcher = FakeLauncher::new(|_helper, _request| {
            let response = HelperResponse::failure("conflict", "file changed on disk");
            Ok(ProcessOutput {
                status: Some(EXIT_CONFLICT),
                stdout: response.to_json_line().unwrap(),
                stderr: Vec::new(),
            })
        });
        let backend =
            FilesystemBackend::with_launcher(test_paths(dir.path()), Box::new(launcher), 3);
        let err = backend
            .apply_system("A=2\n", &sha256_hex(b"A=1\n"))
            .unwrap_err();
        assert!(err.is_conflict());
        assert_eq!(
            err.to_string(),
            "helper error [conflict]: file changed on disk"
        );
    }

    #[test]
    fn system_apply_maps_invalid_content_and_permission_helper_errors() {
        for (code, exit, conflict) in [
            ("invalid_content", EXIT_INVALID, false),
            ("permission", EXIT_PERMISSION, false),
        ] {
            let dir = TempDir::new().unwrap();
            let response = HelperResponse::failure(code, "explanation");
            let stdout = response.to_json_line().unwrap();
            let launcher = FakeLauncher::new(move |_helper, _request| {
                Ok(ProcessOutput {
                    status: Some(exit),
                    stdout: stdout.clone(),
                    stderr: Vec::new(),
                })
            });
            let backend =
                FilesystemBackend::with_launcher(test_paths(dir.path()), Box::new(launcher), 3);
            let err = backend
                .apply_system("A=2\n", &sha256_hex(b"A=1\n"))
                .unwrap_err();
            assert_eq!(err.is_conflict(), conflict);
            assert!(matches!(err, CoreError::Helper { .. }));
            assert!(err.to_string().contains(code));
        }
    }

    #[test]
    fn system_apply_maps_pkexec_cancellation_and_no_agent_exit_codes() {
        for exit_code in [126, 127] {
            let dir = TempDir::new().unwrap();
            let launcher = FakeLauncher::new(move |_helper, _request| {
                Ok(ProcessOutput {
                    status: Some(exit_code),
                    stdout: Vec::new(),
                    stderr: b"Error executing command as another user: Not authorized".to_vec(),
                })
            });
            let backend =
                FilesystemBackend::with_launcher(test_paths(dir.path()), Box::new(launcher), 3);
            let err = backend
                .apply_system("A=2\n", &sha256_hex(b"A=1\n"))
                .unwrap_err();
            let CoreError::Helper { code, message } = &err else {
                panic!("expected helper error, got {err:?}");
            };
            assert_eq!(code, "cancelled");
            assert!(message.contains("cancelled or is unavailable"));
            assert!(!err.is_conflict());
        }
    }

    #[test]
    fn system_apply_reports_crashes_bad_responses_and_launch_errors() {
        let dir = TempDir::new().unwrap();

        // Signal termination without output.
        let crashed = FakeLauncher::new(|_helper, _request| {
            Ok(ProcessOutput {
                status: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        });
        let backend =
            FilesystemBackend::with_launcher(test_paths(dir.path()), Box::new(crashed), 3);
        let err = backend
            .apply_system("A=2\n", &sha256_hex(b"A=1\n"))
            .unwrap_err();
        assert!(err.to_string().contains("signal"));

        // Garbage stdout with non-zero exit includes stderr snippet.
        let garbage = FakeLauncher::new(|_helper, _request| {
            Ok(ProcessOutput {
                status: Some(4),
                stdout: b"not json".to_vec(),
                stderr: b"disk is full\n".to_vec(),
            })
        });
        let backend =
            FilesystemBackend::with_launcher(test_paths(dir.path()), Box::new(garbage), 3);
        let err = backend
            .apply_system("A=2\n", &sha256_hex(b"A=1\n"))
            .unwrap_err();
        let CoreError::Helper { code, message } = &err else {
            panic!("expected helper error, got {err:?}");
        };
        assert_eq!(code, "failed");
        assert!(message.contains("exit code 4"));
        assert!(message.contains("disk is full"));

        // Success exit with garbage stdout is a protocol error.
        let bad_success = FakeLauncher::new(|_helper, _request| {
            Ok(ProcessOutput {
                status: Some(0),
                stdout: b"garbage".to_vec(),
                stderr: Vec::new(),
            })
        });
        let backend =
            FilesystemBackend::with_launcher(test_paths(dir.path()), Box::new(bad_success), 3);
        let err = backend
            .apply_system("A=2\n", &sha256_hex(b"A=1\n"))
            .unwrap_err();
        assert!(matches!(err, CoreError::Protocol(_)));

        // Spawn failure is surfaced for the UI.
        let broken = FakeLauncher::new(|_helper, _request| {
            Err(CoreError::from_io(
                "pkexec",
                std::io::Error::new(std::io::ErrorKind::NotFound, "No such file or directory"),
            ))
        });
        let backend = FilesystemBackend::with_launcher(test_paths(dir.path()), Box::new(broken), 3);
        let err = backend
            .apply_system("A=2\n", &sha256_hex(b"A=1\n"))
            .unwrap_err();
        assert!(matches!(err, CoreError::Io { .. }));
    }

    #[test]
    fn user_apply_writes_backs_up_and_detects_conflicts_through_backend() {
        let dir = TempDir::new().unwrap();
        let paths = test_paths(dir.path());
        let user_path = paths.user_env.clone();
        let backups = paths.user_backups.clone();
        let launcher = FakeLauncher::new(|_helper, _request| {
            panic!("helper must not be launched for user scope")
        });
        let backend = FilesystemBackend::with_launcher(paths, Box::new(launcher), 2);

        // Missing file starts as a header-only document.
        let loaded = backend.load(Scope::User).unwrap();
        assert_eq!(loaded.sha256, sha256_hex(b""));
        assert_eq!(loaded.document, EnvDocument::with_header(Scope::User));

        let first = "EDITOR=\"nvim\"\n";
        let outcome = backend.apply_user(first, &sha256_hex(b"")).unwrap();
        assert!(outcome.changed);
        assert!(outcome.backup_path.is_none());
        assert_eq!(fs::read_to_string(&user_path).unwrap(), first);
        assert_eq!(outcome.sha256, sha256_hex(first.as_bytes()));

        let second = "EDITOR=\"hx\"\n";
        let outcome2 = backend.apply_user(second, &outcome.sha256).unwrap();
        let backup = outcome2.backup_path.expect("backup for overwrite");
        assert_eq!(fs::read_to_string(&backup).unwrap(), first);
        assert_eq!(
            backend.load(Scope::User).unwrap().document.get("EDITOR"),
            Some("hx")
        );
        assert_eq!(
            fs::metadata(&backups).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let stale = backend
            .apply_user("EDITOR=\"vim\"\n", &sha256_hex(b""))
            .unwrap_err();
        assert!(stale.is_conflict());
        assert_eq!(fs::read_to_string(&user_path).unwrap(), second);
    }

    #[test]
    fn runtime_environment_is_sorted_and_matches_process_path() {
        let variables = runtime_environment();
        let keys: Vec<&String> = variables.iter().map(|(key, _)| key).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        if let Ok(path) = std::env::var("PATH") {
            assert!(variables
                .iter()
                .any(|(key, value)| key == "PATH" && value == &path));
        }
    }

    #[test]
    fn default_pkexec_path_is_absolute() {
        let overridden =
            std::env::var_os("SYSENV_PKEXEC_PATH").is_some_and(|value| !value.is_empty());
        if !overridden {
            let launcher = PkexecLauncher::system();
            assert_eq!(launcher.pkexec, PathBuf::from("/usr/bin/pkexec"));
        }
    }

    #[test]
    fn system_path_override_blocks_production_system_apply() {
        assert!(system_override_reason(Path::new("/etc/environment")).is_none());
        let reason = system_override_reason(Path::new("/tmp/fake-environment")).unwrap();
        assert!(reason.contains("SYSENV_SYSTEM_ENV_PATH"));
        assert!(reason.contains("/tmp/fake-environment"));

        let dir = TempDir::new().unwrap();
        let launcher = FakeLauncher::new(|_helper, _request| {
            panic!("helper must not launch while override guard is active")
        });
        let mut backend = FilesystemBackend::with_launcher(
            test_paths(dir.path()),
            Box::new(Arc::clone(&launcher)),
            3,
        );
        backend.system_override_guard = Some(reason);
        let err = backend
            .apply_system("A=2\n", &sha256_hex(b"A=1\n"))
            .unwrap_err();
        let CoreError::Helper { code, .. } = err else {
            panic!("expected override helper error");
        };
        assert_eq!(code, "override");
        assert!(launcher.calls().is_empty());
    }

    #[test]
    fn debug_impl_does_not_expose_launcher_internals() {
        let dir = TempDir::new().unwrap();
        let launcher = FakeLauncher::new(|_helper, _request| unreachable!());
        let backend =
            FilesystemBackend::with_launcher(test_paths(dir.path()), Box::new(launcher), 3);
        let debug = format!("{backend:?}");
        assert!(debug.contains("FilesystemBackend"));
        assert!(debug.contains("retain_backups: 3"));
        assert_eq!(
            backend.paths().user_env,
            dir.path()
                .join("config/environment.d/90-sysenv-editor.conf")
        );
    }
}
