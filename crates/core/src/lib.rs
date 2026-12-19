//! Pure Rust domain logic for Apus.
//!
//! This crate intentionally has **zero** dependencies on NSH, UI frameworks, or
//! OS-specific crates so that all coordinate conversions, selection state
//! machines, and Z-order hit-testing remain 100% unit-testable on any platform.

pub mod annotation;
pub mod capture;
pub mod coords;
pub mod error;
pub mod gif_quant;
pub mod image;
pub mod ocr;
pub mod pin;
pub mod recording;
pub mod scroll;
pub mod selection;
pub mod settings;
pub mod update;
pub mod window;
