use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const GITHUB_REPO_OWNER: &str = "ryu982";
pub const GITHUB_REPO_NAME: &str = "superpdf";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const UPDATE_APPLY_MUTEX_NAME: &str = "Local\\SuperPDF_UpdateApply_Mutex";
const STARTUP_APPLY_COOLDOWN_SECS: u64 = 120;
const MAX_STARTUP_APPLY_ATTEMPTS: u32 = 2;

static APPLIER_LAUNCHED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingUpdateManifest {
    version: String,
    asset_name: String,
    asset_path: String,
    install_kind: String,
    target_exe: String,
    silent_capable: bool,
    #[serde(default)]
    attempt_count: u32,
    #[serde(default)]
    last_attempt_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelaunchArgsFile {
    args: Vec<String>,
}

fn update_root_dir() -> PathBuf {
    std::env::temp_dir().join("SuperPDF_Update")
}

fn staged_dir() -> PathBuf {
    update_root_dir().join("staged")
}

fn pending_manifest_path() -> PathBuf {
    staged_dir().join("pending.json")
}

fn relaunch_args_path() -> PathBuf {
    update_root_dir().join("relaunch_args.json")
}

fn updater_log_path() -> PathBuf {
    update_root_dir().join("updater.log")
}

fn append_updater_log(msg: &str) {
    use std::io::Write;
    let path = updater_log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 32 * 1024 {
            let _ = std::fs::remove_file(&path);
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "[{}][pid={}][v{}] {}", now_epoch_secs(), std::process::id(), CURRENT_VERSION, msg);
    }
}

fn now_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn normalize_win_path(p: &str) -> String {
    let trimmed = p.trim();
    let stripped = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix("//?/"))
        .unwrap_or(trimmed);
    stripped.replace('/', "\\").to_ascii_lowercase()
}

fn same_windows_path(a: &str, b: &str) -> bool {
    !a.trim().is_empty() && normalize_win_path(a) == normalize_win_path(b)
}

fn save_pending_manifest(path: &Path, manifest: &PendingUpdateManifest) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(json) = serde_json::to_vec_pretty(manifest) else {
        return;
    };
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, &json).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::write(path, &json);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn load_pending_manifest(path: &Path) -> Option<PendingUpdateManifest> {
    let raw = std::fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

pub fn save_relaunch_args(cli_files: &[PathBuf]) {
    write_relaunch_args_to(&relaunch_args_path(), cli_files);
}

fn write_relaunch_args_to(path: &Path, cli_files: &[PathBuf]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = RelaunchArgsFile {
        args: cli_files
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect(),
    };
    if let Ok(json) = serde_json::to_vec(&payload) {
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        if std::fs::write(&tmp, &json).is_ok() {
            if std::fs::rename(&tmp, path).is_err() {
                let _ = std::fs::write(path, &json);
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

fn cleanup_obsolete_staged_files(keep_asset: Option<&Path>) {
    let dir = staged_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let keep_norm = keep_asset.map(|p| normalize_win_path(&p.to_string_lossy()));
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if p.file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.eq_ignore_ascii_case("pending.json"))
            .unwrap_or(false)
        {
            continue;
        }
        let norm = normalize_win_path(&p.to_string_lossy());
        if keep_norm.as_deref() != Some(norm.as_str()) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

pub fn cleanup_obsolete_updater_artifacts_delayed() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(2000));
        cleanup_obsolete_updater_artifacts();
    });
}

fn cleanup_obsolete_updater_artifacts() {
    if is_update_applier_running() {
        return;
    }
    let dir = update_root_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let my_exe_norm = std::env::current_exe()
        .ok()
        .map(|p| normalize_win_path(&p.to_string_lossy()));
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let is_old_helper = (lower.starts_with("superpdf_updater_") && lower.ends_with(".exe"))
            || (lower.starts_with("update_job_") && lower.ends_with(".json"))
            || (lower.starts_with("apply_superpdf_update_") && lower.ends_with(".ps1"));
        if !is_old_helper {
            continue;
        }
        if my_exe_norm.as_deref() == Some(normalize_win_path(&p.to_string_lossy()).as_str()) {
            continue;
        }
        let _ = std::fs::remove_file(&p);
    }
}

#[cfg(target_os = "windows")]
fn is_update_applier_running() -> bool {
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const WAIT_ABANDONED: u32 = 0x0000_0080;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenMutexW(dw_desired_access: u32, b_inherit_handle: i32, lp_name: *const u16) -> isize;
        fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
        fn ReleaseMutex(h_mutex: isize) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    let wide: Vec<u16> = UPDATE_APPLY_MUTEX_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let h = OpenMutexW(SYNCHRONIZE, 0, wide.as_ptr());
        if h == 0 {
            return false;
        }
        let wait_res = WaitForSingleObject(h, 0);
        if wait_res == WAIT_OBJECT_0 || wait_res == WAIT_ABANDONED {
            let _ = ReleaseMutex(h);
            let _ = CloseHandle(h);
            return false;
        }
        let _ = CloseHandle(h);
        wait_res == WAIT_TIMEOUT
    }
}

#[cfg(not(target_os = "windows"))]
fn is_update_applier_running() -> bool {
    false
}

/// Loads a disk-persisted staged update targeting the current executable if it is newer and valid.
pub fn load_ready_pending_update_for_current_exe() -> Option<StagedUpdate> {
    let manifest_path = pending_manifest_path();
    let manifest = load_pending_manifest(&manifest_path)?;
    let current_exe = std::env::current_exe().ok()?;
    let current_exe_str = current_exe.to_string_lossy();
    if !same_windows_path(&manifest.target_exe, &current_exe_str) {
        return None;
    }
    if !is_newer_version(CURRENT_VERSION, &manifest.version) {
        return None;
    }
    let asset_path = PathBuf::from(&manifest.asset_path);
    if !asset_path.exists() || validate_binary_file(&asset_path, &manifest.asset_name).is_err() {
        return None;
    }
    Some(StagedUpdate {
        version: manifest.version,
        asset_name: manifest.asset_name,
        asset_path,
        install_kind: manifest.install_kind,
        silent_capable: manifest.silent_capable && is_current_install_writable(),
    })
}

/// Checks whether a native update applier is already running right now.
/// If so, persists `cli_files` into `relaunch_args.json` so the applier automatically opens
/// the new version with those files on completion, focuses the progress window, and returns `true`.
/// Must be called BEFORE single-instance Named Pipe handoff so a re-click during shutdown never
/// forwards to a dying old process!
pub fn try_handoff_to_active_applier(cli_files: &[PathBuf]) -> bool {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = cli_files;
        return false;
    }

    #[cfg(target_os = "windows")]
    {
        if is_update_applier_running() {
            append_updater_log("startup: applier active -> wrote relaunch_args, focusing progress UI");
            write_relaunch_args_to(&relaunch_args_path(), cli_files);
            let _ = crate::update_ui::bring_existing_progress_window_to_front();
            return true;
        }
        false
    }
}

/// Zero-click startup submarine patch:
/// Called right after single-instance handoff in `run()` (before WebView2/PDFium boot).
/// - If a newer verified update is already staged on disk for this executable:
///   - If an exit applier is already mid-flight, writes `relaunch_args.json` and returns `true`
///     so this old process exits immediately (no EXE lock conflict) and the running applier
///     automatically launches the freshly patched version with `cli_files`.
///   - Otherwise spawns the silent applier (`relaunch = true`) and returns `true` so this old
///     process exits immediately and restarts directly into the new version without clicking any badge!
/// - If `CURRENT_VERSION >= pending.version`, cleans up obsolete staged files and returns `false`.
pub fn try_apply_pending_update_on_startup(cli_files: &[PathBuf]) -> bool {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = cli_files;
        return false;
    }

    #[cfg(target_os = "windows")]
    {
        // Case A: An applier is ALREADY running right now (e.g., user closed app and immediately
        // re-opened it while the progress bar is installing). Request relaunch, bring the progress
        // bar to front, and exit cleanly without racing NSIS/file locks!
        if try_handoff_to_active_applier(cli_files) {
            return true;
        }

        let manifest_path = pending_manifest_path();
        let Some(mut manifest) = load_pending_manifest(&manifest_path) else {
            cleanup_obsolete_updater_artifacts();
            return false;
        };

        let Ok(current_exe) = std::env::current_exe() else {
            return false;
        };
        let current_exe_str = current_exe.to_string_lossy().to_string();
        if !same_windows_path(&manifest.target_exe, &current_exe_str) {
            return false;
        }

        // Update already applied! Clean up obsolete staged files, manifest, and helper binaries.
        if !is_newer_version(CURRENT_VERSION, &manifest.version) {
            let _ = std::fs::remove_file(&manifest_path);
            let _ = std::fs::remove_file(&manifest.asset_path);
            let _ = std::fs::remove_file(relaunch_args_path());
            cleanup_obsolete_staged_files(None);
            cleanup_obsolete_updater_artifacts();
            return false;
        }

        if !manifest.silent_capable || !is_current_install_writable() {
            return false;
        }

        let asset_path = PathBuf::from(&manifest.asset_path);
        if !asset_path.exists() || validate_binary_file(&asset_path, &manifest.asset_name).is_err() {
            let _ = std::fs::remove_file(&manifest_path);
            return false;
        }

        // Case B: Anti-loop guard (never stall boot forever if AV/policy blocks patching repeatedly)
        let now = now_epoch_secs();
        if manifest.attempt_count >= MAX_STARTUP_APPLY_ATTEMPTS
            && now.saturating_sub(manifest.last_attempt_epoch) < STARTUP_APPLY_COOLDOWN_SECS
        {
            append_updater_log("startup: skipped due to anti-loop cooldown");
            return false;
        }
        if now.saturating_sub(manifest.last_attempt_epoch) >= STARTUP_APPLY_COOLDOWN_SECS {
            manifest.attempt_count = 0;
        }
        manifest.attempt_count = manifest.attempt_count.saturating_add(1);
        manifest.last_attempt_epoch = now;
        save_pending_manifest(&manifest_path, &manifest);

        append_updater_log(&format!(
            "startup: launching native progress applier for v{} ({})",
            manifest.version, manifest.install_kind
        ));
        write_relaunch_args_to(&relaunch_args_path(), cli_files);
        match launch_update_applier(
            &asset_path,
            &manifest.install_kind,
            true,
            true,
            &manifest.version,
        ) {
            Ok(()) => true,
            Err(err) => {
                append_updater_log(&format!("startup: launch_update_applier failed: {err}"));
                let _ = std::fs::remove_file(relaunch_args_path());
                false
            }
        }
    }
}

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

    let staged_dir = staged_dir();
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

    let silent_capable = is_current_install_writable();
    if let Ok(current_exe) = std::env::current_exe() {
        let manifest = PendingUpdateManifest {
            version: safe_ver.clone(),
            asset_name: safe_name.clone(),
            asset_path: staged_path.to_string_lossy().to_string(),
            install_kind: install_kind.to_string(),
            target_exe: current_exe.to_string_lossy().to_string(),
            silent_capable,
            attempt_count: 0,
            last_attempt_epoch: 0,
        };
        save_pending_manifest(&pending_manifest_path(), &manifest);
        append_updater_log(&format!(
            "staged v{} ({}) kind={} silent_capable={} target={}",
            safe_ver,
            safe_name,
            install_kind,
            silent_capable,
            current_exe.display()
        ));
    }
    cleanup_obsolete_staged_files(Some(&staged_path));

    Ok(StagedUpdate {
        version: safe_ver,
        asset_name: safe_name,
        asset_path: staged_path,
        install_kind: install_kind.to_string(),
        silent_capable,
    })
}

// =========================================================================
// Native Rust Win32 Update Applier (Zero PowerShell, Instant Progress UI,
// Multi-Retry NSIS/MSI/Portable Engine, Real PE Version Verification)
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateJob {
    old_pid: u32,
    target_version: String,
    target_exe: String,
    asset_path: String,
    install_kind: String,
    can_silent: bool,
    relaunch: bool,
}

#[cfg(target_os = "windows")]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Reads the real Windows PE `VS_FIXEDFILEINFO` `(major, minor, patch)` version from an `.exe`.
#[cfg(target_os = "windows")]
pub fn read_exe_product_version(path: &Path) -> Option<(u64, u64, u64)> {
    use std::ffi::c_void;

    #[repr(C)]
    struct VsFixedFileInfo {
        dw_signature: u32,
        dw_struc_version: u32,
        dw_file_version_ms: u32,
        dw_file_version_ls: u32,
        dw_product_version_ms: u32,
        dw_product_version_ls: u32,
        dw_file_flags_mask: u32,
        dw_file_flags: u32,
        dw_file_os: u32,
        dw_file_type: u32,
        dw_file_subtype: u32,
        dw_file_date_ms: u32,
        dw_file_date_ls: u32,
    }

    #[link(name = "version")]
    extern "system" {
        fn GetFileVersionInfoSizeW(lptstr_filename: *const u16, lpdw_handle: *mut u32) -> u32;
        fn GetFileVersionInfoW(
            lptstr_filename: *const u16,
            dw_handle: u32,
            dw_len: u32,
            lp_data: *mut c_void,
        ) -> i32;
        fn VerQueryValueW(
            p_block: *const c_void,
            lp_sub_block: *const u16,
            lplp_buffer: *mut *const c_void,
            pu_len: *mut u32,
        ) -> i32;
    }

    let wide = to_wide_null(&path.to_string_lossy());
    unsafe {
        let mut handle = 0u32;
        let sz = GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle);
        if sz == 0 {
            return None;
        }
        let mut buf = vec![0u8; sz as usize];
        if GetFileVersionInfoW(wide.as_ptr(), handle, sz, buf.as_mut_ptr() as *mut c_void) == 0 {
            return None;
        }
        let root = to_wide_null("\\");
        let mut ptr: *const c_void = std::ptr::null();
        let mut len = 0u32;
        if VerQueryValueW(
            buf.as_ptr() as *const c_void,
            root.as_ptr(),
            &mut ptr,
            &mut len,
        ) == 0
            || ptr.is_null()
            || (len as usize) < std::mem::size_of::<VsFixedFileInfo>()
        {
            return None;
        }
        let info = &*(ptr as *const VsFixedFileInfo);
        if info.dw_signature != 0xFEEF_04BD {
            return None;
        }
        let (ms, ls) = if info.dw_product_version_ms != 0 || info.dw_product_version_ls != 0 {
            (info.dw_product_version_ms, info.dw_product_version_ls)
        } else {
            (info.dw_file_version_ms, info.dw_file_version_ls)
        };
        let major = ((ms >> 16) & 0xFFFF) as u64;
        let minor = (ms & 0xFFFF) as u64;
        let patch = ((ls >> 16) & 0xFFFF) as u64;
        Some((major, minor, patch))
    }
}

#[cfg(target_os = "windows")]
struct OwnedMutex {
    handle: isize,
}

#[cfg(target_os = "windows")]
impl Drop for OwnedMutex {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        extern "system" {
            fn ReleaseMutex(h_mutex: isize) -> i32;
            fn CloseHandle(h_object: isize) -> i32;
        }
        if self.handle != 0 {
            unsafe {
                let _ = ReleaseMutex(self.handle);
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn acquire_update_mutex(timeout_ms: u32) -> Option<OwnedMutex> {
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

    let wide = to_wide_null(UPDATE_APPLY_MUTEX_NAME);
    unsafe {
        let h = CreateMutexW(std::ptr::null_mut(), 0, wide.as_ptr());
        if h == 0 {
            return None;
        }
        let res = WaitForSingleObject(h, timeout_ms);
        if res == WAIT_OBJECT_0 || res == WAIT_ABANDONED {
            Some(OwnedMutex { handle: h })
        } else {
            let _ = CloseHandle(h);
            None
        }
    }
}

#[cfg(target_os = "windows")]
pub fn find_pids_for_exe(target_exe: &Path) -> Vec<u32> {
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: isize = -1;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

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

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
        fn Process32FirstW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> isize;
        fn QueryFullProcessImageNameW(
            h_process: isize,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    let target_norm = normalize_win_path(&target_exe.to_string_lossy());
    let my_pid = std::process::id();
    let mut pids = Vec::new();

    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == 0 || snap == INVALID_HANDLE_VALUE {
            return pids;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let pid = entry.th32_process_id;
                if pid != 0 && pid != my_pid {
                    let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if hp != 0 {
                        let mut buf = [0u16; 1024];
                        let mut len = buf.len() as u32;
                        if QueryFullProcessImageNameW(hp, 0, buf.as_mut_ptr(), &mut len) != 0 {
                            let path_str = String::from_utf16_lossy(&buf[..len as usize]);
                            if normalize_win_path(&path_str) == target_norm {
                                pids.push(pid);
                            }
                        }
                        let _ = CloseHandle(hp);
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    pids
}

#[cfg(target_os = "windows")]
fn wait_for_target_processes_exit(old_pid: u32, target_exe: &Path, max_wait_ms: u64) {
    const SYNCHRONIZE: u32 = 0x0010_0000;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> isize;
        fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
        fn CloseHandle(h_object: isize) -> i32;
    }

    // 1. Wait directly on the parent SuperPDF PID handle first
    if old_pid != 0 && old_pid != std::process::id() {
        unsafe {
            let hp = OpenProcess(SYNCHRONIZE, 0, old_pid);
            if hp != 0 {
                let _ = WaitForSingleObject(hp, max_wait_ms.min(8_000) as u32);
                let _ = CloseHandle(hp);
            }
        }
    }

    // 2. Also wait until NO other process is running from `target_exe`
    let started = std::time::Instant::now();
    while started.elapsed().as_millis() < max_wait_ms as u128 {
        if find_pids_for_exe(target_exe).is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }

    // 3. Give Windows kernel & Restart Manager 500ms to finish releasing PE file handles
    std::thread::sleep(std::time::Duration::from_millis(500));
}

#[cfg(target_os = "windows")]
fn read_hkcu_install_dir() -> Option<PathBuf> {
    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut core::ffi::c_void,
            pcb_data: *mut u32,
        ) -> i32;
    }

    let subkey = to_wide_null(r"Software\cheong\SuperPDF");
    let mut buf = [0u16; 512];
    let mut cb = (buf.len() * 2) as u32;
    unsafe {
        let rc = RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            std::ptr::null(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            &mut cb,
        );
        if rc != 0 || cb < 2 {
            return None;
        }
        let chars = (cb as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..chars])
            .trim_end_matches('\0')
            .trim()
            .to_string();
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }
}

#[cfg(target_os = "windows")]
fn resolve_relaunch_exe(target_exe: &Path, nsis_ran: bool) -> PathBuf {
    let mut chosen = target_exe.to_path_buf();
    let cand_local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|d| d.join("SuperPDF").join("SuperPDF.exe"));

    if nsis_ran || !chosen.exists() {
        if let Some(reg_dir) = read_hkcu_install_dir() {
            let reg_exe = reg_dir.join("SuperPDF.exe");
            if reg_exe.is_file() {
                chosen = reg_exe;
            }
        }
        if !chosen.exists() {
            if let Some(ref local) = cand_local {
                if local.is_file() {
                    chosen = local.clone();
                }
            }
        } else if nsis_ran
            && normalize_win_path(&chosen.to_string_lossy()).contains(r"\program files")
        {
            if let Some(ref local) = cand_local {
                if local.is_file() {
                    chosen = local.clone();
                }
            }
        }
    }
    chosen
}

#[cfg(target_os = "windows")]
fn run_shell_execute_wait(
    verb: Option<&str>,
    file: &Path,
    params: &str,
    show_cmd: i32,
) -> Result<u32, String> {
    use std::ffi::c_void;
    const SEE_MASK_NOCLOSEPROCESS: u32 = 0x0000_0040;
    const SEE_MASK_NOASYNC: u32 = 0x0000_0100;
    const INFINITE: u32 = 0xFFFF_FFFF;

    #[repr(C)]
    struct ShellExecuteInfoW {
        cb_size: u32,
        f_mask: u32,
        hwnd: isize,
        lp_verb: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show: i32,
        h_inst_app: isize,
        lp_id_list: *mut c_void,
        lp_class: *const u16,
        hkey_class: isize,
        dw_hot_key: u32,
        h_icon_or_monitor: isize,
        h_process: isize,
    }

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteExW(p_exec_info: *mut ShellExecuteInfoW) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
        fn GetExitCodeProcess(h_process: isize, lp_exit_code: *mut u32) -> i32;
        fn CloseHandle(h_object: isize) -> i32;
        fn GetLastError() -> u32;
    }

    let verb_w = verb.map(to_wide_null);
    let file_w = to_wide_null(&file.to_string_lossy());
    let params_w = to_wide_null(params);
    let dir_w = file
        .parent()
        .map(|p| to_wide_null(&p.to_string_lossy()));

    unsafe {
        let mut sei: ShellExecuteInfoW = std::mem::zeroed();
        sei.cb_size = std::mem::size_of::<ShellExecuteInfoW>() as u32;
        sei.f_mask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        sei.lp_verb = verb_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
        sei.lp_file = file_w.as_ptr();
        sei.lp_parameters = if params.is_empty() {
            std::ptr::null()
        } else {
            params_w.as_ptr()
        };
        sei.lp_directory = dir_w.as_ref().map_or(std::ptr::null(), |d| d.as_ptr());
        sei.n_show = show_cmd;

        if ShellExecuteExW(&mut sei) == 0 {
            let err = GetLastError();
            return Err(format!("ShellExecuteExW failed (win32={err})"));
        }

        let mut exit_code = 0u32;
        if sei.h_process != 0 {
            let _ = WaitForSingleObject(sei.h_process, INFINITE);
            let _ = GetExitCodeProcess(sei.h_process, &mut exit_code);
            let _ = CloseHandle(sei.h_process);
        }
        Ok(exit_code)
    }
}

#[cfg(target_os = "windows")]
fn consume_relaunch_args_if_present() -> Option<Vec<String>> {
    let path = relaunch_args_path();
    if !path.is_file() {
        return None;
    }
    let args = std::fs::read(&path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<RelaunchArgsFile>(&raw).ok())
        .map(|f| {
            f.args
                .into_iter()
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let _ = std::fs::remove_file(&path);
    Some(args)
}

#[cfg(target_os = "windows")]
fn verify_installed_exe_version(exe: &Path, expected_ver: Option<(u64, u64, u64)>) -> (bool, Option<(u64, u64, u64)>) {
    let actual = read_exe_product_version(exe);
    match (actual, expected_ver) {
        (Some(act), Some(exp)) if exp > (0, 0, 0) => (act >= exp, Some(act)),
        (Some(act), _) => (true, Some(act)),
        (None, _) => (exe.is_file(), None),
    }
}

#[cfg(target_os = "windows")]
fn relaunch_target_exe_with_retry(relaunch_exe: &Path, file_args: &[String]) -> bool {
    let already = find_pids_for_exe(relaunch_exe);
    if !already.is_empty() {
        append_updater_log(&format!(
            "relaunch skipped: already running pid={}",
            already[0]
        ));
        return true;
    }

    std::thread::sleep(std::time::Duration::from_millis(250));
    append_updater_log(&format!(
        "relaunching exe={} (files={})",
        relaunch_exe.display(),
        file_args.len()
    ));

    for attempt in 0..8 {
        let mut cmd = std::process::Command::new(relaunch_exe);
        cmd.arg("--relaunch-focus");
        for arg in file_args {
            cmd.arg(arg);
        }
        if let Some(dir) = relaunch_exe.parent() {
            cmd.current_dir(dir);
        }
        match cmd.spawn() {
            Ok(child) => {
                append_updater_log(&format!(
                    "relaunched pid={} try={attempt}",
                    child.id()
                ));
                return true;
            }
            Err(e) => {
                append_updater_log(&format!("relaunch try={attempt} failed: {e}"));
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
        }
    }
    append_updater_log("relaunch exhausted all retries");
    false
}

/// Executes inside `%TEMP%\SuperPDF_Update\SuperPDF_Updater_<pid>.exe --apply-update-job <job.json>`.
/// Runs at T=1ms BEFORE WebView2/PDFium initialization, shows a native Win32 progress bar window,
/// applies the update with retries and PE version verification, and relaunches if requested.
#[cfg(target_os = "windows")]
pub fn run_native_update_applier(job_path: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const SW_HIDE: i32 = 0;
    const SW_SHOWNORMAL: i32 = 1;

    let raw = match std::fs::read(job_path) {
        Ok(b) => b,
        Err(e) => {
            append_updater_log(&format!("applier: failed to read job {}: {e}", job_path.display()));
            return;
        }
    };
    let _ = std::fs::remove_file(job_path);

    let job: UpdateJob = match serde_json::from_slice(&raw) {
        Ok(j) => j,
        Err(e) => {
            append_updater_log(&format!("applier: invalid job json: {e}"));
            return;
        }
    };

    let ver_label = if job.target_version.trim().is_empty() {
        "새 버전".to_string()
    } else {
        format!("v{}", normalize_version(&job.target_version))
    };
    let title = format!("SuperPDF {ver_label} 업데이트");
    let init_footer = if job.relaunch {
        "설치가 완료되면 SuperPDF가 자동으로 다시 실행됩니다."
    } else {
        "설치가 완료되면 이 창이 자동으로 닫힙니다."
    };

    append_updater_log(&format!(
        "native applier started (oldPid={} ver={} kind={} silent={} relaunch={})",
        job.old_pid, job.target_version, job.install_kind, job.can_silent, job.relaunch
    ));

    crate::update_ui::run_with_progress_window(
        &title,
        "업데이트를 준비하고 있습니다...",
        init_footer,
        move |ui| {
            let Some(mutex_guard) = acquire_update_mutex(25_000) else {
                append_updater_log("native applier: mutex timeout; exiting");
                ui.set_error("다른 업데이트 작업이 진행 중입니다", "잠시 후 다시 시도해 주세요.");
                std::thread::sleep(std::time::Duration::from_millis(1800));
                return;
            };
            let mut mutex_guard = Some(mutex_guard);
            append_updater_log("native applier: mutex acquired");

            let target_exe = PathBuf::from(&job.target_exe);
            let asset_path = PathBuf::from(&job.asset_path);
            let lower_dl = job.asset_path.to_ascii_lowercase();

            ui.set_progress(
                16,
                "기존 SuperPDF 종료 대기 중...",
                "파일 잠금이 완전히 해제될 때까지 잠시 기다립니다.",
            );
            wait_for_target_processes_exit(job.old_pid, &target_exe, 15_000);
            append_updater_log("native applier: target processes exited");

            let mut applied_ok = false;
            let mut nsis_ran = false;
            let mut last_err = String::new();

            if !asset_path.is_file() {
                append_updater_log(&format!(
                    "native applier: asset missing or already consumed: {}",
                    asset_path.display()
                ));
                applied_ok = true;
            } else if job.install_kind == "portable"
                && lower_dl.ends_with(".exe")
                && !lower_dl.contains("setup")
            {
                // === PORTABLE ATOMIC SWAP ===
                ui.set_progress(
                    40,
                    format!("{ver_label} 실행 파일 교체 중..."),
                    "새 버전을 안전하게 복사하고 무결성을 검증합니다.",
                );
                ui.set_auto_creep(82);

                let expected_size = std::fs::metadata(&asset_path).map(|m| m.len()).unwrap_or(0);
                let bak_exe = PathBuf::from(format!("{}.old", target_exe.to_string_lossy()));

                for attempt in 0..40 {
                    if bak_exe.exists() {
                        if let Err(e) = std::fs::remove_file(&bak_exe) {
                            last_err = format!("bak remove: {e}");
                            std::thread::sleep(std::time::Duration::from_millis(250));
                            continue;
                        }
                    }
                    if let Err(e) = std::fs::rename(&target_exe, &bak_exe) {
                        last_err = format!("rename old: {e}");
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        continue;
                    }
                    match std::fs::copy(&asset_path, &target_exe) {
                        Ok(copied) if copied >= 100_000 && (expected_size == 0 || copied == expected_size) => {
                            let _ = std::fs::remove_file(&bak_exe);
                            applied_ok = true;
                            append_updater_log(&format!(
                                "native applier: portable swap succeeded after try={attempt} ({copied} bytes)"
                            ));
                            break;
                        }
                        Ok(copied) => {
                            last_err = format!("size mismatch ({copied} != {expected_size})");
                            let _ = std::fs::remove_file(&target_exe);
                            let _ = std::fs::rename(&bak_exe, &target_exe);
                        }
                        Err(e) => {
                            last_err = format!("copy new: {e}");
                            if bak_exe.exists() && !target_exe.exists() {
                                let _ = std::fs::rename(&bak_exe, &target_exe);
                            }
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
                if !applied_ok {
                    append_updater_log(&format!("native applier: portable swap failed: {last_err}"));
                }
            } else if lower_dl.ends_with(".msi") {
                // === MSI UPGRADE ===
                ui.set_progress(
                    35,
                    format!("{ver_label} MSI 패키지 설치 중..."),
                    "Windows 설치 프로그램이 업데이트를 적용하고 있습니다.",
                );
                ui.set_auto_creep(85);

                let expected_ver = if !job.target_version.trim().is_empty() {
                    Some(parse_semver_tuple(&job.target_version))
                } else {
                    None
                };

                let params = if job.can_silent {
                    format!("/i \"{}\" /qn /norestart", asset_path.to_string_lossy())
                } else {
                    format!("/i \"{}\" /passive /norestart", asset_path.to_string_lossy())
                };
                let verb = if job.can_silent { None } else { Some("runas") };
                let show = if job.can_silent { SW_HIDE } else { SW_SHOWNORMAL };

                for attempt in 0..3 {
                    let res = run_shell_execute_wait(verb, Path::new("msiexec.exe"), &params, show);
                    match res {
                        Ok(code) => {
                            append_updater_log(&format!(
                                "native applier: msi attempt={attempt} exitCode={code}"
                            ));
                            if code == 0 || code == 3010 {
                                let (ver_ok, actual) =
                                    verify_installed_exe_version(&target_exe, expected_ver);
                                append_updater_log(&format!(
                                    "native applier: msi verify ok={ver_ok} actual={actual:?} expected={expected_ver:?}"
                                ));
                                applied_ok = ver_ok;
                                break;
                            }
                            last_err = format!("MSI exitCode={code}");
                            if code == 1618 {
                                ui.set_progress(
                                    45,
                                    "다른 Windows 설치 완료 대기 중...",
                                    format!("잠시 후 자동으로 재시도합니다 ({}/3)", attempt + 2),
                                );
                                std::thread::sleep(std::time::Duration::from_millis(2500));
                                continue;
                            }
                            break;
                        }
                        Err(e) => {
                            last_err = e.clone();
                            append_updater_log(&format!("native applier: msi launch err: {e}"));
                            break;
                        }
                    }
                }
            } else {
                // === NSIS INSTALLER UPGRADE (with retry + PE version verify + interactive fallback) ===
                let expected_ver = read_exe_product_version(&asset_path).or_else(|| {
                    if !job.target_version.trim().is_empty() {
                        Some(parse_semver_tuple(&job.target_version))
                    } else {
                        None
                    }
                });

                ui.set_progress(
                    32,
                    format!("{ver_label} 설치 중... 잠시만 기다려 주세요"),
                    "새 버전 파일을 설치하고 실행 환경을 갱신하고 있습니다.",
                );
                ui.set_auto_creep(85);

                if job.can_silent {
                    let retry_delays_ms = [700u64, 1500, 2500];
                    for attempt in 0..4 {
                        if attempt > 0 {
                            ui.set_progress(
                                36 + (attempt as u8) * 10,
                                format!("설치 재시도 중 ({}/4)...", attempt + 1),
                                "파일 잠금 해제를 확인한 뒤 다시 설치합니다.",
                            );
                            ui.set_auto_creep(85);
                            wait_for_target_processes_exit(0, &target_exe, 4_000);
                            std::thread::sleep(std::time::Duration::from_millis(
                                retry_delays_ms[(attempt - 1).min(retry_delays_ms.len() - 1)],
                            ));
                        }

                        let status = std::process::Command::new(&asset_path)
                            .args(["/S", "/UPDATE"])
                            .creation_flags(CREATE_NO_WINDOW)
                            .status();

                        match status {
                            Ok(st) => {
                                let code = st.code().unwrap_or(-1);
                                append_updater_log(&format!(
                                    "native applier: nsis silent attempt={attempt} exitCode={code}"
                                ));
                                if code == 0 {
                                    nsis_ran = true;
                                    let check_exe = resolve_relaunch_exe(&target_exe, true);
                                    let (ver_ok, actual) =
                                        verify_installed_exe_version(&check_exe, expected_ver);
                                    append_updater_log(&format!(
                                        "native applier: nsis verify exe={} ok={ver_ok} actual={actual:?} expected={expected_ver:?}",
                                        check_exe.display()
                                    ));
                                    if ver_ok {
                                        applied_ok = true;
                                        break;
                                    }
                                    last_err = format!(
                                        "설치 후 버전 불일치 (actual={actual:?}, expected={expected_ver:?})"
                                    );
                                } else {
                                    last_err = format!("NSIS exitCode={code}");
                                }
                            }
                            Err(e) => {
                                last_err = format!("NSIS spawn err: {e}");
                                append_updater_log(&format!(
                                    "native applier: nsis silent spawn failed: {e}"
                                ));
                                break;
                            }
                        }
                    }

                    // Fallback: if silent install still couldn't succeed, show interactive installer
                    // instead of silently failing and lying to the user!
                    if !applied_ok {
                        append_updater_log(&format!(
                            "native applier: silent nsis failed ({last_err}); falling back to interactive installer"
                        ));
                        ui.set_progress(
                            60,
                            "일반 설치 창으로 전환합니다...",
                            "열리는 설치 창에서 다음을 눌러 업데이트를 완료해 주세요.",
                        );
                        if let Ok(code) =
                            run_shell_execute_wait(None, &asset_path, "/UPDATE", SW_SHOWNORMAL)
                        {
                            append_updater_log(&format!(
                                "native applier: nsis interactive fallback exitCode={code}"
                            ));
                            if code == 0 {
                                nsis_ran = true;
                                let check_exe = resolve_relaunch_exe(&target_exe, true);
                                let (ver_ok, actual) =
                                    verify_installed_exe_version(&check_exe, expected_ver);
                                append_updater_log(&format!(
                                    "native applier: nsis interactive verify ok={ver_ok} actual={actual:?}"
                                ));
                                applied_ok = ver_ok;
                            }
                        }
                    }
                } else {
                    // Non-writable install directory (e.g. Program Files): elevate with UAC + wait
                    ui.set_progress(
                        40,
                        "관리자 권한으로 업데이트 설치 중...",
                        "권한 확인 창이 나타나면 [예]를 선택해 주세요.",
                    );
                    ui.set_auto_creep(85);
                    match run_shell_execute_wait(Some("runas"), &asset_path, "/S /UPDATE", SW_HIDE)
                    {
                        Ok(0) => {
                            nsis_ran = true;
                            let check_exe = resolve_relaunch_exe(&target_exe, true);
                            let (ver_ok, actual) =
                                verify_installed_exe_version(&check_exe, expected_ver);
                            append_updater_log(&format!(
                                "native applier: elevated silent nsis verify ok={ver_ok} actual={actual:?}"
                            ));
                            applied_ok = ver_ok;
                        }
                        other => {
                            append_updater_log(&format!(
                                "native applier: elevated silent nsis result={other:?}; trying interactive"
                            ));
                            ui.set_progress(
                                55,
                                "일반 설치 창으로 전환합니다...",
                                "열리는 설치 창에서 업데이트를 완료해 주세요.",
                            );
                            if let Ok(0) =
                                run_shell_execute_wait(None, &asset_path, "/UPDATE", SW_SHOWNORMAL)
                            {
                                nsis_ran = true;
                                let check_exe = resolve_relaunch_exe(&target_exe, true);
                                let (ver_ok, _) =
                                    verify_installed_exe_version(&check_exe, expected_ver);
                                applied_ok = ver_ok;
                            }
                        }
                    }
                }
            }

            // Check if user requested relaunch (either initially OR by clicking SuperPDF mid-install!)
            let mut should_relaunch = job.relaunch;
            let mut launch_args = Vec::new();
            if let Some(args) = consume_relaunch_args_if_present() {
                should_relaunch = true;
                launch_args = args;
                ui.set_footer("재실행 요청됨 — 설치 완료 즉시 SuperPDF를 실행합니다.");
            }

            let relaunch_exe = resolve_relaunch_exe(&target_exe, nsis_ran);

            if applied_ok {
                let _ = std::fs::remove_file(&asset_path);
                let _ = std::fs::remove_file(pending_manifest_path());

                if should_relaunch && relaunch_exe.is_file() {
                    ui.set_done(
                        format!("{ver_label} 업데이트 완료!"),
                        "새 버전 SuperPDF를 다시 실행하고 있습니다...",
                    );
                    // CRITICAL: Release the Named Mutex BEFORE spawning the new SuperPDF so the
                    // relaunched process never thinks an applier is still active!
                    drop(mutex_guard.take());
                    let _ = relaunch_target_exe_with_retry(&relaunch_exe, &launch_args);
                    std::thread::sleep(std::time::Duration::from_millis(350));
                } else {
                    ui.set_done(
                        format!("{ver_label} 업데이트가 완료되었습니다!"),
                        "다음 실행부터 최신 버전이 바로 적용됩니다.",
                    );
                    // Wait briefly so user sees green 100% confirmation; also catch last-moment relaunch!
                    for _ in 0..8 {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        if let Some(late_args) = consume_relaunch_args_if_present() {
                            if relaunch_exe.is_file() {
                                ui.set_done(
                                    format!("{ver_label} 업데이트 완료!"),
                                    "SuperPDF를 바로 실행합니다...",
                                );
                                drop(mutex_guard.take());
                                let _ = relaunch_target_exe_with_retry(&relaunch_exe, &late_args);
                                std::thread::sleep(std::time::Duration::from_millis(250));
                            }
                            break;
                        }
                    }
                    drop(mutex_guard.take());
                }
            } else {
                append_updater_log(&format!("native applier: FAILED ({last_err})"));
                ui.set_error(
                    "업데이트를 자동으로 적용하지 못했습니다",
                    if last_err.is_empty() {
                        "잠시 후 다시 시도하거나 GitHub에서 직접 설치해 주세요.".to_string()
                    } else {
                        format!("원인: {last_err}")
                    },
                );
                std::thread::sleep(std::time::Duration::from_millis(3200));
                drop(mutex_guard.take());
                if should_relaunch && relaunch_exe.is_file() {
                    let _ = relaunch_target_exe_with_retry(&relaunch_exe, &launch_args);
                }
            }

            append_updater_log(&format!(
                "native applier finished (applied_ok={applied_ok}, relaunched={should_relaunch})"
            ));
        },
    );
}

#[cfg(not(target_os = "windows"))]
pub fn run_native_update_applier(_job_path: &Path) {}

/// Extracts a semver-like `X.Y.Z` substring from an asset filename if `target_version` is empty.
fn extract_version_hint(asset_path: &Path, target_version: &str) -> String {
    let trimmed = normalize_version(target_version);
    if parse_semver_tuple(&trimmed) > (0, 0, 0) {
        return trimmed;
    }
    if let Some(name) = asset_path.file_name().and_then(|n| n.to_str()) {
        for part in name.split(['_', '-', ' ']) {
            let clean = normalize_version(part);
            if parse_semver_tuple(&clean) > (0, 0, 0) {
                return clean;
            }
        }
    }
    String::new()
}

/// Spawns a self-copied native Win32 updater helper (`%TEMP%\SuperPDF_Update\SuperPDF_Updater_<pid>.exe`)
/// with a visible progress bar window (ZERO PowerShell!), serialized by a named mutex:
/// - Waits cleanly for SuperPDF processes at `current_exe` to exit
/// - Applies the update with multi-retry + real PE `GetFileVersionInfoW` verification + interactive fallback
/// - Automatically relaunches SuperPDF if `relaunch = true` or if the user clicks SuperPDF mid-install.
#[cfg(target_os = "windows")]
pub fn launch_update_applier(
    downloaded_path: &Path,
    install_kind: &str,
    silent: bool,
    relaunch: bool,
    target_version: &str,
) -> Result<(), String> {
    use std::process::Stdio;

    if APPLIER_LAUNCHED.swap(true, Ordering::SeqCst) {
        return Ok(());
    }

    let current_pid = std::process::id();
    let current_exe =
        std::env::current_exe().map_err(|e| format!("현재 실행 경로 확인 실패: {e}"))?;
    let update_dir = update_root_dir();
    std::fs::create_dir_all(&update_dir)
        .map_err(|e| format!("임시 업데이트 폴더 생성 실패: {e}"))?;

    let helper_exe = update_dir.join(format!("SuperPDF_Updater_{current_pid}.exe"));
    if let Err(e) = std::fs::copy(&current_exe, &helper_exe) {
        APPLIER_LAUNCHED.store(false, Ordering::SeqCst);
        append_updater_log(&format!("copy helper exe failed: {e}"));
        return Err(format!("업데이터 헬퍼 준비 실패: {e}"));
    }

    let can_silent = silent && is_current_install_writable();
    let version_hint = extract_version_hint(downloaded_path, target_version);
    let job = UpdateJob {
        old_pid: current_pid,
        target_version: version_hint.clone(),
        target_exe: current_exe.to_string_lossy().to_string(),
        asset_path: downloaded_path.to_string_lossy().to_string(),
        install_kind: install_kind.to_string(),
        can_silent,
        relaunch,
    };

    let job_path = update_dir.join(format!("update_job_{current_pid}.json"));
    let job_bytes = serde_json::to_vec_pretty(&job)
        .map_err(|e| format!("업데이트 작업 직렬화 실패: {e}"))?;
    if let Err(e) = std::fs::write(&job_path, job_bytes) {
        APPLIER_LAUNCHED.store(false, Ordering::SeqCst);
        let _ = std::fs::remove_file(&helper_exe);
        append_updater_log(&format!("write update job failed: {e}"));
        return Err(format!("업데이트 작업 저장 실패: {e}"));
    }

    let spawn_res = std::process::Command::new(&helper_exe)
        .arg("--apply-update-job")
        .arg(&job_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    if let Err(e) = spawn_res {
        APPLIER_LAUNCHED.store(false, Ordering::SeqCst);
        let _ = std::fs::remove_file(&job_path);
        let _ = std::fs::remove_file(&helper_exe);
        append_updater_log(&format!("spawn native helper failed: {e}"));
        return Err(format!("업데이트 적용 프로세스 실행 실패: {e}"));
    }

    append_updater_log(&format!(
        "spawned native updater helper={} job={} ver={} kind={} can_silent={} relaunch={}",
        helper_exe.display(),
        job_path.display(),
        version_hint,
        install_kind,
        can_silent,
        relaunch
    ));
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn launch_update_applier(
    _downloaded_path: &Path,
    _install_kind: &str,
    _silent: bool,
    _relaunch: bool,
    _target_version: &str,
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
    fn test_windows_path_matching_and_manifest_roundtrip() {
        assert!(same_windows_path(
            r"\\?\C:\Users\ryu\AppData\Local\SuperPDF\SuperPDF.exe",
            r"c:/users/ryu/appdata/local/superpdf/superpdf.exe"
        ));
        assert!(!same_windows_path(
            r"C:\dev\SuperPDF\SuperPDF.exe",
            r"C:\Users\ryu\AppData\Local\SuperPDF\SuperPDF.exe"
        ));

        let tmp = std::env::temp_dir().join(format!(
            "superpdf_manifest_test_{}.json",
            std::process::id()
        ));
        let m = PendingUpdateManifest {
            version: "0.3.2".into(),
            asset_name: "SuperPDF_0.3.2_x64-setup.exe".into(),
            asset_path: r"C:\Temp\0.3.2_SuperPDF_0.3.2_x64-setup.exe".into(),
            install_kind: "installer".into(),
            target_exe: r"C:\Users\ryu\AppData\Local\SuperPDF\SuperPDF.exe".into(),
            silent_capable: true,
            attempt_count: 1,
            last_attempt_epoch: 1234567890,
        };
        save_pending_manifest(&tmp, &m);
        let loaded = load_pending_manifest(&tmp).expect("manifest should deserialize");
        assert_eq!(loaded.version, "0.3.2");
        assert_eq!(loaded.attempt_count, 1);
        assert!(loaded.silent_capable);
        let _ = std::fs::remove_file(&tmp);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_pe_version_reader_and_update_job_roundtrip() {
        // Real system binary always has a valid VS_FIXEDFILEINFO
        let win_exe = Path::new(r"C:\Windows\System32\notepad.exe");
        if win_exe.is_file() {
            let ver = read_exe_product_version(win_exe)
                .expect("notepad.exe should expose valid PE ProductVersion");
            assert!(ver.0 >= 10, "expected Windows 10+ version, got {ver:?}");
        }

        // Verify extract_version_hint from filename & explicit target_version
        assert_eq!(
            extract_version_hint(Path::new(r"C:\Temp\SuperPDF_0.3.12_x64-setup.exe"), ""),
            "0.3.12"
        );
        assert_eq!(
            extract_version_hint(Path::new(r"C:\Temp\SuperPDF.exe"), "v0.3.12"),
            "0.3.12"
        );

        let job = UpdateJob {
            old_pid: 4242,
            target_version: "0.3.12".into(),
            target_exe: r"C:\Users\ryu\AppData\Local\SuperPDF\SuperPDF.exe".into(),
            asset_path: r"C:\Temp\0.3.12_SuperPDF_0.3.12_x64-setup.exe".into(),
            install_kind: "installer".into(),
            can_silent: true,
            relaunch: true,
        };
        let bytes = serde_json::to_vec(&job).unwrap();
        let back: UpdateJob = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.old_pid, 4242);
        assert_eq!(back.target_version, "0.3.12");
        assert!(back.relaunch);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_native_mutex_acquire_and_detection() {
        let _guard = acquire_update_mutex(1000).expect("should acquire update mutex");
        // Same thread owns the mutex, drop releases cleanly
        drop(_guard);
        assert!(!is_update_applier_running());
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
