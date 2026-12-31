//! GTK4/libadwaita user interface.

pub mod dialogs;
pub mod window;

pub use window::MainWindow;

use std::path::Path;

use sysenv_core::Scope;

use crate::backend::EnvironmentBackend;

/// Formats a path for display, abbreviating the user's home directory to `~`.
pub fn display_path(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME") {
        let home = Path::new(&home);
        if let Ok(relative) = path.strip_prefix(home) {
            if relative.as_os_str().is_empty() {
                return "~".to_owned();
            }
            return format!("~/{}", relative.display());
        }
    }
    path.display().to_string()
}

/// Path label shown for a scope. The System target is always the canonical
/// `/etc/environment` (the helper never writes anywhere else), while the User
/// path reflects `XDG_CONFIG_HOME` and is abbreviated under `$HOME`.
pub fn scope_path_label(scope: Scope, backend: &dyn EnvironmentBackend) -> String {
    match scope {
        Scope::System => "/etc/environment".to_owned(),
        Scope::User => display_path(&backend.paths().user_env),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn display_path_keeps_absolute_paths_outside_home() {
        let path = Path::new("/etc/environment");
        assert_eq!(display_path(path), "/etc/environment");
    }

    #[test]
    fn display_path_abbreviates_home_when_set() {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let home = PathBuf::from(home);
        assert_eq!(display_path(&home), "~");
        assert_eq!(
            display_path(&home.join(".config/environment.d/90-sysenv-editor.conf")),
            "~/.config/environment.d/90-sysenv-editor.conf"
        );
    }
}
