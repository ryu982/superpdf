use std::path::PathBuf;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
use superpdf_core::convert::win_com::strip_win_verbatim;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Reads file paths copied in Windows Explorer (`Ctrl+C`) directly from Win32 `CF_HDROP` clipboard.
/// Zero subprocess overhead (< 0.1ms) and supports PDF, Images, HWP, HWPX, DOCX!
#[cfg(target_os = "windows")]
pub fn read_clipboard_file_paths() -> Vec<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    const CF_HDROP: u32 = 15;

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut core::ffi::c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
        fn GetClipboardData(format: u32) -> *mut core::ffi::c_void;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn DragQueryFileW(
            hdrop: *mut core::ffi::c_void,
            i_file: u32,
            lpsz_file: *mut u16,
            cch: u32,
        ) -> u32;
    }

    let mut result = Vec::new();
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP) == 0 {
            return result;
        }
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return result;
        }
        let hdrop = GetClipboardData(CF_HDROP);
        if !hdrop.is_null() {
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
            for idx in 0..count.min(200) {
                let len = DragQueryFileW(hdrop, idx, std::ptr::null_mut(), 0);
                if len > 0 {
                    let mut buf = vec![0u16; (len + 1) as usize];
                    let copied = DragQueryFileW(hdrop, idx, buf.as_mut_ptr(), len + 1);
                    if copied > 0 {
                        let os = OsString::from_wide(&buf[..copied as usize]);
                        let path = PathBuf::from(os);
                        if path.is_file() {
                            result.push(path.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
        CloseClipboard();
    }
    result
}

#[cfg(not(target_os = "windows"))]
pub fn read_clipboard_file_paths() -> Vec<String> {
    Vec::new()
}

/// Packs 24-bit RGB top-down pixels into a standard Win32 `CF_DIB` payload
/// (40-byte `BITMAPINFOHEADER` with positive `biHeight` bottom-up 24-bit BGR + 4-byte-aligned rows)
/// compatible with every Windows application (Paint, Word, HWP, KakaoTalk, Slack, Chrome, etc.).
pub fn pack_bottom_up_dib24(rgb: &[u8], w: u32, h: u32) -> Vec<u8> {
    let stride = (((w as usize) * 3) + 3) & !3;
    let img_bytes = stride * (h as usize);
    let mut dib = vec![0u8; 40 + img_bytes];

    dib[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
    dib[4..8].copy_from_slice(&(w as i32).to_le_bytes()); // biWidth
    dib[8..12].copy_from_slice(&(h as i32).to_le_bytes()); // biHeight (>0 = bottom-up)
    dib[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib[14..16].copy_from_slice(&24u16.to_le_bytes()); // biBitCount
    dib[16..20].copy_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    dib[20..24].copy_from_slice(&(img_bytes as u32).to_le_bytes()); // biSizeImage
    dib[24..28].copy_from_slice(&3780i32.to_le_bytes()); // biXPelsPerMeter (~96 DPI)
    dib[28..32].copy_from_slice(&3780i32.to_le_bytes()); // biYPelsPerMeter (~96 DPI)
    // biClrUsed = 0, biClrImportant = 0 (already zeroed)

    let src_stride = (w as usize) * 3;
    for dst_row in 0..(h as usize) {
        let src_row = (h as usize) - 1 - dst_row;
        let src_base = src_row * src_stride;
        let dst_base = 40 + dst_row * stride;
        if src_base + src_stride > rgb.len() {
            break;
        }
        for x in 0..(w as usize) {
            let s = src_base + x * 3;
            let d = dst_base + x * 3;
            dib[d] = rgb[s + 2]; // B
            dib[d + 1] = rgb[s + 1]; // G
            dib[d + 2] = rgb[s]; // R
        }
    }
    dib
}

/// Returns the current Win32 clipboard sequence number (increments whenever ANY app updates the clipboard).
#[cfg(target_os = "windows")]
pub fn get_clipboard_sequence_number() -> u32 {
    #[link(name = "user32")]
    extern "system" {
        fn GetClipboardSequenceNumber() -> u32;
    }
    unsafe { GetClipboardSequenceNumber() }
}

#[cfg(not(target_os = "windows"))]
pub fn get_clipboard_sequence_number() -> u32 {
    0
}

/// Writes an RGB image (plus PNG bytes) directly to the native Windows system clipboard
/// in BOTH `CF_DIB` and `"PNG"` formats, returning the new clipboard sequence number.
#[cfg(target_os = "windows")]
pub fn write_clipboard_rgb_image(
    rgb: &[u8],
    w: u32,
    h: u32,
    png_bytes: &[u8],
) -> Result<u32, String> {
    if w == 0 || h == 0 {
        return Err("복사할 이미지 크기가 올바르지 않습니다.".into());
    }
    const CF_DIB: u32 = 8;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut core::ffi::c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(u_format: u32, h_mem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
        fn RegisterClipboardFormatW(lpsz_format: *const u16) -> u32;
        fn GetClipboardSequenceNumber() -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut core::ffi::c_void;
        fn GlobalLock(h_mem: *mut core::ffi::c_void) -> *mut u8;
        fn GlobalUnlock(h_mem: *mut core::ffi::c_void) -> i32;
        fn GlobalFree(h_mem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    }

    unsafe fn set_bytes_format(format: u32, data: &[u8]) -> Result<(), String> {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, data.len());
        if hmem.is_null() {
            return Err("클립보드 메모리 할당에 실패했습니다.".into());
        }
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            GlobalFree(hmem);
            return Err("클립보드 메모리 잠금에 실패했습니다.".into());
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        GlobalUnlock(hmem);
        if SetClipboardData(format, hmem).is_null() {
            GlobalFree(hmem);
            return Err("클립보드 데이터 기록에 실패했습니다.".into());
        }
        // On success, Windows owns `hmem` — do NOT call GlobalFree.
        Ok(())
    }

    let dib = pack_bottom_up_dib24(rgb, w, h);

    let mut opened = false;
    for _ in 0..12 {
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            opened = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    if !opened {
        return Err("Windows 클립보드가 다른 프로그램에서 사용 중입니다. 잠시 후 다시 시도하세요.".into());
    }

    let result = unsafe {
        if EmptyClipboard() == 0 {
            Err("클립보드 초기화에 실패했습니다.".into())
        } else {
            let dib_res = set_bytes_format(CF_DIB, &dib);
            if !png_bytes.is_empty() {
                let png_fmt_w: Vec<u16> = "PNG\0".encode_utf16().collect();
                let cf_png = RegisterClipboardFormatW(png_fmt_w.as_ptr());
                if cf_png != 0 {
                    let _ = set_bytes_format(cf_png, png_bytes);
                }
            }
            dib_res
        }
    };

    unsafe {
        CloseClipboard();
    }

    result?;
    Ok(unsafe { GetClipboardSequenceNumber() })
}

#[cfg(not(target_os = "windows"))]
pub fn write_clipboard_rgb_image(
    _rgb: &[u8],
    _w: u32,
    _h: u32,
    _png_bytes: &[u8],
) -> Result<u32, String> {
    Err("Windows 환경에서만 네이티브 이미지 클립보드 복사를 지원합니다.".into())
}

const IMAGE_EXTS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".tif", ".tiff",
];

#[cfg(target_os = "windows")]
fn run_reg(args: &[&str]) -> Result<(), String> {
    let status = std::process::Command::new("reg.exe")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("reg.exe 실행 실패: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("레지스트리 작업 실패 (code: {:?})", status.code()))
    }
}

/// Registers SuperPDF under `HKCU\Software\Classes` and `RegisteredApplications` (no UAC/admin needed)
/// so Windows 10/11 lists SuperPDF in "Default Apps" & "Open With" for PDF and Image files,
/// then opens the official Windows Default Apps Settings screen.
#[cfg(target_os = "windows")]
pub fn register_windows_default_viewer(open_settings: bool) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("실행 파일 경로 확인 실패: {e}"))?;
    let exe_str = exe.to_string_lossy().to_string();
    let open_cmd = format!("\"{exe_str}\" \"%1\"");
    let icon_val = format!("\"{exe_str}\",0");

    // Clean up any legacy SuperDF registry entries if present
    let _ = run_reg(&["delete", r"HKCU\Software\RegisteredApplications", "/v", "SuperDF", "/f"]);
    let _ = run_reg(&["delete", r"HKCU\Software\SuperDF", "/f"]);
    let _ = run_reg(&["delete", r"HKCU\Software\Classes\SuperDF.PDF", "/f"]);
    let _ = run_reg(&["delete", r"HKCU\Software\Classes\SuperDF.Image", "/f"]);
    let _ = run_reg(&["delete", r"HKCU\Software\Classes\.pdf\OpenWithProgids", "/v", "SuperDF.PDF", "/f"]);
    for ext in IMAGE_EXTS {
        let key = format!(r"HKCU\Software\Classes\{ext}\OpenWithProgids");
        let _ = run_reg(&["delete", &key, "/v", "SuperDF.Image", "/f"]);
    }

    // 1. ProgIDs: SuperPDF.PDF & SuperPDF.Image
    for (prog_id, desc) in [
        ("SuperPDF.PDF", "SuperPDF PDF 문서"),
        ("SuperPDF.Image", "SuperPDF 이미지 문서"),
    ] {
        let base = format!(r"HKCU\Software\Classes\{prog_id}");
        run_reg(&["add", &base, "/ve", "/d", desc, "/f"])?;
        run_reg(&["add", &format!(r"{base}\DefaultIcon"), "/ve", "/d", &icon_val, "/f"])?;
        run_reg(&[
            "add",
            &format!(r"{base}\shell\open\command"),
            "/ve",
            "/d",
            &open_cmd,
            "/f",
        ])?;
    }

    // 2. OpenWithProgids for .pdf and images
    run_reg(&[
        "add",
        r"HKCU\Software\Classes\.pdf\OpenWithProgids",
        "/v",
        "SuperPDF.PDF",
        "/t",
        "REG_NONE",
        "/f",
    ])?;

    for ext in IMAGE_EXTS {
        let key = format!(r"HKCU\Software\Classes\{ext}\OpenWithProgids");
        run_reg(&["add", &key, "/v", "SuperPDF.Image", "/t", "REG_NONE", "/f"])?;
    }

    // 3. Capabilities & RegisteredApplications (Windows 10/11 Default Apps page integration)
    let cap_base = r"HKCU\Software\SuperPDF\Capabilities";
    run_reg(&["add", cap_base, "/v", "ApplicationName", "/d", "SuperPDF", "/f"])?;
    run_reg(&[
        "add",
        cap_base,
        "/v",
        "ApplicationDescription",
        "/d",
        "초경량 로컬 PDF 편집기 및 퀵 이미지 뷰어",
        "/f",
    ])?;
    let assoc_key = format!(r"{cap_base}\FileAssociations");
    run_reg(&["add", &assoc_key, "/v", ".pdf", "/d", "SuperPDF.PDF", "/f"])?;
    for ext in IMAGE_EXTS {
        run_reg(&["add", &assoc_key, "/v", ext, "/d", "SuperPDF.Image", "/f"])?;
    }
    run_reg(&[
        "add",
        r"HKCU\Software\RegisteredApplications",
        "/v",
        "SuperPDF",
        "/d",
        r"Software\SuperPDF\Capabilities",
        "/f",
    ])?;

    // Notify Windows Shell of association change
    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(
            w_event_id: i32,
            u_flags: u32,
            dw_item1: *const core::ffi::c_void,
            dw_item2: *const core::ffi::c_void,
        );
    }
    unsafe {
        SHChangeNotify(0x0800_0000, 0x0000, std::ptr::null(), std::ptr::null());
    }

    if open_settings {
        let _ = open_windows_default_apps();
    }

    Ok("Windows PDF·그림파일 기본 뷰어 후보로 등록했습니다. 열린 Windows '기본 앱' 창에서 SuperPDF를 선택해 기본값으로 지정하세요.".into())
}

#[cfg(not(target_os = "windows"))]
pub fn register_windows_default_viewer(_open_settings: bool) -> Result<String, String> {
    Err("Windows 환경에서만 지원됩니다.".into())
}

#[cfg(target_os = "windows")]
pub fn unregister_windows_default_viewer() -> Result<String, String> {
    let _ = run_reg(&["delete", r"HKCU\Software\RegisteredApplications", "/v", "SuperPDF", "/f"]);
    let _ = run_reg(&["delete", r"HKCU\Software\SuperPDF", "/f"]);
    let _ = run_reg(&["delete", r"HKCU\Software\Classes\SuperPDF.PDF", "/f"]);
    let _ = run_reg(&["delete", r"HKCU\Software\Classes\SuperPDF.Image", "/f"]);
    let _ = run_reg(&[
        "delete",
        r"HKCU\Software\Classes\.pdf\OpenWithProgids",
        "/v",
        "SuperPDF.PDF",
        "/f",
    ]);
    for ext in IMAGE_EXTS {
        let key = format!(r"HKCU\Software\Classes\{ext}\OpenWithProgids");
        let _ = run_reg(&["delete", &key, "/v", "SuperPDF.Image", "/f"]);
    }
    Ok("SuperPDF 기본 뷰어 등록을 해제했습니다.".into())
}

#[cfg(not(target_os = "windows"))]
pub fn unregister_windows_default_viewer() -> Result<String, String> {
    Err("Windows 환경에서만 지원됩니다.".into())
}

#[cfg(target_os = "windows")]
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ultra-fast (< 0.01ms) native Win32 Registry lookup (zero `reg.exe` process spawn!).
#[cfg(target_os = "windows")]
pub fn is_default_viewer_registered() -> bool {
    const HKEY_CURRENT_USER: isize = -2147483647isize; // 0x80000001
    const KEY_READ: u32 = 0x0002_0019;
    const ERROR_SUCCESS: i32 = 0;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut isize,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }

    let subkey = to_wide(r"Software\RegisteredApplications");
    let value = to_wide("SuperPDF");
    let mut hkey: isize = 0;
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
            != ERROR_SUCCESS
        {
            return false;
        }
        let mut cb_data: u32 = 0;
        let status = RegQueryValueExW(
            hkey,
            value.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut cb_data,
        );
        RegCloseKey(hkey);
        status == ERROR_SUCCESS
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_default_viewer_registered() -> bool {
    false
}

/// Brings a Win32 HWND reliably to the foreground (used when a 2nd instance hands off files).
#[cfg(target_os = "windows")]
pub fn bring_hwnd_to_foreground(hwnd: isize) {
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;
    #[link(name = "user32")]
    extern "system" {
        fn IsIconic(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn BringWindowToTop(hwnd: isize) -> i32;
        fn GetForegroundWindow() -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
        fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    if hwnd == 0 {
        return;
    }
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
        }
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if fg != 0 {
            GetWindowThreadProcessId(fg, std::ptr::null_mut())
        } else {
            0
        };
        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
        if attached {
            AttachThreadInput(fg_tid, cur_tid, 0);
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn bring_hwnd_to_foreground(_hwnd: isize) {}

// =========================================================================
// Ultra-Fast Win32 Named Pipe Single-Instance IPC (< 0.5ms handoff!)
// =========================================================================

static SINGLE_INSTANCE_SHUTTING_DOWN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Disables accepting new single-instance Named Pipe handoffs once this process
/// begins shutting down for an update (so re-clicks immediately fall through to the updater).
pub fn disable_single_instance_handoff() {
    SINGLE_INSTANCE_SHUTTING_DOWN.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(target_os = "windows")]
fn single_instance_pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
    let clean: String = user
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!(r"\\.\pipe\SuperPDF_SingleInstance_v1_{clean}")
}

/// Modifier key held while opening a file from Windows Explorer to force a brand-new viewer window
/// even when a SuperPDF window is already open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewWindowModifier {
    #[default]
    Shift,
    Ctrl,
    ShiftCtrl,
}

impl NewWindowModifier {
    pub fn matches(self, shift_down: bool, ctrl_down: bool) -> bool {
        match self {
            NewWindowModifier::Shift => shift_down && !ctrl_down,
            NewWindowModifier::Ctrl => ctrl_down && !shift_down,
            NewWindowModifier::ShiftCtrl => shift_down && ctrl_down,
        }
    }
}

pub fn new_window_modifier_file_path(base_dir: &std::path::Path) -> PathBuf {
    base_dir.join("new_window_modifier.json")
}

pub fn load_new_window_modifier(base_dir: &std::path::Path) -> NewWindowModifier {
    let path = new_window_modifier_file_path(base_dir);
    let Ok(raw) = std::fs::read(&path) else {
        return NewWindowModifier::Shift;
    };
    serde_json::from_slice::<NewWindowModifier>(&raw).unwrap_or(NewWindowModifier::Shift)
}

pub fn save_new_window_modifier(
    base_dir: &std::path::Path,
    modifier: NewWindowModifier,
) -> std::io::Result<()> {
    let path = new_window_modifier_file_path(base_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec(&modifier)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, &json)?;
    if std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::write(&path, &json);
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(())
}

/// Queries live hardware Shift/Ctrl key state via Win32 `GetAsyncKeyState` at T=0ms
/// (before WebView2/Tauri boot) so Explorer Shift/Ctrl+Double-Click is captured reliably.
#[cfg(target_os = "windows")]
pub fn query_async_shift_ctrl_state() -> (bool, bool) {
    const VK_SHIFT: i32 = 0x10;
    const VK_CONTROL: i32 = 0x11;
    const VK_LSHIFT: i32 = 0xA0;
    const VK_RSHIFT: i32 = 0xA1;
    const VK_LCONTROL: i32 = 0xA2;
    const VK_RCONTROL: i32 = 0xA3;

    #[link(name = "user32")]
    extern "system" {
        fn GetAsyncKeyState(v_key: i32) -> i16;
    }

    unsafe {
        let down = |vk: i32| (GetAsyncKeyState(vk) as u16 & 0x8000) != 0;
        let shift = down(VK_SHIFT) || down(VK_LSHIFT) || down(VK_RSHIFT);
        let ctrl = down(VK_CONTROL) || down(VK_LCONTROL) || down(VK_RCONTROL);
        (shift, ctrl)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn query_async_shift_ctrl_state() -> (bool, bool) {
    (false, false)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SingleInstanceMessage {
    pub paths: Vec<String>,
    #[serde(default)]
    pub new_window: bool,
}

/// Parses a single-instance Named Pipe message, accepting both the v0.5+ structured
/// `SingleInstanceMessage` (`{ paths, newWindow }`) and legacy plain `Vec<String>` arrays.
pub fn parse_single_instance_payload(body: &[u8]) -> Option<(Vec<PathBuf>, bool)> {
    if let Ok(msg) = serde_json::from_slice::<SingleInstanceMessage>(body) {
        let paths = msg
            .paths
            .into_iter()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .collect();
        return Some((paths, msg.new_window));
    }
    if let Ok(raw_paths) = serde_json::from_slice::<Vec<String>>(body) {
        let paths = raw_paths
            .into_iter()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .collect();
        return Some((paths, false));
    }
    None
}

/// Checks if a SuperPDF instance is already running via Win32 Named Pipe.
/// If so, forwards `paths` (and optional `new_window` flag) to the running instance (< 0.5ms),
/// grants foreground permission, and returns `true`.
#[cfg(target_os = "windows")]
pub fn try_forward_to_existing_instance(paths: &[PathBuf], new_window: bool) -> bool {
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const INVALID_HANDLE_VALUE: isize = -1;
    const ERROR_PIPE_BUSY: u32 = 231;
    const ASFW_ANY: u32 = 0xFFFF_FFFF;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut core::ffi::c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: isize,
        ) -> isize;
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
        fn WriteFile(
            h_file: isize,
            lp_buffer: *const u8,
            n_bytes_to_write: u32,
            lp_bytes_written: *mut u32,
            lp_overlapped: *mut core::ffi::c_void,
        ) -> i32;
        fn ReadFile(
            h_file: isize,
            lp_buffer: *mut u8,
            n_bytes_to_read: u32,
            lp_bytes_read: *mut u32,
            lp_overlapped: *mut core::ffi::c_void,
        ) -> i32;
        fn FlushFileBuffers(h_file: isize) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
        fn GetLastError() -> u32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
    }

    let pipe_w = to_wide(&single_instance_pipe_name());
    let mut handle = unsafe {
        CreateFileW(
            pipe_w.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            0,
            0,
        )
    };

    if handle == INVALID_HANDLE_VALUE {
        let err = unsafe { GetLastError() };
        if err == ERROR_PIPE_BUSY && unsafe { WaitNamedPipeW(pipe_w.as_ptr(), 150) } != 0 {
            handle = unsafe {
                CreateFileW(
                    pipe_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    0,
                    0,
                )
            };
        }
    }

    if handle == INVALID_HANDLE_VALUE {
        return false;
    }

    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }

    let path_strings: Vec<String> = paths
        .iter()
        .map(|p| strip_win_verbatim(&std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())))
        .collect();

    let msg = SingleInstanceMessage {
        paths: path_strings,
        new_window,
    };
    let payload = serde_json::to_vec(&msg).unwrap_or_else(|_| b"{}".to_vec());
    let len_bytes = (payload.len() as u32).to_le_bytes();
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&len_bytes);
    frame.extend_from_slice(&payload);

    let mut written: u32 = 0;
    let write_ok = unsafe {
        WriteFile(
            handle,
            frame.as_ptr(),
            frame.len() as u32,
            &mut written,
            std::ptr::null_mut(),
        ) != 0
    };
    let mut acked = false;
    if write_ok {
        unsafe {
            FlushFileBuffers(handle);
            let mut ack = [0u8; 2];
            let mut read = 0u32;
            let read_ok = ReadFile(
                handle,
                ack.as_mut_ptr(),
                ack.len() as u32,
                &mut read,
                std::ptr::null_mut(),
            ) != 0;
            acked = read_ok && read == 2 && &ack == b"OK";
        }
    }
    unsafe {
        CloseHandle(handle);
    }
    acked
}

#[cfg(not(target_os = "windows"))]
pub fn try_forward_to_existing_instance(_paths: &[PathBuf], _new_window: bool) -> bool {
    false
}

/// Makes this process the one that later launches hand their files to. Fails while another process has
/// that role, even one still starting up. Must be called on the main thread, which then keeps the role.
#[cfg(target_os = "windows")]
pub fn claim_main_instance(wait_ms: u32) -> bool {
    hold_mutex(
        &single_instance_pipe_name().replace(r"\\.\pipe\", r"Local\"),
        wait_ms,
    )
}

#[cfg(not(target_os = "windows"))]
pub fn claim_main_instance(_wait_ms: u32) -> bool {
    true
}

/// Takes the named mutex for the calling thread; Windows frees it when that thread or process ends,
/// however it ends. `false` while someone else holds it.
#[cfg(target_os = "windows")]
fn hold_mutex(name: &str, wait_ms: u32) -> bool {
    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const WAIT_ABANDONED: u32 = 0x0000_0080;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *mut core::ffi::c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> isize;
        fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    let mutex = unsafe { CreateMutexW(std::ptr::null_mut(), 0, to_wide(name).as_ptr()) };
    if mutex == 0 {
        // It belongs to a copy run as administrator, which cannot be handed files either
        return true;
    }
    let held = matches!(
        unsafe { WaitForSingleObject(mutex, wait_ms) },
        WAIT_OBJECT_0 | WAIT_ABANDONED
    );
    if !held {
        unsafe { CloseHandle(mutex) };
    }
    held
}

/// Hands `paths` (and whether to open them in a brand-new viewer window) to the main instance.
/// Returns `false` when this process has to be the main instance.
///
/// Explorer starts one process per selected file, all at once. Any that came before the first one was
/// listening, or while it was taking another file, used to open a whole window of its own.
pub fn forward_to_main_instance(paths: &[PathBuf], new_window: bool) -> bool {
    const GIVE_UP_AFTER: std::time::Duration = std::time::Duration::from_secs(10);
    let start = std::time::Instant::now();
    loop {
        if try_forward_to_existing_instance(paths, new_window) {
            return true;
        }
        if claim_main_instance(15) || start.elapsed() > GIVE_UP_AFTER {
            return false;
        }
    }
}

/// Quick non-intrusive probe to check if another SuperPDF instance is already listening on its Named Pipe.
/// Used when launching with `--tray` so a redundant startup launch exits silently without popping up the window.
#[cfg(target_os = "windows")]
pub fn is_existing_instance_running() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
    }
    let pipe_w = to_wide(&single_instance_pipe_name());
    unsafe { WaitNamedPipeW(pipe_w.as_ptr(), 50) != 0 }
}

#[cfg(not(target_os = "windows"))]
pub fn is_existing_instance_running() -> bool {
    false
}

/// Formats the Windows `HKCU\...\Run` command line for launching SuperPDF quietly into the system tray at login.
pub fn build_autostart_tray_command(exe_path: &std::path::Path) -> String {
    format!("\"{}\" --tray", exe_path.to_string_lossy())
}

/// Checks whether SuperPDF is registered in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
/// to start minimized to the system tray on Windows boot.
#[cfg(target_os = "windows")]
pub fn is_autostart_tray_enabled() -> bool {
    const HKEY_CURRENT_USER: isize = -2147483647; // 0x80000001
    const KEY_READ: u32 = 0x20019;
    const REG_SZ: u32 = 1;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut isize,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }

    let sub_key = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let val_name = to_wide("SuperPDF");
    let mut hkey: isize = 0;
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub_key.as_ptr(), 0, KEY_READ, &mut hkey) } != 0 {
        return false;
    }
    let mut reg_type: u32 = 0;
    let mut size: u32 = 0;
    let query_res = unsafe {
        RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    let mut enabled = false;
    if query_res == 0 && reg_type == REG_SZ && size >= 2 {
        let mut buf = vec![0u8; size as usize];
        if unsafe {
            RegQueryValueExW(
                hkey,
                val_name.as_ptr(),
                std::ptr::null_mut(),
                &mut reg_type,
                buf.as_mut_ptr(),
                &mut size,
            )
        } == 0
        {
            let wide: Vec<u16> = buf
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            let cmd = String::from_utf16_lossy(&wide);
            let lower = cmd.to_ascii_lowercase();
            enabled = lower.contains("superpdf") && lower.contains("--tray");
        }
    }
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    enabled
}

#[cfg(not(target_os = "windows"))]
pub fn is_autostart_tray_enabled() -> bool {
    false
}

/// Enables or disables Windows login autostart into the system tray (`HKCU\...\Run\SuperPDF`).
/// Requires zero administrator privileges.
#[cfg(target_os = "windows")]
pub fn set_autostart_tray_enabled(enabled: bool) -> Result<bool, String> {
    const HKEY_CURRENT_USER: isize = -2147483647; // 0x80000001
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;
    const ERROR_FILE_NOT_FOUND: i32 = 2;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut isize,
        ) -> i32;
        fn RegSetValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;
        fn RegDeleteValueW(hkey: isize, lp_value_name: *const u16) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }

    let sub_key = to_wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let val_name = to_wide("SuperPDF");
    let mut hkey: isize = 0;
    let open_res =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub_key.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) };
    if open_res != 0 {
        return Err(format!("Windows 시작 프로그램 레지스트리를 열 수 없습니다 (code: {open_res})"));
    }

    let res = if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| format!("실행 파일 경로 확인 실패: {e}"))?;
        let cmd = build_autostart_tray_command(&exe);
        let wide = to_wide(&cmd);
        let byte_len = (wide.len() * 2) as u32;
        let code = unsafe {
            RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ,
                wide.as_ptr() as *const u8,
                byte_len,
            )
        };
        if code == 0 {
            Ok(true)
        } else {
            Err(format!("부팅 자동 실행 등록에 실패했습니다 (code: {code})"))
        }
    } else {
        let code = unsafe { RegDeleteValueW(hkey, val_name.as_ptr()) };
        if code == 0 || code == ERROR_FILE_NOT_FOUND {
            Ok(false)
        } else {
            Err(format!("부팅 자동 실행 해제에 실패했습니다 (code: {code})"))
        }
    };

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    res
}

#[cfg(not(target_os = "windows"))]
pub fn set_autostart_tray_enabled(_enabled: bool) -> Result<bool, String> {
    Ok(false)
}

#[cfg(target_os = "windows")]
mod win_mem {
    use std::collections::{HashMap, HashSet, VecDeque};

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: isize = -1;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_SET_QUOTA: u32 = 0x0100;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn GetCurrentProcess() -> isize;
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
        fn Process32FirstW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> isize;
        fn CloseHandle(h_object: isize) -> i32;
        fn SetProcessWorkingSetSizeEx(
            h_process: isize,
            dw_minimum_working_set_size: usize,
            dw_maximum_working_set_size: usize,
            flags: u32,
        ) -> i32;
        fn K32GetProcessMemoryInfo(
            h_process: isize,
            ppsmem_counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    fn collect_process_tree_pids() -> Vec<u32> {
        let root_pid = unsafe { GetCurrentProcessId() };
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE || snap == 0 {
            return vec![root_pid];
        }

        let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut entry = ProcessEntry32W {
            dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0u16; 260],
        };

        if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
            loop {
                children_map
                    .entry(entry.th32_parent_process_id)
                    .or_default()
                    .push(entry.th32_process_id);
                if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                    break;
                }
            }
        }
        unsafe {
            CloseHandle(snap);
        }

        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        let mut result = Vec::new();
        visited.insert(root_pid);
        queue.push_back(root_pid);
        while let Some(pid) = queue.pop_front() {
            result.push(pid);
            if let Some(kids) = children_map.get(&pid) {
                for &kid in kids {
                    if visited.insert(kid) {
                        queue.push_back(kid);
                    }
                }
            }
        }
        result
    }

    fn process_working_set_bytes(hproc: isize) -> u64 {
        let mut pmc = ProcessMemoryCounters {
            cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
            page_fault_count: 0,
            peak_working_set_size: 0,
            working_set_size: 0,
            quota_peak_paged_pool_usage: 0,
            quota_paged_pool_usage: 0,
            quota_peak_non_paged_pool_usage: 0,
            quota_non_paged_pool_usage: 0,
            pagefile_usage: 0,
            peak_pagefile_usage: 0,
        };
        if unsafe { K32GetProcessMemoryInfo(hproc, &mut pmc, pmc.cb) } != 0 {
            pmc.working_set_size as u64
        } else {
            0
        }
    }

    #[allow(dead_code)]
    pub fn current_process_tree_working_set_bytes() -> u64 {
        let root_pid = unsafe { GetCurrentProcessId() };
        let pids = collect_process_tree_pids();
        let mut total = 0u64;
        for pid in pids {
            if pid == root_pid {
                total = total.saturating_add(process_working_set_bytes(unsafe {
                    GetCurrentProcess()
                }));
            } else {
                let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
                if h != 0 {
                    total = total.saturating_add(process_working_set_bytes(h));
                    unsafe {
                        CloseHandle(h);
                    }
                }
            }
        }
        total
    }

    pub fn trim_process_tree_working_set() -> (usize, u64, u64) {
        let root_pid = unsafe { GetCurrentProcessId() };
        let pids = collect_process_tree_pids();
        let mut before = 0u64;
        let mut after = 0u64;
        let mut trimmed = 0usize;

        for pid in pids {
            if pid == root_pid {
                let h = unsafe { GetCurrentProcess() };
                before = before.saturating_add(process_working_set_bytes(h));
                if unsafe { SetProcessWorkingSetSizeEx(h, usize::MAX, usize::MAX, 0) } != 0 {
                    trimmed += 1;
                }
                after = after.saturating_add(process_working_set_bytes(h));
            } else {
                let h = unsafe {
                    OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
                };
                if h != 0 {
                    before = before.saturating_add(process_working_set_bytes(h));
                    if unsafe { SetProcessWorkingSetSizeEx(h, usize::MAX, usize::MAX, 0) } != 0 {
                        trimmed += 1;
                    }
                    after = after.saturating_add(process_working_set_bytes(h));
                    unsafe {
                        CloseHandle(h);
                    }
                }
            }
        }
        (trimmed, before, after)
    }
}

/// Trims physical RAM working set for `SuperPDF.exe` AND every child `msedgewebview2.exe` process.
/// Returns `(trimmed_process_count, before_bytes, after_bytes)`.
#[cfg(target_os = "windows")]
pub fn trim_process_tree_working_set() -> (usize, u64, u64) {
    win_mem::trim_process_tree_working_set()
}

#[cfg(not(target_os = "windows"))]
pub fn trim_process_tree_working_set() -> (usize, u64, u64) {
    (0, 0, 0)
}

#[allow(dead_code)]
#[cfg(target_os = "windows")]
pub fn current_process_tree_working_set_bytes() -> u64 {
    win_mem::current_process_tree_working_set_bytes()
}

#[cfg(not(target_os = "windows"))]
pub fn current_process_tree_working_set_bytes() -> u64 {
    0
}

/// Starts the background Win32 Named Pipe server that receives file paths (and optional `new_window`
/// flag) from future launches and invokes `on_open_paths` immediately (< 60ms warm PDF opening!).
#[cfg(target_os = "windows")]
pub fn start_single_instance_server<F>(on_open_paths: F)
where
    F: Fn(Vec<PathBuf>, bool) + Send + Sync + 'static,
{
    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_UNLIMITED_INSTANCES: u32 = 255;
    const INVALID_HANDLE_VALUE: isize = -1;
    const ERROR_PIPE_CONNECTED: u32 = 535;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateNamedPipeW(
            lp_name: *const u16,
            dw_open_mode: u32,
            dw_pipe_mode: u32,
            n_max_instances: u32,
            n_out_buffer_size: u32,
            n_in_buffer_size: u32,
            n_default_time_out: u32,
            lp_security_attributes: *mut core::ffi::c_void,
        ) -> isize;
        fn ConnectNamedPipe(
            h_named_pipe: isize,
            lp_overlapped: *mut core::ffi::c_void,
        ) -> i32;
        fn DisconnectNamedPipe(h_named_pipe: isize) -> i32;
        fn ReadFile(
            h_file: isize,
            lp_buffer: *mut u8,
            n_bytes_to_read: u32,
            lp_bytes_read: *mut u32,
            lp_overlapped: *mut core::ffi::c_void,
        ) -> i32;
        fn WriteFile(
            h_file: isize,
            lp_buffer: *const u8,
            n_bytes_to_write: u32,
            lp_bytes_written: *mut u32,
            lp_overlapped: *mut core::ffi::c_void,
        ) -> i32;
        fn FlushFileBuffers(h_file: isize) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
        fn GetLastError() -> u32;
    }

    let callback = std::sync::Arc::new(on_open_paths);
    let pipe_w = to_wide(&single_instance_pipe_name());

    std::thread::Builder::new()
        .name("superpdf-ipc".into())
        .spawn(move || loop {
            let pipe = unsafe {
                CreateNamedPipeW(
                    pipe_w.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    PIPE_UNLIMITED_INSTANCES,
                    65536,
                    65536,
                    0,
                    std::ptr::null_mut(),
                )
            };
            if pipe == INVALID_HANDLE_VALUE {
                std::thread::sleep(std::time::Duration::from_millis(200));
                continue;
            }

            let connected = unsafe {
                ConnectNamedPipe(pipe, std::ptr::null_mut()) != 0
                    || GetLastError() == ERROR_PIPE_CONNECTED
            };

            if connected && !SINGLE_INSTANCE_SHUTTING_DOWN.load(std::sync::atomic::Ordering::SeqCst) {
                let mut len_buf = [0u8; 4];
                let mut total_read = 0usize;
                while total_read < 4 {
                    let mut n = 0u32;
                    let ok = unsafe {
                        ReadFile(
                            pipe,
                            len_buf[total_read..].as_mut_ptr(),
                            (4 - total_read) as u32,
                            &mut n,
                            std::ptr::null_mut(),
                        ) != 0
                    };
                    if !ok || n == 0 {
                        break;
                    }
                    total_read += n as usize;
                }

                if total_read == 4 {
                    let msg_len = u32::from_le_bytes(len_buf).min(4 * 1024 * 1024) as usize;
                    let mut body = vec![0u8; msg_len];
                    let mut got = 0usize;
                    while got < msg_len {
                        let mut n = 0u32;
                        let ok = unsafe {
                            ReadFile(
                                pipe,
                                body[got..].as_mut_ptr(),
                                (msg_len - got) as u32,
                                &mut n,
                                std::ptr::null_mut(),
                            ) != 0
                        };
                        if !ok || n == 0 {
                            break;
                        }
                        got += n as usize;
                    }

                    // Send instant ACK so the secondary launcher exits immediately
                    let ack = b"OK";
                    let mut written = 0u32;
                    unsafe {
                        let _ = WriteFile(
                            pipe,
                            ack.as_ptr(),
                            ack.len() as u32,
                            &mut written,
                            std::ptr::null_mut(),
                        );
                        FlushFileBuffers(pipe);
                    }

                    if got == msg_len {
                        if let Some((paths, new_window)) = parse_single_instance_payload(&body) {
                            let cb = std::sync::Arc::clone(&callback);
                            std::thread::spawn(move || cb(paths, new_window));
                        }
                    }
                }
            }

            unsafe {
                DisconnectNamedPipe(pipe);
                CloseHandle(pipe);
            }
        })
        .ok();
}

#[cfg(not(target_os = "windows"))]
pub fn start_single_instance_server<F>(_on_open_paths: F)
where
    F: Fn(Vec<PathBuf>, bool) + Send + Sync + 'static,
{
}

#[cfg(target_os = "windows")]
pub fn open_windows_default_apps() -> Result<(), String> {
    std::process::Command::new("cmd.exe")
        .args(["/C", "start", "", "ms-settings:defaultapps"])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Windows 기본 앱 설정을 열지 못했습니다: {e}"))?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn open_windows_default_apps() -> Result<(), String> {
    Ok(())
}

/// Moves a file safely into the Windows Recycle Bin (`SHFileOperationW` with `FOF_ALLOWUNDO`)
/// without showing confirmation popups, matching standard Windows image viewers on `Del`.
#[cfg(target_os = "windows")]
pub fn move_file_to_recycle_bin(path: &std::path::Path) -> Result<(), String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    if !path.exists() {
        return Err("파일이 이미 존재하지 않습니다.".into());
    }

    const FO_DELETE: u32 = 0x0003;
    const FOF_SILENT: u16 = 0x0004;
    const FOF_NOCONFIRMATION: u16 = 0x0010;
    const FOF_ALLOWUNDO: u16 = 0x0040;
    const FOF_NOERRORUI: u16 = 0x0400;

    #[repr(C)]
    struct ShFileOpStructW {
        hwnd: isize,
        w_func: u32,
        p_from: *const u16,
        p_to: *const u16,
        f_flags: u16,
        f_any_operations_aborted: i32,
        h_name_mappings: *mut c_void,
        lpsz_progress_title: *const u16,
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHFileOperationW(lp_file_op: *mut ShFileOpStructW) -> i32;
    }

    // SHFileOperationW requires an absolute path WITHOUT the `\\?\` verbatim prefix and double-NUL termination.
    // It fails for files in shared folders (`UNC\server\...`), and has to: they have no recycle bin to come back from
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw_str = abs.to_string_lossy();
    let clean_str = raw_str.strip_prefix(r"\\?\").unwrap_or(&raw_str);
    let mut from_wide: Vec<u16> = std::ffi::OsStr::new(clean_str).encode_wide().collect();
    from_wide.push(0);
    from_wide.push(0);

    let mut op = ShFileOpStructW {
        hwnd: 0,
        w_func: FO_DELETE,
        p_from: from_wide.as_ptr(),
        p_to: std::ptr::null(),
        f_flags: FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI,
        f_any_operations_aborted: 0,
        h_name_mappings: std::ptr::null_mut(),
        lpsz_progress_title: std::ptr::null(),
    };

    let res = unsafe { SHFileOperationW(&mut op) };
    if res != 0 {
        return Err(format!("휴지통 이동 실패 (code {res})"));
    }
    if op.f_any_operations_aborted != 0 {
        return Err("파일 삭제가 취소되었습니다.".into());
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn move_file_to_recycle_bin(path: &std::path::Path) -> Result<(), String> {
    std::fs::remove_file(path).map_err(|e| format!("파일 삭제 실패: {e}"))
}

/// Opens Windows File Explorer with the given file highlighted.
#[cfg(target_os = "windows")]
pub fn reveal_file_in_explorer(path: &std::path::Path) -> Result<(), String> {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    std::process::Command::new("explorer.exe")
        .arg(format!("/select,{}", strip_win_verbatim(&abs)))
        .spawn()
        .map_err(|e| format!("탐색기를 열지 못했습니다: {e}"))?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn reveal_file_in_explorer(_path: &std::path::Path) -> Result<(), String> {
    Ok(())
}

// =========================================================================
// Persistent Last-Window Size / Position / Maximized State (Multi-Monitor Safe)
// =========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedWindowState {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

impl SavedWindowState {
    pub fn is_valid(&self) -> bool {
        self.width >= 320
            && self.height >= 240
            && self.width <= 16_384
            && self.height <= 16_384
            && self.x > -30_000
            && self.y > -30_000
            && self.x < 30_000
            && self.y < 30_000
    }
}

pub fn window_state_file_path(base_dir: &std::path::Path) -> PathBuf {
    base_dir.join("window_state.json")
}

pub fn read_window_state_from_path(path: &std::path::Path) -> Option<SavedWindowState> {
    let raw = std::fs::read(path).ok()?;
    let st: SavedWindowState = serde_json::from_slice(&raw).ok()?;
    if st.is_valid() {
        Some(st)
    } else {
        None
    }
}

pub fn write_window_state_to_path(
    path: &std::path::Path,
    state: &SavedWindowState,
) -> std::io::Result<()> {
    if !state.is_valid() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, &json)?;
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::write(path, &json);
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(())
}

#[cfg(target_os = "windows")]
mod win_bounds {
    use super::SavedWindowState;

    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    const WPF_RESTORETOMAXIMIZED: u32 = 0x0002;
    const SW_HIDE: i32 = 0;
    const SW_SHOWMAXIMIZED: i32 = 3;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct WINDOWPLACEMENT {
        length: u32,
        flags: u32,
        show_cmd: u32,
        pt_min_position: POINT,
        pt_max_position: POINT,
        rc_normal_position: RECT,
    }

    #[repr(C)]
    struct MONITORINFO {
        cb_size: u32,
        rc_monitor: RECT,
        rc_work: RECT,
        dw_flags: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn IsWindow(hwnd: isize) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn IsZoomed(hwnd: isize) -> i32;
        fn IsIconic(hwnd: isize) -> i32;
        fn GetWindowRect(hwnd: isize, lp_rect: *mut RECT) -> i32;
        fn GetWindowPlacement(hwnd: isize, lpwndpl: *mut WINDOWPLACEMENT) -> i32;
        fn MonitorFromRect(lprc: *const RECT, dw_flags: u32) -> isize;
        fn GetMonitorInfoW(h_monitor: isize, lpmi: *mut MONITORINFO) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            hwnd_insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
        fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    }

    pub fn capture_hwnd_window_state(hwnd: isize) -> Option<SavedWindowState> {
        if hwnd == 0 {
            return None;
        }
        unsafe {
            if IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 {
                return None;
            }
            let zoomed = IsZoomed(hwnd) != 0;
            let iconic = IsIconic(hwnd) != 0;

            if !zoomed && !iconic {
                let mut r = RECT::default();
                if GetWindowRect(hwnd, &mut r) == 0 {
                    return None;
                }
                let st = SavedWindowState {
                    x: r.left,
                    y: r.top,
                    width: r.right - r.left,
                    height: r.bottom - r.top,
                    maximized: false,
                };
                return st.is_valid().then_some(st);
            }

            let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
            wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            if GetWindowPlacement(hwnd, &mut wp) == 0 {
                return None;
            }
            let nr = wp.rc_normal_position;
            let mut dx = 0i32;
            let mut dy = 0i32;
            let hmon = MonitorFromRect(&nr, MONITOR_DEFAULTTONEAREST);
            if hmon != 0 {
                let mut mi: MONITORINFO = std::mem::zeroed();
                mi.cb_size = std::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(hmon, &mut mi) != 0 {
                    dx = mi.rc_work.left - mi.rc_monitor.left;
                    dy = mi.rc_work.top - mi.rc_monitor.top;
                }
            }
            let st = SavedWindowState {
                x: nr.left + dx,
                y: nr.top + dy,
                width: nr.right - nr.left,
                height: nr.bottom - nr.top,
                maximized: zoomed || (wp.flags & WPF_RESTORETOMAXIMIZED) != 0,
            };
            st.is_valid().then_some(st)
        }
    }

    pub fn clamp_window_state_to_monitor(state: SavedWindowState) -> SavedWindowState {
        unsafe {
            let r = RECT {
                left: state.x,
                top: state.y,
                right: state.x.saturating_add(state.width),
                bottom: state.y.saturating_add(state.height),
            };
            let hmon = MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST);
            if hmon == 0 {
                return state;
            }
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cb_size = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) == 0 {
                return state;
            }
            let work = mi.rc_work;
            let work_w = (work.right - work.left).max(640);
            let work_h = (work.bottom - work.top).max(480);
            let w = state.width.clamp(480, work_w);
            let h = state.height.clamp(360, work_h);
            let max_x = (work.right - w).max(work.left);
            let max_y = (work.bottom - h).max(work.top);
            let x = state.x.clamp(work.left, max_x);
            let y = state.y.clamp(work.top, max_y);
            SavedWindowState {
                x,
                y,
                width: w,
                height: h,
                maximized: state.maximized,
            }
        }
    }

    pub fn apply_saved_window_bounds(hwnd: isize, state: SavedWindowState) {
        if hwnd == 0 || !state.is_valid() {
            return;
        }
        let clamped = clamp_window_state_to_monitor(state);
        unsafe {
            if IsWindow(hwnd) != 0 {
                SetWindowPos(
                    hwnd,
                    0,
                    clamped.x,
                    clamped.y,
                    clamped.width,
                    clamped.height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }

    pub fn hide_hwnd_if_visible(hwnd: isize) {
        unsafe {
            if IsWindowVisible(hwnd) != 0 {
                ShowWindow(hwnd, SW_HIDE);
                debug_assert_eq!(IsWindowVisible(hwnd), 0);
            }
        }
    }

    pub fn show_hwnd_maximized(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        unsafe {
            if IsWindow(hwnd) != 0 {
                ShowWindow(hwnd, SW_SHOWMAXIMIZED);
            }
        }
    }

    pub fn get_cursor_screen_pos() -> Option<(i32, i32)> {
        #[link(name = "user32")]
        extern "system" {
            fn GetCursorPos(lp_point: *mut POINT) -> i32;
        }
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) } != 0 {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }

    /// Checks whether the topmost visible (unoccluded) window directly under `(screen_x, screen_y)`
    /// belongs to one of `candidates` (excluding `exclude_label`), and whether the cursor lies inside
    /// its top titlebar + tab-strip dock band.
    pub fn find_topmost_window_at_point(
        candidates: &[(String, isize)],
        screen_x: i32,
        screen_y: i32,
        exclude_label: &str,
    ) -> Option<(String, bool)> {
        const GA_ROOT: u32 = 2;

        #[link(name = "user32")]
        extern "system" {
            fn WindowFromPoint(point: POINT) -> isize;
            fn GetAncestor(hwnd: isize, ga_flags: u32) -> isize;
            fn GetDpiForWindow(hwnd: isize) -> u32;
        }

        let pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        let hit = unsafe { WindowFromPoint(pt) };
        if hit == 0 {
            return None;
        }
        let root = unsafe {
            let r = GetAncestor(hit, GA_ROOT);
            if r != 0 {
                r
            } else {
                hit
            }
        };
        let (label, target_hwnd) = candidates
            .iter()
            .find(|(lbl, h)| lbl != exclude_label && *h != 0 && *h == root)?;

        let mut rect = RECT::default();
        let over_tab_bar = unsafe {
            if GetWindowRect(*target_hwnd, &mut rect) != 0 {
                let dpi = GetDpiForWindow(*target_hwnd).max(96);
                let tab_band_px = ((96 * dpi) / 96) as i32;
                screen_y >= rect.top && screen_y <= rect.top + tab_band_px
            } else {
                false
            }
        };
        Some((label.clone(), over_tab_bar))
    }
}

#[cfg(target_os = "windows")]
pub use win_bounds::hide_hwnd_if_visible;

#[cfg(target_os = "windows")]
pub fn capture_window_state_for_hwnd(hwnd: isize) -> Option<SavedWindowState> {
    win_bounds::capture_hwnd_window_state(hwnd)
}

#[cfg(not(target_os = "windows"))]
pub fn capture_window_state_for_hwnd(_hwnd: isize) -> Option<SavedWindowState> {
    None
}

#[cfg(target_os = "windows")]
pub fn get_cursor_screen_pos() -> Option<(i32, i32)> {
    win_bounds::get_cursor_screen_pos()
}

#[cfg(not(target_os = "windows"))]
pub fn get_cursor_screen_pos() -> Option<(i32, i32)> {
    None
}

#[cfg(target_os = "windows")]
pub fn find_topmost_window_at_point(
    candidates: &[(String, isize)],
    screen_x: i32,
    screen_y: i32,
    exclude_label: &str,
) -> Option<(String, bool)> {
    win_bounds::find_topmost_window_at_point(candidates, screen_x, screen_y, exclude_label)
}

#[cfg(not(target_os = "windows"))]
pub fn find_topmost_window_at_point(
    _candidates: &[(String, isize)],
    _screen_x: i32,
    _screen_y: i32,
    _exclude_label: &str,
) -> Option<(String, bool)> {
    None
}

/// Computes cascaded bounds for a new viewer window (`+32, +32` from an anchor window, clamped
/// safely inside the target monitor's work area).
pub fn compute_cascaded_window_bounds(
    anchor: Option<SavedWindowState>,
    fallback_w: i32,
    fallback_h: i32,
) -> SavedWindowState {
    let raw = match anchor {
        Some(a) if a.is_valid() => SavedWindowState {
            x: a.x.saturating_add(36),
            y: a.y.saturating_add(36),
            width: a.width.clamp(960, 16_384),
            height: a.height.clamp(640, 16_384),
            maximized: false,
        },
        _ => SavedWindowState {
            x: 120,
            y: 80,
            width: fallback_w.max(960),
            height: fallback_h.max(640),
            maximized: false,
        },
    };
    #[cfg(target_os = "windows")]
    {
        win_bounds::clamp_window_state_to_monitor(raw)
    }
    #[cfg(not(target_os = "windows"))]
    {
        raw
    }
}

/// Computes floating bounds for a tab torn off at physical cursor `(cursor_x, cursor_y)` so the
/// new viewer window's tab bar lands right beneath the user's pointer, clamped to that monitor.
pub fn compute_drop_window_bounds(
    cursor_x: i32,
    cursor_y: i32,
    width: i32,
    height: i32,
) -> SavedWindowState {
    let w = width.clamp(960, 16_384);
    let h = height.clamp(640, 16_384);
    let raw = SavedWindowState {
        x: cursor_x.saturating_sub(w / 4),
        y: cursor_y.saturating_sub(42),
        width: w,
        height: h,
        maximized: false,
    };
    #[cfg(target_os = "windows")]
    {
        win_bounds::clamp_window_state_to_monitor(raw)
    }
    #[cfg(not(target_os = "windows"))]
    {
        raw
    }
}

#[cfg(target_os = "windows")]
pub fn save_window_state_for_hwnd(hwnd: isize, base_dir: &std::path::Path) {
    if let Some(st) = win_bounds::capture_hwnd_window_state(hwnd) {
        let _ = write_window_state_to_path(&window_state_file_path(base_dir), &st);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn save_window_state_for_hwnd(_hwnd: isize, _base_dir: &std::path::Path) {}

#[cfg(target_os = "windows")]
pub fn load_saved_window_state(base_dir: &std::path::Path) -> Option<SavedWindowState> {
    let st = read_window_state_from_path(&window_state_file_path(base_dir))?;
    Some(win_bounds::clamp_window_state_to_monitor(st))
}

#[cfg(not(target_os = "windows"))]
pub fn load_saved_window_state(base_dir: &std::path::Path) -> Option<SavedWindowState> {
    read_window_state_from_path(&window_state_file_path(base_dir))
}

#[cfg(target_os = "windows")]
pub fn apply_saved_window_bounds(hwnd: isize, state: SavedWindowState) {
    win_bounds::apply_saved_window_bounds(hwnd, state);
}

#[cfg(not(target_os = "windows"))]
pub fn apply_saved_window_bounds(_hwnd: isize, _state: SavedWindowState) {}

#[cfg(target_os = "windows")]
pub fn show_hwnd_maximized(hwnd: isize) {
    win_bounds::show_hwnd_maximized(hwnd);
}

#[cfg(not(target_os = "windows"))]
pub fn show_hwnd_maximized(_hwnd: isize) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn main_instance_role_passes_on_only_when_its_holder_ends() {
        let name = format!(r"Local\SuperPDF_Test_{}", std::process::id());
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (end_tx, end_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn({
            let name = name.clone();
            move || {
                held_tx.send(hold_mutex(&name, 0)).unwrap();
                let _ = end_rx.recv();
            }
        });
        assert!(held_rx.recv().unwrap());
        assert!(!hold_mutex(&name, 20), "two processes would both open a window");
        drop(end_tx);
        holder.join().unwrap();
        assert!(hold_mutex(&name, 1000), "files would wait for a program that is gone");
    }

    #[test]
    fn test_saved_window_state_roundtrip_and_validation() {
        let dir = std::env::temp_dir().join(format!(
            "superpdf_winstate_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = window_state_file_path(&dir);

        let valid = SavedWindowState {
            x: 140,
            y: 90,
            width: 1180,
            height: 780,
            maximized: true,
        };
        write_window_state_to_path(&path, &valid).unwrap();
        let loaded = read_window_state_from_path(&path).expect("should read valid window state");
        assert_eq!(loaded, valid);

        // Invalid/minimized bogus coordinates must be rejected and must not overwrite valid state
        let bogus = SavedWindowState {
            x: -32000,
            y: -32000,
            width: 160,
            height: 28,
            maximized: false,
        };
        assert!(!bogus.is_valid());
        write_window_state_to_path(&path, &bogus).unwrap();
        assert_eq!(read_window_state_from_path(&path), Some(valid));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_pack_bottom_up_dib24_header_and_pixel_order() {
        // 3x2 RGB image (stride = ((3*3)+3)&!3 = 12 bytes per row, 3 padding bytes per row)
        // Top row (y=0): Red, Green, Blue
        // Bottom row (y=1): Yellow (255,255,0), Cyan (0,255,255), White (255,255,255)
        let rgb = vec![
            255, 0, 0, 0, 255, 0, 0, 0, 255, // y=0
            255, 255, 0, 0, 255, 255, 255, 255, 255, // y=1
        ];
        let dib = pack_bottom_up_dib24(&rgb, 3, 2);
        assert_eq!(dib.len(), 40 + 12 * 2);
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(dib[4..8].try_into().unwrap()), 3);
        assert_eq!(i32::from_le_bytes(dib[8..12].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(dib[14..16].try_into().unwrap()), 24);
        assert_eq!(u32::from_le_bytes(dib[20..24].try_into().unwrap()), 24);
        // Bottom-up: first stored row is y=1 (Yellow -> BGR [0,255,255], Cyan -> [255,255,0], White -> [255,255,255])
        assert_eq!(&dib[40..49], &[0, 255, 255, 255, 255, 0, 255, 255, 255]);
        assert_eq!(&dib[49..52], &[0, 0, 0]); // padding
        // Second stored row is y=0 (Red -> [0,0,255], Green -> [0,255,0], Blue -> [255,0,0])
        assert_eq!(&dib[52..61], &[0, 0, 255, 0, 255, 0, 255, 0, 0]);
    }

    #[test]
    fn test_autostart_command_format_and_working_set_trim() {
        let cmd = build_autostart_tray_command(std::path::Path::new(
            r"C:\Users\ryu\AppData\Local\SuperPDF\SuperPDF.exe",
        ));
        assert_eq!(
            cmd,
            r#""C:\Users\ryu\AppData\Local\SuperPDF\SuperPDF.exe" --tray"#
        );

        #[cfg(target_os = "windows")]
        {
            let before = current_process_tree_working_set_bytes();
            assert!(before > 0);
            let (trimmed, b, a) = trim_process_tree_working_set();
            assert!(trimmed >= 1, "should trim at least the current process");
            assert!(b > 0 && a > 0);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_move_file_to_recycle_bin_deletes_temp_file() {
        let tmp = std::env::temp_dir().join(format!(
            "superpdf_recycle_test_{}.tmp",
            std::process::id()
        ));
        std::fs::write(&tmp, b"superpdf recycle bin test").unwrap();
        assert!(tmp.exists());
        move_file_to_recycle_bin(&tmp).expect("SHFileOperationW recycle bin delete should succeed");
        assert!(!tmp.exists(), "file should be moved to Recycle Bin");
    }

    #[test]
    fn test_new_window_modifier_matching_and_persistence() {
        // Complete truth table across all 3 selectable modifiers
        assert!(!NewWindowModifier::Shift.matches(false, false));
        assert!(NewWindowModifier::Shift.matches(true, false));
        assert!(!NewWindowModifier::Shift.matches(false, true));
        assert!(!NewWindowModifier::Shift.matches(true, true));

        assert!(!NewWindowModifier::Ctrl.matches(false, false));
        assert!(!NewWindowModifier::Ctrl.matches(true, false));
        assert!(NewWindowModifier::Ctrl.matches(false, true));
        assert!(!NewWindowModifier::Ctrl.matches(true, true));

        assert!(!NewWindowModifier::ShiftCtrl.matches(false, false));
        assert!(!NewWindowModifier::ShiftCtrl.matches(true, false));
        assert!(!NewWindowModifier::ShiftCtrl.matches(false, true));
        assert!(NewWindowModifier::ShiftCtrl.matches(true, true));

        let dir = std::env::temp_dir().join(format!(
            "superpdf_mod_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        // Defaults to Shift when config file does not exist yet
        assert_eq!(load_new_window_modifier(&dir), NewWindowModifier::Shift);

        for m in [
            NewWindowModifier::Ctrl,
            NewWindowModifier::ShiftCtrl,
            NewWindowModifier::Shift,
        ] {
            save_new_window_modifier(&dir, m).unwrap();
            assert_eq!(load_new_window_modifier(&dir), m);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_single_instance_payload_new_and_legacy_formats() {
        let dir = std::env::temp_dir().join(format!(
            "superpdf_ipc_payload_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("sample.pdf");
        std::fs::write(&f, b"%PDF-1.4").unwrap();
        let f_str = f.to_string_lossy().to_string();

        // New structured payload with newWindow=true
        let payload = serde_json::to_vec(&SingleInstanceMessage {
            paths: vec![f_str.clone()],
            new_window: true,
        })
        .unwrap();
        let (paths, nw) = parse_single_instance_payload(&payload).unwrap();
        assert_eq!(paths, vec![f.clone()]);
        assert!(nw);

        // New structured payload with empty paths + newWindow=true (e.g. Shift+Taskbar click)
        let empty_nw = serde_json::to_vec(&SingleInstanceMessage {
            paths: vec![],
            new_window: true,
        })
        .unwrap();
        let (paths, nw) = parse_single_instance_payload(&empty_nw).unwrap();
        assert!(paths.is_empty());
        assert!(nw);

        // Legacy plain Vec<String> array must still decode with new_window=false
        let legacy = serde_json::to_vec(&vec![f_str]).unwrap();
        let (paths, nw) = parse_single_instance_payload(&legacy).unwrap();
        assert_eq!(paths, vec![f.clone()]);
        assert!(!nw);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cascaded_and_drop_window_bounds() {
        let anchor = SavedWindowState {
            x: 100,
            y: 100,
            width: 1200,
            height: 800,
            maximized: true,
        };
        let cascaded = compute_cascaded_window_bounds(Some(anchor), 1280, 840);
        assert!(cascaded.is_valid());
        assert!(!cascaded.maximized);
        assert!(cascaded.width >= 480 && cascaded.height >= 360);

        let dropped = compute_drop_window_bounds(500, 300, 1200, 800);
        assert!(dropped.is_valid());
        assert!(!dropped.maximized);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_live_named_pipe_new_window_handoff_roundtrip_and_latency() {
        const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
        const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
        const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
        const PIPE_WAIT: u32 = 0x0000_0000;
        const GENERIC_READ: u32 = 0x8000_0000;
        const GENERIC_WRITE: u32 = 0x4000_0000;
        const OPEN_EXISTING: u32 = 3;
        const INVALID_HANDLE_VALUE: isize = -1;
        const ERROR_PIPE_CONNECTED: u32 = 535;

        #[link(name = "kernel32")]
        extern "system" {
            fn CreateNamedPipeW(
                lp_name: *const u16,
                dw_open_mode: u32,
                dw_pipe_mode: u32,
                n_max_instances: u32,
                n_out_buffer_size: u32,
                n_in_buffer_size: u32,
                n_default_time_out: u32,
                lp_security_attributes: *mut core::ffi::c_void,
            ) -> isize;
            fn ConnectNamedPipe(h: isize, ov: *mut core::ffi::c_void) -> i32;
            fn DisconnectNamedPipe(h: isize) -> i32;
            fn CreateFileW(
                lp_file_name: *const u16,
                dw_desired_access: u32,
                dw_share_mode: u32,
                lp_security_attributes: *mut core::ffi::c_void,
                dw_creation_disposition: u32,
                dw_flags_and_attributes: u32,
                h_template_file: isize,
            ) -> isize;
            fn ReadFile(h: isize, buf: *mut u8, n: u32, read: *mut u32, ov: *mut core::ffi::c_void) -> i32;
            fn WriteFile(h: isize, buf: *const u8, n: u32, written: *mut u32, ov: *mut core::ffi::c_void) -> i32;
            fn FlushFileBuffers(h: isize) -> i32;
            fn CloseHandle(h: isize) -> i32;
            fn GetLastError() -> u32;
        }

        let dir = std::env::temp_dir().join(format!("superpdf_pipe_rt_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let sample = dir.join("shift_open.pdf");
        std::fs::write(&sample, b"%PDF-1.4").unwrap();

        let pipe_name = format!(r"\\.\pipe\SuperPDF_TestPipe_{}", std::process::id());
        let pipe_w = to_wide(&pipe_name);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (recv_tx, recv_rx) = std::sync::mpsc::channel();

        let server = std::thread::spawn({
            let pipe_w = pipe_w.clone();
            move || {
                let pipe = unsafe {
                    CreateNamedPipeW(
                        pipe_w.as_ptr(),
                        PIPE_ACCESS_DUPLEX,
                        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                        4,
                        65536,
                        65536,
                        0,
                        std::ptr::null_mut(),
                    )
                };
                assert_ne!(pipe, INVALID_HANDLE_VALUE);
                ready_tx.send(()).unwrap();
                let connected = unsafe {
                    ConnectNamedPipe(pipe, std::ptr::null_mut()) != 0
                        || GetLastError() == ERROR_PIPE_CONNECTED
                };
                assert!(connected);
                let mut len_buf = [0u8; 4];
                let mut n = 0u32;
                assert_ne!(unsafe { ReadFile(pipe, len_buf.as_mut_ptr(), 4, &mut n, std::ptr::null_mut()) }, 0);
                let msg_len = u32::from_le_bytes(len_buf) as usize;
                let mut body = vec![0u8; msg_len];
                assert_ne!(unsafe { ReadFile(pipe, body.as_mut_ptr(), msg_len as u32, &mut n, std::ptr::null_mut()) }, 0);
                let ack = b"OK";
                let mut written = 0u32;
                unsafe {
                    WriteFile(pipe, ack.as_ptr(), 2, &mut written, std::ptr::null_mut());
                    FlushFileBuffers(pipe);
                    DisconnectNamedPipe(pipe);
                    CloseHandle(pipe);
                }
                recv_tx.send(parse_single_instance_payload(&body)).unwrap();
            }
        });

        ready_rx.recv().unwrap();
        let start = std::time::Instant::now();
        let client = unsafe {
            CreateFileW(
                pipe_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                0,
                0,
            )
        };
        assert_ne!(client, INVALID_HANDLE_VALUE);
        let payload = serde_json::to_vec(&SingleInstanceMessage {
            paths: vec![sample.to_string_lossy().to_string()],
            new_window: true,
        })
        .unwrap();
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(&payload);
        let mut written = 0u32;
        assert_ne!(unsafe { WriteFile(client, frame.as_ptr(), frame.len() as u32, &mut written, std::ptr::null_mut()) }, 0);
        let mut ack = [0u8; 2];
        let mut read = 0u32;
        assert_ne!(unsafe { ReadFile(client, ack.as_mut_ptr(), 2, &mut read, std::ptr::null_mut()) }, 0);
        unsafe { CloseHandle(client) };
        let rtt_ms = start.elapsed().as_millis();

        assert_eq!(&ack, b"OK");
        let parsed = recv_rx.recv().unwrap().unwrap();
        assert_eq!(parsed.0, vec![sample]);
        assert!(parsed.1, "new_window flag must survive Named Pipe roundtrip");
        assert!(rtt_ms < 50, "Named Pipe handoff should complete in <50ms, took {rtt_ms}ms");

        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
