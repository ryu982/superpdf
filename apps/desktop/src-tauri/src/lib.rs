mod updater;
mod win_platform;

use base64::Engine;
use flate2::read::ZlibDecoder;
use parking_lot::Mutex;
use serde::Serialize;
use std::io::Read;
use std::path::PathBuf;
use superpdf_core::{
    BookmarkItem, DropTargetMode, EditLayer, ExportOptions, ExportReport, PageRole, PiiMatch,
    RegisteredStamp, SearchHit, WorkspaceSession, WorkspaceSnapshot,
};
use tauri::{Emitter, Manager, State};

static EMBEDDED_PDFIUM_ZLIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pdfium.dll.zlib"));
static EMBEDDED_PDFIUM_SIZE_STR: &str = include_str!(concat!(env!("OUT_DIR"), "/pdfium_size.txt"));

/// Ensures the embedded PDFium DLL is extracted once into a local app runtime directory
/// so `SuperPDF.exe` works as a 100% standalone single-file executable anywhere on Windows.
fn ensure_embedded_pdfium(app: &tauri::App) -> Option<PathBuf> {
    if EMBEDDED_PDFIUM_ZLIB.is_empty() {
        return None;
    }
    let expected_size: u64 = EMBEDDED_PDFIUM_SIZE_STR.trim().parse().ok()?;
    if expected_size == 0 {
        return None;
    }

    let base_dir = app
        .path()
        .app_local_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("SuperPDF"));
    let runtime_dir = base_dir.join("runtime");
    let _ = std::fs::create_dir_all(&runtime_dir);
    let dll_path = runtime_dir.join("pdfium.dll");

    if let Ok(meta) = std::fs::metadata(&dll_path) {
        if meta.len() == expected_size {
            return Some(runtime_dir);
        }
    }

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

pub struct AppState {
    pub session: Mutex<WorkspaceSession>,
    pub staged_update: Mutex<Option<updater::StagedUpdate>>,
}

fn apply_silent_staged_update_on_exit(app: &tauri::AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        let maybe_staged = {
            let mut guard = state.staged_update.lock();
            if guard.as_ref().map(|s| s.silent_capable).unwrap_or(false) {
                guard.take()
            } else {
                None
            }
        };
        if let Some(staged) = maybe_staged {
            let _ = updater::launch_update_applier(
                &staged.asset_path,
                &staged.install_kind,
                true,
                false,
            );
        }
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
fn ingest_files(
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
    state
        .session
        .lock()
        .ingest_files(&path_bufs, target)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn ingest_clipboard_bytes(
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
    state
        .session
        .lock()
        .ingest_raw_bytes(&bytes, &filename_hint, target)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn set_active_tab(state: State<'_, AppState>, tab_id: String) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .set_active_tab(&tab_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn close_tab(state: State<'_, AppState>, tab_id: String) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .close_tab(&tab_id)
        .map_err(|e| e.to_string())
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
fn scan_tab_pii(state: State<'_, AppState>, tab_id: String) -> Result<Vec<PiiMatch>, String> {
    state
        .session
        .lock()
        .scan_tab_pii(&tab_id)
        .map_err(|e| e.to_string())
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
fn export_tab(
    state: State<'_, AppState>,
    tab_id: String,
    options: ExportOptions,
) -> Result<ExportReport, String> {
    state
        .session
        .lock()
        .export_tab(&tab_id, &options)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn export_tab_pngs(
    state: State<'_, AppState>,
    tab_id: String,
    output_dir: String,
    width_px: u32,
) -> Result<Vec<String>, String> {
    state
        .session
        .lock()
        .export_tab_pages_as_pngs(&tab_id, &PathBuf::from(output_dir), width_px)
        .map(|v| v.into_iter().map(|p| p.to_string_lossy().to_string()).collect())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn extract_tab_text(state: State<'_, AppState>, tab_id: String) -> Result<String, String> {
    state
        .session
        .lock()
        .extract_tab_all_text(&tab_id)
        .map_err(|e| e.to_string())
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
fn search_tab_text(
    state: State<'_, AppState>,
    tab_id: String,
    query: String,
) -> Result<Vec<SearchHit>, String> {
    state
        .session
        .lock()
        .search_tab_text(&tab_id, &query)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_tab_bookmarks(
    state: State<'_, AppState>,
    tab_id: String,
) -> Result<Vec<BookmarkItem>, String> {
    state
        .session
        .lock()
        .get_tab_bookmarks(&tab_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn navigate_sibling_image(
    state: State<'_, AppState>,
    tab_id: String,
    delta: i32,
) -> Result<WorkspaceSnapshot, String> {
    state
        .session
        .lock()
        .navigate_sibling_image(&tab_id, delta)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn paste_os_clipboard_files(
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
    state
        .session
        .lock()
        .ingest_files(&path_bufs, target)
        .map(Some)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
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
                    format!("v{} 준비 완료 — 종료 시 자동 적용됩니다", staged.version)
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

#[tauri::command]
fn apply_staged_update_now(app: tauri::AppHandle, relaunch: bool) -> Result<bool, String> {
    let maybe_staged = app
        .try_state::<AppState>()
        .and_then(|st| st.staged_update.lock().take());
    let Some(staged) = maybe_staged else {
        return Ok(false);
    };
    updater::launch_update_applier(&staged.asset_path, &staged.install_kind, true, relaunch)?;
    let exit_handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(250));
        exit_handle.exit(0);
    });
    Ok(true)
}

#[tauri::command]
async fn download_and_apply_update(
    app: tauri::AppHandle,
    asset_url: String,
    asset_name: String,
    install_kind: String,
) -> Result<String, String> {
    // Instant 0ms path if already silently pre-downloaded in the background!
    let cached_staged = app.try_state::<AppState>().and_then(|st| {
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
    });

    let downloaded_path = if let Some(staged) = cached_staged {
        let _ = app.emit(
            "superpdf://update-progress",
            updater::UpdateProgress {
                stage: "applying".into(),
                downloaded_bytes: 0,
                total_bytes: 0,
                percent: 100,
                message: "준비된 업데이트를 즉시 적용하고 다시 시작합니다...".into(),
            },
        );
        updater::launch_update_applier(&staged.asset_path, &staged.install_kind, true, true)?;
        staged.asset_path
    } else {
        let app_clone = app.clone();
        let kind_clone = install_kind.clone();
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
                        "업데이트 적용 후 SuperPDF를 자동으로 다시 시작합니다...".into()
                    } else {
                        "무음 업그레이드 적용 후 SuperPDF를 다시 시작합니다...".into()
                    },
                },
            );

            updater::launch_update_applier(&path, &kind_clone, true, true)?;
            Ok::<PathBuf, String>(path)
        })
        .await
        .map_err(|e| format!("업데이트 적용 작업 오류: {e}"))??
    };

    // Brief pause so the UI receives the final event before exiting cleanly
    let exit_handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(350));
        exit_handle.exit(0);
    });

    Ok(downloaded_path.to_string_lossy().to_string())
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    updater::open_github_url(&url)
}

#[tauri::command]
fn render_page_png_base64(
    state: State<'_, AppState>,
    tab_id: String,
    node_id: String,
    width_px: u32,
) -> Result<String, String> {
    let (pdf_path, page_idx, rotation, renderer) = {
        let guard = state.session.lock();
        let node = guard
            .get_page_node(&tab_id, &node_id)
            .ok_or_else(|| "페이지를 찾을 수 없습니다.".to_string())?;
        let pdf_path = guard
            .resolve_source_pdf(&node.source_id)
            .ok_or_else(|| "원본 PDF 경로를 찾을 수 없습니다.".to_string())?
            .to_path_buf();
        (pdf_path, node.source_page_index, node.rotation, guard.renderer())
    };
    let png = renderer
        .render_page_png(&pdf_path, page_idx, rotation, width_px)
        .map_err(|e| e.to_string())?;
    Ok(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    ))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let mut search_dirs = Vec::new();
            if let Some(runtime_dir) = ensure_embedded_pdfium(app) {
                search_dirs.push(runtime_dir);
            }
            if let Ok(res_dir) = app.path().resource_dir() {
                search_dirs.push(res_dir.clone());
                search_dirs.push(res_dir.join("resources"));
            }
            let cache_dir = std::env::temp_dir().join("superpdf_cache");
            let stamps_dir = app
                .path()
                .app_local_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("SuperPDF"))
                .join("stamps");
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
            let mut session = WorkspaceSession::with_stamps_dir(cache_dir, stamps_dir, &search_dirs);

            // Open files passed via Windows "Open With" / Default Viewer double-click CLI args!
            let cli_files: Vec<PathBuf> = std::env::args_os()
                .skip(1)
                .map(PathBuf::from)
                .filter(|p| p.is_file())
                .collect();
            for path in cli_files {
                let _ = session.ingest_files(&[path], DropTargetMode::NewTab);
            }

            app.manage(AppState {
                session: Mutex::new(session),
                staged_update: Mutex::new(None),
            });
            Ok(())
        })
        .register_uri_scheme_protocol("superpdf", |ctx, request| {
            // URL formats:
            //   http://superpdf.localhost/render/{tab_id}/{node_id}/{width_px}?r={rotation}
            //   http://superpdf.localhost/stamp/{stamp_id}
            let uri_path = request.uri().path().trim_start_matches('/');
            let parts: Vec<&str> = uri_path.split('/').collect();
            if parts.len() >= 2 && parts[0] == "stamp" {
                let stamp_id = parts[1];
                let state = ctx.app_handle().state::<AppState>();
                let path = {
                    let guard = state.session.lock();
                    superpdf_core::stamps::stamp_png_path(guard.stamps_dir(), stamp_id)
                };
                if let Ok(png_bytes) = std::fs::read(&path) {
                    return tauri::http::Response::builder()
                        .status(200)
                        .header("Content-Type", "image/png")
                        .header("Access-Control-Allow-Origin", "*")
                        .header("Cache-Control", "public, max-age=86400")
                        .body(png_bytes)
                        .unwrap();
                }
            }
            if parts.len() >= 4 && parts[0] == "render" {
                let tab_id = parts[1];
                let node_id = parts[2];
                let width_px = parts[3].parse::<u32>().unwrap_or(900);

                let state = ctx.app_handle().state::<AppState>();
                let lookup = {
                    let guard = state.session.lock();
                    guard.get_page_node(tab_id, node_id).and_then(|node| {
                        guard.resolve_source_pdf(&node.source_id).map(|p| {
                            (p.to_path_buf(), node.source_page_index, node.rotation, guard.renderer())
                        })
                    })
                };

                if let Some((pdf_path, page_idx, rotation, renderer)) = lookup {
                    if let Ok(png_bytes) = renderer.render_page_png(&pdf_path, page_idx, rotation, width_px) {
                        return tauri::http::Response::builder()
                            .status(200)
                            .header("Content-Type", "image/png")
                            .header("Access-Control-Allow-Origin", "*")
                            .header("Cache-Control", "no-store")
                            .body(png_bytes)
                            .unwrap();
                    }
                }
            }
            tauri::http::Response::builder()
                .status(404)
                .header("Content-Type", "text/plain")
                .body(b"Not Found".to_vec())
                .unwrap()
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                apply_silent_staged_update_on_exit(window.app_handle());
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
            ingest_files,
            ingest_clipboard_bytes,
            set_active_tab,
            close_tab,
            rename_tab,
            reorder_page,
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
            auto_number_evidence,
            paste_copied_page,
            export_tab,
            export_tab_pngs,
            extract_tab_text,
            reverse_pages,
            search_tab_text,
            get_tab_bookmarks,
            navigate_sibling_image,
            paste_os_clipboard_files,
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
        ])
        .run(tauri::generate_context!())
        .expect("SuperPDF 실행 중 오류가 발생했습니다.");
}
