//! Native Windows GDI + WinSpool Printing Engine for SuperPDF.
//!
//! Prints ONLY document content pages (PDF, Image, HWP, HWPX, DOCX + all vector stamps, seals,
//! redactions, rotations, and corporate footers) directly through the Windows Print Spooler
//! (`winspool.drv` + `gdi32.dll`) using PDFium `FPDF_PRINTING` 300 DPI rendering and `StretchDIBits`.
//! Supports:
//! - Full Windows printer enumeration (`EnumPrintersW` + `GetDefaultPrinterW`)
//! - Native Windows Printer Driver Properties dialog (`DocumentPropertiesW` with `DM_IN_PROMPT`)
//! - Per-page automatic portrait/landscape switching (`ResetDCW`)
//! - Fit / Shrink-oversized / Actual 100% scaling with physical hardware-margin centering
//! - Copies, Collation, Duplex (simplex / long-edge / short-edge), and BT.709 Grayscale

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use superpdf_core::PdfRenderer;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterInfo {
    pub name: String,
    pub driver_name: String,
    pub port_name: String,
    pub location: String,
    pub is_default: bool,
    pub status_label: String,
    #[serde(default)]
    pub supports_duplex: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterDevModeResult {
    pub devmode_b64: String,
    pub orientation: String,
    pub duplex: String,
    pub grayscale: bool,
    pub copies: u32,
}

fn default_pages_per_sheet() -> u8 {
    1
}

fn default_nup_order() -> String {
    "horizontal".to_string()
}

fn default_sheet_subset() -> String {
    "all".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintJobSpec {
    pub printer_name: String,
    pub doc_title: String,
    pub copies: u32,
    pub collate: bool,
    /// `"auto"` | `"portrait"` | `"landscape"`
    pub orientation: String,
    /// `"fit"` | `"shrink"` | `"actual"`
    pub scale_mode: String,
    pub grayscale: bool,
    /// `"driver"` | `"simplex"` | `"long_edge"` | `"short_edge"`
    pub duplex: String,
    #[serde(default = "default_pages_per_sheet")]
    pub pages_per_sheet: u8,
    /// `"horizontal"` (left→right, top→bottom) | `"vertical"` (top→bottom, left→right)
    #[serde(default = "default_nup_order")]
    pub nup_order: String,
    #[serde(default)]
    pub nup_border: bool,
    /// `"all"` | `"odd"` | `"even"` — filters physical sheets (used for manual duplex)
    #[serde(default = "default_sheet_subset")]
    pub sheet_subset: String,
    /// Reverse physical sheet order (useful for face-up manual duplex second pass)
    #[serde(default)]
    pub reverse_sheets: bool,
    #[serde(default)]
    pub devmode_b64: Option<String>,
    #[serde(default)]
    pub output_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintReport {
    pub printer_name: String,
    pub printed_pages: usize,
    pub printed_sheets: usize,
    pub copies: u32,
    pub elapsed_ms: u64,
}

pub fn normalize_pages_per_sheet(n: u8) -> u8 {
    match n {
        2 | 4 | 6 | 9 | 16 => n,
        _ => 1,
    }
}

/// Returns `(cols, rows)` for placing `pages_per_sheet` pages onto one physical sheet.
pub fn compute_nup_grid(pages_per_sheet: u8, sheet_landscape: bool) -> (usize, usize) {
    match normalize_pages_per_sheet(pages_per_sheet) {
        2 => {
            if sheet_landscape {
                (2, 1)
            } else {
                (1, 2)
            }
        }
        4 => (2, 2),
        6 => {
            if sheet_landscape {
                (3, 2)
            } else {
                (2, 3)
            }
        }
        9 => (3, 3),
        16 => (4, 4),
        _ => (1, 1),
    }
}

/// Chooses whether the physical sheet should be landscape to maximize printable area.
pub fn choose_sheet_landscape(
    pages_per_sheet: u8,
    page_w_pt: f32,
    page_h_pt: f32,
    orientation: &str,
) -> bool {
    match orientation {
        "landscape" => true,
        "portrait" => false,
        _ => {
            let page_is_landscape = page_w_pt > page_h_pt;
            match normalize_pages_per_sheet(pages_per_sheet) {
                2 | 6 => !page_is_landscape,
                _ => page_is_landscape,
            }
        }
    }
}

/// Groups document pages into physical sheets, applying `sheet_subset` (`all`/`odd`/`even`),
/// `reverse_sheets`, `copies`, `collate`, and blank back-side separators (`None`) for collated
/// two-sided multi-copy jobs with an odd number of physical sheets.
pub fn build_sheet_plan(
    page_count: u32,
    pages_per_sheet: u8,
    copies: u32,
    collate: bool,
    duplex_two_sided: bool,
    sheet_subset: &str,
    reverse_sheets: bool,
) -> Vec<Option<Vec<u32>>> {
    let nup = normalize_pages_per_sheet(pages_per_sheet) as usize;
    let copies = copies.clamp(1, 99);
    let all_pages: Vec<u32> = (0..page_count).collect();
    let base_sheets: Vec<Vec<u32>> = all_pages.chunks(nup).map(|c| c.to_vec()).collect();

    let mut filtered: Vec<Vec<u32>> = base_sheets
        .into_iter()
        .enumerate()
        .filter(|(sheet_idx, _)| match sheet_subset {
            "odd" => sheet_idx % 2 == 0,
            "even" => sheet_idx % 2 == 1,
            _ => true,
        })
        .map(|(_, pages)| pages)
        .collect();

    if reverse_sheets {
        filtered.reverse();
    }

    let mut plan: Vec<Option<Vec<u32>>> = Vec::new();
    if filtered.is_empty() {
        return plan;
    }

    if collate || copies == 1 {
        for copy_idx in 0..copies {
            for sheet in &filtered {
                plan.push(Some(sheet.clone()));
            }
            if duplex_two_sided
                && copies > 1
                && copy_idx + 1 < copies
                && (filtered.len() % 2 == 1)
            {
                plan.push(None);
            }
        }
    } else {
        for sheet in &filtered {
            for _ in 0..copies {
                plan.push(Some(sheet.clone()));
            }
        }
    }
    plan
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintProgress {
    pub current: usize,
    pub total: usize,
    pub message: String,
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use base64::Engine;
    use std::ffi::c_void;
    use std::time::Instant;

    const PRINTER_ENUM_LOCAL: u32 = 0x0000_0002;
    const PRINTER_ENUM_CONNECTIONS: u32 = 0x0000_0004;

    const PRINTER_STATUS_PAUSED: u32 = 0x0000_0001;
    const PRINTER_STATUS_ERROR: u32 = 0x0000_0002;
    const PRINTER_STATUS_PAPER_JAM: u32 = 0x0000_0008;
    const PRINTER_STATUS_PAPER_OUT: u32 = 0x0000_0010;
    const PRINTER_STATUS_OFFLINE: u32 = 0x0000_0080;
    const PRINTER_STATUS_BUSY: u32 = 0x0000_0200;
    const PRINTER_STATUS_PRINTING: u32 = 0x0000_0400;

    const DM_OUT_BUFFER: u32 = 2;
    const DM_IN_PROMPT: u32 = 4;
    const DM_IN_BUFFER: u32 = 8;
    const IDOK: i32 = 1;

    // DEVMODEW field offsets & flags (verified against WinGDI wingdi.h)
    const OFF_DM_FIELDS: usize = 72;
    const OFF_DM_ORIENTATION: usize = 76;
    const OFF_DM_COPIES: usize = 86;
    const OFF_DM_COLOR: usize = 92;
    const OFF_DM_DUPLEX: usize = 94;
    const OFF_DM_COLLATE: usize = 100;
    const MIN_DEVMODE_LEN: usize = 104;

    const DM_ORIENTATION: u32 = 0x0000_0001;
    const DM_COPIES: u32 = 0x0000_0100;
    const DM_COLOR: u32 = 0x0000_0800;
    const DM_DUPLEX: u32 = 0x0000_1000;
    const DM_COLLATE: u32 = 0x0000_8000;

    const DMORIENT_PORTRAIT: i16 = 1;
    const DMORIENT_LANDSCAPE: i16 = 2;
    const DMCOLOR_MONOCHROME: i16 = 1;
    const DMCOLOR_COLOR: i16 = 2;
    const DMDUP_SIMPLEX: i16 = 1;
    const DMDUP_VERTICAL: i16 = 2;
    const DMDUP_HORIZONTAL: i16 = 3;
    const DMCOLLATE_FALSE: i16 = 0;

    // GetDeviceCaps indices
    const HORZRES: i32 = 8;
    const VERTRES: i32 = 10;
    const LOGPIXELSX: i32 = 88;
    const LOGPIXELSY: i32 = 90;
    const PHYSICALWIDTH: i32 = 110;
    const PHYSICALHEIGHT: i32 = 111;
    const PHYSICALOFFSETX: i32 = 112;
    const PHYSICALOFFSETY: i32 = 113;

    const HALFTONE: i32 = 4;
    const DIB_RGB_COLORS: u32 = 0;
    const SRCCOPY: u32 = 0x00CC_0020;
    const BI_RGB: u32 = 0;
    const ERROR_CANCELLED: u32 = 1223;
    const DC_DUPLEX: u16 = 7;
    const PS_SOLID: i32 = 0;
    const NULL_BRUSH: i32 = 5;

    #[repr(C)]
    struct PrinterInfo2W {
        p_server_name: *const u16,
        p_printer_name: *const u16,
        p_share_name: *const u16,
        p_port_name: *const u16,
        p_driver_name: *const u16,
        p_comment: *const u16,
        p_location: *const u16,
        p_dev_mode: *const c_void,
        p_sep_file: *const u16,
        p_print_processor: *const u16,
        p_datatype: *const u16,
        p_parameters: *const u16,
        p_security_descriptor: *const c_void,
        attributes: u32,
        priority: u32,
        default_priority: u32,
        start_time: u32,
        until_time: u32,
        status: u32,
        c_jobs: u32,
        average_ppm: u32,
    }

    #[repr(C)]
    struct DocInfoW {
        cb_size: i32,
        lpsz_doc_name: *const u16,
        lpsz_output: *const u16,
        lpsz_datatype: *const u16,
        fw_type: u32,
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        bmi_header: BitmapInfoHeader,
        bmi_colors: [u32; 1],
    }

    #[link(name = "winspool")]
    extern "system" {
        fn EnumPrintersW(
            flags: u32,
            name: *const u16,
            level: u32,
            p_printer_enum: *mut u8,
            cb_buf: u32,
            pcb_needed: *mut u32,
            pc_returned: *mut u32,
        ) -> i32;
        fn GetDefaultPrinterW(psz_buffer: *mut u16, pcch_buffer: *mut u32) -> i32;
        fn OpenPrinterW(
            p_printer_name: *const u16,
            ph_printer: *mut isize,
            p_default: *const c_void,
        ) -> i32;
        fn ClosePrinter(h_printer: isize) -> i32;
        fn DocumentPropertiesW(
            hwnd: isize,
            h_printer: isize,
            p_device_name: *const u16,
            p_dev_mode_output: *mut u8,
            p_dev_mode_input: *const u8,
            f_mode: u32,
        ) -> i32;
        fn DeviceCapabilitiesW(
            p_device: *const u16,
            p_port: *const u16,
            fw_capability: u16,
            p_output: *mut u16,
            p_dev_mode: *const u8,
        ) -> u32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateDCW(
            pwsz_driver: *const u16,
            pwsz_device: *const u16,
            psz_port: *const u16,
            pdm: *const u8,
        ) -> isize;
        fn ResetDCW(hdc: isize, lpdm: *const u8) -> isize;
        fn DeleteDC(hdc: isize) -> i32;
        fn GetDeviceCaps(hdc: isize, index: i32) -> i32;
        fn StartDocW(hdc: isize, lpdi: *const DocInfoW) -> i32;
        fn EndDoc(hdc: isize) -> i32;
        fn AbortDoc(hdc: isize) -> i32;
        fn StartPage(hdc: isize) -> i32;
        fn EndPage(hdc: isize) -> i32;
        fn SetStretchBltMode(hdc: isize, mode: i32) -> i32;
        fn SetBrushOrgEx(hdc: isize, x: i32, y: i32, lppt: *mut Point) -> i32;
        fn CreatePen(i_style: i32, c_width: i32, color: u32) -> isize;
        fn GetStockObject(i: i32) -> isize;
        fn SelectObject(hdc: isize, h: isize) -> isize;
        fn DeleteObject(ho: isize) -> i32;
        fn Rectangle(hdc: isize, left: i32, top: i32, right: i32, bottom: i32) -> i32;
        fn StretchDIBits(
            hdc: isize,
            x_dest: i32,
            y_dest: i32,
            dest_width: i32,
            dest_height: i32,
            x_src: i32,
            y_src: i32,
            src_width: i32,
            src_height: i32,
            lp_bits: *const c_void,
            lpbmi: *const BitmapInfo,
            i_usage: u32,
            rop: u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> u32;
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 && len < 4096 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }

    fn status_to_korean(status: u32) -> String {
        if status == 0 {
            return "준비됨".into();
        }
        if (status & PRINTER_STATUS_OFFLINE) != 0 {
            return "오프라인".into();
        }
        if (status & PRINTER_STATUS_PAUSED) != 0 {
            return "일시 중지".into();
        }
        if (status & PRINTER_STATUS_PAPER_JAM) != 0 {
            return "용지 걸림".into();
        }
        if (status & PRINTER_STATUS_PAPER_OUT) != 0 {
            return "용지 부족".into();
        }
        if (status & PRINTER_STATUS_ERROR) != 0 {
            return "오류".into();
        }
        if (status & PRINTER_STATUS_PRINTING) != 0 || (status & PRINTER_STATUS_BUSY) != 0 {
            return "인쇄 중".into();
        }
        "준비됨".into()
    }

    fn read_u32_le(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    fn write_u32_le(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn read_i16_le(buf: &[u8], off: usize) -> i16 {
        i16::from_le_bytes([buf[off], buf[off + 1]])
    }

    fn write_i16_le(buf: &mut [u8], off: usize, val: i16) {
        buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
    }

    fn get_default_printer_name() -> Option<String> {
        let mut len = 0u32;
        unsafe {
            let _ = GetDefaultPrinterW(std::ptr::null_mut(), &mut len);
            if len == 0 {
                return None;
            }
            let mut buf = vec![0u16; len as usize];
            if GetDefaultPrinterW(buf.as_mut_ptr(), &mut len) != 0 {
                let s = String::from_utf16_lossy(&buf)
                    .trim_end_matches('\0')
                    .trim()
                    .to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
        None
    }

    pub fn list_windows_printers() -> Vec<PrinterInfo> {
        let default_name = get_default_printer_name().unwrap_or_default();
        let default_lower = default_name.to_ascii_lowercase();

        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        let mut needed = 0u32;
        let mut returned = 0u32;
        unsafe {
            let _ = EnumPrintersW(
                flags,
                std::ptr::null(),
                2,
                std::ptr::null_mut(),
                0,
                &mut needed,
                &mut returned,
            );
            if needed == 0 {
                return Vec::new();
            }
            let mut buf = vec![0u8; needed as usize];
            if EnumPrintersW(
                flags,
                std::ptr::null(),
                2,
                buf.as_mut_ptr(),
                needed,
                &mut needed,
                &mut returned,
            ) == 0
            {
                return Vec::new();
            }

            let infos = std::slice::from_raw_parts(
                buf.as_ptr() as *const PrinterInfo2W,
                returned as usize,
            );
            let mut out = Vec::with_capacity(infos.len());
            for info in infos {
                let name = wide_ptr_to_string(info.p_printer_name);
                if name.is_empty() {
                    continue;
                }
                let port_name = wide_ptr_to_string(info.p_port_name);
                let is_default = !default_lower.is_empty()
                    && name.to_ascii_lowercase() == default_lower;
                let dev_w = to_wide_null(&name);
                let port_w = to_wide_null(&port_name);
                let supports_duplex = DeviceCapabilitiesW(
                    dev_w.as_ptr(),
                    port_w.as_ptr(),
                    DC_DUPLEX,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                ) == 1;
                out.push(PrinterInfo {
                    name,
                    driver_name: wide_ptr_to_string(info.p_driver_name),
                    port_name,
                    location: wide_ptr_to_string(info.p_location),
                    is_default,
                    status_label: status_to_korean(info.status),
                    supports_duplex,
                });
            }
            out.sort_by(|a, b| {
                b.is_default
                    .cmp(&a.is_default)
                    .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            });
            out
        }
    }

    struct PrinterHandle(isize);
    impl Drop for PrinterHandle {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = ClosePrinter(self.0);
                }
            }
        }
    }

    struct DcHandle(isize);
    impl Drop for DcHandle {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = DeleteDC(self.0);
                }
            }
        }
    }

    fn load_printer_devmode(
        hprinter: isize,
        printer_w: &[u16],
        existing_b64: Option<&str>,
    ) -> Result<Vec<u8>, String> {
        let dm_size = unsafe {
            DocumentPropertiesW(
                0,
                hprinter,
                printer_w.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
            )
        };
        if dm_size <= 0 || (dm_size as usize) < MIN_DEVMODE_LEN {
            return Err("프린터 드라이버 설정(DEVMODE) 크기를 읽지 못했습니다.".into());
        }
        let size = dm_size as usize;
        let mut devmode = vec![0u8; size];

        let mut seeded = false;
        if let Some(b64) = existing_b64.filter(|s| !s.trim().is_empty()) {
            if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) {
                if raw.len() == size {
                    let rc = unsafe {
                        DocumentPropertiesW(
                            0,
                            hprinter,
                            printer_w.as_ptr(),
                            devmode.as_mut_ptr(),
                            raw.as_ptr(),
                            DM_IN_BUFFER | DM_OUT_BUFFER,
                        )
                    };
                    if rc == IDOK {
                        seeded = true;
                    }
                }
            }
        }
        if !seeded {
            let rc = unsafe {
                DocumentPropertiesW(
                    0,
                    hprinter,
                    printer_w.as_ptr(),
                    devmode.as_mut_ptr(),
                    std::ptr::null(),
                    DM_OUT_BUFFER,
                )
            };
            if rc != IDOK {
                return Err("프린터 기본 설정(DEVMODE)을 불러오지 못했습니다.".into());
            }
        }
        Ok(devmode)
    }

    fn normalize_devmode(hprinter: isize, printer_w: &[u16], devmode: &mut [u8]) {
        let mut out = vec![0u8; devmode.len()];
        let rc = unsafe {
            DocumentPropertiesW(
                0,
                hprinter,
                printer_w.as_ptr(),
                out.as_mut_ptr(),
                devmode.as_ptr(),
                DM_IN_BUFFER | DM_OUT_BUFFER,
            )
        };
        if rc == IDOK {
            devmode.copy_from_slice(&out);
        }
    }

    pub fn open_native_printer_properties(
        owner_hwnd: isize,
        printer_name: &str,
        existing_devmode_b64: Option<&str>,
    ) -> Result<Option<PrinterDevModeResult>, String> {
        let printer_w = to_wide_null(printer_name);
        let mut raw_handle: isize = 0;
        let opened = unsafe { OpenPrinterW(printer_w.as_ptr(), &mut raw_handle, std::ptr::null()) };
        if opened == 0 || raw_handle == 0 {
            return Err(format!("프린터 '{printer_name}'을(를) 열 수 없습니다."));
        }
        let hprinter = PrinterHandle(raw_handle);

        let in_buf = load_printer_devmode(hprinter.0, &printer_w, existing_devmode_b64)?;
        let mut out_buf = vec![0u8; in_buf.len()];

        let rc = unsafe {
            DocumentPropertiesW(
                owner_hwnd,
                hprinter.0,
                printer_w.as_ptr(),
                out_buf.as_mut_ptr(),
                in_buf.as_ptr(),
                DM_IN_BUFFER | DM_IN_PROMPT | DM_OUT_BUFFER,
            )
        };
        if rc != IDOK {
            return Ok(None);
        }

        let fields = read_u32_le(&out_buf, OFF_DM_FIELDS);
        let orientation = if (fields & DM_ORIENTATION) != 0
            && read_i16_le(&out_buf, OFF_DM_ORIENTATION) == DMORIENT_LANDSCAPE
        {
            "landscape".to_string()
        } else {
            "portrait".to_string()
        };
        let duplex = if (fields & DM_DUPLEX) != 0 {
            match read_i16_le(&out_buf, OFF_DM_DUPLEX) {
                DMDUP_VERTICAL => "long_edge".to_string(),
                DMDUP_HORIZONTAL => "short_edge".to_string(),
                DMDUP_SIMPLEX => "simplex".to_string(),
                _ => "driver".to_string(),
            }
        } else {
            "driver".to_string()
        };
        let grayscale = (fields & DM_COLOR) != 0
            && read_i16_le(&out_buf, OFF_DM_COLOR) == DMCOLOR_MONOCHROME;
        let copies = if (fields & DM_COPIES) != 0 {
            (read_i16_le(&out_buf, OFF_DM_COPIES).max(1) as u32).min(99)
        } else {
            1
        };

        let devmode_b64 = base64::engine::general_purpose::STANDARD.encode(&out_buf);
        Ok(Some(PrinterDevModeResult {
            devmode_b64,
            orientation,
            duplex,
            grayscale,
            copies,
        }))
    }

    pub fn print_pdf_to_windows_printer<F>(
        pdf_path: &Path,
        renderer: &PdfRenderer,
        job: &PrintJobSpec,
        mut on_progress: F,
    ) -> Result<PrintReport, String>
    where
        F: FnMut(usize, usize),
    {
        let started = Instant::now();
        if !renderer.is_available() {
            return Err("PDFium 렌더링 엔진을 사용할 수 없어 인쇄할 수 없습니다.".into());
        }
        let printer_name = job.printer_name.trim();
        if printer_name.is_empty() {
            return Err("인쇄할 프린터를 선택해 주세요.".into());
        }

        let (page_count, dims_pt) = renderer
            .inspect_pdf(pdf_path)
            .map_err(|e| format!("인쇄 문서 검사 실패: {e}"))?;
        if page_count == 0 {
            return Err("인쇄할 페이지가 없습니다.".into());
        }

        let copies = job.copies.clamp(1, 99);
        let printer_w = to_wide_null(printer_name);
        let mut raw_printer: isize = 0;
        let opened = unsafe { OpenPrinterW(printer_w.as_ptr(), &mut raw_printer, std::ptr::null()) };
        if opened == 0 || raw_printer == 0 {
            return Err(format!("프린터 '{printer_name}'에 연결할 수 없습니다."));
        }
        let hprinter = PrinterHandle(raw_printer);

        let mut devmode = load_printer_devmode(hprinter.0, &printer_w, job.devmode_b64.as_deref())?;

        // Drive copies/collation reliably in our page loop so virtual & PCL drivers behave identically
        let mut fields = read_u32_le(&devmode, OFF_DM_FIELDS);
        fields |= DM_COPIES | DM_COLLATE;
        write_i16_le(&mut devmode, OFF_DM_COPIES, 1);
        write_i16_le(&mut devmode, OFF_DM_COLLATE, DMCOLLATE_FALSE);

        // Duplex setting
        let duplex_is_two_sided = match job.duplex.as_str() {
            "simplex" => {
                fields |= DM_DUPLEX;
                write_i16_le(&mut devmode, OFF_DM_DUPLEX, DMDUP_SIMPLEX);
                false
            }
            "long_edge" => {
                fields |= DM_DUPLEX;
                write_i16_le(&mut devmode, OFF_DM_DUPLEX, DMDUP_VERTICAL);
                true
            }
            "short_edge" => {
                fields |= DM_DUPLEX;
                write_i16_le(&mut devmode, OFF_DM_DUPLEX, DMDUP_HORIZONTAL);
                true
            }
            _ => {
                (fields & DM_DUPLEX) != 0
                    && matches!(
                        read_i16_le(&devmode, OFF_DM_DUPLEX),
                        DMDUP_VERTICAL | DMDUP_HORIZONTAL
                    )
            }
        };

        // Color / Monochrome setting
        if job.grayscale {
            fields |= DM_COLOR;
            write_i16_le(&mut devmode, OFF_DM_COLOR, DMCOLOR_MONOCHROME);
        } else {
            fields |= DM_COLOR;
            write_i16_le(&mut devmode, OFF_DM_COLOR, DMCOLOR_COLOR);
        }

        let nup = normalize_pages_per_sheet(job.pages_per_sheet);
        let sheet_plan = build_sheet_plan(
            page_count,
            nup,
            copies,
            job.collate,
            duplex_is_two_sided,
            &job.sheet_subset,
            job.reverse_sheets,
        );
        if sheet_plan.is_empty() {
            return Err("선택한 조건에 출력할 인쇄 용지가 없습니다.".into());
        }

        // Initial orientation (respecting N-Up optimal orientation flip for 2-up / 6-up)
        let first_page_idx = sheet_plan
            .iter()
            .find_map(|item| item.as_ref().and_then(|v| v.first().copied()))
            .unwrap_or(0) as usize;
        let first_dim = dims_pt.get(first_page_idx).copied().unwrap_or((595.28, 841.89));
        let mut current_orient: i16 = if choose_sheet_landscape(
            nup,
            first_dim.0,
            first_dim.1,
            &job.orientation,
        ) {
            DMORIENT_LANDSCAPE
        } else {
            DMORIENT_PORTRAIT
        };
        fields |= DM_ORIENTATION;
        write_i16_le(&mut devmode, OFF_DM_ORIENTATION, current_orient);
        write_u32_le(&mut devmode, OFF_DM_FIELDS, fields);
        normalize_devmode(hprinter.0, &printer_w, &mut devmode);

        let driver_w = to_wide_null("WINSPOOL");
        let hdc_raw = unsafe {
            CreateDCW(
                driver_w.as_ptr(),
                printer_w.as_ptr(),
                std::ptr::null(),
                devmode.as_ptr(),
            )
        };
        if hdc_raw == 0 {
            return Err(format!("프린터 '{printer_name}' 장치 컨텍스트(DC) 생성에 실패했습니다."));
        }
        let hdc = DcHandle(hdc_raw);

        let doc_title_clean = if job.doc_title.trim().is_empty() {
            "SuperPDF 문서".to_string()
        } else {
            format!("{} — SuperPDF", job.doc_title.trim())
        };
        let doc_name_w = to_wide_null(&doc_title_clean);
        let output_w = job
            .output_file
            .as_ref()
            .map(|p| to_wide_null(&p.to_string_lossy()));

        let di = DocInfoW {
            cb_size: std::mem::size_of::<DocInfoW>() as i32,
            lpsz_doc_name: doc_name_w.as_ptr(),
            lpsz_output: output_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            lpsz_datatype: std::ptr::null(),
            fw_type: 0,
        };

        let job_id = unsafe { StartDocW(hdc.0, &di) };
        if job_id <= 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_CANCELLED {
                return Err("인쇄가 취소되었습니다.".into());
            }
            return Err(format!("Windows 인쇄 작업 시작 실패 (code {err})"));
        }

        let total_content_pages: usize = sheet_plan
            .iter()
            .filter_map(|item| item.as_ref())
            .map(|pages| pages.len())
            .sum();
        let mut printed_content_pages = 0usize;
        let mut printed_sheets = 0usize;
        on_progress(0, total_content_pages);

        let draw_cell_border = |hdc_val: isize, x: i32, y: i32, w: i32, h: i32, dpi_x: f32| {
            let pen_w = ((dpi_x / 72.0) * 0.75).round().max(1.0) as i32;
            unsafe {
                // Neutral slate gray RGB(140, 148, 160) -> Win32 COLORREF 0x00BBGGRR
                let pen = CreatePen(PS_SOLID, pen_w, 0x00A0_948C);
                if pen != 0 {
                    let old_pen = SelectObject(hdc_val, pen);
                    let old_brush = SelectObject(hdc_val, GetStockObject(NULL_BRUSH));
                    let _ = Rectangle(hdc_val, x, y, x + w, y + h);
                    let _ = SelectObject(hdc_val, old_brush);
                    let _ = SelectObject(hdc_val, old_pen);
                    let _ = DeleteObject(pen);
                }
            }
        };

        for item in sheet_plan {
            let Some(sheet_pages) = item else {
                // Blank back page separator for collated duplex multi-copy odd-sheet jobs
                unsafe {
                    if StartPage(hdc.0) <= 0 || EndPage(hdc.0) <= 0 {
                        let _ = AbortDoc(hdc.0);
                        return Err("양면 인쇄 구분 페이지 출력 중 오류가 발생했습니다.".into());
                    }
                }
                printed_sheets += 1;
                continue;
            };

            let lead_idx = sheet_pages[0] as usize;
            let (lead_w_pt, lead_h_pt) = dims_pt
                .get(lead_idx)
                .copied()
                .unwrap_or((595.28, 841.89));

            // Dynamic per-sheet orientation switching in "auto" simplex mode
            // (Keep orientation fixed across two-sided duplex sheets to prevent blank-back ejections)
            if job.orientation == "auto" && !duplex_is_two_sided {
                let want_orient = if choose_sheet_landscape(nup, lead_w_pt, lead_h_pt, "auto") {
                    DMORIENT_LANDSCAPE
                } else {
                    DMORIENT_PORTRAIT
                };
                if want_orient != current_orient {
                    let f = read_u32_le(&devmode, OFF_DM_FIELDS) | DM_ORIENTATION;
                    write_u32_le(&mut devmode, OFF_DM_FIELDS, f);
                    write_i16_le(&mut devmode, OFF_DM_ORIENTATION, want_orient);
                    normalize_devmode(hprinter.0, &printer_w, &mut devmode);
                    let reset_res = unsafe { ResetDCW(hdc.0, devmode.as_ptr()) };
                    if reset_res != 0 {
                        current_orient = want_orient;
                    }
                }
            }

            let (dpi_x, dpi_y, printable_w, printable_h, phys_w, phys_h, off_x, off_y) = unsafe {
                let dx = GetDeviceCaps(hdc.0, LOGPIXELSX).max(72) as f32;
                let dy = GetDeviceCaps(hdc.0, LOGPIXELSY).max(72) as f32;
                let pw = GetDeviceCaps(hdc.0, HORZRES).max(1) as f32;
                let ph = GetDeviceCaps(hdc.0, VERTRES).max(1) as f32;
                let physw = (GetDeviceCaps(hdc.0, PHYSICALWIDTH) as f32).max(pw);
                let physh = (GetDeviceCaps(hdc.0, PHYSICALHEIGHT) as f32).max(ph);
                let ox = GetDeviceCaps(hdc.0, PHYSICALOFFSETX).max(0) as f32;
                let oy = GetDeviceCaps(hdc.0, PHYSICALOFFSETY).max(0) as f32;
                (dx, dy, pw, ph, physw, physh, ox, oy)
            };

            let render_dpi = dpi_x.min(300.0).max(150.0);

            if nup == 1 {
                let p_idx = sheet_pages[0];
                let render_w = ((lead_w_pt / 72.0) * render_dpi)
                    .round()
                    .clamp(600.0, 3600.0) as u32;

                let (bgr, bmp_w, bmp_h, real_w_pt, real_h_pt) = match renderer
                    .render_page_for_print_bgr24(pdf_path, p_idx, render_w, job.grayscale)
                {
                    Ok(v) => v,
                    Err(e) => {
                        unsafe {
                            let _ = AbortDoc(hdc.0);
                        }
                        return Err(format!("{}페이지 렌더링 실패: {e}", p_idx + 1));
                    }
                };

                let actual_w = (real_w_pt / 72.0) * dpi_x;
                let actual_h = (real_h_pt / 72.0) * dpi_y;

                let (dst_x, dst_y, dst_w, dst_h) = match job.scale_mode.as_str() {
                    "actual" => {
                        let x = ((phys_w - actual_w) * 0.5 - off_x).round() as i32;
                        let y = ((phys_h - actual_h) * 0.5 - off_y).round() as i32;
                        (
                            x,
                            y,
                            actual_w.round().max(1.0) as i32,
                            actual_h.round().max(1.0) as i32,
                        )
                    }
                    "shrink" => {
                        let scale = (printable_w / actual_w.max(1.0))
                            .min(printable_h / actual_h.max(1.0))
                            .min(1.0);
                        let w = (actual_w * scale).round().max(1.0);
                        let h = (actual_h * scale).round().max(1.0);
                        let x = ((printable_w - w) * 0.5).round() as i32;
                        let y = ((printable_h - h) * 0.5).round() as i32;
                        (x, y, w as i32, h as i32)
                    }
                    _ => {
                        // "fit" (default): fill printable area cleanly while preserving aspect ratio
                        let scale = (printable_w / actual_w.max(1.0))
                            .min(printable_h / actual_h.max(1.0));
                        let w = (actual_w * scale).round().max(1.0);
                        let h = (actual_h * scale).round().max(1.0);
                        let x = ((printable_w - w) * 0.5).round() as i32;
                        let y = ((printable_h - h) * 0.5).round() as i32;
                        (x, y, w as i32, h as i32)
                    }
                };

                let bmi = BitmapInfo {
                    bmi_header: BitmapInfoHeader {
                        bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                        bi_width: bmp_w as i32,
                        bi_height: -(bmp_h as i32), // top-down BGR24!
                        bi_planes: 1,
                        bi_bit_count: 24,
                        bi_compression: BI_RGB,
                        bi_size_image: bgr.len() as u32,
                        bi_x_pels_per_meter: 11811, // ~300 DPI
                        bi_y_pels_per_meter: 11811,
                        bi_clr_used: 0,
                        bi_clr_important: 0,
                    },
                    bmi_colors: [0],
                };

                unsafe {
                    if StartPage(hdc.0) <= 0 {
                        let _ = AbortDoc(hdc.0);
                        return Err(format!("{}페이지 인쇄 시작(StartPage) 실패", p_idx + 1));
                    }
                    SetStretchBltMode(hdc.0, HALFTONE);
                    SetBrushOrgEx(hdc.0, 0, 0, std::ptr::null_mut());
                    let blt = StretchDIBits(
                        hdc.0,
                        dst_x,
                        dst_y,
                        dst_w,
                        dst_h,
                        0,
                        0,
                        bmp_w as i32,
                        bmp_h as i32,
                        bgr.as_ptr() as *const c_void,
                        &bmi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                    if blt == 0 {
                        let _ = EndPage(hdc.0);
                        let _ = AbortDoc(hdc.0);
                        return Err(format!("{}페이지 이미지 전송(StretchDIBits) 실패", p_idx + 1));
                    }
                    if job.nup_border {
                        draw_cell_border(hdc.0, dst_x, dst_y, dst_w, dst_h, dpi_x);
                    }
                    if EndPage(hdc.0) <= 0 {
                        let _ = AbortDoc(hdc.0);
                        return Err(format!("{}페이지 인쇄 완료(EndPage) 실패", p_idx + 1));
                    }
                }

                printed_content_pages += 1;
                printed_sheets += 1;
                on_progress(printed_content_pages, total_content_pages);
            } else {
                // Multi-page N-Up layout on a single physical sheet!
                let sheet_landscape = current_orient == DMORIENT_LANDSCAPE;
                let (cols, rows) = compute_nup_grid(nup, sheet_landscape);
                let gap_x = (dpi_x * 0.10).round().max(4.0);
                let gap_y = (dpi_y * 0.10).round().max(4.0);
                let cell_w = ((printable_w - gap_x * (cols.saturating_sub(1) as f32))
                    / cols as f32)
                    .max(16.0);
                let cell_h = ((printable_h - gap_y * (rows.saturating_sub(1) as f32))
                    / rows as f32)
                    .max(16.0);
                let cell_render_w = ((cell_w / dpi_x) * render_dpi)
                    .round()
                    .clamp(450.0, 2400.0) as u32;

                unsafe {
                    if StartPage(hdc.0) <= 0 {
                        let _ = AbortDoc(hdc.0);
                        return Err(format!("{}매 인쇄 시작(StartPage) 실패", printed_sheets + 1));
                    }
                    SetStretchBltMode(hdc.0, HALFTONE);
                    SetBrushOrgEx(hdc.0, 0, 0, std::ptr::null_mut());
                }

                for (slot_idx, &p_idx) in sheet_pages.iter().enumerate() {
                    let (col, row) = if job.nup_order == "vertical" {
                        (slot_idx / rows, slot_idx % rows)
                    } else {
                        (slot_idx % cols, slot_idx / cols)
                    };
                    if col >= cols || row >= rows {
                        break;
                    }

                    let (bgr, bmp_w, bmp_h, real_w_pt, real_h_pt) = match renderer
                        .render_page_for_print_bgr24(pdf_path, p_idx, cell_render_w, job.grayscale)
                    {
                        Ok(v) => v,
                        Err(e) => {
                            unsafe {
                                let _ = EndPage(hdc.0);
                                let _ = AbortDoc(hdc.0);
                            }
                            return Err(format!("{}페이지 렌더링 실패: {e}", p_idx + 1));
                        }
                    };

                    let actual_w = (real_w_pt / 72.0) * dpi_x;
                    let actual_h = (real_h_pt / 72.0) * dpi_y;
                    let raw_scale = (cell_w / actual_w.max(1.0)).min(cell_h / actual_h.max(1.0));
                    let scale = if job.scale_mode == "shrink" {
                        raw_scale.min(1.0)
                    } else {
                        raw_scale
                    };
                    let dw = (actual_w * scale).round().max(1.0);
                    let dh = (actual_h * scale).round().max(1.0);
                    let cell_x = col as f32 * (cell_w + gap_x);
                    let cell_y = row as f32 * (cell_h + gap_y);
                    let dx = (cell_x + (cell_w - dw) * 0.5).round() as i32;
                    let dy = (cell_y + (cell_h - dh) * 0.5).round() as i32;

                    let bmi = BitmapInfo {
                        bmi_header: BitmapInfoHeader {
                            bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                            bi_width: bmp_w as i32,
                            bi_height: -(bmp_h as i32),
                            bi_planes: 1,
                            bi_bit_count: 24,
                            bi_compression: BI_RGB,
                            bi_size_image: bgr.len() as u32,
                            bi_x_pels_per_meter: 11811,
                            bi_y_pels_per_meter: 11811,
                            bi_clr_used: 0,
                            bi_clr_important: 0,
                        },
                        bmi_colors: [0],
                    };

                    unsafe {
                        let blt = StretchDIBits(
                            hdc.0,
                            dx,
                            dy,
                            dw as i32,
                            dh as i32,
                            0,
                            0,
                            bmp_w as i32,
                            bmp_h as i32,
                            bgr.as_ptr() as *const c_void,
                            &bmi,
                            DIB_RGB_COLORS,
                            SRCCOPY,
                        );
                        if blt == 0 {
                            let _ = EndPage(hdc.0);
                            let _ = AbortDoc(hdc.0);
                            return Err(format!("{}페이지 모아찍기 전송(StretchDIBits) 실패", p_idx + 1));
                        }
                        if job.nup_border {
                            draw_cell_border(hdc.0, dx, dy, dw as i32, dh as i32, dpi_x);
                        }
                    }

                    printed_content_pages += 1;
                    on_progress(printed_content_pages, total_content_pages);
                }

                unsafe {
                    if EndPage(hdc.0) <= 0 {
                        let _ = AbortDoc(hdc.0);
                        return Err(format!("{}매 인쇄 완료(EndPage) 실패", printed_sheets + 1));
                    }
                }
                printed_sheets += 1;
            }
        }

        let end_rc = unsafe { EndDoc(hdc.0) };
        if end_rc <= 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("Windows 인쇄 작업 마무리 실패 (code {err})"));
        }

        Ok(PrintReport {
            printer_name: printer_name.to_string(),
            printed_pages: printed_content_pages,
            printed_sheets,
            copies,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }
}

#[cfg(not(target_os = "windows"))]
mod win {
    use super::*;
    pub fn list_windows_printers() -> Vec<PrinterInfo> {
        Vec::new()
    }
    pub fn open_native_printer_properties(
        _owner_hwnd: isize,
        _printer_name: &str,
        _existing_devmode_b64: Option<&str>,
    ) -> Result<Option<PrinterDevModeResult>, String> {
        Err("Windows 환경에서만 지원됩니다.".into())
    }
    pub fn print_pdf_to_windows_printer<F>(
        _pdf_path: &Path,
        _renderer: &PdfRenderer,
        _job: &PrintJobSpec,
        _on_progress: F,
    ) -> Result<PrintReport, String>
    where
        F: FnMut(usize, usize),
    {
        Err("Windows 환경에서만 지원됩니다.".into())
    }
}

pub use win::{
    list_windows_printers, open_native_printer_properties, print_pdf_to_windows_printer,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_nup_grid_orientation_and_manual_duplex_sheet_plan() {
        // 2-up portrait page flips to landscape (2x1); 4-up stays portrait (2x2); 6-up flips to landscape (3x2)
        assert!(choose_sheet_landscape(2, 595.0, 842.0, "auto"));
        assert!(!choose_sheet_landscape(4, 595.0, 842.0, "auto"));
        assert!(choose_sheet_landscape(6, 595.0, 842.0, "auto"));
        assert!(!choose_sheet_landscape(2, 842.0, 595.0, "auto"));

        assert_eq!(compute_nup_grid(1, false), (1, 1));
        assert_eq!(compute_nup_grid(2, true), (2, 1));
        assert_eq!(compute_nup_grid(2, false), (1, 2));
        assert_eq!(compute_nup_grid(4, false), (2, 2));
        assert_eq!(compute_nup_grid(6, true), (3, 2));
        assert_eq!(compute_nup_grid(6, false), (2, 3));
        assert_eq!(compute_nup_grid(9, false), (3, 3));
        assert_eq!(compute_nup_grid(16, false), (4, 4));

        // 5 pages at 2-up => 3 logical sheets: [0,1], [2,3], [4]
        // Duplex 2 collated copies => inserts blank separator (None) after Copy 1's odd 3rd sheet!
        let duplex_plan = build_sheet_plan(5, 2, 2, true, true, "all", false);
        assert_eq!(
            duplex_plan,
            vec![
                Some(vec![0, 1]),
                Some(vec![2, 3]),
                Some(vec![4]),
                None,
                Some(vec![0, 1]),
                Some(vec![2, 3]),
                Some(vec![4]),
            ]
        );

        // Manual duplex on 6 pages at 2-up => 3 sheets; pass 1 = odd sheets (1, 3), pass 2 = even sheets (2) reversed
        let odd_pass = build_sheet_plan(6, 2, 1, true, false, "odd", false);
        assert_eq!(odd_pass, vec![Some(vec![0, 1]), Some(vec![4, 5])]);
        let even_pass = build_sheet_plan(8, 2, 1, true, false, "even", true);
        assert_eq!(even_pass, vec![Some(vec![6, 7]), Some(vec![2, 3])]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_list_windows_printers_and_print_to_microsoft_pdf_spooler() {
        use image::{ImageFormat, Rgb, RgbImage};
        use std::io::Write;
        use superpdf_core::{DropTargetMode, EditLayer, WorkspaceSession};

        let printers = list_windows_printers();
        assert!(!printers.is_empty(), "Windows should list installed printers");

        let Some(ms_pdf) = printers
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case("Microsoft Print to PDF"))
        else {
            // Skip live spooler assertion only if Microsoft Print to PDF isn't installed on this host
            return;
        };

        let dir = std::env::temp_dir().join(format!(
            "superpdf_winprint_e2e_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Build multi-format inputs: Image + Native PDF + HWPX + DOCX
        let img_path = dir.join("sample_photo.png");
        let mut img = RgbImage::new(240, 160);
        for p in img.pixels_mut() {
            *p = Rgb([210, 60, 45]);
        }
        img.save_with_format(&img_path, ImageFormat::Png).unwrap();

        let pdf_path = dir.join("sample_native.pdf");
        superpdf_core::convert::image_conv::convert_image_to_pdf(&img_path, &pdf_path).unwrap();

        let hwpx_path = dir.join("sample_hancom.hwpx");
        {
            let file = std::fs::File::create(&hwpx_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("Contents/section0.xml", opts).unwrap();
            zip.write_all(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph">
  <hp:p><hp:run><hp:t>SuperPDF HWPX 인쇄 테스트 문서</hp:t></hp:run></hp:p>
</hs:sec>"#
                    .as_bytes(),
            )
            .unwrap();
            zip.finish().unwrap();
        }

        let docx_path = dir.join("sample_word.docx");
        {
            let file = std::fs::File::create(&docx_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("word/document.xml", opts).unwrap();
            zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>SuperPDF DOCX Native Print Test</w:t></w:r></w:p>
  </w:body>
</w:document>"#,
            )
            .unwrap();
            zip.finish().unwrap();
        }

        let pdfium_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources");
        let mut session = WorkspaceSession::new(dir.join("cache"), &[pdfium_dir]);
        session.set_prefer_native_com(false);

        let snap = session
            .ingest_files(
                &[pdf_path, img_path, hwpx_path, docx_path],
                DropTargetMode::NewTab,
            )
            .unwrap();
        let tab_id = snap.active_tab_id.clone().unwrap();
        assert_eq!(snap.tabs[0].pages.len(), 4);

        // Stamp Evidence Number + 원본대조필 on Page 1
        let p0_id = snap.tabs[0].pages[0].node_id.clone();
        session
            .place_evidence_stamp(
                &tab_id,
                &p0_id,
                "노".into(),
                1,
                None,
                "#C81E1E".into(),
                15.0,
                5.0,
                false,
                false,
            )
            .unwrap();
        session
            .add_layer(
                &tab_id,
                &p0_id,
                EditLayer::Stamp {
                    id: "print-cert".into(),
                    x_pct: 0.72,
                    y_pct: 0.86,
                    w_pct: 0.18,
                    h_pct: 0.05,
                    label: "원본대조필".into(),
                    color_hex: "#C81E1E".into(),
                    vertical: false,
                },
            )
            .unwrap();

        let (temp_print_pdf, doc_title, _) = session
            .export_pages_subset_to_temp_pdf(&tab_id, &[0, 1, 2, 3], None)
            .unwrap();

        let spooled_pdf = dir.join("windows_spooled_output.pdf");
        let spec = PrintJobSpec {
            printer_name: ms_pdf.name.clone(),
            doc_title: doc_title.clone(),
            copies: 1,
            collate: true,
            orientation: "auto".into(),
            scale_mode: "fit".into(),
            grayscale: false,
            duplex: "simplex".into(),
            pages_per_sheet: 1,
            nup_order: "horizontal".into(),
            nup_border: false,
            sheet_subset: "all".into(),
            reverse_sheets: false,
            devmode_b64: None,
            output_file: Some(spooled_pdf.clone()),
        };

        let mut progress_steps = Vec::new();
        let report = print_pdf_to_windows_printer(
            &temp_print_pdf,
            &session.renderer(),
            &spec,
            |cur, tot| progress_steps.push((cur, tot)),
        )
        .expect("Windows GDI print to Microsoft Print to PDF should succeed");

        assert_eq!(report.printed_pages, 4);
        assert_eq!(report.printed_sheets, 4);
        assert!(progress_steps.last().copied() == Some((4, 4)));
        assert!(spooled_pdf.is_file(), "Windows spooler should write output PDF");
        let bytes = std::fs::read(&spooled_pdf).unwrap();
        assert!(bytes.len() > 2000 && bytes.starts_with(b"%PDF-"));

        // Verify the Windows-spooled PDF has exactly 4 content pages!
        let (spooled_pages, _) = session.renderer().inspect_pdf(&spooled_pdf).unwrap();
        assert_eq!(spooled_pages, 4);

        // Also test 4-Up N-Up printing with border: 4 document pages -> 1 physical sheet!
        let spooled_4up_pdf = dir.join("windows_spooled_4up.pdf");
        let spec_4up = PrintJobSpec {
            printer_name: ms_pdf.name.clone(),
            doc_title,
            copies: 1,
            collate: true,
            orientation: "auto".into(),
            scale_mode: "fit".into(),
            grayscale: false,
            duplex: "simplex".into(),
            pages_per_sheet: 4,
            nup_order: "horizontal".into(),
            nup_border: true,
            sheet_subset: "all".into(),
            reverse_sheets: false,
            devmode_b64: None,
            output_file: Some(spooled_4up_pdf.clone()),
        };
        let report_4up = print_pdf_to_windows_printer(
            &temp_print_pdf,
            &session.renderer(),
            &spec_4up,
            |_, _| {},
        )
        .expect("4-Up GDI print to Microsoft Print to PDF should succeed");
        assert_eq!(report_4up.printed_pages, 4);
        assert_eq!(report_4up.printed_sheets, 1);
        let (spooled_4up_pages, _) = session.renderer().inspect_pdf(&spooled_4up_pdf).unwrap();
        assert_eq!(spooled_4up_pages, 1, "4 pages printed 4-up must occupy exactly 1 sheet");

        session.renderer().evict_document(&temp_print_pdf);
        session.renderer().evict_document(&spooled_pdf);
        session.renderer().evict_document(&spooled_4up_pdf);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
