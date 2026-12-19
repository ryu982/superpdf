use std::path::PathBuf;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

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
pub fn is_default_viewer_registered() -> bool {
    std::process::Command::new("reg.exe")
        .args(["query", r"HKCU\Software\RegisteredApplications", "/v", "SuperPDF"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(not(target_os = "windows"))]
pub fn is_default_viewer_registered() -> bool {
    false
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
