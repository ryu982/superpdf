use crate::error::{Result, SuperPdfError};
use crate::model::RegisteredStamp;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const MANIFEST_FILE: &str = "stamps.json";
const MAX_STAMP_DIM: u32 = 640;

pub fn list_stamps(stamps_dir: &Path) -> Vec<RegisteredStamp> {
    let manifest = stamps_dir.join(MANIFEST_FILE);
    let Ok(raw) = std::fs::read_to_string(&manifest) else {
        return Vec::new();
    };
    let mut items: Vec<RegisteredStamp> = serde_json::from_str(&raw).unwrap_or_default();
    items.retain(|s| stamps_dir.join(format!("{}.png", s.id)).exists());
    items
}

pub fn save_manifest(stamps_dir: &Path, items: &[RegisteredStamp]) -> Result<()> {
    std::fs::create_dir_all(stamps_dir)?;
    let json = serde_json::to_string_pretty(items)
        .map_err(|e| SuperPdfError::Image(format!("도장 목록 저장 실패: {e}")))?;
    std::fs::write(stamps_dir.join(MANIFEST_FILE), json)?;
    Ok(())
}

pub fn stamp_png_path(stamps_dir: &Path, stamp_id: &str) -> PathBuf {
    // Sanitize stamp_id against path traversal
    let clean: String = stamp_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    stamps_dir.join(format!("{clean}.png"))
}

pub fn register_stamp_from_file(
    stamps_dir: &Path,
    image_path: &Path,
    name: Option<String>,
    remove_white_bg: bool,
    default_size_mm: f32,
) -> Result<RegisteredStamp> {
    let raw = std::fs::read(image_path)?;
    let fallback_name = image_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("도장")
        .to_string();
    let final_name = name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_name);
    register_stamp_from_bytes(stamps_dir, &raw, final_name, remove_white_bg, default_size_mm)
}

pub fn register_stamp_from_bytes(
    stamps_dir: &Path,
    raw_bytes: &[u8],
    name: String,
    remove_white_bg: bool,
    default_size_mm: f32,
) -> Result<RegisteredStamp> {
    std::fs::create_dir_all(stamps_dir)?;
    let img = image::load_from_memory(raw_bytes)
        .map_err(|e| SuperPdfError::Image(format!("도장 이미지를 읽을 수 없습니다: {e}")))?;

    let mut rgba = img.to_rgba8();
    if remove_white_bg {
        knockout_white_background(&mut rgba);
    }
    rgba = trim_transparent_rgba(rgba);

    // Resize if overly large so PDF exports remain fast & compact
    let (w, h) = rgba.dimensions();
    if w > MAX_STAMP_DIM || h > MAX_STAMP_DIM {
        let dyn_img = DynamicImage::ImageRgba8(rgba).resize(
            MAX_STAMP_DIM,
            MAX_STAMP_DIM,
            FilterType::Lanczos3,
        );
        rgba = dyn_img.to_rgba8();
    }

    let (final_w, final_h) = rgba.dimensions();
    let id = Uuid::new_v4().to_string();
    let out_path = stamp_png_path(stamps_dir, &id);
    DynamicImage::ImageRgba8(rgba)
        .save_with_format(&out_path, ImageFormat::Png)
        .map_err(|e| SuperPdfError::Image(format!("도장 PNG 저장 실패: {e}")))?;

    let stamp = RegisteredStamp {
        id,
        name: if name.trim().is_empty() {
            "도장".into()
        } else {
            name.trim().to_string()
        },
        width_px: final_w,
        height_px: final_h,
        default_size_mm: default_size_mm.clamp(8.0, 80.0),
    };

    let mut list = list_stamps(stamps_dir);
    list.push(stamp.clone());
    save_manifest(stamps_dir, &list)?;
    Ok(stamp)
}

pub fn delete_stamp(stamps_dir: &Path, stamp_id: &str) -> Result<Vec<RegisteredStamp>> {
    let mut list = list_stamps(stamps_dir);
    list.retain(|s| s.id != stamp_id);
    let _ = std::fs::remove_file(stamp_png_path(stamps_dir, stamp_id));
    save_manifest(stamps_dir, &list)?;
    Ok(list)
}

/// Converts white/light-gray paper background to clean smooth alpha transparency
/// while keeping colored red/blue/black seal ink crisp.
fn knockout_white_background(img: &mut RgbaImage) {
    for px in img.pixels_mut() {
        let r = px[0];
        let g = px[1];
        let b = px[2];
        let a = px[3];
        if a == 0 {
            continue;
        }
        let max_c = r.max(g).max(b) as f32;
        let min_c = r.min(g).min(b) as f32;
        let sat = max_c - min_c;
        let lum = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;

        // Pure or near-white low-saturation paper pixels -> fully transparent
        if lum >= 232.0 && sat < 28.0 {
            *px = Rgba([r, g, b, 0]);
        } else if lum > 195.0 && sat < 45.0 {
            // Smooth feathering on anti-aliased seal border
            let t = ((232.0 - lum) / (232.0 - 195.0)).clamp(0.0, 1.0);
            let new_a = ((a as f32) * t).round().clamp(0.0, 255.0) as u8;
            *px = Rgba([r, g, b, new_a]);
        }
    }
}

/// Auto-crops excess transparent margin around the stamp ink (leaving 2px breathing room).
fn trim_transparent_rgba(img: RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;

    for (x, y, px) in img.enumerate_pixels() {
        if px[3] > 12 {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            found = true;
        }
    }
    if !found {
        return img;
    }

    let pad = 2u32;
    let x0 = min_x.saturating_sub(pad);
    let y0 = min_y.saturating_sub(pad);
    let x1 = (max_x + 1 + pad).min(w);
    let y1 = (max_y + 1 + pad).min(h);
    let cw = (x1 - x0).max(1);
    let ch = (y1 - y0).max(1);

    image::imageops::crop_imm(&img, x0, y0, cw, ch).to_image()
}
