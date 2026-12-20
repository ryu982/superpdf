use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const GITHUB_REPO_OWNER: &str = "ryu982";
pub const GITHUB_REPO_NAME: &str = "superpdf";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

static APPLIER_LAUNCHED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedUpdate {
    pub version: String,
    pub asset_name: String,
    pub asset_path: PathBuf,
    pub install_kind: String,
    pub silent_capable: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub tag_name: String,
    pub release_name: String,
    pub release_notes: String,
    pub release_url: String,
    pub published_at: String,
    pub update_available: bool,
    /// `"installer"` when installed via NSIS/MSI, `"portable"` for standalone SuperPDF.exe
    pub install_kind: String,
    pub silent_capable: bool,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub asset_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: u8,
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

pub fn normalize_version(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('v')
        .trim_start_matches('V')
        .split(['-', '+'])
        .next()
        .unwrap_or("0.0.0")
        .trim()
        .to_string()
}

pub fn parse_semver_tuple(raw: &str) -> (u64, u64, u64) {
    let clean = normalize_version(raw);
    let mut parts = clean.split('.').map(|s| s.parse::<u64>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    (major, minor, patch)
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    parse_semver_tuple(latest) > parse_semver_tuple(current)
}

/// Detects whether the currently running executable is an installed package (NSIS / MSI)
/// or a standalone portable `SuperPDF.exe`.
pub fn detect_install_kind() -> &'static str {
    let Ok(exe) = std::env::current_exe() else {
        return "portable";
    };
    if let Some(dir) = exe.parent() {
        if dir.join("uninstall.exe").exists() {
            return "installer";
        }
        let lower = dir.to_string_lossy().to_ascii_lowercase();
        if lower.contains(r"\program files\")
            || lower.contains(r"\program files (x86)\")
            || lower.contains(r"\appdata\local\superpdf")
            || lower.contains(r"\appdata\local\programs\superpdf")
        {
            return "installer";
        }
    }
    "portable"
}

/// Returns true when the current executable directory is user-writable without UAC elevation
/// (true for portable `SuperPDF.exe` and per-user NSIS `%LOCALAPPDATA%\SuperPDF` installs).
pub fn is_current_install_writable() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let probe = dir.join(format!(".superpdf_probe_{}.tmp", std::process::id()));
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn is_allowed_github_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    host == "api.github.com"
        || host == "github.com"
        || host == "objects.githubusercontent.com"
        || host == "release-assets.githubusercontent.com"
        || host.ends_with(".githubusercontent.com")
}

fn select_best_asset<'a>(assets: &'a [GhAsset], install_kind: &str) -> Option<&'a GhAsset> {
    let find_setup = || {
        assets.iter().find(|a| {
            let n = a.name.to_ascii_lowercase();
            n.ends_with("-setup.exe") || n.contains("setup") && n.ends_with(".exe")
        })
    };
    let find_msi = || {
        assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".msi"))
    };
    let find_portable = || {
        assets.iter().find(|a| {
            let n = a.name.to_ascii_lowercase();
            n == "superpdf.exe" || (n.ends_with(".exe") && !n.contains("setup"))
        })
    };

    if install_kind == "installer" {
        find_setup().or_else(find_msi).or_else(find_portable)
    } else {
        find_portable().or_else(find_setup).or_else(find_msi)
    }
}

pub fn check_github_update_for_version(current_ver: &str) -> Result<UpdateInfo, String> {
    let api_url = format!(
        "https://api.github.com/repos/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}/releases/latest"
    );
    let body = http_get_bytes(&api_url, true)?;
    let release: GhRelease = serde_json::from_slice(&body)
        .map_err(|e| format!("GitHub 릴리스 정보 해석 실패: {e}"))?;

    if release.draft || release.prerelease {
        return Ok(UpdateInfo {
            current_version: normalize_version(current_ver),
            latest_version: normalize_version(current_ver),
            tag_name: format!("v{}", normalize_version(current_ver)),
            release_name: String::new(),
            release_notes: String::new(),
            release_url: format!("https://github.com/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}/releases"),
            published_at: String::new(),
            update_available: false,
            install_kind: detect_install_kind().to_string(),
            silent_capable: is_current_install_writable(),
            asset_name: None,
            asset_url: None,
            asset_size_bytes: 0,
        });
    }

    let latest_version = normalize_version(&release.tag_name);
    let current_norm = normalize_version(current_ver);
    let update_available = is_newer_version(&current_norm, &latest_version);
    let install_kind = detect_install_kind().to_string();
    let chosen = select_best_asset(&release.assets, &install_kind);

    Ok(UpdateInfo {
        current_version: current_norm,
        latest_version,
        tag_name: release.tag_name,
        release_name: release.name.unwrap_or_default(),
        release_notes: release.body.unwrap_or_default(),
        release_url: if release.html_url.is_empty() {
            format!("https://github.com/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}/releases")
        } else {
            release.html_url
        },
        published_at: release.published_at.unwrap_or_default(),
        update_available,
        install_kind,
        silent_capable: is_current_install_writable(),
        asset_name: chosen.map(|a| a.name.clone()),
        asset_url: chosen.map(|a| a.browser_download_url.clone()),
        asset_size_bytes: chosen.map(|a| a.size).unwrap_or(0),
    })
}

pub fn check_github_update() -> Result<UpdateInfo, String> {
    check_github_update_for_version(CURRENT_VERSION)
}

pub fn validate_binary_file(path: &Path, asset_name: &str) -> Result<(), String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("다운로드된 파일 확인 실패: {e}"))?;
    if meta.len() < 100_000 {
        return Err("다운로드된 업데이트 파일이 손상되었거나 불완전합니다.".into());
    }

    let mut header = [0u8; 8];
    {
        use std::io::Read;
        let mut f = std::fs::File::open(path)
            .map_err(|e| format!("다운로드된 파일 열기 실패: {e}"))?;
        f.read_exact(&mut header)
            .map_err(|e| format!("다운로드된 파일 헤더 검사 실패: {e}"))?;
    }

    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".exe") && &header[..2] != b"MZ" {
        return Err("다운로드된 실행 파일 형식이 올바르지 않습니다 (PE 헤더 불일치).".into());
    }
    if lower.ends_with(".msi") && header != [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1] {
        return Err("다운로드된 MSI 패키지 형식이 올바르지 않습니다.".into());
    }
    Ok(())
}

pub fn download_release_asset<F>(
    asset_url: &str,
    asset_name: &str,
    mut on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u64, u64),
{
    if !is_allowed_github_url(asset_url) {
        return Err("허용되지 않은 업데이트 다운로드 주소입니다.".into());
    }
    let safe_name: String = asset_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if safe_name.is_empty() {
        return Err("올바르지 않은 배포 파일명입니다.".into());
    }

    let update_dir = std::env::temp_dir().join("SuperPDF_Update");
    std::fs::create_dir_all(&update_dir)
        .map_err(|e| format!("임시 업데이트 폴더 생성 실패: {e}"))?;
    let target_path = update_dir.join(&safe_name);
    let tmp_path = update_dir.join(format!("{safe_name}.part"));

    http_download_to_file(asset_url, &tmp_path, &mut on_progress)?;

    if let Err(err) = validate_binary_file(&tmp_path, &safe_name) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if target_path.exists() {
        let _ = std::fs::remove_file(&target_path);
    }
    std::fs::rename(&tmp_path, &target_path)
        .map_err(|e| format!("업데이트 파일 이동 실패: {e}"))?;
    Ok(target_path)
}

/// Silently downloads (or reuses cached) update asset into `%TEMP%\SuperPDF_Update\staged\`
/// and verifies binary integrity so it can be applied instantaneously on app exit or restart.
pub fn stage_release_asset<F>(
    version: &str,
    asset_url: &str,
    asset_name: &str,
    expected_size: u64,
    install_kind: &str,
    mut on_progress: F,
) -> Result<StagedUpdate, String>
where
    F: FnMut(u64, u64),
{
    if !is_allowed_github_url(asset_url) {
        return Err("허용되지 않은 업데이트 다운로드 주소입니다.".into());
    }
    let safe_ver = normalize_version(version);
    let safe_name: String = asset_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if safe_name.is_empty() {
        return Err("올바르지 않은 배포 파일명입니다.".into());
    }

    let staged_dir = std::env::temp_dir().join("SuperPDF_Update").join("staged");
    std::fs::create_dir_all(&staged_dir)
        .map_err(|e| format!("임시 스테이징 폴더 생성 실패: {e}"))?;
    let staged_path = staged_dir.join(format!("{safe_ver}_{safe_name}"));

    // Reuse already-staged binary if present and valid
    let cache_valid = if staged_path.exists() {
        let size_ok = expected_size == 0
            || std::fs::metadata(&staged_path)
                .map(|m| m.len() == expected_size)
                .unwrap_or(false);
        size_ok && validate_binary_file(&staged_path, &safe_name).is_ok()
    } else {
        false
    };

    if cache_valid {
        let sz = std::fs::metadata(&staged_path).map(|m| m.len()).unwrap_or(expected_size);
        on_progress(sz, sz);
    } else {
        let tmp_path = staged_dir.join(format!("{safe_ver}_{safe_name}.part"));
        http_download_to_file(asset_url, &tmp_path, &mut on_progress)?;
        if let Err(err) = validate_binary_file(&tmp_path, &safe_name) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        if staged_path.exists() {
            let _ = std::fs::remove_file(&staged_path);
        }
        std::fs::rename(&tmp_path, &staged_path)
            .map_err(|e| format!("스테이징 파일 이동 실패: {e}"))?;
    }

    Ok(StagedUpdate {
        version: safe_ver,
        asset_name: safe_name,
        asset_path: staged_path,
        install_kind: install_kind.to_string(),
        silent_capable: is_current_install_writable(),
    })
}

#[cfg(target_os = "windows")]
fn ps_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

#[cfg(target_os = "windows")]
fn write_utf8_bom_file(path: &Path, content: &str) -> Result<(), String> {
    let mut bytes = Vec::with_capacity(3 + content.len());
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(content.as_bytes());
    std::fs::write(path, bytes).map_err(|e| format!("업데이트 스크립트 저장 실패: {e}"))
}

/// Spawns a detached Windows PowerShell updater script that waits for the current SuperPDF
/// process to exit, then applies the update:
/// - `silent = true`: zero UI/wizard (`SuperPDF.exe` in-place atomic swap, NSIS `/S`, or MSI `/qn`)
///   whenever the current install directory is user-writable.
/// - `relaunch = true`: automatically relaunches SuperPDF after patching;
///   `relaunch = false`: silently patches in the background after normal exit without reopening.
#[cfg(target_os = "windows")]
pub fn launch_update_applier(
    downloaded_path: &Path,
    install_kind: &str,
    silent: bool,
    relaunch: bool,
) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    if APPLIER_LAUNCHED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }

    let current_pid = std::process::id();
    let current_exe =
        std::env::current_exe().map_err(|e| format!("현재 실행 경로 확인 실패: {e}"))?;
    let update_dir = std::env::temp_dir().join("SuperPDF_Update");
    std::fs::create_dir_all(&update_dir)
        .map_err(|e| format!("임시 업데이트 폴더 생성 실패: {e}"))?;
    let script_path = update_dir.join("apply_superpdf_update.ps1");

    let dl_str = downloaded_path.to_string_lossy().to_string();
    let exe_str = current_exe.to_string_lossy().to_string();
    let lower_dl = dl_str.to_ascii_lowercase();
    let can_silent = silent && is_current_install_writable();
    let relaunch_line = if relaunch {
        "if (Test-Path $targetExe) { Start-Process -FilePath $targetExe }"
    } else {
        "# Silent exit patch: do not reopen after user closed the app"
    };

    let script = if install_kind == "portable"
        && lower_dl.ends_with(".exe")
        && !lower_dl.contains("setup")
    {
        format!(
            r#"$ErrorActionPreference = 'Stop'
$oldPid = {current_pid}
$targetExe = {target_q}
$newExe = {new_q}
$bakExe = "$targetExe.old"

for ($i = 0; $i -lt 80; $i++) {{
    if (-not (Get-Process -Id $oldPid -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}

$copied = $false
for ($try = 0; $try -lt 25; $try++) {{
    try {{
        if (Test-Path $bakExe) {{ Remove-Item -Force $bakExe -ErrorAction SilentlyContinue }}
        Move-Item -Path $targetExe -Destination $bakExe -Force
        Copy-Item -Path $newExe -Destination $targetExe -Force
        $copied = $true
        break
    }} catch {{
        if ((Test-Path $bakExe) -and -not (Test-Path $targetExe)) {{
            Move-Item -Path $bakExe -Destination $targetExe -Force -ErrorAction SilentlyContinue
        }}
        Start-Sleep -Milliseconds 300
    }}
}}

if ($copied) {{
    Remove-Item -Force $bakExe -ErrorAction SilentlyContinue
    Remove-Item -Force $newExe -ErrorAction SilentlyContinue
    {relaunch_line}
}}
"#,
            current_pid = current_pid,
            target_q = ps_single_quote(&exe_str),
            new_q = ps_single_quote(&dl_str),
            relaunch_line = relaunch_line,
        )
    } else if lower_dl.ends_with(".msi") {
        if can_silent {
            format!(
                r#"$oldPid = {current_pid}
$msiPath = {msi_q}
$targetExe = {target_q}
for ($i = 0; $i -lt 80; $i++) {{
    if (-not (Get-Process -Id $oldPid -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}
Start-Process -FilePath 'msiexec.exe' -ArgumentList @('/i', $msiPath, '/qn', '/norestart') -Wait
Remove-Item -Force $msiPath -ErrorAction SilentlyContinue
{relaunch_line}
"#,
                current_pid = current_pid,
                msi_q = ps_single_quote(&dl_str),
                target_q = ps_single_quote(&exe_str),
                relaunch_line = relaunch_line,
            )
        } else {
            format!(
                r#"$oldPid = {current_pid}
$msiPath = {msi_q}
for ($i = 0; $i -lt 80; $i++) {{
    if (-not (Get-Process -Id $oldPid -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}
Start-Process -FilePath 'msiexec.exe' -ArgumentList @('/i', $msiPath)
"#,
                current_pid = current_pid,
                msi_q = ps_single_quote(&dl_str),
            )
        }
    } else if can_silent {
        // NSIS silent upgrade (/S): zero wizard UI, upgrades in-place in ~2 seconds!
        format!(
            r#"$oldPid = {current_pid}
$setupPath = {setup_q}
$targetExe = {target_q}
for ($i = 0; $i -lt 80; $i++) {{
    if (-not (Get-Process -Id $oldPid -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}
Start-Process -FilePath $setupPath -ArgumentList @('/S') -Wait
Remove-Item -Force $setupPath -ErrorAction SilentlyContinue
{relaunch_line}
"#,
            current_pid = current_pid,
            setup_q = ps_single_quote(&dl_str),
            target_q = ps_single_quote(&exe_str),
            relaunch_line = relaunch_line,
        )
    } else {
        format!(
            r#"$oldPid = {current_pid}
$setupPath = {setup_q}
for ($i = 0; $i -lt 80; $i++) {{
    if (-not (Get-Process -Id $oldPid -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}
Start-Process -FilePath $setupPath
"#,
            current_pid = current_pid,
            setup_q = ps_single_quote(&dl_str),
        )
    };

    if let Err(err) = write_utf8_bom_file(&script_path, &script) {
        APPLIER_LAUNCHED.store(false, Ordering::SeqCst);
        return Err(err);
    }

    if let Err(e) = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script_path.to_string_lossy(),
        ])
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn()
    {
        APPLIER_LAUNCHED.store(false, Ordering::SeqCst);
        return Err(format!("업데이트 적용 프로세스 실행 실패: {e}"));
    }

    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn launch_update_applier(
    _downloaded_path: &Path,
    _install_kind: &str,
    _silent: bool,
    _relaunch: bool,
) -> Result<(), String> {
    Err("자동 업데이트 적용은 Windows 환경에서만 지원됩니다.".into())
}

#[cfg(target_os = "windows")]
pub fn open_github_url(url: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let prefix = format!("https://github.com/{GITHUB_REPO_OWNER}/{GITHUB_REPO_NAME}");
    if !url.starts_with(&prefix) {
        return Err("허용되지 않은 URL입니다.".into());
    }
    std::process::Command::new("cmd.exe")
        .args(["/C", "start", "", url])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("브라우저 열기 실패: {e}"))?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn open_github_url(_url: &str) -> Result<(), String> {
    Ok(())
}

// =========================================================================
// Native Windows WinHTTP HTTPS Client (Zero External Crates, System Proxy & TLS)
// =========================================================================

#[cfg(target_os = "windows")]
mod winhttp {
    use std::ffi::c_void;
    use std::io::Write;
    use std::path::Path;

    const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
    const WINHTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;
    const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 5;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
    const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
    const WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS: u32 = 2;

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpOpen(
            psz_agent_w: *const u16,
            dw_access_type: u32,
            psz_proxy_w: *const u16,
            psz_proxy_bypass_w: *const u16,
            dw_flags: u32,
        ) -> *mut c_void;

        fn WinHttpSetTimeouts(
            h_internet: *mut c_void,
            n_resolve_timeout: i32,
            n_connect_timeout: i32,
            n_send_timeout: i32,
            n_receive_timeout: i32,
        ) -> i32;

        fn WinHttpSetOption(
            h_internet: *mut c_void,
            dw_option: u32,
            lp_buffer: *const c_void,
            dw_buffer_length: u32,
        ) -> i32;

        fn WinHttpConnect(
            h_session: *mut c_void,
            pswz_server_name: *const u16,
            n_server_port: u16,
            dw_reserved: u32,
        ) -> *mut c_void;

        fn WinHttpOpenRequest(
            h_connect: *mut c_void,
            pwsz_verb: *const u16,
            pwsz_object_name: *const u16,
            pwsz_version: *const u16,
            pwsz_referrer: *const u16,
            ppwsz_accept_types: *const *const u16,
            dw_flags: u32,
        ) -> *mut c_void;

        fn WinHttpAddRequestHeaders(
            h_request: *mut c_void,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            dw_modifiers: u32,
        ) -> i32;

        fn WinHttpSendRequest(
            h_request: *mut c_void,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            lp_optional: *const c_void,
            dw_optional_length: u32,
            dw_total_length: u32,
            dw_context: usize,
        ) -> i32;

        fn WinHttpReceiveResponse(h_request: *mut c_void, lp_reserved: *mut c_void) -> i32;

        fn WinHttpQueryHeaders(
            h_request: *mut c_void,
            dw_info_level: u32,
            pwsz_name: *const u16,
            lp_buffer: *mut c_void,
            lpdw_buffer_length: *mut u32,
            lpdw_index: *mut u32,
        ) -> i32;

        fn WinHttpQueryDataAvailable(
            h_request: *mut c_void,
            lpdw_number_of_bytes_available: *mut u32,
        ) -> i32;

        fn WinHttpReadData(
            h_request: *mut c_void,
            lp_buffer: *mut c_void,
            dw_number_of_bytes_to_read: u32,
            lpdw_number_of_bytes_read: *mut u32,
        ) -> i32;

        fn WinHttpCloseHandle(h_internet: *mut c_void) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> u32;
    }

    struct Handle(*mut c_void);

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn parse_https_url(url: &str) -> Result<(String, u16, String), String> {
        let rest = url
            .strip_prefix("https://")
            .ok_or_else(|| "HTTPS 주소만 지원됩니다.".to_string())?;
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].to_string()),
            None => (rest, "/".to_string()),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (
                h.to_string(),
                p.parse::<u16>()
                    .map_err(|_| "올바르지 않은 포트 번호입니다.".to_string())?,
            ),
            None => (authority.to_string(), 443),
        };
        if host.is_empty() {
            return Err("호스트 이름이 비어 있습니다.".into());
        }
        Ok((host, port, path))
    }

    fn open_request(
        url: &str,
        github_api_headers: bool,
    ) -> Result<(Handle, Handle, Handle, u64), String> {
        let (host, port, path) = parse_https_url(url)?;
        let ua = to_wide(&format!("SuperPDF/{}", super::CURRENT_VERSION));

        let session_ptr = unsafe {
            let h = WinHttpOpen(
                ua.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            );
            if !h.is_null() {
                h
            } else {
                WinHttpOpen(
                    ua.as_ptr(),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                )
            }
        };
        if session_ptr.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!("WinHTTP 세션 초기화 실패 (code {err})"));
        }
        let session = Handle(session_ptr);

        unsafe {
            WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 60_000);
            let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
            WinHttpSetOption(
                session.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                &policy as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }

        let host_w = to_wide(&host);
        let connect_ptr = unsafe { WinHttpConnect(session.0, host_w.as_ptr(), port, 0) };
        if connect_ptr.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!("서버 연결 실패 ({host}, code {err})"));
        }
        let connect = Handle(connect_ptr);

        let verb_w = to_wide("GET");
        let path_w = to_wide(&path);
        let req_ptr = unsafe {
            WinHttpOpenRequest(
                connect.0,
                verb_w.as_ptr(),
                path_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        };
        if req_ptr.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!("HTTP 요청 생성 실패 (code {err})"));
        }
        let request = Handle(req_ptr);

        if github_api_headers {
            let hdrs = to_wide(
                "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n",
            );
            unsafe {
                WinHttpAddRequestHeaders(
                    request.0,
                    hdrs.as_ptr(),
                    u32::MAX,
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                );
            }
        }

        let sent = unsafe {
            WinHttpSendRequest(
                request.0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                0,
                0,
            )
        };
        if sent == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("네트워크 요청 전송 실패 (code {err})"));
        }

        let recv = unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) };
        if recv == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("서버 응답 수신 실패 (code {err})"));
        }

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let ok_status = unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut status_code as *mut u32 as *mut c_void,
                &mut status_len,
                std::ptr::null_mut(),
            )
        };
        if ok_status == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("HTTP 상태 코드 조회 실패 (code {err})"));
        }
        if status_code < 200 || status_code >= 300 {
            return Err(format!("GitHub 응답 오류 (HTTP {status_code})"));
        }

        // Content-Length (optional; parse as UTF-16 string so >4GB or missing header never fails)
        let mut total_bytes: u64 = 0;
        let mut cl_buf = [0u16; 32];
        let mut cl_len = (cl_buf.len() * 2) as u32;
        let ok_cl = unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_CONTENT_LENGTH,
                std::ptr::null(),
                cl_buf.as_mut_ptr() as *mut c_void,
                &mut cl_len,
                std::ptr::null_mut(),
            )
        };
        if ok_cl != 0 && cl_len > 0 {
            let u16_count = (cl_len as usize) / 2;
            let cl_str = String::from_utf16_lossy(&cl_buf[..u16_count]);
            total_bytes = cl_str.trim().parse::<u64>().unwrap_or(0);
        }

        Ok((session, connect, request, total_bytes))
    }

    pub fn get_bytes(url: &str, github_api_headers: bool) -> Result<Vec<u8>, String> {
        let (_session, _connect, request, total) = open_request(url, github_api_headers)?;
        let mut out = Vec::with_capacity((total as usize).min(4 * 1024 * 1024));
        let mut buf = vec![0u8; 32 * 1024];

        loop {
            let mut avail: u32 = 0;
            let ok = unsafe { WinHttpQueryDataAvailable(request.0, &mut avail) };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                return Err(format!("응답 데이터 확인 실패 (code {err})"));
            }
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(buf.len()) as u32;
            let mut read: u32 = 0;
            let ok_read = unsafe {
                WinHttpReadData(
                    request.0,
                    buf.as_mut_ptr() as *mut c_void,
                    to_read,
                    &mut read,
                )
            };
            if ok_read == 0 {
                let err = unsafe { GetLastError() };
                return Err(format!("응답 데이터 읽기 실패 (code {err})"));
            }
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
        }
        Ok(out)
    }

    pub fn download_to_file<F>(url: &str, dest: &Path, on_progress: &mut F) -> Result<(), String>
    where
        F: FnMut(u64, u64),
    {
        let (_session, _connect, request, total) = open_request(url, false)?;
        let mut file =
            std::fs::File::create(dest).map_err(|e| format!("임시 파일 생성 실패: {e}"))?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut downloaded: u64 = 0;
        on_progress(0, total);

        loop {
            let mut avail: u32 = 0;
            let ok = unsafe { WinHttpQueryDataAvailable(request.0, &mut avail) };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                return Err(format!("다운로드 데이터 확인 실패 (code {err})"));
            }
            if avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(buf.len()) as u32;
            let mut read: u32 = 0;
            let ok_read = unsafe {
                WinHttpReadData(
                    request.0,
                    buf.as_mut_ptr() as *mut c_void,
                    to_read,
                    &mut read,
                )
            };
            if ok_read == 0 {
                let err = unsafe { GetLastError() };
                return Err(format!("다운로드 중 네트워크 오류 (code {err})"));
            }
            if read == 0 {
                break;
            }
            file.write_all(&buf[..read as usize])
                .map_err(|e| format!("파일 쓰기 실패: {e}"))?;
            downloaded += read as u64;
            on_progress(downloaded, total);
        }

        file.flush()
            .map_err(|e| format!("파일 저장 완료 실패: {e}"))?;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn http_get_bytes(url: &str, github_api_headers: bool) -> Result<Vec<u8>, String> {
    winhttp::get_bytes(url, github_api_headers)
}

#[cfg(not(target_os = "windows"))]
fn http_get_bytes(_url: &str, _github_api_headers: bool) -> Result<Vec<u8>, String> {
    Err("Windows 환경에서만 자동 업데이트 확인이 지원됩니다.".into())
}

#[cfg(target_os = "windows")]
fn http_download_to_file<F>(url: &str, dest: &Path, on_progress: &mut F) -> Result<(), String>
where
    F: FnMut(u64, u64),
{
    winhttp::download_to_file(url, dest, on_progress)
}

#[cfg(not(target_os = "windows"))]
fn http_download_to_file<F>(_url: &str, _dest: &Path, _on_progress: &mut F) -> Result<(), String>
where
    F: FnMut(u64, u64),
{
    Err("Windows 환경에서만 자동 업데이트 다운로드가 지원됩니다.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_comparison() {
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.2.0", "0.10.0"));
        assert!(is_newer_version("0.1.0", "v1.0.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert!(!is_newer_version("1.0.0", "v0.9.9"));
    }

    #[test]
    fn test_github_url_allowlist() {
        assert!(is_allowed_github_url(
            "https://api.github.com/repos/ryu982/superpdf/releases/latest"
        ));
        assert!(is_allowed_github_url(
            "https://github.com/ryu982/superpdf/releases/download/v0.1.0/SuperPDF.exe"
        ));
        assert!(is_allowed_github_url(
            "https://objects.githubusercontent.com/github-production-release-asset/123"
        ));
        assert!(!is_allowed_github_url("http://github.com/ryu982/superpdf"));
        assert!(!is_allowed_github_url("https://evil.example.com/SuperPDF.exe"));
    }

    #[test]
    fn test_live_github_release_check() {
        let info = check_github_update_for_version("0.0.1")
            .expect("live GitHub release check against ryu982/superpdf should succeed");
        assert!(info.update_available, "0.0.1 should detect published release");
        assert!(info.asset_url.is_some(), "published release should expose Windows asset");
        assert!(info.asset_size_bytes > 1_000_000);
        let same = check_github_update_for_version(&info.latest_version).unwrap();
        assert!(!same.update_available, "matching latest version should not prompt update");
    }

    #[test]
    #[ignore]
    fn test_live_github_asset_download_and_pe_verify() {
        let info = check_github_update_for_version("0.0.1").unwrap();
        let url = info.asset_url.expect("asset url");
        let name = info.asset_name.expect("asset name");
        let mut last_bytes = 0u64;
        let path = download_release_asset(&url, &name, |dl, _tot| {
            last_bytes = dl;
        })
        .expect("redirect download + PE header check should succeed");
        assert!(path.exists());
        assert!(last_bytes > 1_000_000);
        let _ = std::fs::remove_file(path);
    }
}
