use crate::error::{Result, SuperPdfError};
use crate::model::{EditLayer, NormalizedRect};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, ImageEncoder, Rgba, RgbaImage};
use lru::LruCache;
use parking_lot::Mutex;
use pdfium_render::prelude::*;
use std::fs::OpenOptions;
use std::io::{BufReader, Cursor};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

const MAX_OPEN_DOCS: usize = 8;
const MAX_BMP_CACHE_ENTRIES: usize = 80;
const MAX_BMP_CACHE_BYTES: usize = 64 * 1024 * 1024; // 64 MB budget (lean RAM while keeping smooth 400% zoom)
const MAX_PNG_CACHE_ENTRIES: usize = 16;
const MAX_RENDER_WIDTH_PX: u32 = 4096;

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct RenderCacheKey {
    pdf_path: PathBuf,
    page_index: u32,
    rotation: u16,
    target_width: u32,
}

#[derive(Debug, Clone)]
pub struct RenderedBmp {
    pub width: u32,
    pub height: u32,
    /// Complete 24-bit top-down BGR BMP file (54-byte BITMAPFILEHEADER + BITMAPINFOHEADER + 4-byte aligned BGR rows).
    /// Bytes `&bytes[54..]` can be passed directly to Win32 `StretchDIBits` with `biHeight = -(height as i32)`.
    pub bytes: Arc<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct CharBox {
    pub ch: char,
    /// Normalized 0.0..1.0 coordinates with origin at top-left
    pub x_pct: f32,
    pub y_pct: f32,
    pub w_pct: f32,
    pub h_pct: f32,
}

#[derive(Debug, Clone)]
pub struct ExtractedPageText {
    pub full_text: String,
    pub chars: Vec<CharBox>,
}

struct CachedDoc {
    doc: PdfDocument<'static>,
    file_len: u64,
    mtime_ns: u128,
}

struct PdfiumEngine {
    dll_path: PathBuf,
    pdfium: &'static Pdfium,
    open_docs: LruCache<PathBuf, CachedDoc>,
}

// SAFETY: All access to `Pdfium` and `PdfDocument<'static>` is strictly serialized through `GLOBAL_PDFIUM`'s Mutex.
unsafe impl Send for PdfiumEngine {}

static GLOBAL_PDFIUM: OnceLock<Mutex<Option<PdfiumEngine>>> = OnceLock::new();

fn global_engine_lock() -> &'static Mutex<Option<PdfiumEngine>> {
    GLOBAL_PDFIUM.get_or_init(|| Mutex::new(None))
}

struct BmpTileCache {
    lru: LruCache<RenderCacheKey, RenderedBmp>,
    total_bytes: usize,
    max_bytes: usize,
}

impl BmpTileCache {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            lru: LruCache::new(NonZeroUsize::new(max_entries.max(1)).unwrap()),
            total_bytes: 0,
            max_bytes,
        }
    }

    fn get(&mut self, key: &RenderCacheKey) -> Option<RenderedBmp> {
        self.lru.get(key).cloned()
    }

    fn put(&mut self, key: RenderCacheKey, val: RenderedBmp) {
        let entry_size = val.bytes.len();
        if let Some(old) = self.lru.put(key, val) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes.len());
        }
        self.total_bytes = self.total_bytes.saturating_add(entry_size);
        while self.total_bytes > self.max_bytes && self.lru.len() > 1 {
            if let Some((_, evicted)) = self.lru.pop_lru() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes.len());
            } else {
                break;
            }
        }
    }

    fn remove_path(&mut self, target: &Path) {
        let keys: Vec<RenderCacheKey> = self
            .lru
            .iter()
            .filter(|(k, _)| paths_match(&k.pdf_path, target))
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            if let Some(v) = self.lru.pop(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(v.bytes.len());
            }
        }
    }

    fn clear(&mut self) {
        self.lru.clear();
        self.total_bytes = 0;
    }

    fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

/// Thread-safe PDFium wrapper with:
/// - Process-wide singleton `pdfium.dll` binding (zero duplicate DLL init, optional lazy init for `--tray` boot)
/// - Persistent LRU cache of open `PdfDocument<'static>` handles (zero re-parse across pages/thumbnails/bookmarks)
/// - Zero-copy 24-bit top-down BGR BMP rendering (~0.15ms encode vs ~100ms PNG) + byte-budgeted LRU tile cache
/// - Fast PNG encoding for export/clipboard
pub struct PdfRenderer {
    dll_path: Option<PathBuf>,
    search_dirs: Vec<PathBuf>,
    bmp_cache: Mutex<BmpTileCache>,
    png_cache: Mutex<LruCache<RenderCacheKey, Vec<u8>>>,
}

unsafe impl Send for PdfRenderer {}
unsafe impl Sync for PdfRenderer {}

impl PdfRenderer {
    pub fn new(extra_search_dirs: &[PathBuf]) -> Self {
        let renderer = Self::new_lazy(extra_search_dirs);
        renderer.ensure_engine_loaded();
        renderer
    }

    /// Creates a `PdfRenderer` without loading `pdfium.dll` into memory yet.
    /// Ideal for `--tray` boot startup: saves ~16-30 MB RAM until the user opens a document.
    pub fn new_lazy(extra_search_dirs: &[PathBuf]) -> Self {
        let already_loaded = global_engine_lock()
            .lock()
            .as_ref()
            .map(|e| e.dll_path.clone());
        let dll_path = already_loaded.or_else(|| locate_pdfium_library(extra_search_dirs));

        Self {
            dll_path,
            search_dirs: extra_search_dirs.to_vec(),
            bmp_cache: Mutex::new(BmpTileCache::new(MAX_BMP_CACHE_ENTRIES, MAX_BMP_CACHE_BYTES)),
            png_cache: Mutex::new(LruCache::new(NonZeroUsize::new(MAX_PNG_CACHE_ENTRIES).unwrap())),
        }
    }

    fn ensure_engine_loaded(&self) {
        let mut guard = global_engine_lock().lock();
        if guard.is_some() {
            return;
        }
        let candidate = self
            .dll_path
            .clone()
            .or_else(|| locate_pdfium_library(&self.search_dirs));
        if let Some(path) = candidate {
            if let Ok(bindings) = Pdfium::bind_to_library(&path) {
                let pdfium: &'static Pdfium = Box::leak(Box::new(Pdfium::new(bindings)));
                *guard = Some(PdfiumEngine {
                    dll_path: path,
                    pdfium,
                    open_docs: LruCache::new(NonZeroUsize::new(MAX_OPEN_DOCS).unwrap()),
                });
            }
        }
    }

    pub fn is_available(&self) -> bool {
        global_engine_lock().lock().is_some() || self.dll_path.is_some()
    }

    pub fn dll_path(&self) -> Option<&Path> {
        self.dll_path.as_deref()
    }

    /// Current BMP tile cache size in bytes (useful for diagnostics & memory tests).
    pub fn cached_bmp_bytes(&self) -> usize {
        self.bmp_cache.lock().total_bytes()
    }

    /// Purges all rendered BMP/PNG tiles AND closes all cached PDFium document handles
    /// to reclaim maximum memory (e.g. when minimized to system tray or idle).
    pub fn clear_caches(&self) {
        self.bmp_cache.lock().clear();
        self.png_cache.lock().clear();
        let mut guard = global_engine_lock().lock();
        if let Some(engine) = guard.as_mut() {
            engine.open_docs.clear();
        }
    }

    /// Releases any cached PDFium document handle and rendered tiles for `pdf_path`.
    /// Call before overwriting or after closing a document so Windows file handles are freed immediately.
    pub fn evict_document(&self, pdf_path: &Path) {
        {
            let mut guard = global_engine_lock().lock();
            if let Some(engine) = guard.as_mut() {
                let keys: Vec<PathBuf> = engine
                    .open_docs
                    .iter()
                    .filter(|(p, _)| paths_match(p, pdf_path))
                    .map(|(p, _)| p.clone())
                    .collect();
                for k in keys {
                    engine.open_docs.pop(&k);
                }
            }
        }
        self.bmp_cache.lock().remove_path(pdf_path);
        {
            let mut png = self.png_cache.lock();
            let keys: Vec<RenderCacheKey> = png
                .iter()
                .filter(|(k, _)| paths_match(&k.pdf_path, pdf_path))
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                png.pop(&k);
            }
        }
    }

    /// Ultra-fast PDF metadata inspection via PDFium (`FPDF_GetPageCount` + `FPDF_GetPageSizeByIndexF`),
    /// without parsing page content streams, while warming the persistent `open_docs` cache!
    pub fn inspect_pdf(&self, pdf_path: &Path) -> Result<(u32, Vec<(f32, f32)>)> {
        self.with_doc(pdf_path, |doc| {
            let pages = doc.pages();
            let count = pages.len() as u32;
            let mut dims = Vec::with_capacity(count as usize);
            for i in 0..pages.len() {
                match pages.page_size(i) {
                    Ok(rect) => {
                        let w = rect.width().value;
                        let h = rect.height().value;
                        if w > 1.0 && h > 1.0 {
                            dims.push((w, h));
                        } else {
                            dims.push((595.28, 841.89));
                        }
                    }
                    Err(_) => dims.push((595.28, 841.89)),
                }
            }
            Ok((count, dims))
        })
    }

    /// Lock-free (wrt PDFium) cache probe for an already-rendered BMP tile.
    pub fn lookup_cached_bmp(
        &self,
        pdf_path: &Path,
        page_index: u32,
        rotation: u16,
        target_width: u32,
    ) -> Option<RenderedBmp> {
        let clamped_width = target_width.clamp(120, MAX_RENDER_WIDTH_PX);
        let key = RenderCacheKey {
            pdf_path: pdf_path.to_path_buf(),
            page_index,
            rotation: rotation % 360,
            target_width: clamped_width,
        };
        self.bmp_cache.lock().get(&key)
    }

    /// Renders a PDF page directly to a zero-compression 24-bit top-down BGR BMP (`~0.15ms` pack time),
    /// backed by a byte-budgeted LRU cache and persistent PDFium document handle cache.
    pub fn render_page_bmp(
        &self,
        pdf_path: &Path,
        page_index: u32,
        rotation: u16,
        target_width: u32,
    ) -> Result<RenderedBmp> {
        let clamped_width = target_width.clamp(120, MAX_RENDER_WIDTH_PX);
        let key = RenderCacheKey {
            pdf_path: pdf_path.to_path_buf(),
            page_index,
            rotation: rotation % 360,
            target_width: clamped_width,
        };

        if let Some(hit) = self.bmp_cache.lock().get(&key) {
            return Ok(hit);
        }

        let bmp = self.with_doc(pdf_path, |doc| {
            let page = doc
                .pages()
                .get(page_index as u16)
                .map_err(|e| SuperPdfError::Pdf(format!("PDFium 페이지 로드 실패: {e}")))?;

            let is_thumbnail = clamped_width <= 320;
            let mut render_cfg = PdfRenderConfig::new()
                .set_target_width(clamped_width as i32)
                .set_format(PdfBitmapFormat::BGR)
                .set_reverse_byte_order(false)
                .rotate(to_pdfium_rotation(rotation), true)
                .render_annotations(true);

            if is_thumbnail {
                render_cfg = render_cfg
                    .set_image_smoothing(false)
                    .render_form_data(false);
            } else {
                render_cfg = render_cfg.render_form_data(true);
            }

            let bitmap = page
                .render_with_config(&render_cfg)
                .map_err(|e| SuperPdfError::Pdf(format!("PDFium 렌더링 실패: {e}")))?;
            let w = bitmap.width().max(1) as u32;
            let h = bitmap.height().max(1) as u32;
            let raw = bitmap.as_raw_bytes();
            let bmp_bytes = pack_top_down_bgr24_bmp(w, h, &raw);
            Ok(RenderedBmp {
                width: w,
                height: h,
                bytes: Arc::new(bmp_bytes),
            })
        })?;

        self.bmp_cache.lock().put(key, bmp.clone());
        Ok(bmp)
    }

    /// Renders a PDF page to fast-encoded RGB PNG bytes at `target_width` px (for PNG export / clipboard copy).
    pub fn render_page_png(
        &self,
        pdf_path: &Path,
        page_index: u32,
        rotation: u16,
        target_width: u32,
    ) -> Result<Vec<u8>> {
        let clamped_width = target_width.clamp(120, MAX_RENDER_WIDTH_PX);
        let key = RenderCacheKey {
            pdf_path: pdf_path.to_path_buf(),
            page_index,
            rotation: rotation % 360,
            target_width: clamped_width,
        };

        if let Some(hit) = self.png_cache.lock().get(&key).cloned() {
            return Ok(hit);
        }

        let (rgb, w, h) = self.render_page_rgb(pdf_path, page_index, rotation, clamped_width)?;
        let mut png_bytes = Vec::with_capacity((w * h) as usize / 4);
        let encoder = PngEncoder::new_with_quality(
            &mut png_bytes,
            CompressionType::Fast,
            FilterType::NoFilter,
        );
        encoder
            .write_image(&rgb, w, h, ColorType::Rgb8.into())
            .map_err(|e| SuperPdfError::Image(format!("PNG 인코딩 실패: {e}")))?;

        self.png_cache.lock().put(key, png_bytes.clone());
        Ok(png_bytes)
    }

    /// Renders a PDF page specifically for Windows GDI printing using `FPDF_PRINTING` quality
    /// (`use_print_quality(true)`), returning 4-byte-aligned top-down BGR24 scanlines ready for
    /// `StretchDIBits` (`biHeight = -(h as i32)`), along with `(width_px, height_px, page_w_pt, page_h_pt)`.
    /// Does NOT pollute the interactive viewer tile cache.
    pub fn render_page_for_print_bgr24(
        &self,
        pdf_path: &Path,
        page_index: u32,
        target_width: u32,
        grayscale: bool,
    ) -> Result<(Vec<u8>, u32, u32, f32, f32)> {
        let clamped_width = target_width.clamp(300, 3800);
        self.with_doc(pdf_path, |doc| {
            let page = doc
                .pages()
                .get(page_index as u16)
                .map_err(|e| SuperPdfError::Pdf(format!("인쇄 페이지 로드 실패: {e}")))?;

            let page_w_pt = page.width().value.max(1.0);
            let page_h_pt = page.height().value.max(1.0);

            let render_cfg = PdfRenderConfig::new()
                .set_target_width(clamped_width as i32)
                .set_format(PdfBitmapFormat::BGR)
                .set_reverse_byte_order(false)
                .render_annotations(true)
                .render_form_data(true)
                .use_print_quality(true);

            let bitmap = page
                .render_with_config(&render_cfg)
                .map_err(|e| SuperPdfError::Pdf(format!("인쇄 페이지 렌더링 실패: {e}")))?;
            let w = bitmap.width().max(1) as u32;
            let h = bitmap.height().max(1) as u32;
            let raw = bitmap.as_raw_bytes();

            let stride = ((w as usize) * 3 + 3) & !3;
            let total_bytes = stride * (h as usize);
            let mut bgr = if raw.len() == total_bytes {
                raw.to_vec()
            } else {
                let mut out = Vec::with_capacity(total_bytes);
                let src_stride = if h > 0 { raw.len() / (h as usize) } else { 0 };
                let copy_len = ((w as usize) * 3).min(src_stride);
                let pad_len = stride.saturating_sub(copy_len);
                let pad = [0u8; 4];
                for y in 0..h as usize {
                    let row_start = y * src_stride;
                    if row_start + copy_len <= raw.len() {
                        out.extend_from_slice(&raw[row_start..row_start + copy_len]);
                        if pad_len > 0 {
                            out.extend_from_slice(&pad[..pad_len]);
                        }
                    } else {
                        out.resize(out.len() + stride, 255);
                    }
                }
                out
            };

            if grayscale {
                for y in 0..h as usize {
                    let row_start = y * stride;
                    let row_end = row_start + (w as usize) * 3;
                    let row = &mut bgr[row_start..row_end];
                    for px in row.chunks_exact_mut(3) {
                        // BGR order -> BT.709 perceptual luminance
                        let b = px[0] as u32;
                        let g = px[1] as u32;
                        let r = px[2] as u32;
                        let lum = ((54 * r + 183 * g + 19 * b) >> 8) as u8;
                        px[0] = lum;
                        px[1] = lum;
                        px[2] = lum;
                    }
                }
            }

            Ok((bgr, w, h, page_w_pt, page_h_pt))
        })
    }

    /// Renders a PDF page directly to an `RgbaImage` at `target_width` px, returning `(rgba, eff_w_pt, eff_h_pt)`.
    pub fn render_page_rgba(
        &self,
        pdf_path: &Path,
        page_index: u32,
        rotation: u16,
        target_width: u32,
    ) -> Result<(RgbaImage, f32, f32)> {
        let clamped_width = target_width.clamp(120, MAX_RENDER_WIDTH_PX);
        self.with_doc(pdf_path, |doc| {
            render_doc_page_rgba(doc, page_index, rotation, clamped_width)
        })
    }

    /// Renders an in-memory PDF byte buffer directly to an `RgbaImage` (zero temp files on disk!).
    pub fn render_pdf_bytes_rgba(
        &self,
        pdf_bytes: Vec<u8>,
        page_index: u32,
        rotation: u16,
        target_width: u32,
    ) -> Result<(RgbaImage, f32, f32)> {
        self.ensure_engine_loaded();
        let clamped_width = target_width.clamp(120, MAX_RENDER_WIDTH_PX);
        let mut guard = global_engine_lock().lock();
        let engine = guard.as_mut().ok_or_else(|| {
            SuperPdfError::RendererUnavailable("pdfium.dll을 찾을 수 없습니다.".into())
        })?;
        let doc = engine
            .pdfium
            .load_pdf_from_reader(Cursor::new(pdf_bytes), None)
            .map_err(|e| SuperPdfError::Pdf(format!("메모리 PDF 로드 실패: {e}")))?;
        render_doc_page_rgba(&doc, page_index, rotation, clamped_width)
    }

    /// Renders a PDF page at high DPI and permanently burns `VisualMosaic` and `TrueRedaction` layers
    /// into raw RGB bytes so sensitive text/image data is 100% irrecoverable.
    pub fn render_sanitized_rgb(
        &self,
        pdf_path: &Path,
        page_index: u32,
        rotation: u16,
        dpi: u16,
        layers: &[EditLayer],
    ) -> Result<(Vec<u8>, u32, u32, f32, f32)> {
        self.with_doc(pdf_path, |doc| {
            let page = doc
                .pages()
                .get(page_index as u16)
                .map_err(|e| SuperPdfError::Pdf(format!("PDFium 페이지 로드 실패: {e}")))?;

            let (orig_w_pt, orig_h_pt) = (page.width().value, page.height().value);
            let (eff_w_pt, eff_h_pt) = if rotation % 180 == 90 {
                (orig_h_pt, orig_w_pt)
            } else {
                (orig_w_pt, orig_h_pt)
            };

            let target_w = ((eff_w_pt / 72.0) * dpi as f32).round().clamp(400.0, 4200.0) as i32;
            let render_cfg = PdfRenderConfig::new()
                .set_target_width(target_w)
                .rotate(to_pdfium_rotation(rotation), true)
                .render_form_data(true)
                .render_annotations(true);

            let bitmap = page
                .render_with_config(&render_cfg)
                .map_err(|e| SuperPdfError::Pdf(format!("PDFium 렌더링 실패: {e}")))?;
            let mut rgba = bitmap.as_image().into_rgba8();
            let (w, h) = rgba.dimensions();

            apply_pixel_layers_to_rgba(&mut rgba, layers, eff_w_pt);
            let rgb = flatten_rgba_to_rgb(&rgba);
            Ok((rgb, w, h, eff_w_pt, eff_h_pt))
        })
    }

    /// Extracts selectable text with per-character normalized top-left bounding boxes via PDFium.
    pub fn extract_page_text_boxes(
        &self,
        pdf_path: &Path,
        page_index: u32,
    ) -> Result<ExtractedPageText> {
        self.with_doc(pdf_path, |doc| {
            let page = doc
                .pages()
                .get(page_index as u16)
                .map_err(|e| SuperPdfError::Pdf(format!("PDFium 페이지 접근 실패: {e}")))?;

            let page_w = page.width().value.max(1.0);
            let page_h = page.height().value.max(1.0);

            let text_obj = page
                .text()
                .map_err(|e| SuperPdfError::Pdf(format!("텍스트 추출 실패: {e}")))?;

            let mut full_text = String::new();
            let mut chars = Vec::new();
            for ch_obj in text_obj.chars().iter() {
                if let Some(ch) = ch_obj.unicode_char() {
                    let (x_pct, y_pct, w_pct, h_pct) = match ch_obj.tight_bounds() {
                        Ok(rect) => {
                            let left = (rect.left().value / page_w).clamp(0.0, 1.0);
                            let right = (rect.right().value / page_w).clamp(0.0, 1.0);
                            // PDF origin is bottom-left; flip Y to top-left 0..1
                            let top = (1.0 - (rect.top().value / page_h)).clamp(0.0, 1.0);
                            let bottom = (1.0 - (rect.bottom().value / page_h)).clamp(0.0, 1.0);
                            (
                                left,
                                top,
                                (right - left).max(0.002),
                                (bottom - top).max(0.004),
                            )
                        }
                        Err(_) => (0.0, 0.0, 0.0, 0.0),
                    };
                    full_text.push(ch);
                    chars.push(CharBox {
                        ch,
                        x_pct,
                        y_pct,
                        w_pct,
                        h_pct,
                    });
                }
            }

            Ok(ExtractedPageText { full_text, chars })
        })
    }

    /// Extracts PDF internal outline / bookmarks (`(title, nesting_level, 0-based page_index)`) via PDFium.
    pub fn extract_pdf_bookmarks(&self, pdf_path: &Path) -> Result<Vec<(String, u32, Option<u32>)>> {
        self.with_doc(pdf_path, |doc| {
            let mut out = Vec::new();
            fn walk_bookmark(
                bm: &PdfBookmark<'_>,
                level: u32,
                out: &mut Vec<(String, u32, Option<u32>)>,
            ) {
                if out.len() >= 1000 {
                    return;
                }
                if let Some(title) = bm.title() {
                    let clean = title.trim().to_string();
                    if !clean.is_empty() {
                        let page_idx = bm
                            .destination()
                            .and_then(|d| d.page_index().ok())
                            .map(|p| p as u32);
                        out.push((clean, level, page_idx));
                    }
                }
                let mut child = bm.first_child();
                while let Some(c) = child {
                    walk_bookmark(&c, level + 1, out);
                    child = c.next_sibling();
                }
            }

            let mut cur = doc.bookmarks().root();
            while let Some(bm) = cur {
                walk_bookmark(&bm, 0, &mut out);
                cur = bm.next_sibling();
            }
            Ok(out)
        })
    }

    fn render_page_rgb(
        &self,
        pdf_path: &Path,
        page_index: u32,
        rotation: u16,
        target_width: u32,
    ) -> Result<(Vec<u8>, u32, u32)> {
        self.with_doc(pdf_path, |doc| {
            let page = doc
                .pages()
                .get(page_index as u16)
                .map_err(|e| SuperPdfError::Pdf(format!("PDFium 페이지 로드 실패: {e}")))?;

            let render_cfg = PdfRenderConfig::new()
                .set_target_width(target_width as i32)
                .set_format(PdfBitmapFormat::BGR)
                .set_reverse_byte_order(true) // RGB24 directly!
                .rotate(to_pdfium_rotation(rotation), true)
                .render_form_data(true)
                .render_annotations(true);

            let bitmap = page
                .render_with_config(&render_cfg)
                .map_err(|e| SuperPdfError::Pdf(format!("PDFium 렌더링 실패: {e}")))?;
            let w = bitmap.width().max(1) as u32;
            let h = bitmap.height().max(1) as u32;
            let raw = bitmap.as_raw_bytes();
            let row_bytes = (w * 3) as usize;
            let stride = raw.len() / h as usize;
            if stride == row_bytes {
                Ok((raw, w, h))
            } else {
                let mut packed = Vec::with_capacity(row_bytes * h as usize);
                for y in 0..h as usize {
                    let start = y * stride;
                    packed.extend_from_slice(&raw[start..start + row_bytes]);
                }
                Ok((packed, w, h))
            }
        })
    }

    fn with_doc<F, T>(&self, pdf_path: &Path, f: F) -> Result<T>
    where
        F: FnOnce(&PdfDocument<'static>) -> Result<T>,
    {
        self.ensure_engine_loaded();
        let mut guard = global_engine_lock().lock();
        let engine = guard.as_mut().ok_or_else(|| {
            SuperPdfError::RendererUnavailable("pdfium.dll을 찾을 수 없습니다.".into())
        })?;

        let (file_len, mtime_ns) = file_stat(pdf_path);
        let key = pdf_path.to_path_buf();

        let needs_reload = match engine.open_docs.peek(&key) {
            Some(cached) => cached.file_len != file_len || cached.mtime_ns != mtime_ns,
            None => true,
        };

        if needs_reload {
            // Drop stale entry first so Windows releases any previous handle before reopening
            engine.open_docs.pop(&key);
            let file = open_shared_read_file(pdf_path)?;
            let reader = BufReader::with_capacity(64 * 1024, file);
            let doc = engine
                .pdfium
                .load_pdf_from_reader(reader, None)
                .map_err(|e| SuperPdfError::Pdf(format!("PDFium 문서 열기 실패: {e}")))?;
            engine.open_docs.put(
                key.clone(),
                CachedDoc {
                    doc,
                    file_len,
                    mtime_ns,
                },
            );
        }

        let cached = engine.open_docs.get(&key).unwrap();
        f(&cached.doc)
    }
}

fn open_shared_read_file(path: &Path) -> Result<std::fs::File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE (0x7) so Explorer/other apps are never blocked
        opts.share_mode(0x0000_0007);
    }
    opts.open(path).map_err(SuperPdfError::Io)
}

fn file_stat(path: &Path) -> (u64, u128) {
    match std::fs::metadata(path) {
        Ok(m) => {
            let len = m.len();
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            (len, mtime)
        }
        Err(_) => (0, 0),
    }
}

fn paths_match(a: &Path, b: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(target_os = "windows"))]
    {
        a == b
    }
}

/// Packs PDFium's top-down BGR24 buffer directly into a valid 24-bit top-down Windows BMP (`biHeight < 0`).
/// Zero color conversion, zero compression — runs in ~0.15ms even for a full page.
fn pack_top_down_bgr24_bmp(width: u32, height: u32, raw_bgr: &[u8]) -> Vec<u8> {
    let bmp_stride = ((width as usize) * 3 + 3) & !3;
    let pixel_bytes = bmp_stride * (height as usize);
    let file_size = 54 + pixel_bytes;

    let mut out = Vec::with_capacity(file_size);
    // BITMAPFILEHEADER (14 bytes)
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());

    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(width as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&(-(height as i32)).to_le_bytes()); // biHeight (negative = top-down!)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&24u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes()); // biSizeImage
    out.extend_from_slice(&2835i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&2835i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    if raw_bgr.len() == pixel_bytes {
        // Exact stride match (standard PDFium 4-byte aligned BGR24): single bulk memcpy!
        out.extend_from_slice(raw_bgr);
    } else {
        let src_stride = if height > 0 {
            raw_bgr.len() / (height as usize)
        } else {
            0
        };
        let copy_len = ((width as usize) * 3).min(src_stride);
        let pad_len = bmp_stride.saturating_sub(copy_len);
        let pad = [0u8; 4];
        for y in 0..height as usize {
            let row_start = y * src_stride;
            if row_start + copy_len <= raw_bgr.len() {
                out.extend_from_slice(&raw_bgr[row_start..row_start + copy_len]);
                if pad_len > 0 {
                    out.extend_from_slice(&pad[..pad_len]);
                }
            } else {
                out.resize(out.len() + bmp_stride, 255);
            }
        }
    }

    out
}

fn to_pdfium_rotation(deg: u16) -> PdfPageRenderRotation {
    match deg % 360 {
        90 => PdfPageRenderRotation::Degrees90,
        180 => PdfPageRenderRotation::Degrees180,
        270 => PdfPageRenderRotation::Degrees270,
        _ => PdfPageRenderRotation::None,
    }
}

fn locate_pdfium_library(extra_dirs: &[PathBuf]) -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("PDFIUM_PATH") {
        let p = PathBuf::from(env_path);
        if p.exists() {
            return Some(p);
        }
    }

    let lib_name = if cfg!(target_os = "windows") {
        "pdfium.dll"
    } else if cfg!(target_os = "macos") {
        "libpdfium.dylib"
    } else {
        "libpdfium.so"
    };

    for dir in extra_dirs {
        let candidate = dir.join(lib_name);
        if candidate.exists() {
            return Some(candidate);
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for rel in [
                dir.join(lib_name),
                dir.join("resources").join(lib_name),
                dir.join("..").join("resources").join(lib_name),
            ] {
                if rel.exists() {
                    return Some(rel);
                }
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        for rel in [
            cwd.join(lib_name),
            cwd.join("resources").join(lib_name),
            cwd.join("apps/desktop/src-tauri/resources").join(lib_name),
            cwd.join("src-tauri/resources").join(lib_name),
        ] {
            if rel.exists() {
                return Some(rel);
            }
        }
    }

    None
}

fn render_doc_page_rgba(
    doc: &PdfDocument<'_>,
    page_index: u32,
    rotation: u16,
    target_width: u32,
) -> Result<(RgbaImage, f32, f32)> {
    let page = doc
        .pages()
        .get(page_index as u16)
        .map_err(|e| SuperPdfError::Pdf(format!("PDFium 페이지 로드 실패: {e}")))?;

    let (orig_w_pt, orig_h_pt) = (page.width().value.max(1.0), page.height().value.max(1.0));
    let (eff_w_pt, eff_h_pt) = if rotation % 180 == 90 {
        (orig_h_pt, orig_w_pt)
    } else {
        (orig_w_pt, orig_h_pt)
    };

    let render_cfg = PdfRenderConfig::new()
        .set_target_width(target_width as i32)
        .rotate(to_pdfium_rotation(rotation), true)
        .render_form_data(true)
        .render_annotations(true);

    let bitmap = page
        .render_with_config(&render_cfg)
        .map_err(|e| SuperPdfError::Pdf(format!("PDFium 렌더링 실패: {e}")))?;
    Ok((bitmap.as_image().into_rgba8(), eff_w_pt, eff_h_pt))
}

/// Applies pixel-level edit layers (`VisualMosaic`, `TrueRedaction`, `Highlight`, `RectOutline`)
/// directly onto `rgba` in exact layer order.
pub fn apply_pixel_layers_to_rgba(rgba: &mut RgbaImage, layers: &[EditLayer], eff_w_pt: f32) {
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return;
    }
    let px_per_pt = w as f32 / eff_w_pt.max(1.0);
    for layer in layers {
        match layer {
            EditLayer::VisualMosaic {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                block_px,
                ..
            } => {
                let rx = (*x_pct * w as f32).round().clamp(0.0, w as f32) as u32;
                let ry = (*y_pct * h as f32).round().clamp(0.0, h as f32) as u32;
                let rw = (*w_pct * w as f32).round().max(1.0) as u32;
                let rh = (*h_pct * h as f32).round().max(1.0) as u32;
                let min_block = if w < 320 { 2.0 } else { 4.0 };
                let scaled_block =
                    ((*block_px as f32) * (w as f32 / 800.0)).round().max(min_block) as u32;
                apply_mosaic_rgba(rgba, rx, ry, rw, rh, scaled_block);
            }
            EditLayer::TrueRedaction {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                fill_hex,
                ..
            } => {
                let rx = (*x_pct * w as f32).round().clamp(0.0, w as f32) as u32;
                let ry = (*y_pct * h as f32).round().clamp(0.0, h as f32) as u32;
                let rw = (*w_pct * w as f32).round().max(1.0) as u32;
                let rh = (*h_pct * h as f32).round().max(1.0) as u32;
                let (r, g, b) = parse_hex_rgb(fill_hex).unwrap_or((15, 23, 42));
                fill_rect_rgba(rgba, rx, ry, rw, rh, Rgba([r, g, b, 255]));
            }
            EditLayer::Highlight {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                color_hex,
                opacity,
                ..
            } => {
                let rx = (*x_pct * w as f32).round().clamp(0.0, w as f32) as u32;
                let ry = (*y_pct * h as f32).round().clamp(0.0, h as f32) as u32;
                let rw = (*w_pct * w as f32).round().max(1.0) as u32;
                let rh = (*h_pct * h as f32).round().max(1.0) as u32;
                let (r, g, b) = parse_hex_rgb(color_hex).unwrap_or((254, 240, 138));
                blend_rect_rgba(rgba, rx, ry, rw, rh, r, g, b, opacity.clamp(0.1, 0.85));
            }
            EditLayer::RectOutline {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                color_hex,
                stroke_pt,
                ..
            } => {
                let rx = (*x_pct * w as f32).round().clamp(0.0, w as f32) as u32;
                let ry = (*y_pct * h as f32).round().clamp(0.0, h as f32) as u32;
                let rw = (*w_pct * w as f32).round().max(1.0) as u32;
                let rh = (*h_pct * h as f32).round().max(1.0) as u32;
                let (r, g, b) = parse_hex_rgb(color_hex).unwrap_or((220, 38, 38));
                let thick = (*stroke_pt * px_per_pt).round().max(2.0) as u32;
                stroke_rect_rgba(rgba, rx, ry, rw, rh, thick, Rgba([r, g, b, 255]));
            }
            _ => {}
        }
    }
}

/// Flattens an `RgbaImage` onto white, producing packed 24-bit RGB bytes.
pub fn flatten_rgba_to_rgb(rgba: &RgbaImage) -> Vec<u8> {
    let (w, h) = rgba.dimensions();
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for px in rgba.pixels() {
        let a = px[3] as f32 / 255.0;
        let inv = 1.0 - a;
        rgb.push((px[0] as f32 * a + 255.0 * inv).round() as u8);
        rgb.push((px[1] as f32 * a + 255.0 * inv).round() as u8);
        rgb.push((px[2] as f32 * a + 255.0 * inv).round() as u8);
    }
    rgb
}

/// Crops a packed 24-bit RGB image using a normalized `[0..1]` rectangle.
pub fn crop_rgb_image(rgb: &[u8], w: u32, h: u32, crop: NormalizedRect) -> (Vec<u8>, u32, u32) {
    if w == 0 || h == 0 || rgb.len() < (w as usize) * (h as usize) * 3 {
        return (rgb.to_vec(), w, h);
    }
    let x1 = (crop.x_pct.clamp(0.0, 1.0) * w as f32).floor() as u32;
    let y1 = (crop.y_pct.clamp(0.0, 1.0) * h as f32).floor() as u32;
    let x2 = ((crop.x_pct + crop.w_pct).clamp(0.0, 1.0) * w as f32).ceil() as u32;
    let y2 = ((crop.y_pct + crop.h_pct).clamp(0.0, 1.0) * h as f32).ceil() as u32;

    let cx = x1.min(w.saturating_sub(1));
    let cy = y1.min(h.saturating_sub(1));
    let cw = x2.saturating_sub(cx).max(1).min(w - cx);
    let ch = y2.saturating_sub(cy).max(1).min(h - cy);

    let mut out = Vec::with_capacity((cw as usize) * (ch as usize) * 3);
    let src_stride = (w as usize) * 3;
    let row_bytes = (cw as usize) * 3;
    for row in cy..(cy + ch) {
        let start = (row as usize) * src_stride + (cx as usize) * 3;
        out.extend_from_slice(&rgb[start..start + row_bytes]);
    }
    (out, cw, ch)
}

/// Encodes packed 24-bit RGB pixels into fast PNG bytes.
pub fn encode_rgb_to_png(rgb: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    let mut png_bytes = Vec::with_capacity((w * h) as usize / 4);
    let encoder = PngEncoder::new_with_quality(
        &mut png_bytes,
        CompressionType::Fast,
        FilterType::NoFilter,
    );
    encoder
        .write_image(rgb, w, h, ColorType::Rgb8.into())
        .map_err(|e| SuperPdfError::Image(format!("PNG 인코딩 실패: {e}")))?;
    Ok(png_bytes)
}

/// Applies real block-averaging mosaic directly onto a cached 24-bit top-down BGR BMP byte buffer
/// (54-byte header + 4-byte-aligned top-down BGR rows) in sub-millisecond time for live viewer & thumbnails!
pub fn apply_mosaic_to_bmp_bytes(
    bmp_bytes: &[u8],
    w: u32,
    h: u32,
    mosaics: &[(f32, f32, f32, f32, u8)],
) -> Vec<u8> {
    let mut out = bmp_bytes.to_vec();
    if mosaics.is_empty() || w == 0 || h == 0 || out.len() < 54 {
        return out;
    }
    let stride = (((w as usize) * 3) + 3) & !3;
    if out.len() < 54 + stride * (h as usize) {
        return out;
    }
    let min_block = if w < 320 { 2.0 } else { 4.0 };
    for &(x_pct, y_pct, w_pct, h_pct, block_px) in mosaics {
        let rx = (x_pct * w as f32).round().clamp(0.0, w as f32) as u32;
        let ry = (y_pct * h as f32).round().clamp(0.0, h as f32) as u32;
        let rw = (w_pct * w as f32).round().max(1.0) as u32;
        let rh = (h_pct * h as f32).round().max(1.0) as u32;
        let x_end = rx.saturating_add(rw).min(w);
        let y_end = ry.saturating_add(rh).min(h);
        let step = ((block_px as f32) * (w as f32 / 800.0))
            .round()
            .max(min_block) as u32;
        let step = step.max(2);

        let mut by = ry;
        while by < y_end {
            let cur_h = by.saturating_add(step).min(y_end);
            let mut bx = rx;
            while bx < x_end {
                let cur_w = bx.saturating_add(step).min(x_end);
                let mut sb = 0u64;
                let mut sg = 0u64;
                let mut sr = 0u64;
                let mut cnt = 0u64;
                for y in by..cur_h {
                    let row_off = 54 + (y as usize) * stride;
                    for x in bx..cur_w {
                        let off = row_off + (x as usize) * 3;
                        sb += out[off] as u64;
                        sg += out[off + 1] as u64;
                        sr += out[off + 2] as u64;
                        cnt += 1;
                    }
                }
                if cnt > 0 {
                    let ab = (sb / cnt) as u8;
                    let ag = (sg / cnt) as u8;
                    let ar = (sr / cnt) as u8;
                    for y in by..cur_h {
                        let row_off = 54 + (y as usize) * stride;
                        for x in bx..cur_w {
                            let off = row_off + (x as usize) * 3;
                            out[off] = ab;
                            out[off + 1] = ag;
                            out[off + 2] = ar;
                        }
                    }
                }
                bx = cur_w;
            }
            by = cur_h;
        }
    }
    out
}

fn apply_mosaic_rgba(img: &mut RgbaImage, rx: u32, ry: u32, rw: u32, rh: u32, block: u32) {
    let (w, h) = img.dimensions();
    let x_end = rx.saturating_add(rw).min(w);
    let y_end = ry.saturating_add(rh).min(h);
    let step = block.max(2);

    let mut by = ry;
    while by < y_end {
        let mut bx = rx;
        let cur_h = (by + step).min(y_end);
        while bx < x_end {
            let cur_w = (bx + step).min(x_end);
            let mut sr = 0u64;
            let mut sg = 0u64;
            let mut sb = 0u64;
            let mut cnt = 0u64;
            for y in by..cur_h {
                for x in bx..cur_w {
                    let p = img.get_pixel(x, y);
                    sr += p[0] as u64;
                    sg += p[1] as u64;
                    sb += p[2] as u64;
                    cnt += 1;
                }
            }
            if cnt > 0 {
                let avg = Rgba([(sr / cnt) as u8, (sg / cnt) as u8, (sb / cnt) as u8, 255]);
                for y in by..cur_h {
                    for x in bx..cur_w {
                        img.put_pixel(x, y, avg);
                    }
                }
            }
            bx = cur_w;
        }
        by = cur_h;
    }
}

fn fill_rect_rgba(img: &mut RgbaImage, rx: u32, ry: u32, rw: u32, rh: u32, color: Rgba<u8>) {
    let (w, h) = img.dimensions();
    let x_end = (rx + rw).min(w);
    let y_end = (ry + rh).min(h);
    for y in ry..y_end {
        for x in rx..x_end {
            img.put_pixel(x, y, color);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blend_rect_rgba(
    img: &mut RgbaImage,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    r: u8,
    g: u8,
    b: u8,
    alpha: f32,
) {
    let (w, h) = img.dimensions();
    let x_end = rx.saturating_add(rw).min(w);
    let y_end = ry.saturating_add(rh).min(h);
    let inv = 1.0 - alpha;
    // Multiply-style highlight blend: identical to alpha blend on white paper while keeping black text crisp!
    let fr = inv + alpha * (r as f32 / 255.0);
    let fg = inv + alpha * (g as f32 / 255.0);
    let fb = inv + alpha * (b as f32 / 255.0);
    for y in ry..y_end {
        for x in rx..x_end {
            let p = img.get_pixel(x, y);
            let nr = (p[0] as f32 * fr).round().clamp(0.0, 255.0) as u8;
            let ng = (p[1] as f32 * fg).round().clamp(0.0, 255.0) as u8;
            let nb = (p[2] as f32 * fb).round().clamp(0.0, 255.0) as u8;
            img.put_pixel(x, y, Rgba([nr, ng, nb, 255]));
        }
    }
}

fn stroke_rect_rgba(
    img: &mut RgbaImage,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    thickness: u32,
    color: Rgba<u8>,
) {
    let (w, h) = img.dimensions();
    let x_end = (rx + rw).min(w);
    let y_end = (ry + rh).min(h);
    for y in ry..y_end {
        for x in rx..x_end {
            let on_edge = x < rx + thickness
                || x + thickness >= x_end
                || y < ry + thickness
                || y + thickness >= y_end;
            if on_edge {
                img.put_pixel(x, y, color);
            }
        }
    }
}

pub fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
    Some((r, g, b))
}
