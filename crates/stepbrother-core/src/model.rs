use crate::{Result, error::ScannerError};

/// Stable identifier for a scanner known to the application.
///
/// Prefer the device UUID or serial number reported by the protocol. IP
/// addresses are an attribute, not an identity, because they can change.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceId(String);

impl DeviceId {
    /// Creates a non-empty device identifier.
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(ScannerError::InvalidRequest(
                "device id must not be empty".to_owned(),
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Where the scanner takes pages from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScanSource {
    Platen,
    AdfSimplex,
    AdfDuplex,
}

/// Color mode requested from the scanner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorMode {
    Color,
    Grayscale,
    BlackAndWhite,
}

/// Settings shared by protocol adapters before capability validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanSettings {
    pub source: ScanSource,
    pub resolution_dpi: u32,
    pub color_mode: ColorMode,
    pub page_size: String,
    pub output_format: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_device_id() {
        assert!(DeviceId::new("   ").is_err());
    }

    #[test]
    fn accepts_device_id() {
        let id = DeviceId::new("scanner-01").expect("valid id");
        assert_eq!(id.as_str(), "scanner-01");
    }
}
