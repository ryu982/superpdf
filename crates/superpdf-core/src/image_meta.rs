use crate::error::{Result, SuperPdfError};
use image::{ColorType, ImageDecoder, ImageFormat, ImageReader};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGpsInfo {
    pub latitude: f64,
    pub longitude: f64,
    pub lat_dms: String,
    pub lng_dms: String,
    pub altitude_m: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageExifInfo {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens_make: Option<String>,
    pub lens_model: Option<String>,
    pub software: Option<String>,
    pub artist: Option<String>,
    pub copyright: Option<String>,
    pub date_taken: Option<String>,
    pub date_digitized: Option<String>,
    pub date_modified: Option<String>,
    pub focal_length: Option<String>,
    pub focal_length_35mm: Option<String>,
    pub f_number: Option<String>,
    pub exposure_time: Option<String>,
    pub iso: Option<u32>,
    pub exposure_bias: Option<String>,
    pub exposure_program: Option<String>,
    pub metering_mode: Option<String>,
    pub white_balance: Option<String>,
    pub flash: Option<String>,
    pub gps: Option<ImageGpsInfo>,
}

impl ImageExifInfo {
    fn is_empty(&self) -> bool {
        self.make.is_none()
            && self.model.is_none()
            && self.lens_make.is_none()
            && self.lens_model.is_none()
            && self.software.is_none()
            && self.artist.is_none()
            && self.copyright.is_none()
            && self.date_taken.is_none()
            && self.date_digitized.is_none()
            && self.date_modified.is_none()
            && self.focal_length.is_none()
            && self.focal_length_35mm.is_none()
            && self.f_number.is_none()
            && self.exposure_time.is_none()
            && self.iso.is_none()
            && self.exposure_bias.is_none()
            && self.exposure_program.is_none()
            && self.metering_mode.is_none()
            && self.white_balance.is_none()
            && self.flash.is_none()
            && self.gps.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageDetailedInfo {
    pub file_name: String,
    pub file_path: String,
    pub folder_path: String,
    pub format_label: String,
    pub format_detail: Option<String>,
    pub file_size_bytes: u64,
    pub created_ms: Option<u64>,
    pub modified_ms: Option<u64>,
    pub width_px: u32,
    pub height_px: u32,
    pub megapixels: f32,
    pub aspect_ratio_label: String,
    pub orientation_label: String,
    pub exif_orientation: Option<String>,
    pub color_type: String,
    pub bits_per_pixel: u16,
    pub channels: u8,
    pub has_alpha: bool,
    pub has_transparent_pixels: bool,
    pub dpi_x: Option<f32>,
    pub dpi_y: Option<f32>,
    pub print_size_mm: Option<(f32, f32)>,
    pub compression_ratio: Option<String>,
    pub icc_profile: Option<String>,
    pub color_space: Option<String>,
    pub frame_count: u32,
    pub exif: Option<ImageExifInfo>,
    pub extra_tags: Vec<(String, String)>,
    pub hist_r: Vec<u8>,
    pub hist_g: Vec<u8>,
    pub hist_b: Vec<u8>,
    pub hist_luma: Vec<u8>,
    pub avg_brightness_pct: u8,
    pub dominant_colors: Vec<String>,
}

/// Inspects an image file on disk and returns professional-viewer-level metadata:
/// file stats, pixel dimensions, DPI/print size, color depth, ICC profile, full EXIF/GPS,
/// container details (JPEG subsampling/progressive, PNG chunks, WebP/GIF animation),
/// and 64-bin RGB/Luminance histograms + dominant color palette.
pub fn inspect_image_detailed(path: &Path) -> Result<ImageDetailedInfo> {
    let raw = std::fs::read(path)?;
    let fs_meta = std::fs::metadata(path)?;
    let file_size_bytes = fs_meta.len();
    let created_ms = fs_meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64);
    let modified_ms = fs_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64);

    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("image")
        .to_string();
    let file_path = path.to_string_lossy().to_string();
    let folder_path = path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let reader = ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .map_err(|e| SuperPdfError::Image(format!("이미지 포맷 판별 실패: {e}")))?;
    let detected_fmt = reader.format();
    let format_label = match detected_fmt {
        Some(ImageFormat::Jpeg) => "JPEG",
        Some(ImageFormat::Png) => "PNG",
        Some(ImageFormat::WebP) => "WebP",
        Some(ImageFormat::Bmp) => "BMP",
        Some(ImageFormat::Gif) => "GIF",
        Some(ImageFormat::Tiff) => "TIFF",
        _ => path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_uppercase())
            .as_deref()
            .map(|_| "IMAGE")
            .unwrap_or("IMAGE"),
    }
    .to_string();

    let mut decoder = reader
        .into_decoder()
        .map_err(|e| SuperPdfError::Image(format!("이미지 디코더 열기 실패: {e}")))?;
    let (raw_w, raw_h) = decoder.dimensions();
    let ct = decoder.color_type();
    let decoder_icc = decoder.icc_profile().ok().flatten();
    let dynamic_img = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| SuperPdfError::Image(format!("이미지 디코딩 실패: {e}")))?;

    // Parse format-specific container metadata (EXIF, DPI, ICC name, subsampling, frames, text chunks)
    let mut parsed = ContainerMeta::default();
    match detected_fmt {
        Some(ImageFormat::Jpeg) => parse_jpeg_container(&raw, &mut parsed),
        Some(ImageFormat::Png) => parse_png_container(&raw, &mut parsed),
        Some(ImageFormat::WebP) => parse_webp_container(&raw, &mut parsed),
        Some(ImageFormat::Tiff) => parse_tiff_exif(&raw, &mut parsed),
        Some(ImageFormat::Gif) => parse_gif_container(&raw, &mut parsed),
        Some(ImageFormat::Bmp) => parse_bmp_container(&raw, &mut parsed),
        _ => {}
    }

    // Effective display dimensions when EXIF orientation rotates 90/270 degrees
    let (width_px, height_px) = if matches!(parsed.exif_orientation_raw, Some(5..=8)) {
        (raw_h, raw_w)
    } else {
        (raw_w, raw_h)
    };

    let megapixels = ((width_px as f64 * height_px as f64) / 1_000_000.0) as f32;
    let aspect_ratio_label = format_aspect_ratio(width_px, height_px);
    let orientation_label = if width_px > height_px {
        "가로 (Landscape)".to_string()
    } else if height_px > width_px {
        "세로 (Portrait)".to_string()
    } else {
        "정사각형 (Square)".to_string()
    };

    let (color_type, channels, bits_per_pixel, has_alpha) = describe_color_type(ct);

    let print_size_mm = match (parsed.dpi_x, parsed.dpi_y) {
        (Some(dx), Some(dy)) if dx > 1.0 && dy > 1.0 => {
            let w_mm = (width_px as f32 / dx) * 25.4;
            let h_mm = (height_px as f32 / dy) * 25.4;
            Some(((w_mm * 10.0).round() / 10.0, (h_mm * 10.0).round() / 10.0))
        }
        _ => None,
    };

    let uncompressed_bytes =
        (width_px as u64) * (height_px as u64) * ((bits_per_pixel as u64).max(8) / 8);
    let compression_ratio = if file_size_bytes > 0 && uncompressed_bytes > 0 {
        let ratio = uncompressed_bytes as f64 / file_size_bytes as f64;
        let pct = (file_size_bytes as f64 / uncompressed_bytes as f64) * 100.0;
        if ratio >= 1.05 {
            Some(format!("{ratio:.1}:1 ({pct:.1}%)"))
        } else {
            Some(format!("무압축/원본 수준 ({pct:.0}%)"))
        }
    } else {
        None
    };

    let (icc_desc_from_bytes, icc_cs_from_bytes) = decoder_icc
        .as_deref()
        .map(parse_icc_profile_summary)
        .unwrap_or((None, None));
    let icc_profile = parsed.icc_name.or(icc_desc_from_bytes);
    let color_space = parsed
        .color_space
        .or(icc_cs_from_bytes)
        .or_else(|| {
            if channels <= 2 {
                Some("Grayscale".into())
            } else {
                Some("sRGB (기본)".into())
            }
        });

    let exif_orientation = parsed.exif_orientation_raw.map(exif_orientation_label);
    let exif = if parsed.exif.is_empty() {
        None
    } else {
        Some(parsed.exif)
    };

    let (hist_r, hist_g, hist_b, hist_luma, avg_brightness_pct, dominant_colors, has_transparent_pixels) =
        compute_histogram_and_palette(&dynamic_img, has_alpha);

    Ok(ImageDetailedInfo {
        file_name,
        file_path,
        folder_path,
        format_label,
        format_detail: parsed.format_detail,
        file_size_bytes,
        created_ms,
        modified_ms,
        width_px,
        height_px,
        megapixels,
        aspect_ratio_label,
        orientation_label,
        exif_orientation,
        color_type: color_type.to_string(),
        bits_per_pixel,
        channels,
        has_alpha,
        has_transparent_pixels,
        dpi_x: parsed.dpi_x,
        dpi_y: parsed.dpi_y,
        print_size_mm,
        compression_ratio,
        icc_profile,
        color_space,
        frame_count: parsed.frame_count.max(1),
        exif,
        extra_tags: parsed.extra_tags,
        hist_r,
        hist_g,
        hist_b,
        hist_luma,
        avg_brightness_pct,
        dominant_colors,
    })
}

#[derive(Default)]
struct ContainerMeta {
    format_detail: Option<String>,
    dpi_x: Option<f32>,
    dpi_y: Option<f32>,
    icc_name: Option<String>,
    color_space: Option<String>,
    exif_orientation_raw: Option<u16>,
    frame_count: u32,
    exif: ImageExifInfo,
    extra_tags: Vec<(String, String)>,
}

fn describe_color_type(ct: ColorType) -> (&'static str, u8, u16, bool) {
    match ct {
        ColorType::L8 => ("Grayscale 8-bit", 1, 8, false),
        ColorType::La8 => ("Grayscale + Alpha 16-bit", 2, 16, true),
        ColorType::Rgb8 => ("RGB 24-bit (TrueColor)", 3, 24, false),
        ColorType::Rgba8 => ("RGBA 32-bit (TrueColor + Alpha)", 4, 32, true),
        ColorType::L16 => ("Grayscale 16-bit", 1, 16, false),
        ColorType::La16 => ("Grayscale + Alpha 32-bit", 2, 32, true),
        ColorType::Rgb16 => ("RGB 48-bit (16-bit/ch)", 3, 48, false),
        ColorType::Rgba16 => ("RGBA 64-bit (16-bit/ch + Alpha)", 4, 64, true),
        ColorType::Rgb32F => ("RGB 96-bit Float (HDR)", 3, 96, false),
        ColorType::Rgba32F => ("RGBA 128-bit Float (HDR)", 4, 128, true),
        _ => ("RGB 24-bit", 3, 24, false),
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a.max(1)
}

fn format_aspect_ratio(w: u32, h: u32) -> String {
    if w == 0 || h == 0 {
        return "-".into();
    }
    let g = gcd(w, h);
    let rw = w / g;
    let rh = h / g;
    let dec = w as f64 / h as f64;
    if rw <= 32 && rh <= 32 {
        format!("{rw}:{rh} ({dec:.2})")
    } else {
        // Match common photographic ratios within 1.5%
        let common = [
            (16, 9),
            (9, 16),
            (4, 3),
            (3, 4),
            (3, 2),
            (2, 3),
            (16, 10),
            (10, 16),
            (21, 9),
            (5, 4),
            (4, 5),
            (1, 1),
        ];
        for (cw, ch) in common {
            let target = cw as f64 / ch as f64;
            if ((dec - target) / target).abs() < 0.015 {
                return format!("≈ {cw}:{ch} ({dec:.2})");
            }
        }
        format!("{dec:.2}:1")
    }
}

fn exif_orientation_label(v: u16) -> String {
    match v {
        1 => "1 (정상)".into(),
        2 => "2 (좌우 반전)".into(),
        3 => "3 (180° 회전)".into(),
        4 => "4 (상하 반전)".into(),
        5 => "5 (좌우 반전 + 시계 270°)".into(),
        6 => "6 (시계 90° 회전)".into(),
        7 => "7 (좌우 반전 + 시계 90°)".into(),
        8 => "8 (반시계 90° 회전)".into(),
        other => format!("{other}"),
    }
}

// =========================================================================
// Fast Stride-Sampled 64-Bin RGB / Luminance Histogram & Dominant Colors
// =========================================================================

fn compute_histogram_and_palette(
    img: &image::DynamicImage,
    has_alpha: bool,
) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, u8, Vec<String>, bool) {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return (
            vec![0; 64],
            vec![0; 64],
            vec![0; 64],
            vec![0; 64],
            0,
            Vec::new(),
            false,
        );
    }

    let total_px = (w as u64) * (h as u64);
    let step = ((total_px as f64 / 42_000.0).sqrt().floor() as u32).max(1);

    let mut r_bins = [0u32; 64];
    let mut g_bins = [0u32; 64];
    let mut b_bins = [0u32; 64];
    let mut l_bins = [0u32; 64];
    let mut luma_sum: u64 = 0;
    let mut count: u64 = 0;
    let mut has_transparent = false;
    // 4-bit-per-channel color cube (4096 buckets) for dominant palette
    let mut color_counts: HashMap<u16, (u32, u64, u64, u64)> = HashMap::new();

    let buf = rgba.as_raw();
    let stride_row = (w as usize) * 4;
    let mut y = 0u32;
    while y < h {
        let row_off = (y as usize) * stride_row;
        let mut x = 0u32;
        while x < w {
            let off = row_off + (x as usize) * 4;
            let r = buf[off];
            let g = buf[off + 1];
            let b = buf[off + 2];
            let a = buf[off + 3];
            if has_alpha && a < 250 {
                has_transparent = true;
            }
            if a >= 16 {
                r_bins[(r >> 2) as usize] += 1;
                g_bins[(g >> 2) as usize] += 1;
                b_bins[(b >> 2) as usize] += 1;
                let luma = ((77u32 * r as u32 + 150u32 * g as u32 + 29u32 * b as u32) >> 8) as u8;
                l_bins[(luma >> 2) as usize] += 1;
                luma_sum += luma as u64;
                count += 1;

                let key = (((r >> 4) as u16) << 8) | (((g >> 4) as u16) << 4) | ((b >> 4) as u16);
                let entry = color_counts.entry(key).or_insert((0, 0, 0, 0));
                entry.0 += 1;
                entry.1 += r as u64;
                entry.2 += g as u64;
                entry.3 += b as u64;
            }
            x += step;
        }
        y += step;
    }

    let normalize = |bins: &[u32; 64]| -> Vec<u8> {
        // Ignore single extreme clipping spikes when normalizing middle tones softly
        let max_v = bins.iter().copied().max().unwrap_or(1).max(1) as f32;
        bins.iter()
            .map(|&v| ((v as f32 / max_v) * 100.0).round().clamp(0.0, 100.0) as u8)
            .collect()
    };

    let avg_brightness_pct = if count > 0 {
        (((luma_sum as f64 / count as f64) / 255.0) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8
    } else {
        0
    };

    // Pick up to 5 well-separated dominant colors
    let mut ranked: Vec<(u32, u8, u8, u8)> = color_counts
        .into_values()
        .map(|(c, rs, gs, bs)| (c, (rs / c as u64) as u8, (gs / c as u64) as u8, (bs / c as u64) as u8))
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0));

    let mut palette: Vec<(u8, u8, u8)> = Vec::new();
    for (_, r, g, b) in ranked {
        let too_close = palette.iter().any(|&(pr, pg, pb)| {
            let dr = r as i32 - pr as i32;
            let dg = g as i32 - pg as i32;
            let db = b as i32 - pb as i32;
            dr * dr + dg * dg + db * db < 1600 // dist < 40
        });
        if !too_close {
            palette.push((r, g, b));
            if palette.len() >= 5 {
                break;
            }
        }
    }
    let dominant_colors = palette
        .into_iter()
        .map(|(r, g, b)| format!("#{r:02X}{g:02X}{b:02X}"))
        .collect();

    (
        normalize(&r_bins),
        normalize(&g_bins),
        normalize(&b_bins),
        normalize(&l_bins),
        avg_brightness_pct,
        dominant_colors,
        has_transparent,
    )
}

// =========================================================================
// ICC Profile Header & `desc` Tag Parser
// =========================================================================

fn parse_icc_profile_summary(icc: &[u8]) -> (Option<String>, Option<String>) {
    if icc.len() < 132 {
        return (None, None);
    }
    let cs = match &icc[16..20] {
        b"RGB " => Some("RGB".to_string()),
        b"CMYK" => Some("CMYK".to_string()),
        b"GRAY" => Some("Grayscale".to_string()),
        b"Lab " => Some("CIE Lab".to_string()),
        _ => None,
    };
    let tag_count = u32::from_be_bytes([icc[128], icc[129], icc[130], icc[131]]) as usize;
    let mut desc = None;
    for i in 0..tag_count.min(128) {
        let off = 132 + i * 12;
        if off + 12 > icc.len() {
            break;
        }
        if &icc[off..off + 4] == b"desc" {
            let data_off = u32::from_be_bytes([icc[off + 4], icc[off + 5], icc[off + 6], icc[off + 7]]) as usize;
            let data_len = u32::from_be_bytes([icc[off + 8], icc[off + 9], icc[off + 10], icc[off + 11]]) as usize;
            if data_off + data_len <= icc.len() && data_len >= 12 {
                let slice = &icc[data_off..data_off + data_len];
                if &slice[0..4] == b"desc" && slice.len() >= 12 {
                    let ascii_len = u32::from_be_bytes([slice[8], slice[9], slice[10], slice[11]]) as usize;
                    if 12 + ascii_len <= slice.len() && ascii_len > 1 {
                        let s = String::from_utf8_lossy(&slice[12..12 + ascii_len])
                            .trim_matches('\0')
                            .trim()
                            .to_string();
                        if !s.is_empty() {
                            desc = Some(s);
                        }
                    }
                } else if &slice[0..4] == b"mluc" && slice.len() >= 28 {
                    let str_len = u32::from_be_bytes([slice[20], slice[21], slice[22], slice[23]]) as usize;
                    let str_off = u32::from_be_bytes([slice[24], slice[25], slice[26], slice[27]]) as usize;
                    if str_off + str_len <= slice.len() && str_len >= 2 {
                        let u16s: Vec<u16> = slice[str_off..str_off + str_len]
                            .chunks_exact(2)
                            .map(|c| u16::from_be_bytes([c[0], c[1]]))
                            .collect();
                        let s = String::from_utf16_lossy(&u16s)
                            .trim_matches('\0')
                            .trim()
                            .to_string();
                        if !s.is_empty() {
                            desc = Some(s);
                        }
                    }
                }
            }
            break;
        }
    }
    (desc, cs)
}

// =========================================================================
// Container Parsers (JPEG, PNG, WebP, GIF, BMP)
// =========================================================================

fn parse_jpeg_container(data: &[u8], out: &mut ContainerMeta) {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return;
    }
    let mut pos = 2usize;
    let mut sof_desc: Option<String> = None;

    while pos + 4 <= data.len() {
        if data[pos] != 0xFF {
            pos += 1;
            continue;
        }
        while pos < data.len() && data[pos] == 0xFF {
            pos += 1;
        }
        if pos >= data.len() {
            break;
        }
        let marker = data[pos];
        pos += 1;

        if marker == 0xD9 || marker == 0xDA {
            break; // EOI or SOS (entropy data begins)
        }
        if matches!(marker, 0xD0..=0xD8 | 0x01) {
            continue;
        }
        if pos + 2 > data.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > data.len() {
            break;
        }
        let payload = &data[pos + 2..pos + seg_len];

        match marker {
            // APP0 JFIF -> DPI
            0xE0 if payload.len() >= 14 && &payload[0..5] == b"JFIF\0" => {
                let units = payload[7];
                let xd = u16::from_be_bytes([payload[8], payload[9]]) as f32;
                let yd = u16::from_be_bytes([payload[10], payload[11]]) as f32;
                if out.dpi_x.is_none() && xd > 0.0 && yd > 0.0 {
                    if units == 1 {
                        out.dpi_x = Some(xd);
                        out.dpi_y = Some(yd);
                    } else if units == 2 {
                        out.dpi_x = Some((xd * 2.54).round());
                        out.dpi_y = Some((yd * 2.54).round());
                    }
                }
            }
            // APP1 Exif
            0xE1 if payload.len() >= 14 && &payload[0..6] == b"Exif\0\0" => {
                parse_tiff_exif(&payload[6..], out);
            }
            // SOF0 / SOF1 / SOF2 (encoding mode + chroma subsampling)
            0xC0 | 0xC1 | 0xC2 if payload.len() >= 6 => {
                let mode = match marker {
                    0xC0 => "베이스라인 DCT",
                    0xC1 => "확장 순차 DCT",
                    0xC2 => "프로그레시브 DCT",
                    _ => "DCT",
                };
                let precision = payload[0];
                let num_comp = payload[5] as usize;
                let mut subsampling = "";
                if num_comp == 3 && payload.len() >= 6 + 3 * 3 {
                    let y_hv = payload[7];
                    let y_h = y_hv >> 4;
                    let y_v = y_hv & 0x0F;
                    subsampling = match (y_h, y_v) {
                        (1, 1) => " · 4:4:4",
                        (2, 1) => " · 4:2:2",
                        (2, 2) => " · 4:2:0",
                        (1, 2) => " · 4:4:0",
                        _ => "",
                    };
                }
                sof_desc = Some(format!("{mode} ({precision}-bit{subsampling})"));
            }
            _ => {}
        }

        pos += seg_len;
    }

    if let Some(d) = sof_desc {
        out.format_detail = Some(d);
    }
}

fn parse_png_container(data: &[u8], out: &mut ContainerMeta) {
    if data.len() < 33 || &data[0..8] != b"\x89PNG\r\n\x1a\n" {
        return;
    }
    let mut pos = 8usize;
    let mut ihdr_info: Option<String> = None;

    while pos + 12 <= data.len() {
        let len = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let ctype = &data[pos + 4..pos + 8];
        let payload_start = pos + 8;
        let payload_end = payload_start.saturating_add(len);
        if payload_end + 4 > data.len() {
            break;
        }
        let payload = &data[payload_start..payload_end];

        match ctype {
            b"IHDR" if payload.len() >= 13 => {
                let depth = payload[8];
                let ctype_name = match payload[9] {
                    0 => "Grayscale",
                    2 => "Truecolor",
                    3 => "Indexed Palette",
                    4 => "Grayscale+Alpha",
                    6 => "Truecolor+Alpha",
                    _ => "PNG",
                };
                let interlace = if payload[12] == 1 { " · Adam7 인터레이스" } else { "" };
                ihdr_info = Some(format!("{ctype_name} ({depth}-bit/ch{interlace})"));
            }
            b"pHYs" if payload.len() >= 9 => {
                let ppu_x = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let ppu_y = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
                let unit = payload[8];
                if unit == 1 && ppu_x > 0 && ppu_y > 0 {
                    out.dpi_x = Some((ppu_x as f32 * 0.0254).round());
                    out.dpi_y = Some((ppu_y as f32 * 0.0254).round());
                }
            }
            b"iCCP" => {
                if let Some(nul) = payload.iter().position(|&b| b == 0) {
                    let name = String::from_utf8_lossy(&payload[..nul]).trim().to_string();
                    if !name.is_empty() {
                        out.icc_name = Some(name);
                    }
                }
            }
            b"sRGB" => {
                if out.color_space.is_none() {
                    out.color_space = Some("sRGB".into());
                }
            }
            b"eXIf" => {
                parse_tiff_exif(payload, out);
            }
            b"acTL" if payload.len() >= 4 => {
                out.frame_count = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            }
            b"tEXt" if out.extra_tags.len() < 12 => {
                if let Some(nul) = payload.iter().position(|&b| b == 0) {
                    let key = String::from_utf8_lossy(&payload[..nul]).trim().to_string();
                    let val = String::from_utf8_lossy(&payload[nul + 1..]).trim().to_string();
                    if !key.is_empty() && !val.is_empty() {
                        if key.eq_ignore_ascii_case("software") && out.exif.software.is_none() {
                            out.exif.software = Some(val.chars().take(120).collect());
                        } else if key.eq_ignore_ascii_case("author") && out.exif.artist.is_none() {
                            out.exif.artist = Some(val.chars().take(120).collect());
                        } else if key.eq_ignore_ascii_case("copyright") && out.exif.copyright.is_none() {
                            out.exif.copyright = Some(val.chars().take(120).collect());
                        } else {
                            let clipped: String = val.chars().take(160).collect();
                            out.extra_tags.push((key, clipped));
                        }
                    }
                }
            }
            b"IEND" => break,
            _ => {}
        }

        pos = payload_end + 4;
    }

    if let Some(mut d) = ihdr_info {
        if out.frame_count > 1 {
            d.push_str(&format!(" · APNG {}프레임", out.frame_count));
        }
        out.format_detail = Some(d);
    }
}

fn parse_webp_container(data: &[u8], out: &mut ContainerMeta) {
    if data.len() < 16 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return;
    }
    let mut pos = 12usize;
    let mut codec = "WebP";
    let mut frames = 0u32;

    while pos + 8 <= data.len() {
        let fourcc = &data[pos..pos + 4];
        let len = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]]) as usize;
        let payload_start = pos + 8;
        let payload_end = payload_start.saturating_add(len);
        if payload_end > data.len() {
            break;
        }
        let payload = &data[payload_start..payload_end];

        match fourcc {
            b"VP8 " => codec = "VP8 손실 압축",
            b"VP8L" => codec = "VP8L 무손실 압축",
            b"VP8X" => codec = "VP8X 확장 포맷",
            b"ANMF" => frames += 1,
            b"EXIF" => {
                if payload.starts_with(b"Exif\0\0") && payload.len() > 6 {
                    parse_tiff_exif(&payload[6..], out);
                } else {
                    parse_tiff_exif(payload, out);
                }
            }
            _ => {}
        }
        // Chunks are padded to even byte boundaries
        pos = payload_end + (len & 1);
    }

    if frames > 1 {
        out.frame_count = frames;
        out.format_detail = Some(format!("{codec} · 애니메이션 {frames}프레임"));
    } else {
        out.format_detail = Some(codec.to_string());
    }
}

fn parse_gif_container(data: &[u8], out: &mut ContainerMeta) {
    if data.len() < 13 || (&data[0..6] != b"GIF89a" && &data[0..6] != b"GIF87a") {
        return;
    }
    let ver = String::from_utf8_lossy(&data[0..6]).to_string();
    let packed = data[10];
    let gct_size = if (packed & 0x80) != 0 {
        1u32 << ((packed & 0x07) + 1)
    } else {
        0
    };

    // Count Graphic Control Extension (0x21 0xF9) as lightweight animation frame estimate
    let mut gce_count = 0u32;
    for w in data.windows(3) {
        if w == [0x21, 0xF9, 0x04] {
            gce_count += 1;
        }
    }
    out.frame_count = gce_count.max(1);
    let mut detail = format!("{ver} · 팔레트 {gct_size}색");
    if out.frame_count > 1 {
        detail.push_str(&format!(" · 애니메이션 {}프레임", out.frame_count));
    }
    out.format_detail = Some(detail);
}

fn parse_bmp_container(data: &[u8], out: &mut ContainerMeta) {
    if data.len() < 54 || &data[0..2] != b"BM" {
        return;
    }
    let dib_size = u32::from_le_bytes([data[14], data[15], data[16], data[17]]);
    if dib_size >= 40 {
        let bpp = u16::from_le_bytes([data[28], data[29]]);
        let comp = u32::from_le_bytes([data[30], data[31], data[32], data[33]]);
        let x_ppm = i32::from_le_bytes([data[38], data[39], data[40], data[41]]);
        let y_ppm = i32::from_le_bytes([data[42], data[43], data[44], data[45]]);
        if x_ppm > 0 && y_ppm > 0 {
            out.dpi_x = Some((x_ppm as f32 * 0.0254).round());
            out.dpi_y = Some((y_ppm as f32 * 0.0254).round());
        }
        let comp_name = match comp {
            0 => "BI_RGB 무압축",
            1 | 2 => "RLE 압축",
            3 => "BI_BITFIELDS",
            _ => "DIB",
        };
        out.format_detail = Some(format!("Windows BMP ({bpp}-bit · {comp_name})"));
    }
}

// =========================================================================
// Pure-Rust TIFF / EXIF / GPS Parser (Little-Endian `II` & Big-Endian `MM`)
// =========================================================================

fn parse_tiff_exif(tiff: &[u8], out: &mut ContainerMeta) {
    if tiff.len() < 8 {
        return;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return,
    };
    let magic = read_u16(tiff, 2, le);
    if magic != Some(42) {
        return;
    }
    let Some(ifd0_off) = read_u32(tiff, 4, le).map(|v| v as usize) else {
        return;
    };

    let mut exif_ifd_off: Option<usize> = None;
    let mut gps_ifd_off: Option<usize> = None;
    let mut x_res: Option<f64> = None;
    let mut y_res: Option<f64> = None;
    let mut res_unit: u16 = 2; // default inch

    for entry in read_ifd_entries(tiff, ifd0_off, le) {
        match entry.tag {
            0x010F => out.exif.make = entry.as_string(tiff, le),
            0x0110 => out.exif.model = entry.as_string(tiff, le),
            0x0112 => out.exif_orientation_raw = entry.as_u16(tiff, le),
            0x011A => x_res = entry.as_rational_f64(tiff, le),
            0x011B => y_res = entry.as_rational_f64(tiff, le),
            0x0128 => {
                if let Some(u) = entry.as_u16(tiff, le) {
                    res_unit = u;
                }
            }
            0x0131 => out.exif.software = entry.as_string(tiff, le),
            0x0132 => out.exif.date_modified = entry.as_string(tiff, le).map(normalize_exif_date),
            0x013B => out.exif.artist = entry.as_string(tiff, le),
            0x8298 => out.exif.copyright = entry.as_string(tiff, le),
            0x8769 => exif_ifd_off = entry.as_u32(tiff, le).map(|v| v as usize),
            0x8825 => gps_ifd_off = entry.as_u32(tiff, le).map(|v| v as usize),
            _ => {}
        }
    }

    if let (Some(xr), Some(yr)) = (x_res, y_res) {
        if xr > 0.0 && yr > 0.0 {
            if res_unit == 3 {
                out.dpi_x = Some((xr * 2.54).round() as f32);
                out.dpi_y = Some((yr * 2.54).round() as f32);
            } else {
                out.dpi_x = Some(xr.round() as f32);
                out.dpi_y = Some(yr.round() as f32);
            }
        }
    }

    if let Some(off) = exif_ifd_off {
        for entry in read_ifd_entries(tiff, off, le) {
            match entry.tag {
                0x829A => {
                    if let Some((num, den)) = entry.as_rational_u32(tiff, le) {
                        out.exif.exposure_time = format_shutter_speed(num, den);
                    }
                }
                0x829D => {
                    if let Some(v) = entry.as_rational_f64(tiff, le) {
                        if v > 0.0 {
                            out.exif.f_number = Some(if (v - v.round()).abs() < 0.05 {
                                format!("f/{:.0}", v)
                            } else {
                                format!("f/{:.1}", v)
                            });
                        }
                    }
                }
                0x8822 => {
                    out.exif.exposure_program = entry.as_u16(tiff, le).map(exposure_program_label);
                }
                0x8827 => {
                    out.exif.iso = entry.as_u32(tiff, le);
                }
                0x9003 => {
                    out.exif.date_taken = entry.as_string(tiff, le).map(normalize_exif_date);
                }
                0x9004 => {
                    out.exif.date_digitized = entry.as_string(tiff, le).map(normalize_exif_date);
                }
                0x9204 => {
                    if let Some(v) = entry.as_srational_f64(tiff, le) {
                        out.exif.exposure_bias = Some(if v.abs() < 0.01 {
                            "0 EV".into()
                        } else if v > 0.0 {
                            format!("+{v:.1} EV")
                        } else {
                            format!("{v:.1} EV")
                        });
                    }
                }
                0x9207 => {
                    out.exif.metering_mode = entry.as_u16(tiff, le).map(metering_mode_label);
                }
                0x9209 => {
                    out.exif.flash = entry.as_u16(tiff, le).map(flash_label);
                }
                0x920A => {
                    if let Some(v) = entry.as_rational_f64(tiff, le) {
                        if v > 0.0 {
                            out.exif.focal_length = Some(if (v - v.round()).abs() < 0.05 {
                                format!("{:.0} mm", v)
                            } else {
                                format!("{:.1} mm", v)
                            });
                        }
                    }
                }
                0xA001 => {
                    if let Some(cs) = entry.as_u16(tiff, le) {
                        out.color_space = Some(match cs {
                            1 => "sRGB".into(),
                            2 => "Adobe RGB".into(),
                            0xFFFF => "Uncalibrated (광색역/프로파일)".into(),
                            _ => format!("ColorSpace #{cs}"),
                        });
                    }
                }
                0xA403 => {
                    out.exif.white_balance = entry.as_u16(tiff, le).map(|v| {
                        if v == 0 {
                            "자동".into()
                        } else {
                            "수동".into()
                        }
                    });
                }
                0xA405 => {
                    if let Some(v) = entry.as_u16(tiff, le) {
                        if v > 0 {
                            out.exif.focal_length_35mm = Some(format!("{v} mm"));
                        }
                    }
                }
                0xA433 => out.exif.lens_make = entry.as_string(tiff, le),
                0xA434 => out.exif.lens_model = entry.as_string(tiff, le),
                _ => {}
            }
        }
    }

    if let Some(off) = gps_ifd_off {
        let mut lat_ref: Option<String> = None;
        let mut lng_ref: Option<String> = None;
        let mut lat_dms_vals: Option<[f64; 3]> = None;
        let mut lng_dms_vals: Option<[f64; 3]> = None;
        let mut alt_ref: u8 = 0;
        let mut alt_val: Option<f64> = None;

        for entry in read_ifd_entries(tiff, off, le) {
            match entry.tag {
                0x0001 => lat_ref = entry.as_string(tiff, le),
                0x0002 => lat_dms_vals = entry.as_rational3_f64(tiff, le),
                0x0003 => lng_ref = entry.as_string(tiff, le),
                0x0004 => lng_dms_vals = entry.as_rational3_f64(tiff, le),
                0x0005 => {
                    if let Some(b) = entry.as_u8() {
                        alt_ref = b;
                    }
                }
                0x0006 => alt_val = entry.as_rational_f64(tiff, le),
                _ => {}
            }
        }

        if let (Some(lat), Some(lng)) = (lat_dms_vals, lng_dms_vals) {
            let mut lat_dec = lat[0] + lat[1] / 60.0 + lat[2] / 3600.0;
            let mut lng_dec = lng[0] + lng[1] / 60.0 + lng[2] / 3600.0;
            let lat_dir = if lat_ref.as_deref() == Some("S") {
                lat_dec = -lat_dec;
                "S"
            } else {
                "N"
            };
            let lng_dir = if lng_ref.as_deref() == Some("W") {
                lng_dec = -lng_dec;
                "W"
            } else {
                "E"
            };
            let altitude_m = alt_val.map(|a| {
                let signed = if alt_ref == 1 { -a } else { a };
                (signed * 10.0).round() / 10.0
            });
            out.exif.gps = Some(ImageGpsInfo {
                latitude: (lat_dec * 1_000_000.0).round() / 1_000_000.0,
                longitude: (lng_dec * 1_000_000.0).round() / 1_000_000.0,
                lat_dms: format!("{}° {}' {:.1}\" {}", lat[0] as u32, lat[1] as u32, lat[2], lat_dir),
                lng_dms: format!("{}° {}' {:.1}\" {}", lng[0] as u32, lng[1] as u32, lng[2], lng_dir),
                altitude_m,
            });
        }
    }
}

struct IfdEntry {
    tag: u16,
    typ: u16,
    count: u32,
    raw_val: [u8; 4],
}

impl IfdEntry {
    fn data_offset(&self, le: bool) -> usize {
        if le {
            u32::from_le_bytes(self.raw_val) as usize
        } else {
            u32::from_be_bytes(self.raw_val) as usize
        }
    }

    fn as_u8(&self) -> Option<u8> {
        Some(self.raw_val[0])
    }

    fn as_u16(&self, tiff: &[u8], le: bool) -> Option<u16> {
        match self.typ {
            3 => {
                if self.count == 1 {
                    Some(if le {
                        u16::from_le_bytes([self.raw_val[0], self.raw_val[1]])
                    } else {
                        u16::from_be_bytes([self.raw_val[0], self.raw_val[1]])
                    })
                } else {
                    read_u16(tiff, self.data_offset(le), le)
                }
            }
            4 => self.as_u32(tiff, le).and_then(|v| u16::try_from(v).ok()),
            _ => None,
        }
    }

    fn as_u32(&self, tiff: &[u8], le: bool) -> Option<u32> {
        match self.typ {
            3 => self.as_u16(tiff, le).map(|v| v as u32),
            4 => {
                if self.count == 1 {
                    Some(if le {
                        u32::from_le_bytes(self.raw_val)
                    } else {
                        u32::from_be_bytes(self.raw_val)
                    })
                } else {
                    read_u32(tiff, self.data_offset(le), le)
                }
            }
            _ => None,
        }
    }

    fn as_string(&self, tiff: &[u8], le: bool) -> Option<String> {
        if self.typ != 2 || self.count == 0 {
            return None;
        }
        let len = (self.count as usize).min(256);
        let bytes = if len <= 4 {
            &self.raw_val[..len]
        } else {
            let off = self.data_offset(le);
            if off.saturating_add(len) > tiff.len() {
                return None;
            }
            &tiff[off..off + len]
        };
        let s = String::from_utf8_lossy(bytes)
            .trim_matches('\0')
            .trim()
            .to_string();
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }

    fn as_rational_u32(&self, tiff: &[u8], le: bool) -> Option<(u32, u32)> {
        if self.typ != 5 || self.count < 1 {
            return None;
        }
        let off = self.data_offset(le);
        let num = read_u32(tiff, off, le)?;
        let den = read_u32(tiff, off + 4, le)?;
        if den == 0 {
            None
        } else {
            Some((num, den))
        }
    }

    fn as_rational_f64(&self, tiff: &[u8], le: bool) -> Option<f64> {
        let (num, den) = self.as_rational_u32(tiff, le)?;
        Some(num as f64 / den as f64)
    }

    fn as_srational_f64(&self, tiff: &[u8], le: bool) -> Option<f64> {
        if self.typ != 10 || self.count < 1 {
            return None;
        }
        let off = self.data_offset(le);
        let num = read_u32(tiff, off, le)? as i32;
        let den = read_u32(tiff, off + 4, le)? as i32;
        if den == 0 {
            None
        } else {
            Some(num as f64 / den as f64)
        }
    }

    fn as_rational3_f64(&self, tiff: &[u8], le: bool) -> Option<[f64; 3]> {
        if self.typ != 5 || self.count < 3 {
            return None;
        }
        let off = self.data_offset(le);
        let mut out = [0.0; 3];
        for i in 0..3 {
            let num = read_u32(tiff, off + i * 8, le)?;
            let den = read_u32(tiff, off + i * 8 + 4, le)?;
            if den == 0 {
                return None;
            }
            out[i] = num as f64 / den as f64;
        }
        Some(out)
    }
}

fn read_ifd_entries(tiff: &[u8], off: usize, le: bool) -> Vec<IfdEntry> {
    let Some(count) = read_u16(tiff, off, le) else {
        return Vec::new();
    };
    let mut entries = Vec::with_capacity((count as usize).min(128));
    for i in 0..(count as usize).min(256) {
        let eoff = off + 2 + i * 12;
        if eoff + 12 > tiff.len() {
            break;
        }
        let Some(tag) = read_u16(tiff, eoff, le) else {
            break;
        };
        let Some(typ) = read_u16(tiff, eoff + 2, le) else {
            break;
        };
        let Some(cnt) = read_u32(tiff, eoff + 4, le) else {
            break;
        };
        let raw_val = [
            tiff[eoff + 8],
            tiff[eoff + 9],
            tiff[eoff + 10],
            tiff[eoff + 11],
        ];
        entries.push(IfdEntry {
            tag,
            typ,
            count: cnt,
            raw_val,
        });
    }
    entries
}

fn read_u16(buf: &[u8], off: usize, le: bool) -> Option<u16> {
    if off + 2 > buf.len() {
        return None;
    }
    Some(if le {
        u16::from_le_bytes([buf[off], buf[off + 1]])
    } else {
        u16::from_be_bytes([buf[off], buf[off + 1]])
    })
}

fn read_u32(buf: &[u8], off: usize, le: bool) -> Option<u32> {
    if off + 4 > buf.len() {
        return None;
    }
    Some(if le {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    } else {
        u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    })
}

fn normalize_exif_date(raw: String) -> String {
    // Convert "YYYY:MM:DD HH:MM:SS" -> "YYYY-MM-DD HH:MM:SS"
    let bytes = raw.as_bytes();
    if bytes.len() >= 10 && bytes[4] == b':' && bytes[7] == b':' {
        let mut s = raw.into_bytes();
        s[4] = b'-';
        s[7] = b'-';
        String::from_utf8_lossy(&s).to_string()
    } else {
        raw
    }
}

fn format_shutter_speed(num: u32, den: u32) -> Option<String> {
    if num == 0 || den == 0 {
        return None;
    }
    if num >= den {
        let sec = num as f64 / den as f64;
        Some(if (sec - sec.round()).abs() < 0.05 {
            format!("{:.0} s", sec)
        } else {
            format!("{:.1} s", sec)
        })
    } else {
        let inv = (den as f64 / num as f64).round() as u32;
        Some(format!("1/{inv} s"))
    }
}

fn exposure_program_label(v: u16) -> String {
    match v {
        1 => "수동 (M)".into(),
        2 => "자동 프로그램 (P)".into(),
        3 => "조리개 우선 (A/Av)".into(),
        4 => "셔터 우선 (S/Tv)".into(),
        5 => "크리에이티브 (심도 우선)".into(),
        6 => "액션 (고속 셔터)".into(),
        7 => "인물 모드".into(),
        8 => "풍경 모드".into(),
        _ => "자동".into(),
    }
}

fn metering_mode_label(v: u16) -> String {
    match v {
        1 => "평균".into(),
        2 => "중앙 중점".into(),
        3 => "스팟".into(),
        4 => "멀티 스팟".into(),
        5 => "패턴 (멀티)".into(),
        6 => "부분 측광".into(),
        _ => "기타".into(),
    }
}

fn flash_label(v: u16) -> String {
    let fired = (v & 0x01) != 0;
    let mode = (v >> 3) & 0x03;
    match (fired, mode) {
        (true, 3) => "발광 (자동)".into(),
        (true, 1) => "강제 발광".into(),
        (true, _) => "발광".into(),
        (false, 2) => "강제 미발광".into(),
        (false, 3) => "미발광 (자동)".into(),
        (false, _) => "미발광".into(),
    }
}
