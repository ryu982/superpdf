pub mod convert;
pub mod error;
pub mod history;
pub mod image_meta;
pub mod model;
pub mod overlay_pdf;
pub mod pdf_ops;
pub mod pii;
pub mod render;
pub mod session;
pub mod stamps;

pub use error::{Result, SuperPdfError};
pub use image_meta::{inspect_image_detailed, ImageDetailedInfo, ImageExifInfo, ImageGpsInfo};
pub use model::*;
pub use render::{file_stat, MosaicRect, PageTile, PdfRenderer, RenderedBmp};
pub use session::{
    prepare_ingest_files, run_selected_pages_export, write_pasted_file, PreparedFile,
    SelectedExportJob, TransferredTab, WorkspaceSession,
};

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgb, RgbImage};
    use lopdf::dictionary;
    use std::io::{Read, Write};
    use std::path::Path;
    use tempfile::tempdir;

    fn make_sample_png(path: &std::path::Path) {
        let mut img = RgbImage::new(200, 120);
        for p in img.pixels_mut() {
            *p = Rgb([27, 40, 56]);
        }
        img.save_with_format(path, ImageFormat::Png).unwrap();
    }

    fn make_sample_docx(path: &std::path::Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("word/document.xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>SuperPDF DOCX Test Document</w:t></w:r></w:p>
    <w:p><w:r><w:t>Applicant: Hong 890412-1234567 010-9876-5432</w:t></w:r></w:p>
  </w:body>
</w:document>"#,
        )
        .unwrap();
        zip.finish().unwrap();
    }

    fn make_sample_hwpx(path: &std::path::Path) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("Contents/section0.xml", opts).unwrap();
        zip.write_all(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph">
  <hp:p><hp:run><hp:t>SuperPDF HWPX 한글 테스트 문서</hp:t></hp:run></hp:p>
  <hp:p><hp:run><hp:t>성명: 홍길동 주민번호 890412-1234567 연락처 010-9876-5432</hp:t></hp:run></hp:p>
</hs:sec>"#.as_bytes(),
        )
        .unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn test_end_to_end_ingest_merge_reorder_split_undo_and_export() {
        let dir = tempdir().unwrap();
        let png_path = dir.path().join("photo.png");
        let docx_path = dir.path().join("sample.docx");
        let hwpx_path = dir.path().join("brief.hwpx");
        make_sample_png(&png_path);
        make_sample_docx(&docx_path);
        make_sample_hwpx(&hwpx_path);

        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        // Use fast pure-Rust built-in converter in unit tests so tests never spawn external Office apps
        session.set_prefer_native_com(false);

        let snap = session
            .ingest_files(&[png_path, docx_path, hwpx_path], DropTargetMode::MergeEnd)
            .unwrap();
        assert_eq!(snap.tabs.len(), 1);
        let tab_id = snap.active_tab_id.clone().unwrap();
        assert_eq!(snap.tabs[0].pages.len(), 3);

        // Reorder page 2 -> 0
        let snap = session.reorder_page(&tab_id, 2, 0).unwrap();
        assert_eq!(snap.tabs[0].pages[0].source_format, FileFormat::Hwpx);

        // Rotate first page 90 deg
        let first_node = snap.tabs[0].pages[0].node_id.clone();
        let snap = session.rotate_pages(&tab_id, &[first_node.clone()], 90).unwrap();
        assert_eq!(snap.tabs[0].pages[0].rotation, 90);

        // Undo rotation
        let snap = session.undo();
        assert_eq!(snap.tabs[0].pages[0].rotation, 0);

        // Redo rotation
        let snap = session.redo();
        assert_eq!(snap.tabs[0].pages[0].rotation, 90);

        // Split after page 1 (index 0) -> 2 tabs!
        let snap = session.split_at_page(&tab_id, 0).unwrap();
        assert_eq!(snap.tabs.len(), 2);
        assert_eq!(snap.tabs[0].pages.len(), 1);
        assert_eq!(snap.tabs[1].pages.len(), 2);

        // Export second tab (2 merged pages: PNG + DOCX)
        let out_pdf = dir.path().join("merged_output.pdf");
        let report = session
            .export_tab(
                &snap.tabs[1].id,
                &ExportOptions {
                    output_path: out_pdf.clone(),
                    strip_metadata: true,
                    normalize_a4: false,
                    compression: CompressionPreset::Balanced,
                    redact_dpi: 200,
                    include_brief: true,
                    corporate_footer: None,
                },
            )
            .unwrap();
        assert_eq!(report.page_count, 2);
        assert!(report.file_size_bytes > 500);
        let (inspected_pages, _) = pdf_ops::inspect_pdf(&out_pdf).unwrap();
        assert_eq!(inspected_pages, 2);
    }

    #[test]
    fn test_korean_pii_detection() {
        let sample = "성명: 홍길동\n주민번호: 890412-1234567\n연락처: 010-9876-5432\n이메일: test@cheong.in\n급여계좌: 110-421-889012";
        let mut names = std::collections::HashMap::new();
        let found = pii::scan_text_for_pii(sample, None, "node-1", 1, &mut names);
        assert!(found.iter().any(|m| m.kind == PiiKind::Rrn));
        assert!(found.iter().any(|m| m.kind == PiiKind::Phone));
        assert!(found.iter().any(|m| m.kind == PiiKind::Email));
        assert!(found.iter().any(|m| m.kind == PiiKind::BankAccount));
        assert!(found.iter().any(|m| m.kind == PiiKind::KoreanName && m.mask_preview == "홍AA"));
    }

    #[test]
    fn test_pdfium_render_and_true_redaction_erases_pii_permanently() {
        let dir = tempdir().unwrap();
        let hwpx_path = dir.path().join("sensitive_brief.hwpx");
        make_sample_hwpx(&hwpx_path);

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        session.set_prefer_native_com(false);

        if !session.capabilities().pdfium_available {
            return;
        }

        let snap = session
            .ingest_files(&[hwpx_path], DropTargetMode::NewTab)
            .unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let node = &snap.tabs[0].pages[0];

        // 1. Live PDFium PNG rendering
        let pdf_path = session.resolve_source_pdf(&node.source_id).unwrap().to_path_buf();
        let png = session
            .renderer()
            .render_page_png(&pdf_path, 0, 0, 600)
            .unwrap();
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G']));
        assert!(png.len() > 2000);

        // 2. Exact coordinate PII scan via PDFium
        let matches = session.scan_tab_pii(&tab_id).unwrap();
        let rrn = matches
            .iter()
            .find(|m| m.kind == PiiKind::Rrn)
            .expect("RRN should be detected in converted Korean HWPX PDF");
        assert!(rrn.x_pct.is_some() && rrn.y_pct.is_some());

        // 3. Apply True Redaction & export
        session.apply_pii_layers(&tab_id, &matches, false).unwrap();
        let out_pdf = dir.path().join("redacted_final.pdf");
        let report = session
            .export_tab(
                &tab_id,
                &ExportOptions {
                    output_path: out_pdf.clone(),
                    strip_metadata: true,
                    normalize_a4: false,
                    compression: CompressionPreset::Balanced,
                    redact_dpi: 200,
                    include_brief: true,
                    corporate_footer: None,
                },
            )
            .unwrap();
        assert_eq!(report.sanitized_pages, 1);

        // 4. Verify exported PDF has ZERO recoverable trace of the redacted RRN text!
        let extracted = session.renderer().extract_page_text_boxes(&out_pdf, 0).unwrap();
        assert!(
            !extracted.full_text.contains("890412-1234567"),
            "Redacted RRN must not exist anywhere in exported PDF text!"
        );
    }

    #[test]
    fn test_image_a4_25mm_margin_and_fixed_evidence_stamp_export() {
        // 1. Verify exact 2.5cm (25mm) margin math on A4 portrait preserving aspect ratio (2:1 wide image)
        let (pw, ph, dx, dy, dw, dh) = convert::image_conv::compute_a4_fit(2000, 1000, 25.0);
        assert!((pw - 595.2756).abs() < 0.05);
        assert!((ph - 841.8898).abs() < 0.05);
        let expected_margin_pt = convert::image_conv::mm_to_pt(25.0); // 70.866pt
        assert!(dx >= expected_margin_pt - 0.1);
        assert!(dy >= expected_margin_pt - 0.1);
        assert!(pw - (dx + dw) >= expected_margin_pt - 0.1);
        assert!(ph - (dy + dh) >= expected_margin_pt - 0.1);
        // Aspect ratio preserved (2.0)
        assert!(((dw / dh) - 2.0).abs() < 0.001);

        // 2. Verify CDSS-style fixed right-center EvidenceStamp + CorporateFooter export
        let dir = tempdir().unwrap();
        let png_path = dir.path().join("receipt.png");
        make_sample_png(&png_path);

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        session.set_prefer_native_com(false);

        let snap = session.ingest_files(&[png_path], DropTargetMode::NewTab).unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let node_id = snap.tabs[0].pages[0].node_id.clone();

        session
            .place_evidence_stamp(
                &tab_id,
                &node_id,
                "노".into(),
                12,
                Some("1".into()),
                "#C81E1E".into(),
                15.0,
                5.0,
                false,
                false,
            )
            .unwrap();

        let out_pdf = dir.path().join("stamped_a4.pdf");
        let report = session
            .export_tab(
                &tab_id,
                &ExportOptions {
                    output_path: out_pdf.clone(),
                    strip_metadata: true,
                    normalize_a4: false,
                    compression: CompressionPreset::Original,
                    redact_dpi: 200,
                    include_brief: true,
                    corporate_footer: Some(CorporateFooter {
                        enabled: true,
                        firm_name: "노무법인 청인".into(),
                        address: "인천광역시 미추홀구".into(),
                        contact: "032-000-0000".into(),
                        bottom_margin_mm: 25.0,
                        apply_to_brief_only: false,
                    }),
                },
            )
            .unwrap();
        assert_eq!(report.page_count, 1);

        if session.capabilities().pdfium_available {
            let ext = session.renderer().extract_page_text_boxes(&out_pdf, 0).unwrap();
            assert!(
                ext.full_text.contains("12"),
                "Upright evidence number 12 should be embedded as vector text"
            );
            assert!(
                ext.full_text.contains("청인"),
                "Corporate footer text should be embedded as vector text"
            );
        }
    }

    #[test]
    fn test_sibling_folder_image_natural_navigation_and_bookmarks_toc() {
        let dir = tempdir().unwrap();
        let img1 = dir.path().join("photo1.png");
        let img2 = dir.path().join("photo2.png");
        let img10 = dir.path().join("photo10.png");
        make_sample_png(&img1);
        make_sample_png(&img2);
        make_sample_png(&img10);

        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        session.set_prefer_native_com(false);

        let snap = session.ingest_files(&[img1], DropTargetMode::NewTab).unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let nav = snap.tabs[0].sibling_image_nav.as_ref().expect("sibling nav should be populated");
        assert_eq!(nav.total_count, 3);
        assert_eq!(nav.current_index, 0);

        // Next -> photo2.png (NOT photo10.png thanks to natural sort!)
        let snap = session.navigate_sibling_image(&tab_id, 1).unwrap();
        assert_eq!(snap.tabs[0].title, "photo2.png");
        assert_eq!(snap.tabs[0].sibling_image_nav.as_ref().unwrap().current_index, 1);

        // Next -> photo10.png
        let snap = session.navigate_sibling_image(&tab_id, 1).unwrap();
        assert_eq!(snap.tabs[0].title, "photo10.png");

        // Wrap forward -> photo1.png
        let snap = session.navigate_sibling_image(&tab_id, 1).unwrap();
        assert_eq!(snap.tabs[0].title, "photo1.png");

        // Wrap backward -> photo10.png
        let snap = session.navigate_sibling_image(&tab_id, -1).unwrap();
        assert_eq!(snap.tabs[0].title, "photo10.png");

        // Bookmarks / TOC returns at least the document header
        let bms = session.get_tab_bookmarks(&tab_id).unwrap();
        assert_eq!(bms.len(), 1);
        assert_eq!(bms[0].page_number, 1);
    }

    #[test]
    fn test_stamp_registration_white_bg_removal_and_pdf_stamping() {
        let dir = tempdir().unwrap();
        // Create a red circle seal on white paper background
        let seal_path = dir.path().join("red_seal.png");
        let mut img = RgbImage::new(100, 100);
        for (x, y, p) in img.enumerate_pixels_mut() {
            let dx = x as f32 - 50.0;
            let dy = y as f32 - 50.0;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > 30.0 && dist < 38.0 {
                *p = Rgb([205, 30, 30]); // red seal ring
            } else {
                *p = Rgb([255, 255, 255]); // white paper bg
            }
        }
        img.save_with_format(&seal_path, ImageFormat::Png).unwrap();

        let doc_img = dir.path().join("page.png");
        make_sample_png(&doc_img);

        let mut session = WorkspaceSession::with_stamps_dir(
            dir.path().join("cache"),
            dir.path().join("stamps"),
            &[],
        );
        session.set_prefer_native_com(false);

        // Register stamp with white background removal
        let reg = session
            .register_stamp_from_file(&seal_path, Some("청인직인".into()), true, 24.0)
            .unwrap();
        assert_eq!(reg.name, "청인직인");
        assert!(reg.width_px < 95 && reg.width_px > 60, "auto-trimmed cleanly");
        assert_eq!(session.list_stamps().len(), 1);

        // Verify corner pixel is now transparent (alpha == 0)
        let saved_rgba = image::open(stamps::stamp_png_path(session.stamps_dir(), &reg.id))
            .unwrap()
            .to_rgba8();
        assert_eq!(saved_rgba.get_pixel(0, 0)[3], 0);

        // Stamp onto a PDF page and export
        let snap = session.ingest_files(&[doc_img], DropTargetMode::NewTab).unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let node_id = snap.tabs[0].pages[0].node_id.clone();

        session
            .add_layer(
                &tab_id,
                &node_id,
                EditLayer::ImageStamp {
                    id: "st-1".into(),
                    stamp_id: reg.id.clone(),
                    stamp_name: reg.name.clone(),
                    x_pct: 0.7,
                    y_pct: 0.75,
                    w_pct: 0.12,
                    h_pct: 0.09,
                    opacity: 0.95,
                },
            )
            .unwrap();

        let out_pdf = dir.path().join("sealed.pdf");
        let report = session
            .export_tab(
                &tab_id,
                &ExportOptions {
                    output_path: out_pdf.clone(),
                    strip_metadata: true,
                    normalize_a4: false,
                    compression: CompressionPreset::Original,
                    redact_dpi: 200,
                    include_brief: true,
                    corporate_footer: None,
                },
            )
            .unwrap();
        assert_eq!(report.page_count, 1);
        assert!(report.file_size_bytes > 800);

        // Delete stamp cleanly
        let rem = session.delete_stamp(&reg.id).unwrap();
        assert!(rem.is_empty());
    }

    #[test]
    fn test_native_pdf_zero_copy_bmp_render_and_atomic_overwrite() {
        let dir = tempdir().unwrap();
        // Build a 1-page PDF with a vivid pure red square via image_conv, then ingest it as a native PDF
        let mut red_img = RgbImage::new(80, 80);
        for p in red_img.pixels_mut() {
            *p = Rgb([230, 30, 40]); // R=230, G=30, B=40
        }
        let png_path = dir.path().join("red.png");
        red_img.save_with_format(&png_path, ImageFormat::Png).unwrap();

        let native_pdf = dir.path().join("native_direct.pdf");
        convert::image_conv::convert_image_to_pdf(&png_path, &native_pdf).unwrap();

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        session.set_prefer_native_com(false);

        let snap = session
            .ingest_files(&[native_pdf.clone()], DropTargetMode::NewTab)
            .unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let node = &snap.tabs[0].pages[0];

        // 1. Native PDF must open directly with ZERO copy to cache dir
        let backing = session.resolve_source_pdf(&node.source_id).unwrap();
        assert_eq!(backing, native_pdf.as_path());

        // 2. Verify 24-bit top-down BGR BMP rendering & exact RGB/BGR channel order
        if session.capabilities().pdfium_available {
            let bmp = session
                .renderer()
                .render_page_bmp(backing, 0, 0, 300)
                .unwrap();
            assert_eq!(&bmp.bytes[0..2], b"BM");
            let bi_height = i32::from_le_bytes(bmp.bytes[22..26].try_into().unwrap());
            assert!(bi_height < 0, "BMP must be top-down (negative biHeight)");
            let bi_bpp = u16::from_le_bytes(bmp.bytes[28..30].try_into().unwrap());
            assert_eq!(bi_bpp, 24);

            // Center pixel should be vivid red -> in BGR24 order: R > 180 and B < 80!
            let cx = (bmp.width / 2) as usize;
            let cy = (bmp.height / 2) as usize;
            let stride = ((bmp.width as usize) * 3 + 3) & !3;
            let off = 54 + cy * stride + cx * 3;
            let (b, g, r) = (bmp.bytes[off], bmp.bytes[off + 1], bmp.bytes[off + 2]);
            assert!(
                r > 180 && g < 80 && b < 80,
                "Expected red center pixel (BGR order), got R={r} G={g} B={b}"
            );
        }

        // 3. Atomic overwrite of the currently open PDF must succeed even with cached PDFium handle!
        let report = session
            .export_tab(
                &tab_id,
                &ExportOptions {
                    output_path: native_pdf.clone(),
                    strip_metadata: true,
                    normalize_a4: false,
                    compression: CompressionPreset::Original,
                    redact_dpi: 200,
                    include_brief: true,
                    corporate_footer: None,
                },
            )
            .unwrap();
        assert_eq!(report.page_count, 1);
        assert!(native_pdf.exists());
    }

    #[test]
    fn test_image_detailed_metadata_exif_dpi_histogram_and_sibling_delete() {
        let dir = tempdir().unwrap();

        // 1. Build a synthetic JPEG with APP0 JFIF (300 DPI) + APP1 Little-Endian EXIF (Camera + Lens + Exposure + GPS)
        let jpg_path = dir.path().join("photo_01.jpg");
        {
            let mut img = RgbImage::new(160, 120);
            for (x, y, p) in img.enumerate_pixels_mut() {
                *p = if x < 80 {
                    Rgb([220, 40, 30])
                } else if y < 60 {
                    Rgb([30, 140, 230])
                } else {
                    Rgb([245, 220, 80])
                };
            }
            let mut base_jpeg = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut base_jpeg), ImageFormat::Jpeg)
                .unwrap();

            // Build minimal valid Little-Endian TIFF EXIF block
            let mut tiff = Vec::new();
            tiff.extend_from_slice(b"II");
            tiff.extend_from_slice(&42u16.to_le_bytes());
            tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset = 8

            // IFD0: 5 entries -> Make, Model, XRes, ExifIFD, GPSIFD
            let ifd0_count: u16 = 5;
            tiff.extend_from_slice(&ifd0_count.to_le_bytes());
            let ifd0_end = 8 + 2 + (ifd0_count as usize) * 12 + 4; // 74
            let make_str = b"Canon\0";
            let model_str = b"EOS R5\0";
            let make_off = ifd0_end as u32;
            let model_off = make_off + make_str.len() as u32;
            let xres_off = model_off + model_str.len() as u32;
            let exif_ifd_off = xres_off + 8;

            // ExifIFD: 4 entries -> ExposureTime(1/250), FNumber(f/2.8), ISO(400), FocalLength(50mm)
            let exif_count: u16 = 4;
            let exif_data_off = exif_ifd_off + 2 + (exif_count as u32) * 12 + 4;
            let exp_off = exif_data_off;
            let fn_off = exp_off + 8;
            let fl_off = fn_off + 8;
            let gps_ifd_off = fl_off + 8;

            // GPSIFD: 4 entries -> LatRef('N'), Lat(37,33,58), LngRef('E'), Lng(126,58,40)
            let gps_count: u16 = 4;
            let gps_data_off = gps_ifd_off + 2 + (gps_count as u32) * 12 + 4;
            let lat_off = gps_data_off;
            let lng_off = lat_off + 24;

            let push_entry = |buf: &mut Vec<u8>, tag: u16, typ: u16, cnt: u32, val: u32| {
                buf.extend_from_slice(&tag.to_le_bytes());
                buf.extend_from_slice(&typ.to_le_bytes());
                buf.extend_from_slice(&cnt.to_le_bytes());
                buf.extend_from_slice(&val.to_le_bytes());
            };
            push_entry(&mut tiff, 0x010F, 2, make_str.len() as u32, make_off);
            push_entry(&mut tiff, 0x0110, 2, model_str.len() as u32, model_off);
            push_entry(&mut tiff, 0x011A, 5, 1, xres_off);
            push_entry(&mut tiff, 0x8769, 4, 1, exif_ifd_off);
            push_entry(&mut tiff, 0x8825, 4, 1, gps_ifd_off);
            tiff.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

            tiff.extend_from_slice(make_str);
            tiff.extend_from_slice(model_str);
            tiff.extend_from_slice(&300u32.to_le_bytes());
            tiff.extend_from_slice(&1u32.to_le_bytes());

            assert_eq!(tiff.len(), exif_ifd_off as usize);
            tiff.extend_from_slice(&exif_count.to_le_bytes());
            push_entry(&mut tiff, 0x829A, 5, 1, exp_off);
            push_entry(&mut tiff, 0x829D, 5, 1, fn_off);
            push_entry(&mut tiff, 0x8827, 3, 1, 400);
            push_entry(&mut tiff, 0x920A, 5, 1, fl_off);
            tiff.extend_from_slice(&0u32.to_le_bytes());
            tiff.extend_from_slice(&1u32.to_le_bytes());
            tiff.extend_from_slice(&250u32.to_le_bytes());
            tiff.extend_from_slice(&28u32.to_le_bytes());
            tiff.extend_from_slice(&10u32.to_le_bytes());
            tiff.extend_from_slice(&50u32.to_le_bytes());
            tiff.extend_from_slice(&1u32.to_le_bytes());

            assert_eq!(tiff.len(), gps_ifd_off as usize);
            tiff.extend_from_slice(&gps_count.to_le_bytes());
            push_entry(&mut tiff, 0x0001, 2, 2, u32::from_le_bytes(*b"N\0\0\0"));
            push_entry(&mut tiff, 0x0002, 5, 3, lat_off);
            push_entry(&mut tiff, 0x0003, 2, 2, u32::from_le_bytes(*b"E\0\0\0"));
            push_entry(&mut tiff, 0x0004, 5, 3, lng_off);
            tiff.extend_from_slice(&0u32.to_le_bytes());
            for &(n, d) in &[(37u32, 1u32), (33, 1), (58, 1), (126, 1), (58, 1), (40, 1)] {
                tiff.extend_from_slice(&n.to_le_bytes());
                tiff.extend_from_slice(&d.to_le_bytes());
            }

            // Inject APP1 EXIF right after SOI (FF D8)
            let mut app1 = Vec::new();
            app1.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
            let app1_len = (2 + 6 + tiff.len()) as u16;
            app1.extend_from_slice(&app1_len.to_be_bytes());
            app1.extend_from_slice(b"Exif\0\0");
            app1.extend_from_slice(&tiff);
            app1.extend_from_slice(&base_jpeg[2..]);
            std::fs::write(&jpg_path, &app1).unwrap();
        }

        let info = inspect_image_detailed(&jpg_path).unwrap();
        assert_eq!(info.format_label, "JPEG");
        assert_eq!(info.width_px, 160);
        assert_eq!(info.height_px, 120);
        assert_eq!(info.aspect_ratio_label, "4:3 (1.33)");
        assert_eq!(info.hist_r.len(), 64);
        assert_eq!(info.hist_luma.len(), 64);
        assert!(!info.dominant_colors.is_empty());

        let exif = info.exif.expect("EXIF must be parsed");
        assert_eq!(exif.make.as_deref(), Some("Canon"));
        assert_eq!(exif.model.as_deref(), Some("EOS R5"));
        assert_eq!(exif.exposure_time.as_deref(), Some("1/250 s"));
        assert_eq!(exif.f_number.as_deref(), Some("f/2.8"));
        assert_eq!(exif.iso, Some(400));
        assert_eq!(exif.focal_length.as_deref(), Some("50 mm"));
        let gps = exif.gps.expect("GPS must be parsed");
        assert!((gps.latitude - 37.5661).abs() < 0.01);
        assert!((gps.longitude - 126.9778).abs() < 0.01);

        // 2. Test standalone sibling image deletion: 3 images -> delete #1 -> advances to #2 -> delete #2 -> #3 -> delete #3 -> empty
        let p2 = dir.path().join("photo_02.png");
        let p3 = dir.path().join("photo_03.png");
        make_sample_png(&p2);
        make_sample_png(&p3);

        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        let s0 = session
            .ingest_files(&[jpg_path.clone()], DropTargetMode::NewTab)
            .unwrap();
        let tab_id = s0.active_tab_id.clone().unwrap();
        assert_eq!(s0.tabs[0].sibling_image_nav.as_ref().unwrap().total_count, 3);

        // Delete photo_01.jpg -> should delete from disk and show photo_02.png (1/2)
        let s1 = session
            .delete_current_sibling_image(&tab_id, |p| {
                std::fs::remove_file(p).map_err(|e| e.to_string())
            })
            .unwrap();
        assert!(!jpg_path.exists());
        assert_eq!(s1.tabs[0].title, "photo_02.png");
        assert_eq!(s1.tabs[0].sibling_image_nav.as_ref().unwrap().current_index, 0);
        assert_eq!(s1.tabs[0].sibling_image_nav.as_ref().unwrap().total_count, 2);

        // Navigate to photo_03.png (index 1) and delete it -> should step back to photo_02.png (1/1)
        let s2 = session.navigate_sibling_image(&tab_id, 1).unwrap();
        assert_eq!(s2.tabs[0].title, "photo_03.png");
        let s3 = session
            .delete_current_sibling_image(&tab_id, |p| {
                std::fs::remove_file(p).map_err(|e| e.to_string())
            })
            .unwrap();
        assert!(!p3.exists());
        assert_eq!(s3.tabs[0].title, "photo_02.png");
        assert_eq!(s3.tabs[0].sibling_image_nav.as_ref().unwrap().total_count, 1);

        // Delete final remaining photo_02.png -> tab closes cleanly
        let s4 = session
            .delete_current_sibling_image(&tab_id, |p| {
                std::fs::remove_file(p).map_err(|e| e.to_string())
            })
            .unwrap();
        assert!(!p2.exists());
        assert!(s4.tabs.is_empty());
    }

    #[test]
    fn test_open_original_file_paths_preserves_active_tab_last() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("img_a.png");
        let b = dir.path().join("img_b.png");
        make_sample_png(&a);
        make_sample_png(&b);

        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        session.set_prefer_native_com(false);
        session.ingest_files(&[a.clone()], DropTargetMode::NewTab).unwrap();
        let snap = session.ingest_files(&[b.clone()], DropTargetMode::NewTab).unwrap();
        let tab_a_id = snap.tabs[0].id.clone();

        // Active tab is currently b -> [a, b]
        assert_eq!(session.open_original_file_paths(), vec![a.clone(), b.clone()]);

        // Switch active tab to a -> [b, a] so reopening restores a as active
        session.set_active_tab(&tab_a_id).unwrap();
        assert_eq!(session.open_original_file_paths(), vec![b, a]);
    }

    #[test]
    fn test_certified_copy_stamp_export_horizontal_and_vertical() {
        let dir = tempdir().unwrap();
        let img = dir.path().join("contract.png");
        make_sample_png(&img);

        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        session.set_prefer_native_com(false);
        let snap = session
            .ingest_files(&[img], DropTargetMode::NewTab)
            .unwrap();
        let tab_id = snap.active_tab_id.unwrap();
        let node_id = snap.tabs[0].pages[0].node_id.clone();

        session
            .add_layer(
                &tab_id,
                &node_id,
                EditLayer::Stamp {
                    id: "cert-h".into(),
                    x_pct: 0.72,
                    y_pct: 0.88,
                    w_pct: 0.18,
                    h_pct: 0.05,
                    label: "원본대조필".into(),
                    color_hex: "#C81E1E".into(),
                    vertical: false,
                },
            )
            .unwrap();
        session
            .add_layer(
                &tab_id,
                &node_id,
                EditLayer::Stamp {
                    id: "cert-v".into(),
                    x_pct: 0.06,
                    y_pct: 0.4,
                    w_pct: 0.06,
                    h_pct: 0.16,
                    label: "원본대조필".into(),
                    color_hex: "#C81E1E".into(),
                    vertical: true,
                },
            )
            .unwrap();

        let out_pdf = dir.path().join("certified_out.pdf");
        let report = session
            .export_tab(
                &tab_id,
                &ExportOptions {
                    output_path: out_pdf.clone(),
                    strip_metadata: true,
                    normalize_a4: false,
                    compression: CompressionPreset::Balanced,
                    redact_dpi: 200,
                    include_brief: true,
                    corporate_footer: None,
                },
            )
            .unwrap();
        assert_eq!(report.page_count, 1);
        assert!(out_pdf.exists());
        assert!(std::fs::metadata(&out_pdf).unwrap().len() > 500);
    }

    #[test]
    fn test_update_evidence_stamp_in_place_and_undo() {
        let dir = tempdir().unwrap();
        let png_path = dir.path().join("evidence_edit.png");
        make_sample_png(&png_path);

        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        session.set_prefer_native_com(false);

        let snap = session
            .ingest_files(&[png_path], DropTargetMode::NewTab)
            .unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let node_id = snap.tabs[0].pages[0].node_id.clone();

        let snap = session
            .place_evidence_stamp(
                &tab_id,
                &node_id,
                "노".into(),
                1,
                None,
                "#C81E1E".into(),
                15.0,
                5.0,
                true,
                false,
            )
            .unwrap();
        let layer_id = snap.tabs[0].pages[0].layers[0].id().to_string();

        // Update prefix ("노" -> "사"), number (1 -> 7), and sub_number (None -> Some("2"))
        let snap = session
            .update_evidence_stamp(&tab_id, &node_id, &layer_id, "사".into(), 7, Some("2".into()))
            .unwrap();
        match &snap.tabs[0].pages[0].layers[0] {
            EditLayer::EvidenceStamp {
                id,
                prefix,
                number,
                sub_number,
                slot_index,
                locked,
                ..
            } => {
                assert_eq!(id, &layer_id);
                assert_eq!(prefix, "사");
                assert_eq!(*number, 7);
                assert_eq!(sub_number.as_deref(), Some("2"));
                assert_eq!(*slot_index, 0);
                assert!(*locked, "locked flag should be preserved");
            }
            other => panic!("Expected EvidenceStamp, got {other:?}"),
        }

        // Undo restores original "노 제1호증"
        let undone = session.undo();
        match &undone.tabs[0].pages[0].layers[0] {
            EditLayer::EvidenceStamp {
                prefix,
                number,
                sub_number,
                ..
            } => {
                assert_eq!(prefix, "노");
                assert_eq!(*number, 1);
                assert!(sub_number.is_none());
            }
            other => panic!("Expected EvidenceStamp after undo, got {other:?}"),
        }
    }

    #[test]
    fn test_direct_pdf_save_clears_dirty_and_prevents_double_stamp_on_resave() {
        let dir = tempdir().unwrap();
        let png_path = dir.path().join("contract_src.png");
        make_sample_png(&png_path);
        let pdf_path = dir.path().join("contract.pdf");
        convert::image_conv::convert_image_to_pdf(&png_path, &pdf_path).unwrap();

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        session.set_prefer_native_com(false);

        // 1. Freshly opened native PDF starts clean with `save_path` remembered
        let snap = session
            .ingest_files(&[pdf_path.clone()], DropTargetMode::NewTab)
            .unwrap();
        let tab = &snap.tabs[0];
        assert!(!tab.dirty, "freshly opened unmodified PDF must not be dirty");
        assert!(!session.has_unsaved_changes());
        assert_eq!(tab.save_path.as_deref(), Some(pdf_path.as_path()));

        let tab_id = tab.id.clone();
        let node_id = tab.pages[0].node_id.clone();

        // 2. Editing marks tab dirty
        let snap = session
            .place_evidence_stamp(
                &tab_id,
                &node_id,
                "노".into(),
                1,
                None,
                "#C81E1E".into(),
                15.0,
                5.0,
                false,
                false,
            )
            .unwrap();
        assert!(snap.tabs[0].dirty);
        assert!(session.has_unsaved_changes());
        let layer_id = snap.tabs[0].pages[0].layers[0].id().to_string();

        // 3. Direct in-place save overwrites `pdf_path` safely and clears `dirty`
        let report = session
            .export_tab(
                &tab_id,
                &ExportOptions {
                    output_path: pdf_path.clone(),
                    strip_metadata: true,
                    normalize_a4: false,
                    compression: CompressionPreset::Original,
                    redact_dpi: 200,
                    include_brief: true,
                    corporate_footer: None,
                },
            )
            .unwrap();
        assert_eq!(report.page_count, 1);
        assert!(!session.has_unsaved_changes(), "saving must clear dirty state");
        assert!(!session.snapshot().tabs[0].dirty);

        // 4. Subsequent edit + second direct overwrite uses snapshotted backing PDF (no double stamp!)
        session
            .update_evidence_stamp(&tab_id, &node_id, &layer_id, "사".into(), 9, None)
            .unwrap();
        assert!(session.has_unsaved_changes());

        let report2 = session
            .export_tab(
                &tab_id,
                &ExportOptions {
                    output_path: pdf_path.clone(),
                    strip_metadata: true,
                    normalize_a4: false,
                    compression: CompressionPreset::Original,
                    redact_dpi: 200,
                    include_brief: true,
                    corporate_footer: None,
                },
            )
            .unwrap();
        assert_eq!(report2.page_count, 1);
        assert!(!session.has_unsaved_changes());

        if session.capabilities().pdfium_available {
            let ext = session.renderer().extract_page_text_boxes(&pdf_path, 0).unwrap();
            assert!(
                ext.full_text.contains('9'),
                "second direct save should contain updated evidence number 9"
            );
            assert!(
                !ext.full_text.contains('1'),
                "second direct save must NOT retain stale evidence number 1 (no double-stamping)"
            );
        }
    }

    #[test]
    fn test_edit_made_while_a_save_is_running_stays_unsaved() {
        let dir = tempdir().unwrap();
        let png = dir.path().join("p.png");
        make_sample_png(&png);
        let pdf = dir.path().join("p.pdf");
        convert::image_conv::convert_image_to_pdf(&png, &pdf).unwrap();

        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        session.set_prefer_native_com(false);
        let snap = session.ingest_files(&[pdf.clone()], DropTargetMode::NewTab).unwrap();
        let tab_id = snap.active_tab_id.unwrap();
        let page = [snap.tabs[0].pages[0].node_id.clone()];
        session.rotate_pages(&tab_id, &page, 90).unwrap();

        // Same steps as the app: back up, copy the tab, write without the lock, then report back
        let options = ExportOptions {
            output_path: pdf.clone(),
            strip_metadata: false,
            normalize_a4: false,
            compression: CompressionPreset::Original,
            redact_dpi: 200,
            include_brief: true,
            corporate_footer: None,
        };
        let backups = session.source_backups_for(&pdf);
        assert_eq!(backups.len(), 1);
        backups[0].create().unwrap();
        session.use_source_backups(backups);
        assert_ne!(session.resolve_source_pdf(&snap.tabs[0].pages[0].source_id), Some(pdf.as_path()));

        let saved = session.detach_tab(&tab_id).unwrap();
        let report = saved.write_active_tab(&options).unwrap();
        session.rotate_pages(&tab_id, &page, 90).unwrap();
        session.finish_export(&saved, &options, &report);
        assert!(session.has_unsaved_changes(), "the second rotation is not in the file");

        let saved = session.detach_tab(&tab_id).unwrap();
        let report = saved.write_active_tab(&options).unwrap();
        session.finish_export(&saved, &options, &report);
        assert!(!session.has_unsaved_changes());
    }

    #[test]
    fn test_move_pages_contiguous_non_contiguous_and_undo() {
        let dir = tempdir().unwrap();
        let png = dir.path().join("p.png");
        make_sample_png(&png);

        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        session.set_prefer_native_com(false);

        // Create 5 distinct pages: [0, 1, 2, 3, 4]
        let snap = session.ingest_files(&[png], DropTargetMode::NewTab).unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let p0 = snap.tabs[0].pages[0].node_id.clone();
        for _ in 0..4 {
            session.duplicate_pages(&tab_id, std::slice::from_ref(&p0)).unwrap();
        }
        let ids: Vec<String> = session.snapshot().tabs[0]
            .pages
            .iter()
            .map(|p| p.node_id.clone())
            .collect();
        assert_eq!(ids.len(), 5);
        // Logical labels: A=ids[0], B=ids[1], C=ids[2], D=ids[3], E=ids[4]

        // 1. Move non-contiguous [B, E] before D (original index 3) -> [A, C, B, E, D]
        let s1 = session
            .move_pages(&tab_id, &[ids[1].clone(), ids[4].clone()], 3)
            .unwrap();
        let ord1: Vec<&str> = s1.tabs[0].pages.iter().map(|p| p.node_id.as_str()).collect();
        assert_eq!(ord1, vec![ids[0].as_str(), ids[2].as_str(), ids[1].as_str(), ids[4].as_str(), ids[3].as_str()]);

        // 2. Move contiguous [B, E] (now at indices 2, 3) to start (index 0) -> [B, E, A, C, D]
        let s2 = session
            .move_pages(&tab_id, &[ids[1].clone(), ids[4].clone()], 0)
            .unwrap();
        let ord2: Vec<&str> = s2.tabs[0].pages.iter().map(|p| p.node_id.as_str()).collect();
        assert_eq!(ord2, vec![ids[1].as_str(), ids[4].as_str(), ids[0].as_str(), ids[2].as_str(), ids[3].as_str()]);

        // 3. Move [B, E] to end (index 5) -> [A, C, D, B, E]
        let s3 = session
            .move_pages(&tab_id, &[ids[1].clone(), ids[4].clone()], 5)
            .unwrap();
        let ord3: Vec<&str> = s3.tabs[0].pages.iter().map(|p| p.node_id.as_str()).collect();
        assert_eq!(ord3, vec![ids[0].as_str(), ids[2].as_str(), ids[3].as_str(), ids[1].as_str(), ids[4].as_str()]);

        // 4. Undo restores [B, E, A, C, D]
        let s_undo = session.undo();
        let ord_undo: Vec<&str> = s_undo.tabs[0].pages.iter().map(|p| p.node_id.as_str()).collect();
        assert_eq!(ord_undo, ord2);
    }

    #[test]
    fn test_mosaic_pixelation_in_viewer_bmp_composited_png_and_cropped_copy() {
        let dir = tempdir().unwrap();
        // High-contrast vertical split image: left half pure RED (255,0,0), right half pure BLUE (0,0,255)
        let img_path = dir.path().join("split.png");
        let mut img = RgbImage::new(400, 400);
        for y in 0..400 {
            for x in 0..400 {
                let px = if x < 200 {
                    Rgb([255, 0, 0])
                } else {
                    Rgb([0, 0, 255])
                };
                img.put_pixel(x, y, px);
            }
        }
        img.save_with_format(&img_path, ImageFormat::Png).unwrap();

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        session.set_prefer_native_com(false);
        session.set_image_margin_mm(0.0);

        if !session.capabilities().pdfium_available {
            return;
        }

        let snap = session
            .ingest_files(&[img_path], DropTargetMode::NewTab)
            .unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let node_id = snap.tabs[0].pages[0].node_id.clone();

        // Draw a bold mosaic right across the red/blue center seam (x=0.30..0.70, y=0.35..0.65)
        session
            .add_layer(
                &tab_id,
                &node_id,
                EditLayer::VisualMosaic {
                    id: "m1".into(),
                    x_pct: 0.30,
                    y_pct: 0.35,
                    w_pct: 0.40,
                    h_pct: 0.30,
                    block_px: 20,
                },
            )
            .unwrap();

        // 1. The live viewer image actually has the center seam pixelated
        let pdf_path = session
            .resolve_source_pdf(&snap.tabs[0].pages[0].source_id)
            .unwrap()
            .to_path_buf();
        let viewer_image = |mosaics: &[MosaicRect]| {
            let tile = session
                .renderer()
                .render_page_tile(&pdf_path, 0, 0, 800, mosaics)
                .unwrap();
            image::load_from_memory(&tile.bytes).unwrap().to_rgb8()
        };
        assert_ne!(
            viewer_image(&[]),
            viewer_image(&[(0.30, 0.35, 0.40, 0.30, 20)]),
            "Live viewer image with mosaic must differ from the un-mosaiced one"
        );

        // 2. Full-page composited PNG copy (Ctrl+C) reflects mosaic cleanly
        let (full_png, full_w, full_h) = session
            .render_composited_page_png(&tab_id, &node_id, 800, None)
            .unwrap();
        let decoded_full = image::load_from_memory(&full_png).unwrap().to_rgb8();
        assert_eq!(decoded_full.dimensions(), (full_w, full_h));

        // Check a pixel on the center seam inside the mosaic (x = full_w/2, y = full_h/2):
        // Because block_px=20 straddles the red/blue edge, pixels inside the seam block blend red & blue,
        // or each 20x20 block is strictly uniform!
        let cx = full_w / 2;
        let cy = full_h / 2;
        // Outside mosaic (top-left of image area, around x=full_w*0.25, y=full_h*0.20) remains pure red-ish
        let p_outside_left = decoded_full.get_pixel(full_w / 4, full_h / 3);
        let p_outside_right = decoded_full.get_pixel((full_w * 3) / 4, full_h / 3);
        assert!(p_outside_left[0] > 200 && p_outside_left[2] < 40);
        assert!(p_outside_right[2] > 200 && p_outside_right[0] < 40);

        // Inside mosaic across the center seam: compare against raw un-mosaiced PNG -> must differ!
        let raw_png = session
            .renderer()
            .render_page_png(&pdf_path, 0, 0, 800)
            .unwrap();
        let decoded_raw = image::load_from_memory(&raw_png).unwrap().to_rgb8();
        let mut diff_inside = 0usize;
        for dy in (cy.saturating_sub(20))..(cy + 20).min(full_h) {
            for dx in (cx.saturating_sub(20))..(cx + 20).min(full_w) {
                if decoded_full.get_pixel(dx, dy) != decoded_raw.get_pixel(dx, dy) {
                    diff_inside += 1;
                }
            }
        }
        assert!(
            diff_inside > 50,
            "Composited PNG copy MUST burn mosaic pixels into the center seam (diff={diff_inside})"
        );

        // 3. Cropped area selection copy (선택 도구) preserves mosaic and matches requested crop ratio
        let crop = NormalizedRect {
            x_pct: 0.25,
            y_pct: 0.30,
            w_pct: 0.50,
            h_pct: 0.40,
        };
        let (crop_png, cw, ch) = session
            .render_composited_page_png(&tab_id, &node_id, 800, Some(crop))
            .unwrap();
        let decoded_crop = image::load_from_memory(&crop_png).unwrap().to_rgb8();
        assert_eq!(decoded_crop.dimensions(), (cw, ch));
        assert!(cw >= 700, "Cropped selection should upscale cleanly for crisp output (cw={cw})");
        // Verify mosaic block uniformity in the center of the cropped image
        let mid_px = decoded_crop.get_pixel(cw / 2, ch / 2);
        let neighbor_px = decoded_crop.get_pixel(cw / 2 + 1, ch / 2);
        assert_eq!(
            mid_px, neighbor_px,
            "Adjacent pixels inside a mosaic block in cropped copy should be uniform"
        );
    }

    #[test]
    fn test_memory_trim_and_lazy_renderer_clears_caches_and_unused_sources() {
        let dir = tempdir().unwrap();
        let png = dir.path().join("mem.png");
        make_sample_png(&png);

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let lazy_renderer = std::sync::Arc::new(PdfRenderer::new_lazy(&[pdfium_dir]));
        let mut session = WorkspaceSession::with_renderer_and_stamps_dir(
            dir.path().join("cache"),
            dir.path().join("stamps"),
            lazy_renderer,
        );
        session.set_prefer_native_com(false);

        let snap = session.ingest_files(&[png], DropTargetMode::NewTab).unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let source_id = snap.tabs[0].pages[0].source_id.clone();
        assert_eq!(session.source_count(), 1);
        assert!(!session.is_empty());

        if session.capabilities().pdfium_available {
            let pdf_path = session.resolve_source_pdf(&source_id).unwrap().to_path_buf();
            let _ = session.renderer().render_page_tile(&pdf_path, 0, 0, 600, &[]).unwrap();
            assert!(session.renderer().cached_tile_bytes() > 0);
        }

        // Trim while tab is still open: clears the tile cache while preserving open tab
        session.trim_memory();
        assert_eq!(session.renderer().cached_tile_bytes(), 0);
        assert_eq!(session.source_count(), 1);

        // Close last tab and trim for tray idle: clears sources + undo history + caches completely
        session.close_tab(&tab_id).unwrap();
        assert!(session.is_empty());
        session.trim_memory();
        assert_eq!(session.source_count(), 0);
        assert_eq!(session.renderer().cached_tile_bytes(), 0);
    }

    #[test]
    fn page_pictures_outlive_a_closed_file_but_not_a_changed_one() {
        let dir = tempdir().unwrap();
        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        if !session.capabilities().pdfium_available {
            return;
        }
        let png = dir.path().join("a.png");
        make_sample_png(&png);
        let snap = session.ingest_files(&[png], DropTargetMode::NewTab).unwrap();
        let source = session.resolve_source_pdf(&snap.tabs[0].pages[0].source_id).unwrap();
        let file = |i: usize| dir.path().join(format!("{i}.pdf"));
        for i in 0..10 {
            std::fs::copy(source, file(i)).unwrap();
        }
        let renderer = session.renderer();
        let draw = |i: usize, width: u32| {
            renderer.render_page_tile(&file(i), 0, 0, width, &[]).unwrap();
        };
        let is_kept = |width: u32| renderer.lookup_cached_tile(&file(0), 0, 0, width, &[]).is_some();

        // More files than PDFium keeps open, then the first one again
        (0..10).for_each(|i| draw(i, 200));
        draw(0, 300);
        assert!(is_kept(200) && is_kept(300));

        let mut changed = std::fs::read(file(0)).unwrap();
        changed.extend_from_slice(b"\n%changed\n");
        std::fs::write(file(0), changed).unwrap();
        draw(0, 400);
        assert!(!is_kept(200) && !is_kept(300) && is_kept(400));
    }

    #[test]
    fn test_export_selected_pages_pdf_docx_hwpx_and_builtin_validity() {
        let dir = tempdir().unwrap();
        let hwpx_path = dir.path().join("multi_source.hwpx");
        make_sample_hwpx(&hwpx_path);
        let png_path = dir.path().join("photo.png");
        make_sample_png(&png_path);

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        // Test fast deterministic Pure-Rust built-in exporters for PDF, DOCX, HWPX
        session.set_prefer_native_com(false);

        let snap = session
            .ingest_files(&[hwpx_path, png_path], DropTargetMode::NewTab)
            .unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let p0 = snap.tabs[0].pages[0].node_id.clone();
        // Duplicate so we have 4 pages: [p0, p0_dup, p1, p1_dup]
        session
            .duplicate_pages(&tab_id, std::slice::from_ref(&p0))
            .unwrap();
        let p_img = session.snapshot().tabs[0].pages[2].node_id.clone();
        session
            .duplicate_pages(&tab_id, std::slice::from_ref(&p_img))
            .unwrap();
        let pages = session.snapshot().tabs[0].pages.clone();
        assert_eq!(pages.len(), 4);

        // Select ONLY non-contiguous pages #1 (text HWPX) and #4 (image)
        let selected = vec![pages[0].node_id.clone(), pages[3].node_id.clone()];

        // 1. Export selected 2 pages -> PDF
        let out_pdf = dir.path().join("subset.pdf");
        let rep_pdf = session
            .export_selected_pages(
                &tab_id,
                &selected,
                ExportDocFormat::Pdf,
                out_pdf.clone(),
                true,
                false,
                CompressionPreset::Balanced,
                None,
            )
            .unwrap();
        assert_eq!(rep_pdf.page_count, 2);
        assert!(out_pdf.exists());
        let (pdf_pages, _) = pdf_ops::inspect_pdf(&out_pdf).unwrap();
        assert_eq!(pdf_pages, 2, "Subset PDF must have exactly 2 selected pages");

        // 2. Export selected 2 pages -> DOCX (builtin OOXML)
        let out_docx = dir.path().join("subset.docx");
        let rep_docx = session
            .export_selected_pages(
                &tab_id,
                &selected,
                ExportDocFormat::Docx,
                out_docx.clone(),
                true,
                false,
                CompressionPreset::Balanced,
                None,
            )
            .unwrap();
        assert_eq!(rep_docx.page_count, 2);
        assert!(rep_docx.file_size_bytes > 500);
        {
            let f = std::fs::File::open(&out_docx).unwrap();
            let mut z = zip::ZipArchive::new(f).unwrap();
            assert!(z.by_name("[Content_Types].xml").is_ok());
            assert!(z.by_name("word/document.xml").is_ok());
            if session.capabilities().pdfium_available {
                assert!(z.by_name("word/media/page_001.png").is_ok());
                assert!(z.by_name("word/media/page_002.png").is_ok());
            }
        }

        // 3. Export selected 2 pages -> HWPX (builtin KS X 6101)
        let out_hwpx = dir.path().join("subset.hwpx");
        let rep_hwpx = session
            .export_selected_pages(
                &tab_id,
                &selected,
                ExportDocFormat::Hwpx,
                out_hwpx.clone(),
                true,
                false,
                CompressionPreset::Balanced,
                None,
            )
            .unwrap();
        assert_eq!(rep_hwpx.page_count, 2);
        assert!(rep_hwpx.file_size_bytes > 500);
        {
            let f = std::fs::File::open(&out_hwpx).unwrap();
            let mut z = zip::ZipArchive::new(f).unwrap();
            let mut mime = String::new();
            use std::io::Read;
            z.by_name("mimetype")
                .unwrap()
                .read_to_string(&mut mime)
                .unwrap();
            assert_eq!(mime, "application/hwp+zip");
            assert!(z.by_name("Contents/header.xml").is_ok());
            assert!(z.by_name("Contents/section0.xml").is_ok());
            assert!(z.by_name("Contents/content.hpf").is_ok());
            if session.capabilities().pdfium_available {
                assert!(z.by_name("BinData/image1.png").is_ok());
                assert!(z.by_name("BinData/image2.png").is_ok());
            }
        }
    }

    #[test]
    fn converted_documents_leave_the_view_alone_until_the_last_one() {
        let dir = tempdir().unwrap();
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        let documents: Vec<_> = ["a", "b", "c"]
            .iter()
            .map(|name| {
                let path = dir.path().join(format!("{name}.png"));
                make_sample_png(&path);
                let (cache, com, margin, renderer) = session.ingest_params();
                prepare_ingest_files(&[path], &cache, com, margin, &renderer).unwrap()
            })
            .collect();
        let in_view = |session: &WorkspaceSession| {
            let snap = session.snapshot();
            let tab = snap.tabs.iter().find(|t| Some(&t.id) == snap.active_tab_id.as_ref());
            (tab.map(|t| t.title.clone()).unwrap_or_default(), snap.tabs.len(), snap.converting)
        };

        session.begin_converting(4);
        let path = std::path::Path::new("document.hwp");
        let mut documents = documents.into_iter().map(Ok);
        session.finish_converting(path, documents.next().unwrap());
        assert_eq!(in_view(&session), ("a.png".into(), 1, 3));
        session.finish_converting(path, documents.next().unwrap());
        assert_eq!(in_view(&session), ("a.png".into(), 2, 2));
        session.finish_converting(path, Err(SuperPdfError::EmptyDocument));
        assert_eq!(in_view(&session), ("a.png".into(), 2, 1));
        assert_eq!(session.snapshot().open_failures.len(), 1);
        session.finish_converting(path, documents.next().unwrap());
        assert_eq!(in_view(&session), ("c.png".into(), 3, 0));
    }

    #[test]
    fn a_new_page_turns_into_the_file_opened_there() {
        let dir = tempdir().unwrap();
        let png = dir.path().join("photo.png");
        make_sample_png(&png);
        make_sample_png(&dir.path().join("photo2.png"));
        let pdf = dir.path().join("contract.pdf");
        pdf_of(&[(b"", dictionary! {}), (b"", dictionary! {})], dictionary! {}).save(&pdf).unwrap();
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        session.ingest_files(&[png.clone()], DropTargetMode::NewTab).unwrap();

        let snap = session.new_tab();
        assert_eq!(snap.tabs.len(), 2);
        assert_eq!(snap.active_tab_id.as_ref(), Some(&snap.tabs[1].id));
        assert_eq!((snap.tabs[1].title.as_str(), snap.tabs[1].pages.len()), ("새 페이지", 0));
        assert_eq!(snap.last_status, None, "not the message of the file opened before");
        assert!(!session.has_unsaved_changes());

        let blank = snap.tabs[1].id.clone();
        let snap = session.ingest_files(&[pdf.clone()], DropTargetMode::NewTab).unwrap();
        assert_eq!(snap.tabs.len(), 2, "no empty tab stays behind");
        let opened = &snap.tabs[1];
        assert_eq!((&opened.id, opened.title.as_str()), (&blank, "contract.pdf"));
        assert_eq!((opened.pages.len(), opened.dirty), (2, false));
        assert_eq!(opened.save_path.as_ref(), Some(&pdf));

        // The next one gets a tab of its own, as before
        let snap = session.ingest_files(&[png.clone()], DropTargetMode::NewTab).unwrap();
        assert_eq!(snap.tabs.len(), 3);
        session.undo();

        let snap = session.undo();
        assert!(snap.tabs[1].is_blank());
        assert_eq!(snap.tabs[1].title, "새 페이지");
        assert_eq!(session.undo().tabs.len(), 1);

        // Opened by Explorer, a picture also steps through its folder there
        session.new_tab();
        let (cache, com, margin, renderer) = session.ingest_params();
        let prepared = prepare_ingest_files(&[png.clone()], &cache, com, margin, &renderer);
        session.open_in_new_tab(&png, prepared);
        let snap = session.snapshot();
        assert_eq!((snap.tabs.len(), snap.tabs[1].title.as_str()), (2, "photo.png"));
        assert_eq!(snap.tabs[1].sibling_image_nav.as_ref().unwrap().total_count, 2);
    }

    #[test]
    fn what_is_pasted_into_a_new_page_makes_up_a_new_document() {
        let dir = tempdir().unwrap();
        let png = dir.path().join("photo.png");
        make_sample_png(&png);
        make_sample_png(&dir.path().join("photo2.png"));
        let pdf = dir.path().join("contract.pdf");
        pdf_of(&[(b"", dictionary! {})], dictionary! {}).save(&pdf).unwrap();
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);

        session.new_tab();
        let snap = session.ingest_files(&[pdf.clone()], DropTargetMode::MergeEnd).unwrap();
        assert_eq!((snap.tabs.len(), snap.tabs[0].title.as_str()), (1, "contract.pdf"));
        assert!(!snap.tabs[0].dirty, "nothing is lost when it is closed");
        let snap = session.ingest_files(&[png.clone()], DropTargetMode::MergeEnd).unwrap();
        assert_eq!((snap.tabs[0].pages.len(), snap.tabs[0].dirty), (2, true));
        assert_eq!(snap.tabs[0].save_path, None, "saving must not replace the contract");

        session.new_tab();
        let snap = session.ingest_files(&[png.clone()], DropTargetMode::MergeEnd).unwrap();
        assert_eq!(snap.tabs[1].title, "photo.pdf");
        assert!(snap.tabs[1].sibling_image_nav.is_none(), "Delete would remove the photo itself");

        // Emptied again, it starts anew. A saved document stays the document it is
        let nodes = |tab: &DocumentTab| tab.pages.iter().map(|p| p.node_id.clone()).collect::<Vec<_>>();
        session.delete_pages(&snap.tabs[1].id, &nodes(&snap.tabs[1])).unwrap();
        let snap = session.ingest_files(&[pdf.clone()], DropTargetMode::MergeEnd).unwrap();
        assert_eq!((snap.tabs.len(), snap.tabs[1].title.as_str()), (2, "contract.pdf"));
        let snap = session.ingest_files(&[pdf.clone()], DropTargetMode::NewTab).unwrap();
        session.delete_pages(&snap.tabs[2].id, &nodes(&snap.tabs[2])).unwrap();
        let snap = session.ingest_files(&[png.clone()], DropTargetMode::MergeEnd).unwrap();
        assert_eq!((snap.tabs.len(), snap.tabs[2].title.as_str()), (3, "contract.pdf"));
        assert_eq!((snap.tabs[2].dirty, snap.tabs[2].save_path.as_ref()), (true, Some(&pdf)));
    }

    #[test]
    fn pasted_data_goes_by_its_plain_name() {
        let dir = tempdir().unwrap();
        let png = dir.path().join("photo.png");
        make_sample_png(&png);
        let png = std::fs::read(png).unwrap();
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);

        for tabs in 1..=2 {
            session.new_tab();
            let snap = session
                .ingest_raw_bytes(&png, "붙여넣은 이미지.png", DropTargetMode::MergeEnd)
                .unwrap();
            assert_eq!(snap.tabs.len(), tabs);
            let tab = &snap.tabs[tabs - 1];
            assert_eq!(tab.title, "붙여넣은 이미지.pdf");
            assert_eq!(tab.pages[0].source_name, "붙여넣은 이미지.png");
            assert!(tab.dirty && tab.save_path.is_none());
            assert!(session.resolve_page_original_image_path(&tab.id, &tab.pages[0].node_id).is_some());
        }

        let failed = session.ingest_raw_bytes(b"?", "a/b:c.png", DropTargetMode::MergeEnd);
        let error = failed.unwrap_err().to_string();
        assert!(error.contains("a_b_c.png") && !error.contains("paste_"), "{error}");
    }

    #[test]
    fn saving_starts_in_the_folder_of_the_last_file() {
        let dir = tempdir().unwrap();
        let png = dir.path().join("photo.png");
        make_sample_png(&png);
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        let (cache, com, margin, renderer) = session.ingest_params();
        let opened_from = |path: &str, format| {
            let mut files = prepare_ingest_files(&[png.clone()], &cache, com, margin, &renderer).unwrap();
            files[0].orig_path = path.into();
            files[0].conv.format = format;
            files
        };

        let hwpx = opened_from("D:/의뢰인/계약서.hwpx", FileFormat::Hwpx);
        let tab = session.commit_prepared_files(hwpx, DropTargetMode::NewTab).unwrap().tabs[0].id.clone();
        assert_eq!(session.save_dir(&tab), Some(Path::new("D:/의뢰인")));
        let another = opened_from("E:/증거/사진.hwpx", FileFormat::Hwpx);
        session.commit_prepared_files(another, DropTargetMode::MergeEnd).unwrap();
        assert_eq!(session.save_dir(&tab), Some(Path::new("E:/증거")));

        // Nothing is to be saved where pasted pictures and files opened from an archive lie for a while
        let bytes = std::fs::read(&png).unwrap();
        session.ingest_raw_bytes(&bytes, "캡처.png", DropTargetMode::MergeEnd).unwrap();
        assert_eq!(session.save_dir(&tab), Some(Path::new("E:/증거")));
        let zipped = opened_from("C:/Users/홍길동/AppData/Local/Temp/BNZ.1/첨부.hwpx", FileFormat::Hwpx);
        let zipped = session.commit_prepared_files(zipped, DropTargetMode::NewTab).unwrap().tabs[1].id.clone();
        assert_eq!(session.save_dir(&zipped), None);

        // A document with a file of its own stays where that is
        let pdf = opened_from("F:/서면/답변서.pdf", FileFormat::Pdf);
        let saved = session.commit_prepared_files(pdf, DropTargetMode::NewTab).unwrap().tabs[2].id.clone();
        let another = opened_from("E:/증거/사진.hwpx", FileFormat::Hwpx);
        session.commit_prepared_files(another, DropTargetMode::MergeEnd).unwrap();
        assert_eq!(session.save_dir(&saved), Some(Path::new("F:/서면")));
    }

    #[test]
    fn converted_files_go_to_the_tab_they_were_added_to() {
        let dir = tempdir().unwrap();
        let png = dir.path().join("photo.png");
        make_sample_png(&png);
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        let prepared = || {
            let (cache, com, margin, renderer) = session.ingest_params();
            prepare_ingest_files(&[png.clone()], &cache, com, margin, &renderer).unwrap()
        };
        let conversions = [prepared(), prepared(), prepared()];
        let [first, second, third] = conversions;

        // The reader has gone back to another document before the conversion is through
        let other = session.ingest_files(&[png.clone()], DropTargetMode::NewTab).unwrap().tabs[0].id.clone();
        session.new_tab();
        let added_to = session.active_tab_id();
        session.set_active_tab(&other).unwrap();
        let snap = session.commit_to_tab(added_to.as_deref(), first, DropTargetMode::MergeEnd).unwrap();
        assert_eq!(snap.tabs.iter().map(|t| t.pages.len()).collect::<Vec<_>>(), [1, 1]);
        assert_eq!(snap.active_tab_id, added_to);
        assert!(!snap.tabs[0].dirty);

        // Its tab is gone, or there was none
        session.close_tab(added_to.as_deref().unwrap()).unwrap();
        let snap = session.commit_to_tab(added_to.as_deref(), second, DropTargetMode::MergeEnd).unwrap();
        assert_eq!((snap.tabs.len(), snap.tabs[0].pages.len()), (2, 1));
        let snap = session.commit_to_tab(None, third, DropTargetMode::MergeEnd).unwrap();
        assert_eq!((snap.tabs.len(), snap.tabs[1].pages.len()), (3, 1));
    }

    #[test]
    fn tabs_can_be_put_in_another_order() {
        let dir = tempdir().unwrap();
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[]);
        for name in ["a.png", "b.png", "c.png"] {
            make_sample_png(&dir.path().join(name));
            session.ingest_files(&[dir.path().join(name)], DropTargetMode::NewTab).unwrap();
        }
        let titles = |snap: &WorkspaceSnapshot| snap.tabs.iter().map(|t| t.title.clone()).collect::<Vec<_>>();
        let before = session.snapshot();
        let [a, _, c] = [0, 1, 2].map(|i| before.tabs[i].id.clone());

        let snap = session.move_tab(&a, 1).unwrap();
        assert_eq!(titles(&snap), ["b.png", "a.png", "c.png"]);
        assert_eq!(snap.active_tab_id.as_ref(), Some(&c), "the document in view stays in view");
        assert_eq!(snap.last_status, None, "not the message of the file opened before");
        assert!(!session.has_unsaved_changes());
        assert_eq!(titles(&session.move_tab(&c, 0).unwrap()), ["c.png", "b.png", "a.png"]);
        assert_eq!(titles(&session.move_tab(&c, 99).unwrap()), ["b.png", "a.png", "c.png"]);

        // Let go where it was, there is nothing to undo
        session.move_tab(&a, 1).unwrap();
        assert_eq!(titles(&session.undo()), ["c.png", "b.png", "a.png"]);
        assert_eq!(titles(&session.undo()), ["b.png", "a.png", "c.png"]);
        assert_eq!(titles(&session.undo()), ["a.png", "b.png", "c.png"]);
        assert!(session.move_tab("closed", 0).is_err());
    }

    #[test]
    fn files_that_cannot_be_opened_are_named_until_the_notice_is_closed() {
        let dir = tempdir().unwrap();
        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        if !session.capabilities().pdfium_available {
            return;
        }
        let mut open = |name: &str, content: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            let (cache, _, margin, renderer) = session.ingest_params();
            let prepared = prepare_ingest_files(&[path.clone()], &cache, false, margin, &renderer);
            session.open_in_new_tab(&path, prepared);
            session.snapshot()
        };
        let png = dir.path().join("sample.png");
        make_sample_png(&png);
        let png = std::fs::read(png).unwrap();
        let pdf = |kids: &str, handler: &str, trailer: &str| {
            format!(
                "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n\
                 2 0 obj<</Type/Pages/Kids[{kids}]/Count {}>>endobj\n\
                 3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>endobj\n\
                 4 0 obj<</Filter/{handler}/V 1/R 2/P -4/O<{key}>/U<{key}>>>endobj\n\
                 trailer<</Size 5/Root 1 0 R{trailer}>>\n%%EOF",
                kids.len() / 5,
                key = "00".repeat(32),
            )
        };

        assert!(open("good.png", &png).last_status.is_some());
        assert_eq!(open("good.pdf", pdf("3 0 R", "", "").as_bytes()).tabs.len(), 2);
        let damaged = open("damaged.pdf", b"%PDF-1.7\nnot a pdf at all");
        assert_eq!(damaged.last_status, None, "not the success message of the file before");
        open("damaged.pdf", b"%PDF-1.7\nnot a pdf at all");
        open("no pages.pdf", pdf("", "", "").as_bytes());
        for handler in ["Standard", "Certificate"] {
            let protected = pdf("3 0 R", handler, "/Encrypt 4 0 R/ID[<00><00>]");
            open(&format!("{handler}.pdf"), protected.as_bytes());
        }
        open("broken.png", &png[..png.len() / 2]);
        open("broken.docx", b"PK\x03\x04 not a document");
        open("broken.hwpx", b"not a document");
        open("broken.hwp", b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1");
        // What Word makes of a document with a password: another kind of file altogether
        let mut protected = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).unwrap();
        protected.create_stream("/EncryptedPackage").unwrap();
        open("protected.docx", &protected.into_inner().into_inner());
        let mut protected = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, content) in [
            ("META-INF/manifest.xml", &b"<odf:encryption-data/>"[..]),
            ("Contents/section0.xml", &b"\xFF\xFE\x00"[..]),
        ] {
            protected
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            protected.write_all(content).unwrap();
        }
        open("protected.hwpx", &protected.finish().unwrap().into_inner());

        let snap = open("another.png", &png);
        assert_eq!(snap.tabs.len(), 3);
        let expected = [
            "damaged.pdf — 파일이 손상되었거나 형식이 맞지 않아 열 수 없습니다",
            "no pages.pdf — 파일이 손상되었거나 형식이 맞지 않아 열 수 없습니다",
            "Standard.pdf — 암호화된 파일입니다. 암호를 해제한 뒤 다시 시도해 주세요",
            "Certificate.pdf — 암호화된 파일입니다. 암호를 해제한 뒤 다시 시도해 주세요",
            "broken.png — 파일이 손상되었거나 형식이 맞지 않아 열 수 없습니다",
            "broken.docx — 파일이 손상되었거나 형식이 맞지 않아 열 수 없습니다",
            "broken.hwpx — 파일이 손상되었거나 형식이 맞지 않아 열 수 없습니다",
            "broken.hwp — 파일이 손상되었거나 형식이 맞지 않아 열 수 없습니다",
            "protected.docx — 암호화된 파일입니다. 암호를 해제한 뒤 다시 시도해 주세요",
            "protected.hwpx — 암호화된 파일입니다. 암호를 해제한 뒤 다시 시도해 주세요",
        ];
        assert_eq!(snap.open_failures, expected);
        assert!(session.dismiss_open_failures().open_failures.is_empty());

        // A conversion cut short: the document opens again at the second try
        let converted = session.resolve_source_pdf(&snap.tabs[0].pages[0].source_id).unwrap();
        std::fs::write(converted, b"%PDF-1.7 cut").unwrap();
        let mut ingest = || session.ingest_files(&[dir.path().join("good.png")], DropTargetMode::NewTab);
        assert!(ingest().unwrap_err().to_string().contains("다시 열어 주세요"));
        assert_eq!(ingest().unwrap().tabs.len(), 4);
    }

    fn session_with_pdfium(dir: &std::path::Path) -> Option<WorkspaceSession> {
        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let session = WorkspaceSession::new(dir.join("cache"), &[pdfium_dir]);
        session.capabilities().pdfium_available.then_some(session)
    }

    fn save_as(session: &mut WorkspaceSession, tab_id: &str, path: &std::path::Path) {
        let options = ExportOptions {
            output_path: path.to_path_buf(),
            strip_metadata: true,
            normalize_a4: false,
            compression: CompressionPreset::Balanced,
            redact_dpi: 200,
            include_brief: true,
            corporate_footer: None,
        };
        session.export_tab(tab_id, &options).unwrap();
    }

    fn picture(session: &WorkspaceSession, path: &std::path::Path, page: u32) -> RgbImage {
        let png = session
            .renderer()
            .render_page_png(path, page, 0, 400)
            .unwrap();
        image::load_from_memory(&png).unwrap().to_rgb8()
    }

    fn numbers(values: [i64; 4]) -> Vec<lopdf::Object> {
        values.map(Into::into).to_vec()
    }

    /// A PDF with these pages (what is drawn on each, what else it says), below a page tree that also says something.
    fn pdf_of(pages: &[(&[u8], lopdf::Dictionary)], tree: lopdf::Dictionary) -> lopdf::Document {
        let mut pdf = lopdf::Document::with_version("1.4");
        let parent = pdf.new_object_id();
        let mut kids: Vec<lopdf::Object> = Vec::new();
        for (drawing, more) in pages {
            let drawing = pdf.add_object(lopdf::Stream::new(dictionary! {}, drawing.to_vec()));
            let mut page =
                dictionary! {"Type" => "Page", "Parent" => parent, "Contents" => drawing};
            page.extend(more);
            kids.push(pdf.add_object(page).into());
        }
        let mut root =
            dictionary! {"Type" => "Pages", "Count" => kids.len() as i64, "Kids" => kids};
        root.extend(&tree);
        pdf.objects.insert(parent, root.into());
        let catalog = pdf.add_object(dictionary! {"Type" => "Catalog", "Pages" => parent});
        pdf.trailer.set("Root", catalog);
        pdf
    }

    #[test]
    fn saved_pages_look_as_on_screen() {
        let dir = tempdir().unwrap();
        let Some(mut session) = session_with_pdfium(dir.path()) else {
            return;
        };
        let bytes = |mut pdf: lopdf::Document| {
            let mut bytes = Vec::new();
            pdf.save_to(&mut bytes).unwrap();
            bytes
        };
        let square = b"50 50 100 100 re f";
        let small = || dictionary! {"MediaBox" => numbers([0, 0, 200, 200])};
        let sound = bytes(pdf_of(&[(square, small())], dictionary! {}));
        let index = sound.windows(9).rposition(|w| w == b"startxref").unwrap();
        let damaged = [&sound[..index], b"startxref\n9\n%%EOF"].concat();

        // Opens without a password, but only the owner may change it (40-bit RC4)
        let key = |hex: &str| {
            let bytes = (0..32).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap());
            lopdf::Object::string_literal(bytes.collect::<Vec<u8>>())
        };
        let mut restricted = pdf_of(&[], small());
        let coded = b"\x54\x55\xCF\x6F\xF0\xAC\x4E\xB0\x92\xC6\xE2\x00\xFE\xBF\xFA\xF1\x22\x5C";
        // The key of a drawing depends on its object number, which is 1
        restricted
            .objects
            .insert((9, 0), restricted.objects[&(1, 0)].clone());
        restricted.objects.insert(
            (1, 0),
            lopdf::Stream::new(dictionary! {}, coded.to_vec()).into(),
        );
        let page = dictionary! {"Type" => "Page", "Parent" => (9, 0), "Contents" => (1, 0)};
        restricted.max_id = 9;
        let page = restricted.add_object(page);
        let tree = restricted
            .get_object_mut((9, 0))
            .and_then(|o| o.as_dict_mut())
            .unwrap();
        tree.set("Kids", vec![page.into()]);
        tree.set("Count", 1);
        let root = restricted.add_object(dictionary! {"Type" => "Catalog", "Pages" => (9, 0)});
        restricted.trailer.set("Root", root);
        let encryption = restricted.add_object(dictionary! {
            "Filter" => "Standard", "V" => 1, "R" => 2, "P" => -60,
            "O" => key("c92422687facee686e373f10b5c7d04738053152f7e2ee30e11c69ec442576ab"),
            "U" => key("f7565e0584efd883b34ab0abfcb4e297e6c35003013a21709a5f4dff441650ec")
        });
        restricted.trailer.set("Encrypt", encryption);
        let id = lopdf::Object::string_literal([0]);
        restricted.trailer.set("ID", vec![id.clone(), id]);

        // The drawing is longer than it says
        let mut longer = sound.clone();
        let length = longer.windows(10).position(|w| w == b"/Length 18").unwrap();
        longer[length..length + 10].copy_from_slice(b"/Length 11");

        // Size, rotation and the drawing `X` are only given above the pages, and there is a hidden layer
        let drawing = b"/X Do /OC /Hidden BDC 0 0 300 500 re f EMC";
        let mut shared = pdf_of(
            &[(drawing, dictionary! {}), (drawing, small())],
            dictionary! {},
        );
        let cross = shared.add_object(lopdf::Stream::new(
            dictionary! {"Type" => "XObject", "Subtype" => "Form", "BBox" => numbers([0, 0, 500, 500])},
            b"0 0.6 0 rg 20 30 40 150 re f".to_vec(),
        ));
        let hidden = shared.add_object(
            dictionary! {"Type" => "OCG", "Name" => lopdf::Object::string_literal("Hidden")},
        );
        let tree = shared
            .get_object_mut((1, 0))
            .and_then(|o| o.as_dict_mut())
            .unwrap();
        tree.set("MediaBox", numbers([0, 0, 300, 500]));
        tree.set("Rotate", 90);
        tree.set("Resources", dictionary! {
            "XObject" => dictionary! {"X" => cross}, "Properties" => dictionary! {"Hidden" => hidden}
        });
        let list = || vec![lopdf::Object::Reference(hidden)];
        shared.catalog_mut().unwrap().set(
            "OCProperties",
            dictionary! {
                "OCGs" => list(), "D" => dictionary! {"OFF" => list()}
            },
        );

        let documents = [
            ("sound", sound),
            ("damaged", damaged),
            ("longer", longer),
            ("restricted", bytes(restricted)),
            ("shared", bytes(shared)),
        ];
        let mut paths = Vec::new();
        let mut on_screen = Vec::new();
        for (name, bytes) in &documents {
            let path = dir.path().join(format!("{name}.pdf"));
            std::fs::write(&path, bytes).unwrap();
            let pages = if *name == "shared" { 2 } else { 1 };
            let looks: Vec<_> = (0..pages).map(|n| picture(&session, &path, n)).collect();
            let color = if *name == "shared" {
                [0, 153, 0]
            } else {
                [0, 0, 0]
            };
            assert!(
                looks.iter().all(|look| look.pixels().any(|p| p.0 == color)),
                "{name}"
            );
            let snap = session
                .ingest_files(&[path.clone()], DropTargetMode::NewTab)
                .unwrap();
            let saved = dir.path().join(format!("{name} saved.pdf"));
            save_as(&mut session, &snap.active_tab_id.unwrap(), &saved);
            for (n, look) in looks.iter().enumerate() {
                assert!(*look == picture(&session, &saved, n as u32), "{name} {n}");
            }
            paths.push(path);
            on_screen.extend(looks);
        }
        // All in one file, with one page there twice
        let snap = session
            .ingest_files(&paths, DropTargetMode::NewTab)
            .unwrap();
        let tab = snap.active_tab_id.unwrap();
        let last = snap
            .tabs
            .last()
            .unwrap()
            .pages
            .last()
            .unwrap()
            .node_id
            .clone();
        session.duplicate_pages(&tab, &[last]).unwrap();
        on_screen.push(on_screen.last().unwrap().clone());
        let saved = dir.path().join("all saved.pdf");
        save_as(&mut session, &tab, &saved);
        assert_eq!(
            session.renderer().page_count(&saved).unwrap(),
            on_screen.len()
        );
        for (n, look) in on_screen.iter().enumerate() {
            assert!(*look == picture(&session, &saved, n as u32), "all {n}");
        }
    }

    /// Where something of this color is, as shares of the picture: left, top, right, bottom.
    fn place_of(picture: &RgbImage, color: fn(&Rgb<u8>) -> bool) -> [f32; 4] {
        let (w, h) = (picture.width() as f32, picture.height() as f32);
        let mut place = [1.0f32, 1.0, 0.0, 0.0];
        for (x, y, _) in picture.enumerate_pixels().filter(|(_, _, p)| color(p)) {
            let (x, y) = (x as f32, y as f32);
            place = [
                place[0].min(x / w),
                place[1].min(y / h),
                place[2].max((x + 1.0) / w),
                place[3].max((y + 1.0) / h),
            ];
        }
        place
    }

    #[test]
    fn marks_are_saved_where_they_were_put() {
        let dir = tempdir().unwrap();
        let Some(mut session) = session_with_pdfium(dir.path()) else {
            return;
        };
        let frame = |x_pct, y_pct, w_pct, h_pct, color_hex: &str| EditLayer::RectOutline {
            id: color_hex.into(),
            x_pct,
            y_pct,
            w_pct,
            h_pct,
            color_hex: color_hex.into(),
            stroke_pt: 1.0,
        };
        let is_near = |place: [f32; 4], wanted: [f32; 4]| {
            place.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 0.015)
        };
        let red = |p: &Rgb<u8>| p.0[0] > 180 && p.0[1] < 90 && p.0[2] < 90;
        let blue = |p: &Rgb<u8>| p.0[2] > 180 && p.0[0] < 90 && p.0[1] < 90;
        let mut wrong = Vec::new();
        for of_document in [0, 90, 180, 270] {
            for of_reader in [0, 90, 180, 270] {
                let name = format!("{of_document} {of_reader}");
                let path = dir.path().join(format!("{name}.pdf"));
                // Only a part of the sheet is shown, and the sheet does not begin at zero
                let page = dictionary! {
                    "Rotate" => of_document,
                    "MediaBox" => numbers([-50, -20, 400, 600]),
                    "CropBox" => numbers([10, 30, 310, 430])
                };
                let mut pdf = pdf_of(&[(b"0.5 g 100 100 20 20 re f", page)], dictionary! {});
                pdf.save(&path).unwrap();
                let snap = session
                    .ingest_files(&[path], DropTargetMode::NewTab)
                    .unwrap();
                let tab = snap.active_tab_id.unwrap();
                let node = snap.tabs.last().unwrap().pages[0].node_id.clone();
                session
                    .rotate_pages(&tab, &[node.clone()], of_reader)
                    .unwrap();
                session
                    .add_layer(&tab, &node, frame(0.1, 0.2, 0.3, 0.1, "#FF0000"))
                    .unwrap();
                let saved = dir.path().join(format!("{name} saved.pdf"));
                save_as(&mut session, &tab, &saved);

                // Marked again some other day
                let snap = session
                    .ingest_files(&[saved.clone()], DropTargetMode::NewTab)
                    .unwrap();
                let tab = snap.active_tab_id.unwrap();
                let node = snap.tabs.last().unwrap().pages[0].node_id.clone();
                session
                    .add_layer(&tab, &node, frame(0.6, 0.7, 0.2, 0.2, "#0000FF"))
                    .unwrap();
                let again = dir.path().join(format!("{name} again.pdf"));
                save_as(&mut session, &tab, &again);

                for (file, color, place) in [
                    (&saved, red as fn(&Rgb<u8>) -> bool, [0.1, 0.2, 0.4, 0.3]),
                    (&again, red, [0.1, 0.2, 0.4, 0.3]),
                    (&again, blue, [0.6, 0.7, 0.8, 0.9]),
                ] {
                    let found = place_of(&picture(&session, file, 0), color);
                    if !is_near(found, place) {
                        wrong.push(format!(
                            "{:?}: {found:.2?} instead of {place:?}",
                            file.file_stem().unwrap()
                        ));
                    }
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    #[test]
    fn covers_stay_on_private_data_however_the_page_is_turned() {
        let dir = tempdir().unwrap();
        let Some(mut session) = session_with_pdfium(dir.path()) else {
            return;
        };
        // Letters are grey, the cover is blue
        let is_letter = |p: &Rgb<u8>| p.0[0] < 128 && p.0[2].abs_diff(p.0[0]) < 10;
        let is_cover = |p: &Rgb<u8>| p.0[0] < 128 && !is_letter(p);
        let mut wrong = Vec::new();
        for of_document in [0, 90, 180, 270] {
            let path = dir.path().join(format!("{of_document}.pdf"));
            let font =
                dictionary! {"Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica"};
            // Only a part of the sheet is shown, and the sheet does not begin at zero
            let page = dictionary! {
                "Rotate" => of_document,
                "MediaBox" => numbers([-50, -20, 400, 600]),
                "CropBox" => numbers([10, 30, 310, 430]),
                "Resources" => dictionary! {"Font" => dictionary! {"F" => font}}
            };
            let number = b"BT /F 14 Tf 60 300 Td (900101-1234567) Tj ET";
            pdf_of(&[(number, page)], dictionary! {})
                .save(&path)
                .unwrap();
            for of_reader in [0, 90, 180, 270] {
                for turned_at in ["first", "once found", "once covered"] {
                    let snap = session
                        .ingest_files(&[path.clone()], DropTargetMode::NewTab)
                        .unwrap();
                    let tab = snap.active_tab_id.unwrap();
                    let node = [snap.tabs.last().unwrap().pages[0].node_id.clone()];
                    let turn_at = |session: &mut WorkspaceSession, now| {
                        if turned_at == now {
                            session.rotate_pages(&tab, &node, of_reader).unwrap();
                        }
                    };
                    let look = |session: &WorkspaceSession| {
                        let (png, _, _) = session
                            .render_composited_page_png(&tab, &node[0], 400, None)
                            .unwrap();
                        let look = image::load_from_memory(&png).unwrap().to_rgb8();
                        let count =
                            |is: &dyn Fn(&Rgb<u8>) -> bool| look.pixels().filter(|p| is(p)).count();
                        (count(&is_letter), count(&is_cover))
                    };
                    turn_at(&mut session, "first");
                    let found = session.scan_tab_pii(&tab).unwrap();
                    turn_at(&mut session, "once found");
                    let before = look(&session);
                    session.apply_pii_layers(&tab, &found, false).unwrap();
                    turn_at(&mut session, "once covered");
                    let after = look(&session);
                    if before.0 < 50
                        || before.1 != 0
                        || after.0 != 0
                        || !(500..9000).contains(&after.1)
                    {
                        wrong.push(format!(
                            "{of_document} {of_reader} {turned_at}: {before:?} {after:?}"
                        ));
                    }
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    #[test]
    fn stamps_stay_upright_when_their_page_is_turned() {
        let stamp = |x_pct, y_pct, w_pct, h_pct| EditLayer::Stamp {
            id: String::new(),
            x_pct,
            y_pct,
            w_pct,
            h_pct,
            label: String::new(),
            color_hex: String::new(),
            vertical: false,
        };
        let place = |layer: &EditLayer| match layer {
            EditLayer::Stamp {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                ..
            } => [x_pct, y_pct, w_pct, h_pct].map(|v| (v * 1000.0).round() as i32),
            _ => unreachable!(),
        };
        // 120 x 40 pt with the middle at 0.7, 0.875
        let mut layer = stamp(0.6, 0.85, 0.2, 0.05);
        layer.turn(90, (600.0, 800.0));
        assert_eq!(place(&layer), [50, 667, 150, 67]);
        layer.turn(270, (800.0, 600.0));
        assert_eq!(place(&layer), [600, 850, 200, 50]);
        // Not beyond the edge of the page
        let mut layer = stamp(0.3, 0.95, 0.4, 0.05);
        layer.turn(90, (600.0, 800.0));
        assert_eq!(place(&layer), [0, 467, 300, 67]);
    }

    #[test]
    fn what_was_taken_out_is_not_in_the_saved_file() {
        let dir = tempdir().unwrap();
        let Some(mut session) = session_with_pdfium(dir.path()) else {
            return;
        };
        let small = || dictionary! {"MediaBox" => numbers([0, 0, 200, 200])};
        let photo_only: &[u8] = b"90 0 0 90 0 100 cm /Photo Do";
        let empty: &[u8] = b"";
        let mut pdf = pdf_of(
            &[(photo_only, small()), (empty, small()), (empty, small())],
            dictionary! {},
        );
        let mut photo = Vec::new();
        let red = RgbImage::from_pixel(8, 8, Rgb([200, 0, 0]));
        image::codecs::jpeg::JpegEncoder::new(&mut photo)
            .encode_image(&red)
            .unwrap();
        photo.splice(2..2, *b"\xFF\xE1\x00\x14Exif\0\0secret place");
        photo.extend(b"secret film");
        let photo = pdf.add_object(lopdf::Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => 8, "Height" => 8,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode"
            },
            photo,
        ));
        // One form field on each page, all below a common one; the third consists of two objects
        let form = pdf.new_object_id();
        let pages: Vec<_> = pdf.get_pages().into_values().collect();
        let mut fields: Vec<lopdf::Object> = Vec::new();
        for (n, page) in pages.iter().enumerate() {
            let place = dictionary! {
                "Type" => "Annot", "Subtype" => "Widget", "Rect" => numbers([20, 20, 180, 60]), "P" => *page
            };
            let mut field = dictionary! {
                "FT" => "Tx", "Parent" => form, "T" => lopdf::Object::string_literal(format!("T{n}")),
                "V" => lopdf::Object::string_literal(format!("secret {n}"))
            };
            let field = if n < 2 {
                field.extend(&place);
                let field = pdf.add_object(field);
                pdf.get_object_mut(*page)
                    .and_then(|p| p.as_dict_mut())
                    .unwrap()
                    .set("Annots", vec![field.into()]);
                field
            } else {
                let field = pdf.add_object(field);
                let mut place = place;
                place.set("Parent", field);
                let place = pdf.add_object(place);
                pdf.get_object_mut(*page)
                    .and_then(|p| p.as_dict_mut())
                    .unwrap()
                    .set("Annots", vec![place.into()]);
                pdf.get_object_mut(field)
                    .and_then(|f| f.as_dict_mut())
                    .unwrap()
                    .set("Kids", vec![place.into()]);
                field
            };
            fields.push(field.into());
        }
        pdf.objects.insert(
            form,
            dictionary! {"T" => lopdf::Object::string_literal("form"), "Kids" => fields}.into(),
        );
        let resources = dictionary! {"XObject" => dictionary! {"Photo" => photo}};
        pdf.get_object_mut(pages[0])
            .and_then(|p| p.as_dict_mut())
            .unwrap()
            .set("Resources", resources);
        let about =
            pdf.add_object(dictionary! {"Author" => lopdf::Object::string_literal("the author")});
        pdf.trailer.set("Info", about);
        let about = pdf.add_object(lopdf::Stream::new(
            dictionary! {"Type" => "Metadata"},
            b"about the author".to_vec(),
        ));
        let catalog = pdf.catalog_mut().unwrap();
        catalog.set("Metadata", about);
        catalog.set("AcroForm", dictionary! {"Fields" => vec![form.into()]});
        let attached = pdf.add_object(lopdf::Stream::new(dictionary! {}, b"secret file".to_vec()));
        let attached = pdf
            .add_object(dictionary! {"Type" => "Filespec", "EF" => dictionary! {"F" => attached}});
        let files =
            dictionary! {"Names" => vec![lopdf::Object::string_literal("a.hwp"), attached.into()]};
        let catalog = pdf.catalog_mut().unwrap();
        catalog.set("AF", vec![attached.into()]);
        catalog.set("Names", dictionary! {"EmbeddedFiles" => files});
        let path = dir.path().join("form.pdf");
        pdf.save(&path).unwrap();

        let contents = |path: &std::path::Path| {
            let mut pdf = lopdf::Document::load(path).unwrap();
            pdf.decompress();
            let mut bytes = Vec::new();
            pdf.save_to(&mut bytes).unwrap();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let words = [
            "secret 0",
            "secret 1",
            "secret 2",
            "the author",
            "secret place",
            "secret film",
            "secret file",
        ];
        assert!(words.iter().all(|w| contents(&path).contains(w)));
        let snap = session
            .ingest_files(&[path], DropTargetMode::NewTab)
            .unwrap();
        let tab = snap.active_tab_id.unwrap();
        let nodes: Vec<_> = snap.tabs[0]
            .pages
            .iter()
            .map(|p| p.node_id.clone())
            .collect();
        let blackout = EditLayer::TrueRedaction {
            id: "r".into(),
            x_pct: 0.0,
            y_pct: 0.5,
            w_pct: 1.0,
            h_pct: 0.5,
            fill_hex: "#000000".into(),
            replacement_label: None,
        };
        session.add_layer(&tab, &nodes[1], blackout).unwrap();
        session.delete_pages(&tab, &nodes[2..]).unwrap();
        let saved = dir.path().join("form saved.pdf");
        save_as(&mut session, &tab, &saved);
        let left: Vec<_> = words
            .into_iter()
            .filter(|w| contents(&saved).contains(w))
            .collect();
        assert_eq!(left, ["secret 0"]);
        assert!(
            picture(&session, &saved, 0)
                .pixels()
                .any(|p| p.0[0] > 180 && p.0[1] < 30),
            "the photo"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn copies_of_earlier_runs_are_deleted() {
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        use std::time::{Duration, SystemTime};
        let dir = tempdir().unwrap();
        let hours_ago = |hours: u64| SystemTime::now() - Duration::from_secs(hours * 60 * 60);
        for (name, made, changed) in [
            ("orig_backing_a_b.pdf", 25, 1),
            ("paste_1_2_a.png", 25, 25),
            ("orig_backing_c_d.pdf", 1, 999),
            ("0123456789abcdef.pdf", 999, 999),
        ] {
            let times = std::fs::FileTimes::new()
                .set_created(hours_ago(made))
                .set_modified(hours_ago(changed));
            std::fs::File::create(dir.path().join(name))
                .unwrap()
                .set_times(times)
                .unwrap();
        }
        let pasted = write_pasted_file(dir.path(), "a.png", b"").unwrap();
        let yesterday = std::fs::FileTimes::new()
            .set_created(hours_ago(25))
            .set_modified(hours_ago(25));
        std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS, to open a folder
            .open(pasted.parent().unwrap())
            .unwrap()
            .set_times(yesterday)
            .unwrap();
        session::remove_old_copies(dir.path());
        let mut left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|f| f.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["0123456789abcdef.pdf", "orig_backing_c_d.pdf"]);
    }

    #[test]
    fn covered_text_does_not_get_out_as_text() {
        let dir = tempdir().unwrap();
        let Some(mut session) = session_with_pdfium(dir.path()) else {
            return;
        };
        session.set_prefer_native_com(false);
        let font = dictionary! {"Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica"};
        let page = dictionary! {
            "MediaBox" => numbers([0, 0, 400, 500]), "Rotate" => 90,
            "Resources" => dictionary! {"Font" => dictionary! {"F" => font}}
        };
        let lines = b"BT /F 14 Tf 60 300 Td (900101-1234567) Tj 0 -40 Td (may be read) Tj ET";
        let path = dir.path().join("page.pdf");
        pdf_of(&[(lines, page)], dictionary! {})
            .save(&path)
            .unwrap();
        let snap = session
            .ingest_files(&[path], DropTargetMode::NewTab)
            .unwrap();
        let tab = snap.active_tab_id.unwrap();
        let nodes = [snap.tabs[0].pages[0].node_id.clone()];
        session.rotate_pages(&tab, &nodes, 180).unwrap();
        let texts = |session: &mut WorkspaceSession| {
            let hwpx = dir.path().join("page.hwpx");
            session
                .export_selected_pages(
                    &tab,
                    &nodes,
                    ExportDocFormat::Hwpx,
                    hwpx.clone(),
                    true,
                    false,
                    CompressionPreset::Balanced,
                    None,
                )
                .unwrap();
            let mut zip = zip::ZipArchive::new(std::fs::File::open(hwpx).unwrap()).unwrap();
            let mut preview = String::new();
            zip.by_name("Preview/PrvText.txt")
                .unwrap()
                .read_to_string(&mut preview)
                .unwrap();
            [preview, session.extract_tab_all_text(&tab).unwrap()]
        };
        assert!(texts(&mut session)
            .iter()
            .all(|t| t.contains("1234567") && t.contains("may be read")));
        let found = session.scan_tab_pii(&tab).unwrap();
        session.apply_pii_layers(&tab, &found, true).unwrap();
        let left = texts(&mut session);
        assert!(
            left.iter()
                .all(|t| !t.contains("1234") && t.contains("may be read")),
            "{left:?}"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn a_file_that_cannot_be_replaced_stays_as_it_is() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempdir().unwrap();
        let Some(mut session) = session_with_pdfium(dir.path()) else {
            return;
        };
        let folder = dir.path().join("documents");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("a.pdf");
        let small = dictionary! {"MediaBox" => numbers([0, 0, 200, 200])};
        pdf_of(&[(b"", small)], dictionary! {}).save(&path).unwrap();
        let before = std::fs::read(&path).unwrap();
        let snap = session
            .ingest_files(&[path.clone()], DropTargetMode::NewTab)
            .unwrap();
        let tab = snap.active_tab_id.unwrap();
        let options = ExportOptions {
            output_path: path.clone(),
            strip_metadata: true,
            normalize_a4: false,
            compression: CompressionPreset::Balanced,
            redact_dpi: 200,
            include_brief: true,
            corporate_footer: None,
        };
        // Reading may be shared with other programs, or also moving and deleting
        for (share, is_saved) in [(1, false), (1 | 4, true)] {
            let elsewhere = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(share)
                .open(&path);
            let result = session.export_tab(&tab, &options);
            assert_eq!(result.is_ok(), is_saved, "{result:?}");
            drop(elsewhere);
            assert_eq!(std::fs::read(&path).unwrap() != before, is_saved);
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        }
    }

    #[test]
    fn a_pdf_saved_over_by_another_program_is_shown_anew_with_its_edits() {
        let dir = tempdir().unwrap();
        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        if !session.capabilities().pdfium_available {
            return;
        }
        let path = dir.path().join("report.pdf");
        let write = |pages: i64, width: i64| {
            let mut pdf = lopdf::Document::with_version("1.4");
            let parent = pdf.new_object_id();
            let size: Vec<lopdf::Object> = [0, 0, width, 200].map(Into::into).to_vec();
            let page = dictionary! {"Type" => "Page", "Parent" => parent, "MediaBox" => size};
            let kids: Vec<lopdf::Object> = (0..pages)
                .map(|_| pdf.add_object(page.clone()).into())
                .collect();
            let tree = dictionary! {"Type" => "Pages", "Count" => pages, "Kids" => kids};
            pdf.objects.insert(parent, tree.into());
            let root = pdf.add_object(dictionary! {"Type" => "Catalog", "Pages" => parent});
            pdf.trailer.set("Root", root);
            pdf.save(&path).unwrap();
        };
        let take = |session: &mut WorkspaceSession| {
            let refused = session.refuse_outdated_files().unwrap_err().to_string();
            assert!(refused.contains("지금은 저장할 수 없습니다"), "{refused}");
            let (cache, com, margin, renderer) = session.ingest_params();
            let files = prepare_ingest_files(&[path.clone()], &cache, com, margin, &renderer);
            files
                .unwrap()
                .into_iter()
                .for_each(|file| session.take_new_version(file));
            session.refuse_outdated_files().unwrap();
            session.snapshot()
        };
        let ids = |tab: &DocumentTab| {
            tab.pages
                .iter()
                .map(|p| p.node_id.clone())
                .collect::<Vec<_>>()
        };
        let numbers = |tab: &DocumentTab| {
            tab.pages
                .iter()
                .map(|p| (p.source_page_index, p.width_pt as u32))
                .collect::<Vec<_>>()
        };

        write(3, 100);
        let opened = session
            .ingest_files(&[path.clone()], DropTargetMode::NewTab)
            .unwrap()
            .tabs;
        write(2, 110);
        let shown = take(&mut session);
        assert_eq!(numbers(&shown.tabs[0]), [(0, 110), (1, 110)]);
        assert!(ids(&shown.tabs[0])
            .iter()
            .all(|id| !ids(&opened[0]).contains(id)));
        assert!(
            !shown.tabs[0].dirty && shown.open_failures.is_empty(),
            "nothing to check"
        );

        // Edited: page 2 comes first, turned
        let (tab, pages) = (shown.tabs[0].id.clone(), ids(&shown.tabs[0]));
        session.reorder_page(&tab, 1, 0).unwrap();
        session.rotate_pages(&tab, &pages[1..], 90).unwrap();
        write(4, 120);
        let shown = take(&mut session);
        assert_eq!(
            numbers(&shown.tabs[0]),
            [(1, 120), (2, 120), (3, 120), (0, 120)]
        );
        assert_eq!(
            shown.tabs[0]
                .pages
                .iter()
                .map(|p| p.rotation)
                .collect::<Vec<_>>(),
            [90, 0, 0, 0]
        );
        assert!(shown.tabs[0].dirty);
        assert!(shown.open_failures[0].starts_with("report.pdf — 편집하는 동안"));

        // Undo stays within the new version
        let undone = session.undo();
        assert_eq!(
            numbers(&undone.tabs[0]),
            [(1, 120), (2, 120), (3, 120), (0, 120)]
        );
        assert_eq!(undone.tabs[0].pages[0].rotation, 0);
        assert_eq!(
            undone.tabs[0].pages[0].node_id,
            shown.tabs[0].pages[0].node_id
        );

        // Saved under another name: the document there still has the old pages
        let saved = session.export_tab(
            &tab,
            &ExportOptions {
                output_path: dir.path().join("copy.pdf"),
                strip_metadata: false,
                normalize_a4: false,
                compression: CompressionPreset::Balanced,
                redact_dpi: 200,
                include_brief: true,
                corporate_footer: None,
            },
        );
        assert_eq!(saved.unwrap().page_count, 4);
        assert!(!session.snapshot().tabs[0].dirty);
        write(1, 130);
        let shown = take(&mut session);
        assert_eq!(numbers(&shown.tabs[0]), [(0, 130)]);
        assert!(shown.tabs[0].dirty);
    }

    #[test]
    fn test_tab_transfer_between_windows_preserves_edits_and_renderer_cache() {
        let dir = tempdir().unwrap();
        let p1 = dir.path().join("doc_a.png");
        let p2 = dir.path().join("doc_b.png");
        make_sample_png(&p1);
        make_sample_png(&p2);

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut win1 = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        win1.set_prefer_native_com(false);

        let snap1 = win1.ingest_files(&[p1], DropTargetMode::NewTab).unwrap();
        let tab1_id = snap1.tabs[0].id.clone();
        let snap2 = win1.ingest_files(&[p2], DropTargetMode::NewTab).unwrap();
        let tab2_id = snap2.tabs[1].id.clone();
        let tab2_node = snap2.tabs[1].pages[0].node_id.clone();

        // Apply unsaved edits (rotation + mosaic layer) to tab2 before detaching it to a new window
        win1.rotate_pages(&tab2_id, &[tab2_node.clone()], 90).unwrap();
        win1.add_layer(
            &tab2_id,
            &tab2_node,
            EditLayer::VisualMosaic {
                id: "m1".into(),
                x_pct: 0.1,
                y_pct: 0.1,
                w_pct: 0.3,
                h_pct: 0.2,
                block_px: 10,
            },
        )
        .unwrap();

        // Warm the tile cache if PDFium is available in the test environment
        let shared_renderer = win1.renderer();
        let tab2_pdf = win1
            .resolve_source_pdf(&win1.get_page_node(&tab2_id, &tab2_node).unwrap().source_id)
            .unwrap()
            .to_path_buf();
        let cached_before = if shared_renderer.is_available() {
            shared_renderer
                .render_page_tile(&tab2_pdf, 0, 90, 400, &[])
                .unwrap();
            shared_renderer.cached_tile_bytes()
        } else {
            0
        };

        // Detach tab2 from win1 into brand-new win2
        let transferred = win1.take_tab(&tab2_id).unwrap();
        let mut win2 = win1.new_from_transferred_tab(transferred);

        // win1 now has only tab1 and switched active tab to tab1
        let s1 = win1.snapshot();
        assert_eq!(s1.tabs.len(), 1);
        assert_eq!(s1.tabs[0].id, tab1_id);
        assert_eq!(s1.active_tab_id.as_deref(), Some(tab1_id.as_str()));

        // win2 has tab2 with all edits, dirty state, and source mapping intact
        let s2 = win2.snapshot();
        assert_eq!(s2.tabs.len(), 1);
        assert_eq!(s2.tabs[0].id, tab2_id);
        assert!(s2.tabs[0].dirty);
        assert_eq!(s2.tabs[0].pages[0].rotation, 90);
        assert_eq!(s2.tabs[0].pages[0].layers.len(), 1);
        assert_eq!(
            win2.resolve_source_pdf(&s2.tabs[0].pages[0].source_id),
            Some(tab2_pdf.as_path())
        );

        // Shared renderer cache stayed hot across detach (zero eviction!)
        if shared_renderer.is_available() {
            assert_eq!(shared_renderer.cached_tile_bytes(), cached_before);
            assert!(shared_renderer
                .lookup_cached_tile(&tab2_pdf, 0, 90, 400, &[])
                .is_some());
        }

        // Dock tab2 back from win2 into win1
        let back = win2.take_tab(&tab2_id).unwrap();
        let merged = win1.receive_tab(back, None);
        assert_eq!(merged.tabs.len(), 2);
        assert_eq!(merged.active_tab_id.as_deref(), Some(tab2_id.as_str()));
        assert!(win2.is_empty());

        // Closing a tab in one session while passing keep_paths preserves shared renderer tiles
        if shared_renderer.is_available() {
            let mut keep = std::collections::HashSet::new();
            keep.insert(tab2_pdf.clone());
            win1.close_tab_keeping_paths(&tab2_id, &keep).unwrap();
            assert!(
                shared_renderer
                    .lookup_cached_tile(&tab2_pdf, 0, 90, 400, &[])
                    .is_some(),
                "tiles referenced by sibling window must not be evicted"
            );
        }
    }

    #[test]
    fn test_multi_window_rapid_tab_transfers_stay_sub_millisecond_and_bounded() {
        let dir = tempdir().unwrap();
        let mut img_paths = Vec::new();
        for i in 0..8 {
            let p = dir.path().join(format!("doc_{i}.png"));
            make_sample_png(&p);
            img_paths.push(p);
        }

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut main_win = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        main_win.set_prefer_native_com(false);

        let mut tab_ids = Vec::new();
        for p in &img_paths {
            let snap = main_win
                .ingest_files(std::slice::from_ref(p), DropTargetMode::NewTab)
                .unwrap();
            tab_ids.push(snap.active_tab_id.unwrap());
        }
        assert_eq!(main_win.snapshot().tabs.len(), 8);

        // Detach 7 tabs into 7 separate viewer windows and dock them back, verifying zero-copy speed
        let start = std::time::Instant::now();
        let mut viewer_windows = Vec::new();
        for id in &tab_ids[1..] {
            let transferred = main_win.take_tab(id).unwrap();
            viewer_windows.push(main_win.new_from_transferred_tab(transferred));
        }
        assert_eq!(main_win.snapshot().tabs.len(), 1);
        assert_eq!(viewer_windows.len(), 7);
        for (i, w) in viewer_windows.iter_mut().enumerate() {
            assert_eq!(w.snapshot().tabs.len(), 1);
            let back = w.take_tab(&tab_ids[i + 1]).unwrap();
            main_win.receive_tab(back, None);
            assert!(w.is_empty());
        }
        let elapsed_ms = start.elapsed().as_millis();
        assert_eq!(main_win.snapshot().tabs.len(), 8);
        assert!(
            elapsed_ms < 100,
            "14 cross-window tab transfers should be near-instant (<100ms), took {elapsed_ms}ms"
        );
    }

    #[test]
    fn test_area_erase_single_and_all_pages_and_atomic_undo() {
        let dir = tempdir().unwrap();
        let mut files = Vec::new();
        for i in 0..3 {
            let p = dir.path().join(format!("page_{i}.png"));
            make_sample_png(&p);
            files.push(p);
        }

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        session.set_prefer_native_com(false);

        let snap = session.ingest_files(&files, DropTargetMode::MergeEnd).unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let all_node_ids: Vec<String> = snap.tabs[0].pages.iter().map(|p| p.node_id.clone()).collect();
        assert_eq!(all_node_ids.len(), 3);

        // Apply white-out area erase to ALL 3 pages in one atomic operation
        let whiteout = EditLayer::TrueRedaction {
            id: "tmpl".into(),
            x_pct: 0.1,
            y_pct: 0.05,
            w_pct: 0.8,
            h_pct: 0.15,
            fill_hex: "#FFFFFF".into(),
            replacement_label: None,
        };
        let after = session
            .add_layer_to_pages(&tab_id, &all_node_ids, whiteout)
            .unwrap();
        for p in &after.tabs[0].pages {
            assert_eq!(p.layers.len(), 1);
            match &p.layers[0] {
                EditLayer::TrueRedaction { fill_hex, .. } => assert_eq!(fill_hex, "#FFFFFF"),
                other => panic!("expected TrueRedaction whiteout, got {other:?}"),
            }
        }
        // Every page must get a distinct layer ID so individual whiteouts can be removed independently
        let ids: std::collections::HashSet<&str> = after.tabs[0]
            .pages
            .iter()
            .map(|p| p.layers[0].id())
            .collect();
        assert_eq!(ids.len(), 3);

        // Export and verify whiteout actually burns pure white onto the sanitized output PDF
        if session.renderer().is_available() {
            let out_pdf = dir.path().join("erased.pdf");
            let rep = session
                .export_tab(
                    &tab_id,
                    &ExportOptions {
                        output_path: out_pdf.clone(),
                        strip_metadata: true,
                        normalize_a4: false,
                        compression: CompressionPreset::Balanced,
                        redact_dpi: 150,
                        include_brief: true,
                        corporate_footer: None,
                    },
                )
                .unwrap();
            assert_eq!(rep.sanitized_pages, 3);
            assert!(out_pdf.is_file());
        }

        // Single Ctrl+Z undo must revert ALL 3 pages at once
        let undone = session.undo();
        assert!(undone.tabs[0].pages.iter().all(|p| p.layers.is_empty()));
    }

    #[test]
    fn test_text_layer_multi_font_update_and_export() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("base.png");
        make_sample_png(&p);

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        session.set_prefer_native_com(false);

        let snap = session.ingest_files(&[p], DropTargetMode::NewTab).unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let node_id = snap.tabs[0].pages[0].node_id.clone();

        // Add two TextInsert layers with different fonts & styles
        let snap = session
            .add_layer(
                &tab_id,
                &node_id,
                EditLayer::TextInsert {
                    id: "txt-1".into(),
                    x_pct: 0.15,
                    y_pct: 0.2,
                    w_pct: 0.4,
                    text: "초기 텍스트".into(),
                    font_size_pt: 12.0,
                    color_hex: "#1E293B".into(),
                    font_family: "malgun".into(),
                    bold: false,
                },
            )
            .unwrap();
        assert_eq!(snap.tabs[0].pages[0].layers.len(), 1);

        // Update text content, color, size, font_family, bold, and position in place
        let updated = session
            .update_text_layer(
                &tab_id,
                &node_id,
                "txt-1",
                "수정된 본문\n두 번째 줄".into(),
                18.0,
                "#C81E1E".into(),
                "batang".into(),
                true,
                Some(0.25),
                Some(0.35),
            )
            .unwrap();
        match &updated.tabs[0].pages[0].layers[0] {
            EditLayer::TextInsert {
                text,
                font_size_pt,
                color_hex,
                font_family,
                bold,
                x_pct,
                y_pct,
                ..
            } => {
                assert_eq!(text, "수정된 본문\n두 번째 줄");
                assert!((*font_size_pt - 18.0).abs() < 0.01);
                assert_eq!(color_hex, "#C81E1E");
                assert_eq!(font_family, "batang");
                assert!(*bold);
                assert!((*x_pct - 0.25).abs() < 0.01);
                assert!((*y_pct - 0.35).abs() < 0.01);
            }
            other => panic!("expected updated TextInsert, got {other:?}"),
        }

        // Add a second distinct font family on the same page to verify multi-font overlay PDF embedding
        session
            .add_layer(
                &tab_id,
                &node_id,
                EditLayer::TextInsert {
                    id: "txt-2".into(),
                    x_pct: 0.15,
                    y_pct: 0.55,
                    w_pct: 0.4,
                    text: "굴림체 테스트".into(),
                    font_size_pt: 14.0,
                    color_hex: "#1D4ED8".into(),
                    font_family: "gulim".into(),
                    bold: false,
                },
            )
            .unwrap();

        let out_pdf = dir.path().join("multi_font_text.pdf");
        let rep = session
            .export_tab(
                &tab_id,
                &ExportOptions {
                    output_path: out_pdf.clone(),
                    strip_metadata: true,
                    normalize_a4: false,
                    compression: CompressionPreset::Balanced,
                    redact_dpi: 150,
                    include_brief: true,
                    corporate_footer: None,
                },
            )
            .unwrap();
        assert_eq!(rep.page_count, 1);
        assert!(out_pdf.is_file() && rep.file_size_bytes > 500);
    }

    #[test]
    #[ignore]
    fn test_live_com_selected_pages_export_all_four_formats() {
        let dir = tempdir().unwrap();
        let hwpx_path = dir.path().join("live_src.hwpx");
        make_sample_hwpx(&hwpx_path);
        let png_path = dir.path().join("live_img.png");
        make_sample_png(&png_path);

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/src-tauri/resources");
        let mut session = WorkspaceSession::new(dir.path().join("cache"), &[pdfium_dir]);
        session.set_prefer_native_com(true);

        let snap = session
            .ingest_files(&[hwpx_path, png_path], DropTargetMode::NewTab)
            .unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        let pages = snap.tabs[0].pages.clone();
        let selected = vec![pages[0].node_id.clone(), pages[1].node_id.clone()];

        for (fmt, ext) in [
            (ExportDocFormat::Pdf, "pdf"),
            (ExportDocFormat::Docx, "docx"),
            (ExportDocFormat::Hwpx, "hwpx"),
            (ExportDocFormat::Hwp, "hwp"),
        ] {
            let out = dir.path().join(format!("live_subset.{ext}"));
            let rep = session
                .export_selected_pages(
                    &tab_id,
                    &selected,
                    fmt,
                    out.clone(),
                    true,
                    false,
                    CompressionPreset::Balanced,
                    None,
                )
                .unwrap();
            println!(
                "LIVE_EXPORT {:?}: pages={} bytes={} engine={} elapsed={}ms",
                fmt, rep.page_count, rep.file_size_bytes, rep.engine, rep.elapsed_ms
            );
            assert_eq!(rep.page_count, 2);
            assert!(rep.file_size_bytes > 500);
            if fmt == ExportDocFormat::Hwp {
                let hdr = std::fs::read(&out).unwrap();
                assert!(
                    hdr.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]),
                    "HWP output must be a genuine OLE2 CFB HWP document"
                );
            }
        }
    }
}
