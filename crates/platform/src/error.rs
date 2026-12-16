//! Structured error types for `captr-platform`.

use thiserror::Error;

/// Errors returned by OS platform backends.
#[derive(Debug, Error)]
pub enum PlatformError {
    /// Required OS permission (e.g. Screen Recording) has not been granted.
    #[error("missing required OS permission: {0}")]
    PermissionDenied(&'static str),

    /// Feature is not yet implemented on this platform or stage.
    #[error("unimplemented platform capability: {0}")]
    Unimplemented(&'static str),

    /// Generic OS backend failure.
    #[error("platform backend error: {0}")]
    Backend(String),
}
