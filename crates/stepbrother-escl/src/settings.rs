use stepbrother_core::{ColorMode, Result, ScanSettings, ScanSource, ScannerError};

use crate::Capabilities;

/// Builds the `ScanSettings` XML sent to `POST /eSCL/ScanJobs`.
pub fn scan_settings_xml(capabilities: &Capabilities, settings: &ScanSettings) -> Result<String> {
    let source = capabilities.source(settings.source).ok_or_else(|| {
        ScannerError::UnsupportedCapability(format!(
            "source {:?} is not supported by this scanner",
            settings.source
        ))
    })?;

    if !source.supports_resolution(settings.resolution_dpi) {
        return Err(ScannerError::UnsupportedCapability(format!(
            "resolution {} dpi is not supported for {:?}",
            settings.resolution_dpi, settings.source
        )));
    }

    let format = normalize_format(&settings.output_format)?;
    if !source.supports_format(format) {
        return Err(ScannerError::UnsupportedCapability(format!(
            "format {format} is not supported for {:?}",
            settings.source
        )));
    }

    if !source.supports_color_mode(settings.color_mode) {
        return Err(ScannerError::UnsupportedCapability(format!(
            "color mode {:?} is not supported for {:?}",
            settings.color_mode, settings.source
        )));
    }

    let (width, height) =
        page_dimensions(&settings.page_size, source.max_width, source.max_height)?;
    // The eSCL wire value for the document feeder is "Feeder".
    let input_source = match settings.source {
        ScanSource::Platen => "Platen",
        ScanSource::AdfSimplex | ScanSource::AdfDuplex => "Feeder",
    };
    let duplex = settings.source == ScanSource::AdfDuplex;
    let color_mode = match settings.color_mode {
        ColorMode::Color => "RGB24",
        ColorMode::Grayscale => "Grayscale8",
        ColorMode::BlackAndWhite => "BlackAndWhite1",
    };
    // Established eSCL clients always send Version 2.0 in ScanSettings,
    // even when the device reports a newer version in its capabilities.
    let version = "2.0";

    // Element names, namespaces and order follow the wire format used by
    // established eSCL clients; several devices silently fall back to
    // default settings when they do not match.
    // Compact form without inter-element whitespace: some device parsers
    // reject the pretty-printed variant and fall back to defaults.
    let duplex_element = if settings.source != ScanSource::Platen {
        format!("<scan:Duplex>{duplex}</scan:Duplex>")
    } else {
        String::new()
    };
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><scan:ScanSettings xmlns:pwg=\"http://www.pwg.org/schemas/2010/12/sm\" xmlns:scan=\"http://schemas.hp.com/imaging/escl/2011/05/03\"><pwg:Version>{}</pwg:Version><pwg:ScanRegions><pwg:ScanRegion><pwg:ContentRegionUnits>escl:ThreeHundredthsOfInches</pwg:ContentRegionUnits><pwg:XOffset>0</pwg:XOffset><pwg:YOffset>0</pwg:YOffset><pwg:Width>{width}</pwg:Width><pwg:Height>{height}</pwg:Height></pwg:ScanRegion></pwg:ScanRegions><pwg:InputSource>{input_source}</pwg:InputSource><scan:ColorMode>{color_mode}</scan:ColorMode><pwg:DocumentFormat>{format}</pwg:DocumentFormat><scan:DocumentFormatExt>{format}</scan:DocumentFormatExt><scan:XResolution>{}</scan:XResolution><scan:YResolution>{}</scan:YResolution>{duplex_element}</scan:ScanSettings>",
        escape_xml(version),
        settings.resolution_dpi,
        settings.resolution_dpi,
    );

    Ok(xml)
}

fn normalize_format(format: &str) -> Result<&'static str> {
    match format.trim().to_ascii_lowercase().as_str() {
        "pdf" | "application/pdf" => Ok("application/pdf"),
        "jpeg" | "jpg" | "image/jpeg" => Ok("image/jpeg"),
        "png" | "image/png" => Ok("image/png"),
        "tiff" | "tif" | "image/tiff" => Ok("image/tiff"),
        other => Err(ScannerError::InvalidRequest(format!(
            "unsupported output format: {other}"
        ))),
    }
}

fn page_dimensions(page_size: &str, max_width: u32, max_height: u32) -> Result<(u32, u32)> {
    let (width, height) = match page_size.trim().to_ascii_lowercase().as_str() {
        "a4" => (2481, 3508),
        "a5" => (1748, 2480),
        "letter" => (2550, 3300),
        "legal" => (2550, 4200),
        other => {
            return Err(ScannerError::InvalidRequest(format!(
                "unsupported page size: {other}"
            )));
        }
    };

    Ok((
        if max_width > 0 {
            width.min(max_width)
        } else {
            width
        },
        if max_height > 0 {
            height.min(max_height)
        } else {
            height
        },
    ))
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPABILITIES_XML: &str = r#"<scan:ScannerCapabilities xmlns:scan="http://schemas.hp.com/imaging/escl/2011/05/03" xmlns:pwg="http://www.pwg.org/schemas/2010/12/sm">
  <pwg:Version>2.63</pwg:Version>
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
          </scan:DocumentFormats>
          <scan:SupportedResolutions>
            <scan:DiscreteResolutions>
              <scan:DiscreteResolution>
                <scan:XResolution>200</scan:XResolution>
              </scan:DiscreteResolution>
              <scan:DiscreteResolution>
                <scan:XResolution>300</scan:XResolution>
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
      <scan:MaxHeight>3507</scan:MaxHeight>
      <scan:SettingProfiles>
        <scan:SettingProfile>
          <scan:ColorModes>
            <scan:ColorMode>RGB24</scan:ColorMode>
          </scan:ColorModes>
          <scan:DocumentFormats>
            <pwg:DocumentFormat>application/pdf</pwg:DocumentFormat>
            <pwg:DocumentFormat>image/jpeg</pwg:DocumentFormat>
          </scan:DocumentFormats>
          <scan:SupportedResolutions>
            <scan:DiscreteResolutions>
              <scan:DiscreteResolution>
                <scan:XResolution>300</scan:XResolution>
              </scan:DiscreteResolution>
            </scan:DiscreteResolutions>
          </scan:SupportedResolutions>
        </scan:SettingProfile>
      </scan:SettingProfiles>
    </scan:AdfSimplexInputCaps>
  </scan:Adf>
</scan:ScannerCapabilities>"#;

    fn capabilities() -> Capabilities {
        Capabilities::parse(CAPABILITIES_XML).expect("valid XML")
    }

    fn settings(source: ScanSource, dpi: u32, format: &str) -> ScanSettings {
        ScanSettings {
            source,
            resolution_dpi: dpi,
            color_mode: ColorMode::Color,
            page_size: "a4".to_owned(),
            output_format: format.to_owned(),
        }
    }

    #[test]
    fn generates_compact_adf_xml_matching_reference_clients() {
        let xml = scan_settings_xml(
            &capabilities(),
            &settings(ScanSource::AdfSimplex, 300, "jpeg"),
        )
        .expect("valid settings");

        assert_eq!(
            xml,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><scan:ScanSettings xmlns:pwg=\"http://www.pwg.org/schemas/2010/12/sm\" xmlns:scan=\"http://schemas.hp.com/imaging/escl/2011/05/03\"><pwg:Version>2.0</pwg:Version><pwg:ScanRegions><pwg:ScanRegion><pwg:ContentRegionUnits>escl:ThreeHundredthsOfInches</pwg:ContentRegionUnits><pwg:XOffset>0</pwg:XOffset><pwg:YOffset>0</pwg:YOffset><pwg:Width>2481</pwg:Width><pwg:Height>3507</pwg:Height></pwg:ScanRegion></pwg:ScanRegions><pwg:InputSource>Feeder</pwg:InputSource><scan:ColorMode>RGB24</scan:ColorMode><pwg:DocumentFormat>image/jpeg</pwg:DocumentFormat><scan:DocumentFormatExt>image/jpeg</scan:DocumentFormatExt><scan:XResolution>300</scan:XResolution><scan:YResolution>300</scan:YResolution><scan:Duplex>false</scan:Duplex></scan:ScanSettings>"
        );
    }

    #[test]
    fn generates_platen_jpeg_settings() {
        let xml = scan_settings_xml(&capabilities(), &settings(ScanSource::Platen, 200, "jpeg"))
            .expect("valid settings");

        assert!(xml.contains("<pwg:Version>2.0</pwg:Version>"));
        assert!(xml.contains("<pwg:InputSource>Platen</pwg:InputSource>"));
        assert!(xml.contains("<pwg:DocumentFormat>image/jpeg</pwg:DocumentFormat>"));
        assert!(xml.contains("<scan:DocumentFormatExt>image/jpeg</scan:DocumentFormatExt>"));
        assert!(xml.contains("escl:ThreeHundredthsOfInches"));
        assert!(xml.contains("<pwg:Width>2481</pwg:Width>"));
        assert!(xml.contains("<pwg:Height>3507</pwg:Height>"));
        assert!(xml.contains("<scan:ColorMode>RGB24</scan:ColorMode>"));
        assert!(xml.contains("<scan:XResolution>200</scan:XResolution>"));
        assert!(xml.contains("<scan:YResolution>200</scan:YResolution>"));
        assert!(!xml.contains("Duplex"));
    }

    #[test]
    fn generates_adf_pdf_settings() {
        let xml = scan_settings_xml(
            &capabilities(),
            &settings(ScanSource::AdfSimplex, 300, "pdf"),
        )
        .expect("valid settings");

        assert!(xml.contains("<pwg:InputSource>Feeder</pwg:InputSource>"));
        assert!(xml.contains("<pwg:DocumentFormat>application/pdf</pwg:DocumentFormat>"));
        assert!(xml.contains("<scan:Duplex>false</scan:Duplex>"));
    }

    #[test]
    fn rejects_unsupported_source() {
        let error = scan_settings_xml(
            &capabilities(),
            &settings(ScanSource::AdfDuplex, 300, "pdf"),
        )
        .expect_err("duplex is not supported");

        assert!(matches!(error, ScannerError::UnsupportedCapability(_)));
    }

    #[test]
    fn rejects_unsupported_resolution() {
        let error = scan_settings_xml(&capabilities(), &settings(ScanSource::Platen, 600, "jpeg"))
            .expect_err("600 dpi is not supported");

        assert!(matches!(error, ScannerError::UnsupportedCapability(_)));
    }

    #[test]
    fn rejects_unsupported_color_mode() {
        let mut settings = settings(ScanSource::AdfSimplex, 300, "pdf");
        settings.color_mode = ColorMode::BlackAndWhite;

        let error = scan_settings_xml(&capabilities(), &settings)
            .expect_err("black-and-white is not supported by the ADF source");

        assert!(matches!(error, ScannerError::UnsupportedCapability(_)));
    }

    #[test]
    fn rejects_unsupported_format() {
        let error = scan_settings_xml(&capabilities(), &settings(ScanSource::Platen, 200, "png"))
            .expect_err("png is not supported");

        assert!(matches!(error, ScannerError::UnsupportedCapability(_)));
    }
}
