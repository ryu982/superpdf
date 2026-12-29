mod instant_preview;
mod update_ui;
mod updater;
mod win_platform;
mod win_print;

use base64::Engine;
use flate2::read::ZlibDecoder;
use parking_lot::{Condvar, Mutex};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use superpdf_core::{
    file_stat, inspect_image_detailed, prepare_ingest_files, run_selected_pages_export,
    write_pasted_file, BookmarkItem, CompressionPreset, CorporateFooter, DropTargetMode, EditLayer,
    ExportDocFormat, ExportOptions, ExportReport, ImageDetailedInfo, MosaicRect, NormalizedRect,
    PageRole, PageTile, PdfRenderer, PiiMatch, RegisteredStamp, SearchHit, SelectedExportReport,
    SuperPdfError, WorkspaceSession, WorkspaceSnapshot,
};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, State, UriSchemeResponder};

static EMBEDDED_PDFIUM_ZLIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pdfium.dll.zlib"));
static EMBEDDED_PDFIUM_SIZE_STR: &str = include_str!(concat!(env!("OUT_DIR"), "/pdfium_size.txt"));

/// Width of the page painted on the native instant-preview window before WebView2 is up.
const PREVIEW_RENDER_WIDTH: u32 = 924;

/// Resolves the same per-user local data directory that Tauri uses for `in.cheong.superpdf`.
fn resolve_local_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            if !local_app_data.is_empty() {
                return PathBuf::from(local_app_data).join("in.cheong.superpdf");
            }
        }
    }
    std::env::temp_dir().join("SuperPDF")
}

/// Ensures the embedded PDFium DLL is extracted once into a local app runtime directory
/// so `SuperPDF.exe` works as a 100% standalone single-file executable anywhere on Windows.
fn ensure_embedded_pdfium_in(base_dir: &Path) -> Option<PathBuf> {
    if EMBEDDED_PDFIUM_ZLIB.is_empty() {
        return None;
    }
    let expected_size: u64 = EMBEDDED_PDFIUM_SIZE_STR.trim().parse().ok()?;
    if expected_size == 0 {
        return None;
    }

    let runtime_dir = base_dir.join("runtime");
    let dll_path = runtime_dir.join("pdfium.dll");

    if let Ok(meta) = std::fs::metadata(&dll_path) {
        if meta.len() == expected_size {
            return Some(runtime_dir);
        }
    }

    let _ = std::fs::create_dir_all(&runtime_dir);
    let mut decoder = ZlibDecoder::new(EMBEDDED_PDFIUM_ZLIB);
    let mut raw = Vec::with_capacity(expected_size as usize);
    if decoder.read_to_end(&mut raw).is_ok() && raw.len() as u64 == expected_size {
        let tmp_path = runtime_dir.join(format!("pdfium_{}.tmp", std::process::id()));
        if std::fs::write(&tmp_path, &raw).is_ok() {
            let _ = std::fs::rename(&tmp_path, &dll_path);
            let _ = std::fs::remove_file(&tmp_path);
            if dll_path.exists() {
                return Some(runtime_dir);
            }
        }
    }
    None
}

fn is_fast_preview_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "pdf" | "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff"
            )
        })
        .unwrap_or(false)
}

fn build_tile_response(tile: PageTile) -> tauri::http::Response<Vec<u8>> {
    tauri::http::Response::builder()
        .status(200)
        .header("Content-Type", tile.mime)
        .header("Access-Control-Allow-Origin", "*")
        .header("Cache-Control", "public, max-age=3600")
        .body(Arc::unwrap_or_clone(tile.bytes))
        .unwrap()
}

fn build_404_response() -> tauri::http::Response<Vec<u8>> {
    tauri::http::Response::builder()
        .status(404)
        .header("Content-Type", "text/plain")
        .header("Cache-Control", "no-store")
        .body(b"Not Found".to_vec())
        .unwrap()
}

// =========================================================================
// Asynchronous Priority Render Queue (Main viewport ALWAYS beats thumbnails!)
// =========================================================================

struct RenderJob {
    app: tauri::AppHandle,
    tab_id: String,
    node_id: String,
    width_px: u32,
    responder: UriSchemeResponder,
}

/// What has to be drawn for one page image.
struct PageImage {
    pdf_path: PathBuf,
    page_idx: u32,
    rotation: u16,
    mosaics: Vec<MosaicRect>,
    renderer: Arc<PdfRenderer>,
}

impl PageImage {
    fn find(session: &WorkspaceSession, tab_id: &str, node_id: &str) -> Option<Self> {
        let node = session.get_page_node(tab_id, node_id)?;
        let mosaics = node
            .layers
            .iter()
            .filter_map(|l| match l {
                EditLayer::VisualMosaic {
                    x_pct,
                    y_pct,
                    w_pct,
                    h_pct,
                    block_px,
                    ..
                } => Some((*x_pct, *y_pct, *w_pct, *h_pct, *block_px)),
                _ => None,
            })
            .collect();
        Some(Self {
            pdf_path: session.resolve_source_pdf(&node.source_id)?.to_path_buf(),
            page_idx: node.source_page_index,
            rotation: node.rotation,
            mosaics,
            renderer: session.renderer(),
        })
    }

    fn cached(&self, width_px: u32) -> Option<PageTile> {
        self.renderer.lookup_cached_tile(
            &self.pdf_path,
            self.page_idx,
            self.rotation,
            width_px,
            &self.mosaics,
        )
    }

    fn render(&self, width_px: u32) -> Option<PageTile> {
        self.renderer
            .render_page_tile(
                &self.pdf_path,
                self.page_idx,
                self.rotation,
                width_px,
                &self.mosaics,
            )
            .ok()
    }
}

struct PriorityQueues {
    high: VecDeque<RenderJob>,
    low: VecDeque<RenderJob>,
}

pub struct PriorityRenderWorker {
    queues: Mutex<PriorityQueues>,
    cv: Condvar,
}

impl PriorityRenderWorker {
    fn spawn() -> Arc<Self> {
        let worker = Arc::new(Self {
            queues: Mutex::new(PriorityQueues {
                high: VecDeque::new(),
                low: VecDeque::new(),
            }),
            cv: Condvar::new(),
        });
        // PDFium draws one page at a time; the second thread compresses a finished page meanwhile. It leaves
        // thumbnails alone, so a page waits for no more than the one being drawn
        for takes_thumbnails in [true, false] {
            let w_clone = Arc::clone(&worker);
            std::thread::Builder::new()
                .name("superpdf-render".into())
                .spawn(move || loop {
                    let job = w_clone.next_job(takes_thumbnails);
                    let page = {
                        let state = job.app.state::<AppState>();
                        let session = state.session.lock();
                        PageImage::find(&session, &job.tab_id, &job.node_id)
                    };
                    job.responder
                        .respond(match page.and_then(|p| p.render(job.width_px)) {
                            Some(tile) => build_tile_response(tile),
                            None => build_404_response(),
                        });
                })
                .ok();
        }
        worker
    }

    fn next_job(&self, takes_thumbnails: bool) -> RenderJob {
        let mut q = self.queues.lock();
        loop {
            if let Some(j) = q.high.pop_front() {
                return j;
            }
            if takes_thumbnails {
                if let Some(j) = q.low.pop_front() {
                    return j;
                }
            }
            self.cv.wait(&mut q);
        }
    }

    fn enqueue(&self, job: RenderJob) {
        let is_high = job.width_px > 360;
        {
            let mut q = self.queues.lock();
            if is_high {
                q.high.push_back(job);
            } else {
                q.low.push_back(job);
            }
        }
        // Both threads, as one alone may be the one that leaves thumbnails
        self.cv.notify_all();
    }
}

pub struct AppState {
    pub session: Mutex<WorkspaceSession>,
    pub staged_update: Mutex<Option<updater::StagedUpdate>>,
    pub render_worker: Arc<PriorityRenderWorker>,
    pub main_hwnd: AtomicIsize,
    pub hidden_in_tray: AtomicBool,
    pub has_shown_once: AtomicBool,
    pub tray_autostart_item: Mutex<Option<CheckMenuItem<tauri::Wry>>>,
    /// Held while a document is being saved, so the app never exits halfway through.
    pub save_lock: Mutex<()>,
    pub open_update_queued: AtomicBool,
    pub open_update_shows_window: AtomicBool,
    pub last_open_update: Mutex<Option<Instant>>,
}

fn wait_for_running_save(app: &tauri::AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        drop(state.save_lock.lock());
    }
}

const OPEN_UPDATE_GAP: Duration = Duration::from_millis(150);

/// Explorer starts one process per selected file, so opening many files used to redraw the whole window
/// for each of them. The first file shows at once; the ones right behind it share an update.
fn announce_opened_files(app: &tauri::AppHandle, state: &AppState, show_window: bool) {
    state
        .open_update_shows_window
        .fetch_or(show_window, Ordering::SeqCst);
    // An update already on its way includes what was just opened
    if state.open_update_queued.swap(true, Ordering::SeqCst) {
        return;
    }
    // Held until the update is out, so updates reach the window in order
    let mut last = state.last_open_update.lock();
    if let Some(wait) = last.and_then(|t| OPEN_UPDATE_GAP.checked_sub(t.elapsed())) {
        std::thread::sleep(wait);
    }
    state.open_update_queued.store(false, Ordering::SeqCst);
    // The window then fetches the workspace itself, so an update sent late can never bring back an old state
    let _ = app.emit("superpdf://snapshot-updated", ());
    *last = Some(Instant::now());
    drop(last);

    // Focus & restore the main window (also wakes cleanly from system tray!)
    if state.open_update_shows_window.swap(false, Ordering::SeqCst) && !instant_preview::is_active()
    {
        show_main_window_from_tray(app);
    }
}

/// Opens files handed over by Explorer, each in a tab of its own.
fn open_in_new_tabs(app: &tauri::AppHandle, paths: &[PathBuf], show_window: bool) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let prepare = |path: &PathBuf| {
        let (cache_dir, prefer_com, margin_mm, renderer) = state.session.lock().ingest_params();
        prepare_ingest_files(
            std::slice::from_ref(path),
            &cache_dir,
            prefer_com,
            margin_mm,
            &renderer,
        )
    };
    let (fast, slow): (Vec<_>, Vec<_>) = paths.iter().partition(|p| is_fast_preview_file(p));

    // Hancom and Word take seconds: the window comes up first and says that they are at work
    if !slow.is_empty() {
        state.session.lock().begin_converting(slow.len());
        announce_opened_files(app, &state, show_window);
    }
    for path in &fast {
        let prepared = prepare(path);
        // WebView2 is still starting: show the page on the native preview meanwhile
        let first = prepared.as_ref().ok().and_then(|p| p.first());
        if let Some(first) = first.filter(|_| instant_preview::is_active()) {
            let renderer = state.session.lock().renderer();
            if let Ok(bmp) =
                renderer.render_page_bmp(&first.conv.pdf_path, 0, 0, PREVIEW_RENDER_WIDTH)
            {
                instant_preview::set_page_frame(bmp);
            }
        }
        state.session.lock().open_in_new_tab(path, prepared);
    }
    if !fast.is_empty() {
        announce_opened_files(app, &state, show_window);
    }
    // All at once, so that they share one Hancom or Word
    std::thread::scope(|scope| {
        for path in slow {
            let (state, prepare) = (&state, &prepare);
            scope.spawn(move || {
                let prepared = prepare(path);
                state.session.lock().finish_converting(path, prepared);
                announce_opened_files(app, state, false);
            });
        }
    });
}

/// Shows an open PDF anew once another program has saved over it.
fn follow_changed_files(app: tauri::AppHandle) {
    let state = app.state::<AppState>();
    let mut last_seen: HashMap<PathBuf, (u64, u128)> = HashMap::new();
    let mut unreadable: HashMap<PathBuf, (u64, u128)> = HashMap::new();
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if state.hidden_in_tray.load(Ordering::SeqCst) {
            continue;
        }
        let in_use = state.session.lock().files_in_use();
        last_seen.retain(|path, _| in_use.contains(path));
        unreadable.retain(|path, _| in_use.contains(path));
        for path in in_use {
            let now = file_stat(&path);
            // Until it looks the same twice it is still being written
            let settled = last_seen.insert(path.clone(), now) == Some(now);
            if !settled
                || unreadable.get(&path) == Some(&now)
                || !state.session.lock().is_outdated(&path, now)
            {
                continue;
            }
            let (cache_dir, prefer_com, margin_mm, renderer) = state.session.lock().ingest_params();
            let paths = [path.clone()];
            match prepare_ingest_files(&paths, &cache_dir, prefer_com, margin_mm, &renderer) {
                Ok(files) => {
                    let mut session = state.session.lock();
                    files.into_iter().for_each(|f| session.take_new_version(f));
                    drop(session);
                    announce_opened_files(&app, &state, false);
                }
                // The other program does not let go of it yet
                Err(SuperPdfError::Io(_)) => {}
                // Not a complete PDF: the next change may make it one
                Err(_) => {
                    unreadable.insert(path, now);
                }
            }
        }
    }
}

/// Runs a slow read-only job on a copy of one tab, so the window and every other tab stay usable.
async fn on_detached_tab<T: Send + 'static>(
    state: State<'_, AppState>,
    tab_id: &str,
    job: impl FnOnce(&WorkspaceSession) -> superpdf_core::Result<T> + Send + 'static,
) -> Result<T, String> {
    let copy = state
        .session
        .lock()
        .detach_tab(tab_id)
        .map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || job(&copy))
        .await
        .map_err(|e| format!("문서 처리 작업 오류: {e}"))?
        .map_err(|e| e.to_string())
}

/// Moves open documents off `output_path` before the tab is written to it. The file copy, slow for large PDFs,
/// runs without the session lock.
fn back_up_open_sources(
    state: &AppState,
    tab_id: &str,
    output_path: &Path,
) -> superpdf_core::Result<()> {
    let tab = state.session.lock().detach_tab(tab_id)?;
    tab.refuse_outdated_files()?;
    let backups = state.session.lock().source_backups_for(output_path);
    for backup in &backups {
        backup.create()?;
    }
    state.session.lock().use_source_backups(backups);
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MemoryTrimReport {
    trimmed_processes: usize,
    before_mb: f64,
    after_mb: f64,
}

fn trim_app_memory_internal(app: &tauri::AppHandle) -> MemoryTrimReport {
    if let Some(state) = app.try_state::<AppState>() {
        state.session.lock().trim_memory();
    }
    let (trimmed, before_b, after_b) = win_platform::trim_process_tree_working_set();
    MemoryTrimReport {
        trimmed_processes: trimmed,
        before_mb: (before_b as f64 / (1024.0 * 1024.0) * 10.0).round() / 10.0,
        after_mb: (after_b as f64 / (1024.0 * 1024.0) * 10.0).round() / 10.0,
    }
}

fn show_main_window_from_tray(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    state.hidden_in_tray.store(false, Ordering::SeqCst);
    let hwnd = state.main_hwnd.load(Ordering::SeqCst);
    let first_show = !state.has_shown_once.swap(true, Ordering::SeqCst);

    if let Some(win) = app.get_webview_window("main") {
        if first_show {
            let base_dir = app
                .path()
                .app_local_data_dir()
                .unwrap_or_else(|_| resolve_local_data_dir());
            if let Some(st) = win_platform::load_saved_window_state(&base_dir) {
                win_platform::apply_saved_window_bounds(hwnd, st);
                if st.maximized {
                    win_platform::show_hwnd_maximized(hwnd);
                } else {
                    let _ = win.unminimize();
                    let _ = win.show();
                }
            } else {
                let _ = win.unminimize();
                let _ = win.show();
            }
        } else {
            let _ = win.unminimize();
            let _ = win.show();
        }
        let _ = win.set_focus();
    }
    win_platform::bring_hwnd_to_foreground(hwnd);
    let _ = app.emit("superpdf://restored-from-tray", ());
}

fn hide_main_window_to_tray(app: &tauri::AppHandle) {
    // Save current window bounds BEFORE hiding while the window rect is still valid!
    persist_main_window_state(app);
    if let Some(state) = app.try_state::<AppState>() {
        state.hidden_in_tray.store(true, Ordering::SeqCst);
    }
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
        // The native preview can show the HWND while Tauri still considers it hidden.
        #[cfg(target_os = "windows")]
        if let Ok(hwnd) = win.hwnd() {
            win_platform::hide_hwnd_if_visible(hwnd.0 as isize);
        }
    }
    let _ = app.emit("superpdf://hidden-to-tray", ());

    let app_clone = app.clone();
    std::thread::spawn(move || {
        // Immediate cache & working-set trim
        let _ = trim_app_memory_internal(&app_clone);
        // Second pass after WebView2 drops unmounted image textures & runs idle GC
        std::thread::sleep(std::time::Duration::from_millis(1200));
        if app_clone
            .try_state::<AppState>()
            .map(|st| st.hidden_in_tray.load(Ordering::SeqCst))
            .unwrap_or(false)
        {
            let _ = trim_app_memory_internal(&app_clone);
        }
    });
}

fn apply_silent_staged_update_on_exit(app: &tauri::AppHandle) {
    let maybe_staged = app
        .try_state::<AppState>()
        .and_then(|state| {
            let mut guard = state.staged_update.lock();
            if guard.as_ref().map(|s| s.silent_capable).unwrap_or(false) {
                guard.take()
            } else {
                None
            }
        })
        .or_else(|| {
            updater::load_ready_pending_update_for_current_exe().filter(|s| s.silent_capable)
        });

    if let Some(staged) = maybe_staged {
        win_platform::disable_single_instance_handoff();
        let _ = updater::launch_update_applier(
            &staged.asset_path,
            &staged.install_kind,
            true,
            false,
            &staged.version,
        );
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DragDropPayload {
    kind: &'static str,
    paths: Vec<String>,
    x: f64,
    y: f64,
}

#[tauri::command]
fn get_snapshot(state: State<'_, AppState>) -> WorkspaceSnapshot {
    state.session.lock().snapshot()
}

#[tauri::command]
fn dismiss_open_failures(state: State<'_, AppState>) -> WorkspaceSnapshot {
    state.session.lock().dismiss_open_failures()
}

#[tauri::command]
fn notify_ui_ready(app: tauri::AppHandle, state: State<'_, AppState>) {
    if state.hidden_in_tray.load(Ordering::SeqCst) {
        return;
    }
    let hwnd = state.main_hwnd.load(Ordering::SeqCst);
    state.has_shown_once.store(true, Ordering::SeqCst);
    if instant_preview::is_active() {
        instant_preview::handoff_to_tauri_window(hwnd);
    } else if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        win_platform::bring_hwnd_to_foreground(hwnd);
    }
}

#[tauri::command]
async fn ingest_files(
    state: State<'_, AppState>,
    paths: Vec<String>,
    mode: String,
    insert_at: Option<usize>,
) -> Result<WorkspaceSnapshot, String> {
    let target = match mode.as_str() {
        "new_tab" => DropTargetMode::NewTab,
        "merge_at" => DropTargetMode::MergeAt(insert_at.unwrap_or(0)),
        _ => DropTargetMode::MergeEnd,
    };
    let path_bufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    if path_bufs.is_empty() {
        return Ok(state.session.lock().snapshot());
    }

    let tab_id = state.session.lock().active_tab_id();
    let (cache_dir, prefer_com, margin_mm, renderer) = state.session.lock().ingest_params();
    let prepared = tauri::async_runtime::spawn_blocking(move || {
        prepare_ingest_files(&path_bufs, &cache_dir, prefer_com, margin_mm, &renderer)
    })
    .await
    .map_err(|e| format!("파일 처리 작업 오류: {e}"))?
    .map_err(|e| e.to_string())?;

    state
        .session
        .lock()
        .commit_to_tab(tab_id.as_deref(), prepared, target)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ingest_clipboard_bytes(
    state: State<'_, AppState>,
    base64_data: String,
    filename_hint: String,
    mode: String,
) -> Result<WorkspaceSnapshot, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_data)
        .map_err(|e| format!("클립보드 데이터 디코딩 실패: {e}"))?;
    let target = if mode == "new_tab" {
        DropTargetMode::NewTab
    } else {
        DropTargetMode::MergeEnd
    };
    let tab_id = state.session.lock().active_tab_id();
    let (cache_dir, prefer_com, margin_mm, renderer) = state.session.lock().ingest_params();
    let prepared = tauri::async_runtime::spawn_blocking(move || {
        let file = write_pasted_file(&cache_dir, &filename_hint, &bytes)?;
        prepare_ingest_files(&[file], &cache_dir, prefer_com, margin_mm, &renderer)
    })
    .await
    .map_err(|e| format!("클립보드 변환 작업 오류: {e}"))?
    .map_err(|e| e.to_string())?;

    state
        .session
        .lock()
        .commit_to_tab(tab_id.as_deref(), prepared, target)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn new_tab(state: State<'_, AppState>) -> WorkspaceSnapshot {
    state.session.lock().new_tab()
}

#[tauri::command]
fn set_active_tab(state: State<'_, AppState>, tab_id: String) -> Result<(), String> {
    state
        .session
        .lock()
        .set_active_tab(&tab_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn move_tab(
    state: State<'_, AppState>,
    tab_id: String,
    to_index: usize,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .move_tab(&tab_id, to_index)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn close_tab(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    tab_id: String,
) -> Result<WorkspaceSnapshot, String> {
    let (snap, now_empty) = {
        let mut guard = state.session.lock();
        let snap = guard.close_tab(&tab_id).map_err(|e| e.to_string())?;
        (snap, guard.is_empty())
    };
    if now_empty {
        let app_clone = app.clone();
        std::thread::spawn(move || {
            let _ = trim_app_memory_internal(&app_clone);
        });
    }
    Ok(snap)
}

#[tauri::command]
fn rename_tab(
    state: State<'_, AppState>,
    tab_id: String,
    new_title: String,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .rename_tab(&tab_id, &new_title)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn reorder_page(
    state: State<'_, AppState>,
    tab_id: String,
    from_index: usize,
    to_index: usize,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .reorder_page(&tab_id, from_index, to_index)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn move_pages(
    state: State<'_, AppState>,
    tab_id: String,
    node_ids: Vec<String>,
    target_index: usize,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .move_pages(&tab_id, &node_ids, target_index)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn rotate_pages(
    state: State<'_, AppState>,
    tab_id: String,
    node_ids: Vec<String>,
    delta_deg: u16,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .rotate_pages(&tab_id, &node_ids, delta_deg)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_pages(
    state: State<'_, AppState>,
    tab_id: String,
    node_ids: Vec<String>,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .delete_pages(&tab_id, &node_ids)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn duplicate_pages(
    state: State<'_, AppState>,
    tab_id: String,
    node_ids: Vec<String>,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .duplicate_pages(&tab_id, &node_ids)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn split_at_page(
    state: State<'_, AppState>,
    tab_id: String,
    after_index: usize,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .split_at_page(&tab_id, after_index)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn split_by_range(
    state: State<'_, AppState>,
    tab_id: String,
    range_expr: String,
    keep_in_source: bool,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .split_by_range(&tab_id, &range_expr, keep_in_source)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn add_layer(
    state: State<'_, AppState>,
    tab_id: String,
    node_id: String,
    layer: EditLayer,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .add_layer(&tab_id, &node_id, layer)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn remove_layer(
    state: State<'_, AppState>,
    tab_id: String,
    node_id: String,
    layer_id: String,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .remove_layer(&tab_id, &node_id, &layer_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn clear_page_layers(
    state: State<'_, AppState>,
    tab_id: String,
    node_id: String,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .clear_page_layers(&tab_id, &node_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn scan_tab_pii(
    state: State<'_, AppState>,
    tab_id: String,
) -> Result<Vec<PiiMatch>, String> {
    let id = tab_id.clone();
    on_detached_tab(state, &tab_id, move |s| s.scan_tab_pii(&id)).await
}

#[tauri::command]
fn apply_pii_layers(
    state: State<'_, AppState>,
    tab_id: String,
    matches: Vec<PiiMatch>,
    use_mosaic: bool,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .apply_pii_layers(&tab_id, &matches, use_mosaic)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn undo(state: State<'_, AppState>) -> WorkspaceSnapshot {
    state.session.lock().undo()
}

#[tauri::command]
fn redo(state: State<'_, AppState>) -> WorkspaceSnapshot {
    state.session.lock().redo()
}

#[tauri::command]
fn clear_workspace(state: State<'_, AppState>) -> WorkspaceSnapshot {
    state.session.lock().clear_workspace()
}

#[tauri::command]
fn set_prefer_native_com(state: State<'_, AppState>, prefer: bool) -> WorkspaceSnapshot {
    let mut s = state.session.lock();
    s.set_prefer_native_com(prefer);
    s.snapshot()
}

#[tauri::command]
fn set_image_margin_mm(state: State<'_, AppState>, margin_mm: f32) -> WorkspaceSnapshot {
    let mut s = state.session.lock();
    s.set_image_margin_mm(margin_mm);
    s.snapshot()
}

#[tauri::command]
fn set_pages_role(
    state: State<'_, AppState>,
    tab_id: String,
    node_ids: Vec<String>,
    role: PageRole,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .set_pages_role(&tab_id, &node_ids, role)
        .map_err(|e| e.to_string())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn place_evidence_stamp(
    state: State<'_, AppState>,
    tab_id: String,
    node_id: String,
    prefix: String,
    number: u32,
    sub_number: Option<String>,
    color_hex: String,
    font_size_pt: f32,
    right_margin_mm: f32,
    locked: bool,
    append_multiple: bool,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .place_evidence_stamp(
            &tab_id,
            &node_id,
            prefix,
            number,
            sub_number,
            color_hex,
            font_size_pt,
            right_margin_mm,
            locked,
            append_multiple,
        )
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn update_evidence_stamp(
    state: State<'_, AppState>,
    tab_id: String,
    node_id: String,
    layer_id: String,
    prefix: String,
    number: u32,
    sub_number: Option<String>,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .update_evidence_stamp(&tab_id, &node_id, &layer_id, prefix, number, sub_number)
        .map_err(|e| e.to_string())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn auto_number_evidence(
    state: State<'_, AppState>,
    tab_id: String,
    prefix: String,
    start_number: u32,
    color_hex: String,
    font_size_pt: f32,
    right_margin_mm: f32,
    every_page: bool,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .auto_number_evidence(
            &tab_id,
            prefix,
            start_number,
            color_hex,
            font_size_pt,
            right_margin_mm,
            every_page,
        )
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn paste_copied_page(
    state: State<'_, AppState>,
    source_tab_id: String,
    source_node_id: String,
    target_tab_id: String,
    after_index: Option<usize>,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .paste_copied_page(&source_tab_id, &source_node_id, &target_tab_id, after_index)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn export_tab(
    app: tauri::AppHandle,
    tab_id: String,
    options: ExportOptions,
) -> Result<ExportReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let _saving = state.save_lock.lock();
        back_up_open_sources(&state, &tab_id, &options.output_path)?;
        let saved = state.session.lock().detach_tab(&tab_id)?;
        let report = saved.write_active_tab(&options)?;
        state
            .session
            .lock()
            .finish_export(&saved, &options, &report);
        Ok::<_, superpdf_core::SuperPdfError>(report)
    })
    .await
    .map_err(|e| format!("PDF 저장 작업 오류: {e}"))?
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn export_tab_pngs(
    state: State<'_, AppState>,
    tab_id: String,
    output_dir: String,
    width_px: u32,
) -> Result<Vec<String>, String> {
    let id = tab_id.clone();
    let files = on_detached_tab(state, &tab_id, move |s| {
        s.export_tab_pages_as_pngs(&id, Path::new(&output_dir), width_px)
    })
    .await?;
    Ok(files
        .into_iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect())
}

#[tauri::command]
async fn extract_tab_text(state: State<'_, AppState>, tab_id: String) -> Result<String, String> {
    let id = tab_id.clone();
    on_detached_tab(state, &tab_id, move |s| s.extract_tab_all_text(&id)).await
}

#[tauri::command]
fn reverse_pages(state: State<'_, AppState>, tab_id: String) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .reverse_pages(&tab_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn search_tab_text(
    state: State<'_, AppState>,
    tab_id: String,
    query: String,
) -> Result<Vec<SearchHit>, String> {
    let id = tab_id.clone();
    on_detached_tab(state, &tab_id, move |s| s.search_tab_text(&id, &query)).await
}

#[tauri::command]
async fn get_tab_bookmarks(
    state: State<'_, AppState>,
    tab_id: String,
) -> Result<Vec<BookmarkItem>, String> {
    let id = tab_id.clone();
    on_detached_tab(state, &tab_id, move |s| s.get_tab_bookmarks(&id)).await
}

#[tauri::command]
async fn navigate_sibling_image(
    app: tauri::AppHandle,
    tab_id: String,
    delta: i32,
) -> Result<WorkspaceSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let shown = state.session.lock().viewer_image(&tab_id);
        let Some(shown) = shown else {
            return Ok(state.session.lock().snapshot());
        };
        let next = shown.step(delta)?;
        let snapshot = state.session.lock().show_next_image(&tab_id, &shown, next);
        Ok::<_, superpdf_core::SuperPdfError>(snapshot)
    })
    .await
    .map_err(|e| format!("이미지 이동 작업 오류: {e}"))?
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn paste_os_clipboard_files(
    state: State<'_, AppState>,
    mode: String,
    insert_at: Option<usize>,
) -> Result<Option<WorkspaceSnapshot>, String> {
    let paths = win_platform::read_clipboard_file_paths();
    if paths.is_empty() {
        return Ok(None);
    }
    let target = match mode.as_str() {
        "new_tab" => DropTargetMode::NewTab,
        "merge_at" => DropTargetMode::MergeAt(insert_at.unwrap_or(0)),
        _ => DropTargetMode::MergeEnd,
    };
    let path_bufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let tab_id = state.session.lock().active_tab_id();
    let (cache_dir, prefer_com, margin_mm, renderer) = state.session.lock().ingest_params();
    let prepared = tauri::async_runtime::spawn_blocking(move || {
        prepare_ingest_files(&path_bufs, &cache_dir, prefer_com, margin_mm, &renderer)
    })
    .await
    .map_err(|e| format!("클립보드 파일 처리 오류: {e}"))?
    .map_err(|e| e.to_string())?;

    state
        .session
        .lock()
        .commit_to_tab(tab_id.as_deref(), prepared, target)
        .map(Some)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_save_dir(state: State<'_, AppState>, tab_id: String) -> Option<String> {
    let session = state.session.lock();
    let dir = session.save_dir(&tab_id)?;
    Some(dir.to_string_lossy().into_owned())
}

#[tauri::command]
async fn get_image_metadata(
    state: State<'_, AppState>,
    tab_id: String,
    node_id: String,
) -> Result<ImageDetailedInfo, String> {
    let img_path = {
        let guard = state.session.lock();
        guard
            .resolve_page_original_image_path(&tab_id, &node_id)
            .ok_or_else(|| "원본 이미지 파일을 찾을 수 없습니다.".to_string())?
    };
    tauri::async_runtime::spawn_blocking(move || inspect_image_detailed(&img_path))
        .await
        .map_err(|e| format!("이미지 정보 분석 오류: {e}"))?
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn delete_sibling_image(
    app: tauri::AppHandle,
    tab_id: String,
) -> Result<WorkspaceSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let shown = state.session.lock().deletable_viewer_image(&tab_id)?;
        let next = shown.delete_and_step(win_platform::move_file_to_recycle_bin)?;
        let snapshot = state
            .session
            .lock()
            .finish_image_delete(&tab_id, &shown, next);
        Ok::<_, superpdf_core::SuperPdfError>(snapshot)
    })
    .await
    .map_err(|e| format!("이미지 삭제 작업 오류: {e}"))?
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn reveal_image_in_explorer(
    state: State<'_, AppState>,
    tab_id: String,
    node_id: String,
) -> Result<(), String> {
    let img_path = {
        let guard = state.session.lock();
        guard
            .resolve_page_original_image_path(&tab_id, &node_id)
            .ok_or_else(|| "원본 이미지 파일을 찾을 수 없습니다.".to_string())?
    };
    win_platform::reveal_file_in_explorer(&img_path)
}

fn persist_main_window_state(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let hwnd = state.main_hwnd.load(Ordering::SeqCst);
    if hwnd == 0 {
        return;
    }
    let base_dir = app
        .path()
        .app_local_data_dir()
        .unwrap_or_else(|_| resolve_local_data_dir());
    win_platform::save_window_state_for_hwnd(hwnd, &base_dir);
}

#[tauri::command]
fn hide_to_tray(app: tauri::AppHandle) {
    hide_main_window_to_tray(&app);
}

#[tauri::command]
fn is_autostart_tray_enabled() -> bool {
    win_platform::is_autostart_tray_enabled()
}

#[tauri::command]
fn set_autostart_tray_enabled(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<bool, String> {
    let actual = win_platform::set_autostart_tray_enabled(enabled)?;
    if let Some(item) = state.tray_autostart_item.lock().as_ref() {
        let _ = item.set_checked(actual);
    }
    let _ = app.emit("superpdf://autostart-changed", actual);
    Ok(actual)
}

#[tauri::command]
async fn trim_memory_now(app: tauri::AppHandle) -> Result<MemoryTrimReport, String> {
    tauri::async_runtime::spawn_blocking(move || trim_app_memory_internal(&app))
        .await
        .map_err(|e| format!("메모리 정리 작업 오류: {e}"))
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    wait_for_running_save(&app);
    persist_main_window_state(&app);
    apply_silent_staged_update_on_exit(&app);
    app.exit(0);
}

#[tauri::command]
fn is_default_viewer_registered() -> bool {
    win_platform::is_default_viewer_registered()
}

#[tauri::command]
fn register_default_viewer(open_settings: bool) -> Result<String, String> {
    win_platform::register_windows_default_viewer(open_settings)
}

#[tauri::command]
fn unregister_default_viewer() -> Result<String, String> {
    win_platform::unregister_windows_default_viewer()
}

#[tauri::command]
fn open_windows_default_apps() -> Result<(), String> {
    win_platform::open_windows_default_apps()
}

#[tauri::command]
fn list_stamps(state: State<'_, AppState>) -> Vec<RegisteredStamp> {
    state.session.lock().list_stamps()
}

#[tauri::command]
fn register_stamp_from_file(
    state: State<'_, AppState>,
    path: String,
    name: Option<String>,
    remove_white_bg: bool,
    default_size_mm: f32,
) -> Result<RegisteredStamp, String> {
    state
        .session
        .lock()
        .register_stamp_from_file(&PathBuf::from(path), name, remove_white_bg, default_size_mm)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn register_stamp_from_bytes(
    state: State<'_, AppState>,
    base64_data: String,
    name: String,
    remove_white_bg: bool,
    default_size_mm: f32,
) -> Result<RegisteredStamp, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_data)
        .map_err(|e| format!("도장 이미지 디코딩 실패: {e}"))?;
    state
        .session
        .lock()
        .register_stamp_from_bytes(&bytes, name, remove_white_bg, default_size_mm)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_stamp(state: State<'_, AppState>, stamp_id: String) -> Result<Vec<RegisteredStamp>, String> {
    state
        .session
        .lock()
        .delete_stamp(&stamp_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_app_version() -> String {
    updater::CURRENT_VERSION.to_string()
}

#[tauri::command]
async fn check_github_update() -> Result<updater::UpdateInfo, String> {
    tauri::async_runtime::spawn_blocking(updater::check_github_update)
        .await
        .map_err(|e| format!("업데이트 확인 작업 오류: {e}"))?
}

#[tauri::command]
async fn stage_github_update(
    app: tauri::AppHandle,
    version: String,
    asset_url: String,
    asset_name: String,
    asset_size_bytes: u64,
    install_kind: String,
) -> Result<updater::StagedUpdate, String> {
    let app_clone = app.clone();
    let staged = tauri::async_runtime::spawn_blocking(move || {
        let mut last_emit = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or_else(std::time::Instant::now);
        let mut last_pct: u8 = 255;

        let staged = updater::stage_release_asset(
            &version,
            &asset_url,
            &asset_name,
            asset_size_bytes,
            &install_kind,
            |downloaded, total| {
                let pct = if total > 0 {
                    ((downloaded.saturating_mul(100)) / total).min(100) as u8
                } else {
                    0
                };
                let now = std::time::Instant::now();
                if pct != last_pct
                    || now.duration_since(last_emit).as_millis() >= 200
                    || downloaded == total
                {
                    last_pct = pct;
                    last_emit = now;
                    let _ = app_clone.emit(
                        "superpdf://update-progress",
                        updater::UpdateProgress {
                            stage: "downloading".into(),
                            downloaded_bytes: downloaded,
                            total_bytes: total,
                            percent: pct,
                            message: format!("백그라운드 업데이트 다운로드 중... ({pct}%)"),
                        },
                    );
                }
            },
        )?;

        let _ = app_clone.emit(
            "superpdf://update-progress",
            updater::UpdateProgress {
                stage: "ready".into(),
                downloaded_bytes: asset_size_bytes,
                total_bytes: asset_size_bytes,
                percent: 100,
                message: if staged.silent_capable {
                    format!("v{} 준비 완료 — 재시작 시 자동 적용됩니다", staged.version)
                } else {
                    format!("v{} 다운로드 완료 — 클릭하여 업그레이드하세요", staged.version)
                },
            },
        );
        Ok::<updater::StagedUpdate, String>(staged)
    })
    .await
    .map_err(|e| format!("백그라운드 업데이트 준비 오류: {e}"))??;

    if let Some(state) = app.try_state::<AppState>() {
        *state.staged_update.lock() = Some(staged.clone());
    }
    Ok(staged)
}

fn collect_open_relaunch_files(app: &tauri::AppHandle) -> Vec<PathBuf> {
    app.try_state::<AppState>()
        .map(|st| st.session.lock().open_original_file_paths())
        .unwrap_or_default()
}

fn schedule_fast_exit_for_update(app: tauri::AppHandle, delay_ms: u64) {
    std::thread::spawn(move || {
        wait_for_running_save(&app);
        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        app.exit(0);
        // Safety net: if WebView2 delays teardown, guarantee exit so the applier never stalls
        std::thread::sleep(std::time::Duration::from_millis(1500));
        std::process::exit(0);
    });
}

#[tauri::command]
fn apply_staged_update_now(app: tauri::AppHandle, relaunch: bool) -> Result<bool, String> {
    let maybe_staged = app
        .try_state::<AppState>()
        .and_then(|st| st.staged_update.lock().take())
        .or_else(updater::load_ready_pending_update_for_current_exe);
    let Some(staged) = maybe_staged else {
        return Ok(false);
    };
    if relaunch {
        persist_main_window_state(&app);
    let open_files = collect_open_relaunch_files(&app);
        updater::save_relaunch_args(&open_files);
    }
    persist_main_window_state(&app);
    win_platform::disable_single_instance_handoff();
    updater::launch_update_applier(
        &staged.asset_path,
        &staged.install_kind,
        true,
        relaunch,
        &staged.version,
    )?;
    schedule_fast_exit_for_update(app, 200);
    Ok(true)
}

#[tauri::command]
async fn download_and_apply_update(
    app: tauri::AppHandle,
    asset_url: String,
    asset_name: String,
    install_kind: String,
) -> Result<String, String> {
    persist_main_window_state(&app);
    let open_files = collect_open_relaunch_files(&app);
    let cached_staged = app
        .try_state::<AppState>()
        .and_then(|st| {
            let mut guard = st.staged_update.lock();
            if guard
                .as_ref()
                .map(|s| s.asset_name == asset_name && s.asset_path.exists())
                .unwrap_or(false)
            {
                guard.take()
            } else {
                None
            }
        })
        .or_else(|| {
            updater::load_ready_pending_update_for_current_exe()
                .filter(|s| s.asset_name == asset_name && s.asset_path.exists())
        });

    let downloaded_path = if let Some(staged) = cached_staged {
        let _ = app.emit(
            "superpdf://update-progress",
            updater::UpdateProgress {
                stage: "applying".into(),
                downloaded_bytes: 0,
                total_bytes: 0,
                percent: 100,
                message: "준비된 업데이트를 즉시 적용하고 다시 실행합니다...".into(),
            },
        );
        win_platform::disable_single_instance_handoff();
        updater::save_relaunch_args(&open_files);
        updater::launch_update_applier(
            &staged.asset_path,
            &staged.install_kind,
            true,
            true,
            &staged.version,
        )?;
        staged.asset_path
    } else {
        let app_clone = app.clone();
        let kind_clone = install_kind.clone();
        let relaunch_files = open_files.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let mut last_emit = std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(std::time::Instant::now);
            let mut last_pct: u8 = 255;

            let path =
                updater::download_release_asset(&asset_url, &asset_name, |downloaded, total| {
                    let pct = if total > 0 {
                        ((downloaded.saturating_mul(100)) / total).min(100) as u8
                    } else {
                        0
                    };
                    let now = std::time::Instant::now();
                    if pct != last_pct
                        || now.duration_since(last_emit).as_millis() >= 120
                        || downloaded == total
                    {
                        last_pct = pct;
                        last_emit = now;
                        let _ = app_clone.emit(
                            "superpdf://update-progress",
                            updater::UpdateProgress {
                                stage: "downloading".into(),
                                downloaded_bytes: downloaded,
                                total_bytes: total,
                                percent: pct,
                                message: format!("다운로드 중... ({pct}%)"),
                            },
                        );
                    }
                })?;

            let _ = app_clone.emit(
                "superpdf://update-progress",
                updater::UpdateProgress {
                    stage: "applying".into(),
                    downloaded_bytes: 0,
                    total_bytes: 0,
                    percent: 100,
                    message: if kind_clone == "portable" {
                        "업데이트 적용 후 SuperPDF를 자동으로 다시 실행합니다...".into()
                    } else {
                        "업그레이드 적용 후 SuperPDF를 자동으로 다시 실행합니다...".into()
                    },
                },
            );

            win_platform::disable_single_instance_handoff();
            updater::save_relaunch_args(&relaunch_files);
            updater::launch_update_applier(&path, &kind_clone, true, true, "")?;
            Ok::<PathBuf, String>(path)
        })
        .await
        .map_err(|e| format!("업데이트 적용 작업 오류: {e}"))??
    };

    schedule_fast_exit_for_update(app, 250);

    Ok(downloaded_path.to_string_lossy().to_string())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn export_selected_pages(
    app: tauri::AppHandle,
    tab_id: String,
    node_ids: Vec<String>,
    format: ExportDocFormat,
    output_path: String,
    strip_metadata: bool,
    normalize_a4: bool,
    compression: CompressionPreset,
    corporate_footer: Option<CorporateFooter>,
) -> Result<SelectedExportReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let output_path = PathBuf::from(output_path);
        if format == ExportDocFormat::Pdf {
            back_up_open_sources(&state, &tab_id, &output_path)?;
        }
        let job = state.session.lock().prepare_selected_pages_export(
            &tab_id,
            &node_ids,
            format,
            output_path,
            strip_metadata,
            normalize_a4,
            compression,
            corporate_footer,
        )?;
        run_selected_pages_export(job)
    })
    .await
    .map_err(|e| format!("선택 페이지 내보내기 작업 오류: {e}"))?
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_printers() -> Vec<win_print::PrinterInfo> {
    win_print::list_windows_printers()
}

#[tauri::command]
async fn open_printer_properties(
    state: State<'_, AppState>,
    printer_name: String,
    existing_devmode_b64: Option<String>,
) -> Result<Option<win_print::PrinterDevModeResult>, String> {
    let owner_hwnd = state.main_hwnd.load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        win_print::open_native_printer_properties(
            owner_hwnd,
            &printer_name,
            existing_devmode_b64.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("프린터 속성 창 오류: {e}"))?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn print_tab(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    tab_id: String,
    page_indices: Vec<usize>,
    printer_name: String,
    copies: u32,
    collate: bool,
    orientation: String,
    scale_mode: String,
    grayscale: bool,
    duplex: String,
    devmode_b64: Option<String>,
    corporate_footer: Option<superpdf_core::CorporateFooter>,
) -> Result<win_print::PrintReport, String> {
    if page_indices.is_empty() {
        return Err("인쇄할 페이지가 없습니다.".into());
    }
    let renderer = state.session.lock().renderer();
    let id = tab_id.clone();
    let (temp_pdf_path, doc_title, _dims) = on_detached_tab(state, &tab_id, move |s| {
        s.export_pages_subset_to_temp_pdf(&id, &page_indices, corporate_footer)
    })
    .await?;

    let spec = win_print::PrintJobSpec {
        printer_name,
        doc_title,
        copies,
        collate,
        orientation,
        scale_mode,
        grayscale,
        duplex,
        devmode_b64,
        output_file: None,
    };

    let app_clone = app.clone();
    let res = tauri::async_runtime::spawn_blocking(move || {
        let result =
            win_print::print_pdf_to_windows_printer(&temp_pdf_path, &renderer, &spec, |cur, tot| {
                let _ = app_clone.emit(
                    "superpdf://print-progress",
                    win_print::PrintProgress {
                        current: cur,
                        total: tot,
                        message: if cur == 0 {
                            format!("인쇄 준비 중... (총 {tot}쪽)")
                        } else {
                            format!("프린터로 전송 중... ({cur} / {tot}쪽)")
                        },
                    },
                );
            });
        renderer.evict_document(&temp_pdf_path);
        let _ = std::fs::remove_file(&temp_pdf_path);
        result
    })
    .await
    .map_err(|e| format!("인쇄 작업 오류: {e}"))?;

    res
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    updater::open_github_url(&url)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClipboardCopyResult {
    width_px: u32,
    height_px: u32,
    clipboard_seq: u32,
}

#[tauri::command]
fn get_clipboard_sequence_number() -> u32 {
    win_platform::get_clipboard_sequence_number()
}

#[tauri::command]
async fn copy_page_image_to_clipboard(
    state: State<'_, AppState>,
    tab_id: String,
    node_id: String,
    width_px: u32,
    crop: Option<NormalizedRect>,
) -> Result<ClipboardCopyResult, String> {
    let (node, pdf_path, stamps_dir, renderer) = state
        .session
        .lock()
        .page_render_inputs(&tab_id, &node_id)
        .map_err(|e| e.to_string())?;

    tauri::async_runtime::spawn_blocking(move || {
        let (rgb, w, h) = superpdf_core::pdf_ops::render_composited_page_rgb(
            &node,
            &pdf_path,
            width_px,
            crop,
            &renderer,
            Some(&stamps_dir),
        )
        .map_err(|e| e.to_string())?;
        let png = superpdf_core::render::encode_rgb_to_png(&rgb, w, h)
            .map_err(|e| e.to_string())?;
        let seq = win_platform::write_clipboard_rgb_image(&rgb, w, h, &png)?;
        Ok::<ClipboardCopyResult, String>(ClipboardCopyResult {
            width_px: w,
            height_px: h,
            clipboard_seq: seq,
        })
    })
    .await
    .map_err(|e| format!("클립보드 복사 작업 오류: {e}"))?
}

#[tauri::command]
async fn render_page_png_base64(
    state: State<'_, AppState>,
    tab_id: String,
    node_id: String,
    width_px: u32,
) -> Result<String, String> {
    let (node, pdf_path, stamps_dir, renderer) = state
        .session
        .lock()
        .page_render_inputs(&tab_id, &node_id)
        .map_err(|e| e.to_string())?;
    let (png, _, _) = tauri::async_runtime::spawn_blocking(move || {
        superpdf_core::pdf_ops::render_composited_page_png(
            &node,
            &pdf_path,
            width_px,
            None,
            &renderer,
            Some(&stamps_dir),
        )
    })
    .await
    .map_err(|e| format!("렌더링 작업 오류: {e}"))?
    .map_err(|e| e.to_string())?;

    Ok(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    ))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 0. Native Win32 Update Applier Mode (`SuperPDF_Updater_<pid>.exe --apply-update-job <job.json>`):
    //    Runs at T=1ms with a native Win32 progress bar window (ZERO PowerShell / ZERO WebView2)!
    {
        let mut raw_args = std::env::args_os().skip(1);
        while let Some(arg) = raw_args.next() {
            if arg == "--apply-update-job" {
                if let Some(job_path) = raw_args.next() {
                    updater::run_native_update_applier(Path::new(&job_path));
                }
                return;
            }
        }
    }

    // 1. Parse CLI arguments at T=0ms (before Tauri / WebView2 / PDFium even start!)
    let mut allow_new_window = false;
    let mut is_update_relaunch = false;
    let mut start_in_tray = false;
    let mut cli_files: Vec<PathBuf> = Vec::new();
    for arg in std::env::args_os().skip(1) {
        if arg == "--new-window" {
            allow_new_window = true;
            continue;
        }
        if arg == "--relaunch-focus" {
            is_update_relaunch = true;
            continue;
        }
        if arg == "--tray" {
            start_in_tray = true;
            continue;
        }
        let p = PathBuf::from(&arg);
        if p.is_file() {
            cli_files.push(p);
        }
    }

    let boot_hidden_in_tray = start_in_tray && cli_files.is_empty();

    // 1.5. If a native update applier is ALREADY running right now (e.g. user clicked SuperPDF
    //      immediately after closing it while WebView2 was still tearing down), hand off to the
    //      active applier BEFORE touching the dying process's single-instance Named Pipe!
    if !is_update_relaunch && updater::try_handoff_to_active_applier(&cli_files) {
        return;
    }

    // 2. Ultra-fast (< 0.5ms) Win32 Named Pipe Single-Instance handoff:
    //    - If launched with `--tray` and an instance is already running, exit silently without popping it up.
    //    - Otherwise forward files/focus to the running instance (waking from system tray in ~40ms!).
    if !allow_new_window {
        if boot_hidden_in_tray {
            if win_platform::is_existing_instance_running() || !win_platform::claim_main_instance(0)
            {
                return;
            }
        } else if win_platform::forward_to_main_instance(&cli_files) {
            return;
        }
    }

    // 2.5. Zero-click submarine patch on restart:
    //      If a verified newer update was pre-staged in background (or an exit applier is mid-flight),
    //      apply it via native progress UI and auto-relaunch with `cli_files`!
    if is_update_relaunch {
        updater::cleanup_obsolete_updater_artifacts_delayed();
    } else if updater::try_apply_pending_update_on_startup(&cli_files) {
        return;
    }

    // 3. On cold launch with PDF/Image CLI args, spawn the native Win32 instant preview window
    //    at T=1ms AND pre-load PDFium + Page 1 in parallel with WebView2 initialization!
    let fast_cli_files: Vec<PathBuf> = cli_files
        .iter()
        .filter(|p| is_fast_preview_file(p))
        .cloned()
        .collect();
    let deferred_cli_files: Vec<PathBuf> = cli_files
        .iter()
        .filter(|p| !is_fast_preview_file(p))
        .cloned()
        .collect();
    let use_instant_preview = !fast_cli_files.is_empty();

    let early_base_dir = resolve_local_data_dir();
    let saved_window_state = win_platform::load_saved_window_state(&early_base_dir);

    if use_instant_preview {
        let win_title = fast_cli_files
            .last()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .map(|n| format!("{n} — SuperPDF"))
            .unwrap_or_else(|| "SuperPDF — 초경량 PDF 편집기 · 퀵 뷰어".into());
        instant_preview::spawn_instant_window(&win_title, saved_window_state);
    }

    let early_fast_files = fast_cli_files.clone();
    let early_boot_handle = std::thread::Builder::new()
        .name("superpdf-early-boot".into())
        .spawn(move || {
            let mut search_dirs = Vec::new();
            if let Some(runtime_dir) = ensure_embedded_pdfium_in(&early_base_dir) {
                search_dirs.push(runtime_dir);
            }
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    search_dirs.push(dir.to_path_buf());
                    search_dirs.push(dir.join("resources"));
                }
            }

            let renderer = if boot_hidden_in_tray {
                // Lazy PDFium binding on `--tray` boot: avoids loading 16MB pdfium.dll until a document opens!
                Arc::new(PdfRenderer::new_lazy(&search_dirs))
            } else {
                Arc::new(PdfRenderer::new(&search_dirs))
            };
            let cache_dir = std::env::temp_dir().join("superpdf_cache");
            let stamps_dir = early_base_dir.join("stamps");

            // Auto-migrate previously registered stamps from legacy in.cheong.superdf if present
            if !stamps_dir.exists() {
                if let Some(parent) = stamps_dir.parent().and_then(|p| p.parent()) {
                    let legacy_stamps = parent.join("in.cheong.superdf").join("stamps");
                    if legacy_stamps.is_dir() {
                        let _ = std::fs::create_dir_all(&stamps_dir);
                        if let Ok(entries) = std::fs::read_dir(&legacy_stamps) {
                            for entry in entries.flatten() {
                                let src = entry.path();
                                if src.is_file() {
                                    if let Some(name) = src.file_name() {
                                        let _ = std::fs::copy(&src, stamps_dir.join(name));
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Prepare fast PDF/Image files and immediately paint Page 1 onto the native Win32 preview!
            let mut prepped_tabs = Vec::new();
            for path in &early_fast_files {
                let prepared = prepare_ingest_files(
                    std::slice::from_ref(path),
                    &cache_dir,
                    true,
                    superpdf_core::convert::image_conv::DEFAULT_IMAGE_MARGIN_MM,
                    &renderer,
                );
                prepped_tabs.push((path, prepared));
            }

            // Paint Page 1 of the active (last) document immediately at T ≈ 80-180ms!
            if use_instant_preview {
                let opened = prepped_tabs.iter().filter_map(|(_, p)| p.as_ref().ok());
                if let Some(active_prep) = opened.last().and_then(|v| v.first()) {
                    if renderer.is_available() && active_prep.page_count > 0 {
                        if let Ok(bmp) = renderer.render_page_bmp(
                            &active_prep.conv.pdf_path,
                            0,
                            0,
                            PREVIEW_RENDER_WIDTH,
                        ) {
                            instant_preview::set_page_frame(bmp);
                        }
                    }
                }
            }

            let mut session =
                WorkspaceSession::with_renderer_and_stamps_dir(cache_dir, stamps_dir, renderer);
            for (path, prepared) in prepped_tabs {
                session.open_in_new_tab(path, prepared);
            }
            session
        })
        .ok();

    let early_slot = Mutex::new(early_boot_handle);
    let deferred_slot = Mutex::new(deferred_cli_files);

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let main_hwnd: isize = {
                #[cfg(target_os = "windows")]
                {
                    app.get_webview_window("main")
                        .and_then(|w| w.hwnd().ok())
                        .map(|h| h.0 as isize)
                        .unwrap_or(0)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    0
                }
            };

            // Join the parallel early-boot thread (for PDFs it already finished long before WebView2!)
            let session = early_slot
                .lock()
                .take()
                .and_then(|h| h.join().ok())
                .unwrap_or_else(|| {
                    let base_dir = app
                        .path()
                        .app_local_data_dir()
                        .unwrap_or_else(|_| resolve_local_data_dir());
                    let mut search_dirs = Vec::new();
                    if let Some(runtime_dir) = ensure_embedded_pdfium_in(&base_dir) {
                        search_dirs.push(runtime_dir);
                    }
                    if let Ok(res_dir) = app.path().resource_dir() {
                        search_dirs.push(res_dir.clone());
                        search_dirs.push(res_dir.join("resources"));
                    }
                    let cache_dir = std::env::temp_dir().join("superpdf_cache");
                    let stamps_dir = base_dir.join("stamps");
                    WorkspaceSession::with_stamps_dir(cache_dir, stamps_dir, &search_dirs)
                });

            let render_worker = PriorityRenderWorker::spawn();

            app.manage(AppState {
                session: Mutex::new(session),
                staged_update: Mutex::new(None),
                render_worker,
                main_hwnd: AtomicIsize::new(main_hwnd),
                hidden_in_tray: AtomicBool::new(boot_hidden_in_tray),
                has_shown_once: AtomicBool::new(!boot_hidden_in_tray),
                tray_autostart_item: Mutex::new(None),
                save_lock: Mutex::new(()),
                open_update_queued: AtomicBool::new(false),
                open_update_shows_window: AtomicBool::new(false),
                last_open_update: Mutex::new(None),
            });

            // Build native Windows System Tray icon + right-click menu
            {
                let autostart_now = win_platform::is_autostart_tray_enabled();
                let open_item =
                    MenuItem::with_id(app, "tray_open", "SuperPDF 열기", true, None::<&str>)?;
                let autostart_item = CheckMenuItem::with_id(
                    app,
                    "tray_autostart",
                    "부팅 시 트레이로 자동 실행",
                    true,
                    autostart_now,
                    None::<&str>,
                )?;
                let sep1 = PredefinedMenuItem::separator(app)?;
                let trim_item =
                    MenuItem::with_id(app, "tray_trim", "메모리 정리", true, None::<&str>)?;
                let sep2 = PredefinedMenuItem::separator(app)?;
                let quit_item =
                    MenuItem::with_id(app, "tray_quit", "완전 종료", true, None::<&str>)?;
                let menu = Menu::with_items(
                    app,
                    &[
                        &open_item,
                        &autostart_item,
                        &sep1,
                        &trim_item,
                        &sep2,
                        &quit_item,
                    ],
                )?;

                *app.state::<AppState>().tray_autostart_item.lock() = Some(autostart_item);

                let mut tray_builder = TrayIconBuilder::with_id("superpdf-tray")
                    .tooltip("SuperPDF — 초경량 PDF 편집기 · 퀵 뷰어")
                    .menu(&menu)
                    .show_menu_on_left_click(false)
                    .on_tray_icon_event(|tray, event| match event {
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                        | TrayIconEvent::DoubleClick {
                            button: MouseButton::Left,
                            ..
                        } => {
                            show_main_window_from_tray(tray.app_handle());
                        }
                        _ => {}
                    })
                    .on_menu_event(|app_handle, event| match event.id.as_ref() {
                        "tray_open" => {
                            show_main_window_from_tray(app_handle);
                        }
                        "tray_autostart" => {
                            let next_val = !win_platform::is_autostart_tray_enabled();
                            if let Ok(actual) = win_platform::set_autostart_tray_enabled(next_val) {
                                if let Some(st) = app_handle.try_state::<AppState>() {
                                    if let Some(item) = st.tray_autostart_item.lock().as_ref() {
                                        let _ = item.set_checked(actual);
                                    }
                                }
                                let _ = app_handle.emit("superpdf://autostart-changed", actual);
                            }
                        }
                        "tray_trim" => {
                            let handle = app_handle.clone();
                            std::thread::spawn(move || {
                                let _ = trim_app_memory_internal(&handle);
                            });
                        }
                        "tray_quit" => {
                            wait_for_running_save(app_handle);
                            let has_dirty = app_handle
                                .try_state::<AppState>()
                                .map(|st| st.session.lock().has_unsaved_changes())
                                .unwrap_or(false);
                            if has_dirty {
                                show_main_window_from_tray(app_handle);
                                let _ = app_handle.emit("superpdf://close-requested", ());
                            } else {
                                persist_main_window_state(app_handle);
                                apply_silent_staged_update_on_exit(app_handle);
                                app_handle.exit(0);
                            }
                        }
                        _ => {}
                    });

                if let Some(icon) = app.default_window_icon().cloned() {
                    tray_builder = tray_builder.icon(icon);
                }
                let _ = tray_builder.build(app)?;
            }

            // Start Win32 Named Pipe Single-Instance server for instant (~40-80ms) warm file opens!
            let ipc_app = app.handle().clone();
            win_platform::start_single_instance_server(move |incoming_paths| {
                if !incoming_paths.is_empty() {
                    open_in_new_tabs(&ipc_app, &incoming_paths, true);
                } else if !instant_preview::is_active() {
                    show_main_window_from_tray(&ipc_app);
                }
            });

            let watching_app = app.handle().clone();
            std::thread::spawn(move || {
                // Another copy of the program may still need what it made days ago
                #[cfg(target_os = "windows")]
                if std::env::current_exe()
                    .is_ok_and(|exe| updater::find_pids_for_exe(&exe).is_empty())
                {
                    let cache_dir = watching_app
                        .state::<AppState>()
                        .session
                        .lock()
                        .ingest_params()
                        .0;
                    superpdf_core::session::remove_old_copies(&cache_dir);
                }
                follow_changed_files(watching_app)
            });

            // Handle any slow Office CLI files (HWP/HWPX/DOCX) asynchronously without blocking startup
            let deferred = std::mem::take(&mut *deferred_slot.lock());
            if !deferred.is_empty() {
                let def_app = app.handle().clone();
                std::thread::spawn(move || open_in_new_tabs(&def_app, &deferred, false));
            }

            if boot_hidden_in_tray {
                // Started at Windows boot with `--tray`: keep main window hidden and trim working set
                // once WebView2 settles so tray-resident RAM footprint stays minimal.
                if let Some(st) = saved_window_state {
                    win_platform::apply_saved_window_bounds(main_hwnd, st);
                }
                let trim_app = app.handle().clone();
                std::thread::spawn(move || {
                    for delay_ms in [1800u64, 4500u64] {
                        std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                        if trim_app
                            .try_state::<AppState>()
                            .map(|st| st.hidden_in_tray.load(Ordering::SeqCst))
                            .unwrap_or(false)
                        {
                            let _ = trim_app_memory_internal(&trim_app);
                        } else {
                            break;
                        }
                    }
                });
            } else if use_instant_preview {
                // Failsafe timer: if WebView2 somehow takes > 4s, still reveal the main window cleanly.
                let fallback_app = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(4));
                    if instant_preview::is_active() {
                        if let Some(state) = fallback_app.try_state::<AppState>() {
                            instant_preview::handoff_to_tauri_window(
                                state.main_hwnd.load(Ordering::SeqCst),
                            );
                        }
                    }
                });
            } else if let Some(win) = app.get_webview_window("main") {
                let restore_state = saved_window_state.or_else(|| {
                    let base_dir = app
                        .path()
                        .app_local_data_dir()
                        .unwrap_or_else(|_| resolve_local_data_dir());
                    win_platform::load_saved_window_state(&base_dir)
                });
                if let Some(st) = restore_state {
                    win_platform::apply_saved_window_bounds(main_hwnd, st);
                    if st.maximized {
                        win_platform::show_hwnd_maximized(main_hwnd);
                    } else {
                        let _ = win.unminimize();
                        let _ = win.show();
                    }
                } else {
                    let _ = win.unminimize();
                    let _ = win.show();
                }
                let _ = win.set_focus();
                win_platform::bring_hwnd_to_foreground(main_hwnd);
            }

            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol("superpdf", |ctx, request, responder| {
            // URL formats:
            //   http://superpdf.localhost/render/{tab_id}/{node_id}/{width_px}?r={rotation}
            //   http://superpdf.localhost/stamp/{stamp_id}
            let uri_path = request.uri().path().trim_start_matches('/').to_string();
            let parts: Vec<&str> = uri_path.split('/').collect();

            if parts.len() >= 2 && parts[0] == "stamp" {
                let stamp_id = parts[1];
                let state = ctx.app_handle().state::<AppState>();
                let path = {
                    let guard = state.session.lock();
                    superpdf_core::stamps::stamp_png_path(guard.stamps_dir(), stamp_id)
                };
                if let Ok(png_bytes) = std::fs::read(&path) {
                    responder.respond(
                        tauri::http::Response::builder()
                            .status(200)
                            .header("Content-Type", "image/png")
                            .header("Access-Control-Allow-Origin", "*")
                            .header("Cache-Control", "public, max-age=86400")
                            .body(png_bytes)
                            .unwrap(),
                    );
                    return;
                }
                responder.respond(build_404_response());
                return;
            }

            if parts.len() >= 4 && parts[0] == "render" {
                let (tab_id, node_id) = (parts[1], parts[2]);
                let width_px = parts[3].parse::<u32>().unwrap_or(PREVIEW_RENDER_WIDTH);
                let app = ctx.app_handle();
                let state = app.state::<AppState>();
                // This runs on the window's own thread: answer from the cache at once, and leave whatever
                // may have to wait (session lock, PDFium, compression) to the render threads
                let cached = state.session.try_lock().and_then(|session| {
                    PageImage::find(&session, tab_id, node_id)?.cached(width_px)
                });
                match cached {
                    Some(tile) => responder.respond(build_tile_response(tile)),
                    // Main viewport pages jump ahead of thumbnails
                    None => state.render_worker.enqueue(RenderJob {
                        app: app.clone(),
                        tab_id: tab_id.to_string(),
                        node_id: node_id.to_string(),
                        width_px,
                        responder,
                    }),
                }
                return;
            }

            responder.respond(build_404_response());
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let app_handle = window.app_handle();
                wait_for_running_save(app_handle);
                persist_main_window_state(app_handle);
                let has_dirty = app_handle
                    .try_state::<AppState>()
                    .map(|st| st.session.lock().has_unsaved_changes())
                    .unwrap_or(false);
                if has_dirty {
                    api.prevent_close();
                    let _ = window.unminimize();
                    let _ = window.show();
                    let _ = window.set_focus();
                    let _ = window.emit("superpdf://close-requested", ());
                } else {
                    apply_silent_staged_update_on_exit(app_handle);
                }
            }
            if let tauri::WindowEvent::DragDrop(dd) = event {
                match dd {
                    tauri::DragDropEvent::Enter { paths, position } => {
                        let _ = window.emit(
                            "superpdf://drag-drop",
                            DragDropPayload {
                                kind: "enter",
                                paths: paths.iter().map(|p| p.to_string_lossy().to_string()).collect(),
                                x: position.x,
                                y: position.y,
                            },
                        );
                    }
                    tauri::DragDropEvent::Over { position } => {
                        let _ = window.emit(
                            "superpdf://drag-drop",
                            DragDropPayload {
                                kind: "over",
                                paths: vec![],
                                x: position.x,
                                y: position.y,
                            },
                        );
                    }
                    tauri::DragDropEvent::Drop { paths, position } => {
                        let _ = window.emit(
                            "superpdf://drag-drop",
                            DragDropPayload {
                                kind: "drop",
                                paths: paths.iter().map(|p| p.to_string_lossy().to_string()).collect(),
                                x: position.x,
                                y: position.y,
                            },
                        );
                    }
                    tauri::DragDropEvent::Leave => {
                        let _ = window.emit(
                            "superpdf://drag-drop",
                            DragDropPayload {
                                kind: "leave",
                                paths: vec![],
                                x: 0.0,
                                y: 0.0,
                            },
                        );
                    }
                    _ => {}
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            dismiss_open_failures,
            notify_ui_ready,
            ingest_files,
            ingest_clipboard_bytes,
            new_tab,
            set_active_tab,
            move_tab,
            close_tab,
            rename_tab,
            reorder_page,
            move_pages,
            rotate_pages,
            delete_pages,
            duplicate_pages,
            split_at_page,
            split_by_range,
            add_layer,
            remove_layer,
            clear_page_layers,
            scan_tab_pii,
            apply_pii_layers,
            undo,
            redo,
            clear_workspace,
            set_prefer_native_com,
            set_image_margin_mm,
            set_pages_role,
            place_evidence_stamp,
            update_evidence_stamp,
            auto_number_evidence,
            paste_copied_page,
            get_save_dir,
            export_tab,
            export_tab_pngs,
            export_selected_pages,
            list_printers,
            open_printer_properties,
            print_tab,
            extract_tab_text,
            reverse_pages,
            search_tab_text,
            get_tab_bookmarks,
            navigate_sibling_image,
            get_image_metadata,
            delete_sibling_image,
            reveal_image_in_explorer,
            paste_os_clipboard_files,
            hide_to_tray,
            is_autostart_tray_enabled,
            set_autostart_tray_enabled,
            trim_memory_now,
            quit_app,
            is_default_viewer_registered,
            register_default_viewer,
            unregister_default_viewer,
            open_windows_default_apps,
            list_stamps,
            register_stamp_from_file,
            register_stamp_from_bytes,
            delete_stamp,
            get_app_version,
            check_github_update,
            stage_github_update,
            apply_staged_update_now,
            download_and_apply_update,
            open_external_url,
            render_page_png_base64,
            copy_page_image_to_clipboard,
            get_clipboard_sequence_number,
        ])
        .build(tauri::generate_context!())
        .expect("SuperPDF 초기화 중 오류가 발생했습니다.")
        .run(|app_handle, event| {
            if matches!(
                event,
                tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
            ) {
                persist_main_window_state(app_handle);
                apply_silent_staged_update_on_exit(app_handle);
            }
        });
}
