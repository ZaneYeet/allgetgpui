use thiserror::Error;

/// Errors produced by package manager discovery, execution, and IPC.
#[derive(Debug, Error)]
pub enum ParcelError {
    #[error("{manager} is not installed or not found on PATH")]
    ManagerUnavailable { manager: &'static str },

    #[error("Invalid package identifier: {0}")]
    InvalidPackageId(String),

    #[error("Process failed ({code}): {message}")]
    ProcessFailed { code: i32, message: String },

    #[error("Update skipped: {0}")]
    UpdateNotApplicable(String),

    #[error("Requires user scope: {0}")]
    RequiresUserScope(String),

    #[error("Operation cancelled")]
    Cancelled,

    #[error("Administrator permission was declined or unavailable")]
    ElevationDeclined,

    #[error("Elevated helper error: {0}")]
    Helper(String),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, ParcelError>;
