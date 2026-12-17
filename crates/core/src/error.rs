//! Error types for `apus-core`.

use thiserror::Error;

/// Domain errors produced by pure-Rust core operations.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum CoreError {
    /// A scale factor was non-positive or non-finite.
    #[error("invalid display scale factor: {0}")]
    InvalidScaleFactor(f64),

    /// A display dimension was non-positive or non-finite.
    #[error("invalid display dimensions: {width}x{height}")]
    InvalidDisplayDimensions {
        /// Display width in logical points.
        width: f64,
        /// Display height in logical points.
        height: f64,
    },
}
