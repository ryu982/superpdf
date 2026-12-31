import { invoke } from '@tauri-apps/api/core';
import type {
  BookmarkItem,
  ClipboardCopyResult,
  CompressionPreset,
  CorporateFooter,
  DetachTabResult,
  EditLayer,
  ExportDocFormat,
  ExportOptions,
  ExportReport,
  ImageDetailedInfo,
  MemoryTrimReport,
  NewWindowModifier,
  NormalizedRect,
  PageRole,
  PiiMatch,
  PrinterDevModeResult,
  PrinterInfo,
  PrintReport,
  RegisteredStamp,
  SearchHit,
  SelectedExportReport,
  StagedUpdate,
  UpdateInfo,
  WorkspaceSnapshot,
} from './types';

export const isTauri = () => typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

export function pageRenderUrl(
  tabId: string,
  nodeId: string,
  widthPx: number,
  rotation: number,
  mosaicKey = '',
): string {
  // On Windows WebView2, custom URI scheme `superpdf` resolves via `http://superpdf.localhost/...`
  const suffix = mosaicKey ? `&m=${encodeURIComponent(mosaicKey)}` : '';
  return `http://superpdf.localhost/render/${encodeURIComponent(tabId)}/${encodeURIComponent(nodeId)}/${Math.round(widthPx)}?r=${rotation}${suffix}`;
}

export function stampImageUrl(stampId: string): string {
  return `http://superpdf.localhost/stamp/${encodeURIComponent(stampId)}`;
}

export const api = {
  getSnapshot: () => invoke<WorkspaceSnapshot>('get_snapshot'),
  dismissOpenFailures: () => invoke<WorkspaceSnapshot>('dismiss_open_failures'),
  notifyUiReady: () => invoke<void>('notify_ui_ready'),

  openNewWindow: () => invoke<string>('open_new_window'),
  detachTabToWindow: (tabId: string, useCursorPos = true) =>
    invoke<DetachTabResult>('detach_tab_to_window', { tabId, useCursorPos }),
  getNewWindowModifier: () => invoke<NewWindowModifier>('get_new_window_modifier'),
  setNewWindowModifier: (modifier: NewWindowModifier) =>
    invoke<NewWindowModifier>('set_new_window_modifier', { modifier }),

  ingestFiles: (paths: string[], mode: 'merge_end' | 'merge_at' | 'new_tab', insertAt?: number) =>
    invoke<WorkspaceSnapshot>('ingest_files', {
      paths,
      mode,
      insertAt: insertAt ?? null,
    }),

  ingestClipboardBytes: (
    base64Data: string,
    filenameHint: string,
    mode: 'merge_end' | 'new_tab' = 'merge_end',
  ) =>
    invoke<WorkspaceSnapshot>('ingest_clipboard_bytes', {
      base64Data,
      filenameHint,
      mode,
    }),

  newTab: () => invoke<WorkspaceSnapshot>('new_tab'),
  setActiveTab: (tabId: string) => invoke<void>('set_active_tab', { tabId }),
  moveTab: (tabId: string, toIndex: number) => invoke<WorkspaceSnapshot>('move_tab', { tabId, toIndex }),
  closeTab: (tabId: string) => invoke<WorkspaceSnapshot>('close_tab', { tabId }),
  renameTab: (tabId: string, newTitle: string) =>
    invoke<WorkspaceSnapshot>('rename_tab', { tabId, newTitle }),

  reorderPage: (tabId: string, fromIndex: number, toIndex: number) =>
    invoke<WorkspaceSnapshot>('reorder_page', { tabId, fromIndex, toIndex }),

  movePages: (tabId: string, nodeIds: string[], targetIndex: number) =>
    invoke<WorkspaceSnapshot>('move_pages', { tabId, nodeIds, targetIndex }),

  rotatePages: (tabId: string, nodeIds: string[], deltaDeg: number) =>
    invoke<WorkspaceSnapshot>('rotate_pages', { tabId, nodeIds, deltaDeg }),

  deletePages: (tabId: string, nodeIds: string[]) =>
    invoke<WorkspaceSnapshot>('delete_pages', { tabId, nodeIds }),

  duplicatePages: (tabId: string, nodeIds: string[]) =>
    invoke<WorkspaceSnapshot>('duplicate_pages', { tabId, nodeIds }),

  splitAtPage: (tabId: string, afterIndex: number) =>
    invoke<WorkspaceSnapshot>('split_at_page', { tabId, afterIndex }),

  splitByRange: (tabId: string, rangeExpr: string, keepInSource: boolean) =>
    invoke<WorkspaceSnapshot>('split_by_range', { tabId, rangeExpr, keepInSource }),

  addLayer: (tabId: string, nodeId: string, layer: EditLayer) =>
    invoke<WorkspaceSnapshot>('add_layer', { tabId, nodeId, layer }),

  addLayerToPages: (tabId: string, nodeIds: string[], layer: EditLayer) =>
    invoke<WorkspaceSnapshot>('add_layer_to_pages', { tabId, nodeIds, layer }),

  updateTextLayer: (args: {
    tabId: string;
    nodeId: string;
    layerId: string;
    text: string;
    fontSizePt: number;
    colorHex: string;
    fontFamily: string;
    bold: boolean;
    xPct?: number | null;
    yPct?: number | null;
  }) =>
    invoke<WorkspaceSnapshot>('update_text_layer', {
      tabId: args.tabId,
      nodeId: args.nodeId,
      layerId: args.layerId,
      text: args.text,
      fontSizePt: args.fontSizePt,
      colorHex: args.colorHex,
      fontFamily: args.fontFamily,
      bold: args.bold,
      xPct: args.xPct ?? null,
      yPct: args.yPct ?? null,
    }),

  removeLayer: (tabId: string, nodeId: string, layerId: string) =>
    invoke<WorkspaceSnapshot>('remove_layer', { tabId, nodeId, layerId }),

  clearPageLayers: (tabId: string, nodeId: string) =>
    invoke<WorkspaceSnapshot>('clear_page_layers', { tabId, nodeId }),

  scanTabPii: (tabId: string) => invoke<PiiMatch[]>('scan_tab_pii', { tabId }),

  applyPiiLayers: (tabId: string, matches: PiiMatch[], useMosaic: boolean) =>
    invoke<WorkspaceSnapshot>('apply_pii_layers', { tabId, matches, useMosaic }),

  undo: () => invoke<WorkspaceSnapshot>('undo'),
  redo: () => invoke<WorkspaceSnapshot>('redo'),
  clearWorkspace: () => invoke<WorkspaceSnapshot>('clear_workspace'),
  setPreferNativeCom: (prefer: boolean) =>
    invoke<WorkspaceSnapshot>('set_prefer_native_com', { prefer }),

  setImageMarginMm: (marginMm: number) =>
    invoke<WorkspaceSnapshot>('set_image_margin_mm', { marginMm }),

  setPagesRole: (tabId: string, nodeIds: string[], role: PageRole) =>
    invoke<WorkspaceSnapshot>('set_pages_role', { tabId, nodeIds, role }),

  placeEvidenceStamp: (args: {
    tabId: string;
    nodeId: string;
    prefix: string;
    number: number;
    subNumber: string | null;
    colorHex: string;
    fontSizePt: number;
    rightMarginMm: number;
    locked: boolean;
    appendMultiple: boolean;
  }) => invoke<WorkspaceSnapshot>('place_evidence_stamp', args),

  updateEvidenceStamp: (args: {
    tabId: string;
    nodeId: string;
    layerId: string;
    prefix: string;
    number: number;
    subNumber: string | null;
  }) => invoke<WorkspaceSnapshot>('update_evidence_stamp', args),

  autoNumberEvidence: (args: {
    tabId: string;
    prefix: string;
    startNumber: number;
    colorHex: string;
    fontSizePt: number;
    rightMarginMm: number;
    everyPage: boolean;
  }) => invoke<WorkspaceSnapshot>('auto_number_evidence', args),

  pasteCopiedPage: (
    sourceTabId: string,
    sourceNodeId: string,
    targetTabId: string,
    afterIndex: number | null,
  ) =>
    invoke<WorkspaceSnapshot>('paste_copied_page', {
      sourceTabId,
      sourceNodeId,
      targetTabId,
      afterIndex,
    }),

  renderPagePngBase64: (tabId: string, nodeId: string, widthPx: number) =>
    invoke<string>('render_page_png_base64', { tabId, nodeId, widthPx }),

  copyPageImageToClipboard: (
    tabId: string,
    nodeId: string,
    widthPx: number,
    crop: NormalizedRect | null = null,
  ) =>
    invoke<ClipboardCopyResult>('copy_page_image_to_clipboard', {
      tabId,
      nodeId,
      widthPx,
      crop,
    }),

  getClipboardSequenceNumber: () => invoke<number>('get_clipboard_sequence_number'),

  getSaveDir: (tabId: string) => invoke<string | null>('get_save_dir', { tabId }),

  exportTab: (tabId: string, options: ExportOptions) =>
    invoke<ExportReport>('export_tab', { tabId, options }),

  exportTabPngs: (tabId: string, outputDir: string, widthPx: number) =>
    invoke<string[]>('export_tab_pngs', { tabId, outputDir, widthPx }),

  exportSelectedPages: (args: {
    tabId: string;
    nodeIds: string[];
    format: ExportDocFormat;
    outputPath: string;
    stripMetadata: boolean;
    normalizeA4: boolean;
    compression: CompressionPreset;
    corporateFooter: CorporateFooter | null;
  }) => invoke<SelectedExportReport>('export_selected_pages', args),

  listPrinters: () => invoke<PrinterInfo[]>('list_printers'),

  openPrinterProperties: (printerName: string, existingDevmodeB64: string | null) =>
    invoke<PrinterDevModeResult | null>('open_printer_properties', {
      printerName,
      existingDevmodeB64,
    }),

  printTab: (args: {
    tabId: string;
    pageIndices: number[];
    printerName: string;
    copies: number;
    collate: boolean;
    orientation: 'auto' | 'portrait' | 'landscape';
    scaleMode: 'fit' | 'shrink' | 'actual';
    grayscale: boolean;
    duplex: 'driver' | 'simplex' | 'long_edge' | 'short_edge';
    pagesPerSheet?: number;
    nupOrder?: 'horizontal' | 'vertical';
    nupBorder?: boolean;
    sheetSubset?: 'all' | 'odd' | 'even';
    reverseSheets?: boolean;
    devmodeB64: string | null;
    corporateFooter: import('./types').CorporateFooter | null;
  }) => invoke<PrintReport>('print_tab', args),

  extractTabText: (tabId: string) => invoke<string>('extract_tab_text', { tabId }),
  reversePages: (tabId: string) => invoke<WorkspaceSnapshot>('reverse_pages', { tabId }),
  searchTabText: (tabId: string, query: string) =>
    invoke<SearchHit[]>('search_tab_text', { tabId, query }),

  getTabBookmarks: (tabId: string) =>
    invoke<BookmarkItem[]>('get_tab_bookmarks', { tabId }),

  navigateSiblingImage: (tabId: string, delta: number) =>
    invoke<WorkspaceSnapshot>('navigate_sibling_image', { tabId, delta }),
  getImageMetadata: (tabId: string, nodeId: string) =>
    invoke<ImageDetailedInfo>('get_image_metadata', { tabId, nodeId }),
  deleteSiblingImage: (tabId: string) =>
    invoke<WorkspaceSnapshot>('delete_sibling_image', { tabId }),
  revealImageInExplorer: (tabId: string, nodeId: string) =>
    invoke<void>('reveal_image_in_explorer', { tabId, nodeId }),

  pasteOsClipboardFiles: (
    mode: 'merge_end' | 'merge_at' | 'new_tab',
    insertAt?: number,
  ) =>
    invoke<WorkspaceSnapshot | null>('paste_os_clipboard_files', {
      mode,
      insertAt: insertAt ?? null,
    }),

  hideToTray: () => invoke<void>('hide_to_tray'),
  closeEmptyWindowOrHideToTray: () => invoke<void>('close_empty_window_or_hide_to_tray'),
  closeCurrentWindow: () => invoke<void>('close_current_window'),
  isAutostartTrayEnabled: () => invoke<boolean>('is_autostart_tray_enabled'),
  setAutostartTrayEnabled: (enabled: boolean) =>
    invoke<boolean>('set_autostart_tray_enabled', { enabled }),
  trimMemoryNow: () => invoke<MemoryTrimReport>('trim_memory_now'),
  quitApp: (force = false) => invoke<boolean>('quit_app', { force }),

  isDefaultViewerRegistered: () => invoke<boolean>('is_default_viewer_registered'),
  registerDefaultViewer: (openSettings: boolean) =>
    invoke<string>('register_default_viewer', { openSettings }),
  unregisterDefaultViewer: () => invoke<string>('unregister_default_viewer'),
  openWindowsDefaultApps: () => invoke<void>('open_windows_default_apps'),

  listStamps: () => invoke<RegisteredStamp[]>('list_stamps'),
  registerStampFromFile: (
    path: string,
    name: string | null,
    removeWhiteBg: boolean,
    defaultSizeMm: number,
  ) =>
    invoke<RegisteredStamp>('register_stamp_from_file', {
      path,
      name,
      removeWhiteBg,
      defaultSizeMm,
    }),
  registerStampFromBytes: (
    base64Data: string,
    name: string,
    removeWhiteBg: boolean,
    defaultSizeMm: number,
  ) =>
    invoke<RegisteredStamp>('register_stamp_from_bytes', {
      base64Data,
      name,
      removeWhiteBg,
      defaultSizeMm,
    }),
  deleteStamp: (stampId: string) => invoke<RegisteredStamp[]>('delete_stamp', { stampId }),

  getAppVersion: () => invoke<string>('get_app_version'),
  checkGithubUpdate: () => invoke<UpdateInfo>('check_github_update'),
  stageGithubUpdate: (args: {
    version: string;
    assetUrl: string;
    assetName: string;
    assetSizeBytes: number;
    installKind: string;
  }) => invoke<StagedUpdate>('stage_github_update', args),
  applyStagedUpdateNow: (relaunch: boolean) =>
    invoke<boolean>('apply_staged_update_now', { relaunch }),
  downloadAndApplyUpdate: (assetUrl: string, assetName: string, installKind: string) =>
    invoke<string>('download_and_apply_update', { assetUrl, assetName, installKind }),
  openExternalUrl: (url: string) => invoke<void>('open_external_url', { url }),
};
