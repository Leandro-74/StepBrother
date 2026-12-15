use anyhow::{Result, bail};

/// Dimensions and component count parsed from a JPEG frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JpegInfo {
    pub width: u32,
    pub height: u32,
    pub components: u8,
}

/// Parses the first `SOF` segment of a JPEG image.
pub(crate) fn jpeg_info(bytes: &[u8]) -> Result<JpegInfo> {
    if bytes.len() < 2 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        bail!("not a JPEG image");
    }

    let mut i = 2_usize;
    while i + 1 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        // Standalone markers (TEM, RSTn, SOI, EOI) carry no segment length.
        if marker == 0x01 || (0xD0..=0xD9).contains(&marker) {
            i += 2;
            continue;
        }
        if i + 3 >= bytes.len() {
            bail!("truncated JPEG segment");
        }
        let segment_len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if segment_len < 2 {
            bail!("invalid JPEG segment length");
        }
        if is_sof(marker) {
            if i + 9 >= bytes.len() {
                bail!("truncated JPEG frame header");
            }
            let height = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            let width = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
            let components = bytes[i + 9];
            return Ok(JpegInfo {
                width,
                height,
                components,
            });
        }
        i += 2 + segment_len;
    }

    bail!("no JPEG frame header found")
}

fn is_sof(marker: u8) -> bool {
    matches!(
        marker,
        0xC0 | 0xC1 | 0xC2 | 0xC3 | 0xC5 | 0xC6 | 0xC7 | 0xC9 | 0xCA | 0xCB | 0xCD | 0xCE | 0xCF
    )
}

/// One JPEG page to embed in the assembled document.
pub(crate) struct PdfPage<'a> {
    pub jpeg: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub components: u8,
}

/// Assembles a PDF with one page per JPEG, in order.
///
/// Page sizes are width/height in points (1/72 inch) at the given DPI.
pub(crate) fn assemble_pdf(pages: &[PdfPage<'_>], dpi: u32) -> Result<Vec<u8>> {
    if pages.is_empty() {
        bail!("cannot assemble a PDF without pages");
    }
    if dpi == 0 {
        bail!("dpi must be greater than 0");
    }

    let object_count = 2 + pages.len() * 3;
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    // Binary marker comment so tools treat the file as binary data.
    out.extend_from_slice(b"%\xE2\xE3\xCF\xD3\n");

    let mut offsets = Vec::with_capacity(object_count);
    let mut push_object = |out: &mut Vec<u8>, id: usize, body: &[u8]| {
        offsets.push(out.len());
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };

    let kids = (0..pages.len())
        .map(|index| format!("{} 0 R", 3 + index * 3))
        .collect::<Vec<_>>()
        .join(" ");
    push_object(&mut out, 1, b"<< /Type /Catalog /Pages 2 0 R >>");
    push_object(
        &mut out,
        2,
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()).as_bytes(),
    );

    for (index, page) in pages.iter().enumerate() {
        let page_id = 3 + index * 3;
        let content_id = page_id + 1;
        let image_id = page_id + 2;
        let width_pt = page.width as f64 * 72.0 / dpi as f64;
        let height_pt = page.height as f64 * 72.0 / dpi as f64;

        push_object(
            &mut out,
            page_id,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width_pt:.2} {height_pt:.2}] \
                 /Resources << /XObject << /Im{index} {image_id} 0 R >> >> \
                 /Contents {content_id} 0 R >>"
            )
            .as_bytes(),
        );

        let content = format!("q\n{width_pt:.2} 0 0 {height_pt:.2} 0 0 cm\n/Im{index} Do\nQ\n");
        let mut content_obj = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
        content_obj.extend_from_slice(content.as_bytes());
        content_obj.extend_from_slice(b"endstream");
        push_object(&mut out, content_id, &content_obj);

        let (color_space, decode) = match page.components {
            1 => ("/DeviceGray", ""),
            3 => ("/DeviceRGB", ""),
            4 => ("/DeviceCMYK", " /Decode [1 0 1 0 1 0 1 0]"),
            other => bail!("unsupported JPEG component count: {other}"),
        };
        let mut image_obj = format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} \
             /ColorSpace {color_space}{decode} /BitsPerComponent 8 \
             /Filter /DCTDecode /Length {} >>\nstream\n",
            page.width,
            page.height,
            page.jpeg.len()
        )
        .into_bytes();
        image_obj.extend_from_slice(page.jpeg);
        image_obj.extend_from_slice(b"\nendstream");
        push_object(&mut out, image_id, &image_obj);
    }

    let xref_pos = out.len();
    let mut xref = format!("xref\n0 {}\n", object_count + 1);
    xref.push_str("0000000000 65535 f \n");
    for offset in &offsets {
        xref.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.extend_from_slice(xref.as_bytes());
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            object_count + 1
        )
        .as_bytes(),
    );

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_jpeg(width: u16, height: u16, components: u8) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8]; // SOI
        // APP0 segment, length 4 (2 length bytes + "AB").
        bytes.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x04, b'A', b'B']);
        // SOF0 segment.
        bytes.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x08, 8]);
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.push(components);
        bytes
    }

    #[test]
    fn parses_jpeg_frame_header() {
        let info = jpeg_info(&minimal_jpeg(1680, 2195, 3)).expect("jpeg info");
        assert_eq!(info.width, 1680);
        assert_eq!(info.height, 2195);
        assert_eq!(info.components, 3);
    }

    #[test]
    fn rejects_non_jpeg_data() {
        assert!(jpeg_info(b"%PDF-1.4 not a jpeg").is_err());
    }

    #[test]
    fn assembles_pdf_with_valid_cross_reference() {
        let jpeg = minimal_jpeg(100, 200, 3);
        let pages = [
            PdfPage {
                jpeg: &jpeg,
                width: 100,
                height: 200,
                components: 3,
            },
            PdfPage {
                jpeg: &jpeg,
                width: 100,
                height: 200,
                components: 1,
            },
        ];

        let pdf = assemble_pdf(&pages, 200).expect("assemble");
        let text = String::from_utf8_lossy(&pdf);

        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/Count 2"));
        assert!(text.contains("/Filter /DCTDecode"));
        assert!(text.contains("/ColorSpace /DeviceRGB"));
        assert!(text.contains("/ColorSpace /DeviceGray"));
        // 100x200 px at 200 dpi is 36x72 points.
        assert!(text.contains("/MediaBox [0 0 36.00 72.00]"));

        // Every xref offset must point at its object header. Work on raw
        // bytes: the binary header marker is not valid UTF-8.
        let xref_pos = pdf
            .windows(6)
            .position(|window| window == b"\nxref\n")
            .expect("xref")
            + 1;
        let tail = String::from_utf8_lossy(&pdf[xref_pos..]);
        let lines: Vec<&str> = tail.lines().collect();
        let object_count: usize = lines[1]
            .split_whitespace()
            .nth(1)
            .expect("count")
            .parse()
            .expect("count number");
        for id in 1..object_count {
            let entry = lines[2 + id];
            let offset: usize = entry[..10].trim().parse().expect("offset");
            let header = format!("{id} 0 obj");
            assert_eq!(
                &pdf[offset..offset + header.len()],
                header.as_bytes(),
                "object {id}"
            );
        }
    }

    #[test]
    fn rejects_empty_page_list() {
        assert!(assemble_pdf(&[], 200).is_err());
    }
}
