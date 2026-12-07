use roxmltree::{Document, Node};
use stepbrother_core::{Result, ScannerError};

/// Overall scanner state reported by `ScannerStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScannerState {
    Idle,
    Processing,
    Testing,
    Stopped,
    Down,
    Unknown,
}

/// State of the automatic document feeder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdfState {
    Empty,
    Loaded,
    Jam,
    Processing,
    Unknown,
}

/// Status returned by an eSCL scanner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannerStatus {
    pub version: String,
    pub state: ScannerState,
    pub adf_state: Option<AdfState>,
    pub raw_xml: String,
}

impl ScannerStatus {
    /// Parses the `ScannerStatus` XML returned by an eSCL device.
    pub fn parse(xml: &str) -> Result<Self> {
        let document = Document::parse(xml).map_err(|error| {
            ScannerError::ProtocolError(format!("invalid eSCL status XML: {error}"))
        })?;
        let root = document.root_element();

        if root.tag_name().name() != "ScannerStatus" {
            return Err(ScannerError::ProtocolError(format!(
                "unexpected eSCL status root element: {}",
                root.tag_name().name()
            )));
        }

        Ok(Self {
            version: child_text(root, "Version").unwrap_or_default().to_owned(),
            state: child_text(root, "State")
                .map(parse_state)
                .unwrap_or(ScannerState::Unknown),
            adf_state: child_text(root, "AdfState").map(parse_adf_state),
            raw_xml: xml.to_owned(),
        })
    }
}

fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children()
        .find(|child| child.is_element() && child.tag_name().name() == name)
}

fn child_text<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<&'a str> {
    child(node, name)
        .and_then(|child| child.text())
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn parse_state(value: &str) -> ScannerState {
    match value {
        "Idle" => ScannerState::Idle,
        "Processing" => ScannerState::Processing,
        "Testing" => ScannerState::Testing,
        "Stopped" => ScannerState::Stopped,
        "Down" => ScannerState::Down,
        _ => ScannerState::Unknown,
    }
}

fn parse_adf_state(value: &str) -> AdfState {
    match value {
        "ScannerAdfEmpty" => AdfState::Empty,
        "ScannerAdfLoaded" => AdfState::Loaded,
        "ScannerAdfJam" => AdfState::Jam,
        "ScannerAdfProcessing" => AdfState::Processing,
        _ => AdfState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<scan:ScannerStatus xmlns:pwg="http://www.pwg.org/schemas/2010/12/sm" xmlns:scan="http://schemas.hp.com/imaging/escl/2011/05/03">
  <pwg:Version>2.63</pwg:Version>
  <pwg:State>Idle</pwg:State>
  <scan:AdfState>ScannerAdfEmpty</scan:AdfState>
</scan:ScannerStatus>"#;

    #[test]
    fn parses_idle_scanner_with_empty_adf() {
        let status = ScannerStatus::parse(STATUS_XML).expect("valid XML");

        assert_eq!(status.version, "2.63");
        assert_eq!(status.state, ScannerState::Idle);
        assert_eq!(status.adf_state, Some(AdfState::Empty));
    }

    #[test]
    fn preserves_raw_xml() {
        let status = ScannerStatus::parse(STATUS_XML).expect("valid XML");
        assert_eq!(status.raw_xml, STATUS_XML);
    }

    #[test]
    fn rejects_unknown_root() {
        let error = ScannerStatus::parse("<scan:Other/>").expect_err("invalid root");
        assert!(matches!(error, ScannerError::ProtocolError(_)));
    }
}
