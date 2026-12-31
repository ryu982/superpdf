use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum FileFormat {
    Pdf,
    Image,
    Hwp,
    Hwpx,
    Docx,
}

impl FileFormat {
    pub fn label(&self) -> &'static str {
        match self {
            FileFormat::Pdf => "PDF",
            FileFormat::Image => "IMG",
            FileFormat::Hwp => "HWP",
            FileFormat::Hwpx => "HWPX",
            FileFormat::Docx => "DOCX",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversionTier {
    NativePdf,
    ImageLossless,
    WindowsHancomCom,
    WindowsWordCom,
    BuiltinRust,
    LibreOffice,
}

impl ConversionTier {
    pub fn display_label(&self) -> &'static str {
        match self {
            ConversionTier::NativePdf => "원본 무손실",
            ConversionTier::ImageLossless => "이미지 직접 변환",
            ConversionTier::WindowsHancomCom => "한글 COM 원본 변환",
            ConversionTier::WindowsWordCom => "MS Word 원본 변환",
            ConversionTier::BuiltinRust => "내장 고속 엔진 변환",
            ConversionTier::LibreOffice => "LibreOffice 변환",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceDocument {
    pub id: String,
    pub original_path: PathBuf,
    pub original_name: String,
    pub format: FileFormat,
    pub conversion_tier: ConversionTier,
    pub conversion_label: String,
    pub pdf_backing_path: PathBuf,
    pub content_hash: String,
    pub page_count: u32,
    pub conversion_ms: u64,
    pub notice: Option<String>,
    /// Size and time of the original file when it was opened.
    #[serde(skip)]
    pub file_stat: (u64, u128),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PageRole {
    #[default]
    General,
    Brief,
    Evidence,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorporateFooter {
    pub enabled: bool,
    pub firm_name: String,
    pub address: String,
    pub contact: String,
    pub bottom_margin_mm: f32,
    pub apply_to_brief_only: bool,
}

impl Default for CorporateFooter {
    fn default() -> Self {
        Self {
            enabled: false,
            firm_name: String::new(),
            address: String::new(),
            contact: String::new(),
            bottom_margin_mm: 25.0,
            apply_to_brief_only: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredStamp {
    pub id: String,
    pub name: String,
    pub width_px: u32,
    pub height_px: u32,
    pub default_size_mm: f32,
}

fn default_text_font_family() -> String {
    "malgun".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EditLayer {
    TextInsert {
        id: String,
        x_pct: f32,
        y_pct: f32,
        w_pct: f32,
        text: String,
        font_size_pt: f32,
        color_hex: String,
        #[serde(default = "default_text_font_family")]
        font_family: String,
        #[serde(default)]
        bold: bool,
    },
    Highlight {
        id: String,
        x_pct: f32,
        y_pct: f32,
        w_pct: f32,
        h_pct: f32,
        color_hex: String,
        opacity: f32,
    },
    RectOutline {
        id: String,
        x_pct: f32,
        y_pct: f32,
        w_pct: f32,
        h_pct: f32,
        color_hex: String,
        stroke_pt: f32,
    },
    Stamp {
        id: String,
        x_pct: f32,
        y_pct: f32,
        w_pct: f32,
        h_pct: f32,
        label: String,
        color_hex: String,
        vertical: bool,
    },
    /// Registered transparent PNG seal / stamp placed on a PDF page.
    ImageStamp {
        id: String,
        stamp_id: String,
        stamp_name: String,
        x_pct: f32,
        y_pct: f32,
        w_pct: f32,
        h_pct: f32,
        opacity: f32,
    },
    /// CDSS-style fixed right-center evidence stamp (right margin 0.5cm = 5mm, vertical text, upright numbers).
    EvidenceStamp {
        id: String,
        prefix: String,            // "노", "사", "증", "첨부", "갑", "을"
        number: u32,               // 1, 2, 3...
        sub_number: Option<String>, // 가지번호 e.g. "1", "2" -> "제1호증의 2"
        color_hex: String,         // default "#C81E1E"
        font_size_pt: f32,         // default 15.0
        right_margin_mm: f32,      // default 5.0 (0.5cm)
        slot_index: u8,            // 0 = rightmost, 1 = next left side-by-side on same page
        locked: bool,              // 번호 고정 (일괄 재채번 시 유지)
    },
    StickyNote {
        id: String,
        x_pct: f32,
        y_pct: f32,
        text: String,
    },
    VisualMosaic {
        id: String,
        x_pct: f32,
        y_pct: f32,
        w_pct: f32,
        h_pct: f32,
        block_px: u8,
    },
    TrueRedaction {
        id: String,
        x_pct: f32,
        y_pct: f32,
        w_pct: f32,
        h_pct: f32,
        fill_hex: String,
        replacement_label: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedRect {
    pub x_pct: f32,
    pub y_pct: f32,
    pub w_pct: f32,
    pub h_pct: f32,
}

impl NormalizedRect {
    /// The same place on a page turned clockwise by this many degrees.
    pub fn turned(self, degrees: u16) -> Self {
        let Self {
            x_pct: x,
            y_pct: y,
            w_pct: w,
            h_pct: h,
        } = self;
        let (x_pct, y_pct, w_pct, h_pct) = match degrees {
            90 => (1.0 - y - h, x, h, w),
            180 => (1.0 - x - w, 1.0 - y - h, w, h),
            270 => (y, 1.0 - x - w, h, w),
            _ => (x, y, w, h),
        };
        Self {
            x_pct,
            y_pct,
            w_pct,
            h_pct,
        }
    }
}

impl EditLayer {
    /// Turns a mark clockwise along with its page, `width` by `height` as shown so far, so that it stays on what it
    /// covers. Stamps and text stay upright and as large as they are, an evidence number has its fixed place.
    pub fn turn(&mut self, degrees: u16, (width, height): (f32, f32)) {
        let (mut text_w, mut text_h);
        let (x, y, w, h, is_upright) = match self {
            EditLayer::Highlight {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                ..
            }
            | EditLayer::RectOutline {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                ..
            }
            | EditLayer::VisualMosaic {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                ..
            }
            | EditLayer::TrueRedaction {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                ..
            } => (x_pct, y_pct, w_pct, h_pct, false),
            EditLayer::Stamp {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                ..
            }
            | EditLayer::ImageStamp {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                ..
            } => (x_pct, y_pct, w_pct, h_pct, true),
            EditLayer::TextInsert {
                x_pct,
                y_pct,
                text,
                font_size_pt,
                ..
            } => {
                let letters: f32 = text
                    .chars()
                    .map(|c| if c.is_ascii() { 0.6 } else { 1.0 })
                    .sum();
                text_w = letters * *font_size_pt / width;
                text_h = 1.3 * *font_size_pt / height;
                (x_pct, y_pct, &mut text_w, &mut text_h, true)
            }
            EditLayer::StickyNote { x_pct, y_pct, .. } => {
                (text_w, text_h) = (148.0 / width, 24.0 / height);
                (x_pct, y_pct, &mut text_w, &mut text_h, true)
            }
            EditLayer::EvidenceStamp { .. } => return,
        };
        let new = NormalizedRect {
            x_pct: *x,
            y_pct: *y,
            w_pct: *w,
            h_pct: *h,
        }
        .turned(degrees);
        (*x, *y, *w, *h) = (new.x_pct, new.y_pct, new.w_pct, new.h_pct);
        if is_upright && degrees % 180 == 90 {
            (*w, *h) = (new.h_pct * width / height, new.w_pct * height / width);
            *x = (new.x_pct + (new.w_pct - *w) / 2.0).clamp(0.0, (1.0 - *w).max(0.0));
            *y = (new.y_pct + (new.h_pct - *h) / 2.0).clamp(0.0, (1.0 - *h).max(0.0));
        }
    }

    pub fn id(&self) -> &str {
        match self {
            EditLayer::TextInsert { id, .. }
            | EditLayer::Highlight { id, .. }
            | EditLayer::RectOutline { id, .. }
            | EditLayer::Stamp { id, .. }
            | EditLayer::ImageStamp { id, .. }
            | EditLayer::EvidenceStamp { id, .. }
            | EditLayer::StickyNote { id, .. }
            | EditLayer::VisualMosaic { id, .. }
            | EditLayer::TrueRedaction { id, .. } => id,
        }
    }

    /// What a mosaic or a blackout hides.
    pub fn cover(&self) -> Option<NormalizedRect> {
        match *self {
            EditLayer::VisualMosaic {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                ..
            }
            | EditLayer::TrueRedaction {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                ..
            } => Some(NormalizedRect {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
            }),
            _ => None,
        }
    }

    pub fn requires_pixel_sanitization(&self) -> bool {
        self.cover().is_some()
    }

    pub fn is_vector_overlay(&self) -> bool {
        match self {
            EditLayer::EvidenceStamp { .. }
            | EditLayer::ImageStamp { .. }
            | EditLayer::Stamp { .. }
            | EditLayer::TextInsert { .. }
            | EditLayer::StickyNote { .. } => true,
            EditLayer::TrueRedaction {
                replacement_label: Some(lbl),
                ..
            } if !lbl.trim().is_empty() => true,
            _ => false,
        }
    }
}

/// Formats an EvidenceStamp into upright vertical tokens matching cdss.cheong.in.
/// Korean chars split one-per-row; multi-digit numbers stay upright horizontally in one row.
pub fn format_evidence_tokens(prefix: &str, number: u32, sub_number: Option<&str>) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let p = prefix.trim();
    if !p.is_empty() {
        for ch in p.chars() {
            if !ch.is_whitespace() {
                tokens.push(ch.to_string());
            }
        }
    }
    if p == "첨부" {
        tokens.push(number.to_string());
        if let Some(sub) = sub_number.map(str::trim).filter(|s| !s.is_empty()) {
            tokens.push("-".into());
            tokens.push(sub.to_string());
        }
    } else {
        tokens.push("제".into());
        tokens.push(number.to_string());
        tokens.push("호".into());
        tokens.push("증".into());
        if let Some(sub) = sub_number.map(str::trim).filter(|s| !s.is_empty()) {
            tokens.push("의".into());
            tokens.push(sub.to_string());
        }
    }
    tokens
}

pub fn format_evidence_label(prefix: &str, number: u32, sub_number: Option<&str>) -> String {
    let p = prefix.trim();
    let sub = sub_number.map(str::trim).filter(|s| !s.is_empty());
    if p == "첨부" {
        match sub {
            Some(s) => format!("첨부 {number}-{s}"),
            None => format!("첨부 {number}"),
        }
    } else {
        match sub {
            Some(s) => format!("{p} 제{number}호증의 {s}"),
            None => format!("{p} 제{number}호증"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageNode {
    pub node_id: String,
    pub source_id: String,
    pub source_name: String,
    pub source_format: FileFormat,
    pub conversion_tier: ConversionTier,
    pub conversion_label: String,
    pub source_page_index: u32,
    pub rotation: u16,
    pub width_pt: f32,
    pub height_pt: f32,
    #[serde(default)]
    pub role: PageRole,
    pub layers: Vec<EditLayer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiblingImageNav {
    pub current_index: usize,
    pub total_count: usize,
    pub folder_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentTab {
    pub id: String,
    pub title: String,
    pub pages: Vec<PageNode>,
    pub dirty: bool,
    #[serde(default)]
    pub save_path: Option<PathBuf>,
    #[serde(default)]
    pub sibling_image_nav: Option<SiblingImageNav>,
}

impl DocumentTab {
    /// An empty tab without a file of its own to save to: whatever is put into it next makes it a new document.
    pub fn is_blank(&self) -> bool {
        self.pages.is_empty() && self.save_path.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropTargetMode {
    MergeEnd,
    MergeAt(usize),
    NewTab,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiiKind {
    Rrn,
    Phone,
    Email,
    BankAccount,
    BizNumber,
    KoreanName,
}

impl PiiKind {
    pub fn label(&self) -> &'static str {
        match self {
            PiiKind::Rrn => "주민등록번호",
            PiiKind::Phone => "연락처",
            PiiKind::Email => "이메일",
            PiiKind::BankAccount => "계좌번호",
            PiiKind::BizNumber => "사업자번호",
            PiiKind::KoreanName => "성명",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiiMatch {
    pub id: String,
    pub kind: PiiKind,
    pub kind_label: String,
    pub value: String,
    pub mask_preview: String,
    pub page_node_id: String,
    pub page_number: usize,
    pub x_pct: Option<f32>,
    pub y_pct: Option<f32>,
    pub w_pct: Option<f32>,
    pub h_pct: Option<f32>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompressionPreset {
    Original,
    Balanced,
    Compact,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportOptions {
    pub output_path: PathBuf,
    pub strip_metadata: bool,
    pub normalize_a4: bool,
    pub compression: CompressionPreset,
    pub redact_dpi: u16,
    #[serde(default = "default_true")]
    pub include_brief: bool,
    #[serde(default)]
    pub corporate_footer: Option<CorporateFooter>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineCapabilities {
    pub pdfium_available: bool,
    pub hancom_com_available: bool,
    pub word_com_available: bool,
    pub libreoffice_available: bool,
    pub korean_font_available: bool,
    pub platform: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSnapshot {
    pub tabs: Vec<DocumentTab>,
    pub active_tab_id: Option<String>,
    pub can_undo: bool,
    pub can_redo: bool,
    pub capabilities: EngineCapabilities,
    pub last_status: Option<String>,
    /// Hancom and Word documents still being converted.
    pub converting: usize,
    /// Files that could not be opened or changed while being edited, each with the reason, until the reader closes
    /// the notice.
    pub open_failures: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportDocFormat {
    Pdf,
    Hwp,
    Hwpx,
    Docx,
}

impl ExportDocFormat {
    pub fn label(&self) -> &'static str {
        match self {
            ExportDocFormat::Pdf => "PDF",
            ExportDocFormat::Hwp => "HWP",
            ExportDocFormat::Hwpx => "HWPX",
            ExportDocFormat::Docx => "DOCX",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedExportReport {
    pub output_path: PathBuf,
    pub format: ExportDocFormat,
    pub page_count: usize,
    pub file_size_bytes: u64,
    pub engine: String,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReport {
    pub output_path: PathBuf,
    pub page_count: usize,
    pub file_size_bytes: u64,
    pub sanitized_pages: usize,
    pub metadata_stripped: bool,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub page_node_id: String,
    pub page_number: usize,
    pub match_count: usize,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookmarkItem {
    pub title: String,
    pub level: u32,
    pub page_number: usize,
    pub page_node_id: String,
    pub source_name: String,
    pub is_document_header: bool,
}
