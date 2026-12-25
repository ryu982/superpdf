use crate::error::{Result, SuperPdfError};
use std::fs::File;
use std::io::Write;
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// Rendered visual & fallback text payload for one exported page.
#[derive(Debug, Clone)]
pub struct ExportPageContent {
    pub width_pt: f32,
    pub height_pt: f32,
    pub png_bytes: Option<Vec<u8>>,
    pub img_px: Option<(u32, u32)>,
    pub fallback_text: String,
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

/// Writes a file next to `output_path` and only then puts it in place, so that a failure leaves the old file as it was.
pub(crate) fn atomic_write_via_temp<F>(output_path: &Path, writer: F) -> Result<()>
where
    F: FnOnce(&Path) -> Result<()>,
{
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp_name = format!(
        ".{}.superpdf_tmp_{}",
        output_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("export"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = output_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(tmp_name);

    if let Err(e) = writer(&tmp_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }

    if let Err(e) = std::fs::rename(&tmp_path, output_path) {
        // Open elsewhere, on a network drive for instance. The old file makes way, but is put back if this fails too
        let mut old_path = tmp_path.clone().into_os_string();
        old_path.push(".old");
        let is_replaced = std::fs::rename(output_path, &old_path).is_ok()
            && std::fs::rename(&tmp_path, output_path).is_ok();
        if !is_replaced {
            let _ = std::fs::rename(&old_path, output_path);
            let _ = std::fs::remove_file(&tmp_path);
            return Err(SuperPdfError::Io(e));
        }
        let _ = std::fs::remove_file(&old_path);
    }
    Ok(())
}

// =========================================================================
// 1. Pure-Rust OpenXML (.docx) Exporter
// =========================================================================

/// Generates a valid OpenXML `.docx` containing the given pages (exact portrait/landscape dimensions,
/// crisp embedded composited page PNGs preserving mosaics/stamps/layout, or fallback text paragraphs).
pub fn export_pages_to_docx_builtin(pages: &[ExportPageContent], output_path: &Path) -> Result<()> {
    if pages.is_empty() {
        return Err(SuperPdfError::EmptyDocument);
    }

    atomic_write_via_temp(output_path, |tmp_path| {
        let file = File::create(tmp_path)?;
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let has_images = pages.iter().any(|p| p.png_bytes.is_some());

        // 1. [Content_Types].xml
        let png_ct = if has_images {
            r#"<Default Extension="png" ContentType="image/png"/>"#
        } else {
            ""
        };
        let content_types = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  {png_ct}
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#
        );
        zip.start_file("[Content_Types].xml", opts)
            .map_err(|e| SuperPdfError::Conversion {
                format: "DOCX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(content_types.as_bytes())?;

        // 2. _rels/.rels
        let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;
        zip.start_file("_rels/.rels", opts)
            .map_err(|e| SuperPdfError::Conversion {
                format: "DOCX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(root_rels.as_bytes())?;

        // 3. word/styles.xml (clean Korean-friendly Malgun Gothic default style)
        let styles_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:rPrDefault>
      <w:rPr>
        <w:rFonts w:ascii="Malgun Gothic" w:hAnsi="Malgun Gothic" w:eastAsia="Malgun Gothic" w:cs="Malgun Gothic"/>
        <w:sz w:val="20"/>
        <w:szCs w:val="20"/>
      </w:rPr>
    </w:rPrDefault>
    <w:pPrDefault>
      <w:pPr>
        <w:spacing w:before="0" w:after="0" w:line="240" w:lineRule="auto"/>
      </w:pPr>
    </w:pPrDefault>
  </w:docDefaults>
</w:styles>"#;
        zip.start_file("word/styles.xml", opts)
            .map_err(|e| SuperPdfError::Conversion {
                format: "DOCX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(styles_xml.as_bytes())?;

        // 4. Write media files + build word/_rels/document.xml.rels
        let mut doc_rels = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
        );
        let mut page_rids: Vec<Option<String>> = Vec::with_capacity(pages.len());
        for (idx, page) in pages.iter().enumerate() {
            if let Some(ref png) = page.png_bytes {
                let rid = format!("rIdPage{}", idx + 1);
                let media_rel = format!("media/page_{:03}.png", idx + 1);
                let media_zip = format!("word/{media_rel}");
                zip.start_file(&media_zip, opts)
                    .map_err(|e| SuperPdfError::Conversion {
                        format: "DOCX".into(),
                        message: e.to_string(),
                    })?;
                zip.write_all(png)?;
                doc_rels.push_str(&format!(
                    "\n  <Relationship Id=\"{rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"{media_rel}\"/>"
                ));
                page_rids.push(Some(rid));
            } else {
                page_rids.push(None);
            }
        }
        doc_rels.push_str("\n</Relationships>");
        zip.start_file("word/_rels/document.xml.rels", opts)
            .map_err(|e| SuperPdfError::Conversion {
                format: "DOCX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(doc_rels.as_bytes())?;

        // 5. word/document.xml
        let mut body = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
  <w:body>"#,
        );

        let last_idx = pages.len() - 1;
        for (idx, page) in pages.iter().enumerate() {
            let w_pt = page.width_pt.max(72.0);
            let h_pt = page.height_pt.max(72.0);
            // 1 pt = 20 twips, 1 pt = 12700 EMUs
            let w_twips = (w_pt * 20.0).round() as u32;
            let h_twips = (h_pt * 20.0).round() as u32;
            let orient_attr = if w_pt > h_pt {
                r#" w:orient="landscape""#
            } else {
                ""
            };
            // Slight 2pt safety margin prevents accidental blank overflow page in Word/Hancom
            let cx_emu = ((w_pt - 2.0).max(36.0) * 12700.0).round() as u64;
            let cy_emu = ((h_pt - 2.0).max(36.0) * 12700.0).round() as u64;
            let (fit_cx, fit_cy) = if let Some((iw, ih)) = page.img_px {
                if iw > 0 && ih > 0 {
                    let scale = (cx_emu as f64 / iw as f64).min(cy_emu as f64 / ih as f64);
                    (
                        ((iw as f64 * scale).round() as u64).max(12700),
                        ((ih as f64 * scale).round() as u64).max(12700),
                    )
                } else {
                    (cx_emu, cy_emu)
                }
            } else {
                (cx_emu, cy_emu)
            };

            let sect_pr = format!(
                r#"<w:sectPr><w:pgSz w:w="{w_twips}" w:h="{h_twips}"{orient_attr}/><w:pgMar w:top="0" w:right="0" w:bottom="0" w:left="0" w:header="0" w:footer="0" w:gutter="0"/></w:sectPr>"#
            );

            if let Some(ref rid) = page_rids[idx] {
                let doc_pr_id = idx + 1;
                let p_sect = if idx < last_idx {
                    format!("<w:pPr><w:jc w:val=\"center\"/>{sect_pr}</w:pPr>")
                } else {
                    "<w:pPr><w:jc w:val=\"center\"/></w:pPr>".to_string()
                };
                body.push_str(&format!(
                    r#"
    <w:p>
      {p_sect}
      <w:r>
        <w:drawing>
          <wp:inline distT="0" distB="0" distL="0" distR="0">
            <wp:extent cx="{fit_cx}" cy="{fit_cy}"/>
            <wp:effectExtent l="0" t="0" r="0" b="0"/>
            <wp:docPr id="{doc_pr_id}" name="Page {doc_pr_id}"/>
            <wp:cNvGraphicFramePr>
              <a:graphicFrameLocks xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" noChangeAspect="1"/>
            </wp:cNvGraphicFramePr>
            <a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
              <a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
                <pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
                  <pic:nvPicPr>
                    <pic:cNvPr id="{doc_pr_id}" name="page_{doc_pr_id:03}.png"/>
                    <pic:cNvPicPr/>
                  </pic:nvPicPr>
                  <pic:blipFill>
                    <a:blip r:embed="{rid}"/>
                    <a:stretch><a:fillRect/></a:stretch>
                  </pic:blipFill>
                  <pic:spPr>
                    <a:xfrm><a:off x="0" y="0"/><a:ext cx="{fit_cx}" cy="{fit_cy}"/></a:xfrm>
                    <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
                  </pic:spPr>
                </pic:pic>
              </a:graphicData>
            </a:graphic>
          </wp:inline>
        </w:drawing>
      </w:r>
    </w:p>"#
                ));
            } else {
                let lines: Vec<&str> = page.fallback_text.lines().collect();
                if lines.is_empty() {
                    body.push_str("\n    <w:p/>");
                } else {
                    for line in lines {
                        body.push_str(&format!(
                            "\n    <w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
                            xml_escape(line)
                        ));
                    }
                }
                if idx < last_idx {
                    body.push_str(&format!("\n    <w:p><w:pPr>{sect_pr}</w:pPr></w:p>"));
                }
            }

            if idx == last_idx {
                body.push_str(&format!("\n    {sect_pr}"));
            }
        }

        body.push_str("\n  </w:body>\n</w:document>");
        zip.start_file("word/document.xml", opts)
            .map_err(|e| SuperPdfError::Conversion {
                format: "DOCX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(body.as_bytes())?;

        zip.finish().map_err(|e| SuperPdfError::Conversion {
            format: "DOCX".into(),
            message: e.to_string(),
        })?;
        Ok(())
    })
}

// =========================================================================
// 2. Pure-Rust KS X 6101 (.hwpx) Exporter
// =========================================================================

/// Generates a spec-compliant KS X 6101 `.hwpx` package (readable by Hancom Office, Polaris Office,
/// and SuperPDF) with embedded high-resolution composited page PNGs (or fallback text paragraphs).
pub fn export_pages_to_hwpx_builtin(pages: &[ExportPageContent], output_path: &Path) -> Result<()> {
    if pages.is_empty() {
        return Err(SuperPdfError::EmptyDocument);
    }

    atomic_write_via_temp(output_path, |tmp_path| {
        let file = File::create(tmp_path)?;
        let mut zip = ZipWriter::new(file);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        // 1. mimetype MUST be the first entry and stored UNCOMPRESSED per OCF / KS X 6101
        zip.start_file("mimetype", stored)
            .map_err(|e| SuperPdfError::Conversion {
                format: "HWPX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(b"application/hwp+zip")?;

        // 2. version.xml
        let version_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?><hv:HCFVersion xmlns:hv="http://www.hancom.co.kr/hwpml/2011/version" tagetApplication="WORDPROCESSOR" major="5" minor="1" micro="1" buildNumber="0" os="1" xmlVersion="1.5" application="SuperPDF" appVersion="1, 0, 0, 0"/>"#;
        zip.start_file("version.xml", deflated)
            .map_err(|e| SuperPdfError::Conversion {
                format: "HWPX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(version_xml.as_bytes())?;

        // 3. settings.xml
        let settings_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?><ha:HWPApplicationSetting xmlns:ha="http://www.hancom.co.kr/hwpml/2011/app" xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0"><ha:CaretPosition listIDRef="0" paraIDRef="0" pos="0"/></ha:HWPApplicationSetting>"#;
        zip.start_file("settings.xml", deflated)
            .map_err(|e| SuperPdfError::Conversion {
                format: "HWPX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(settings_xml.as_bytes())?;

        // 4. META-INF/container.xml & META-INF/manifest.xml
        let container_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?><ocf:container xmlns:ocf="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:hpf="http://www.hancom.co.kr/schema/2011/hpf"><ocf:rootfiles><ocf:rootfile full-path="Contents/content.hpf" media-type="application/hwpml-package+xml"/><ocf:rootfile full-path="Preview/PrvText.txt" media-type="text/plain"/></ocf:rootfiles></ocf:container>"#;
        zip.start_file("META-INF/container.xml", deflated)
            .map_err(|e| SuperPdfError::Conversion {
                format: "HWPX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(container_xml.as_bytes())?;

        let manifest_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?><odf:manifest xmlns:odf="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#;
        zip.start_file("META-INF/manifest.xml", deflated)
            .map_err(|e| SuperPdfError::Conversion {
                format: "HWPX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(manifest_xml.as_bytes())?;

        // 5. Contents/header.xml (minimal complete Hancom style/font definitions)
        let header_xml = build_minimal_hwpx_header_xml();
        zip.start_file("Contents/header.xml", deflated)
            .map_err(|e| SuperPdfError::Conversion {
                format: "HWPX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(header_xml.as_bytes())?;

        // 6. Embed BinData/image{i}.png + build Contents/content.hpf
        let mut hpf_items = String::from(
            r#"<opf:item id="header" href="Contents/header.xml" media-type="application/xml"/>"#,
        );
        let mut page_img_ids: Vec<Option<String>> = Vec::with_capacity(pages.len());
        for (idx, page) in pages.iter().enumerate() {
            if let Some(ref png) = page.png_bytes {
                let img_id = format!("image{}", idx + 1);
                let href = format!("BinData/{img_id}.png");
                zip.start_file(&href, stored)
                    .map_err(|e| SuperPdfError::Conversion {
                        format: "HWPX".into(),
                        message: e.to_string(),
                    })?;
                zip.write_all(png)?;
                hpf_items.push_str(&format!(
                    r#"<opf:item id="{img_id}" href="{href}" media-type="image/png" isEmbeded="1"/>"#
                ));
                page_img_ids.push(Some(img_id));
            } else {
                page_img_ids.push(None);
            }
        }
        hpf_items.push_str(
            r#"<opf:item id="section0" href="Contents/section0.xml" media-type="application/xml"/><opf:item id="settings" href="settings.xml" media-type="application/xml"/>"#,
        );

        let content_hpf = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?><opf:package xmlns:ha="http://www.hancom.co.kr/hwpml/2011/app" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hp10="http://www.hancom.co.kr/hwpml/2016/paragraph" xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hc="http://www.hancom.co.kr/hwpml/2011/core" xmlns:hh="http://www.hancom.co.kr/hwpml/2011/head" xmlns:hhs="http://www.hancom.co.kr/hwpml/2011/history" xmlns:hm="http://www.hancom.co.kr/hwpml/2011/master-page" xmlns:hpf="http://www.hancom.co.kr/schema/2011/hpf" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf/" xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0" version="" unique-identifier="" id=""><opf:metadata><opf:title>SuperPDF Export</opf:title><opf:language>ko</opf:language><opf:meta name="creator" content="text">SuperPDF</opf:meta></opf:metadata><opf:manifest>{hpf_items}</opf:manifest><opf:spine><opf:itemref idref="header" linear="yes"/><opf:itemref idref="section0" linear="yes"/></opf:spine></opf:package>"#
        );
        zip.start_file("Contents/content.hpf", deflated)
            .map_err(|e| SuperPdfError::Conversion {
                format: "HWPX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(content_hpf.as_bytes())?;

        // 7. Contents/section0.xml (1 pt = 100 HWPUNIT)
        let first_w_hu = (pages[0].width_pt.max(72.0) * 100.0).round() as u32;
        let first_h_hu = (pages[0].height_pt.max(72.0) * 100.0).round() as u32;
        let landscape_str = if first_w_hu > first_h_hu {
            "NARROWLY"
        } else {
            "WIDELY"
        };

        let mut sec_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?><hs:sec xmlns:ha="http://www.hancom.co.kr/hwpml/2011/app" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hp10="http://www.hancom.co.kr/hwpml/2016/paragraph" xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hc="http://www.hancom.co.kr/hwpml/2011/core" xmlns:hh="http://www.hancom.co.kr/hwpml/2011/head" xmlns:hhs="http://www.hancom.co.kr/hwpml/2011/history" xmlns:hm="http://www.hancom.co.kr/hwpml/2011/master-page" xmlns:hpf="http://www.hancom.co.kr/schema/2011/hpf" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf/" xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0">"#
        );

        let sec_pr = format!(
            r##"<hp:run charPrIDRef="0"><hp:secPr id="" textDirection="HORIZONTAL" spaceColumns="1134" tabStop="8000" tabStopVal="4000" tabStopUnit="HWPUNIT" outlineShapeIDRef="1" memoShapeIDRef="0" textVerticalWidthHead="0" masterPageCnt="0"><hp:grid lineGrid="0" charGrid="0" wonggojiFormat="0"/><hp:startNum pageStartsOn="BOTH" page="0" pic="0" tbl="0" equation="0"/><hp:visibility hideFirstHeader="0" hideFirstFooter="0" hideFirstMasterPage="0" border="SHOW_ALL" fill="SHOW_ALL" hideFirstPageNum="0" hideFirstEmptyLine="0" showLineNumber="0"/><hp:lineNumberShape restartType="0" countBy="0" distance="0" startNumber="0"/><hp:pagePr landscape="{landscape_str}" width="{first_w_hu}" height="{first_h_hu}" gutterType="LEFT_ONLY"><hp:margin header="0" footer="0" gutter="0" left="0" right="0" top="0" bottom="0"/></hp:pagePr><hp:footNotePr><hp:autoNumFormat type="DIGIT" userChar="" prefixChar="" suffixChar=")" supscript="0"/><hp:noteLine length="-1" type="SOLID" width="0.12 mm" color="#000000"/><hp:noteSpacing betweenNotes="283" belowLine="567" aboveLine="850"/><hp:numbering type="CONTINUOUS" newNum="1"/><hp:placement place="EACH_COLUMN" beneathText="0"/></hp:footNotePr><hp:endNotePr><hp:autoNumFormat type="DIGIT" userChar="" prefixChar="" suffixChar=")" supscript="0"/><hp:noteLine length="14692344" type="SOLID" width="0.12 mm" color="#000000"/><hp:noteSpacing betweenNotes="0" belowLine="567" aboveLine="850"/><hp:numbering type="CONTINUOUS" newNum="1"/><hp:placement place="END_OF_DOCUMENT" beneathText="0"/></hp:endNotePr><hp:pageBorderFill type="BOTH" borderFillIDRef="1" textBorder="PAPER" headerInside="0" footerInside="0" fillArea="PAPER"><hp:offset left="1417" right="1417" top="1417" bottom="1417"/></hp:pageBorderFill></hp:secPr><hp:ctrl><hp:colPr id="" type="NEWSPAPER" layout="LEFT" colCount="1" sameSz="1" sameGap="0"/></hp:ctrl></hp:run>"##
        );

        let mut prv_text = String::new();
        for (idx, page) in pages.iter().enumerate() {
            let pid = 100000u32 + idx as u32;
            let page_break = if idx == 0 { "0" } else { "1" };
            let maybe_sec_pr = if idx == 0 { sec_pr.as_str() } else { "" };

            if !page.fallback_text.trim().is_empty() {
                if !prv_text.is_empty() {
                    prv_text.push('\n');
                }
                prv_text.push_str(page.fallback_text.trim());
            }

            if let Some(ref img_id) = page_img_ids[idx] {
                // Fit within the section page box with 2pt safety margin to avoid extra empty page break
                let avail_w = first_w_hu.saturating_sub(200).max(3600);
                let avail_h = first_h_hu.saturating_sub(200).max(3600);
                let (pic_w, pic_h) = if let Some((iw, ih)) = page.img_px {
                    if iw > 0 && ih > 0 {
                        let scale = (avail_w as f64 / iw as f64).min(avail_h as f64 / ih as f64);
                        (
                            ((iw as f64 * scale).round() as u32).max(1000),
                            ((ih as f64 * scale).round() as u32).max(1000),
                        )
                    } else {
                        (avail_w, avail_h)
                    }
                } else {
                    (avail_w, avail_h)
                };
                let cx = pic_w / 2;
                let cy = pic_h / 2;
                let pic_id = 200000u32 + idx as u32;
                let inst_id = 300000u32 + idx as u32;

                sec_xml.push_str(&format!(
                    r#"<hp:p id="{pid}" paraPrIDRef="0" styleIDRef="0" pageBreak="{page_break}" columnBreak="0" merged="0">{maybe_sec_pr}<hp:run charPrIDRef="0"><hp:pic id="{pic_id}" zOrder="0" numberingType="PICTURE" textWrap="TOP_AND_BOTTOM" textFlow="BOTH_SIDES" lock="0" dropcapstyle="None" href="" groupLevel="0" instid="{inst_id}" reverse="0"><hp:offset x="0" y="0"/><hp:orgSz width="{pic_w}" height="{pic_h}"/><hp:curSz width="{pic_w}" height="{pic_h}"/><hp:flip horizontal="0" vertical="0"/><hp:rotationInfo angle="0" centerX="{cx}" centerY="{cy}" rotateimage="1"/><hp:renderingInfo><hc:transMatrix e1="1" e2="0" e3="0" e4="0" e5="1" e6="0"/><hc:scaMatrix e1="1" e2="0" e3="0" e4="0" e5="1" e6="0"/><hc:rotMatrix e1="1" e2="0" e3="0" e4="0" e5="1" e6="0"/></hp:renderingInfo><hc:img binaryItemIDRef="{img_id}" bright="0" contrast="0" effect="REAL_PIC" alpha="0"/><hp:imgRect><hc:pt0 x="0" y="0"/><hc:pt1 x="{pic_w}" y="0"/><hc:pt2 x="{pic_w}" y="{pic_h}"/><hc:pt3 x="0" y="{pic_h}"/></hp:imgRect><hp:imgClip left="0" right="0" top="0" bottom="0"/><hp:inMargin left="0" right="0" top="0" bottom="0"/><hp:imgDim dimwidth="0" dimheight="0"/><hp:effects/><hp:sz width="{pic_w}" widthRelTo="ABSOLUTE" height="{pic_h}" heightRelTo="ABSOLUTE" protect="0"/><hp:pos treatAsChar="1" affectLSpacing="0" flowWithText="1" allowOverlap="0" holdAnchorAndSO="0" vertRelTo="PARA" horzRelTo="COLUMN" vertAlign="TOP" horzAlign="LEFT" vertOffset="0" horzOffset="0"/><hp:outMargin left="0" right="0" top="0" bottom="0"/></hp:pic><hp:t/></hp:run></hp:p>"#
                ));
            } else {
                let mut wrote_any = false;
                for (li, line) in page.fallback_text.lines().enumerate() {
                    let line_pid = pid * 100 + li as u32;
                    let pb = if li == 0 { page_break } else { "0" };
                    let sp = if li == 0 { maybe_sec_pr } else { "" };
                    sec_xml.push_str(&format!(
                        r#"<hp:p id="{line_pid}" paraPrIDRef="0" styleIDRef="0" pageBreak="{pb}" columnBreak="0" merged="0">{sp}<hp:run charPrIDRef="0"><hp:t>{}</hp:t></hp:run></hp:p>"#,
                        xml_escape(line)
                    ));
                    wrote_any = true;
                }
                if !wrote_any {
                    sec_xml.push_str(&format!(
                        r#"<hp:p id="{pid}" paraPrIDRef="0" styleIDRef="0" pageBreak="{page_break}" columnBreak="0" merged="0">{maybe_sec_pr}<hp:run charPrIDRef="0"><hp:t/></hp:run></hp:p>"#
                    ));
                }
            }
        }
        sec_xml.push_str("</hs:sec>");

        zip.start_file("Contents/section0.xml", deflated)
            .map_err(|e| SuperPdfError::Conversion {
                format: "HWPX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(sec_xml.as_bytes())?;

        // 8. Preview/PrvText.txt
        let prv_sample: String = if prv_text.is_empty() {
            format!("SuperPDF 내보내기 ({}페이지)", pages.len())
        } else {
            prv_text.chars().take(1024).collect()
        };
        zip.start_file("Preview/PrvText.txt", deflated)
            .map_err(|e| SuperPdfError::Conversion {
                format: "HWPX".into(),
                message: e.to_string(),
            })?;
        zip.write_all(prv_sample.as_bytes())?;

        zip.finish().map_err(|e| SuperPdfError::Conversion {
            format: "HWPX".into(),
            message: e.to_string(),
        })?;
        Ok(())
    })
}

fn build_minimal_hwpx_header_xml() -> String {
    let mut fontfaces = String::new();
    for lang in [
        "HANGUL", "LATIN", "HANJA", "JAPANESE", "OTHER", "SYMBOL", "USER",
    ] {
        fontfaces.push_str(&format!(
            r#"<hh:fontface lang="{lang}" fontCnt="1"><hh:font id="0" face="함초롬바탕" type="TTF" isEmbedded="0"/></hh:fontface>"#
        ));
    }

    format!(
        r##"<?xml version="1.0" encoding="UTF-8" standalone="yes" ?><hh:head xmlns:ha="http://www.hancom.co.kr/hwpml/2011/app" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hp10="http://www.hancom.co.kr/hwpml/2016/paragraph" xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hc="http://www.hancom.co.kr/hwpml/2011/core" xmlns:hh="http://www.hancom.co.kr/hwpml/2011/head" xmlns:hhs="http://www.hancom.co.kr/hwpml/2011/history" xmlns:hm="http://www.hancom.co.kr/hwpml/2011/master-page" xmlns:hpf="http://www.hancom.co.kr/schema/2011/hpf" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:opf="http://www.idpf.org/2007/opf/" xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0" version="1.5" secCnt="1"><hh:beginNum page="1" footnote="1" endnote="1" pic="1" tbl="1" equation="1"/><hh:refList><hh:fontfaces itemCnt="7">{fontfaces}</hh:fontfaces><hh:borderFills itemCnt="2"><hh:borderFill id="1" threeD="0" shadow="0" centerLine="NONE" breakCellSeparateLine="0"><hh:slash type="NONE" Crooked="0" isCounter="0"/><hh:backSlash type="NONE" Crooked="0" isCounter="0"/><hh:leftBorder type="NONE" width="0.1 mm" color="#000000"/><hh:rightBorder type="NONE" width="0.1 mm" color="#000000"/><hh:topBorder type="NONE" width="0.1 mm" color="#000000"/><hh:bottomBorder type="NONE" width="0.1 mm" color="#000000"/><hh:diagonal type="SOLID" width="0.1 mm" color="#000000"/></hh:borderFill><hh:borderFill id="2" threeD="0" shadow="0" centerLine="NONE" breakCellSeparateLine="0"><hh:slash type="NONE" Crooked="0" isCounter="0"/><hh:backSlash type="NONE" Crooked="0" isCounter="0"/><hh:leftBorder type="NONE" width="0.1 mm" color="#000000"/><hh:rightBorder type="NONE" width="0.1 mm" color="#000000"/><hh:topBorder type="NONE" width="0.1 mm" color="#000000"/><hh:bottomBorder type="NONE" width="0.1 mm" color="#000000"/><hh:diagonal type="SOLID" width="0.1 mm" color="#000000"/><hc:fillBrush><hc:winBrush faceColor="none" hatchColor="#999999" alpha="0"/></hc:fillBrush></hh:borderFill></hh:borderFills><hh:charProperties itemCnt="1"><hh:charPr id="0" height="1000" textColor="#000000" shadeColor="none" useFontSpace="0" useKerning="0" symMark="NONE" borderFillIDRef="2"><hh:fontRef hangul="0" latin="0" hanja="0" japanese="0" other="0" symbol="0" user="0"/><hh:ratio hangul="100" latin="100" hanja="100" japanese="100" other="100" symbol="100" user="100"/><hh:spacing hangul="0" latin="0" hanja="0" japanese="0" other="0" symbol="0" user="0"/><hh:relSz hangul="100" latin="100" hanja="100" japanese="100" other="100" symbol="100" user="100"/><hh:offset hangul="0" latin="0" hanja="0" japanese="0" other="0" symbol="0" user="0"/></hh:charPr></hh:charProperties><hh:tabProperties itemCnt="1"><hh:tabPr id="0" autoTabLeft="0" autoTabRight="0"/></hh:tabProperties><hh:numberings itemCnt="1"><hh:numbering id="1" start="0"><hh:paraHead start="1" level="1" align="LEFT" useInstWidth="1" autoIndent="1" widthAdjust="0" textOffsetType="PERCENT" textOffset="50" numFormat="DIGIT" charPrIDRef="4294967295" checkable="0">^1.</hh:paraHead></hh:numbering></hh:numberings><hh:paraProperties itemCnt="1"><hh:paraPr id="0" tabPrIDRef="0" condense="0" fontLineHeight="0" snapToGrid="1" suppressLineNumbers="0" checked="0"><hh:align horizontal="CENTER" vertical="BASELINE"/><hh:heading type="NONE" idRef="0" level="0"/><hh:breakSetting breakLatinWord="KEEP_WORD" breakNonLatinWord="KEEP_WORD" widowOrphan="0" keepWithNext="0" keepLines="0" pageBreakBefore="0" lineWrap="BREAK"/><hh:autoSpacing eAsianEng="0" eAsianNum="0"/><hh:margin><hc:intent value="0" unit="HWPUNIT"/><hc:left value="0" unit="HWPUNIT"/><hc:right value="0" unit="HWPUNIT"/><hc:prev value="0" unit="HWPUNIT"/><hc:next value="0" unit="HWPUNIT"/></hh:margin><hh:lineSpacing type="PERCENT" value="100" unit="HWPUNIT"/><hh:border borderFillIDRef="2" offsetLeft="0" offsetRight="0" offsetTop="0" offsetBottom="0" connect="0" ignoreMargin="0"/></hh:paraPr></hh:paraProperties><hh:styles itemCnt="1"><hh:style id="0" type="PARA" name="바탕글" engName="Normal" paraPrIDRef="0" charPrIDRef="0" nextStyleIDRef="0" langID="1042" lockForm="0"/></hh:styles></hh:refList><hh:compatibleDocument targetProgram="HWP201X"><hh:layoutCompatibility/></hh:compatibleDocument><hh:docOption><hh:linkinfo path="" pageInherit="0" footnoteInherit="0"/></hh:docOption></hh:head>"##
    )
}
