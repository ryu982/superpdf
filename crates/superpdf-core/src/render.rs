use crate::error::{Result, SuperPdfError};
use crate::model::EditLayer;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use lru::LruCache;
use parking_lot::Mutex;
use pdfium_render::prelude::*;
use std::io::Cursor;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
struct RenderCacheKey {
    pdf_path: PathBuf,
    page_index: u32,
    rotation: u16,
    target_width: u32,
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

/// Thread-safe PDFium wrapper with LRU rendered PNG tile cache.
/// PDFium C API requires serialized access; a fast Mutex + LRU cache keeps rendering 60fps-smooth and crash-free.
pub struct PdfRenderer {
    dll_path: Option<PathBuf>,
    pdfium: Mutex<Option<Pdfium>>,
    png_cache: Mutex<LruCache<RenderCacheKey, Vec<u8>>>,
}

// SAFETY: Access to `Pdfium` is strictly serialized through `parking_lot::Mutex`.
unsafe impl Send for PdfRenderer {}
unsafe impl Sync for PdfRenderer {}

impl PdfRenderer {
    pub fn new(extra_search_dirs: &[PathBuf]) -> Self {
        let dll_path = locate_pdfium_library(extra_search_dirs);
        let pdfium = dll_path.as_ref().and_then(|p| {
            Pdfium::bind_to_library(p)
                .ok()
                .map(Pdfium::new)
        });
        Self {
            dll_path,
            pdfium: Mutex::new(pdfium),
            png_cache: Mutex::new(LruCache::new(NonZeroUsize::new(160).unwrap())),
        }
    }

    pub fn is_available(&self) -> bool {
        self.pdfium.lock().is_some()
    }

    pub fn dll_path(&self) -> Option<&Path> {
        self.dll_path.as_deref()
    }

    /// Renders a PDF page to PNG bytes at `target_width` px, utilizing an LRU cache.
    pub fn render_page_png(
        &self,
        pdf_path: &Path,
        page_index: u32,
        rotation: u16,
        target_width: u32,
    ) -> Result<Vec<u8>> {
        let clamped_width = target_width.clamp(120, 2800);
        let key = RenderCacheKey {
            pdf_path: pdf_path.to_path_buf(),
            page_index,
            rotation: rotation % 360,
            target_width: clamped_width,
        };

        if let Some(hit) = self.png_cache.lock().get(&key).cloned() {
            return Ok(hit);
        }

        let rgba = self.render_page_rgba(pdf_path, page_index, rotation, clamped_width)?;
        let mut png_bytes = Vec::new();
        DynamicImage::ImageRgba8(rgba)
            .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .map_err(|e| SuperPdfError::Image(format!("PNG 인코딩 실패: {e}")))?;

        self.png_cache.lock().put(key, png_bytes.clone());
        Ok(png_bytes)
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
        let guard = self.pdfium.lock();
        let pdfium = guard.as_ref().ok_or_else(|| {
            SuperPdfError::RendererUnavailable("pdfium.dll을 찾을 수 없습니다.".into())
        })?;

        let doc = pdfium
            .load_pdf_from_file(pdf_path, None)
            .map_err(|e| SuperPdfError::Pdf(format!("PDFium 문서 열기 실패: {e}")))?;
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

        // Burn VisualMosaic & TrueRedaction directly into bitmap pixels!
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
                    let scaled_block = ((*block_px as f32) * (w as f32 / 800.0)).round().max(6.0) as u32;
                    apply_mosaic_rgba(&mut rgba, rx, ry, rw, rh, scaled_block);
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
                    fill_rect_rgba(&mut rgba, rx, ry, rw, rh, Rgba([r, g, b, 255]));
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
                    blend_rect_rgba(&mut rgba, rx, ry, rw, rh, r, g, b, opacity.clamp(0.1, 0.8));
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
                    let thick = ((*stroke_pt / 72.0) * dpi as f32).round().max(2.0) as u32;
                    stroke_rect_rgba(&mut rgba, rx, ry, rw, rh, thick, Rgba([r, g, b, 255]));
                }
                _ => {}
            }
        }

        // Convert RGBA -> RGB (flattened on white)
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for px in rgba.pixels() {
            let a = px[3] as f32 / 255.0;
            let inv = 1.0 - a;
            rgb.push((px[0] as f32 * a + 255.0 * inv).round() as u8);
            rgb.push((px[1] as f32 * a + 255.0 * inv).round() as u8);
            rgb.push((px[2] as f32 * a + 255.0 * inv).round() as u8);
        }

        Ok((rgb, w, h, eff_w_pt, eff_h_pt))
    }

    /// Extracts selectable text with per-character normalized top-left bounding boxes via PDFium.
    pub fn extract_page_text_boxes(
        &self,
        pdf_path: &Path,
        page_index: u32,
    ) -> Result<ExtractedPageText> {
        let guard = self.pdfium.lock();
        let pdfium = guard.as_ref().ok_or_else(|| {
            SuperPdfError::RendererUnavailable("pdfium.dll을 찾을 수 없습니다.".into())
        })?;

        let doc = pdfium
            .load_pdf_from_file(pdf_path, None)
            .map_err(|e| SuperPdfError::Pdf(format!("PDFium 열기 실패: {e}")))?;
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
                        (left, top, (right - left).max(0.002), (bottom - top).max(0.004))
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
    }

    /// Extracts PDF internal outline / bookmarks (`(title, nesting_level, 0-based page_index)`) via PDFium.
    pub fn extract_pdf_bookmarks(&self, pdf_path: &Path) -> Result<Vec<(String, u32, Option<u32>)>> {
        let guard = self.pdfium.lock();
        let pdfium = guard.as_ref().ok_or_else(|| {
            SuperPdfError::RendererUnavailable("pdfium.dll을 찾을 수 없습니다.".into())
        })?;

        let doc = pdfium
            .load_pdf_from_file(pdf_path, None)
            .map_err(|e| SuperPdfError::Pdf(format!("PDFium 열기 실패: {e}")))?;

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
    }

    fn render_page_rgba(
        &self,
        pdf_path: &Path,
        page_index: u32,
        rotation: u16,
        target_width: u32,
    ) -> Result<RgbaImage> {
        let guard = self.pdfium.lock();
        let pdfium = guard.as_ref().ok_or_else(|| {
            SuperPdfError::RendererUnavailable("pdfium.dll을 찾을 수 없습니다.".into())
        })?;

        let doc = pdfium
            .load_pdf_from_file(pdf_path, None)
            .map_err(|e| SuperPdfError::Pdf(format!("PDFium 문서 열기 실패: {e}")))?;
        let page = doc
            .pages()
            .get(page_index as u16)
            .map_err(|e| SuperPdfError::Pdf(format!("PDFium 페이지 로드 실패: {e}")))?;

        let render_cfg = PdfRenderConfig::new()
            .set_target_width(target_width as i32)
            .rotate(to_pdfium_rotation(rotation), true)
            .render_form_data(true)
            .render_annotations(true);

        let bitmap = page
            .render_with_config(&render_cfg)
            .map_err(|e| SuperPdfError::Pdf(format!("PDFium 렌더링 실패: {e}")))?;
        Ok(bitmap.as_image().into_rgba8())
    }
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

fn apply_mosaic_rgba(img: &mut RgbaImage, rx: u32, ry: u32, rw: u32, rh: u32, block: u32) {
    let (w, h) = img.dimensions();
    let x_end = (rx + rw).min(w);
    let y_end = (ry + rh).min(h);
    let step = block.max(4);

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
    let x_end = (rx + rw).min(w);
    let y_end = (ry + rh).min(h);
    let inv = 1.0 - alpha;
    for y in ry..y_end {
        for x in rx..x_end {
            let p = img.get_pixel(x, y);
            let nr = (p[0] as f32 * inv + r as f32 * alpha).round() as u8;
            let ng = (p[1] as f32 * inv + g as f32 * alpha).round() as u8;
            let nb = (p[2] as f32 * inv + b as f32 * alpha).round() as u8;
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
