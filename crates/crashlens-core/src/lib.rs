//! Shared types, configuration and utilities used by every CrashLens crate.
//!
//! This crate is platform-independent and contains no `unsafe` code.

#![forbid(unsafe_code)]

pub mod bounded;
pub mod classification;
pub mod config;
pub mod error;
pub mod events;
pub mod ids;
pub mod incident;
pub mod paths;
pub mod reading;
pub mod time;

pub use error::{Error, Result};

/// CrashLens version, shared by all binaries.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
