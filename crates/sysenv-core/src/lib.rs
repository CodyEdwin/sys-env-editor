//! Pure-Rust domain logic for SysEnv Editor.
//!
//! This crate deliberately has no GTK or other GUI dependencies. It contains the
//! environment-file codecs, document model, validation, diffing, safe file
//! replacement logic and the JSON protocol shared with the privileged helper.

pub mod codec;
pub mod diff;
pub mod document;
pub mod error;
pub mod helper;
pub mod paths;
pub mod scope;
pub mod storage;

pub use codec::{
    encode_assignment, validate_content, validate_name, validate_value, MAX_FILE_BYTES,
    MAX_NAME_BYTES, MAX_VALUE_BYTES,
};
pub use diff::{diff_documents, ChangeKind, ChangeSet, ScopeDiff, ValueChange};
pub use document::{DocLine, EnvDocument, EnvEntry};
pub use error::CoreError;
pub use helper::{
    apply_system_request, response_for_error, ApplyOutcome, ApplyRequest, HelperFailure,
    HelperResponse, EXIT_CONFLICT, EXIT_INVALID, EXIT_IO, EXIT_OK, EXIT_PERMISSION,
    HELPER_PROTOCOL_VERSION,
};
pub use paths::{
    helper_install_path, runtime_backup_dir, runtime_helper_path, runtime_system_path,
    runtime_user_backup_dir, runtime_user_path, HELPER_INSTALL_PATH, SYSTEM_BACKUP_DIR,
    SYSTEM_ENV_PATH,
};
pub use scope::Scope;
pub use storage::{
    apply_content, atomic_write, backup_paths, read_file_state, read_optional,
    read_optional_string, sha256_hex, StoredFile,
};
