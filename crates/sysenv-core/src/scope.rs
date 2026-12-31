use serde::{Deserialize, Serialize};

/// A persistence scope managed by SysEnv Editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// System-wide `/etc/environment`, read by `pam_env` at login.
    System,
    /// Per-user `~/.config/environment.d/90-sysenv-editor.conf`, read by systemd.
    User,
}

impl Scope {
    /// Scopes in their stable presentation/apply order.
    pub const ALL: [Self; 2] = [Self::System, Self::User];

    /// Human-readable scope name.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::User => "User",
        }
    }

    /// Default file path used in production.
    #[must_use]
    pub const fn default_path(self) -> &'static str {
        match self {
            Self::System => "/etc/environment",
            Self::User => "~/.config/environment.d/90-sysenv-editor.conf",
        }
    }

    /// Comment prefixes recognized when the file is classified.
    #[must_use]
    pub const fn comment_prefixes(self) -> &'static [char] {
        match self {
            Self::System => &['#'],
            Self::User => &['#', ';'],
        }
    }
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.display_name())
    }
}
