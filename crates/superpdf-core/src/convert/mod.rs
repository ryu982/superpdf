pub mod builtin_doc;
pub mod doc_export;
pub mod image_conv;
pub mod win_com;

use crate::error::{file_label, Result, SuperPdfError};
use crate::model::{ConversionTier, FileFormat};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct ConversionResult {
    pub format: FileFormat,
    pub tier: ConversionTier,
    pub pdf_path: PathBuf,
    pub content_hash: String,
    pub elapsed_ms: u64,
    pub notice: Option<String>,
}

/// Detects document format via magic bytes first, then falls back to file extension.
pub fn detect_file_format(path: &Path, header: &[u8]) -> Result<FileFormat> {
    if header.starts_with(b"%PDF-") {
        return Ok(FileFormat::Pdf);
    }
    if header.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || (header.len() >= 3 && header[0] == 0xFF && header[1] == 0xD8 && header[2] == 0xFF)
        || (header.len() >= 12 && &header[0..4] == b"RIFF" && &header[8..12] == b"WEBP")
        || header.starts_with(b"GIF87a")
        || header.starts_with(b"GIF89a")
        || header.starts_with(b"BM")
        || header.starts_with(&[0x49, 0x49, 0x2A, 0x00])
        || header.starts_with(&[0x4D, 0x4D, 0x00, 0x2A])
    {
        return Ok(FileFormat::Image);
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    // OLE2 binary header -> .hwp
    if header.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) && ext == "hwp" {
        return Ok(FileFormat::Hwp);
    }

    // ZIP container -> differentiate HWPX vs DOCX
    if header.starts_with(&[0x50, 0x4B, 0x03, 0x04]) {
        if ext == "hwpx" {
            return Ok(FileFormat::Hwpx);
        }
        if ext == "docx" {
            return Ok(FileFormat::Docx);
        }
        if let Ok(file) = std::fs::File::open(path) {
            if let Ok(mut zip) = zip::ZipArchive::new(file) {
                for i in 0..zip.len().min(32) {
                    if let Ok(entry) = zip.by_index(i) {
                        let name = entry.name();
                        if name.starts_with("Contents/section") || name == "version.xml" {
                            return Ok(FileFormat::Hwpx);
                        }
                        if name == "word/document.xml" {
                            return Ok(FileFormat::Docx);
                        }
                    }
                }
            }
        }
    }

    match ext.as_str() {
        "pdf" => Ok(FileFormat::Pdf),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff" => Ok(FileFormat::Image),
        "hwp" => Ok(FileFormat::Hwp),
        "hwpx" => Ok(FileFormat::Hwpx),
        "docx" => Ok(FileFormat::Docx),
        _ => Err(SuperPdfError::UnsupportedFormat(
            path.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string(),
        )),
    }
}

/// Converts any supported file (PDF, Image, HWP, HWPX, DOCX) into a ready-to-use PDF backing file.
/// Native PDFs open directly with zero copy and zero full-file read; non-PDF formats use BLAKE3
/// content hashing so repeat drops & undo/redo are instant.
pub fn ingest_and_convert(
    input_path: &Path,
    cache_dir: &Path,
    prefer_native_com: bool,
    image_margin_mm: f32,
) -> Result<ConversionResult> {
    let start = Instant::now();

    let mut file = std::fs::File::open(input_path)?;
    let mut header = [0u8; 32];
    let n = file.read(&mut header)?;
    let format = detect_file_format(input_path, &header[..n])?;

    // Fast zero-copy path for native PDFs: avoid reading/hashing/copying multi-MB files to %TEMP%.
    if format == FileFormat::Pdf {
        let meta = file.metadata()?;
        let len = meta.len();
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"pdf_direct_v1:");
        hasher.update(input_path.to_string_lossy().as_bytes());
        hasher.update(&len.to_le_bytes());
        hasher.update(&mtime_ns.to_le_bytes());
        hasher.update(&header[..n]);
        let hash = hasher.finalize().to_hex().to_string();

        return Ok(ConversionResult {
            format,
            tier: ConversionTier::NativePdf,
            pdf_path: input_path.to_path_buf(),
            content_hash: hash,
            elapsed_ms: start.elapsed().as_millis() as u64,
            notice: None,
        });
    }

    drop(file);
    // Word would ask for the password in a window of its own, with every document behind this one waiting
    if format == FileFormat::Docx
        && cfb::open(input_path).is_ok_and(|package| package.is_stream("/EncryptedPackage"))
    {
        return Err(SuperPdfError::EncryptedFile(file_label(input_path)));
    }
    std::fs::create_dir_all(cache_dir)?;

    // Compute BLAKE3 content hash (include layout spec for images so changing margin invalidates cache)
    let full_bytes = std::fs::read(input_path)?;
    let hash = if format == FileFormat::Image {
        let mut hasher = blake3::Hasher::new();
        hasher.update(format!("img_a4_portrait_m{:.1}_v2:", image_margin_mm).as_bytes());
        hasher.update(&full_bytes);
        hasher.finalize().to_hex().to_string()
    } else {
        blake3::hash(&full_bytes).to_hex().to_string()
    };

    let cached_pdf = cache_dir.join(format!("{hash}.pdf"));
    let meta_path = cache_dir.join(format!("{hash}.tier"));
    if cached_pdf.exists() {
        let tier = std::fs::read_to_string(&meta_path)
            .ok()
            .and_then(|s| serde_json::from_str::<ConversionTier>(&s).ok())
            .unwrap_or(ConversionTier::BuiltinRust);
        return Ok(ConversionResult {
            format,
            tier,
            pdf_path: cached_pdf,
            content_hash: hash,
            elapsed_ms: start.elapsed().as_millis() as u64,
            notice: Some("캐시에서 즉시 불러옴".into()),
        });
    }

    let (tier, notice) = match format {
        FileFormat::Image => {
            image_conv::convert_image_bytes_to_pdf_with_margin(
                &full_bytes,
                &cached_pdf,
                image_margin_mm,
            )?;
            (ConversionTier::ImageLossless, None)
        }
        FileFormat::Hwp => {
            if prefer_native_com && win_com::detect_hancom_installed() {
                match win_com::convert_hwp_via_hancom_com(input_path, &cached_pdf) {
                    Ok(()) => (ConversionTier::WindowsHancomCom, None),
                    Err(com_err) => {
                        builtin_doc::convert_hwp_builtin(input_path, &cached_pdf)?;
                        (
                            ConversionTier::BuiltinRust,
                            Some(format!("한글 COM 실패로 내장 엔진 자동 전환 ({com_err})")),
                        )
                    }
                }
            } else {
                builtin_doc::convert_hwp_builtin(input_path, &cached_pdf)?;
                (
                    ConversionTier::BuiltinRust,
                    Some("내장 Rust 엔진으로 변환됨 · 미리보기에서 서식을 확인하세요.".into()),
                )
            }
        }
        FileFormat::Hwpx => {
            if prefer_native_com && win_com::detect_hancom_installed() {
                match win_com::convert_hwp_via_hancom_com(input_path, &cached_pdf) {
                    Ok(()) => (ConversionTier::WindowsHancomCom, None),
                    Err(com_err) => {
                        builtin_doc::convert_hwpx_builtin(input_path, &cached_pdf)?;
                        (
                            ConversionTier::BuiltinRust,
                            Some(format!("한글 COM 실패로 내장 엔진 자동 전환 ({com_err})")),
                        )
                    }
                }
            } else {
                builtin_doc::convert_hwpx_builtin(input_path, &cached_pdf)?;
                (
                    ConversionTier::BuiltinRust,
                    Some("내장 Rust 엔진으로 변환됨 · 미리보기에서 서식을 확인하세요.".into()),
                )
            }
        }
        FileFormat::Docx => {
            if prefer_native_com && win_com::detect_word_installed() {
                match win_com::convert_docx_via_word_com(input_path, &cached_pdf) {
                    Ok(()) => (ConversionTier::WindowsWordCom, None),
                    Err(com_err) => {
                        if win_com::find_libreoffice_binary().is_some()
                            && win_com::convert_via_libreoffice(input_path, &cached_pdf).is_ok()
                        {
                            (ConversionTier::LibreOffice, None)
                        } else {
                            builtin_doc::convert_docx_builtin(input_path, &cached_pdf)?;
                            (
                                ConversionTier::BuiltinRust,
                                Some(format!("MS Word COM 실패로 내장 엔진 자동 전환 ({com_err})")),
                            )
                        }
                    }
                }
            } else if win_com::find_libreoffice_binary().is_some()
                && win_com::convert_via_libreoffice(input_path, &cached_pdf).is_ok()
            {
                (ConversionTier::LibreOffice, None)
            } else {
                builtin_doc::convert_docx_builtin(input_path, &cached_pdf)?;
                (
                    ConversionTier::BuiltinRust,
                    Some("내장 Rust 엔진으로 변환됨 · 미리보기에서 서식을 확인하세요.".into()),
                )
            }
        }
        FileFormat::Pdf => unreachable!(),
    };

    if let Ok(tier_json) = serde_json::to_string(&tier) {
        let _ = std::fs::write(&meta_path, tier_json);
    }

    Ok(ConversionResult {
        format,
        tier,
        pdf_path: cached_pdf,
        content_hash: hash,
        elapsed_ms: start.elapsed().as_millis() as u64,
        notice,
    })
}
