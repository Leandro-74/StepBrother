//! Core domain model for StepBrother.
//!
//! This crate intentionally has no dependency on HTTP, GUI or CLI. Protocol
//! adapters depend on it, not the other way around.

pub mod error;
pub mod model;
pub mod stream;

pub use error::{Result, ScannerError};
pub use model::{ColorMode, DeviceId, ScanSettings, ScanSource};
pub use stream::{ByteStream, DocumentStream};
