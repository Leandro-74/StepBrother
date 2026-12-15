//! eSCL/AirScan protocol adapter.
//!
//! The first milestone is a proof of concept against real hardware:
//! discovery, `ScannerCapabilities`, `ScanJobs`, `NextDocument` streaming,
//! cancellation and TLS trust-on-first-use.

pub mod capabilities;
pub mod client;
pub mod discovery;
pub mod settings;
pub mod status;

pub use capabilities::{Capabilities, SourceCapabilities};
pub use client::EsclClient;
pub use discovery::{DiscoveredScanner, discover};
pub use settings::scan_settings_xml;
pub use status::{AdfState, ScannerState, ScannerStatus};

/// Default path prefix exposed by eSCL devices.
pub const DEFAULT_ESCL_PATH: &str = "/eSCL";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_path_is_absolute() {
        assert!(DEFAULT_ESCL_PATH.starts_with('/'));
    }
}
