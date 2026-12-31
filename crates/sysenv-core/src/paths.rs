//! Production paths and narrowly-scoped test/development overrides.
//!
//! The environment overrides are only read by the unprivileged app (or, for
//! the helper, by the caller before `pkexec` strips the environment). They let
//! the smoke test run against temporary files without touching the host.

use std::path::{Path, PathBuf};

/// Canonical system environment file edited by the System scope.
pub const SYSTEM_ENV_PATH: &str = "/etc/environment";
/// Installed location of the privileged helper.
pub const HELPER_INSTALL_PATH: &str = "/usr/lib/sysenv-editor/sysenv-helper";
/// Installed backup directory for system-scope changes.
pub const SYSTEM_BACKUP_DIR: &str = "/var/backups/sysenv-editor";
/// File name managed by the User scope inside `environment.d`.
pub const USER_ENV_FILE_NAME: &str = "90-sysenv-editor.conf";

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn home_dir() -> PathBuf {
    env_path("HOME").unwrap_or_else(|| PathBuf::from("/"))
}

fn xdg_dir(variable: &str, fallback: impl FnOnce(&Path) -> PathBuf) -> PathBuf {
    env_path(variable)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| fallback(&home_dir()))
}

/// XDG configuration base (`$XDG_CONFIG_HOME` or `~/.config`).
#[must_use]
pub fn config_home() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", |home| home.join(".config"))
}

/// XDG state base (`$XDG_STATE_HOME` or `~/.local/state`).
#[must_use]
pub fn state_home() -> PathBuf {
    xdg_dir("XDG_STATE_HOME", |home| home.join(".local/state"))
}

/// Installed helper path.
#[must_use]
pub fn helper_install_path() -> PathBuf {
    PathBuf::from(HELPER_INSTALL_PATH)
}

/// Path used for the user environment file.
///
/// `SYSENV_USER_ENV_PATH` overrides the default for development and tests.
#[must_use]
pub fn runtime_user_path() -> PathBuf {
    env_path("SYSENV_USER_ENV_PATH")
        .unwrap_or_else(|| config_home().join("environment.d").join(USER_ENV_FILE_NAME))
}

/// Path used for the system environment file.
///
/// `SYSENV_SYSTEM_ENV_PATH` overrides `/etc/environment` for development and
/// tests. It is only consulted by the unprivileged app; the installed helper
/// always writes `/etc/environment` unless one of its explicit test overrides
/// is present (which `pkexec` strips).
#[must_use]
pub fn runtime_system_path() -> PathBuf {
    env_path("SYSENV_SYSTEM_ENV_PATH").unwrap_or_else(|| PathBuf::from(SYSTEM_ENV_PATH))
}

/// Backup directory for user-scope writes.
#[must_use]
pub fn runtime_user_backup_dir() -> PathBuf {
    env_path("SYSENV_USER_BACKUP_DIR")
        .unwrap_or_else(|| state_home().join("sysenv-editor").join("backups"))
}

/// Backup directory used by the privileged helper.
#[must_use]
pub fn runtime_backup_dir() -> PathBuf {
    env_path("SYSENV_SYSTEM_BACKUP_DIR").unwrap_or_else(|| PathBuf::from(SYSTEM_BACKUP_DIR))
}

/// Explicit helper path override for development and tests.
///
/// Release builds deliberately ignore `SYSENV_HELPER_PATH` so a process that
/// controls the app's environment cannot point the `pkexec` prompt at an
/// arbitrary executable. Unit tests and local `cargo run` sessions use debug
/// builds, where the installed helper is usually absent anyway.
fn helper_path_override() -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        env_path("SYSENV_HELPER_PATH")
    } else {
        None
    }
}

/// Resolves a helper next to `current_exe` first (so a relocatable tarball or
/// `cargo run` uses its own bundled helper even if an older `.deb` helper is
/// installed), then falls back to the installed location.
fn resolve_helper_path(current_exe: Option<&Path>) -> PathBuf {
    if let Some(dir) = current_exe.and_then(Path::parent) {
        let sibling = dir.join("sysenv-helper");
        if sibling.is_file() {
            return sibling;
        }
    }
    helper_install_path()
}

/// Resolves the helper executable: debug-only explicit override, then a
/// sibling of the running executable, then the installed helper.
#[must_use]
pub fn runtime_helper_path() -> PathBuf {
    if let Some(path) = helper_path_override() {
        return path;
    }
    resolve_helper_path(std::env::current_exe().ok().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_path_respects_xdg_config_home() {
        // These are process-global, so verify pure helpers directly instead of
        // mutating environment variables inside parallel tests.
        assert_eq!(
            xdg_dir("__SYSENV_UNSET_XDG__", |home| home.join(".config")),
            home_dir().join(".config")
        );
        assert!(runtime_user_path().ends_with("environment.d/90-sysenv-editor.conf"));
    }

    #[test]
    fn sibling_helper_is_preferred_for_relocatable_runs() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("sysenv-editor");
        let sibling = dir.path().join("sysenv-helper");
        std::fs::write(&sibling, b"test helper").unwrap();
        assert_eq!(resolve_helper_path(Some(&executable)), sibling);

        // Without a sibling or a caller-provided executable, fall back to the
        // installed location.
        let empty_dir = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve_helper_path(Some(&empty_dir.path().join("sysenv-editor"))),
            helper_install_path()
        );
        assert_eq!(resolve_helper_path(None), helper_install_path());
    }

    #[test]
    fn installed_paths_are_absolute() {
        assert_eq!(
            helper_install_path(),
            Path::new("/usr/lib/sysenv-editor/sysenv-helper")
        );
        assert!(Path::new(SYSTEM_ENV_PATH).is_absolute());
        assert!(Path::new(SYSTEM_BACKUP_DIR).is_absolute());
        assert!(runtime_helper_path().is_absolute());
        assert!(runtime_user_backup_dir().is_absolute());
        assert!(runtime_backup_dir().is_absolute());
    }
}
