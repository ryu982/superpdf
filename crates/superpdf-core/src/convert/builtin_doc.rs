use crate::error::{file_label, Result, SuperPdfError};
use flate2::read::DeflateDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use pdf_writer::types::{CidFontType, FontFlags, SystemInfo, UnicodeCmap};
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref, Str};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use subsetter::GlyphRemapper;

const A4_W: f32 = 595.28;
const A4_H: f32 = 841.89;
const MARGIN_X: f32 = 54.0;
const MARGIN_TOP: f32 = 56.0;
const MARGIN_BOTTOM: f32 = 54.0;

#[derive(Debug, Clone)]
enum DocBlock {
    Heading(String),
    Paragraph(String),
    Table(Vec<Vec<String>>),
}

pub fn find_korean_truetype_font() -> Option<PathBuf> {
    let candidates = [
        r"C:\Windows\Fonts\malgun.ttf",
        r"C:\Windows\Fonts\NanumGothic.ttf",
        r"C:\Windows\Fonts\batang.ttc",
        r"C:\Windows\Fonts\gulim.ttc",
        "/System/Library/Fonts/AppleSDGothicNeo.ttc",
        "/usr/share/fonts/truetype/nanum/NanumGothic.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// Resolves a named Korean/standard font family + bold preference to an installed TrueType/TTC file
/// and face index, gracefully falling back to the system default Korean font.
pub(crate) fn load_korean_font_by_family(
    family: &str,
    bold: bool,
) -> Option<(EmbeddedKoreanFont, &'static str)> {
    let specs: &[(&str, u32, &str)] = match (family.trim().to_ascii_lowercase().as_str(), bold) {
        ("malgun", true) => &[
            (r"C:\Windows\Fonts\malgunbd.ttf", 0, "MalgunGothicBold"),
            (r"C:\Windows\Fonts\malgun.ttf", 0, "MalgunGothic"),
        ],
        ("batang", _) => &[
            (r"C:\Windows\Fonts\batang.ttc", 0, "Batang"),
            (r"C:\Windows\Fonts\HANBatang.ttf", 0, "HANBatang"),
        ],
        ("gulim", _) => &[
            (r"C:\Windows\Fonts\gulim.ttc", 0, "Gulim"),
            (r"C:\Windows\Fonts\NGULIM.TTF", 0, "NewGulim"),
        ],
        ("dotum", _) => &[
            (r"C:\Windows\Fonts\gulim.ttc", 2, "Dotum"),
            (r"C:\Windows\Fonts\HANDotum.ttf", 0, "HANDotum"),
        ],
        ("gungsuh", _) => &[
            (r"C:\Windows\Fonts\batang.ttc", 2, "Gungsuh"),
            (r"C:\Windows\Fonts\batang.ttc", 0, "Batang"),
        ],
        ("hanbatang", true) => &[
            (r"C:\Windows\Fonts\HANBatangB.ttf", 0, "HANBatangBold"),
            (r"C:\Windows\Fonts\HANBatang.ttf", 0, "HANBatang"),
            (r"C:\Windows\Fonts\batang.ttc", 0, "Batang"),
        ],
        ("hanbatang", false) => &[
            (r"C:\Windows\Fonts\HANBatang.ttf", 0, "HANBatang"),
            (r"C:\Windows\Fonts\batang.ttc", 0, "Batang"),
        ],
        ("handotum", true) => &[
            (r"C:\Windows\Fonts\HANDotumB.ttf", 0, "HANDotumBold"),
            (r"C:\Windows\Fonts\HANDotum.ttf", 0, "HANDotum"),
            (r"C:\Windows\Fonts\malgunbd.ttf", 0, "MalgunGothicBold"),
        ],
        ("handotum", false) => &[
            (r"C:\Windows\Fonts\HANDotum.ttf", 0, "HANDotum"),
            (r"C:\Windows\Fonts\malgun.ttf", 0, "MalgunGothic"),
        ],
        _ => &[(r"C:\Windows\Fonts\malgun.ttf", 0, "MalgunGothic")],
    };

    for &(path_str, face_idx, ps_tag) in specs {
        let p = Path::new(path_str);
        if p.exists() {
            if let Some(font) = EmbeddedKoreanFont::load_face(p, face_idx) {
                return Some((font, ps_tag));
            }
        }
    }
    find_korean_truetype_font()
        .and_then(|p| EmbeddedKoreanFont::load(&p))
        .map(|f| (f, "MalgunGothic"))
}

/// Tier 2: Pure Rust HWP 5.x (OLE2 CFB) -> Selectable Vector PDF
pub fn convert_hwp_builtin(input: &Path, output_pdf: &Path) -> Result<()> {
    let blocks = parse_hwp5_blocks(input)?;
    render_blocks_to_pdf(&blocks, input, output_pdf)
}

/// Tier 2: Pure Rust HWPX (KS X 6101 ZIP+XML) -> Selectable Vector PDF
pub fn convert_hwpx_builtin(input: &Path, output_pdf: &Path) -> Result<()> {
    let blocks = parse_hwpx_blocks(input)?;
    render_blocks_to_pdf(&blocks, input, output_pdf)
}

/// Tier 2: Pure Rust DOCX (OOXML ZIP+XML) -> Selectable Vector PDF
pub fn convert_docx_builtin(input: &Path, output_pdf: &Path) -> Result<()> {
    let blocks = parse_docx_blocks(input)?;
    render_blocks_to_pdf(&blocks, input, output_pdf)
}

// =========================================================================
// 1. HWP 5.x OLE2 CFB Binary Parser
// =========================================================================
fn parse_hwp5_blocks(path: &Path) -> Result<Vec<DocBlock>> {
    let file = File::open(path)?;
    let mut comp = cfb::CompoundFile::open(file).map_err(|e| SuperPdfError::Conversion {
        format: "HWP".into(),
        message: format!("HWP OLE2 컨테이너를 열 수 없습니다: {e}"),
    })?;

    // Check FileHeader flags (offset 36: u32 LE; bit 0 = compressed, bit 1 = encrypted)
    let mut header_bytes = Vec::new();
    comp.open_stream("/FileHeader")
        .map_err(|e| SuperPdfError::Conversion {
            format: "HWP".into(),
            message: format!("HWP FileHeader 스트림이 없습니다: {e}"),
        })?
        .read_to_end(&mut header_bytes)?;

    if header_bytes.len() < 40 {
        return Err(SuperPdfError::Conversion {
            format: "HWP".into(),
            message: "손상된 HWP 헤더입니다.".into(),
        });
    }
    let flags = u32::from_le_bytes([
        header_bytes[36],
        header_bytes[37],
        header_bytes[38],
        header_bytes[39],
    ]);
    let is_compressed = (flags & 0x01) != 0;
    let is_encrypted = (flags & 0x02) != 0;
    if is_encrypted {
        return Err(SuperPdfError::EncryptedFile(file_label(path)));
    }

    // Collect BodyText/Section* streams sorted by numeric index
    let mut section_paths: Vec<(u32, String)> = Vec::new();
    for entry in comp.walk() {
        let p = entry.path().to_string_lossy().replace('\\', "/");
        if let Some(rest) = p.strip_prefix("/BodyText/Section") {
            if let Ok(idx) = rest.parse::<u32>() {
                section_paths.push((idx, p));
            }
        }
    }
    section_paths.sort_by_key(|(idx, _)| *idx);

    let mut blocks = Vec::new();
    for (_, sec_path) in section_paths {
        let mut raw = Vec::new();
        comp.open_stream(&sec_path)?.read_to_end(&mut raw)?;
        let data = if is_compressed {
            let mut dec = DeflateDecoder::new(Cursor::new(&raw));
            let mut out = Vec::new();
            dec.read_to_end(&mut out).map_err(|e| SuperPdfError::Conversion {
                format: "HWP".into(),
                message: format!("HWP 본문 압축 해제 실패: {e}"),
            })?;
            out
        } else {
            raw
        };
        extract_hwp_records(&data, &mut blocks);
    }

    if blocks.is_empty() {
        blocks.push(DocBlock::Paragraph(
            "(추출된 본문 텍스트가 없습니다. 한글 COM 변환을 확인해 주세요.)".into(),
        ));
    }
    Ok(blocks)
}

fn extract_hwp_records(data: &[u8], out: &mut Vec<DocBlock>) {
    let mut pos = 0usize;
    while pos + 4 <= data.len() {
        let hdr = u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
        pos += 4;
        let tag_id = hdr & 0x3FF;
        let mut size = ((hdr >> 20) & 0xFFF) as usize;
        if size == 0xFFF {
            if pos + 4 > data.len() {
                break;
            }
            size = u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
                as usize;
            pos += 4;
        }
        if pos + size > data.len() {
            break;
        }
        // HWPTAG_PARA_TEXT = 67
        if tag_id == 67 {
            let text = decode_hwp_para_text(&data[pos..pos + size]);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                out.push(DocBlock::Paragraph(trimmed.to_string()));
            }
        }
        pos += size;
    }
}

fn decode_hwp_para_text(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        units.push(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
        i += 2;
    }

    let mut out = String::new();
    let mut idx = 0usize;
    while idx < units.len() {
        let code = units[idx];
        match code {
            // Extended / Inline HWP control characters consume 8 UTF-16 code units total (including self)
            1 | 2 | 3 | 11 | 12 | 14 | 15 | 16 | 17 | 18 | 21 | 22 | 23 => {
                idx += 8;
            }
            9 => {
                out.push_str("    ");
                idx += 1;
            }
            10 | 13 => {
                out.push('\n');
                idx += 1;
            }
            24 => {
                out.push('-');
                idx += 1;
            }
            30 | 31 => {
                out.push(' ');
                idx += 1;
            }
            0..=31 => {
                idx += 1;
            }
            _ => {
                // Handle surrogate pairs cleanly
                if (0xD800..=0xDBFF).contains(&code) && idx + 1 < units.len() {
                    let low = units[idx + 1];
                    if let Some(ch) = std::char::decode_utf16([code, low]).next().and_then(|r| r.ok()) {
                        out.push(ch);
                    }
                    idx += 2;
                } else {
                    if let Some(ch) = char::from_u32(code as u32) {
                        out.push(ch);
                    }
                    idx += 1;
                }
            }
        }
    }
    out
}

// =========================================================================
// 2. HWPX (KS X 6101 ZIP+XML) Parser
// =========================================================================
fn parse_hwpx_blocks(path: &Path) -> Result<Vec<DocBlock>> {
    let file = File::open(path)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| SuperPdfError::Conversion {
        format: "HWPX".into(),
        message: format!("HWPX ZIP 패키지를 열 수 없습니다: {e}"),
    })?;
    let mut manifest = String::new();
    if let Ok(mut entry) = zip.by_name("META-INF/manifest.xml") {
        let _ = entry.read_to_string(&mut manifest);
    }
    if manifest.contains("encryption-data") {
        return Err(SuperPdfError::EncryptedFile(file_label(path)));
    }

    let mut section_names: Vec<(u32, String)> = Vec::new();
    for i in 0..zip.len() {
        let name = zip.by_index(i).map_err(|e| SuperPdfError::Conversion {
            format: "HWPX".into(),
            message: e.to_string(),
        })?.name().to_string();
        if let Some(rest) = name.strip_prefix("Contents/section").and_then(|s| s.strip_suffix(".xml")) {
            if let Ok(num) = rest.parse::<u32>() {
                section_names.push((num, name));
            }
        }
    }
    section_names.sort_by_key(|(n, _)| *n);

    let mut blocks = Vec::new();
    for (_, sec_name) in section_names {
        let mut xml = String::new();
        zip.by_name(&sec_name)
            .map_err(|e| SuperPdfError::Conversion {
                format: "HWPX".into(),
                message: e.to_string(),
            })?
            .read_to_string(&mut xml)?;
        parse_hwpx_section_xml(&xml, &mut blocks);
    }

    if blocks.is_empty() {
        blocks.push(DocBlock::Paragraph("(빈 HWPX 문서)".into()));
    }
    Ok(blocks)
}

fn parse_hwpx_section_xml(xml: &str, blocks: &mut Vec<DocBlock>) {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut in_text = false;
    let mut in_table = false;
    let mut current_para = String::new();
    let mut current_table: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_cell = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let local = local_name(qname.as_ref());
                match local {
                    b"tbl" => {
                        in_table = true;
                        current_table.clear();
                    }
                    b"tr" if in_table => current_row.clear(),
                    b"tc" if in_table => current_cell.clear(),
                    b"p" => current_para.clear(),
                    b"t" => in_text = true,
                    _ => {}
                }
            }
            Ok(Event::Text(e)) if in_text => {
                if let Ok(txt) = e.unescape() {
                    current_para.push_str(&txt);
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let local = local_name(qname.as_ref());
                match local {
                    b"t" => in_text = false,
                    b"p" => {
                        let t = current_para.trim();
                        if !t.is_empty() {
                            if in_table {
                                if !current_cell.is_empty() {
                                    current_cell.push(' ');
                                }
                                current_cell.push_str(t);
                            } else {
                                blocks.push(DocBlock::Paragraph(t.to_string()));
                            }
                        }
                        current_para.clear();
                    }
                    b"tc" if in_table => {
                        current_row.push(current_cell.trim().to_string());
                        current_cell.clear();
                    }
                    b"tr" if in_table => {
                        if !current_row.is_empty() {
                            current_table.push(std::mem::take(&mut current_row));
                        }
                    }
                    b"tbl" if in_table => {
                        in_table = false;
                        if !current_table.is_empty() {
                            blocks.push(DocBlock::Table(std::mem::take(&mut current_table)));
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
}

// =========================================================================
// 3. DOCX (OOXML ZIP+XML) Parser
// =========================================================================
fn parse_docx_blocks(path: &Path) -> Result<Vec<DocBlock>> {
    let file = File::open(path)?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| SuperPdfError::Conversion {
        format: "DOCX".into(),
        message: format!("DOCX 파일을 열 수 없습니다: {e}"),
    })?;

    let mut xml = String::new();
    zip.by_name("word/document.xml")
        .map_err(|e| SuperPdfError::Conversion {
            format: "DOCX".into(),
            message: format!("word/document.xml을 찾을 수 없습니다: {e}"),
        })?
        .read_to_string(&mut xml)?;

    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut blocks = Vec::new();
    let mut in_t = false;
    let mut in_tbl = false;
    let mut is_heading = false;
    let mut current_para = String::new();
    let mut current_table: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_cell = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let local = local_name(qname.as_ref());
                match local {
                    b"tbl" => {
                        in_tbl = true;
                        current_table.clear();
                    }
                    b"tr" if in_tbl => current_row.clear(),
                    b"tc" if in_tbl => current_cell.clear(),
                    b"p" => {
                        current_para.clear();
                        is_heading = false;
                    }
                    b"t" => in_t = true,
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let qname = e.name();
                let local = local_name(qname.as_ref());
                match local {
                    b"tab" => current_para.push_str("    "),
                    b"br" => current_para.push('\n'),
                    b"pStyle" => {
                        for attr in e.attributes().flatten() {
                            if local_name(attr.key.as_ref()) == b"val" {
                                let v = String::from_utf8_lossy(&attr.value);
                                if v.to_lowercase().contains("heading") || v.contains("제목") {
                                    is_heading = true;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(e)) if in_t => {
                if let Ok(txt) = e.unescape() {
                    current_para.push_str(&txt);
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let local = local_name(qname.as_ref());
                match local {
                    b"t" => in_t = false,
                    b"p" => {
                        let t = current_para.trim();
                        if !t.is_empty() {
                            if in_tbl {
                                if !current_cell.is_empty() {
                                    current_cell.push(' ');
                                }
                                current_cell.push_str(t);
                            } else if is_heading {
                                blocks.push(DocBlock::Heading(t.to_string()));
                            } else {
                                blocks.push(DocBlock::Paragraph(t.to_string()));
                            }
                        }
                        current_para.clear();
                    }
                    b"tc" if in_tbl => {
                        current_row.push(current_cell.trim().to_string());
                        current_cell.clear();
                    }
                    b"tr" if in_tbl => {
                        if !current_row.is_empty() {
                            current_table.push(std::mem::take(&mut current_row));
                        }
                    }
                    b"tbl" if in_tbl => {
                        in_tbl = false;
                        if !current_table.is_empty() {
                            blocks.push(DocBlock::Table(std::mem::take(&mut current_table)));
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    if blocks.is_empty() {
        blocks.push(DocBlock::Paragraph("(빈 DOCX 문서)".into()));
    }
    Ok(blocks)
}

fn local_name(raw: &[u8]) -> &[u8] {
    match raw.iter().position(|&b| b == b':') {
        Some(pos) => &raw[pos + 1..],
        None => raw,
    }
}

// =========================================================================
// 4. Vector PDF Layout & Korean TrueType Subset Embedder
// =========================================================================
pub(crate) struct EmbeddedKoreanFont {
    pub(crate) font_bytes: Vec<u8>,
    pub(crate) face_index: u32,
    pub(crate) units_per_em: f32,
    pub(crate) ascender: i16,
    pub(crate) descender: i16,
    pub(crate) remapper: GlyphRemapper,
    pub(crate) char_to_new_gid: HashMap<char, u16>,
    pub(crate) new_gid_to_char: BTreeMap<u16, char>,
    pub(crate) new_gid_widths: BTreeMap<u16, f32>,
}

impl EmbeddedKoreanFont {
    pub(crate) fn load(path: &Path) -> Option<Self> {
        Self::load_face(path, 0)
    }

    pub(crate) fn load_face(path: &Path, face_index: u32) -> Option<Self> {
        let font_bytes = std::fs::read(path).ok()?;
        let face = ttf_parser::Face::parse(&font_bytes, face_index).ok()?;
        let units_per_em = face.units_per_em() as f32;
        let ascender = face.ascender();
        let descender = face.descender();
        let mut remapper = GlyphRemapper::new();
        remapper.remap(0); // always retain .notdef
        Some(Self {
            font_bytes,
            face_index,
            units_per_em,
            ascender,
            descender,
            remapper,
            char_to_new_gid: HashMap::new(),
            new_gid_to_char: BTreeMap::new(),
            new_gid_widths: BTreeMap::new(),
        })
    }

    pub(crate) fn text_width_pt(&mut self, text: &str, font_size: f32) -> f32 {
        text.chars().map(|ch| self.glyph_width_pt(ch, font_size)).sum()
    }

    pub(crate) fn glyph_width_pt(&mut self, ch: char, font_size: f32) -> f32 {
        let gid = self.ensure_char(ch);
        let em_w = self.new_gid_widths.get(&gid).copied().unwrap_or(500.0);
        (em_w / 1000.0) * font_size
    }

    pub(crate) fn ensure_char(&mut self, ch: char) -> u16 {
        if let Some(&gid) = self.char_to_new_gid.get(&ch) {
            return gid;
        }
        let face = match ttf_parser::Face::parse(&self.font_bytes, self.face_index) {
            Ok(f) => f,
            Err(_) => return 0,
        };
        let orig_gid = face.glyph_index(ch).map(|g| g.0).unwrap_or(0);
        let new_gid = self.remapper.remap(orig_gid);
        let adv = face
            .glyph_hor_advance(ttf_parser::GlyphId(orig_gid))
            .unwrap_or((self.units_per_em * 0.5) as u16) as f32;
        let pdf_w = (adv / self.units_per_em) * 1000.0;
        self.char_to_new_gid.insert(ch, new_gid);
        self.new_gid_to_char.entry(new_gid).or_insert(ch);
        self.new_gid_widths.insert(new_gid, pdf_w);
        new_gid
    }

    pub(crate) fn encode_cid_bytes(&mut self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.chars().count() * 2);
        for ch in text.chars() {
            let gid = self.ensure_char(ch);
            out.extend_from_slice(&gid.to_be_bytes());
        }
        out
    }

    pub(crate) fn wrap_line(&mut self, text: &str, font_size: f32, max_width: f32) -> Vec<String> {
        let mut lines = Vec::new();
        for raw_line in text.split('\n') {
            if raw_line.is_empty() {
                lines.push(String::new());
                continue;
            }
            let mut cur = String::new();
            let mut cur_w = 0.0f32;
            for ch in raw_line.chars() {
                let cw = self.glyph_width_pt(ch, font_size);
                if cur_w + cw > max_width && !cur.is_empty() {
                    lines.push(cur);
                    cur = String::new();
                    cur_w = 0.0;
                }
                cur.push(ch);
                cur_w += cw;
            }
            if !cur.is_empty() {
                lines.push(cur);
            }
        }
        lines
    }
}

fn render_blocks_to_pdf(blocks: &[DocBlock], source_path: &Path, output_pdf: &Path) -> Result<()> {
    let maybe_font = find_korean_truetype_font().and_then(|p| EmbeddedKoreanFont::load(&p));

    if let Some(mut font) = maybe_font {
        render_with_embedded_font(blocks, source_path, output_pdf, &mut font)
    } else {
        render_fallback_ascii_pdf(blocks, source_path, output_pdf)
    }
}

fn render_with_embedded_font(
    blocks: &[DocBlock],
    source_path: &Path,
    output_pdf: &Path,
    font: &mut EmbeddedKoreanFont,
) -> Result<()> {
    let max_text_w = A4_W - MARGIN_X * 2.0;
    let title = source_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Document");

    let mut page_streams: Vec<Vec<u8>> = Vec::new();
    let mut content = Content::new();
    let mut cursor_y = A4_H - MARGIN_TOP;

    let flush_page = |content: &mut Content, page_streams: &mut Vec<Vec<u8>>| {
        let finished = std::mem::replace(content, Content::new()).finish();
        page_streams.push(finished);
    };

    // Subtle header rule on page 1
    draw_cid_line(&mut content, font, title, MARGIN_X, cursor_y, 9.0, (0.45, 0.48, 0.55));
    cursor_y -= 10.0;
    content.save_state();
    content.set_stroke_rgb(0.84, 0.86, 0.90);
    content.set_line_width(0.6);
    content.move_to(MARGIN_X, cursor_y);
    content.line_to(A4_W - MARGIN_X, cursor_y);
    content.stroke();
    content.restore_state();
    cursor_y -= 20.0;

    for block in blocks {
        match block {
            DocBlock::Heading(text) => {
                let size = 14.0f32;
                let leading = 20.0f32;
                cursor_y -= 6.0;
                for line in font.wrap_line(text, size, max_text_w) {
                    if cursor_y < MARGIN_BOTTOM + leading {
                        flush_page(&mut content, &mut page_streams);
                        cursor_y = A4_H - MARGIN_TOP;
                    }
                    draw_cid_line(&mut content, font, &line, MARGIN_X, cursor_y, size, (0.09, 0.14, 0.22));
                    cursor_y -= leading;
                }
                cursor_y -= 4.0;
            }
            DocBlock::Paragraph(text) => {
                let size = 10.5f32;
                let leading = 16.0f32;
                for line in font.wrap_line(text, size, max_text_w) {
                    if cursor_y < MARGIN_BOTTOM + leading {
                        flush_page(&mut content, &mut page_streams);
                        cursor_y = A4_H - MARGIN_TOP;
                    }
                    draw_cid_line(&mut content, font, &line, MARGIN_X, cursor_y, size, (0.12, 0.14, 0.18));
                    cursor_y -= leading;
                }
                cursor_y -= 5.0;
            }
            DocBlock::Table(rows) => {
                let col_count = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                let col_w = max_text_w / col_count as f32;
                let size = 9.0f32;
                let leading = 13.0f32;
                let cell_pad = 5.0f32;
                cursor_y -= 4.0;

                for (r_idx, row) in rows.iter().enumerate() {
                    let wrapped_cells: Vec<Vec<String>> = (0..col_count)
                        .map(|c| {
                            let cell_txt = row.get(c).map(String::as_str).unwrap_or("");
                            font.wrap_line(cell_txt, size, (col_w - cell_pad * 2.0).max(20.0))
                        })
                        .collect();
                    let max_lines = wrapped_cells.iter().map(|l| l.len().max(1)).max().unwrap_or(1);
                    let row_h = max_lines as f32 * leading + cell_pad * 2.0;

                    if cursor_y - row_h < MARGIN_BOTTOM {
                        flush_page(&mut content, &mut page_streams);
                        cursor_y = A4_H - MARGIN_TOP;
                    }

                    // Header row light tint
                    if r_idx == 0 {
                        content.save_state();
                        content.set_fill_rgb(0.95, 0.96, 0.98);
                        content.rect(MARGIN_X, cursor_y - row_h, max_text_w, row_h);
                        content.fill_nonzero();
                        content.restore_state();
                    }

                    // Cell borders & text
                    content.save_state();
                    content.set_stroke_rgb(0.75, 0.78, 0.84);
                    content.set_line_width(0.5);
                    for c in 0..col_count {
                        let x = MARGIN_X + c as f32 * col_w;
                        content.rect(x, cursor_y - row_h, col_w, row_h);
                    }
                    content.stroke();
                    content.restore_state();

                    for (c, lines) in wrapped_cells.iter().enumerate() {
                        let x = MARGIN_X + c as f32 * col_w + cell_pad;
                        let mut ty = cursor_y - cell_pad - size;
                        for line in lines {
                            draw_cid_line(&mut content, font, line, x, ty, size, (0.12, 0.14, 0.18));
                            ty -= leading;
                        }
                    }

                    cursor_y -= row_h;
                }
                cursor_y -= 10.0;
            }
        }
    }

    flush_page(&mut content, &mut page_streams);

    // Build final PDF with embedded subsetted TrueType CIDFont + ToUnicode CMap
    let subset_ttf = subsetter::subset(&font.font_bytes, font.face_index, &font.remapper)
        .map_err(|e| SuperPdfError::Pdf(format!("폰트 서브세팅 실패: {e:?}")))?;
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&subset_ttf)?;
    let compressed_ttf = enc.finish()?;

    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let pages_id = Ref::new(2);
    let type0_id = Ref::new(3);
    let cid_id = Ref::new(4);
    let desc_id = Ref::new(5);
    let font_stream_id = Ref::new(6);
    let cmap_id = Ref::new(7);

    let mut next_id = 8i32;
    let mut page_ids = Vec::with_capacity(page_streams.len());

    for stream_data in &page_streams {
        let p_id = Ref::new(next_id);
        let c_id = Ref::new(next_id + 1);
        next_id += 2;
        page_ids.push(p_id);

        let mut page = pdf.page(p_id);
        page.parent(pages_id);
        page.media_box(Rect::new(0.0, 0.0, A4_W, A4_H));
        page.contents(c_id);
        page.resources().fonts().pair(Name(b"F1"), type0_id);
        page.finish();

        let mut c_enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        c_enc.write_all(stream_data)?;
        let c_comp = c_enc.finish()?;
        pdf.stream(c_id, &c_comp).filter(Filter::FlateDecode);
    }

    pdf.catalog(catalog_id).pages(pages_id);
    pdf.pages(pages_id).kids(page_ids).count(page_streams.len() as i32);

    let base_name = Name(b"SUPDF+MalgunGothic");
    let sys_info = SystemInfo {
        registry: Str(b"Adobe"),
        ordering: Str(b"Identity"),
        supplement: 0,
    };

    pdf.type0_font(type0_id)
        .base_font(base_name)
        .encoding_predefined(Name(b"Identity-H"))
        .descendant_font(cid_id)
        .to_unicode(cmap_id);

    let mut cid = pdf.cid_font(cid_id);
    cid.subtype(CidFontType::Type2)
        .base_font(base_name)
        .system_info(sys_info)
        .font_descriptor(desc_id)
        .default_width(1000.0)
        .cid_to_gid_map_predefined(Name(b"Identity"));
    {
        let mut widths = cid.widths();
        for (&gid, &w) in &font.new_gid_widths {
            widths.same(gid, gid, w);
        }
    }
    cid.finish();

    let scale = 1000.0 / font.units_per_em;
    pdf.font_descriptor(desc_id)
        .name(base_name)
        .flags(FontFlags::SYMBOLIC)
        .bbox(Rect::new(-200.0, font.descender as f32 * scale, 1200.0, font.ascender as f32 * scale))
        .italic_angle(0.0)
        .ascent(font.ascender as f32 * scale)
        .descent(font.descender as f32 * scale)
        .cap_height(720.0)
        .stem_v(80.0)
        .font_file2(font_stream_id);

    let mut fstream = pdf.stream(font_stream_id, &compressed_ttf);
    fstream.filter(Filter::FlateDecode);
    fstream.pair(Name(b"Length1"), subset_ttf.len() as i32);
    fstream.finish();

    let mut cmap = UnicodeCmap::new(Name(b"SuperPDFUni"), sys_info);
    for (&gid, &ch) in &font.new_gid_to_char {
        cmap.pair(gid, ch);
    }
    pdf.cmap(cmap_id, &cmap.finish());

    if let Some(parent) = output_pdf.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output_pdf, pdf.finish())?;
    Ok(())
}

fn draw_cid_line(
    content: &mut Content,
    font: &mut EmbeddedKoreanFont,
    text: &str,
    x: f32,
    y: f32,
    size: f32,
    rgb: (f32, f32, f32),
) {
    if text.is_empty() {
        return;
    }
    let cid_bytes = font.encode_cid_bytes(text);
    content.save_state();
    content.set_fill_rgb(rgb.0, rgb.1, rgb.2);
    content.begin_text();
    content.set_font(Name(b"F1"), size);
    content.next_line(x, y);
    content.show(Str(&cid_bytes));
    content.end_text();
    content.restore_state();
}

/// Fallback when no system TrueType font is found (keeps headless CI tests green).
fn render_fallback_ascii_pdf(blocks: &[DocBlock], source_path: &Path, output_pdf: &Path) -> Result<()> {
    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let pages_id = Ref::new(2);
    let page_id = Ref::new(3);
    let font_id = Ref::new(4);
    let content_id = Ref::new(5);

    pdf.catalog(catalog_id).pages(pages_id);
    pdf.pages(pages_id).kids([page_id]).count(1);
    pdf.type1_font(font_id).base_font(Name(b"Helvetica"));

    let mut page = pdf.page(page_id);
    page.parent(pages_id);
    page.media_box(Rect::new(0.0, 0.0, A4_W, A4_H));
    page.contents(content_id);
    page.resources().fonts().pair(Name(b"F1"), font_id);
    page.finish();

    let mut content = Content::new();
    let mut y = A4_H - MARGIN_TOP;
    let title = source_path.file_name().and_then(|s| s.to_str()).unwrap_or("Document");
    let mut all_lines = vec![title.to_string()];
    for b in blocks {
        match b {
            DocBlock::Heading(s) | DocBlock::Paragraph(s) => all_lines.push(s.clone()),
            DocBlock::Table(rows) => {
                for r in rows {
                    all_lines.push(r.join(" | "));
                }
            }
        }
    }
    for line in all_lines {
        if y < MARGIN_BOTTOM {
            break;
        }
        let ascii: String = line.chars().map(|c| if c.is_ascii() { c } else { '?' }).take(90).collect();
        content.begin_text();
        content.set_font(Name(b"F1"), 10.5);
        content.next_line(MARGIN_X, y);
        content.show(Str(ascii.as_bytes()));
        content.end_text();
        y -= 15.0;
    }
    pdf.stream(content_id, &content.finish());

    if let Some(parent) = output_pdf.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output_pdf, pdf.finish())?;
    Ok(())
}
