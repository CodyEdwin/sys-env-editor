use std::path::PathBuf;

use thiserror::Error;

/// Errors returned by the core library and helper protocol.
#[derive(Debug, Error)]
pub enum CoreError {
    /// User-facing validation problem with a variable name or value.
    #[error("{0}")]
    Validation(String),

    /// The helper request could not be parsed or has an unsupported version.
    #[error("invalid helper request: {0}")]
    Protocol(String),

    /// A whole environment file failed structural validation.
    #[error("invalid file content: {0}")]
    Content(String),

    /// The file on disk no longer matches the snapshot the caller loaded.
    #[error(
        "file changed on disk since it was loaded (expected SHA-256 {expected}, found {actual})"
    )]
    Conflict { expected: String, actual: String },

    /// The caller lacks permission to read or write a path.
    #[error("permission denied: {path}")]
    Permission { path: PathBuf },

    /// An operating-system I/O error tied to a path.
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// An I/O or serialization error without a meaningful path.
    #[error("I/O error: {0}")]
    IoOther(String),

    /// An error reported by the privileged helper.
    #[error("helper error [{code}]: {message}")]
    Helper { code: String, message: String },

    /// JSON serialization failure.
    #[error("serialization error: {0}")]
    Serialization(String),
}

impl CoreError {
    /// Returns true when the error represents an optimistic-concurrency conflict.
    #[must_use]
    pub fn is_conflict(&self) -> bool {
        match self {
            Self::Conflict { .. } => true,
            Self::Helper { code, .. } => code == "conflict",
            _ => false,
        }
    }

    /// Converts an `io::Error` into a permission or path-aware I/O error.
    #[must_use]
    pub fn from_io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        let path = path.into();
        if source.kind() == std::io::ErrorKind::PermissionDenied {
            Self::Permission { path }
        } else {
            Self::Io { path, source }
        }
    }
}
