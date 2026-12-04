//! eSCL/AirScan protocol adapter.
//!
//! The first milestone is a proof of concept against real hardware:
//! discovery, `ScannerCapabilities`, `ScanJobs`, `NextDocument` streaming,
//! cancellation and TLS trust-on-first-use.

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
