use crate::convert::image_conv::DEFAULT_IMAGE_MARGIN_MM;
use crate::convert::{builtin_doc, doc_export, ingest_and_convert, win_com};
use crate::error::{file_label, Result, SuperPdfError};
use crate::history::{HistoryEntry, HistoryManager};
use crate::model::{
    format_evidence_label, BookmarkItem, CompressionPreset, CorporateFooter, DocumentTab,
    DropTargetMode, EditLayer, EngineCapabilities, ExportDocFormat, ExportOptions, ExportReport,
    FileFormat, NormalizedRect, PageNode, PageRole, PiiMatch, RegisteredStamp, SearchHit,
    SelectedExportReport, SiblingImageNav, SourceDocument, WorkspaceSnapshot,
};
use crate::pdf_ops::{
    self, export_tab_to_pdf, extract_tab_text, inspect_pdf, parse_page_range_expr,
};
use crate::pii::scan_text_for_pii;
use crate::render::{file_stat, is_unchanged, PdfRenderer};
use crate::stamps;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

pub struct PreparedFile {
    pub orig_path: PathBuf,
    pub conv: crate::convert::ConversionResult,
    pub page_count: u32,
    pub dims: Vec<(f32, f32)>,
    /// Size and time of the original file just before it was read.
    pub file_stat: (u64, u128),
    /// Place of a standalone image among the images in its folder.
    pub sibling_nav: Option<SiblingImageNav>,
}

/// A tab removed from one window session so it can be moved losslessly into another window
/// sharing the same `PdfRenderer` without re-converting files or dropping cached tiles.
pub struct TransferredTab {
    pub tab: DocumentTab,
    pub sources: HashMap<String, SourceDocument>,
}

/// Private copy of a source PDF, made before the original file is overwritten.
pub struct SourceBackup {
    source_id: String,
    original: PathBuf,
    copy: PathBuf,
}

impl SourceBackup {
    pub fn create(&self) -> Result<()> {
        if let Some(dir) = self.copy.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::copy(&self.original, &self.copy)?;
        Ok(())
    }
}

/// Deletes what only earlier runs needed: documents as they were before being saved over, with everything that was
/// blacked out since, pasted pictures, and files made for printing and exporting.
pub fn remove_old_copies(cache_dir: &Path) {
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let copies = ["orig_backing_", "paste_", "print_job_", "sel_export_"];
    for (folder, names) in [
        (cache_dir, &copies[..]),
        (std::env::temp_dir().as_path(), &["superpdf_com_"]),
    ] {
        for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = file.file_name();
            if !names
                .iter()
                .any(|start| name.to_string_lossy().starts_with(start))
            {
                continue;
            }
            // A copy has the time of change of its original
            let made = file.metadata().and_then(|about| about.created());
            if made.is_ok_and(|made| made.elapsed().is_ok_and(|age| age > day)) {
                let path = file.path();
                let _ = if path.is_dir() {
                    std::fs::remove_dir_all(path)
                } else {
                    std::fs::remove_file(path)
                };
            }
        }
    }
}

/// Keeps pasted data as a file to convert it from. The folder around it is what makes it unique: the file itself has
/// the plain name, which the tab, error messages and the saved PDF take over.
pub fn write_pasted_file(cache_dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    let folder = cache_dir.join(format!("paste_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&folder)?;
    let safe_name = name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_");
    let file = folder.join(safe_name);
    std::fs::write(&file, bytes)?;
    Ok(file)
}

/// The standalone image a quick-viewer tab shows, taken out of the session so that listing its folder
/// and converting the next image do not hold the session lock.
pub struct ViewerImage {
    path: PathBuf,
    name: String,
    cache_dir: PathBuf,
    prefer_native_com: bool,
    image_margin_mm: f32,
    renderer: Arc<PdfRenderer>,
}

impl ViewerImage {
    /// Converts the image `delta` places away in the same folder (natural order, wrapping around).
    pub fn step(&self, delta: i32) -> Result<Option<PreparedFile>> {
        let siblings = list_sibling_images(&self.path);
        if siblings.len() <= 1 {
            return Ok(None);
        }
        let next = (self.index_in(&siblings) as i64 + delta as i64)
            .rem_euclid(siblings.len() as i64) as usize;
        self.prepare(&siblings, next).map(Some)
    }

    /// Deletes the image with `delete_fn`, then converts the one that takes its place, if any is left.
    pub fn delete_and_step<F>(&self, delete_fn: F) -> Result<Option<PreparedFile>>
    where
        F: FnOnce(&Path) -> std::result::Result<(), String>,
    {
        let mut siblings = list_sibling_images(&self.path);
        let deleted = self.index_in(&siblings);
        delete_fn(&self.path)
            .map_err(|msg| SuperPdfError::Image(format!("이미지 삭제 실패: {msg}")))?;
        if siblings.len() <= 1 {
            return Ok(None);
        }
        siblings.remove(deleted);
        let next = deleted.min(siblings.len() - 1);
        self.prepare(&siblings, next).map(Some)
    }

    fn index_in(&self, siblings: &[PathBuf]) -> usize {
        siblings
            .iter()
            .position(|p| paths_equal_ci(p, &self.path))
            .unwrap_or(0)
    }

    fn prepare(&self, siblings: &[PathBuf], index: usize) -> Result<PreparedFile> {
        let mut file = prepare_file(
            &siblings[index],
            &self.cache_dir,
            self.prefer_native_com,
            self.image_margin_mm,
            &self.renderer,
        )?;
        file.sibling_nav = sibling_nav(siblings, &siblings[index]);
        Ok(file)
    }
}

/// Snapshot of everything needed to export selected pages to PDF / HWP / HWPX / DOCX
/// without holding the `WorkspaceSession` mutex during PDFium or Office COM work.
pub struct SelectedExportJob {
    pub temp_tab: DocumentTab,
    pub sources: HashMap<String, SourceDocument>,
    pub cache_dir: PathBuf,
    pub stamps_dir: PathBuf,
    pub renderer: Arc<PdfRenderer>,
    pub prefer_native_com: bool,
    pub format: ExportDocFormat,
    pub output_path: PathBuf,
    pub strip_metadata: bool,
    pub normalize_a4: bool,
    pub compression: CompressionPreset,
    pub corporate_footer: Option<CorporateFooter>,
}

fn collect_pages_visual_content(
    temp_tab: &DocumentTab,
    sources: &HashMap<String, SourceDocument>,
    renderer: &PdfRenderer,
    stamps_dir: &Path,
) -> Result<Vec<doc_export::ExportPageContent>> {
    let mut out = Vec::with_capacity(temp_tab.pages.len());
    for p in &temp_tab.pages {
        let src = sources
            .get(&p.source_id)
            .ok_or_else(|| SuperPdfError::NotFound(p.source_id.clone()))?;
        let (eff_w_pt, eff_h_pt) = if p.rotation % 180 == 90 {
            (p.height_pt.max(72.0), p.width_pt.max(72.0))
        } else {
            (p.width_pt.max(72.0), p.height_pt.max(72.0))
        };

        let fallback_text = pdf_ops::readable_text(p, &src.pdf_backing_path, renderer);

        let (png_bytes, img_px) = if renderer.is_available() {
            let target_w = ((eff_w_pt / 72.0) * 180.0).round().clamp(900.0, 2200.0) as u32;
            match pdf_ops::render_composited_page_png(
                p,
                &src.pdf_backing_path,
                target_w,
                None,
                renderer,
                Some(stamps_dir),
            ) {
                Ok((png, w, h)) => (Some(png), Some((w, h))),
                Err(_) => (None, None),
            }
        } else {
            (None, None)
        };

        out.push(doc_export::ExportPageContent {
            width_pt: eff_w_pt,
            height_pt: eff_h_pt,
            png_bytes,
            img_px,
            fallback_text,
        });
    }
    Ok(out)
}

/// Executes a prepared `SelectedExportJob` into PDF, DOCX, HWPX, or HWP.
/// Preserves exact selected page order, rotations, mosaics, redactions, stamps, and evidence numbers!
pub fn run_selected_pages_export(job: SelectedExportJob) -> Result<SelectedExportReport> {
    let start = std::time::Instant::now();
    let page_count = job.temp_tab.pages.len();
    if page_count == 0 {
        return Err(SuperPdfError::EmptyDocument);
    }

    if job.format == ExportDocFormat::Pdf {
        let opts = ExportOptions {
            output_path: job.output_path.clone(),
            strip_metadata: job.strip_metadata,
            normalize_a4: job.normalize_a4,
            compression: job.compression,
            redact_dpi: 240,
            include_brief: true,
            corporate_footer: job.corporate_footer.clone(),
        };
        let rep = export_tab_to_pdf(
            &job.temp_tab,
            &job.sources,
            &opts,
            &job.renderer,
            Some(&job.stamps_dir),
        )?;
        return Ok(SelectedExportReport {
            output_path: rep.output_path,
            format: ExportDocFormat::Pdf,
            page_count: rep.page_count,
            file_size_bytes: rep.file_size_bytes,
            engine: "SuperPDF 벡터/보안 PDF 엔진".into(),
            elapsed_ms: start.elapsed().as_millis() as u64,
        });
    }

    // For DOCX / HWPX / HWP: first build a crisp subset PDF with all mosaics, redactions,
    // stamps, evidence numbers, rotations, and footers cleanly baked in!
    std::fs::create_dir_all(&job.cache_dir)?;
    let tmp_subset_pdf = job
        .cache_dir
        .join(format!("sel_export_{}.pdf", Uuid::new_v4()));
    let subset_opts = ExportOptions {
        output_path: tmp_subset_pdf.clone(),
        strip_metadata: job.strip_metadata,
        normalize_a4: job.normalize_a4,
        compression: CompressionPreset::Original,
        redact_dpi: 240,
        include_brief: true,
        corporate_footer: job.corporate_footer.clone(),
    };
    let subset_res = export_tab_to_pdf(
        &job.temp_tab,
        &job.sources,
        &subset_opts,
        &job.renderer,
        Some(&job.stamps_dir),
    );
    if let Err(e) = subset_res {
        let _ = std::fs::remove_file(&tmp_subset_pdf);
        return Err(e);
    }

    let engine_used: Result<String> = match job.format {
        ExportDocFormat::Pdf => unreachable!(),
        ExportDocFormat::Docx => {
            // Use SuperPDF's pure-Rust OOXML DOCX engine directly (~150ms, zero Word PDF-reflow modal
            // dialog hangs, zero orphaned WINWORD.EXE processes, 100% exact layout/mosaic/stamp fidelity!)
            collect_pages_visual_content(
                &job.temp_tab,
                &job.sources,
                &job.renderer,
                &job.stamps_dir,
            )
            .and_then(|pages| {
                doc_export::export_pages_to_docx_builtin(&pages, &job.output_path)?;
                Ok("SuperPDF 내장 DOCX 엔진".into())
            })
        }
        ExportDocFormat::Hwpx => {
            let mut engine: Option<String> = None;
            if job.prefer_native_com && win_com::detect_hancom_installed() {
                if win_com::convert_file_via_hancom_com(
                    &tmp_subset_pdf,
                    "PDF",
                    &job.output_path,
                    "HWPX",
                )
                .is_ok()
                {
                    engine = Some("한컴오피스 COM".into());
                } else {
                    // Secondary Hancom COM path via built-in DOCX -> HWPX
                    let tmp_docx = job
                        .cache_dir
                        .join(format!("sel_export_bridge_{}.docx", Uuid::new_v4()));
                    if let Ok(pages) = collect_pages_visual_content(
                        &job.temp_tab,
                        &job.sources,
                        &job.renderer,
                        &job.stamps_dir,
                    ) {
                        if doc_export::export_pages_to_docx_builtin(&pages, &tmp_docx).is_ok()
                            && win_com::convert_file_via_hancom_com(
                                &tmp_docx,
                                "OOXML",
                                &job.output_path,
                                "HWPX",
                            )
                            .is_ok()
                        {
                            engine = Some("한컴오피스 COM (DOCX 브리지)".into());
                        }
                    }
                    let _ = std::fs::remove_file(&tmp_docx);
                }
            }

            if let Some(eng) = engine {
                Ok(eng)
            } else {
                collect_pages_visual_content(
                    &job.temp_tab,
                    &job.sources,
                    &job.renderer,
                    &job.stamps_dir,
                )
                .and_then(|pages| {
                    doc_export::export_pages_to_hwpx_builtin(&pages, &job.output_path)?;
                    Ok("SuperPDF 내장 HWPX 엔진".into())
                })
            }
        }
        ExportDocFormat::Hwp => {
            if !win_com::detect_hancom_installed() {
                Err(SuperPdfError::Conversion {
                    format: "HWP".into(),
                    message: "HWP(.hwp) 내보내기는 한컴오피스 한글이 설치된 환경에서 지원됩니다. 한글이 없는 PC에서는 HWPX(.hwpx)로 내보내시면 한글에서 동일하게 열 수 있습니다.".into(),
                })
            } else if win_com::convert_file_via_hancom_com(
                &tmp_subset_pdf,
                "PDF",
                &job.output_path,
                "HWP",
            )
            .is_ok()
            {
                Ok("한컴오피스 COM".into())
            } else {
                // Fallback bridge: build visual DOCX -> open in Hancom COM -> SaveAs HWP
                let tmp_docx = job
                    .cache_dir
                    .join(format!("sel_export_bridge_{}.docx", Uuid::new_v4()));
                let bridge_res = collect_pages_visual_content(
                    &job.temp_tab,
                    &job.sources,
                    &job.renderer,
                    &job.stamps_dir,
                )
                .and_then(|pages| {
                    doc_export::export_pages_to_docx_builtin(&pages, &tmp_docx)?;
                    win_com::convert_file_via_hancom_com(
                        &tmp_docx,
                        "OOXML",
                        &job.output_path,
                        "HWP",
                    )?;
                    Ok("한컴오피스 COM (레이아웃 보존)".into())
                });
                let _ = std::fs::remove_file(&tmp_docx);
                bridge_res
            }
        }
    };

    job.renderer.evict_document(&tmp_subset_pdf);
    let _ = std::fs::remove_file(&tmp_subset_pdf);

    let engine = engine_used?;
    let file_size_bytes = std::fs::metadata(&job.output_path)
        .map(|m| m.len())
        .unwrap_or(0);

    Ok(SelectedExportReport {
        output_path: job.output_path,
        format: job.format,
        page_count,
        file_size_bytes,
        engine,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

/// Converts and inspects files without locking `WorkspaceSession`.
/// Uses PDFium's zero-parse page size inspection (`FPDF_GetPageSizeByIndexF`) when available,
/// falling back to `lopdf` only when PDFium is unavailable: a file PDFium cannot open would show blank pages.
pub fn prepare_ingest_files(
    paths: &[PathBuf],
    cache_dir: &Path,
    prefer_native_com: bool,
    image_margin_mm: f32,
    renderer: &PdfRenderer,
) -> Result<Vec<PreparedFile>> {
    let prepare = |path: &PathBuf| {
        prepare_file(
            path,
            cache_dir,
            prefer_native_com,
            image_margin_mm,
            renderer,
        )
    };

    if let [path] = paths {
        let mut file = prepare(path)?;
        // Ignore ephemeral pasted clipboard files inside cache dir
        if file.conv.format == FileFormat::Image && !path.starts_with(cache_dir) {
            file.sibling_nav = sibling_nav(&list_sibling_images(path), path);
        }
        return Ok(vec![file]);
    }

    let converted: Vec<Result<PreparedFile>> = paths.par_iter().map(prepare).collect();
    converted.into_iter().collect()
}

fn prepare_file(
    path: &Path,
    cache_dir: &Path,
    prefer_native_com: bool,
    image_margin_mm: f32,
    renderer: &PdfRenderer,
) -> Result<PreparedFile> {
    let damaged = || SuperPdfError::Damaged(file_label(path));
    let prepare = || -> Result<PreparedFile> {
        let file_stat = file_stat(path);
        let conv = ingest_and_convert(path, cache_dir, prefer_native_com, image_margin_mm)
            .map_err(|e| match e {
                // What a parser stumbled over, in English, is of no use to the reader
                SuperPdfError::Conversion { .. } | SuperPdfError::Image(_) => damaged(),
                SuperPdfError::Io(io) if io.raw_os_error().is_none() => damaged(),
                e => e,
            })?;
        let (page_count, dims) = match renderer.inspect_pdf(&conv.pdf_path) {
            Err(SuperPdfError::RendererUnavailable(_)) => inspect_pdf(&conv.pdf_path)?,
            Err(_) if conv.pdf_path != path => {
                // Kept from a conversion that was cut short: the document itself is fine and is converted anew
                let _ = std::fs::remove_file(&conv.pdf_path);
                return Err(SuperPdfError::Conversion {
                    format: "PDF".into(),
                    message: "이전 변환이 도중에 끊겼습니다. 다시 열어 주세요.".into(),
                });
            }
            inspected => inspected?,
        };
        if page_count == 0 {
            return Err(damaged());
        }
        Ok(PreparedFile {
            orig_path: path.to_path_buf(),
            conv,
            page_count,
            dims,
            file_stat,
            sibling_nav: None,
        })
    };
    // A parser that panics on a damaged file counts as a file that cannot be opened
    catch_unwind(AssertUnwindSafe(prepare)).unwrap_or_else(|_| Err(damaged()))
}

pub struct WorkspaceSession {
    cache_dir: PathBuf,
    stamps_dir: PathBuf,
    prefer_native_com: bool,
    image_margin_mm: f32,
    sources: HashMap<String, SourceDocument>,
    tabs: Vec<DocumentTab>,
    active_tab_id: Option<String>,
    history: HistoryManager,
    renderer: Arc<PdfRenderer>,
    capabilities: EngineCapabilities,
    last_status: Option<String>,
    converting: usize,
    open_failures: Vec<String>,
}

impl WorkspaceSession {
    pub fn new(cache_dir: PathBuf, extra_pdfium_dirs: &[PathBuf]) -> Self {
        let stamps_dir = cache_dir.join("stamps");
        Self::with_stamps_dir(cache_dir, stamps_dir, extra_pdfium_dirs)
    }

    pub fn with_stamps_dir(
        cache_dir: PathBuf,
        stamps_dir: PathBuf,
        extra_pdfium_dirs: &[PathBuf],
    ) -> Self {
        let renderer = Arc::new(PdfRenderer::new(extra_pdfium_dirs));
        Self::with_renderer_and_stamps_dir(cache_dir, stamps_dir, renderer)
    }

    pub fn with_renderer_and_stamps_dir(
        cache_dir: PathBuf,
        stamps_dir: PathBuf,
        renderer: Arc<PdfRenderer>,
    ) -> Self {
        let capabilities = EngineCapabilities {
            pdfium_available: renderer.is_available(),
            hancom_com_available: win_com::detect_hancom_installed(),
            word_com_available: win_com::detect_word_installed(),
            libreoffice_available: win_com::find_libreoffice_binary().is_some(),
            korean_font_available: builtin_doc::find_korean_truetype_font().is_some(),
            platform: std::env::consts::OS.to_string(),
        };

        Self {
            cache_dir,
            stamps_dir,
            prefer_native_com: true,
            image_margin_mm: DEFAULT_IMAGE_MARGIN_MM,
            sources: HashMap::new(),
            tabs: Vec::new(),
            active_tab_id: None,
            history: HistoryManager::default(),
            renderer,
            capabilities,
            last_status: None,
            converting: 0,
            open_failures: Vec::new(),
        }
    }

    /// Copy of one tab and its sources that shares the renderer. Searching, scanning or writing a large
    /// document runs on the copy, so the live session is locked only for as long as this clone takes.
    pub fn detach_tab(&self, tab_id: &str) -> Result<WorkspaceSession> {
        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?
            .clone();
        let used: HashSet<&str> = tab.pages.iter().map(|p| p.source_id.as_str()).collect();
        let sources = self
            .sources
            .iter()
            .filter(|(id, _)| used.contains(id.as_str()))
            .map(|(id, src)| (id.clone(), src.clone()))
            .collect();
        Ok(Self {
            cache_dir: self.cache_dir.clone(),
            stamps_dir: self.stamps_dir.clone(),
            prefer_native_com: self.prefer_native_com,
            image_margin_mm: self.image_margin_mm,
            sources,
            active_tab_id: Some(tab.id.clone()),
            tabs: vec![tab],
            history: HistoryManager::default(),
            renderer: Arc::clone(&self.renderer),
            capabilities: self.capabilities.clone(),
            last_status: None,
            converting: 0,
            open_failures: Vec::new(),
        })
    }

    /// Creates an empty session sharing this session's `PdfRenderer`, cache, stamps, and conversion settings.
    pub fn empty_clone_config(&self) -> WorkspaceSession {
        Self {
            cache_dir: self.cache_dir.clone(),
            stamps_dir: self.stamps_dir.clone(),
            prefer_native_com: self.prefer_native_com,
            image_margin_mm: self.image_margin_mm,
            sources: HashMap::new(),
            tabs: Vec::new(),
            active_tab_id: None,
            history: HistoryManager::default(),
            renderer: Arc::clone(&self.renderer),
            capabilities: self.capabilities.clone(),
            last_status: None,
            converting: 0,
            open_failures: Vec::new(),
        }
    }

    /// Creates a new window session pre-populated with a transferred tab, sharing the live `PdfRenderer`.
    pub fn new_from_transferred_tab(&self, transferred: TransferredTab) -> WorkspaceSession {
        let active_id = transferred.tab.id.clone();
        Self {
            cache_dir: self.cache_dir.clone(),
            stamps_dir: self.stamps_dir.clone(),
            prefer_native_com: self.prefer_native_com,
            image_margin_mm: self.image_margin_mm,
            sources: transferred.sources,
            tabs: vec![transferred.tab],
            active_tab_id: Some(active_id),
            history: HistoryManager::default(),
            renderer: Arc::clone(&self.renderer),
            capabilities: self.capabilities.clone(),
            last_status: None,
            converting: 0,
            open_failures: Vec::new(),
        }
    }

    /// Removes a tab and returns it alongside its referenced `SourceDocument`s without evicting
    /// anything from the shared `PdfRenderer` cache (so the receiving window paints instantly).
    pub fn take_tab(&mut self, tab_id: &str) -> Result<TransferredTab> {
        let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return Err(SuperPdfError::NotFound(tab_id.into()));
        };
        let tab = self.tabs.remove(pos);
        if self.active_tab_id.as_deref() == Some(tab_id) {
            self.active_tab_id = self
                .tabs
                .get(pos.saturating_sub(1))
                .or_else(|| self.tabs.first())
                .map(|t| t.id.clone());
        }
        let used: HashSet<&str> = tab.pages.iter().map(|p| p.source_id.as_str()).collect();
        let sources: HashMap<String, SourceDocument> = self
            .sources
            .iter()
            .filter(|(id, _)| used.contains(id.as_str()))
            .map(|(id, src)| (id.clone(), src.clone()))
            .collect();
        self.prune_unused_sources_internal(None, false);
        self.last_status = None;
        Ok(TransferredTab { tab, sources })
    }

    /// Inserts a tab transferred from another window into this session and makes it active.
    pub fn receive_tab(
        &mut self,
        transferred: TransferredTab,
        insert_at: Option<usize>,
    ) -> WorkspaceSnapshot {
        for (id, src) in transferred.sources {
            self.sources.entry(id).or_insert(src);
        }
        let tab_id = transferred.tab.id.clone();
        let pos = insert_at
            .map(|i| i.min(self.tabs.len()))
            .unwrap_or(self.tabs.len());
        self.tabs.insert(pos, transferred.tab);
        self.active_tab_id = Some(tab_id);
        self.last_status = None;
        self.snapshot()
    }

    /// Returns all backing PDF paths referenced by sources currently held in this session.
    pub fn backing_pdf_paths(&self) -> HashSet<PathBuf> {
        self.sources
            .values()
            .map(|s| s.pdf_backing_path.clone())
            .collect()
    }

    pub fn ingest_params(&self) -> (PathBuf, bool, f32, Arc<PdfRenderer>) {
        (
            self.cache_dir.clone(),
            self.prefer_native_com,
            self.image_margin_mm,
            Arc::clone(&self.renderer),
        )
    }

    pub fn stamps_dir(&self) -> &Path {
        &self.stamps_dir
    }

    pub fn list_stamps(&self) -> Vec<RegisteredStamp> {
        stamps::list_stamps(&self.stamps_dir)
    }

    pub fn register_stamp_from_file(
        &self,
        image_path: &Path,
        name: Option<String>,
        remove_white_bg: bool,
        default_size_mm: f32,
    ) -> Result<RegisteredStamp> {
        stamps::register_stamp_from_file(
            &self.stamps_dir,
            image_path,
            name,
            remove_white_bg,
            default_size_mm,
        )
    }

    pub fn register_stamp_from_bytes(
        &self,
        raw_bytes: &[u8],
        name: String,
        remove_white_bg: bool,
        default_size_mm: f32,
    ) -> Result<RegisteredStamp> {
        stamps::register_stamp_from_bytes(
            &self.stamps_dir,
            raw_bytes,
            name,
            remove_white_bg,
            default_size_mm,
        )
    }

    pub fn delete_stamp(&self, stamp_id: &str) -> Result<Vec<RegisteredStamp>> {
        stamps::delete_stamp(&self.stamps_dir, stamp_id)
    }

    pub fn set_prefer_native_com(&mut self, prefer: bool) {
        self.prefer_native_com = prefer;
    }

    pub fn set_image_margin_mm(&mut self, margin_mm: f32) {
        self.image_margin_mm = margin_mm.clamp(0.0, 60.0);
    }

    pub fn renderer(&self) -> Arc<PdfRenderer> {
        Arc::clone(&self.renderer)
    }

    pub fn capabilities(&self) -> &EngineCapabilities {
        &self.capabilities
    }

    pub fn snapshot(&self) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            tabs: self.tabs.clone(),
            active_tab_id: self.active_tab_id.clone(),
            can_undo: self.history.can_undo(),
            can_redo: self.history.can_redo(),
            capabilities: self.capabilities.clone(),
            last_status: self.last_status.clone(),
            converting: self.converting,
            open_failures: self.open_failures.clone(),
        }
    }

    /// Counts documents about to be converted by Hancom or Word, so that the window can say so.
    pub fn begin_converting(&mut self, count: usize) {
        self.converting += count;
        self.last_status = None;
    }

    /// Opens a converted document in a tab of its own. While others are still being converted the tab in view
    /// stays, so the window does not jump from one to the next.
    pub fn finish_converting(&mut self, path: &Path, prepared: Result<Vec<PreparedFile>>) {
        self.converting -= 1;
        let in_view = self.active_tab_id.clone().filter(|_| self.converting > 0);
        self.open_in_new_tab(path, prepared);
        if in_view.is_some() {
            self.active_tab_id = in_view;
        }
    }

    /// Opens a file handed over by Explorer in a tab of its own, or keeps the reason why it cannot be opened for
    /// the window to show: nobody waits for the result there.
    pub fn open_in_new_tab(&mut self, path: &Path, prepared: Result<Vec<PreparedFile>>) {
        let opened = prepared.and_then(|p| self.commit_prepared_files(p, DropTargetMode::NewTab));
        let Err(error) = opened else {
            return;
        };
        // Otherwise the success message of the file opened before would come up again
        self.last_status = None;
        // Some errors end with the name, which comes first here
        let (name, error) = (file_label(path), error.to_string());
        let reason = error.strip_suffix(&format!(": {name}")).unwrap_or(&error);
        let failure = format!("{name} — {reason}");
        if !self.open_failures.contains(&failure) {
            self.open_failures.push(failure);
        }
    }

    pub fn dismiss_open_failures(&mut self) -> WorkspaceSnapshot {
        self.open_failures.clear();
        self.last_status = None;
        self.snapshot()
    }

    pub fn resolve_source_pdf(&self, source_id: &str) -> Option<&Path> {
        self.sources
            .get(source_id)
            .map(|s| s.pdf_backing_path.as_path())
    }

    /// Collects unique existing original disk file paths for currently open tabs
    /// (with the active tab placed last so reopening restores active focus).
    pub fn open_original_file_paths(&self) -> Vec<PathBuf> {
        let mut seen = std::collections::HashSet::<String>::new();
        let mut ordered_tabs: Vec<&DocumentTab> = self
            .tabs
            .iter()
            .filter(|t| self.active_tab_id.as_deref() != Some(t.id.as_str()))
            .collect();
        if let Some(active_id) = self.active_tab_id.as_deref() {
            if let Some(active) = self.tabs.iter().find(|t| t.id == active_id) {
                ordered_tabs.push(active);
            }
        }

        let mut out = Vec::new();
        for tab in ordered_tabs {
            let Some(first_page) = tab.pages.first() else {
                continue;
            };
            let Some(src) = self.sources.get(&first_page.source_id) else {
                continue;
            };
            if !src.original_path.is_file() {
                continue;
            }
            // Skip internal temp conversion/cache files so we only reopen real user documents
            if src.original_path.starts_with(&self.cache_dir) {
                continue;
            }
            let key = src.original_path.to_string_lossy().to_ascii_lowercase();
            if seen.insert(key) {
                out.push(src.original_path.clone());
            }
        }
        out
    }

    /// The folder a save dialog opens in: where the document is saved or, until then, where the last file in it is.
    pub fn save_dir(&self, tab_id: &str) -> Option<&Path> {
        let tab = self.tabs.iter().find(|t| t.id == tab_id)?;
        let files = tab
            .pages
            .iter()
            .rev()
            .filter_map(|p| self.sources.get(&p.source_id))
            .map(|src| &src.original_path);
        // Pasted pictures and files opened from an archive or e-mail lie there: a document saved there may get lost
        let is_temporary = |path: &Path| {
            path.starts_with(&self.cache_dir)
                || path.iter().any(|part| part.eq_ignore_ascii_case("AppData"))
        };
        tab.save_path
            .iter()
            .chain(files)
            .find(|path| !is_temporary(path))?
            .parent()
    }

    pub fn get_page_node(&self, tab_id: &str, node_id: &str) -> Option<&PageNode> {
        self.tabs
            .iter()
            .find(|t| t.id == tab_id)?
            .pages
            .iter()
            .find(|p| p.node_id == node_id)
    }

    /// Parallel multi-file drag-and-drop ingestion (PDF, Image, HWP, HWPX, DOCX).
    pub fn ingest_files(
        &mut self,
        paths: &[PathBuf],
        target_mode: DropTargetMode,
    ) -> Result<WorkspaceSnapshot> {
        if paths.is_empty() {
            return Ok(self.snapshot());
        }

        let prepared = prepare_ingest_files(
            paths,
            &self.cache_dir,
            self.prefer_native_com,
            self.image_margin_mm,
            &self.renderer,
        )?;
        self.commit_prepared_files(prepared, target_mode)
    }

    /// Commits files to `tab_id`, the tab in view when their conversion began: the reader may be in another document
    /// by now. If the tab was closed meanwhile they are opened in one of their own.
    pub fn commit_to_tab(
        &mut self,
        tab_id: Option<&str>,
        prepared: Vec<PreparedFile>,
        target_mode: DropTargetMode,
    ) -> Result<WorkspaceSnapshot> {
        let target_mode = match tab_id {
            Some(id) if self.set_active_tab(id).is_ok() => target_mode,
            _ => DropTargetMode::NewTab,
        };
        self.commit_prepared_files(prepared, target_mode)
    }

    /// Commits already-prepared files into the workspace session (fast in-memory step).
    pub fn commit_prepared_files(
        &mut self,
        prepared: Vec<PreparedFile>,
        target_mode: DropTargetMode,
    ) -> Result<WorkspaceSnapshot> {
        if prepared.is_empty() {
            return Ok(self.snapshot());
        }
        let file_count = prepared.len();

        self.push_undo("파일 추가");

        let mut new_nodes: Vec<PageNode> = Vec::new();
        let mut first_title: Option<String> = None;
        let mut first_orig_info: Option<(PathBuf, FileFormat)> = None;
        let mut total_ms = 0u64;

        let mut sibling_nav: Option<SiblingImageNav> = None;

        for mut file in prepared {
            if first_orig_info.is_none() {
                first_orig_info = Some((file.orig_path.clone(), file.conv.format));
                sibling_nav = file.sibling_nav.take();
            }
            if first_title.is_none() {
                let stem = file
                    .orig_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("새 문서");
                first_title = Some(format!("{stem}.pdf"));
            }
            total_ms = total_ms.max(file.conv.elapsed_ms);
            new_nodes.extend(self.add_source(file));
        }

        // Opening a single existing disk file into a fresh tab starts clean (`dirty = false`).
        // If it is a native PDF on disk, remember its path as the direct Ctrl+S target!
        let (new_tab_dirty, mut new_tab_save_path) = if file_count == 1 {
            if let Some((ref orig_path, fmt)) = first_orig_info {
                let is_ephemeral = orig_path.starts_with(&self.cache_dir);
                if is_ephemeral {
                    (true, None)
                } else if fmt == FileFormat::Pdf {
                    (false, Some(orig_path.clone()))
                } else {
                    (false, None)
                }
            } else {
                (true, None)
            }
        } else {
            (true, None)
        };

        let added_count = new_nodes.len();
        let title = first_title.unwrap_or_else(|| "새 문서.pdf".into());
        // What is added to a tab, a new page included, is part of the document there and not the file itself: saving
        // must not replace that file, nor the Delete key remove it as it does in the image viewer
        if target_mode != DropTargetMode::NewTab && self.active_tab_mut().is_some() {
            new_tab_save_path = None;
            sibling_nav = None;
        }
        let target_tab_id = match (target_mode, self.active_tab_mut()) {
            (_, Some(tab)) if tab.is_blank() => {
                tab.title = title;
                tab.pages = new_nodes;
                tab.dirty = new_tab_dirty;
                tab.save_path = new_tab_save_path;
                tab.id.clone()
            }
            (DropTargetMode::MergeEnd, Some(tab)) => {
                tab.pages.extend(new_nodes);
                tab.dirty = true;
                tab.id.clone()
            }
            (DropTargetMode::MergeAt(idx), Some(tab)) => {
                let pos = idx.min(tab.pages.len());
                tab.pages.splice(pos..pos, new_nodes);
                tab.dirty = true;
                tab.id.clone()
            }
            _ => {
                let tab_id = Uuid::new_v4().to_string();
                self.tabs.push(DocumentTab {
                    id: tab_id.clone(),
                    title,
                    pages: new_nodes,
                    dirty: new_tab_dirty,
                    save_path: new_tab_save_path,
                    sibling_image_nav: None,
                });
                self.active_tab_id = Some(tab_id.clone());
                tab_id
            }
        };

        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == target_tab_id) {
            // Arrow keys step through the folder only while the tab shows one standalone image
            tab.sibling_image_nav = sibling_nav.filter(|_| tab.pages.len() == 1);
            if tab.sibling_image_nav.is_some() {
                tab.title = tab.pages[0].source_name.clone();
            }
        }

        self.last_status = Some(format!(
            "{}개 파일 ({added_count}페이지) 변환·추가 완료 ({total_ms}ms)",
            file_count
        ));
        Ok(self.snapshot())
    }

    /// Registers a converted file and returns new page nodes for all of its pages.
    fn add_source(&mut self, file: PreparedFile) -> Vec<PageNode> {
        let PreparedFile {
            orig_path,
            conv,
            page_count,
            dims,
            file_stat,
            ..
        } = file;
        let file_name = orig_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("문서")
            .to_string();
        let source_id = Uuid::new_v4().to_string();
        let tier_label = conv.tier.display_label().to_string();
        let nodes = (0..page_count)
            .map(|idx| {
                let (w_pt, h_pt) = dims.get(idx as usize).copied().unwrap_or((595.28, 841.89));
                PageNode {
                    node_id: Uuid::new_v4().to_string(),
                    source_id: source_id.clone(),
                    source_name: file_name.clone(),
                    source_format: conv.format,
                    conversion_tier: conv.tier,
                    conversion_label: tier_label.clone(),
                    source_page_index: idx,
                    rotation: 0,
                    width_pt: w_pt,
                    height_pt: h_pt,
                    role: PageRole::General,
                    layers: Vec::new(),
                }
            })
            .collect();
        self.sources.insert(
            source_id.clone(),
            SourceDocument {
                id: source_id,
                original_path: orig_path,
                original_name: file_name,
                format: conv.format,
                conversion_tier: conv.tier,
                conversion_label: tier_label,
                pdf_backing_path: conv.pdf_path,
                content_hash: conv.content_hash,
                page_count,
                conversion_ms: conv.elapsed_ms,
                notice: conv.notice,
                file_stat,
            },
        );
        nodes
    }

    /// Ingests raw file/image bytes pasted from clipboard (`Ctrl+V`).
    pub fn ingest_raw_bytes(
        &mut self,
        bytes: &[u8],
        filename_hint: &str,
        target_mode: DropTargetMode,
    ) -> Result<WorkspaceSnapshot> {
        let file = write_pasted_file(&self.cache_dir, filename_hint, bytes)?;
        self.ingest_files(&[file], target_mode)
    }

    /// Opens an empty tab for the reader to paste, drop or open something into.
    pub fn new_tab(&mut self) -> WorkspaceSnapshot {
        self.push_undo("새 페이지");
        let id = Uuid::new_v4().to_string();
        self.tabs.push(DocumentTab {
            id: id.clone(),
            title: "새 페이지".into(),
            pages: Vec::new(),
            dirty: false,
            save_path: None,
            sibling_image_nav: None,
        });
        self.active_tab_id = Some(id);
        // Otherwise the message of what was done before would come up again
        self.last_status = None;
        self.snapshot()
    }

    pub fn active_tab_id(&self) -> Option<String> {
        self.active_tab_id.clone()
    }

    pub fn set_active_tab(&mut self, tab_id: &str) -> Result<()> {
        if !self.tabs.iter().any(|t| t.id == tab_id) {
            return Err(SuperPdfError::NotFound(tab_id.into()));
        }
        self.active_tab_id = Some(tab_id.to_string());
        Ok(())
    }

    pub fn close_tab(&mut self, tab_id: &str) -> Result<WorkspaceSnapshot> {
        self.close_tab_keeping_paths(tab_id, &HashSet::new())
    }

    /// Closes a tab and evicts any backing PDF handles not referenced by remaining tabs in this
    /// session OR by `keep_paths` (documents still open in sibling viewer windows).
    pub fn close_tab_keeping_paths(
        &mut self,
        tab_id: &str,
        keep_paths: &HashSet<PathBuf>,
    ) -> Result<WorkspaceSnapshot> {
        let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return Err(SuperPdfError::NotFound(tab_id.into()));
        };
        self.push_undo("탭 닫기");
        let removed_tab = self.tabs.remove(pos);
        if self.active_tab_id.as_deref() == Some(tab_id) {
            self.active_tab_id = self
                .tabs
                .get(pos.saturating_sub(1))
                .or_else(|| self.tabs.first())
                .map(|t| t.id.clone());
        }
        // Release cached PDFium file handles & prune unused source metadata for closed tabs
        let open: HashSet<&str> = self
            .tabs
            .iter()
            .flat_map(|t| &t.pages)
            .map(|p| p.source_id.as_str())
            .collect();
        let closed: HashSet<PathBuf> = removed_tab
            .pages
            .iter()
            .filter(|p| !open.contains(p.source_id.as_str()))
            .filter_map(|p| self.sources.get(&p.source_id))
            .map(|src| src.pdf_backing_path.clone())
            .filter(|p| !keep_paths.iter().any(|k| paths_equal_ci(k, p)))
            .collect();
        if !closed.is_empty() {
            self.evict_in_background(closed);
        }
        self.prune_unused_sources_internal(Some(keep_paths), true);
        self.last_status = Some("탭을 닫았습니다.".into());
        Ok(self.snapshot())
    }

    /// Dropping a document waits for the page PDFium is drawing at that moment, so callers holding the
    /// session lock leave it to another thread.
    fn evict_in_background(&self, paths: impl IntoIterator<Item = PathBuf> + Send + 'static) {
        let renderer = Arc::clone(&self.renderer);
        std::thread::spawn(move || {
            for path in paths {
                renderer.evict_document(&path);
            }
        });
    }

    /// Moves a tab to another place among the tabs. The documents themselves stay as they are.
    pub fn move_tab(&mut self, tab_id: &str, to_index: usize) -> Result<WorkspaceSnapshot> {
        let Some(from) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return Err(SuperPdfError::NotFound(tab_id.into()));
        };
        let to = to_index.min(self.tabs.len() - 1);
        if from != to {
            self.push_undo("탭 순서 변경");
            let tab = self.tabs.remove(from);
            self.tabs.insert(to, tab);
        }
        self.last_status = None;
        Ok(self.snapshot())
    }

    pub fn rename_tab(&mut self, tab_id: &str, new_title: &str) -> Result<WorkspaceSnapshot> {
        let trimmed = new_title.trim();
        if trimmed.is_empty() {
            return Ok(self.snapshot());
        }
        self.push_undo("문서 이름 변경");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        tab.title = if trimmed.to_ascii_lowercase().ends_with(".pdf") {
            trimmed.to_string()
        } else {
            format!("{trimmed}.pdf")
        };
        Ok(self.snapshot())
    }

    pub fn reorder_page(
        &mut self,
        tab_id: &str,
        from_index: usize,
        to_index: usize,
    ) -> Result<WorkspaceSnapshot> {
        let valid = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| from_index < t.pages.len() && to_index < t.pages.len())
            .unwrap_or(false);
        if !valid || from_index == to_index {
            return Ok(self.snapshot());
        }
        self.push_undo("페이지 순서 변경");
        let tab = self.tabs.iter_mut().find(|t| t.id == tab_id).unwrap();
        let node = tab.pages.remove(from_index);
        tab.pages.insert(to_index, node);
        tab.dirty = true;
        self.last_status = Some(format!(
            "{}페이지를 {}번 위치로 이동했습니다.",
            from_index + 1,
            to_index + 1
        ));
        Ok(self.snapshot())
    }

    /// Moves one or more selected pages (preserving their relative document order) so they are
    /// inserted right before original 0-based index `target_index` (`target_index == len` = end).
    pub fn move_pages(
        &mut self,
        tab_id: &str,
        node_ids: &[String],
        target_index: usize,
    ) -> Result<WorkspaceSnapshot> {
        if node_ids.is_empty() {
            return Ok(self.snapshot());
        }
        let selected_set: std::collections::HashSet<&str> =
            node_ids.iter().map(|s| s.as_str()).collect();

        let (reordered_ids, moved_count, insert_pos_1based) = {
            let tab = self
                .tabs
                .iter()
                .find(|t| t.id == tab_id)
                .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
            let orig_len = tab.pages.len();
            if orig_len < 2 {
                return Ok(self.snapshot());
            }

            let clamped = target_index.min(orig_len);
            let insert_pos = tab
                .pages
                .iter()
                .take(clamped)
                .filter(|p| !selected_set.contains(p.node_id.as_str()))
                .count();

            let mut moving_ids: Vec<&str> = Vec::new();
            let mut remaining_ids: Vec<&str> = Vec::new();
            for p in &tab.pages {
                if selected_set.contains(p.node_id.as_str()) {
                    moving_ids.push(p.node_id.as_str());
                } else {
                    remaining_ids.push(p.node_id.as_str());
                }
            }
            if moving_ids.is_empty() || remaining_ids.is_empty() {
                return Ok(self.snapshot());
            }

            let mut next_order: Vec<&str> = Vec::with_capacity(orig_len);
            next_order.extend_from_slice(&remaining_ids[..insert_pos]);
            next_order.extend_from_slice(&moving_ids);
            next_order.extend_from_slice(&remaining_ids[insert_pos..]);

            let unchanged = tab
                .pages
                .iter()
                .zip(next_order.iter())
                .all(|(p, id)| p.node_id.as_str() == *id);
            if unchanged {
                return Ok(self.snapshot());
            }

            (
                next_order.into_iter().map(str::to_string).collect::<Vec<_>>(),
                moving_ids.len(),
                insert_pos + 1,
            )
        };

        self.push_undo("페이지 이동");
        let tab = self.tabs.iter_mut().find(|t| t.id == tab_id).unwrap();
        let mut by_id: HashMap<String, PageNode> = tab
            .pages
            .drain(..)
            .map(|p| (p.node_id.clone(), p))
            .collect();
        tab.pages = reordered_ids
            .into_iter()
            .filter_map(|id| by_id.remove(&id))
            .collect();
        tab.dirty = true;
        self.last_status = Some(format!(
            "{moved_count}개 페이지를 {insert_pos_1based}번 위치로 이동했습니다."
        ));
        Ok(self.snapshot())
    }

    pub fn rotate_pages(
        &mut self,
        tab_id: &str,
        node_ids: &[String],
        delta_deg: u16,
    ) -> Result<WorkspaceSnapshot> {
        if node_ids.is_empty() {
            return Ok(self.snapshot());
        }
        self.push_undo("페이지 회전");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        let mut count = 0;
        for p in &mut tab.pages {
            if node_ids.iter().any(|id| id == &p.node_id) {
                let shown = match p.rotation % 180 {
                    90 => (p.height_pt, p.width_pt),
                    _ => (p.width_pt, p.height_pt),
                };
                p.layers
                    .iter_mut()
                    .for_each(|layer| layer.turn(delta_deg % 360, shown));
                p.rotation = (p.rotation + delta_deg) % 360;
                count += 1;
            }
        }
        tab.dirty = true;
        let dir_label = match delta_deg % 360 {
            90 => "시계 방향 90°",
            270 => "반시계 방향 90°",
            180 => "180°",
            deg => {
                self.last_status = Some(format!("{count}페이지 {deg}° 회전 완료"));
                return Ok(self.snapshot());
            }
        };
        self.last_status = Some(format!("{count}페이지 {dir_label} 회전 완료"));
        Ok(self.snapshot())
    }

    pub fn delete_pages(&mut self, tab_id: &str, node_ids: &[String]) -> Result<WorkspaceSnapshot> {
        if node_ids.is_empty() {
            return Ok(self.snapshot());
        }
        self.push_undo("페이지 삭제");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        let before = tab.pages.len();
        tab.pages.retain(|p| !node_ids.iter().any(|id| id == &p.node_id));
        let removed = before.saturating_sub(tab.pages.len());
        tab.dirty = true;
        self.last_status = Some(format!("{removed}페이지를 삭제했습니다. (Ctrl+Z로 복구 가능)"));
        Ok(self.snapshot())
    }

    pub fn duplicate_pages(
        &mut self,
        tab_id: &str,
        node_ids: &[String],
    ) -> Result<WorkspaceSnapshot> {
        if node_ids.is_empty() {
            return Ok(self.snapshot());
        }
        self.push_undo("페이지 복제");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        let mut updated = Vec::with_capacity(tab.pages.len() + node_ids.len());
        let mut dup_count = 0;
        for p in tab.pages.drain(..) {
            let should_dup = node_ids.iter().any(|id| id == &p.node_id);
            if should_dup {
                let mut copy = p.clone();
                copy.node_id = Uuid::new_v4().to_string();
                updated.push(p);
                updated.push(copy);
                dup_count += 1;
            } else {
                updated.push(p);
            }
        }
        tab.pages = updated;
        tab.dirty = true;
        self.last_status = Some(format!("{dup_count}페이지를 복제했습니다."));
        Ok(self.snapshot())
    }

    /// Click-to-split right after `after_index` (0-based), moving trailing pages into a new tab.
    pub fn split_at_page(
        &mut self,
        tab_id: &str,
        after_index: usize,
    ) -> Result<WorkspaceSnapshot> {
        let len = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?
            .pages
            .len();
        if after_index + 1 >= len {
            return Ok(self.snapshot());
        }
        self.push_undo("페이지 분할");
        let tab = self.tabs.iter_mut().find(|t| t.id == tab_id).unwrap();
        let right = tab.pages.split_off(after_index + 1);
        let right_count = right.len();
        let base = tab.title.trim_end_matches(".pdf").to_string();
        tab.dirty = true;

        let new_tab_id = Uuid::new_v4().to_string();
        self.tabs.push(DocumentTab {
            id: new_tab_id,
            title: format!("{base}_분할_{}p~.pdf", after_index + 2),
            pages: right,
            dirty: true,
            save_path: None,
            sibling_image_nav: None,
        });
        self.last_status = Some(format!(
            "{}페이지 뒤에서 분할했습니다 → 새 탭에 {right_count}p 생성",
            after_index + 1
        ));
        Ok(self.snapshot())
    }

    /// Range-based split/extract (e.g. `"2-4, 6"`, inspired by `cdss.cheong.in`).
    pub fn split_by_range(
        &mut self,
        tab_id: &str,
        range_expr: &str,
        keep_in_source: bool,
    ) -> Result<WorkspaceSnapshot> {
        let max_pages = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?
            .pages
            .len();
        let indices = parse_page_range_expr(range_expr, max_pages)?;
        self.push_undo("범위 분할/추출");

        let tab = self.tabs.iter_mut().find(|t| t.id == tab_id).unwrap();
        let base = tab.title.trim_end_matches(".pdf").to_string();

        let extracted: Vec<PageNode> = indices
            .iter()
            .filter_map(|&idx| tab.pages.get(idx).cloned())
            .map(|mut p| {
                p.node_id = Uuid::new_v4().to_string();
                p
            })
            .collect();

        if !keep_in_source {
            let mut idx_pos = 0usize;
            tab.pages.retain(|_| {
                let keep = !indices.contains(&idx_pos);
                idx_pos += 1;
                keep
            });
            tab.dirty = true;
        }

        let count = extracted.len();
        let new_tab_id = Uuid::new_v4().to_string();
        self.tabs.push(DocumentTab {
            id: new_tab_id.clone(),
            title: format!("{base}_추출_{}.pdf", range_expr.replace(' ', "")),
            pages: extracted,
            dirty: true,
            save_path: None,
            sibling_image_nav: None,
        });
        self.active_tab_id = Some(new_tab_id);
        self.last_status = Some(format!(
            "{count}페이지를 새 탭으로 {}했습니다.",
            if keep_in_source { "복사 추출" } else { "분리 이동" }
        ));
        Ok(self.snapshot())
    }

    pub fn add_layer(
        &mut self,
        tab_id: &str,
        node_id: &str,
        layer: EditLayer,
    ) -> Result<WorkspaceSnapshot> {
        self.push_undo("편집 레이어 추가");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        let page = tab
            .pages
            .iter_mut()
            .find(|p| p.node_id == node_id)
            .ok_or_else(|| SuperPdfError::NotFound(node_id.into()))?;
        page.layers.push(layer);
        tab.dirty = true;
        self.last_status = Some("페이지 편집 레이어를 추가했습니다.".into());
        Ok(self.snapshot())
    }

    /// Applies an identical edit layer (e.g., white-out area erase) across one or all pages
    /// in a single atomic Undo step, assigning a unique layer ID to each page.
    pub fn add_layer_to_pages(
        &mut self,
        tab_id: &str,
        node_ids: &[String],
        template: EditLayer,
    ) -> Result<WorkspaceSnapshot> {
        if node_ids.is_empty() {
            return Ok(self.snapshot());
        }
        let undo_label = if node_ids.len() > 1 {
            "전체 페이지 영역 삭제"
        } else {
            "영역 삭제"
        };
        self.push_undo(undo_label);
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        let mut applied = 0usize;
        for page in &mut tab.pages {
            if !node_ids.iter().any(|id| id == &page.node_id) {
                continue;
            }
            let mut copy = template.clone();
            let fresh_id = Uuid::new_v4().to_string();
            match &mut copy {
                EditLayer::TextInsert { id, .. }
                | EditLayer::Highlight { id, .. }
                | EditLayer::RectOutline { id, .. }
                | EditLayer::Stamp { id, .. }
                | EditLayer::ImageStamp { id, .. }
                | EditLayer::EvidenceStamp { id, .. }
                | EditLayer::StickyNote { id, .. }
                | EditLayer::VisualMosaic { id, .. }
                | EditLayer::TrueRedaction { id, .. } => *id = fresh_id,
            }
            page.layers.push(copy);
            applied += 1;
        }
        if applied > 0 {
            tab.dirty = true;
            self.last_status = Some(if applied > 1 {
                format!("전체 {applied}페이지의 같은 영역을 삭제했습니다. (Ctrl+Z로 일괄 복구)")
            } else {
                "선택한 영역을 삭제했습니다.".into()
            });
        }
        Ok(self.snapshot())
    }

    /// Updates an existing `TextInsert` layer in place (content, font size, color, font family, bold,
    /// and optional reposition coordinates) in a single Undo step.
    #[allow(clippy::too_many_arguments)]
    pub fn update_text_layer(
        &mut self,
        tab_id: &str,
        node_id: &str,
        layer_id: &str,
        text: String,
        font_size_pt: f32,
        color_hex: String,
        font_family: String,
        bold: bool,
        x_pct: Option<f32>,
        y_pct: Option<f32>,
    ) -> Result<WorkspaceSnapshot> {
        let exists = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.pages.iter().find(|p| p.node_id == node_id))
            .is_some_and(|p| {
                p.layers
                    .iter()
                    .any(|l| matches!(l, EditLayer::TextInsert { id, .. } if id == layer_id))
            });
        if !exists {
            return Err(SuperPdfError::NotFound(layer_id.into()));
        }
        self.push_undo("텍스트 수정");
        let tab = self.tabs.iter_mut().find(|t| t.id == tab_id).unwrap();
        let page = tab
            .pages
            .iter_mut()
            .find(|p| p.node_id == node_id)
            .unwrap();
        if let Some(EditLayer::TextInsert {
            text: cur_text,
            font_size_pt: cur_size,
            color_hex: cur_color,
            font_family: cur_font,
            bold: cur_bold,
            x_pct: cur_x,
            y_pct: cur_y,
            ..
        }) = page
            .layers
            .iter_mut()
            .find(|l| matches!(l, EditLayer::TextInsert { id, .. } if id == layer_id))
        {
            *cur_text = text;
            *cur_size = font_size_pt.clamp(6.0, 96.0);
            *cur_color = color_hex;
            *cur_font = if font_family.trim().is_empty() {
                "malgun".into()
            } else {
                font_family
            };
            *cur_bold = bold;
            if let Some(nx) = x_pct {
                *cur_x = nx.clamp(0.0, 0.98);
            }
            if let Some(ny) = y_pct {
                *cur_y = ny.clamp(0.0, 0.98);
            }
        }
        tab.dirty = true;
        self.last_status = Some("텍스트를 수정했습니다.".into());
        Ok(self.snapshot())
    }

    pub fn remove_layer(
        &mut self,
        tab_id: &str,
        node_id: &str,
        layer_id: &str,
    ) -> Result<WorkspaceSnapshot> {
        self.push_undo("편집 레이어 삭제");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        let page = tab
            .pages
            .iter_mut()
            .find(|p| p.node_id == node_id)
            .ok_or_else(|| SuperPdfError::NotFound(node_id.into()))?;
        page.layers.retain(|l| l.id() != layer_id);
        tab.dirty = true;
        self.last_status = Some("레이어를 삭제했습니다.".into());
        Ok(self.snapshot())
    }

    pub fn clear_page_layers(
        &mut self,
        tab_id: &str,
        node_id: &str,
    ) -> Result<WorkspaceSnapshot> {
        self.push_undo("페이지 주석/가리기 초기화");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        let page = tab
            .pages
            .iter_mut()
            .find(|p| p.node_id == node_id)
            .ok_or_else(|| SuperPdfError::NotFound(node_id.into()))?;
        page.layers.clear();
        tab.dirty = true;
        self.last_status = Some("현재 페이지의 편집 레이어를 모두 비웠습니다.".into());
        Ok(self.snapshot())
    }

    /// Sets CDSS-style page role (`Brief` 서면 / `Evidence` 증거 / `General` 일반).
    pub fn set_pages_role(
        &mut self,
        tab_id: &str,
        node_ids: &[String],
        role: PageRole,
    ) -> Result<WorkspaceSnapshot> {
        if node_ids.is_empty() {
            return Ok(self.snapshot());
        }
        self.push_undo("페이지 구분(서면/증거) 변경");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        for p in &mut tab.pages {
            if node_ids.iter().any(|id| id == &p.node_id) {
                p.role = role;
            }
        }
        tab.dirty = true;
        let label = match role {
            PageRole::Brief => "서면",
            PageRole::Evidence => "증거",
            PageRole::General => "일반",
        };
        self.last_status = Some(format!("{}페이지를 '{label}'(으)로 지정했습니다.", node_ids.len()));
        Ok(self.snapshot())
    }

    /// Places a CDSS-style fixed right-center EvidenceStamp (right margin 0.5cm = 5mm, vertical text, upright digits).
    /// When `append_multiple` is false, replaces slot 0 unless locked; when true, stacks side-by-side leftward on the same page.
    #[allow(clippy::too_many_arguments)]
    pub fn place_evidence_stamp(
        &mut self,
        tab_id: &str,
        node_id: &str,
        prefix: String,
        number: u32,
        sub_number: Option<String>,
        color_hex: String,
        font_size_pt: f32,
        right_margin_mm: f32,
        locked: bool,
        append_multiple: bool,
    ) -> Result<WorkspaceSnapshot> {
        self.push_undo("증거번호 표식 추가");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        let page = tab
            .pages
            .iter_mut()
            .find(|p| p.node_id == node_id)
            .ok_or_else(|| SuperPdfError::NotFound(node_id.into()))?;

        if !append_multiple {
            // Remove existing unlocked slot-0 evidence stamp so clicking updates cleanly
            page.layers.retain(|l| {
                !matches!(
                    l,
                    EditLayer::EvidenceStamp {
                        slot_index: 0,
                        locked: false,
                        ..
                    }
                )
            });
        }

        let used_slots: Vec<u8> = page
            .layers
            .iter()
            .filter_map(|l| match l {
                EditLayer::EvidenceStamp { slot_index, .. } => Some(*slot_index),
                _ => None,
            })
            .collect();
        let mut slot_index = 0u8;
        while used_slots.contains(&slot_index) && slot_index < 6 {
            slot_index += 1;
        }

        let label = format_evidence_label(&prefix, number, sub_number.as_deref());
        page.layers.push(EditLayer::EvidenceStamp {
            id: Uuid::new_v4().to_string(),
            prefix,
            number,
            sub_number: sub_number.filter(|s| !s.trim().is_empty()),
            color_hex,
            font_size_pt: font_size_pt.clamp(10.0, 26.0),
            right_margin_mm: right_margin_mm.clamp(0.0, 30.0),
            slot_index,
            locked,
        });
        if page.role == PageRole::General {
            page.role = PageRole::Evidence;
        }
        tab.dirty = true;
        self.last_status = Some(format!("증거번호 '{label}' 표식을 우측 중앙(여백 0.5cm)에 고정 배치했습니다."));
        Ok(self.snapshot())
    }

    /// Updates an existing `EvidenceStamp` layer's prefix, number, and optional sub_number in-place,
    /// preserving its layer ID, `slot_index`, style, and `locked` flag with single-step undo support.
    pub fn update_evidence_stamp(
        &mut self,
        tab_id: &str,
        node_id: &str,
        layer_id: &str,
        prefix: String,
        number: u32,
        sub_number: Option<String>,
    ) -> Result<WorkspaceSnapshot> {
        let clean_prefix = prefix.trim().to_string();
        let clean_num = number.max(1);
        let clean_sub = sub_number
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let exists = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.pages.iter().find(|p| p.node_id == node_id))
            .and_then(|p| {
                p.layers.iter().find(|l| {
                    matches!(l, EditLayer::EvidenceStamp { id, .. } if id == layer_id)
                })
            })
            .is_some();
        if !exists {
            return Err(SuperPdfError::NotFound(format!(
                "증거번호 레이어를 찾을 수 없습니다 ({layer_id})"
            )));
        }

        self.push_undo("증거번호 수정");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        let page = tab
            .pages
            .iter_mut()
            .find(|p| p.node_id == node_id)
            .ok_or_else(|| SuperPdfError::NotFound(node_id.into()))?;

        let mut old_label = String::new();
        let mut new_label = String::new();
        for layer in &mut page.layers {
            if let EditLayer::EvidenceStamp {
                id,
                prefix: cur_prefix,
                number: cur_number,
                sub_number: cur_sub,
                ..
            } = layer
            {
                if id == layer_id {
                    old_label = format_evidence_label(cur_prefix, *cur_number, cur_sub.as_deref());
                    if !clean_prefix.is_empty() {
                        *cur_prefix = clean_prefix.clone();
                    }
                    *cur_number = clean_num;
                    *cur_sub = clean_sub.clone();
                    new_label = format_evidence_label(cur_prefix, *cur_number, cur_sub.as_deref());
                    break;
                }
            }
        }
        tab.dirty = true;
        self.last_status = Some(format!(
            "증거번호를 '{old_label}' → '{new_label}'(으)로 수정했습니다."
        ));
        Ok(self.snapshot())
    }

    /// CDSS-style batch auto-numbering across documents/pages (skips Brief pages and respects `locked` stamps!).
    /// Numbers per source document (on each source's first page) or per page when `every_page` is true.
    #[allow(clippy::too_many_arguments)]
    pub fn auto_number_evidence(
        &mut self,
        tab_id: &str,
        prefix: String,
        start_number: u32,
        color_hex: String,
        font_size_pt: f32,
        right_margin_mm: f32,
        every_page: bool,
    ) -> Result<WorkspaceSnapshot> {
        self.push_undo("증거번호 일괄 자동 채번");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;

        let mut next_num = start_number.max(1);
        let mut last_source_id: Option<String> = None;
        let mut stamped = 0usize;

        for page in &mut tab.pages {
            if page.role == PageRole::Brief {
                continue;
            }
            let is_new_doc = last_source_id.as_deref() != Some(page.source_id.as_str());
            last_source_id = Some(page.source_id.clone());

            if !every_page && !is_new_doc {
                continue;
            }

            // Respect locked evidence stamps (cdss.cheong.in "번호 고정"!)
            let has_locked = page.layers.iter().any(|l| {
                matches!(l, EditLayer::EvidenceStamp { locked: true, .. })
            });
            if has_locked {
                next_num += 1;
                continue;
            }

            page.layers
                .retain(|l| !matches!(l, EditLayer::EvidenceStamp { locked: false, .. }));
            page.layers.push(EditLayer::EvidenceStamp {
                id: Uuid::new_v4().to_string(),
                prefix: prefix.clone(),
                number: next_num,
                sub_number: None,
                color_hex: color_hex.clone(),
                font_size_pt: font_size_pt.clamp(10.0, 26.0),
                right_margin_mm: right_margin_mm.clamp(0.0, 30.0),
                slot_index: 0,
                locked: false,
            });
            page.role = PageRole::Evidence;
            next_num += 1;
            stamped += 1;
        }

        tab.dirty = true;
        self.last_status = Some(format!(
            "총 {stamped}곳에 '{prefix} 제{start_number}호증~' 증거번호를 자동 부여했습니다."
        ));
        Ok(self.snapshot())
    }

    /// Pastes a copied page node (Ctrl+C -> Ctrl+V) right after `after_index`.
    pub fn paste_copied_page(
        &mut self,
        source_tab_id: &str,
        source_node_id: &str,
        target_tab_id: &str,
        after_index: Option<usize>,
    ) -> Result<WorkspaceSnapshot> {
        let cloned_opt = self
            .tabs
            .iter()
            .find(|t| t.id == source_tab_id)
            .and_then(|t| t.pages.iter().find(|p| p.node_id == source_node_id))
            .cloned();
        let Some(mut copied) = cloned_opt else {
            return Err(SuperPdfError::NotFound("복사한 페이지를 찾을 수 없습니다.".into()));
        };
        copied.node_id = Uuid::new_v4().to_string();

        self.push_undo("페이지 붙여넣기");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == target_tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(target_tab_id.into()))?;
        let insert_pos = match after_index {
            Some(i) => (i + 1).min(tab.pages.len()),
            None => tab.pages.len(),
        };
        tab.pages.insert(insert_pos, copied);
        tab.dirty = true;
        self.last_status = Some(format!("복사한 페이지를 {}번 위치에 붙여넣었습니다.", insert_pos + 1));
        Ok(self.snapshot())
    }

    /// Scans all pages of `tab_id` locally for Korean PII (주민번호, 연락처, 계좌번호, 이메일, 사업자번호, 성명).
    pub fn scan_tab_pii(&self, tab_id: &str) -> Result<Vec<PiiMatch>> {
        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        let mut all_matches = Vec::new();
        let mut name_map: HashMap<String, String> = HashMap::new();

        for (idx, page) in tab.pages.iter().enumerate() {
            let Some(src) = self.sources.get(&page.source_id) else {
                continue;
            };
            if self.renderer.is_available() {
                if let Ok(ext) = self
                    .renderer
                    .extract_page_text_boxes(&src.pdf_backing_path, page.source_page_index)
                {
                    let mut m = scan_text_for_pii(
                        &ext.full_text,
                        Some(&ext.chars),
                        &page.node_id,
                        idx + 1,
                        &mut name_map,
                    );
                    all_matches.append(&mut m);
                    continue;
                }
            }
            if let Ok(doc) = lopdf::Document::load(&src.pdf_backing_path) {
                if let Ok(txt) = doc.extract_text(&[page.source_page_index + 1]) {
                    let mut m = scan_text_for_pii(&txt, None, &page.node_id, idx + 1, &mut name_map);
                    all_matches.append(&mut m);
                }
            }
        }
        Ok(all_matches)
    }

    /// Applies selected PII matches with bounding boxes as `TrueRedaction` or `VisualMosaic` layers.
    pub fn apply_pii_layers(
        &mut self,
        tab_id: &str,
        matches: &[PiiMatch],
        use_mosaic: bool,
    ) -> Result<WorkspaceSnapshot> {
        self.push_undo("개인정보 일괄 마스킹 적용");
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;

        let mut applied = 0usize;
        for m in matches.iter().filter(|x| x.enabled) {
            let (Some(x), Some(y), Some(w), Some(h)) = (m.x_pct, m.y_pct, m.w_pct, m.h_pct) else {
                continue;
            };
            if let Some(page) = tab.pages.iter_mut().find(|p| p.node_id == m.page_node_id) {
                let mut layer = if use_mosaic {
                    EditLayer::VisualMosaic {
                        id: Uuid::new_v4().to_string(),
                        x_pct: x,
                        y_pct: y,
                        w_pct: w,
                        h_pct: h,
                        block_px: 12,
                    }
                } else {
                    EditLayer::TrueRedaction {
                        id: Uuid::new_v4().to_string(),
                        x_pct: x,
                        y_pct: y,
                        w_pct: w,
                        h_pct: h,
                        fill_hex: "#0F172A".into(),
                        replacement_label: Some(m.mask_preview.clone()),
                    }
                };
                // It was looked for on the page as it is in the file
                layer.turn(page.rotation, (page.width_pt, page.height_pt));
                page.layers.push(layer);
                applied += 1;
            }
        }
        tab.dirty = true;
        self.last_status = Some(format!(
            "개인정보 {applied}건에 {} 레이어를 적용했습니다.",
            if use_mosaic { "모자이크" } else { "영구 삭제" }
        ));
        Ok(self.snapshot())
    }

    pub fn undo(&mut self) -> WorkspaceSnapshot {
        let current = HistoryEntry {
            tabs: self.tabs.clone(),
            active_tab_id: self.active_tab_id.clone(),
            description: "current".into(),
        };
        if let Some(prev) = self.history.undo(current) {
            self.tabs = prev.tabs;
            self.active_tab_id = prev.active_tab_id;
            self.last_status = Some(format!("실행 취소: {}", prev.description));
        }
        self.snapshot()
    }

    pub fn redo(&mut self) -> WorkspaceSnapshot {
        let current = HistoryEntry {
            tabs: self.tabs.clone(),
            active_tab_id: self.active_tab_id.clone(),
            description: "current".into(),
        };
        if let Some(next) = self.history.redo(current) {
            self.tabs = next.tabs;
            self.active_tab_id = next.active_tab_id;
            self.last_status = Some("작업을 다시 실행했습니다.".into());
        }
        self.snapshot()
    }

    pub fn clear_workspace(&mut self) -> WorkspaceSnapshot {
        self.clear_workspace_keeping_paths(&HashSet::new())
    }

    /// Clears this window's workspace without wiping renderer caches still referenced by sibling windows.
    pub fn clear_workspace_keeping_paths(
        &mut self,
        keep_paths: &HashSet<PathBuf>,
    ) -> WorkspaceSnapshot {
        let evict_paths: HashSet<PathBuf> = self
            .sources
            .values()
            .map(|s| s.pdf_backing_path.clone())
            .filter(|p| !keep_paths.iter().any(|k| paths_equal_ci(k, p)))
            .collect();
        self.tabs.clear();
        self.active_tab_id = None;
        self.history.clear();
        self.sources.clear();
        self.sources.shrink_to_fit();
        if keep_paths.is_empty() {
            let renderer = Arc::clone(&self.renderer);
            std::thread::spawn(move || renderer.clear_caches());
        } else if !evict_paths.is_empty() {
            self.evict_in_background(evict_paths);
        }
        self.last_status = Some("새 문서를 시작했습니다.".into());
        self.snapshot()
    }

    pub fn has_unsaved_changes(&self) -> bool {
        self.tabs.iter().any(|t| t.dirty && !t.pages.is_empty())
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty() || self.tabs.iter().all(|t| t.pages.is_empty())
    }

    pub fn source_count(&self) -> usize {
        self.sources.len()
    }

    /// Removes `SourceDocument` entries no longer referenced by any open tab or undo/redo snapshot.
    pub fn prune_unused_sources(&mut self) {
        self.prune_unused_sources_internal(None, true);
    }

    fn prune_unused_sources_internal(
        &mut self,
        keep_paths: Option<&HashSet<PathBuf>>,
        evict_renderer: bool,
    ) {
        let mut keep = self.history.referenced_source_ids();
        for tab in &self.tabs {
            for page in &tab.pages {
                keep.insert(page.source_id.clone());
            }
        }
        let mut evicted_paths = Vec::new();
        self.sources.retain(|id, src| {
            let retain = keep.contains(id);
            if !retain && evict_renderer {
                let held_elsewhere = keep_paths
                    .is_some_and(|ks| ks.iter().any(|k| paths_equal_ci(k, &src.pdf_backing_path)));
                if !held_elsewhere {
                    evicted_paths.push(src.pdf_backing_path.clone());
                }
            }
            retain
        });
        if !evicted_paths.is_empty() {
            self.evict_in_background(evicted_paths);
        }
        if self.sources.is_empty() {
            self.sources.shrink_to_fit();
        }
    }

    /// Releases cached PDFium handles, BMP/PNG render tiles, and (when no tabs are open) undo history
    /// & source maps so SuperPDF stays ultra-lean while minimized in the system tray.
    pub fn trim_memory(&mut self) {
        self.renderer.clear_caches();
        self.trim_session_only();
    }

    /// Releases session-local unused history/source maps without clearing the shared renderer cache.
    pub fn trim_session_only(&mut self) {
        if self.is_empty() {
            self.history.clear();
            self.sources.clear();
            self.sources.shrink_to_fit();
        } else {
            self.prune_unused_sources_internal(None, false);
        }
    }

    /// Open documents that read straight from `output_path`. Before that file is overwritten they move to
    /// a private copy of the original, so in-memory layers, rotations, future zoom renders, repeated Ctrl+S
    /// saves, and Ctrl+Z undo never double-bake overlays onto an already-saved file!
    pub fn source_backups_for(&self, output_path: &Path) -> Vec<SourceBackup> {
        self.sources
            .values()
            .filter(|src| {
                paths_equal_ci(&src.pdf_backing_path, output_path) && src.pdf_backing_path.is_file()
            })
            .map(|src| SourceBackup {
                source_id: src.id.clone(),
                original: src.pdf_backing_path.clone(),
                copy: self
                    .cache_dir
                    .join(format!("orig_backing_{}_{}.pdf", src.id, Uuid::new_v4())),
            })
            .collect()
    }

    /// Points the session at copies already written with `SourceBackup::create`.
    pub fn use_source_backups(&mut self, backups: Vec<SourceBackup>) {
        for backup in backups {
            if let Some(src) = self.sources.get_mut(&backup.source_id) {
                src.pdf_backing_path = backup.copy;
            }
        }
    }

    /// PDFs in the tabs whose pages are read from the reader's own file.
    pub fn files_in_use(&self) -> HashSet<PathBuf> {
        let shown: HashSet<&str> = self
            .tabs
            .iter()
            .flat_map(|t| &t.pages)
            .map(|p| p.source_id.as_str())
            .collect();
        self.sources
            .values()
            .filter(|src| {
                shown.contains(src.id.as_str()) && src.pdf_backing_path == src.original_path
            })
            .map(|src| src.original_path.clone())
            .collect()
    }

    /// Whether another program saved over an open file, given what the file looks like now.
    pub fn is_outdated(&self, path: &Path, now: (u64, u128)) -> bool {
        let gone = now == (0, 0);
        !gone
            && self
                .sources
                .values()
                .any(|src| src.pdf_backing_path == path && !is_unchanged(src.file_stat, now))
    }

    /// Saving a tab between a change by another program and `take_new_version` would write the new file back with the
    /// pages of the old one.
    pub fn refuse_outdated_files(&self) -> Result<()> {
        for path in self.files_in_use() {
            if self.is_outdated(&path, file_stat(&path)) {
                return Err(SuperPdfError::ChangedOnDisk(file_label(&path)));
            }
        }
        Ok(())
    }

    /// Takes over what another program saved under the name of an open PDF, whose pages would be half old, half new
    /// otherwise. Order, rotation and edits stay; pages the file no longer has go, added ones follow its former last.
    pub fn take_new_version(&mut self, file: PreparedFile) {
        let mut new_ids: HashMap<String, String> = HashMap::new();
        let mut taken = false;
        let mut edited = false;
        for src in self.sources.values_mut().filter(|src| {
            src.pdf_backing_path == file.conv.pdf_path
                && !is_unchanged(src.file_stat, file.file_stat)
        }) {
            taken = true;
            let from_file = |p: &PageNode| p.source_id == src.id;
            for tab in self.tabs.iter_mut() {
                if tab.pages.iter().any(from_file) {
                    // Saved under another name, the document on disk still has the old pages
                    tab.dirty |= tab.save_path.as_deref() != Some(src.original_path.as_path());
                    edited |= tab.dirty;
                }
            }
            for tab in self.tabs.iter_mut().chain(self.history.tabs_mut()) {
                let former_last = tab
                    .pages
                    .iter()
                    .rposition(|p| from_file(p) && p.source_page_index + 1 == src.page_count);
                if let Some(at) = former_last {
                    let last = &tab.pages[at];
                    let added: Vec<PageNode> = (src.page_count..file.page_count)
                        .map(|idx| PageNode {
                            node_id: Uuid::new_v4().to_string(),
                            source_page_index: idx,
                            rotation: 0,
                            role: PageRole::General,
                            layers: Vec::new(),
                            ..last.clone()
                        })
                        .collect();
                    tab.pages.splice(at + 1..at + 1, added);
                }
                tab.pages
                    .retain(|p| !from_file(p) || p.source_page_index < file.page_count);
                for page in tab.pages.iter_mut().filter(|p| from_file(p)) {
                    // Under the old name the window would go on showing the pictures it already has
                    page.node_id = new_ids
                        .entry(page.node_id.clone())
                        .or_insert_with(|| Uuid::new_v4().to_string())
                        .clone();
                    if let Some(&(w, h)) = file.dims.get(page.source_page_index as usize) {
                        (page.width_pt, page.height_pt) = (w, h);
                    }
                }
            }
            src.page_count = file.page_count;
            src.content_hash = file.conv.content_hash.clone();
            src.file_stat = file.file_stat;
        }
        if !taken {
            return;
        }

        let name = file_label(&file.orig_path);
        self.last_status = Some(format!(
            "{name} — 다른 프로그램에서 저장한 새 내용을 불러왔습니다 ({}쪽)",
            file.page_count
        ));
        let notice = format!(
            "{name} — 편집하는 동안 다른 프로그램이 이 파일을 바꿔 새 내용을 불러왔습니다. 모자이크·도장·증거번호 등 편집한 위치가 맞는지 확인한 뒤 저장해 주세요"
        );
        if edited && !self.open_failures.contains(&notice) {
            self.open_failures.push(notice);
        }
    }

    fn back_up_sources(&mut self, output_path: &Path) -> Result<()> {
        let backups = self.source_backups_for(output_path);
        for backup in &backups {
            backup.create()?;
        }
        self.use_source_backups(backups);
        Ok(())
    }

    /// Convenience synchronous save. The app runs the same steps without holding the session lock.
    pub fn export_tab(&mut self, tab_id: &str, options: &ExportOptions) -> Result<ExportReport> {
        self.back_up_sources(&options.output_path)?;
        let saved = self.detach_tab(tab_id)?;
        let report = saved.write_active_tab(options)?;
        self.finish_export(&saved, options, &report);
        Ok(report)
    }

    pub fn write_active_tab(&self, options: &ExportOptions) -> Result<ExportReport> {
        let id = self.active_tab_id.as_deref().unwrap_or_default();
        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .ok_or_else(|| SuperPdfError::NotFound(id.into()))?;
        export_tab_to_pdf(
            tab,
            &self.sources,
            options,
            &self.renderer,
            Some(&self.stamps_dir),
        )
    }

    /// Records that `saved` (the detached copy of a tab) is on disk. A tab edited while the file was
    /// being written stays marked as unsaved.
    pub fn finish_export(
        &mut self,
        saved: &WorkspaceSession,
        options: &ExportOptions,
        report: &ExportReport,
    ) {
        let saved_name = options
            .output_path
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string());
        for saved_tab in &saved.tabs {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == saved_tab.id) {
                tab.dirty = tab.pages != saved_tab.pages;
                tab.save_path = Some(options.output_path.clone());
                if let Some(ref name) = saved_name {
                    tab.title = name.clone();
                }
            }
        }
        self.last_status = Some(format!(
            "PDF 저장 완료: {} ({}p)",
            saved_name.as_deref().unwrap_or("문서.pdf"),
            report.page_count
        ));
    }

    /// Prepares a `SelectedExportJob` for ONLY the selected `node_ids` (in exact document order)
    /// without mutating `dirty` or `save_path`. If exporting PDF directly over an open backing PDF,
    /// snapshots the original backing file into `cache_dir` first so the open tab stays intact.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_selected_pages_export(
        &mut self,
        tab_id: &str,
        node_ids: &[String],
        format: ExportDocFormat,
        output_path: PathBuf,
        strip_metadata: bool,
        normalize_a4: bool,
        compression: CompressionPreset,
        corporate_footer: Option<CorporateFooter>,
    ) -> Result<SelectedExportJob> {
        let id_set: std::collections::HashSet<&str> =
            node_ids.iter().map(|s| s.as_str()).collect();
        if id_set.is_empty() {
            return Err(SuperPdfError::EmptyDocument);
        }

        if format == ExportDocFormat::Pdf {
            self.back_up_sources(&output_path)?;
        }

        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;

        let selected_pages: Vec<PageNode> = tab
            .pages
            .iter()
            .filter(|p| id_set.contains(p.node_id.as_str()))
            .cloned()
            .collect();
        if selected_pages.is_empty() {
            return Err(SuperPdfError::EmptyDocument);
        }

        let mut used_sources = HashMap::new();
        for p in &selected_pages {
            if let Some(src) = self.sources.get(&p.source_id) {
                used_sources.insert(p.source_id.clone(), src.clone());
            }
        }

        let temp_tab = DocumentTab {
            id: tab.id.clone(),
            title: tab.title.clone(),
            pages: selected_pages,
            dirty: false,
            save_path: None,
            sibling_image_nav: None,
        };

        Ok(SelectedExportJob {
            temp_tab,
            sources: used_sources,
            cache_dir: self.cache_dir.clone(),
            stamps_dir: self.stamps_dir.clone(),
            renderer: Arc::clone(&self.renderer),
            prefer_native_com: self.prefer_native_com,
            format,
            output_path,
            strip_metadata,
            normalize_a4,
            compression,
            corporate_footer,
        })
    }

    /// Convenience synchronous wrapper for exporting selected pages (used in unit tests).
    #[allow(clippy::too_many_arguments)]
    pub fn export_selected_pages(
        &mut self,
        tab_id: &str,
        node_ids: &[String],
        format: ExportDocFormat,
        output_path: PathBuf,
        strip_metadata: bool,
        normalize_a4: bool,
        compression: CompressionPreset,
        corporate_footer: Option<CorporateFooter>,
    ) -> Result<SelectedExportReport> {
        let job = self.prepare_selected_pages_export(
            tab_id,
            node_ids,
            format,
            output_path,
            strip_metadata,
            normalize_a4,
            compression,
            corporate_footer,
        )?;
        run_selected_pages_export(job)
    }

    /// Exports ONLY the specified 0-based page indices of `tab_id` into a temporary print-ready PDF
    /// (preserving all content formats: PDF, Image, HWP, HWPX, DOCX + all overlays, evidence stamps,
    /// seals, rotations, redactions, and optional corporate footer) WITHOUT mutating `dirty` or `save_path`.
    pub fn export_pages_subset_to_temp_pdf(
        &self,
        tab_id: &str,
        page_indices: &[usize],
        corporate_footer: Option<CorporateFooter>,
    ) -> Result<(PathBuf, String, Vec<(f32, f32)>)> {
        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;

        let selected_pages: Vec<PageNode> = page_indices
            .iter()
            .filter_map(|&idx| tab.pages.get(idx).cloned())
            .collect();
        if selected_pages.is_empty() {
            return Err(SuperPdfError::EmptyDocument);
        }

        let dims: Vec<(f32, f32)> = selected_pages
            .iter()
            .map(|p| {
                if p.rotation % 180 == 90 {
                    (p.height_pt.max(1.0), p.width_pt.max(1.0))
                } else {
                    (p.width_pt.max(1.0), p.height_pt.max(1.0))
                }
            })
            .collect();

        let temp_tab = DocumentTab {
            id: tab.id.clone(),
            title: tab.title.clone(),
            pages: selected_pages,
            dirty: false,
            save_path: None,
            sibling_image_nav: None,
        };

        std::fs::create_dir_all(&self.cache_dir)?;
        let out_path = self
            .cache_dir
            .join(format!("print_job_{}.pdf", Uuid::new_v4()));

        let opts = ExportOptions {
            output_path: out_path.clone(),
            strip_metadata: false,
            normalize_a4: false,
            compression: CompressionPreset::Original,
            redact_dpi: 300,
            include_brief: true,
            corporate_footer,
        };
        export_tab_to_pdf(
            &temp_tab,
            &self.sources,
            &opts,
            &self.renderer,
            Some(&self.stamps_dir),
        )?;

        Ok((out_path, tab.title.clone(), dims))
    }

    pub fn extract_tab_all_text(&self, tab_id: &str) -> Result<String> {
        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        extract_tab_text(tab, &self.sources, &self.renderer)
    }

    pub fn reverse_pages(&mut self, tab_id: &str) -> Result<WorkspaceSnapshot> {
        let len = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?
            .pages
            .len();
        if len < 2 {
            return Ok(self.snapshot());
        }
        self.push_undo("페이지 역순 정렬");
        let tab = self.tabs.iter_mut().find(|t| t.id == tab_id).unwrap();
        tab.pages.reverse();
        tab.dirty = true;
        self.last_status = Some("전체 페이지 순서를 반대로 뒤집었습니다.".into());
        Ok(self.snapshot())
    }

    pub fn search_tab_text(&self, tab_id: &str, query: &str) -> Result<Vec<SearchHit>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let q_lower = q.to_lowercase();
        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;

        let mut hits = Vec::new();
        for (idx, page) in tab.pages.iter().enumerate() {
            let Some(src) = self.sources.get(&page.source_id) else {
                continue;
            };
            let page_text = if self.renderer.is_available() {
                self.renderer
                    .extract_page_text_boxes(&src.pdf_backing_path, page.source_page_index)
                    .map(|e| e.full_text)
                    .unwrap_or_default()
            } else {
                lopdf::Document::load(&src.pdf_backing_path)
                    .ok()
                    .and_then(|d| d.extract_text(&[page.source_page_index + 1]).ok())
                    .unwrap_or_default()
            };
            if page_text.is_empty() {
                continue;
            }
            let lower = page_text.to_lowercase();
            let count = lower.matches(&q_lower).count();
            if count > 0 {
                let snippet = build_snippet(&page_text, &lower, &q_lower);
                hits.push(SearchHit {
                    page_node_id: page.node_id.clone(),
                    page_number: idx + 1,
                    match_count: count,
                    snippet,
                });
            }
        }
        Ok(hits)
    }

    /// Returns PDF internal bookmarks (via PDFium) plus merged document TOC headers for the left Bookmark/TOC pane.
    pub fn get_tab_bookmarks(&self, tab_id: &str) -> Result<Vec<BookmarkItem>> {
        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;

        let mut items: Vec<BookmarkItem> = Vec::new();
        let mut seen_sources: Vec<(String, usize)> = Vec::new();
        for (idx, p) in tab.pages.iter().enumerate() {
            if !seen_sources.iter().any(|(sid, _)| sid == &p.source_id) {
                seen_sources.push((p.source_id.clone(), idx));
            }
        }

        let multi_source = seen_sources.len() > 1;
        for (source_id, first_tab_idx) in seen_sources {
            let Some(src) = self.sources.get(&source_id) else {
                continue;
            };
            let first_node_id = tab.pages[first_tab_idx].node_id.clone();

            let pdf_bms = if self.renderer.is_available() {
                self.renderer
                    .extract_pdf_bookmarks(&src.pdf_backing_path)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };

            if multi_source || pdf_bms.is_empty() {
                items.push(BookmarkItem {
                    title: src.original_name.clone(),
                    level: 0,
                    page_number: first_tab_idx + 1,
                    page_node_id: first_node_id.clone(),
                    source_name: src.original_name.clone(),
                    is_document_header: true,
                });
            }

            let level_offset = if multi_source { 1 } else { 0 };
            for (title, level, maybe_src_page) in pdf_bms {
                let mapped = maybe_src_page.and_then(|sp| {
                    tab.pages
                        .iter()
                        .enumerate()
                        .find(|(_, p)| p.source_id == source_id && p.source_page_index == sp)
                });
                let (page_number, page_node_id) = match mapped {
                    Some((i, p)) => (i + 1, p.node_id.clone()),
                    None => (first_tab_idx + 1, first_node_id.clone()),
                };
                items.push(BookmarkItem {
                    title,
                    level: level + level_offset,
                    page_number,
                    page_node_id,
                    source_name: src.original_name.clone(),
                    is_document_header: false,
                });
            }
        }

        Ok(items)
    }

    /// The image a quick-viewer tab shows: a single standalone image file from disk.
    pub fn viewer_image(&self, tab_id: &str) -> Option<ViewerImage> {
        let tab = self.tabs.iter().find(|t| t.id == tab_id)?;
        let [page] = tab.pages.as_slice() else {
            return None;
        };
        let src = self.sources.get(&page.source_id)?;
        if page.source_format != FileFormat::Image || src.original_path.starts_with(&self.cache_dir)
        {
            return None;
        }
        Some(ViewerImage {
            path: src.original_path.clone(),
            name: src.original_name.clone(),
            cache_dir: self.cache_dir.clone(),
            prefer_native_com: self.prefer_native_com,
            image_margin_mm: self.image_margin_mm,
            renderer: Arc::clone(&self.renderer),
        })
    }

    /// Shows `next` in place of `shown`, unless the tab moved on while `next` was being converted.
    pub fn show_next_image(
        &mut self,
        tab_id: &str,
        shown: &ViewerImage,
        next: Option<PreparedFile>,
    ) -> WorkspaceSnapshot {
        let still_shown = self
            .viewer_image(tab_id)
            .is_some_and(|now| now.path == shown.path);
        if let Some(mut file) = next.filter(|_| still_shown) {
            let nav = file.sibling_nav.take();
            let pages = self.add_source(file);
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.title = pages[0].source_name.clone();
                if let Some(nav) = &nav {
                    self.last_status = Some(format!(
                        "{} ({}/{})",
                        tab.title,
                        nav.current_index + 1,
                        nav.total_count
                    ));
                }
                tab.pages = pages;
                tab.dirty = false;
                tab.save_path = None;
                tab.sibling_image_nav = nav;
            }
        }
        self.snapshot()
    }

    /// Quick Image Viewer: navigates to the next (`delta > 0`) or previous (`delta < 0`) image in the same
    /// folder using natural sort order.
    pub fn navigate_sibling_image(
        &mut self,
        tab_id: &str,
        delta: i32,
    ) -> Result<WorkspaceSnapshot> {
        let Some(shown) = self.viewer_image(tab_id) else {
            return Ok(self.snapshot());
        };
        let next = shown.step(delta)?;
        Ok(self.show_next_image(tab_id, &shown, next))
    }

    /// Resolves the original image file path on disk for a given tab/page node when the source is an Image.
    pub fn resolve_page_original_image_path(&self, tab_id: &str, node_id: &str) -> Option<PathBuf> {
        let tab = self.tabs.iter().find(|t| t.id == tab_id)?;
        let page = tab.pages.iter().find(|p| p.node_id == node_id)?;
        if page.source_format != FileFormat::Image {
            return None;
        }
        let src = self.sources.get(&page.source_id)?;
        if src.original_path.is_file() {
            Some(src.original_path.clone())
        } else {
            None
        }
    }

    /// Quick Image Viewer: deletes the currently viewed standalone image file using `delete_fn`
    /// (typically Windows Recycle Bin) and automatically advances to the next/previous image in the folder.
    pub fn delete_current_sibling_image<F>(
        &mut self,
        tab_id: &str,
        delete_fn: F,
    ) -> Result<WorkspaceSnapshot>
    where
        F: FnOnce(&Path) -> std::result::Result<(), String>,
    {
        let shown = self.deletable_viewer_image(tab_id)?;
        let next = shown.delete_and_step(delete_fn)?;
        Ok(self.finish_image_delete(tab_id, &shown, next))
    }

    pub fn deletable_viewer_image(&self, tab_id: &str) -> Result<ViewerImage> {
        self.viewer_image(tab_id)
            .filter(|shown| shown.path.is_file())
            .ok_or_else(|| {
                SuperPdfError::NotFound("삭제할 원본 이미지 파일을 찾을 수 없습니다.".into())
            })
    }

    /// Moves the tab on after its image `shown` was deleted, closing it when the folder has none left.
    pub fn finish_image_delete(
        &mut self,
        tab_id: &str,
        shown: &ViewerImage,
        next: Option<PreparedFile>,
    ) -> WorkspaceSnapshot {
        let place = match next.as_ref().and_then(|f| f.sibling_nav.as_ref()) {
            Some(nav) => format!("{}/{}", nav.current_index + 1, nav.total_count),
            None => "폴더에 남은 이미지가 없습니다".into(),
        };
        if next.is_some() {
            self.show_next_image(tab_id, shown, next);
        } else {
            self.tabs.retain(|t| t.id != tab_id);
            if self.active_tab_id.as_deref() == Some(tab_id) {
                self.active_tab_id = self.tabs.first().map(|t| t.id.clone());
            }
        }
        self.last_status = Some(format!("🗑 {} 휴지통으로 삭제됨 ({place})", shown.name));
        self.snapshot()
    }

    /// Snapshots the inputs needed to render a composited page (with mosaic/stamps/overlays)
    /// outside the session mutex.
    pub fn page_render_inputs(
        &self,
        tab_id: &str,
        node_id: &str,
    ) -> Result<(PageNode, PathBuf, PathBuf, Arc<PdfRenderer>)> {
        let node = self
            .get_page_node(tab_id, node_id)
            .ok_or_else(|| SuperPdfError::NotFound("페이지를 찾을 수 없습니다.".into()))?
            .clone();
        let pdf_path = self
            .resolve_source_pdf(&node.source_id)
            .ok_or_else(|| SuperPdfError::NotFound("원본 PDF 경로를 찾을 수 없습니다.".into()))?
            .to_path_buf();
        Ok((node, pdf_path, self.stamps_dir.clone(), self.renderer()))
    }

    /// Renders a single page (or normalized crop region) with all edits (mosaic, redaction, stamps,
    /// highlights, evidence numbers) burned into RGB pixels.
    pub fn render_composited_page_rgb(
        &self,
        tab_id: &str,
        node_id: &str,
        width_px: u32,
        crop: Option<NormalizedRect>,
    ) -> Result<(Vec<u8>, u32, u32)> {
        let (node, pdf_path, stamps_dir, renderer) = self.page_render_inputs(tab_id, node_id)?;
        pdf_ops::render_composited_page_rgb(
            &node,
            &pdf_path,
            width_px,
            crop,
            &renderer,
            Some(&stamps_dir),
        )
    }

    /// Renders a single page (or normalized crop region) with all edits burned into PNG bytes.
    pub fn render_composited_page_png(
        &self,
        tab_id: &str,
        node_id: &str,
        width_px: u32,
        crop: Option<NormalizedRect>,
    ) -> Result<(Vec<u8>, u32, u32)> {
        let (node, pdf_path, stamps_dir, renderer) = self.page_render_inputs(tab_id, node_id)?;
        pdf_ops::render_composited_page_png(
            &node,
            &pdf_path,
            width_px,
            crop,
            &renderer,
            Some(&stamps_dir),
        )
    }

    pub fn export_tab_pages_as_pngs(
        &self,
        tab_id: &str,
        output_dir: &Path,
        width_px: u32,
    ) -> Result<Vec<PathBuf>> {
        let tab = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .ok_or_else(|| SuperPdfError::NotFound(tab_id.into()))?;
        std::fs::create_dir_all(output_dir)?;
        let stem = tab.title.trim_end_matches(".pdf");
        let mut out_paths = Vec::with_capacity(tab.pages.len());

        for (idx, p) in tab.pages.iter().enumerate() {
            let src = self
                .sources
                .get(&p.source_id)
                .ok_or_else(|| SuperPdfError::NotFound(p.source_id.clone()))?;
            let (png, _, _) = pdf_ops::render_composited_page_png(
                p,
                &src.pdf_backing_path,
                width_px,
                None,
                &self.renderer,
                Some(&self.stamps_dir),
            )?;
            let out_file = output_dir.join(format!("{stem}_p{:03}.png", idx + 1));
            std::fs::write(&out_file, png)?;
            out_paths.push(out_file);
        }
        Ok(out_paths)
    }

    fn active_tab_mut(&mut self) -> Option<&mut DocumentTab> {
        let id = self.active_tab_id.as_ref()?;
        self.tabs.iter_mut().find(|t| &t.id == id)
    }

    fn push_undo(&mut self, description: &str) {
        self.history.push(HistoryEntry {
            tabs: self.tabs.clone(),
            active_tab_id: self.active_tab_id.clone(),
            description: description.to_string(),
        });
    }
}

fn build_snippet(orig: &str, lower: &str, q_lower: &str) -> String {
    let Some(byte_pos) = lower.find(q_lower) else {
        return orig.chars().take(60).collect();
    };
    let prefix_chars = lower[..byte_pos].chars().count();
    let chars: Vec<char> = orig.chars().collect();
    let start = prefix_chars.saturating_sub(18);
    let end = (prefix_chars + q_lower.chars().count() + 26).min(chars.len());
    let mut s: String = chars[start..end].iter().collect();
    s = s.replace(['\r', '\n'], " ");
    if start > 0 {
        s = format!("…{s}");
    }
    if end < chars.len() {
        s.push('…');
    }
    s
}

fn is_supported_image_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff"
            )
        })
        .unwrap_or(false)
}

fn list_sibling_images(path: &Path) -> Vec<PathBuf> {
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| (e.path(), e.file_type()))
        // The listing already carries the file type; asking again per file is slow in large or network folders
        .filter(|(p, kind)| {
            is_supported_image_ext(p)
                && kind
                    .as_ref()
                    .is_ok_and(|k| k.is_file() || (k.is_symlink() && p.is_file()))
        })
        .map(|(p, _)| p)
        .collect();
    files.sort_by(|a, b| {
        let na = a.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let nb = b.file_name().and_then(|s| s.to_str()).unwrap_or("");
        natural_cmp(na, nb)
    });
    files
}

/// Place of `path` among the images of its folder.
fn sibling_nav(siblings: &[PathBuf], path: &Path) -> Option<SiblingImageNav> {
    if siblings.is_empty() {
        return None;
    }
    Some(SiblingImageNav {
        current_index: siblings
            .iter()
            .position(|p| paths_equal_ci(p, path))
            .unwrap_or(0),
        total_count: siblings.len(),
        folder_name: path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string(),
    })
}

fn paths_equal_ci(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

/// Natural numeric sort (matches Windows Explorer: `img2.jpg` before `img10.jpg`).
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ac.len() && j < bc.len() {
        if ac[i].is_ascii_digit() && bc[j].is_ascii_digit() {
            let i0 = i;
            while i < ac.len() && ac[i].is_ascii_digit() {
                i += 1;
            }
            let j0 = j;
            while j < bc.len() && bc[j].is_ascii_digit() {
                j += 1;
            }
            let na: u128 = ac[i0..i].iter().collect::<String>().parse().unwrap_or(0);
            let nb: u128 = bc[j0..j].iter().collect::<String>().parse().unwrap_or(0);
            match na.cmp(&nb) {
                std::cmp::Ordering::Equal => {}
                ord => return ord,
            }
        } else {
            let ca = ac[i].to_lowercase().next().unwrap_or(ac[i]);
            let cb = bc[j].to_lowercase().next().unwrap_or(bc[j]);
            match ca.cmp(&cb) {
                std::cmp::Ordering::Equal => {
                    i += 1;
                    j += 1;
                }
                ord => return ord,
            }
        }
    }
    ac.len().cmp(&bc.len())
}
