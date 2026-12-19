use crate::error::{Result, SuperPdfError};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use image::GenericImageView;
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref};
use std::io::Write;
use std::path::Path;

pub const A4_WIDTH_PT: f32 = 595.2756;  // 210 mm
pub const A4_HEIGHT_PT: f32 = 841.8898; // 297 mm
pub const DEFAULT_IMAGE_MARGIN_MM: f32 = 25.0; // 2.5 cm top/bottom/left/right

#[inline]
pub fn mm_to_pt(mm: f32) -> f32 {
    mm * 72.0 / 25.4
}

/// Converts PNG / JPG / JPEG / WEBP / BMP / GIF / TIFF bytes to a single-page A4 Portrait PDF
/// fitted proportionally inside `margin_mm` (default 25mm = 2.5cm) on all four sides without distorting aspect ratio.
/// Uses zero-reencoding JPEG passthrough when the input is an unrotated RGB/Gray JPEG.
pub fn convert_image_to_pdf(input_path: &Path, output_pdf: &Path) -> Result<()> {
    let raw_bytes = std::fs::read(input_path)?;
    convert_image_bytes_to_pdf_with_margin(&raw_bytes, output_pdf, DEFAULT_IMAGE_MARGIN_MM)
}

pub fn convert_image_bytes_to_pdf(raw_bytes: &[u8], output_pdf: &Path) -> Result<()> {
    convert_image_bytes_to_pdf_with_margin(raw_bytes, output_pdf, DEFAULT_IMAGE_MARGIN_MM)
}

pub fn convert_image_bytes_to_pdf_with_margin(
    raw_bytes: &[u8],
    output_pdf: &Path,
    margin_mm: f32,
) -> Result<()> {
    let clamped_margin_mm = margin_mm.clamp(0.0, 60.0);

    // Fast path: JPEG lossless passthrough when EXIF orientation == 1
    if is_jpeg(raw_bytes) {
        let orientation = read_jpeg_exif_orientation(raw_bytes).unwrap_or(1);
        if orientation == 1 {
            if let Some((w, h, components)) = read_jpeg_sof_dimensions(raw_bytes) {
                if w > 0 && h > 0 && (components == 1 || components == 3) {
                    let pdf_bytes = build_jpeg_passthrough_pdf(
                        raw_bytes,
                        w,
                        h,
                        components == 1,
                        clamped_margin_mm,
                    );
                    if let Some(parent) = output_pdf.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(output_pdf, pdf_bytes)?;
                    return Ok(());
                }
            }
        }
    }

    // General path: decode with `image`, apply EXIF orientation if JPEG, flatten alpha onto white, Flate-compress RGB.
    let mut img = image::load_from_memory(raw_bytes)
        .map_err(|e| SuperPdfError::Image(format!("이미지를 읽을 수 없습니다: {e}")))?;

    if is_jpeg(raw_bytes) {
        if let Some(orient) = read_jpeg_exif_orientation(raw_bytes) {
            img = apply_exif_orientation(img, orient);
        }
    }

    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err(SuperPdfError::Image("이미지 크기가 0입니다.".into()));
    }

    // Flatten RGBA onto pure white background so transparent PNGs print cleanly on paper
    let rgba = img.to_rgba8();
    let mut rgb_bytes = Vec::with_capacity((w * h * 3) as usize);
    for px in rgba.pixels() {
        let a = px[3] as f32 / 255.0;
        let inv = 1.0 - a;
        let r = (px[0] as f32 * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        let g = (px[1] as f32 * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        let b = (px[2] as f32 * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        rgb_bytes.push(r);
        rgb_bytes.push(g);
        rgb_bytes.push(b);
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&rgb_bytes)?;
    let compressed = encoder.finish()?;

    let pdf_bytes = build_rgb_flate_pdf_with_margin(&compressed, w, h, clamped_margin_mm);
    if let Some(parent) = output_pdf.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output_pdf, pdf_bytes)?;
    Ok(())
}

/// Builds a single-page A4 PDF from raw JPEG bytes without re-encoding.
fn build_jpeg_passthrough_pdf(
    jpeg: &[u8],
    img_w: u32,
    img_h: u32,
    grayscale: bool,
    margin_mm: f32,
) -> Vec<u8> {
    let (page_w, page_h, draw_x, draw_y, draw_w, draw_h) = compute_a4_fit(img_w, img_h, margin_mm);

    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let pages_id = Ref::new(2);
    let page_id = Ref::new(3);
    let image_id = Ref::new(4);
    let content_id = Ref::new(5);

    pdf.catalog(catalog_id).pages(pages_id);
    pdf.pages(pages_id).kids([page_id]).count(1);

    let mut page = pdf.page(page_id);
    page.parent(pages_id);
    page.media_box(Rect::new(0.0, 0.0, page_w, page_h));
    page.contents(content_id);
    page.resources().x_objects().pair(Name(b"Im0"), image_id);
    page.finish();

    let mut xobj = pdf.image_xobject(image_id, jpeg);
    xobj.filter(Filter::DctDecode);
    xobj.width(img_w as i32);
    xobj.height(img_h as i32);
    if grayscale {
        xobj.color_space().device_gray();
    } else {
        xobj.color_space().device_rgb();
    }
    xobj.bits_per_component(8);
    xobj.finish();

    let mut content = Content::new();
    content.save_state();
    content.transform([draw_w, 0.0, 0.0, draw_h, draw_x, draw_y]);
    content.x_object(Name(b"Im0"));
    content.restore_state();
    pdf.stream(content_id, &content.finish());

    pdf.finish()
}

/// Builds a single-page A4 PDF from zlib-compressed 8-bit RGB image data.
pub fn build_rgb_flate_pdf_with_margin(
    compressed_rgb: &[u8],
    img_w: u32,
    img_h: u32,
    margin_mm: f32,
) -> Vec<u8> {
    let (page_w, page_h, draw_x, draw_y, draw_w, draw_h) = compute_a4_fit(img_w, img_h, margin_mm);
    build_rgb_flate_pdf_exact(
        compressed_rgb,
        img_w,
        img_h,
        page_w,
        page_h,
        draw_x,
        draw_y,
        draw_w,
        draw_h,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_rgb_flate_pdf_exact(
    compressed_rgb: &[u8],
    img_w: u32,
    img_h: u32,
    page_w: f32,
    page_h: f32,
    draw_x: f32,
    draw_y: f32,
    draw_w: f32,
    draw_h: f32,
) -> Vec<u8> {
    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let pages_id = Ref::new(2);
    let page_id = Ref::new(3);
    let image_id = Ref::new(4);
    let content_id = Ref::new(5);

    pdf.catalog(catalog_id).pages(pages_id);
    pdf.pages(pages_id).kids([page_id]).count(1);

    let mut page = pdf.page(page_id);
    page.parent(pages_id);
    page.media_box(Rect::new(0.0, 0.0, page_w, page_h));
    page.contents(content_id);
    page.resources().x_objects().pair(Name(b"Im0"), image_id);
    page.finish();

    let mut xobj = pdf.image_xobject(image_id, compressed_rgb);
    xobj.filter(Filter::FlateDecode);
    xobj.width(img_w as i32);
    xobj.height(img_h as i32);
    xobj.color_space().device_rgb();
    xobj.bits_per_component(8);
    xobj.finish();

    let mut content = Content::new();
    content.save_state();
    content.transform([draw_w, 0.0, 0.0, draw_h, draw_x, draw_y]);
    content.x_object(Name(b"Im0"));
    content.restore_state();
    pdf.stream(content_id, &content.finish());

    pdf.finish()
}

/// Computes exact proportional A4 Portrait fit inside uniform `margin_mm` (default 25mm = 2.5cm) margins.
/// Always preserves exact original image aspect ratio (`draw_w / draw_h == img_w / img_h`) and centers the image.
pub fn compute_a4_fit(img_w: u32, img_h: u32, margin_mm: f32) -> (f32, f32, f32, f32, f32, f32) {
    let page_w = A4_WIDTH_PT;
    let page_h = A4_HEIGHT_PT;
    let margin_pt = mm_to_pt(margin_mm);
    let max_w = (page_w - margin_pt * 2.0).max(72.0);
    let max_h = (page_h - margin_pt * 2.0).max(72.0);
    let scale = (max_w / img_w as f32).min(max_h / img_h as f32);
    let draw_w = img_w as f32 * scale;
    let draw_h = img_h as f32 * scale;
    let draw_x = (page_w - draw_w) * 0.5;
    let draw_y = (page_h - draw_h) * 0.5;
    (page_w, page_h, draw_x, draw_y, draw_w, draw_h)
}

fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.len() > 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF
}

fn read_jpeg_sof_dimensions(bytes: &[u8]) -> Option<(u32, u32, u8)> {
    let mut i = 2usize;
    while i + 4 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;

        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }
        if matches!(marker, 0xC0 | 0xC1 | 0xC2) && seg_len >= 9 {
            let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
            let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            let components = bytes[i + 7];
            return Some((w, h, components));
        }
        i += seg_len;
    }
    None
}

fn read_jpeg_exif_orientation(bytes: &[u8]) -> Option<u16> {
    let mut i = 2usize;
    while i + 4 < bytes.len() {
        if bytes[i] != 0xFF {
            break;
        }
        let marker = bytes[i + 1];
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if seg_len < 2 || i + 2 + seg_len > bytes.len() {
            break;
        }
        if marker == 0xE1 && seg_len > 14 {
            let seg = &bytes[i + 4..i + 2 + seg_len];
            if seg.starts_with(b"Exif\0\0") {
                let tiff = &seg[6..];
                if tiff.len() < 8 {
                    return None;
                }
                let little = match &tiff[0..2] {
                    b"II" => true,
                    b"MM" => false,
                    _ => return None,
                };
                let read_u16 = |off: usize| -> Option<u16> {
                    if off + 2 > tiff.len() {
                        return None;
                    }
                    Some(if little {
                        u16::from_le_bytes([tiff[off], tiff[off + 1]])
                    } else {
                        u16::from_be_bytes([tiff[off], tiff[off + 1]])
                    })
                };
                let read_u32 = |off: usize| -> Option<u32> {
                    if off + 4 > tiff.len() {
                        return None;
                    }
                    Some(if little {
                        u32::from_le_bytes([tiff[off], tiff[off + 1], tiff[off + 2], tiff[off + 3]])
                    } else {
                        u32::from_be_bytes([tiff[off], tiff[off + 1], tiff[off + 2], tiff[off + 3]])
                    })
                };
                let ifd0 = read_u32(4)? as usize;
                let count = read_u16(ifd0)? as usize;
                for idx in 0..count {
                    let entry = ifd0 + 2 + idx * 12;
                    let tag = read_u16(entry)?;
                    if tag == 0x0112 {
                        return read_u16(entry + 8);
                    }
                }
            }
        }
        i += 2 + seg_len;
    }
    None
}

fn apply_exif_orientation(img: image::DynamicImage, orient: u16) -> image::DynamicImage {
    match orient {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}
