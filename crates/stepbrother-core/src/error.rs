use thiserror::Error;

/// Errors exposed by the core and by protocol adapters.
///
/// The taxonomy deliberately separates transient protocol failures from
/// physical conditions that require user action.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ScannerError {
    #[error("discovery failed: {0}")]
    Discovery(String),

    #[error("unsupported capability: {0}")]
    UnsupportedCapability(String),

    #[error("invalid request: {0}")]
    InvalidRequest(String),

    #[error("device is busy")]
    DeviceBusy,

    #[error("device is offline")]
    DeviceOffline,

    #[error("device is warming up")]
    DeviceWarmingUp,

    #[error("paper jam")]
    PaperJam,

    #[error("the ADF is empty")]
    AdfEmpty,

    #[error("the scanner cover is open")]
    CoverOpen,

    #[error("TLS certificate is not trusted: {fingerprint}")]
    TlsUntrustedCertificate { fingerprint: String },

    #[error("authentication required")]
    AuthenticationRequired,

    #[error("protocol error: {0}")]
    ProtocolError(String),

    #[error("timeout: {0}")]
    Timeout(String),

    #[error("job canceled")]
    Canceled,

    #[error("storage error: {0}")]
    Storage(String),

    #[error("internal error: {0}")]
    Internal(String),
}

impl ScannerError {
    /// Whether retrying the same operation may succeed without user action.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::DeviceBusy | Self::DeviceWarmingUp | Self::Timeout(_)
        )
    }
}

/// Convenient result type used throughout the workspace.
pub type Result<T> = std::result::Result<T, ScannerError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_errors_are_retryable() {
        assert!(ScannerError::DeviceBusy.is_retryable());
        assert!(ScannerError::DeviceWarmingUp.is_retryable());
        assert!(ScannerError::Timeout("no response".to_owned()).is_retryable());
    }

    #[test]
    fn physical_errors_are_not_retryable() {
        assert!(!ScannerError::PaperJam.is_retryable());
        assert!(!ScannerError::AdfEmpty.is_retryable());
        assert!(!ScannerError::CoverOpen.is_retryable());
        assert!(!ScannerError::Canceled.is_retryable());
    }
}
