use crate::convert::doc_export::atomic_write_via_temp;
use crate::convert::image_conv::build_rgb_flate_pdf_exact;
use crate::error::{file_label, Result, SuperPdfError};
use crate::model::{
    CompressionPreset, CorporateFooter, DocumentTab, EditLayer, ExportOptions, ExportReport,
    NormalizedRect, PageNode, PageRole, SourceDocument,
};
use crate::overlay_pdf::{build_overlay_pdf_bytes, stamp_overlay_pdf_onto_page};
use crate::render::{
    apply_pixel_layers_to_rgba, crop_rgb_image, encode_rgb_to_png, flatten_rgba_to_rgb, CharBox,
    PdfRenderer,
};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

const A4_W: f32 = 595.28;
const A4_H: f32 = 841.89;

/// Fast pure-Rust PDF inspection via `lopdf`: returns `(page_count, Vec<(width_pt, height_pt)>)`.
pub fn inspect_pdf(path: &Path) -> Result<(u32, Vec<(f32, f32)>)> {
    let doc = Document::load(path)
        .map_err(|e| SuperPdfError::Pdf(format!("PDF를 열 수 없습니다 ({}): {e}", path.display())))?;
    let dims: Vec<_> = doc
        .page_iter()
        .map(|page| {
            let ([_, _, w, h], turned) = shown_part(&doc, page);
            if turned % 180 == 90 {
                (h, w)
            } else {
                (w, h)
            }
        })
        .collect();
    Ok((dims.len() as u32, dims))
}

/// What a page or, if it says nothing, the page tree above it says.
fn inherited<'a>(doc: &'a Document, page: ObjectId, key: &[u8]) -> Option<&'a Object> {
    let mut node = doc.get_dictionary(page).ok()?;
    for _ in 0..64 {
        if let Ok(value) = node.get(key) {
            return Some(value);
        }
        node = doc
            .get_dictionary(node.get(b"Parent").and_then(Object::as_reference).ok()?)
            .ok()?;
    }
    None
}

/// The part of the sheet that a page shows (left, bottom, width, height) and how far the page is turned clockwise,
/// both as PDFium has them on screen.
fn shown_part(doc: &Document, page: ObjectId) -> ([f32; 4], i64) {
    let value = |object| doc.dereference(object).ok().map(|(_, value)| value);
    let edges = |key: &[u8]| {
        let edges = value(inherited(doc, page, key)?)?.as_array().ok()?;
        let edges: Vec<f32> = edges
            .iter()
            .filter_map(|e| value(e)?.as_float().ok())
            .collect();
        let [x0, y0, x1, y1] = *edges.first_chunk()?;
        (x0 != x1 && y0 != y1).then(|| [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
    };
    let sheet = edges(b"MediaBox").unwrap_or([0.0, 0.0, 612.0, 792.0]);
    let part = edges(b"CropBox")
        .map(|p| {
            [
                p[0].max(sheet[0]),
                p[1].max(sheet[1]),
                p[2].min(sheet[2]),
                p[3].min(sheet[3]),
            ]
        })
        .filter(|p| p[0] < p[2] && p[1] < p[3])
        .unwrap_or(sheet);
    let turned = inherited(doc, page, b"Rotate")
        .and_then(|r| value(r)?.as_i64().ok())
        .unwrap_or(0);
    (
        [part[0], part[1], part[2] - part[0], part[3] - part[1]],
        (turned / 90 * 90).rem_euclid(360),
    )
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

/// The numbers that objects of a document have in a new one. None: must not get in.
type Numbers = HashMap<ObjectId, Option<ObjectId>>;

/// A document to take pages from.
pub(crate) struct Source {
    pub(crate) doc: Document,
    pub(crate) pages: Vec<ObjectId>,
    strip_metadata: bool,
}

impl Source {
    pub(crate) fn new(doc: Document) -> Self {
        let pages = doc.page_iter().collect();
        Self {
            doc,
            pages,
            strip_metadata: false,
        }
    }

    /// `lopdf` alone gives up on a damaged index that PDFium rebuilds, does not find the pages of every document, and
    /// leaves those of a document that may be read but not changed encrypted: they would come out blank.
    fn open(path: &Path, renderer: &PdfRenderer) -> Result<Self> {
        let shown = renderer.page_count(path).ok();
        let source = Document::load(path).ok().map(Self::new).filter(|source| {
            !source.doc.trailer.has(b"Encrypt")
                && shown.is_none_or(|pages| pages == source.pages.len())
                && source.is_complete()
        });
        if let Some(source) = source {
            return Ok(source);
        }
        let copy = Document::load_mem(&renderer.clean_copy(path)?).map_err(|e| {
            SuperPdfError::Pdf(format!("소스 PDF 로드 실패 ({}): {e}", file_label(path)))
        })?;
        Ok(Self::new(copy))
    }

    /// Was everything read that something refers to? Of a drawing whose length is given wrongly `lopdf` only keeps the
    /// dictionary.
    fn is_complete(&self) -> bool {
        let mut open: Vec<&Object> = self.doc.objects.values().collect();
        while let Some(object) = open.pop() {
            match object {
                Object::Array(items) => open.extend(items),
                Object::Dictionary(dict) if dict.has(b"Length") => return false,
                Object::Dictionary(dict) => open.extend(dict.iter().map(|(_, value)| value)),
                Object::Stream(stream) if !stream.dict.has(b"Length") => return false,
                Object::Stream(stream) => open.extend(stream.dict.iter().map(|(_, value)| value)),
                Object::Reference(id) if !self.doc.objects.contains_key(id) => {
                    use lopdf::xref::XrefEntry::{Compressed, Normal};
                    let entry = self.doc.reference_table.get(id.0);
                    if matches!(entry, Some(Normal { .. } | Compressed { .. })) {
                        return false;
                    }
                }
                _ => {}
            }
        }
        true
    }

    /// Notes and form fields that are only on pages other than these. Taken pages refer to them too.
    fn left_out(&self, taken: &HashSet<u32>) -> Numbers {
        let notes = |page: &ObjectId| {
            let page = self.doc.get_dictionary(*page);
            page.map_or(Vec::new(), |page| listed(&self.doc, page, b"Annots"))
        };
        let (mut gone, mut kept) = (Numbers::new(), HashSet::new());
        for (n, page) in self.pages.iter().enumerate() {
            if taken.contains(&(n as u32)) {
                kept.extend(notes(page));
            } else {
                gone.extend(notes(page).into_iter().map(|note| (note, None)));
            }
        }
        gone.retain(|note, _| !kept.contains(note));
        let form = self
            .doc
            .catalog()
            .and_then(|c| c.get_deref(b"AcroForm", &self.doc)?.as_dict());
        for field in form.map_or(Vec::new(), |form| listed(&self.doc, form, b"Fields")) {
            field_is_gone(&self.doc, field, &mut gone, 0);
        }
        gone
    }
}

/// The objects that a list in a dictionary names.
fn listed(doc: &Document, owner: &Dictionary, key: &[u8]) -> Vec<ObjectId> {
    let list = owner.get_deref(key, doc).and_then(Object::as_array);
    list.map_or(Vec::new(), |l| {
        l.iter().filter_map(|o| o.as_reference().ok()).collect()
    })
}

/// Is no part of a form field on a page any more? What was typed may be kept above the part that is on the page.
fn field_is_gone(doc: &Document, field: ObjectId, gone: &mut Numbers, depth: u8) -> bool {
    let parts = doc
        .get_dictionary(field)
        .map_or(Vec::new(), |f| listed(doc, f, b"Kids"));
    let mut is_gone = gone.contains_key(&field) || !parts.is_empty();
    for part in parts {
        is_gone &= depth < 32 && field_is_gone(doc, part, gone, depth + 1);
    }
    if is_gone {
        gone.insert(field, None);
    }
    is_gone
}

/// Copies `object` with everything it refers to. What has a number is there already; other pages only get a number,
/// since `take_page` brings them or nobody does.
pub(crate) fn copy_into(
    out: &mut Document,
    from: &Source,
    numbers: &mut Numbers,
    mut object: Object,
) -> Object {
    fn renumber(o: &mut Object, strip: bool, number: &mut dyn FnMut(ObjectId) -> Option<ObjectId>) {
        match o {
            Object::Array(items) => items.retain_mut(|item| {
                let was_there = !item.is_null();
                renumber(item, strip, number);
                !was_there || !item.is_null()
            }),
            Object::Dictionary(dict) | Object::Stream(Stream { dict, .. }) => {
                if strip {
                    dict.remove(b"Metadata");
                    dict.remove(b"PieceInfo");
                }
                dict.iter_mut()
                    .for_each(|(_, value)| renumber(value, strip, number));
            }
            Object::Reference(id) => *o = number(*id).map_or(Object::Null, Object::Reference),
            _ => {}
        }
    }
    let Document {
        objects, max_id, ..
    } = out;
    let mut open = Vec::new();
    let mut place = |object: &mut Object, open: &mut Vec<(ObjectId, ObjectId)>| {
        renumber(object, from.strip_metadata, &mut |old| {
            *numbers.entry(old).or_insert_with(|| {
                *max_id += 1;
                open.push((old, (*max_id, 0)));
                Some((*max_id, 0))
            })
        });
    };
    place(&mut object, &mut open);
    while let Some((old, new)) = open.pop() {
        let copy = from
            .doc
            .objects
            .get(&old)
            .filter(|o| !matches!(o.type_name(), Ok(b"Page")));
        let mut copy = copy.cloned().unwrap_or(Object::Null);
        if let Object::Stream(stream) = &mut copy {
            if from.strip_metadata && matches!(stream.filters().as_deref(), Ok([b"DCTDecode"])) {
                if let Some(photo) = without_photo_data(&stream.content) {
                    stream.set_content(photo);
                }
            }
        }
        place(&mut copy, &mut open);
        objects.insert(new, copy);
    }
    object
}

/// A JPEG without what it says about the photo: the place, the time, the camera, and what phones add after the end
/// (a film, further pictures). None if it is not understood.
fn without_photo_data(jpeg: &[u8]) -> Option<Vec<u8>> {
    let mut rest = jpeg.strip_prefix(b"\xFF\xD8")?;
    let mut out = b"\xFF\xD8".to_vec();
    while !rest.is_empty() && !rest.starts_with(b"\xFF\xD9") {
        let [0xFF, kind, high, low] = *rest.first_chunk()? else {
            return None;
        };
        let mut size = 2 + u16::from_be_bytes([high, low]) as usize;
        if kind == 0xDA {
            // The picture itself comes next, up to the next marker
            let is_marker = |w: &[u8]| w[0] == 0xFF && !matches!(w[1], 0 | 0xD0..=0xD7 | 0xFF);
            let picture = rest.get(size..)?;
            size += picture
                .windows(2)
                .position(is_marker)
                .unwrap_or(picture.len());
        }
        let (part, after) = rest.split_at_checked(size)?;
        // Exif and XMP, Photoshop, comment
        if !matches!(kind, 0xE1 | 0xED | 0xFE) {
            out.extend(part);
        }
        rest = after;
    }
    out.extend(b"\xFF\xD9");
    Some(out)
}

/// Where the page tree of a new document is.
const PAGE_TREE: ObjectId = (1, 0);

fn new_pdf() -> Document {
    let mut out = Document::with_version("1.5");
    out.max_id = PAGE_TREE.0;
    out
}

/// Takes a page over, turned by `rotation`, with what the page tree says about it written on the page itself.
fn take_page(
    out: &mut Document,
    from: &Source,
    numbers: &mut Numbers,
    index: u32,
    rotation: u16,
) -> Result<ObjectId> {
    let old = *from.pages.get(index as usize).ok_or_else(|| {
        SuperPdfError::Pdf(format!(
            "페이지 인덱스 범위 초과 ({index} / {})",
            from.pages.len()
        ))
    })?;
    let mut page = from.doc.get_dictionary(old).cloned().unwrap_or_default();
    page.remove(b"Parent");
    for key in ["Resources", "MediaBox", "CropBox"] {
        if let Some(value) = inherited(&from.doc, old, key.as_bytes()) {
            page.set(key, value.clone());
        }
    }
    let (_, turned) = shown_part(&from.doc, old);
    page.set("Rotate", (turned + rotation as i64) % 360);
    let mut page = copy_into(out, from, numbers, page.into());
    if let Ok(page) = page.as_dict_mut() {
        page.set("Parent", PAGE_TREE);
    }
    let new = numbers
        .entry(old)
        .or_default()
        .get_or_insert_with(|| out.new_object_id());
    out.objects.insert(*new, page);
    Ok(*new)
}

/// The layers of several documents as those of one, so that what one of them hides stays hidden.
fn joined_layers(out: &mut Document, parts: &mut [(&Source, &mut Numbers)]) -> Option<Dictionary> {
    let mut lists: HashMap<&str, Vec<Object>> = HashMap::new();
    for (source, numbers) in parts {
        let doc = &source.doc;
        let layers = doc
            .catalog()
            .and_then(|c| c.get_deref(b"OCProperties", doc)?.as_dict());
        let Ok(layers) = layers else { continue };
        let state = layers.get_deref(b"D", doc).and_then(Object::as_dict);
        let mut state = state.cloned().unwrap_or_default();
        if matches!(
            state.get(b"BaseState").and_then(Object::as_name),
            Ok(b"OFF")
        ) {
            let shown = listed(doc, &state, b"ON");
            let mut hidden = listed(doc, layers, b"OCGs");
            hidden.retain(|layer| !shown.contains(layer));
            state.set(
                "OFF",
                hidden
                    .into_iter()
                    .map(Object::Reference)
                    .collect::<Vec<_>>(),
            );
        }
        state.set("OCGs", layers.get(b"OCGs").cloned().unwrap_or(Object::Null));
        for key in ["OCGs", "OFF", "Order", "AS", "RBGroups", "Locked"] {
            if let Ok(list) = state
                .get_deref(key.as_bytes(), doc)
                .and_then(Object::as_array)
            {
                let list = copy_into(out, source, numbers, list.clone().into());
                lists
                    .entry(key)
                    .or_default()
                    .extend(list.as_array().into_iter().flatten().cloned());
            }
        }
    }
    let all = lists.remove("OCGs")?;
    let mut state = Dictionary::new();
    lists
        .into_iter()
        .for_each(|(key, list)| state.set(key, list));
    Some(dictionary! {"OCGs" => all, "D" => state})
}

/// Completes a new document. The first of the `parts` it was made of also gives what belongs to no single page: form
/// fields, named places, attachments. What describes the pages as a whole (bookmarks, tags, page names) only stays if
/// they are all there and nothing else, and attachments only `with_files`.
/// shortcut: form fields of further documents can be seen but not filled in, merge them when someone needs that
fn finish(
    out: &mut Document,
    pages: &[ObjectId],
    mut parts: Vec<(&Source, &mut Numbers)>,
    whole: bool,
    with_files: bool,
) {
    let remove_in = |catalog: &mut Dictionary, doc: &Document, owner: &str, key: &[u8]| {
        if let Ok(owned) = catalog
            .get_deref(owner.as_bytes(), doc)
            .and_then(Object::as_dict)
        {
            let mut owned = owned.clone();
            owned.remove(key);
            catalog.set(owner, owned);
        }
    };
    let layers = (parts.len() > 1)
        .then(|| joined_layers(out, &mut parts))
        .flatten();
    let mut catalog = dictionary! {"Type" => "Catalog"};
    if let Some((source, numbers)) = parts.into_iter().next() {
        if let Ok(all) = source.doc.catalog() {
            catalog = all.clone();
        }
        catalog.remove(b"Pages");
        if !whole {
            for key in ["Outlines", "StructTreeRoot", "MarkInfo", "PageLabels"] {
                catalog.remove(key.as_bytes());
            }
            // Holds all that was typed once more
            remove_in(&mut catalog, &source.doc, "AcroForm", b"XFA");
        }
        if !with_files {
            catalog.remove(b"AF");
            catalog.remove(b"Collection");
            remove_in(&mut catalog, &source.doc, "Names", b"EmbeddedFiles");
        }
        if let Ok(copy) = copy_into(out, source, numbers, catalog.clone().into()).as_dict() {
            catalog = copy.clone();
        }
        if let Some(info) = source
            .doc
            .trailer
            .get(b"Info")
            .ok()
            .filter(|_| !source.strip_metadata)
        {
            let info = copy_into(out, source, numbers, info.clone());
            out.trailer.set("Info", info);
        }
    }
    if let Some(layers) = layers {
        catalog.set("OCProperties", layers);
    }
    catalog.set("Pages", PAGE_TREE);
    let root = out.add_object(catalog);
    out.trailer.set("Root", root);
    let kids: Vec<Object> = pages.iter().map(|page| (*page).into()).collect();
    let tree = dictionary! {"Type" => "Pages", "Count" => pages.len() as i64, "Kids" => kids};
    out.objects.insert(PAGE_TREE, tree.into());
}

/// One page with its marks as a document of its own, to be drawn from.
fn marked_page_pdf(
    source: &Source,
    page_node: &PageNode,
    stamps_dir: Option<&Path>,
    skip_already_burned: bool,
) -> Result<Vec<u8>> {
    let (mut out, mut numbers) = (new_pdf(), Numbers::new());
    let page = take_page(
        &mut out,
        source,
        &mut numbers,
        page_node.source_page_index,
        page_node.rotation,
    )?;
    apply_vector_overlays(
        &mut out,
        page,
        page_node,
        None,
        stamps_dir,
        skip_already_burned,
    )?;
    finish(
        &mut out,
        &[page],
        vec![(source, &mut numbers)],
        false,
        false,
    );
    let mut bytes = Vec::new();
    out.save_to(&mut bytes)
        .map_err(|e| SuperPdfError::Pdf(format!("합성 PDF 생성 실패: {e}")))?;
    Ok(bytes)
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

    let is_burned = |page: &PageNode| page.layers.iter().any(|l| l.requires_pixel_sanitization());
    if !renderer.is_available() && export_pages.iter().any(|page| is_burned(page)) {
        // What is covered would still be in the file
        return Err(SuperPdfError::RendererUnavailable(
            "가린 내용을 지울 수 없어 저장하지 않았습니다".into(),
        ));
    }
    // The pages that each document gives as they are
    let mut taken: HashMap<&str, HashSet<u32>> = HashMap::new();
    for page in &export_pages {
        let pages = taken.entry(&page.source_id).or_default();
        if !is_burned(page) {
            pages.insert(page.source_page_index);
        }
    }
    let mut sources_read: HashMap<&str, Source> = HashMap::new();
    // A page that is there twice is copied twice: its notes and form fields must not be on two pages
    let mut times_taken: HashMap<(&str, u32), usize> = HashMap::new();
    let mut numbers: HashMap<(&str, usize), Numbers> = HashMap::new();
    let mut out = new_pdf();
    let mut pages: Vec<ObjectId> = Vec::with_capacity(export_pages.len());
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
        let has_pre_vector = last_sanitize_idx.is_some_and(|cut| {
            page_node.layers[..=cut]
                .iter()
                .any(|l| l.is_vector_overlay())
        });
        if (last_sanitize_idx.is_none() || has_pre_vector) && !sources_read.contains_key(&*src.id) {
            let mut source = Source::open(&src.pdf_backing_path, renderer)?;
            source.strip_metadata = options.strip_metadata;
            sources_read.insert(&src.id, source);
        }

        if let Some(cut) = last_sanitize_idx {
            // TRUE REDACTION / VISUAL MOSAIC:
            // Permanently rasterize ONLY this page with mosaic/blackout burned into raw pixels -> zero text/image residue!
            // If any vector overlays (stamps/text/evidence) were placed BEFORE the last mosaic/redaction,
            // bake them onto the page first so the mosaic/redaction masks them as well.
            let pre_layers = &page_node.layers[..=cut];
            let post_layers = &page_node.layers[cut + 1..];

            let (rgb, px_w, px_h, eff_w_pt, eff_h_pt) = if has_pre_vector {
                let mut pre_node: PageNode = (*page_node).clone();
                pre_node.layers = pre_layers
                    .iter()
                    .filter(|l| l.is_vector_overlay())
                    .cloned()
                    .collect();
                let pre_bytes =
                    marked_page_pdf(&sources_read[&*src.id], &pre_node, stamps_dir, true)?;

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
            let sanitized_doc = Document::load_mem(&pdf_bytes)
                .map_err(|e| SuperPdfError::Pdf(format!("영구삭제 페이지 조립 실패: {e}")))?;
            let page = take_page(
                &mut out,
                &Source::new(sanitized_doc),
                &mut Numbers::new(),
                0,
                0,
            )?;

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
                &mut out,
                page,
                &post_node,
                options.corporate_footer.as_ref(),
                stamps_dir,
                !has_pre_vector,
            )?;
            pages.push(page);
            sanitized_pages += 1;
        } else {
            // 100% LOSSLESS VECTOR COPY from source PDF!
            let index = page_node.source_page_index;
            let times = times_taken.entry((&src.id, index)).or_default();
            let source = &sources_read[&*src.id];
            let numbers = numbers
                .entry((&src.id, *times))
                .or_insert_with(|| source.left_out(&taken[&*src.id]));
            *times += 1;
            let page = take_page(&mut out, source, numbers, index, page_node.rotation)?;
            apply_vector_overlays(
                &mut out,
                page,
                page_node,
                options.corporate_footer.as_ref(),
                stamps_dir,
                false,
            )?;
            pages.push(page);
        }
    }

    let mut parts: Vec<_> = numbers.iter_mut().collect();
    parts.sort_by_key(|((id, times), _)| {
        (
            export_pages
                .iter()
                .position(|p| p.source_id == *id && !is_burned(p)),
            *times,
        )
    });
    let parts: Vec<_> = parts
        .into_iter()
        .map(|((id, _), n)| (&sources_read[id], n))
        .collect();
    let whole = taken.len() == 1
        && parts
            .first()
            .is_some_and(|(s, _)| taken.values().all(|t| t.len() == s.pages.len()));
    // A file attached to the document may be the document itself, with what is covered here
    finish(&mut out, &pages, parts, whole, sanitized_pages == 0);

    if options.compression != CompressionPreset::Original {
        out.compress();
    }

    atomic_write_via_temp(&options.output_path, |tmp_path| {
        out.save(tmp_path)
            .map_err(|e| SuperPdfError::Pdf(format!("PDF 저장 실패: {e}")))?;
        // The file being replaced may be the one on screen
        renderer.evict_document(&options.output_path);
        Ok(())
    })?;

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
                let source = Source::open(src_pdf_path, renderer)?;
                let pdf_bytes = marked_page_pdf(&source, page_node, stamps_dir, false)?;
                let (img, _, _) = renderer.render_pdf_bytes_rgba(pdf_bytes, 0, 0, effective_w)?;
                img
            }
            Some(cut) => {
                let pre_layers = &page_node.layers[..=cut];
                let post_layers = &page_node.layers[cut + 1..];
                let has_pre_vector = pre_layers.iter().any(|l| l.is_vector_overlay());

                let (mut img, eff_w_pt, eff_h_pt) = if has_pre_vector {
                    let source = Source::open(src_pdf_path, renderer)?;
                    let mut pre_node: PageNode = (*page_node).clone();
                    pre_node.layers = pre_layers
                        .iter()
                        .filter(|l| l.is_vector_overlay())
                        .cloned()
                        .collect();
                    let pre_bytes = marked_page_pdf(&source, &pre_node, stamps_dir, true)?;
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
                    let base = Document::load_mem(&base_pdf)
                        .map_err(|e| SuperPdfError::Pdf(format!("후속 합성 PDF 조립 실패: {e}")))?;
                    let mut post_node: PageNode = (*page_node).clone();
                    post_node.layers = post_layers.to_vec();
                    (post_node.source_page_index, post_node.rotation) = (0, 0);
                    let post_bytes =
                        marked_page_pdf(&Source::new(base), &post_node, stamps_dir, false)?;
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
        out.push_str(readable_text(p, &src.pdf_backing_path, renderer).trim());
        out.push_str("\n\n");
    }
    Ok(out)
}

/// The text of a page without what its covers hide.
pub(crate) fn readable_text(page: &PageNode, pdf_path: &Path, renderer: &PdfRenderer) -> String {
    let covers: Vec<_> = page.layers.iter().filter_map(EditLayer::cover).collect();
    if let Ok(found) = renderer.extract_page_text_boxes(pdf_path, page.source_page_index) {
        let is_hidden = |letter: &CharBox| {
            let CharBox {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                ..
            } = *letter;
            let place = NormalizedRect {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
            }
            .turned(page.rotation);
            let (x, y) = (
                place.x_pct + place.w_pct / 2.0,
                place.y_pct + place.h_pct / 2.0,
            );
            covers.iter().any(|cover| {
                (0.0..=cover.w_pct).contains(&(x - cover.x_pct))
                    && (0.0..=cover.h_pct).contains(&(y - cover.y_pct))
            })
        };
        return found
            .chars
            .iter()
            .filter(|c| !is_hidden(c))
            .map(|c| c.ch)
            .collect();
    }
    if !covers.is_empty() {
        // Without PDFium nobody knows which letters are below them
        return String::new();
    }
    Document::load(pdf_path)
        .and_then(|doc| doc.extract_text(&[page.source_page_index + 1]))
        .unwrap_or_default()
}

/// Stamps self-contained vector overlay (EvidenceStamp with upright digits, CorporateFooter,
/// translucent Highlight, RectOutline, TextInsert, StickyNote) onto the PDF page via Form XObject.
fn apply_vector_overlays(
    doc: &mut Document,
    page: ObjectId,
    page_node: &PageNode,
    footer: Option<&CorporateFooter>,
    stamps_dir: Option<&Path>,
    skip_already_burned: bool,
) -> Result<()> {
    // Marks are placed on the page as it is seen, which `place` brings back onto the sheet
    let ([x, y, w, h], turned) = shown_part(doc, page);
    let (size, place) = match turned {
        90 => ((h, w), [0.0, 1.0, -1.0, 0.0, x + w, y]),
        180 => ((w, h), [-1.0, 0.0, 0.0, -1.0, x + w, y + h]),
        270 => ((h, w), [0.0, -1.0, 1.0, 0.0, x, y + h]),
        _ => ((w, h), [1.0, 0.0, 0.0, 1.0, x, y]),
    };
    if let Some(overlay) = build_overlay_pdf_bytes(
        size.0,
        size.1,
        page_node,
        footer,
        stamps_dir,
        skip_already_burned,
    )? {
        stamp_overlay_pdf_onto_page(doc, page, &overlay, size, place)?;
    }
    Ok(())
}
