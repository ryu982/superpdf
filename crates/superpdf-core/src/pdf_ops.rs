use crate::convert::image_conv::build_rgb_flate_pdf_exact;
use crate::error::{Result, SuperPdfError};
use crate::model::{
    CompressionPreset, CorporateFooter, DocumentTab, ExportOptions, ExportReport, NormalizedRect,
    PageNode, PageRole, SourceDocument,
};
use crate::overlay_pdf::{build_overlay_pdf_bytes, stamp_overlay_pdf_onto_single_page};
use crate::render::{
    apply_pixel_layers_to_rgba, crop_rgb_image, encode_rgb_to_png, flatten_rgba_to_rgb,
    PdfRenderer,
};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use lopdf::{Bookmark, Document, Object, ObjectId};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

const A4_W: f32 = 595.28;
const A4_H: f32 = 841.89;

/// Fast pure-Rust PDF inspection via `lopdf`: returns `(page_count, Vec<(width_pt, height_pt)>)`.
pub fn inspect_pdf(path: &Path) -> Result<(u32, Vec<(f32, f32)>)> {
    let doc = Document::load(path)
        .map_err(|e| SuperPdfError::Pdf(format!("PDF를 열 수 없습니다 ({}): {e}", path.display())))?;
    let pages = doc.get_pages();
    let mut dims = Vec::with_capacity(pages.len());
    for (_, page_id) in pages {
        dims.push(read_page_dimensions(&doc, page_id));
    }
    Ok((dims.len() as u32, dims))
}

fn read_page_dimensions(doc: &Document, page_id: ObjectId) -> (f32, f32) {
    let mut current = Some(page_id);
    for _ in 0..8 {
        let Some(id) = current else { break };
        if let Ok(Object::Dictionary(dict)) = doc.get_object(id) {
            if let Ok(mb) = dict.get(b"MediaBox") {
                if let Some((w, h)) = parse_rect_obj(doc, mb) {
                    return (w, h);
                }
            }
            current = dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        } else {
            break;
        }
    }
    (A4_W, A4_H)
}

fn parse_rect_obj(doc: &Document, obj: &Object) -> Option<(f32, f32)> {
    let resolved = match obj {
        Object::Reference(id) => doc.get_object(*id).ok()?,
        other => other,
    };
    let arr = resolved.as_array().ok()?;
    if arr.len() < 4 {
        return None;
    }
    let vals: Vec<f32> = arr.iter().filter_map(obj_as_f32).collect();
    if vals.len() < 4 {
        return None;
    }
    let w = (vals[2] - vals[0]).abs();
    let h = (vals[3] - vals[1]).abs();
    if w > 1.0 && h > 1.0 {
        Some((w, h))
    } else {
        None
    }
}

fn obj_as_f32(o: &Object) -> Option<f32> {
    match o {
        Object::Real(v) => Some(*v),
        Object::Integer(v) => Some(*v as f32),
        _ => None,
    }
}

/// Parses a page range expression like `"1, 3-5, 8"` into sorted unique 0-based page indices.
pub fn parse_page_range_expr(expr: &str, max_pages: usize) -> Result<Vec<usize>> {
    let mut result = Vec::new();
    for raw_part in expr.split(',') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((a_str, b_str)) = part.split_once('-') {
            let start: usize = a_str
                .trim()
                .parse()
                .map_err(|_| SuperPdfError::InvalidPageRange(part.into()))?;
            let end: usize = b_str
                .trim()
                .parse()
                .map_err(|_| SuperPdfError::InvalidPageRange(part.into()))?;
            if start == 0 || end == 0 || start > end || end > max_pages {
                return Err(SuperPdfError::InvalidPageRange(format!(
                    "{part} (유효 범위: 1~{max_pages})"
                )));
            }
            for p in start..=end {
                if !result.contains(&(p - 1)) {
                    result.push(p - 1);
                }
            }
        } else {
            let p: usize = part
                .parse()
                .map_err(|_| SuperPdfError::InvalidPageRange(part.into()))?;
            if p == 0 || p > max_pages {
                return Err(SuperPdfError::InvalidPageRange(format!(
                    "{part} (유효 범위: 1~{max_pages})"
                )));
            }
            if !result.contains(&(p - 1)) {
                result.push(p - 1);
            }
        }
    }
    if result.is_empty() {
        return Err(SuperPdfError::InvalidPageRange("선택된 페이지가 없습니다.".into()));
    }
    Ok(result)
}

/// Exports a virtual `DocumentTab` into a real merged, edited, redacted, and optionally metadata-stripped PDF!
pub fn export_tab_to_pdf(
    tab: &DocumentTab,
    sources: &HashMap<String, SourceDocument>,
    options: &ExportOptions,
    renderer: &PdfRenderer,
    stamps_dir: Option<&Path>,
) -> Result<ExportReport> {
    let start = Instant::now();
    let export_pages: Vec<&PageNode> = tab
        .pages
        .iter()
        .filter(|p| options.include_brief || p.role != PageRole::Brief)
        .collect();

    if export_pages.is_empty() {
        return Err(SuperPdfError::EmptyDocument);
    }

    let mut loaded_cache: HashMap<String, Document> = HashMap::new();
    let mut single_page_docs: Vec<Document> = Vec::with_capacity(export_pages.len());
    let mut sanitized_pages = 0usize;

    let eff_dpi = match options.compression {
        CompressionPreset::Original => options.redact_dpi.max(240),
        CompressionPreset::Balanced => 180,
        CompressionPreset::Compact => 120,
    };

    for page_node in &export_pages {
        let src = sources.get(&page_node.source_id).ok_or_else(|| {
            SuperPdfError::NotFound(format!("원본 문서를 찾을 수 없습니다: {}", page_node.source_id))
        })?;

        let last_sanitize_idx = page_node
            .layers
            .iter()
            .rposition(|l| l.requires_pixel_sanitization());

        if let Some(cut) = last_sanitize_idx.filter(|_| renderer.is_available()) {
            // TRUE REDACTION / VISUAL MOSAIC:
            // Permanently rasterize ONLY this page with mosaic/blackout burned into raw pixels -> zero text/image residue!
            // If any vector overlays (stamps/text/evidence) were placed BEFORE the last mosaic/redaction,
            // bake them onto the page first so the mosaic/redaction masks them as well.
            let pre_layers = &page_node.layers[..=cut];
            let post_layers = &page_node.layers[cut + 1..];
            let has_pre_vector = pre_layers.iter().any(|l| l.is_vector_overlay());

            let (rgb, px_w, px_h, eff_w_pt, eff_h_pt) = if has_pre_vector {
                if !loaded_cache.contains_key(&src.id) {
                    let doc = Document::load(&src.pdf_backing_path).map_err(|e| {
                        SuperPdfError::Pdf(format!(
                            "소스 PDF 로드 실패 ({}): {e}",
                            src.original_name
                        ))
                    })?;
                    loaded_cache.insert(src.id.clone(), doc);
                }
                let src_doc = loaded_cache.get(&src.id).unwrap();
                let mut pre_doc = extract_single_page_doc(src_doc, page_node.source_page_index)?;
                apply_page_rotation(&mut pre_doc, page_node.rotation)?;
                let mut pre_node: PageNode = (*page_node).clone();
                pre_node.layers = pre_layers
                    .iter()
                    .filter(|l| l.is_vector_overlay())
                    .cloned()
                    .collect();
                apply_vector_overlays(&mut pre_doc, &pre_node, None, stamps_dir, true)?;
                let mut pre_bytes = Vec::new();
                pre_doc
                    .save_to(&mut pre_bytes)
                    .map_err(|e| SuperPdfError::Pdf(format!("사전 합성 PDF 생성 실패: {e}")))?;

                let (orig_w, orig_h) = (page_node.width_pt, page_node.height_pt);
                let eff_w_est = if page_node.rotation % 180 == 90 {
                    orig_h
                } else {
                    orig_w
                };
                let target_w = ((eff_w_est / 72.0) * eff_dpi as f32)
                    .round()
                    .clamp(400.0, 4200.0) as u32;
                let (mut rgba, ew, eh) =
                    renderer.render_pdf_bytes_rgba(pre_bytes, 0, 0, target_w)?;
                let (rw, rh) = rgba.dimensions();
                apply_pixel_layers_to_rgba(&mut rgba, pre_layers, ew);
                (flatten_rgba_to_rgb(&rgba), rw, rh, ew, eh)
            } else {
                renderer.render_sanitized_rgb(
                    &src.pdf_backing_path,
                    page_node.source_page_index,
                    page_node.rotation,
                    eff_dpi,
                    pre_layers,
                )?
            };

            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&rgb)?;
            let comp_rgb = enc.finish()?;

            let (out_w, out_h) = if options.normalize_a4 {
                if eff_w_pt > eff_h_pt {
                    (A4_H, A4_W)
                } else {
                    (A4_W, A4_H)
                }
            } else {
                (eff_w_pt, eff_h_pt)
            };

            let pdf_bytes = build_rgb_flate_pdf_exact(
                &comp_rgb, px_w, px_h, out_w, out_h, 0.0, 0.0, out_w, out_h,
            );
            let mut sanitized_doc = Document::load_mem(&pdf_bytes)
                .map_err(|e| SuperPdfError::Pdf(format!("영구삭제 페이지 조립 실패: {e}")))?;

            let mut post_node: PageNode = (*page_node).clone();
            post_node.layers = if has_pre_vector {
                post_layers.to_vec()
            } else {
                page_node
                    .layers
                    .iter()
                    .enumerate()
                    .filter(|(i, l)| *i > cut || l.is_vector_overlay())
                    .map(|(_, l)| l.clone())
                    .collect()
            };
            apply_vector_overlays(
                &mut sanitized_doc,
                &post_node,
                options.corporate_footer.as_ref(),
                stamps_dir,
                !has_pre_vector,
            )?;
            single_page_docs.push(sanitized_doc);
            sanitized_pages += 1;
        } else {
            // 100% LOSSLESS VECTOR COPY from source PDF!
            if !loaded_cache.contains_key(&src.id) {
                let doc = Document::load(&src.pdf_backing_path).map_err(|e| {
                    SuperPdfError::Pdf(format!("소스 PDF 로드 실패 ({}): {e}", src.original_name))
                })?;
                loaded_cache.insert(src.id.clone(), doc);
            }
            let src_doc = loaded_cache.get(&src.id).unwrap();
            let mut single = extract_single_page_doc(src_doc, page_node.source_page_index)?;
            apply_page_rotation(&mut single, page_node.rotation)?;
            apply_vector_overlays(
                &mut single,
                page_node,
                options.corporate_footer.as_ref(),
                stamps_dir,
                false,
            )?;
            single_page_docs.push(single);
        }
    }

    let mut merged = merge_single_page_documents(single_page_docs)?;

    if options.strip_metadata {
        strip_pdf_metadata(&mut merged);
    }

    if options.compression != CompressionPreset::Original {
        merged.compress();
    }

    if let Some(parent) = options.output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Atomic safe save: write to a sibling temp file, release any cached PDFium handle
    // on the target path (important when overwriting an open PDF directly), then swap into place.
    let tmp_name = format!(
        ".{}.superpdf_tmp_{}",
        options
            .output_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("output.pdf"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = options
        .output_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(tmp_name);

    merged
        .save(&tmp_path)
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            SuperPdfError::Pdf(format!("PDF 저장 실패: {e}"))
        })?;

    renderer.evict_document(&options.output_path);
    if std::fs::rename(&tmp_path, &options.output_path).is_err() {
        // On Windows, rename fails if target already exists; remove then rename.
        if options.output_path.exists() {
            let _ = std::fs::remove_file(&options.output_path);
        }
        std::fs::rename(&tmp_path, &options.output_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            SuperPdfError::Pdf(format!("PDF 저장 파일 교체 실패: {e}"))
        })?;
    }

    let file_size_bytes = std::fs::metadata(&options.output_path)
        .map(|m| m.len())
        .unwrap_or(0);

    Ok(ExportReport {
        output_path: options.output_path.clone(),
        page_count: export_pages.len(),
        file_size_bytes,
        sanitized_pages,
        metadata_stripped: options.strip_metadata,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

/// Renders a single `PageNode` with ALL visual edit layers composited in exact order
/// (`VisualMosaic`, `TrueRedaction`, `Highlight`, `RectOutline`, `EvidenceStamp`, `ImageStamp`,
/// `Stamp`, `TextInsert`, `StickyNote`), optionally cropped to `crop` in normalized `[0..1]` coords.
/// Used for system clipboard copy (`Ctrl+C`), selection-tool area copy, and PNG export.
pub fn render_composited_page_rgb(
    page_node: &PageNode,
    src_pdf_path: &Path,
    target_width: u32,
    crop: Option<NormalizedRect>,
    renderer: &PdfRenderer,
    stamps_dir: Option<&Path>,
) -> Result<(Vec<u8>, u32, u32)> {
    let base_w = target_width.clamp(120, 3800);
    // Boost full-page render resolution when cropping a small region so the cropped snippet stays crisp!
    let effective_w = match crop {
        Some(rect) => ((base_w as f32 / rect.w_pct.clamp(0.18, 1.0)).round() as u32)
            .clamp(base_w, 3800),
        None => base_w,
    };

    let has_vector_overlay = page_node.layers.iter().any(|l| l.is_vector_overlay());

    let rgba = if !has_vector_overlay {
        // Fast pure-RAM path: PDFium base render -> apply VisualMosaic/TrueRedaction/Highlight/RectOutline directly!
        let (mut img, eff_w_pt, _) = renderer.render_page_rgba(
            src_pdf_path,
            page_node.source_page_index,
            page_node.rotation,
            effective_w,
        )?;
        if !page_node.layers.is_empty() {
            apply_pixel_layers_to_rgba(&mut img, &page_node.layers, eff_w_pt);
        }
        img
    } else {
        // Full WYSIWYG vector + pixel compositing path (in-memory PDF -> PDFium, zero temp files on disk!)
        let last_sanitize_idx = page_node
            .layers
            .iter()
            .rposition(|l| l.requires_pixel_sanitization());

        match last_sanitize_idx {
            None => {
                // Only vector overlays + highlights/outlines (no mosaic/redaction)
                let src_doc = Document::load(src_pdf_path).map_err(|e| {
                    SuperPdfError::Pdf(format!("소스 PDF 로드 실패: {e}"))
                })?;
                let mut single = extract_single_page_doc(&src_doc, page_node.source_page_index)?;
                apply_page_rotation(&mut single, page_node.rotation)?;
                apply_vector_overlays(&mut single, page_node, None, stamps_dir, false)?;
                let mut pdf_bytes = Vec::new();
                single
                    .save_to(&mut pdf_bytes)
                    .map_err(|e| SuperPdfError::Pdf(format!("합성 PDF 생성 실패: {e}")))?;
                let (img, _, _) = renderer.render_pdf_bytes_rgba(pdf_bytes, 0, 0, effective_w)?;
                img
            }
            Some(cut) => {
                let pre_layers = &page_node.layers[..=cut];
                let post_layers = &page_node.layers[cut + 1..];
                let has_pre_vector = pre_layers.iter().any(|l| l.is_vector_overlay());

                let (mut img, eff_w_pt, eff_h_pt) = if has_pre_vector {
                    let src_doc = Document::load(src_pdf_path).map_err(|e| {
                        SuperPdfError::Pdf(format!("소스 PDF 로드 실패: {e}"))
                    })?;
                    let mut pre_doc =
                        extract_single_page_doc(&src_doc, page_node.source_page_index)?;
                    apply_page_rotation(&mut pre_doc, page_node.rotation)?;
                    let mut pre_node: PageNode = (*page_node).clone();
                    pre_node.layers = pre_layers
                        .iter()
                        .filter(|l| l.is_vector_overlay())
                        .cloned()
                        .collect();
                    apply_vector_overlays(&mut pre_doc, &pre_node, None, stamps_dir, true)?;
                    let mut pre_bytes = Vec::new();
                    pre_doc
                        .save_to(&mut pre_bytes)
                        .map_err(|e| SuperPdfError::Pdf(format!("사전 합성 PDF 생성 실패: {e}")))?;
                    renderer.render_pdf_bytes_rgba(pre_bytes, 0, 0, effective_w)?
                } else {
                    renderer.render_page_rgba(
                        src_pdf_path,
                        page_node.source_page_index,
                        page_node.rotation,
                        effective_w,
                    )?
                };

                apply_pixel_layers_to_rgba(&mut img, pre_layers, eff_w_pt);

                let has_post_vector = post_layers.iter().any(|l| l.is_vector_overlay());
                if has_post_vector {
                    let (px_w, px_h) = img.dimensions();
                    let pre_rgb = flatten_rgba_to_rgb(&img);
                    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
                    enc.write_all(&pre_rgb)?;
                    let comp_rgb = enc.finish()?;
                    let base_pdf = build_rgb_flate_pdf_exact(
                        &comp_rgb, px_w, px_h, eff_w_pt, eff_h_pt, 0.0, 0.0, eff_w_pt, eff_h_pt,
                    );
                    let mut post_doc = Document::load_mem(&base_pdf).map_err(|e| {
                        SuperPdfError::Pdf(format!("후속 합성 PDF 조립 실패: {e}"))
                    })?;
                    let mut post_node: PageNode = (*page_node).clone();
                    post_node.layers = post_layers.to_vec();
                    apply_vector_overlays(&mut post_doc, &post_node, None, stamps_dir, false)?;
                    let mut post_bytes = Vec::new();
                    post_doc
                        .save_to(&mut post_bytes)
                        .map_err(|e| SuperPdfError::Pdf(format!("최종 합성 PDF 생성 실패: {e}")))?;
                    let (final_img, _, _) =
                        renderer.render_pdf_bytes_rgba(post_bytes, 0, 0, effective_w)?;
                    final_img
                } else {
                    if !post_layers.is_empty() {
                        apply_pixel_layers_to_rgba(&mut img, post_layers, eff_w_pt);
                    }
                    img
                }
            }
        }
    };

    let (w, h) = rgba.dimensions();
    let rgb = flatten_rgba_to_rgb(&rgba);
    if let Some(rect) = crop {
        Ok(crop_rgb_image(&rgb, w, h, rect))
    } else {
        Ok((rgb, w, h))
    }
}

/// Renders a single `PageNode` with all edit layers composited into PNG bytes.
pub fn render_composited_page_png(
    page_node: &PageNode,
    src_pdf_path: &Path,
    target_width: u32,
    crop: Option<NormalizedRect>,
    renderer: &PdfRenderer,
    stamps_dir: Option<&Path>,
) -> Result<(Vec<u8>, u32, u32)> {
    let (rgb, w, h) = render_composited_page_rgb(
        page_node,
        src_pdf_path,
        target_width,
        crop,
        renderer,
        stamps_dir,
    )?;
    let png = encode_rgb_to_png(&rgb, w, h)?;
    Ok((png, w, h))
}

/// Extracts all selectable text of a document tab via PDFium (with fallback to `lopdf::extract_text`).
pub fn extract_tab_text(
    tab: &DocumentTab,
    sources: &HashMap<String, SourceDocument>,
    renderer: &PdfRenderer,
) -> Result<String> {
    let mut out = String::new();
    for (idx, p) in tab.pages.iter().enumerate() {
        let Some(src) = sources.get(&p.source_id) else {
            continue;
        };
        out.push_str(&format!("=== Page {} ({}) ===\n", idx + 1, p.source_name));
        if renderer.is_available() {
            if let Ok(extracted) = renderer.extract_page_text_boxes(&src.pdf_backing_path, p.source_page_index) {
                out.push_str(extracted.full_text.trim());
                out.push_str("\n\n");
                continue;
            }
        }
        if let Ok(doc) = Document::load(&src.pdf_backing_path) {
            if let Ok(txt) = doc.extract_text(&[p.source_page_index + 1]) {
                out.push_str(txt.trim());
                out.push_str("\n\n");
            }
        }
    }
    Ok(out)
}

/// Extracts a single 0-based page from `src_doc` as a standalone self-contained `lopdf::Document`.
fn extract_single_page_doc(src_doc: &Document, page_index: u32) -> Result<Document> {
    let total = src_doc.get_pages().len() as u32;
    if page_index >= total {
        return Err(SuperPdfError::Pdf(format!(
            "페이지 인덱스 범위 초과 ({page_index} / {total})"
        )));
    }
    let mut cloned = src_doc.clone();
    let pages_to_delete: Vec<u32> = (1..=total).filter(|&p| p != page_index + 1).collect();
    if !pages_to_delete.is_empty() {
        cloned.delete_pages(&pages_to_delete);
        cloned.prune_objects();
    }
    Ok(cloned)
}

fn apply_page_rotation(doc: &mut Document, delta_deg: u16) -> Result<()> {
    let delta = (delta_deg % 360) as i64;
    if delta == 0 {
        return Ok(());
    }
    let pages = doc.get_pages();
    if let Some((_, &page_id)) = pages.iter().next() {
        if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(page_id) {
            let cur = dict
                .get(b"Rotate")
                .ok()
                .and_then(|o| o.as_i64().ok())
                .unwrap_or(0);
            dict.set("Rotate", Object::Integer((cur + delta) % 360));
        }
    }
    Ok(())
}

/// Stamps self-contained vector overlay (EvidenceStamp with upright digits, CorporateFooter,
/// translucent Highlight, RectOutline, TextInsert, StickyNote) onto the PDF page via Form XObject.
fn apply_vector_overlays(
    doc: &mut Document,
    page_node: &PageNode,
    footer: Option<&CorporateFooter>,
    stamps_dir: Option<&Path>,
    skip_already_burned: bool,
) -> Result<()> {
    let Some((_, &page_id)) = doc.get_pages().iter().next() else {
        return Ok(());
    };
    let (pw, ph) = read_page_dimensions(doc, page_id);
    if let Some(ov_bytes) =
        build_overlay_pdf_bytes(pw, ph, page_node, footer, stamps_dir, skip_already_burned)?
    {
        stamp_overlay_pdf_onto_single_page(doc, &ov_bytes, pw, ph)?;
    }
    Ok(())
}

/// Standard `lopdf` lossless multi-document merger with clean object ID remapping.
fn merge_single_page_documents(documents: Vec<Document>) -> Result<Document> {
    if documents.len() == 1 {
        return Ok(documents.into_iter().next().unwrap());
    }

    let mut max_id = 1u32;
    let mut documents_pages: BTreeMap<ObjectId, Object> = BTreeMap::new();
    let mut documents_objects: BTreeMap<ObjectId, Object> = BTreeMap::new();
    let mut document = Document::with_version("1.5");
    let mut ordered_page_ids: Vec<ObjectId> = Vec::new();

    for mut doc in documents {
        doc.renumber_objects_with(max_id);
        max_id = doc.max_id + 1;

        for (_, object_id) in doc.get_pages() {
            if let Ok(obj) = doc.get_object(object_id) {
                documents_pages.insert(object_id, obj.to_owned());
                ordered_page_ids.push(object_id);
            }
        }
        documents_objects.extend(doc.objects);
    }

    let mut catalog_object: Option<(ObjectId, Object)> = None;
    let mut pages_object: Option<(ObjectId, Object)> = None;

    for (object_id, object) in documents_objects.iter() {
        match object.type_name().unwrap_or(b"") {
            b"Catalog" => {
                if catalog_object.is_none() {
                    catalog_object = Some((*object_id, object.clone()));
                }
            }
            b"Pages" => {
                if let Ok(dictionary) = object.as_dict() {
                    let mut dictionary = dictionary.clone();
                    if let Some((_, ref old_obj)) = pages_object {
                        if let Ok(old_dict) = old_obj.as_dict() {
                            dictionary.extend(old_dict);
                        }
                    }
                    pages_object = Some((
                        pages_object.as_ref().map(|(id, _)| *id).unwrap_or(*object_id),
                        Object::Dictionary(dictionary),
                    ));
                }
            }
            b"Page" | b"Outlines" | b"Outline" => {}
            _ => {
                document.objects.insert(*object_id, object.clone());
            }
        }
    }

    let (pages_id, pages_obj) = pages_object
        .ok_or_else(|| SuperPdfError::Pdf("병합 대상에 Pages 루트가 없습니다.".into()))?;
    let (catalog_id, catalog_obj) = catalog_object
        .ok_or_else(|| SuperPdfError::Pdf("병합 대상에 Catalog 루트가 없습니다.".into()))?;

    for &page_id in &ordered_page_ids {
        if let Some(Object::Dictionary(mut dict)) = documents_pages.get(&page_id).cloned() {
            dict.set("Parent", pages_id);
            document.objects.insert(page_id, Object::Dictionary(dict));
        }
    }

    if let Object::Dictionary(mut pages_dict) = pages_obj {
        pages_dict.set("Count", ordered_page_ids.len() as u32);
        pages_dict.set(
            "Kids",
            ordered_page_ids
                .iter()
                .map(|id| Object::Reference(*id))
                .collect::<Vec<_>>(),
        );
        document.objects.insert(pages_id, Object::Dictionary(pages_dict));
    }

    if let Object::Dictionary(mut cat_dict) = catalog_obj {
        cat_dict.set("Pages", pages_id);
        cat_dict.remove(b"Outlines");
        document.objects.insert(catalog_id, Object::Dictionary(cat_dict));
    }

    document.trailer.set("Root", catalog_id);
    document.max_id = document.objects.len() as u32;
    document.renumber_objects();
    let _ = Bookmark::new(String::new(), [0.0, 0.0, 0.0], 0, (0, 0));
    Ok(document)
}

fn strip_pdf_metadata(doc: &mut Document) {
    if let Ok(info_id) = doc.trailer.get(b"Info").and_then(|o| o.as_reference()) {
        doc.objects.remove(&info_id);
    }
    doc.trailer.remove(b"Info");
    if let Ok(root_id) = doc.trailer.get(b"Root").and_then(|o| o.as_reference()) {
        let meta_ref = doc
            .get_object(root_id)
            .ok()
            .and_then(|o| o.as_dict().ok())
            .and_then(|d| d.get(b"Metadata").ok())
            .and_then(|m| m.as_reference().ok());
        if let Some(mid) = meta_ref {
            doc.objects.remove(&mid);
        }
        if let Ok(Object::Dictionary(cat)) = doc.get_object_mut(root_id) {
            cat.remove(b"Metadata");
        }
    }
}
