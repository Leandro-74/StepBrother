use roxmltree::{Document, Node};
use stepbrother_core::{ColorMode, Result, ScanSource, ScannerError};

/// Capabilities reported by an eSCL scanner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    pub version: String,
    pub make_and_model: String,
    pub manufacturer: String,
    pub serial_number: Option<String>,
    pub uuid: Option<String>,
    pub sources: Vec<SourceCapabilities>,
    pub raw_xml: String,
}

impl Capabilities {
    /// Parses the `ScannerCapabilities` XML returned by an eSCL device.
    pub fn parse(xml: &str) -> Result<Self> {
        let document = Document::parse(xml).map_err(|error| {
            ScannerError::ProtocolError(format!("invalid eSCL capabilities XML: {error}"))
        })?;
        let root = document.root_element();

        if root.tag_name().name() != "ScannerCapabilities" {
            return Err(ScannerError::ProtocolError(format!(
                "unexpected eSCL capabilities root element: {}",
                root.tag_name().name()
            )));
        }

        let sources = [
            (ScanSource::Platen, "Platen", "PlatenInputCaps"),
            (ScanSource::AdfSimplex, "Adf", "AdfSimplexInputCaps"),
            (ScanSource::AdfDuplex, "Adf", "AdfDuplexInputCaps"),
        ]
        .into_iter()
        .filter_map(|(source, parent, caps)| {
            child(root, parent)
                .and_then(|node| child(node, caps))
                .map(|node| SourceCapabilities::parse(node, source))
        })
        .collect();

        Ok(Self {
            version: child_text(root, "Version").unwrap_or_default().to_owned(),
            make_and_model: child_text(root, "MakeAndModel")
                .unwrap_or_default()
                .to_owned(),
            manufacturer: child_text(root, "Manufacturer")
                .unwrap_or_default()
                .to_owned(),
            serial_number: child_text(root, "SerialNumber").map(ToOwned::to_owned),
            uuid: child_text(root, "UUID").map(ToOwned::to_owned),
            sources,
            raw_xml: xml.to_owned(),
        })
    }

    /// Returns the capabilities for one source, if the scanner supports it.
    pub fn source(&self, source: ScanSource) -> Option<&SourceCapabilities> {
        self.sources.iter().find(|item| item.source == source)
    }
}

/// Capabilities for one input source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceCapabilities {
    pub source: ScanSource,
    pub max_width: u32,
    pub max_height: u32,
    pub color_modes: Vec<ColorMode>,
    pub formats: Vec<String>,
    pub resolutions: Vec<u32>,
}

impl SourceCapabilities {
    fn parse(node: Node<'_, '_>, source: ScanSource) -> Self {
        let mut color_modes = Vec::new();
        let mut formats = Vec::new();
        let mut resolutions = Vec::new();

        for profile in children_named(node, "SettingProfiles")
            .into_iter()
            .flat_map(|profiles| children_named(profiles, "SettingProfile"))
        {
            if let Some(modes) = child(profile, "ColorModes") {
                for mode in children_named(modes, "ColorMode") {
                    if let Some(mode) = mode.text().and_then(parse_color_mode) {
                        push_unique(&mut color_modes, mode);
                    }
                }
            }

            if let Some(document_formats) = child(profile, "DocumentFormats") {
                for name in ["DocumentFormat", "DocumentFormatExt"] {
                    for format in children_named(document_formats, name) {
                        if let Some(format) = format.text() {
                            let format = format.trim();
                            if !format.is_empty() {
                                push_unique(&mut formats, format.to_owned());
                            }
                        }
                    }
                }
            }

            if let Some(discrete) = child(profile, "SupportedResolutions")
                .and_then(|resolutions| child(resolutions, "DiscreteResolutions"))
            {
                for resolution in children_named(discrete, "DiscreteResolution") {
                    if let Some(dpi) = child_text(resolution, "XResolution")
                        .and_then(|value| value.parse::<u32>().ok())
                    {
                        push_unique(&mut resolutions, dpi);
                    }
                }
            }
        }

        resolutions.sort_unstable();

        Self {
            source,
            max_width: child_text(node, "MaxWidth")
                .and_then(|value| value.parse().ok())
                .unwrap_or_default(),
            max_height: child_text(node, "MaxHeight")
                .and_then(|value| value.parse().ok())
                .unwrap_or_default(),
            color_modes,
            formats,
            resolutions,
        }
    }

    /// Returns whether the source supports the exact resolution in dpi.
    pub fn supports_resolution(&self, dpi: u32) -> bool {
        self.resolutions.contains(&dpi)
    }

    /// Returns whether the source supports the exact MIME type.
    pub fn supports_format(&self, format: &str) -> bool {
        self.formats.iter().any(|item| item == format)
    }

    /// Returns whether the source supports the color mode.
    pub fn supports_color_mode(&self, color_mode: ColorMode) -> bool {
        self.color_modes.contains(&color_mode)
    }
}

fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children()
        .find(|child| child.is_element() && child.tag_name().name() == name)
}

fn children_named<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Vec<Node<'a, 'input>> {
    node.children()
        .filter(|child| child.is_element() && child.tag_name().name() == name)
        .collect()
}

fn child_text<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<&'a str> {
    child(node, name)
        .and_then(|child| child.text())
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn parse_color_mode(value: &str) -> Option<ColorMode> {
    match value {
        "RGB24" => Some(ColorMode::Color),
        "Grayscale8" => Some(ColorMode::Grayscale),
        "BlackAndWhite1" => Some(ColorMode::BlackAndWhite),
        _ => None,
    }
}

fn push_unique<T: PartialEq>(values: &mut Vec<T>, value: T) {
    if !values.contains(&value) {
        values.push(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPABILITIES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<scan:ScannerCapabilities xmlns:scan="http://schemas.hp.com/imaging/escl/2011/05/03" xmlns:pwg="http://www.pwg.org/schemas/2010/12/sm">
  <pwg:Version>2.63</pwg:Version>
  <pwg:MakeAndModel>Test Scanner</pwg:MakeAndModel>
  <scan:Manufacturer>Test</scan:Manufacturer>
  <pwg:SerialNumber>SN123456</pwg:SerialNumber>
  <scan:UUID>00000000-0000-0000-0000-000000000000</scan:UUID>
  <scan:Platen>
    <scan:PlatenInputCaps>
      <scan:MaxWidth>2550</scan:MaxWidth>
      <scan:MaxHeight>3507</scan:MaxHeight>
      <scan:SettingProfiles>
        <scan:SettingProfile>
          <scan:ColorModes>
            <scan:ColorMode>BlackAndWhite1</scan:ColorMode>
            <scan:ColorMode>Grayscale8</scan:ColorMode>
            <scan:ColorMode>RGB24</scan:ColorMode>
          </scan:ColorModes>
          <scan:DocumentFormats>
            <pwg:DocumentFormat>application/pdf</pwg:DocumentFormat>
            <pwg:DocumentFormat>image/jpeg</pwg:DocumentFormat>
            <scan:DocumentFormatExt>application/pdf</scan:DocumentFormatExt>
            <scan:DocumentFormatExt>image/jpeg</scan:DocumentFormatExt>
          </scan:DocumentFormats>
          <scan:SupportedResolutions>
            <scan:DiscreteResolutions>
              <scan:DiscreteResolution>
                <scan:XResolution>200</scan:XResolution>
                <scan:YResolution>200</scan:YResolution>
              </scan:DiscreteResolution>
              <scan:DiscreteResolution>
                <scan:XResolution>100</scan:XResolution>
                <scan:YResolution>100</scan:YResolution>
              </scan:DiscreteResolution>
              <scan:DiscreteResolution>
                <scan:XResolution>300</scan:XResolution>
                <scan:YResolution>300</scan:YResolution>
              </scan:DiscreteResolution>
            </scan:DiscreteResolutions>
          </scan:SupportedResolutions>
        </scan:SettingProfile>
      </scan:SettingProfiles>
    </scan:PlatenInputCaps>
  </scan:Platen>
  <scan:Adf>
    <scan:AdfSimplexInputCaps>
      <scan:MaxWidth>2550</scan:MaxWidth>
      <scan:MaxHeight>4200</scan:MaxHeight>
      <scan:SettingProfiles>
        <scan:SettingProfile>
          <scan:ColorModes>
            <scan:ColorMode>RGB24</scan:ColorMode>
          </scan:ColorModes>
          <scan:DocumentFormats>
            <pwg:DocumentFormat>image/jpeg</pwg:DocumentFormat>
          </scan:DocumentFormats>
          <scan:SupportedResolutions>
            <scan:DiscreteResolutions>
              <scan:DiscreteResolution>
                <scan:XResolution>300</scan:XResolution>
                <scan:YResolution>300</scan:YResolution>
              </scan:DiscreteResolution>
            </scan:DiscreteResolutions>
          </scan:SupportedResolutions>
        </scan:SettingProfile>
      </scan:SettingProfiles>
    </scan:AdfSimplexInputCaps>
  </scan:Adf>
</scan:ScannerCapabilities>"#;

    #[test]
    fn parses_device_and_sources() {
        let capabilities = Capabilities::parse(CAPABILITIES_XML).expect("valid XML");

        assert_eq!(capabilities.version, "2.63");
        assert_eq!(capabilities.make_and_model, "Test Scanner");
        assert_eq!(capabilities.manufacturer, "Test");
        assert_eq!(capabilities.serial_number.as_deref(), Some("SN123456"));
        assert_eq!(capabilities.sources.len(), 2);
        assert!(capabilities.source(ScanSource::AdfDuplex).is_none());
    }

    #[test]
    fn parses_platen_capabilities() {
        let capabilities = Capabilities::parse(CAPABILITIES_XML).expect("valid XML");
        let platen = capabilities
            .source(ScanSource::Platen)
            .expect("platen source");

        assert_eq!(platen.max_width, 2550);
        assert_eq!(platen.max_height, 3507);
        assert_eq!(
            platen.color_modes,
            vec![
                ColorMode::BlackAndWhite,
                ColorMode::Grayscale,
                ColorMode::Color
            ]
        );
        assert!(platen.supports_format("application/pdf"));
        assert!(platen.supports_format("image/jpeg"));
        assert_eq!(platen.resolutions, vec![100, 200, 300]);
        assert!(platen.supports_resolution(300));
        assert!(!platen.supports_resolution(600));
    }

    #[test]
    fn parses_adf_capabilities() {
        let capabilities = Capabilities::parse(CAPABILITIES_XML).expect("valid XML");
        let adf = capabilities
            .source(ScanSource::AdfSimplex)
            .expect("ADF source");

        assert_eq!(adf.max_height, 4200);
        assert_eq!(adf.resolutions, vec![300]);
        assert!(adf.supports_format("image/jpeg"));
        assert!(!adf.supports_format("application/pdf"));
    }

    #[test]
    fn rejects_unknown_root() {
        let error = Capabilities::parse("<scan:Other/>").expect_err("invalid root");
        assert!(matches!(error, ScannerError::ProtocolError(_)));
    }
}
