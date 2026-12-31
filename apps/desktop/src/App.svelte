<script lang="ts">
  import { onMount, tick, untrack } from 'svelte';
  import { listen } from '@tauri-apps/api/event';
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog';
  import { api, isTauri, pageRenderUrl, stampImageUrl } from './lib/api';
  import ImageInfoPanel from './lib/ImageInfoPanel.svelte';
  import PrintModal from './lib/PrintModal.svelte';
  import SettingsModal, {
    DEFAULT_SHORTCUTS,
    type AppSettings,
    type NewWindowModifier,
  } from './lib/SettingsModal.svelte';
  import StampModal from './lib/StampModal.svelte';
  import UpdateModal from './lib/UpdateModal.svelte';
  import { dragByMouse, edgeScrollSpeed, shouldDetachTab } from './lib/dragging';
  import { PictureLoader } from './lib/pictures';
  import { TEXT_COLOR_PRESETS, TEXT_FONT_OPTIONS, textFontCss } from './lib/textFonts';
  import { gapAt, rowAt, rowsToMount, scrollToKeepRow } from './lib/windowing';
  import type {
    BookmarkItem,
    CompressionPreset,
    DocumentTab,
    DragDropEventPayload,
    EditLayer,
    ExportDocFormat,
    FileFormat,
    ImageDetailedInfo,
    PageNode,
    PageRole,
    PiiMatch,
    RegisteredStamp,
    SearchHit,
    StagedUpdate,
    UpdateInfo,
    WorkspaceSnapshot,
  } from './lib/types';

  type RibbonTab = 'home' | 'edit' | 'view' | 'page' | 'comment' | 'security' | 'convert';
  type NavPaneTab = 'pages' | 'bookmarks' | 'comments' | 'pii' | 'search';
  type ViewMode = 'single' | 'two_page' | 'three_page' | 'grid';
  type CursorTool =
    | 'hand'
    | 'select_area'
    | 'highlight'
    | 'rect_outline'
    | 'evidence_stamp'
    | 'image_stamp'
    | 'stamp'
    | 'text_insert'
    | 'sticky_note'
    | 'area_erase'
    | 'true_redaction'
    | 'visual_mosaic';

  const SETTINGS_STORAGE_KEY = 'superpdf_settings_v4';

  function defaultSettings(): AppSettings {
    return {
      toolbarIconPx: 20,
      uiFontPx: 12,
      imageMarginMm: 25,
      preferNativeCom: true,
      evidencePrefix: '노',
      evidenceColor: '#C81E1E',
      evidenceFontPt: 15,
      evidenceRightMarginMm: 5,
      corporateFooter: {
        enabled: false,
        firmName: '',
        address: '',
        contact: '',
        bottomMarginMm: 25,
        applyToBriefOnly: true,
      },
      stripMetadata: true,
      normalizeA4: false,
      compression: 'balanced',
      maskChar: '*',
      partialMasking: true,
      dontAskDefaultViewer: false,
      continuousScroll: true,
      autoCheckUpdates: true,
      silentAutoUpdate: true,
      skippedUpdateVersion: '',
      newWindowModifier: 'shift',
      shortcuts: { ...DEFAULT_SHORTCUTS },
    };
  }

  function normalizeNewWindowModifier(val: unknown): NewWindowModifier {
    return val === 'ctrl' || val === 'shift_ctrl' || val === 'shift' ? val : 'shift';
  }

  function loadSettings(): AppSettings {
    const base = defaultSettings();
    try {
      const saved = localStorage.getItem(SETTINGS_STORAGE_KEY);
      const raw =
        saved ??
        localStorage.getItem('superpdf_settings_v3') ??
        localStorage.getItem('superdf_settings_v3') ??
        localStorage.getItem('superpdf_settings_v2');
      if (!raw) return base;
      const parsed = JSON.parse(raw);
      // Up to v3 this was off by default and saved as off without anyone having chosen it
      if (!saved) delete parsed.continuousScroll;
      return {
        ...base,
        ...parsed,
        newWindowModifier: normalizeNewWindowModifier(parsed.newWindowModifier),
        corporateFooter: {
          ...base.corporateFooter,
          ...(parsed.corporateFooter ?? {}),
        },
        shortcuts: {
          ...DEFAULT_SHORTCUTS,
          ...(parsed.shortcuts ?? {}),
        },
      };
    } catch {
      return base;
    }
  }

  let settings = $state<AppSettings>(loadSettings());

  $effect(() => {
    try {
      const serialized = JSON.stringify(settings);
      if (localStorage.getItem(SETTINGS_STORAGE_KEY) !== serialized) {
        localStorage.setItem(SETTINGS_STORAGE_KEY, serialized);
      }
    } catch {
      // ignore
    }
  });

  // Always replaced as a whole, never edited in place
  let snapshot = $state.raw<WorkspaceSnapshot>({
    tabs: [],
    activeTabId: null,
    canUndo: false,
    canRedo: false,
    capabilities: {
      pdfiumAvailable: false,
      hancomComAvailable: false,
      wordComAvailable: false,
      libreofficeAvailable: false,
      koreanFontAvailable: true,
      platform: 'windows',
    },
    lastStatus: null,
    converting: 0,
    openFailures: [],
  });

  // ezPDF 3.0 Ribbon & Layout State
  let ribbonTab = $state<RibbonTab>('home');
  let ribbonCollapsed = $state(false);
  let showFileMenu = $state(false);
  let showNavPane = $state(true);
  let navPaneTab = $state<NavPaneTab>('pages');
  let showPageOptionsMenu = $state(false);
  let showSettingsModal = $state(false);
  let showStampModal = $state(false);
  let showPrintModal = $state(false);
  let showResetConfirm = $state(false);
  let showDefaultViewerPrompt = $state(false);
  let promptDontAsk = $state(false);
  let promptRegistering = $state(false);

  // GitHub Release Auto-Updater State (supports silent background staging + apply-on-exit)
  let appVersion = $state('0.4.6');
  let availableUpdate = $state<UpdateInfo | null>(null);
  let stagedUpdate = $state<StagedUpdate | null>(null);
  let stagingUpdate = $state(false);
  let showUpdateModal = $state(false);

  // Registered Seal / Stamp Library State
  let registeredStamps = $state<RegisteredStamp[]>([]);
  let selectedStampId = $state<string | null>(null);
  let stampSizeMm = $state(24);
  let stampOpacity = $state(0.92);
  let stampHover = $state<{ nodeId: string; x: number; y: number } | null>(null);
  let leftSearchInputEl = $state<HTMLInputElement | null>(null);

  // Viewer State
  let viewMode = $state<ViewMode>('single');
  let lastPageViewMode = $state<'single' | 'two_page' | 'three_page'>('single');
  let cursorTool = $state<CursorTool>('hand');
  let selectedPageIdx = $state(0);
  let pageInputText = $state('0');
  const MIN_ZOOM_PCT = 50;
  const MAX_ZOOM_PCT = 400;
  const MIN_UI_FONT_PX = 10;
  const MAX_UI_FONT_PX = 20;
  const MIN_TOOLBAR_ICON_PX = 14;
  const MAX_TOOLBAR_ICON_PX = 36;
  let zoomPct = $state(100);
  let windowWidthPx = $state(1360);
  let viewportHeightPx = $state(800);
  let viewportScrollTop = $state(0);
  let viewportEl = $state<HTMLDivElement | null>(null);
  let gridEl = $state<HTMLDivElement | null>(null);
  let gridWidthPx = $state(1024);
  let navPaneScrollEl = $state<HTMLDivElement | null>(null);
  let navPaneHeightPx = $state(800);
  let navPaneScrollTop = $state(0);
  let thumbListEl = $state<HTMLDivElement | null>(null);
  let nextThumbScrollAlign: 'center' | 'nearest' = 'center';
  let thumbAlignResetRaf: number | null = null;
  let lastThumbScrollAt = 0;
  let prevThumbSyncTabId: string | null = null;
  let prevThumbSyncVisible = false;
  let wheelDeltaAccum = 0;
  let lastWheelEventAt = 0;
  let lastWheelFlipAt = 0;
  let lastInnerScrollAt = 0;
  let programmaticScrollUntil = 0;
  let scrollSyncRaf: number | null = null;
  let prevContinuousSetting: boolean | null = null;

  // System Tray, Memory Optimization & Ctrl+Q 3-second hold-to-quit HUD state
  const CTRL_Q_HOLD_MS = 3000;
  const CTRL_Q_TRAY_DELAY_MS = 1500;
  let isHiddenInTray = $state(false);
  let ctrlQState = $state<'idle' | 'holding' | 'hiding_to_tray'>('idle');
  let ctrlQProgress = $state(0);
  let ctrlQRemainSec = $state(3.0);
  let ctrlQHoldStart = 0;
  let ctrlQHoldRaf: number | null = null;
  let ctrlQTrayTimer: ReturnType<typeof setTimeout> | null = null;

  // Status & Toast
  let busyMessage = $state<string | null>(null);
  let toastMessage = $state<string | null>(null);
  let toastError = $state(false);
  let toastTimer: ReturnType<typeof setTimeout> | null = null;

  // Smart Drop Overlay (Left Page Panel Drop = Direct Add, Right Canvas = Merge / New Tab)
  let dropActive = $state(false);
  let dropZoneHover = $state<'page_panel' | 'merge' | 'new_tab'>('merge');
  let dropFileNames = $state<string[]>([]);

  // Tab being dragged along the strip or torn off into a new viewer window
  let tabStripEl = $state<HTMLDivElement | null>(null);
  let draggedTabId = $state<string | null>(null);
  let detachingTab = $state<{ id: string; title: string; x: number; y: number } | null>(null);
  let tabContextMenu = $state<{ x: number; y: number; tabId: string; title: string } | null>(null);
  const isMainWindow = !isTauri() || getCurrentWebviewWindow().label === 'main';
  let lastWindowTitle = '';

  // Pages being dragged to another place, in the thumbnail list or the grid: the one held with the mouse and all that
  // move with it, and where they go when let go, marked with a line (null where they would stay as they are)
  let pageDrag = $state.raw<{ heldId: string; nodeIds: Set<string>; inGrid: boolean } | null>(null);
  let pageDragMouse = $state.raw({ x: 0, y: 0 });
  let pageDropPlace = $state.raw<{ before: number; left: number; top: number } | null>(null);

  // Multi-page selection (Ctrl/Shift), right-click menu & move modal
  let copiedPageRef = $state<{ tabId: string; nodeId: string; clipboardSeq: number } | null>(null);
  let selectedPageNodeIds = $state<string[]>([]);
  let selectionAnchorIdx = $state<number | null>(null);

  interface PageContextMenuState {
    x: number;
    y: number;
    targetNodeId: string;
    targetIdx: number;
  }
  let pageContextMenu = $state<PageContextMenuState | null>(null);

  interface CanvasContextMenuState {
    x: number;
    y: number;
    nodeId: string;
    pageIdx: number;
  }
  let canvasContextMenu = $state<CanvasContextMenuState | null>(null);

  interface AreaErasePrompt {
    tabId: string;
    nodeId: string;
    pageIdx: number;
    totalPages: number;
    x: number;
    y: number;
    w: number;
    h: number;
  }
  let areaErasePrompt = $state<AreaErasePrompt | null>(null);
  let applyingAreaErase = $state(false);

  type TextInsertLayer = Extract<EditLayer, { kind: 'text_insert' }>;
  interface TextMiniEditor {
    tabId: string;
    nodeId: string;
    pageIdx: number;
    layerId: string;
    text: string;
    origText: string;
    fontSizePt: number;
    colorHex: string;
    fontFamily: string;
    bold: boolean;
    x: number;
    y: number;
    isNew: boolean;
  }
  interface TextDragState {
    tabId: string;
    nodeId: string;
    pageIdx: number;
    layer: TextInsertLayer;
    surfaceEl: HTMLElement;
    startClientX: number;
    startClientY: number;
    origX: number;
    origY: number;
    curX: number;
    curY: number;
    moved: boolean;
  }
  let textMiniEditor = $state<TextMiniEditor | null>(null);
  let textMiniInputEl = $state<HTMLTextAreaElement | null>(null);
  let textDrag = $state<TextDragState | null>(null);
  let textDefaultFont = $state('malgun');
  let textDefaultSizePt = $state(14);
  let textDefaultColor = $state('#111827');
  let textDefaultBold = $state(false);

  interface MovePagesModalState {
    nodeIds: string[];
    targetPageVal: number | null;
    position: 'before' | 'after';
  }
  let movePagesModal = $state<MovePagesModalState | null>(null);
  let movePagesInputEl = $state<HTMLInputElement | null>(null);

  // Bookmarks / TOC & Search
  let bookmarks = $state<BookmarkItem[]>([]);
  let bookmarksLoadedKey = $state('');
  let searchQuery = $state('');
  let searchHits = $state<SearchHit[]>([]);
  let searchHitCursor = $state(0);

  // Right-side Pro Image Metadata Inspector & File Delete State
  let showImageInfoPane = $state(true);
  let imageInfo = $state<ImageDetailedInfo | null>(null);
  let imageInfoLoading = $state(false);
  let imageInfoError = $state<string | null>(null);
  let imageInfoLoadedKey = $state('');
  let deletingImageFile = $state(false);

  // First-paint coordination for zero-flicker handoff from native Win32 preview
  let uiReadySignaled = false;
  let thumbnailsReady = $state(false);
  let deferredBootStarted = false;

  // Range split & CDSS Brief/Evidence options
  let rangeExpr = $state('');
  let rangeKeepSource = $state(false);
  let includeBrief = $state(true);

  // CDSS Fixed Evidence Stamp Controls
  type EvidenceStampLayer = Extract<EditLayer, { kind: 'evidence_stamp' }>;
  interface EvidenceMiniEditor {
    nodeId: string;
    pageIdx: number;
    layerId: string;
    prefix: string;
    numberVal: number | null;
    subNumber: string;
    x: number;
    y: number;
  }
  interface DuplicateEvidenceWarning {
    label: string;
    conflictPages: number[];
    source: 'edit' | 'place';
    onForceApply: () => Promise<void>;
  }

  let evNumber = $state(1);
  let evSubNumber = $state('');
  let evLocked = $state(false);
  let evAppendMultiple = $state(false);
  let evAutoEveryPage = $state(false);
  let evidenceMiniEditor = $state<EvidenceMiniEditor | null>(null);
  let evidenceMiniNumInputEl = $state<HTMLInputElement | null>(null);
  let duplicateEvidenceWarning = $state<DuplicateEvidenceWarning | null>(null);
  let duplicateWarnModifyBtnEl = $state<HTMLButtonElement | null>(null);
  let prevActiveTabIdForEvEditor: string | null = null;

  // Annotation Options
  let highlightColor = $state('#FEF08A');
  let outlineColor = $state('#D9432B');
  let freeStampText = $state('원본대조필');
  let textStampSizeMm = $state(34);
  let textStampVertical = $state(false);
  let textStampColor = $state('#C81E1E');
  let insertTextVal = $state('검토 완료');
  let mosaicBlockPx = $state(12);

  // Local Korean PII Auto-Detection
  let piiMatches = $state<PiiMatch[]>([]);
  let scanningPii = $state(false);

  // Interactive drawing rectangle & content area selection (선택 도구)
  interface AreaSelection {
    tabId: string;
    nodeId: string;
    pageIdx: number;
    x: number;
    y: number;
    w: number;
    h: number;
  }
  let drawTargetNodeId = $state<string | null>(null);
  let drawTargetPageIdx = $state<number>(0);
  let drawTargetEl: HTMLElement | null = null;
  let drawStart = $state<{ x: number; y: number } | null>(null);
  let drawCurrent = $state<{ x: number; y: number } | null>(null);
  let areaSelection = $state<AreaSelection | null>(null);
  let copyingClipboard = $state(false);

  let extractedTextPreview = $state<string | null>(null);

  interface UnsavedPromptState {
    mode: 'quit_app' | 'close_window' | 'close_tab';
    tabs: DocumentTab[];
    targetTabId?: string;
  }
  let unsavedPrompt = $state<UnsavedPromptState | null>(null);
  let savingBeforeClose = $state(false);

  const activeTab = $derived<DocumentTab | null>(
    snapshot.tabs.find((t) => t.id === snapshot.activeTabId) ?? snapshot.tabs[0] ?? null,
  );

  const activePage = $derived<PageNode | null>(
    activeTab && activeTab.pages.length > 0
      ? activeTab.pages[Math.min(selectedPageIdx, activeTab.pages.length - 1)]
      : null,
  );

  const isStandaloneImageTab = $derived(
    Boolean(activeTab?.siblingImageNav && activeTab.pages.length === 1),
  );

  function hasImageInfo(tab: DocumentTab, page: PageNode): boolean {
    return page.sourceFormat === 'IMAGE' && Boolean(tab.siblingImageNav || tab.pages.length === 1);
  }
  const showImageInfoEligible = $derived(
    Boolean(activeTab && activePage && hasImageInfo(activeTab, activePage)),
  );

  const briefCount = $derived(
    activeTab ? activeTab.pages.filter((p) => p.role === 'brief').length : 0,
  );

  const exportablePageCount = $derived(
    activeTab ? activeTab.pages.filter((p) => includeBrief || p.role !== 'brief').length : 0,
  );

  const totalLayersCount = $derived(
    activeTab ? activeTab.pages.reduce((sum, p) => sum + p.layers.length, 0) : 0,
  );

  const selectedStamp = $derived<RegisteredStamp | null>(
    registeredStamps.find((s) => s.id === selectedStampId) ?? registeredStamps[0] ?? null,
  );

  // As wide as the panes beside the pages are drawn
  const NAV_PANE_PX = 252;
  const INFO_PANE_PX = 320;

  /** Fits 1, 2 or 3 pages to a row into what the side panes leave of the window. Worked out rather than measured: photos
      have a pane more, so on the way to or from one every page would be asked for at two widths. */
  function fittedPageWidthPx(tab: DocumentTab, page: PageNode): number {
    const panes =
      (showNavPane ? NAV_PANE_PX : 0) + (showImageInfoPane && hasImageInfo(tab, page) ? INFO_PANE_PX : 0);
    // Accounts for viewport horizontal padding (48px), scrollbar (7px), and ring safety margin (5px).
    const inner = Math.max(200, windowWidthPx - panes - 60);
    const [gaps, least] = pagesPerSpread === 3 ? [24, 100] : pagesPerSpread === 2 ? [16, 140] : [0, 180];
    return Math.max(least, Math.floor(((inner - gaps) / pagesPerSpread) * (zoomPct / 100)));
  }

  function computeRenderWidthPx(displayWidthPx: number): number {
    const raw = Math.max(displayWidthPx * 1.35, 800);
    // Quantize to 128px steps so live window resize doesn't trigger redundant PDFium re-renders
    return Math.min(4096, Math.ceil(raw / 128) * 128);
  }

  function pageMosaicKey(page: PageNode): string {
    const parts: string[] = [];
    for (const l of page.layers) {
      if (l.kind === 'visual_mosaic') {
        parts.push(
          `${l.id}:${Math.round(l.x_pct * 1000)},${Math.round(l.y_pct * 1000)},${Math.round(l.w_pct * 1000)},${Math.round(l.h_pct * 1000)},${l.block_px}`,
        );
      }
    }
    return parts.join('|');
  }

  const pagesPerSpread = $derived(
    viewMode === 'three_page' ? 3 : viewMode === 'two_page' ? 2 : 1,
  );
  const continuousShown = $derived(settings.continuousScroll && viewMode !== 'grid');

  const currentSpreadStart = $derived.by(() => {
    if (!activeTab || activeTab.pages.length === 0) return 0;
    const clamped = Math.min(selectedPageIdx, activeTab.pages.length - 1);
    return Math.floor(clamped / pagesPerSpread) * pagesPerSpread;
  });

  const currentSpreadPages = $derived.by(() => {
    if (!activeTab || activeTab.pages.length === 0) {
      return [] as Array<{ page: PageNode; idx: number }>;
    }
    const start = currentSpreadStart;
    const end = Math.min(activeTab.pages.length, start + pagesPerSpread);
    const list: Array<{ page: PageNode; idx: number }> = [];
    for (let i = start; i < end; i++) {
      list.push({ page: activeTab.pages[i], idx: i });
    }
    return list;
  });

  function pageHeightPx(page: PageNode, widthPx: number): number {
    const sideways = page.rotation % 180 === 90;
    const w = sideways ? page.heightPt : page.widthPt;
    const h = sideways ? page.widthPt : page.heightPt;
    return (widthPx * h) / Math.max(1, w);
  }

  // Thumbnail list. A row is 12 padding + image + 4 + 15 page number, then 6 gap + 19 split button + 6 gap.
  const THUMB_WIDTH_PX = 128;
  const THUMB_OWN_PX = 31;
  const THUMB_BELOW_PX = 31;
  const thumbTops = $derived.by(() => {
    const tops = [0];
    for (const p of activeTab?.pages ?? []) {
      tops.push(
        tops[tops.length - 1] + pageHeightPx(p, THUMB_WIDTH_PX) + THUMB_OWN_PX + THUMB_BELOW_PX,
      );
    }
    return tops;
  });
  const thumbFirst = $derived(rowAt(thumbTops, navPaneScrollTop - navPaneHeightPx));
  const thumbLast = $derived(rowAt(thumbTops, navPaneScrollTop + 2 * navPaneHeightPx));
  const thumbRows = $derived.by(() => {
    const pages = activeTab?.pages ?? [];
    return rowsToMount(thumbTops, thumbFirst, thumbLast, [selectedPageIdx]).map((idx) => ({
      page: pages[idx],
      idx,
    }));
  });

  // Continuous view and grid: all pages in one scroll area, `stackCols` pages to a row
  const VIEWPORT_PAD_PX = 24;
  const STACK_GAP_PX = 20;
  const GRID_LABEL_PX = 28;
  const stackCols = $derived(
    viewMode === 'grid' ? (windowWidthPx >= 1024 ? 4 : 3) : pagesPerSpread,
  );
  const stackPageWidthPx = $derived(
    viewMode === 'grid'
      ? (gridWidthPx - STACK_GAP_PX * (stackCols - 1)) / stackCols
      : activeTab && activePage
        ? fittedPageWidthPx(activeTab, activePage)
        : 0,
  );
  const stackTops = $derived.by(() => {
    const pages = activeTab?.pages ?? [];
    const tops = [0];
    for (let i = 0; i < pages.length; i += stackCols) {
      const rowHeight =
        viewMode === 'grid'
          ? stackPageWidthPx * 1.414 + GRID_LABEL_PX
          : Math.max(
              ...pages.slice(i, i + stackCols).map((p) => pageHeightPx(p, stackPageWidthPx)),
            );
      tops.push(tops[tops.length - 1] + rowHeight + STACK_GAP_PX);
    }
    return tops;
  });
  const stackFirst = $derived(rowAt(stackTops, viewportScrollTop - viewportHeightPx));
  const stackLast = $derived(rowAt(stackTops, viewportScrollTop + 2 * viewportHeightPx));
  const stackRows = $derived.by(() => {
    const pages = activeTab?.pages ?? [];
    const drawnRow = drawStart ? Math.floor(drawTargetPageIdx / stackCols) : null;
    return rowsToMount(stackTops, stackFirst, stackLast, [drawnRow]).map((row) => ({
      top: stackTops[row],
      pages: pages
        .slice(row * stackCols, (row + 1) * stackCols)
        .map((page, i) => ({ page, idx: row * stackCols + i })),
    }));
  });

  function pageImageUrl(tabId: string, page: PageNode, widthPx: number): string {
    return pageRenderUrl(
      tabId,
      page.nodeId,
      computeRenderWidthPx(widthPx),
      page.rotation,
      pageMosaicKey(page),
    );
  }

  // Compressed, the pages kept take about 100 MB if all are scans, and far less if they are text
  const thumbPictures = new PictureLoader(4, 25e6, true);
  const pagePictures = new PictureLoader(2, 400e6, false, thumbPictures);
  const MAX_ROWS_AHEAD = 12;
  let aheadTimer: ReturnType<typeof setTimeout> | undefined;
  let aheadRun = 0;

  /** Once the pages and thumbnails on screen are in, fetches what may be opened next (the following pages, then those
      the other tabs were left at, from the nearest tab on, right before left) so that it shows at once. */
  function fetchAhead() {
    clearTimeout(aheadTimer);
    const run = ++aheadRun;
    aheadTimer = setTimeout(async () => {
      if (!activeTab || viewMode === 'grid' || isHiddenInTray) return;
      const at = snapshot.tabs.indexOf(activeTab);
      const urls = snapshot.tabs
        .map((tab, i) => ({ tab, away: Math.abs(i - at) }))
        .reverse()
        .sort((a, b) => a.away - b.away)
        .flatMap(({ tab, away }) => {
          const idx = away ? pageIdxLeft(tab) : selectedPageIdx + pagesPerSpread;
          const from = idx - (idx % pagesPerSpread);
          if (from >= tab.pages.length) return [];
          const widthPx = fittedPageWidthPx(tab, tab.pages[from]);
          // Other tabs: the rows that fill the view, and one more where the reader may have stopped between two
          const rows = away
            ? Math.ceil(viewportHeightPx / pageHeightPx(tab.pages[from], widthPx)) +
              (placesLeft.has(tab.id) ? 1 : 0)
            : 1;
          return tab.pages
            .slice(from, from + rows * pagesPerSpread)
            .map((page) => pageImageUrl(tab.id, page, widthPx));
        })
        .slice(0, MAX_ROWS_AHEAD * pagesPerSpread);
      // One at a time: whatever the reader does next waits for one page at most
      for (const url of urls) {
        // Also after the first one: the reader may have moved on to another tab meanwhile
        if (pagePictures.busy || thumbPictures.busy) return fetchAhead();
        await pagePictures.keep(url);
        if (aheadRun !== run) return;
      }
    }, 100);
  }

  const canStepPrev = $derived(
    Boolean(activeTab && activeTab.pages.length > 0 && currentSpreadStart > 0),
  );

  const canStepNext = $derived(
    Boolean(
      activeTab &&
        activeTab.pages.length > 0 &&
        currentSpreadStart + pagesPerSpread < activeTab.pages.length,
    ),
  );

  const piiKindsPresent = $derived.by(() => {
    const map = new Map<string, { label: string; total: number; enabled: number }>();
    for (const m of piiMatches) {
      const cur = map.get(m.kind) ?? { label: m.kindLabel, total: 0, enabled: 0 };
      cur.total += 1;
      if (m.enabled) cur.enabled += 1;
      map.set(m.kind, cur);
    }
    return Array.from(map.entries()).map(([kind, info]) => ({ kind, ...info }));
  });

  const miniEditorLiveConflicts = $derived.by(() => {
    if (!evidenceMiniEditor || !activeTab) return [] as number[];
    const parsed = Math.floor(Number(evidenceMiniEditor.numberVal));
    if (!Number.isFinite(parsed) || parsed < 1) return [] as number[];
    return findDuplicateEvidencePages(
      activeTab,
      evidenceMiniEditor.prefix,
      parsed,
      evidenceMiniEditor.subNumber.trim() || null,
      { layerId: evidenceMiniEditor.layerId },
    );
  });

  const effectiveSelectedNodeIds = $derived.by(() => {
    if (!activeTab || activeTab.pages.length === 0) return [] as string[];
    const set = new Set(selectedPageNodeIds);
    const valid = activeTab.pages.filter((p) => set.has(p.nodeId)).map((p) => p.nodeId);
    if (valid.length > 0) return valid;
    return activePage ? [activePage.nodeId] : [];
  });

  const selectedPageIndices = $derived.by(() => {
    if (!activeTab || effectiveSelectedNodeIds.length === 0) return [] as number[];
    const set = new Set(effectiveSelectedNodeIds);
    const out: number[] = [];
    activeTab.pages.forEach((p, idx) => {
      if (set.has(p.nodeId)) out.push(idx);
    });
    return out;
  });

  const canMoveSelectionToStart = $derived.by(() => {
    const idxs = selectedPageIndices;
    if (!activeTab || idxs.length === 0 || idxs.length >= activeTab.pages.length) return false;
    return idxs[idxs.length - 1] !== idxs.length - 1;
  });

  const canMoveSelectionUp = $derived.by(() => {
    const idxs = selectedPageIndices;
    if (!activeTab || idxs.length === 0 || idxs.length >= activeTab.pages.length) return false;
    return idxs[0] > 0;
  });

  const canMoveSelectionDown = $derived.by(() => {
    const idxs = selectedPageIndices;
    if (!activeTab || idxs.length === 0 || idxs.length >= activeTab.pages.length) return false;
    return idxs[idxs.length - 1] < activeTab.pages.length - 1;
  });

  const canMoveSelectionToEnd = $derived.by(() => {
    const idxs = selectedPageIndices;
    if (!activeTab || idxs.length === 0 || idxs.length >= activeTab.pages.length) return false;
    return idxs[0] !== activeTab.pages.length - idxs.length;
  });

  function formatSelectedPagesLabel(indices: number[]): string {
    if (indices.length === 0) return '';
    if (indices.length === 1) return `${indices[0] + 1}페이지`;
    const isContiguous = indices.every((v, i) => i === 0 || v === indices[i - 1] + 1);
    if (isContiguous) {
      return `${indices.length}페이지 (${indices[0] + 1}~${indices[indices.length - 1] + 1}p)`;
    }
    const preview = indices
      .slice(0, 3)
      .map((i) => i + 1)
      .join(', ');
    return indices.length > 3
      ? `${indices.length}페이지 (${preview}p 외 ${indices.length - 3})`
      : `${indices.length}페이지 (${preview}p)`;
  }

  $effect(() => {
    const curTabId = activeTab?.id ?? null;
    if (curTabId !== prevActiveTabIdForEvEditor) {
      prevActiveTabIdForEvEditor = curTabId;
      evidenceMiniEditor = null;
      duplicateEvidenceWarning = null;
      textMiniEditor = null;
      textDrag = null;
      areaErasePrompt = null;
      selectedPageNodeIds = [];
      selectionAnchorIdx = null;
      pageContextMenu = null;
      canvasContextMenu = null;
      movePagesModal = null;
      areaSelection = null;
    }
  });

  $effect(() => {
    pageInputText = String(activeTab && activeTab.pages.length > 0 ? selectedPageIdx + 1 : 0);
  });

  $effect(() => {
    const cur = settings.continuousScroll;
    if (prevContinuousSetting === null) {
      prevContinuousSetting = cur;
      return;
    }
    if (cur !== prevContinuousSetting) {
      prevContinuousSetting = cur;
      if (cur) {
        void scrollToPageInContinuous(selectedPageIdx);
      } else {
        void resetPagedViewportScroll();
      }
    }
  });

  // Zooming, resizing the window or opening a side panel changes the height of every page in the continuous view. The
  // page being read keeps its place: decided before the pages get their new size, so that it stays in the document
  let stackShown: { tabId: string; cols: number; widthPx: number; tops: number[] } | null = null;
  let stackScrollTo = $state<number | null>(null);
  $effect.pre(() => {
    const before = stackShown;
    const now =
      continuousShown && activeTab?.pages.length
        ? { tabId: activeTab.id, cols: stackCols, widthPx: stackPageWidthPx, tops: stackTops }
        : null;
    stackShown = now;
    if (!now || before?.tabId !== now.tabId || before.cols !== now.cols) return;
    untrack(() => {
      const top =
        VIEWPORT_PAD_PX +
        scrollToKeepRow(
          before.tops,
          now.tops,
          now.widthPx / before.widthPx,
          viewportScrollTop - VIEWPORT_PAD_PX,
          viewportHeightPx,
          Math.floor(selectedPageIdx / now.cols),
        );
      if (Math.abs(top - viewportScrollTop) >= 1) viewportScrollTop = stackScrollTo = top;
    });
  });
  $effect(() => {
    if (stackScrollTo === null) return;
    programmaticScrollUntil = performance.now() + 260;
    scrollViewportTo(stackScrollTo);
    stackScrollTo = null;
  });

  $effect(() => {
    const tabId = activeTab?.id ?? null;
    const pageCount = activeTab?.pages.length ?? 0;
    const targetIdx = selectedPageIdx;
    const visible = showNavPane && navPaneTab === 'pages';
    const spreadMode = viewMode;
    // Track spread mode & pagesPerSpread so changing 1/2/3-page view re-centers the visible spread
    void pagesPerSpread;
    void spreadMode;

    const tabChanged = tabId !== prevThumbSyncTabId;
    const justBecameVisible = visible && !prevThumbSyncVisible;
    prevThumbSyncTabId = tabId;
    prevThumbSyncVisible = visible;

    const align = nextThumbScrollAlign;
    nextThumbScrollAlign = 'center';
    if (thumbAlignResetRaf !== null) {
      cancelAnimationFrame(thumbAlignResetRaf);
      thumbAlignResetRaf = null;
    }

    if (!visible || !tabId || pageCount === 0) return;
    const forceInstant = tabChanged || justBecameVisible;
    void tick().then(() => {
      syncThumbnailScrollToIndex(targetIdx, align, forceInstant);
    });
  });

  function startDeferredBootTasks() {
    if (deferredBootStarted || !isTauri()) return;
    deferredBootStarted = true;
    api.getAppVersion().then((v) => (appVersion = v)).catch(() => {});
    api
      .listStamps()
      .then((list) => {
        registeredStamps = list;
        if (list.length > 0 && !selectedStampId) {
          selectedStampId = list[0].id;
          stampSizeMm = list[0].defaultSizeMm;
        }
      })
      .catch(() => {});
    void syncBackendSettings();

    if (isMainWindow && !settings.dontAskDefaultViewer) {
      api
        .isDefaultViewerRegistered()
        .then((registered) => {
          if (!registered && !settings.dontAskDefaultViewer) {
            promptDontAsk = false;
            showDefaultViewerPrompt = true;
          }
        })
        .catch(() => {});
    }
  }

  function signalUiReady() {
    if (!thumbnailsReady) {
      thumbnailsReady = true;
    }
    if (!uiReadySignaled && isTauri()) {
      uiReadySignaled = true;
      void api.notifyUiReady().catch(() => {});
    }
    if (!deferredBootStarted) {
      setTimeout(startDeferredBootTasks, 120);
    }
  }

  function handleMainPageImageReady(img: HTMLImageElement | null) {
    if (uiReadySignaled && thumbnailsReady) return;
    if (img && typeof img.decode === 'function') {
      img
        .decode()
        .catch(() => {})
        .finally(() => signalUiReady());
    } else {
      signalUiReady();
    }
  }

  // Load PDF bookmarks lazily when the Bookmarks tab is opened (or well after first paint)
  $effect(() => {
    const tabId = activeTab?.id;
    const pageCount = activeTab?.pages.length ?? 0;
    const key = tabId ? `${tabId}:${pageCount}:${activeTab?.pages[0]?.nodeId}` : '';
    if (!tabId || pageCount === 0 || !isTauri()) {
      bookmarks = [];
      bookmarksLoadedKey = '';
      return;
    }
    if (navPaneTab !== 'bookmarks' || bookmarksLoadedKey === key) {
      return;
    }
    api
      .getTabBookmarks(tabId)
      .then((bms) => {
        if (activeTab?.id === tabId) {
          bookmarks = bms;
          bookmarksLoadedKey = key;
        }
      })
      .catch(() => {
        bookmarks = [];
      });
  });

  // Load detailed image metadata (EXIF, DPI, ICC, RGB/Luma histogram) lazily when viewing an image file
  $effect(() => {
    const tabId = activeTab?.id ?? '';
    const nodeId = activePage?.nodeId ?? '';
    const eligible = showImageInfoEligible && showImageInfoPane;
    if (!eligible || !tabId || !nodeId || !isTauri()) {
      if (!showImageInfoEligible) {
        imageInfo = null;
        imageInfoError = null;
        imageInfoLoadedKey = '';
      }
      return;
    }
    const key = `${tabId}:${nodeId}`;
    if (imageInfoLoadedKey === key) return;
    imageInfoLoadedKey = key;
    imageInfoLoading = true;
    imageInfoError = null;
    api
      .getImageMetadata(tabId, nodeId)
      .then((meta) => {
        if (activeTab?.id === tabId && activePage?.nodeId === nodeId) {
          imageInfo = meta;
          imageInfoError = null;
        }
      })
      .catch((err) => {
        if (activeTab?.id === tabId && activePage?.nodeId === nodeId) {
          imageInfo = null;
          imageInfoError = String(err);
        }
      })
      .finally(() => {
        if (activeTab?.id === tabId && activePage?.nodeId === nodeId) {
          imageInfoLoading = false;
        }
      });
  });

  function notify(msg: string, isError = false) {
    toastMessage = msg;
    toastError = isError;
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      toastMessage = null;
    }, 3600);
  }

  /** Where the reader left a tab: the page, and how far its top edge was above that of the view. */
  interface PlaceInTab {
    nodeId: string;
    idx: number;
    scrolledBy: number;
    widthPx: number;
    grid: boolean;
  }
  const placesLeft = new Map<string, PlaceInTab>();

  /** Where the row of a page starts in the scroll area. Screen by screen it is the only row there. */
  function rowStart(idx: number): number {
    const allRows = continuousShown || viewMode === 'grid';
    return VIEWPORT_PAD_PX + (allRows ? stackTops[Math.floor(idx / stackCols)] : 0);
  }

  function rememberPlace() {
    if (!activeTab || !activePage) return;
    placesLeft.set(activeTab.id, {
      nodeId: activePage.nodeId,
      idx: selectedPageIdx,
      scrolledBy: viewportScrollTop - rowStart(selectedPageIdx),
      widthPx: stackPageWidthPx,
      grid: viewMode === 'grid',
    });
  }

  /** The page a tab was left at, wherever it is now. Pages of a file saved anew by another program are all new. */
  function pageIdxLeft(tab: DocumentTab): number {
    const place = placesLeft.get(tab.id);
    if (!place) return 0;
    const idx = tab.pages.findIndex((p) => p.nodeId === place.nodeId);
    return idx >= 0 ? idx : Math.max(0, Math.min(place.idx, tab.pages.length - 1));
  }

  /** Goes to where the reader left the tab now in view, or to the start of one not seen before. */
  function returnToPlace() {
    const place = activeTab && placesLeft.get(activeTab.id);
    selectedPageIdx = activeTab ? pageIdxLeft(activeTab) : 0;
    let top = 0;
    if (place) {
      // Pages may be larger or smaller by now, or shown in the grid instead
      const scale = stackPageWidthPx / place.widthPx;
      const by = place.grid !== (viewMode === 'grid') ? -20 : place.scrolledBy;
      top = Math.max(0, Math.round(rowStart(selectedPageIdx) + (by > 0 ? by * scale : by)));
    }
    viewportScrollTop = stackScrollTo = top;
    navPaneScrollTop = Math.max(0, thumbTops[selectedPageIdx] - navPaneHeightPx / 2);
  }

  function applySnapshot(next: WorkspaceSnapshot, customToast?: string) {
    const prevTabId = snapshot.activeTabId;
    if (switchingToTabId && next.tabs.some((t) => t.id === switchingToTabId)) {
      next = { ...next, activeTabId: switchingToTabId };
    }
    if (next.activeTabId !== prevTabId) {
      rememberPlace();
      snapshot = next;
      returnToPlace();
    } else {
      snapshot = next;
      selectedPageIdx = Math.max(0, Math.min(selectedPageIdx, (activeTab?.pages.length ?? 0) - 1));
    }
    if (customToast) {
      notify(customToast);
    } else if (next.lastStatus) {
      notify(next.lastStatus);
    }
  }

  // Set until the backend knows about a tab switch: snapshots taken before that still name the old tab
  let switchingToTabId: string | null = null;

  /** Shows the tab at once; the backend only has to remember it. */
  async function activateTab(tabId: string) {
    if (tabId === snapshot.activeTabId) return;
    switchingToTabId = tabId;
    applySnapshot({ ...snapshot, lastStatus: null });
    const known = await api.setActiveTab(tabId).then(
      () => true,
      () => false,
    );
    if (switchingToTabId !== tabId) return;
    switchingToTabId = null;
    if (!known) applySnapshot(await api.getSnapshot());
  }

  async function syncBackendSettings() {
    if (!isTauri()) return;
    await api.setPreferNativeCom(settings.preferNativeCom).catch(() => {});
    await api.setImageMarginMm(settings.imageMarginMm).catch(() => {});
    await api.setNewWindowModifier(settings.newWindowModifier).catch(() => {});
  }

  // Keep native OS titlebar synced with this window's active document so multi-window Taskbar/Alt+Tab is clear
  $effect(() => {
    const title = activeTab
      ? `${activeTab.title} — SuperPDF`
      : 'SuperPDF — 초경량 PDF 편집기 · 퀵 뷰어';
    if (title === lastWindowTitle) return;
    lastWindowTitle = title;
    if (isTauri()) {
      void getCurrentWebviewWindow().setTitle(title).catch(() => {});
    }
  });

  function resetAllSettings() {
    settings = defaultSettings();
    void syncBackendSettings();
    notify('모든 설정과 단축키를 기본값으로 복원했습니다.');
  }

  async function startSilentBackgroundStage(info: UpdateInfo) {
    if (!info.assetUrl || !info.assetName || stagingUpdate) return;
    if (stagedUpdate && stagedUpdate.version === info.latestVersion) return;
    stagingUpdate = true;
    try {
      const staged = await api.stageGithubUpdate({
        version: info.latestVersion,
        assetUrl: info.assetUrl,
        assetName: info.assetName,
        assetSizeBytes: info.assetSizeBytes,
        installKind: info.installKind,
      });
      stagedUpdate = staged;
    } catch {
      // Silent background staging failed (offline/transient) -> leave availableUpdate pill for manual retry
    } finally {
      stagingUpdate = false;
    }
  }

  async function applyStagedRestartNow() {
    if (!isTauri()) return;
    try {
      const applied = await api.applyStagedUpdateNow(true);
      if (applied) return;
      if (availableUpdate?.assetUrl && availableUpdate?.assetName) {
        showUpdateModal = true;
        await api.downloadAndApplyUpdate(
          availableUpdate.assetUrl,
          availableUpdate.assetName,
          availableUpdate.installKind,
        );
      } else if (availableUpdate?.updateAvailable) {
        showUpdateModal = true;
      }
    } catch (e) {
      notify(`업데이트 적용 실패: ${e}`, true);
    }
  }

  async function checkForUpdates(manual: boolean): Promise<UpdateInfo | null> {
    if (!isTauri()) return null;
    try {
      const info = await api.checkGithubUpdate();
      appVersion = info.currentVersion;
      availableUpdate = info;
      if (info.updateAvailable) {
        if (!manual && settings.silentAutoUpdate && info.assetUrl && info.assetName) {
          // Silent "submarine patch": download & verify in background with ZERO interrupting modal;
          // applies automatically on app exit (or 1-click instant restart via subtle top pill).
          void startSilentBackgroundStage(info);
        } else if (manual || (info.latestVersion !== settings.skippedUpdateVersion && !showDefaultViewerPrompt)) {
          showUpdateModal = true;
        }
      } else if (manual) {
        notify(`현재 최신 버전(v${info.currentVersion})을 사용 중입니다.`);
      }
      return info;
    } catch (e) {
      if (manual) {
        notify(`업데이트 확인 실패: ${e}`, true);
      }
      return null;
    }
  }

  async function runBusy<T>(label: string, fn: () => Promise<T>): Promise<T | null> {
    busyMessage = label;
    try {
      return await fn();
    } catch (e) {
      notify(String(e), true);
      return null;
    } finally {
      busyMessage = null;
    }
  }

  // The mounted rows follow `viewportScrollTop`, so after a jump it must be right before the next paint
  function scrollViewportTo(top: number) {
    if (!viewportEl) return;
    viewportEl.scrollTop = top;
    viewportScrollTop = viewportEl.scrollTop;
  }

  async function resetPagedViewportScroll() {
    await tick();
    scrollViewportTo(0);
  }

  async function scrollToPageInContinuous(targetIdx: number) {
    programmaticScrollUntil = performance.now() + 260;
    await tick();
    const rowTop = stackTops[Math.floor(targetIdx / stackCols)];
    // Leave 20px above the page
    if (rowTop !== undefined) scrollViewportTo(VIEWPORT_PAD_PX + rowTop - 20);
  }

  function setPageViewMode(mode: 'single' | 'two_page' | 'three_page') {
    lastPageViewMode = mode;
    viewMode = mode;
    zoomPct = 100;
    if (settings.continuousScroll) {
      void scrollToPageInContinuous(selectedPageIdx);
    } else {
      void resetPagedViewportScroll();
    }
  }

  function setContinuousScroll(next: boolean) {
    settings.continuousScroll = next;
    if (viewMode === 'grid') {
      viewMode = lastPageViewMode;
      void (next ? scrollToPageInContinuous(selectedPageIdx) : resetPagedViewportScroll());
    }
    notify(
      next
        ? '연속해서 넘기기 — 페이지를 이어서 스크롤합니다'
        : `화면 단위로 넘기기 — 휠을 돌리면 ${pagesPerSpread}페이지씩 넘어갑니다`,
    );
  }

  function markLeftPaneInteraction() {
    nextThumbScrollAlign = 'nearest';
    if (thumbAlignResetRaf !== null) cancelAnimationFrame(thumbAlignResetRaf);
    thumbAlignResetRaf = requestAnimationFrame(() => {
      thumbAlignResetRaf = null;
      nextThumbScrollAlign = 'center';
    });
  }

  function syncSingleSelectionToIndex(nextIdx: number) {
    if (!activeTab || nextIdx < 0 || nextIdx >= activeTab.pages.length) return;
    if (selectedPageNodeIds.length <= 1) {
      selectedPageNodeIds = [activeTab.pages[nextIdx].nodeId];
      selectionAnchorIdx = nextIdx;
    }
  }

  function syncThumbnailScrollToIndex(
    targetIdx: number,
    align: 'center' | 'nearest' = 'center',
    forceInstant = false,
  ) {
    if (!showNavPane || navPaneTab !== 'pages' || !navPaneScrollEl || !thumbListEl || !activeTab) {
      return;
    }
    if (targetIdx < 0 || targetIdx >= activeTab.pages.length) return;

    const container = navPaneScrollEl;
    navPaneScrollTop = container.scrollTop;
    const viewHeight = container.clientHeight;
    if (viewHeight <= 0) return;
    const maxScroll = Math.max(0, container.scrollHeight - viewHeight);
    if (maxScroll <= 1) return;

    const listTop =
      container.scrollTop +
      thumbListEl.getBoundingClientRect().top -
      container.getBoundingClientRect().top;
    const topOf = (idx: number) => listTop + thumbTops[idx];
    const bottomOf = (idx: number) => listTop + thumbTops[idx + 1] - THUMB_BELOW_PX;

    let desiredTop = container.scrollTop;
    const pad = 10;

    if (align === 'nearest') {
      if (topOf(targetIdx) < container.scrollTop + pad) {
        desiredTop = topOf(targetIdx) - pad;
      } else if (bottomOf(targetIdx) > container.scrollTop + viewHeight - pad) {
        desiredTop = bottomOf(targetIdx) - viewHeight + pad;
      } else {
        return;
      }
    } else {
      const spreadSize = viewMode === 'grid' ? 1 : pagesPerSpread;
      const spreadStart = Math.floor(targetIdx / spreadSize) * spreadSize;
      const spreadEnd = Math.min(activeTab.pages.length - 1, spreadStart + spreadSize - 1);
      desiredTop = (topOf(spreadStart) + bottomOf(spreadEnd)) / 2 - viewHeight / 2;
      if (desiredTop > topOf(targetIdx) - pad) {
        desiredTop = topOf(targetIdx) - pad;
      }
    }

    desiredTop = Math.max(0, Math.min(maxScroll, Math.round(desiredTop)));
    const delta = Math.abs(desiredTop - container.scrollTop);
    if (delta < 2) return;

    const now = performance.now();
    const rapidScroll = now - lastThumbScrollAt < 160;
    const largeJump = delta > viewHeight * 1.6;
    const behavior: ScrollBehavior = forceInstant || rapidScroll || largeJump ? 'auto' : 'smooth';
    lastThumbScrollAt = now;
    container.scrollTo({ top: desiredTop, behavior });
    navPaneScrollTop = container.scrollTop;
  }

  function stepSpread(dir: -1 | 1): boolean {
    if (!activeTab || activeTab.pages.length === 0) return false;
    const step = pagesPerSpread;
    const nextIdx = dir > 0 ? currentSpreadStart + step : currentSpreadStart - step;
    if (nextIdx < 0 || nextIdx >= activeTab.pages.length) return false;
    selectedPageIdx = nextIdx;
    syncSingleSelectionToIndex(nextIdx);
    if (viewMode === 'grid') viewMode = lastPageViewMode;
    if (settings.continuousScroll) {
      void scrollToPageInContinuous(nextIdx);
    } else {
      void resetPagedViewportScroll();
    }
    return true;
  }

  function onViewportScroll() {
    if (viewportEl) viewportScrollTop = viewportEl.scrollTop;
    if (!settings.continuousScroll || viewMode === 'grid' || !viewportEl || !activeTab) return;
    if (performance.now() < programmaticScrollUntil) return;
    if (scrollSyncRaf !== null) return;
    scrollSyncRaf = requestAnimationFrame(() => {
      scrollSyncRaf = null;
      if (!viewportEl || !activeTab || !settings.continuousScroll || viewMode === 'grid') return;
      const vpRect = viewportEl.getBoundingClientRect();
      const maxScroll = Math.max(0, viewportEl.scrollHeight - viewportEl.clientHeight);
      const topFocusY = vpRect.top + Math.min(180, vpRect.height * 0.28);
      let focusY = topFocusY;
      if (maxScroll > 2) {
        const remainingBottom = Math.max(0, maxScroll - viewportEl.scrollTop);
        const bottomBand = Math.min(maxScroll, Math.max(1, vpRect.height * 0.45));
        if (remainingBottom < bottomBand) {
          const t = 1 - remainingBottom / bottomBand;
          const bottomFocusY = vpRect.bottom - Math.min(48, vpRect.height * 0.12);
          focusY = topFocusY + (bottomFocusY - topFocusY) * t;
        }
      }
      const nodes = viewportEl.querySelectorAll<HTMLElement>('[data-page-index]');
      let bestIdx = selectedPageIdx;
      let bestDist = Infinity;
      for (const el of nodes) {
        const idx = Number(el.dataset.pageIndex);
        if (Number.isNaN(idx)) continue;
        if (pagesPerSpread > 1 && idx % pagesPerSpread !== 0) continue;
        const r = el.getBoundingClientRect();
        const dist =
          focusY >= r.top && focusY <= r.bottom
            ? 0
            : Math.min(Math.abs(r.top - focusY), Math.abs(r.bottom - focusY));
        if (dist < bestDist) {
          bestDist = dist;
          bestIdx = idx;
          if (dist === 0) break;
        }
      }
      if (pagesPerSpread > 1) {
        const currentRowStart = Math.floor(selectedPageIdx / pagesPerSpread) * pagesPerSpread;
        if (bestIdx === currentRowStart) return;
      }
      if (bestIdx !== selectedPageIdx && bestIdx >= 0 && bestIdx < activeTab.pages.length) {
        selectedPageIdx = bestIdx;
        syncSingleSelectionToIndex(bestIdx);
      }
    });
  }

  function jumpToPage(oneBased: number) {
    if (!activeTab || activeTab.pages.length === 0) return;
    const nextIdx = Math.max(0, Math.min(activeTab.pages.length - 1, oneBased - 1));
    selectedPageIdx = nextIdx;
    syncSingleSelectionToIndex(nextIdx);
    if (viewMode === 'grid') viewMode = lastPageViewMode;
    if (settings.continuousScroll) {
      void scrollToPageInContinuous(nextIdx);
    } else {
      void resetPagedViewportScroll();
    }
  }

  function commitPageInput() {
    const parsed = parseInt(pageInputText, 10);
    if (!Number.isNaN(parsed)) {
      jumpToPage(parsed);
    } else {
      pageInputText = String(selectedPageIdx + 1);
    }
  }

  function selectCursorTool(tool: CursorTool) {
    cursorTool = tool;
    if (tool !== 'hand') {
      evidenceMiniEditor = null;
      textMiniEditor = null;
      textDrag = null;
    }
    canvasContextMenu = null;
    if (tool !== 'select_area') {
      areaSelection = null;
    }
    if (tool !== 'image_stamp' && tool !== 'stamp') {
      stampHover = null;
    }
    if (tool !== 'hand' && viewMode === 'grid') {
      viewMode = lastPageViewMode;
    }
  }

  function openNavPanel(tab: NavPaneTab) {
    showNavPane = true;
    navPaneTab = tab;
    if (tab === 'search') {
      setTimeout(() => leftSearchInputEl?.focus(), 30);
    } else if (tab === 'pii' && activeTab && piiMatches.length === 0 && !scanningPii) {
      void handleScanPii();
    }
  }

  function activateStampTool() {
    if (registeredStamps.length === 0) {
      showStampModal = true;
      return;
    }
    if (!selectedStampId && registeredStamps[0]) {
      selectedStampId = registeredStamps[0].id;
      stampSizeMm = registeredStamps[0].defaultSizeMm;
    }
    selectCursorTool('image_stamp');
  }

  function startStampingWith(stamp: RegisteredStamp) {
    selectedStampId = stamp.id;
    stampSizeMm = stamp.defaultSizeMm;
    selectCursorTool('image_stamp');
    notify(`"${stamp.name}" 도장 날인 모드 — 페이지의 원하는 위치를 클릭하세요.`);
  }

  function computeImageStampNormSize(
    page: PageNode,
    stamp: RegisteredStamp,
    sizeMm: number,
  ): { wPct: number; hPct: number } {
    const maxPt = (Math.max(8, sizeMm) * 72) / 25.4;
    const aspect = stamp.widthPx / Math.max(1, stamp.heightPx);
    const wPt = aspect >= 1 ? maxPt : maxPt * aspect;
    const hPt = aspect >= 1 ? maxPt / aspect : maxPt;
    return {
      wPct: Math.min(0.9, wPt / Math.max(1, page.widthPt)),
      hPct: Math.min(0.9, hPt / Math.max(1, page.heightPt)),
    };
  }

  async function placeImageStampAt(page: PageNode, cx: number, cy: number) {
    if (!activeTab || !selectedStamp) return;
    const { wPct, hPct } = computeImageStampNormSize(page, selectedStamp, stampSizeMm);
    const xPct = Math.max(0, Math.min(1 - wPct, cx - wPct / 2));
    const yPct = Math.max(0, Math.min(1 - hPct, cy - hPct / 2));
    const layer: EditLayer = {
      kind: 'image_stamp',
      id: crypto.randomUUID(),
      stamp_id: selectedStamp.id,
      stamp_name: selectedStamp.name,
      x_pct: xPct,
      y_pct: yPct,
      w_pct: wPct,
      h_pct: hPct,
      opacity: stampOpacity,
    };
    const next = await api.addLayer(activeTab.id, page.nodeId, layer).catch((err) => {
      notify(String(err), true);
      return null;
    });
    if (next) applySnapshot(next, `"${selectedStamp.name}" 도장을 날인했습니다.`);
  }

  function computeTextStampNormSize(
    page: PageNode,
    sizeMm: number,
    vertical: boolean,
  ): { wPct: number; hPct: number } {
    const effW = page.rotation % 180 === 90 ? page.heightPt : page.widthPt;
    const effH = page.rotation % 180 === 90 ? page.widthPt : page.heightPt;
    const longPt = (Math.max(16, sizeMm) * 72) / 25.4;
    const shortPt = longPt * 0.34;
    const wPt = vertical ? shortPt : longPt;
    const hPt = vertical ? longPt : shortPt;
    return {
      wPct: Math.min(0.85, Math.max(0.04, wPt / Math.max(1, effW))),
      hPct: Math.min(0.85, Math.max(0.03, hPt / Math.max(1, effH))),
    };
  }

  async function placeTextStampAt(page: PageNode, cx: number, cy: number) {
    if (!activeTab) return;
    const label = freeStampText.trim() || '원본대조필';
    const { wPct, hPct } = computeTextStampNormSize(page, textStampSizeMm, textStampVertical);
    const xPct = Math.max(0, Math.min(1 - wPct, cx - wPct / 2));
    const yPct = Math.max(0, Math.min(1 - hPct, cy - hPct / 2));
    const layer: EditLayer = {
      kind: 'stamp',
      id: crypto.randomUUID(),
      x_pct: xPct,
      y_pct: yPct,
      w_pct: wPct,
      h_pct: hPct,
      label,
      color_hex: textStampColor,
      vertical: textStampVertical,
    };
    const next = await api.addLayer(activeTab.id, page.nodeId, layer).catch((err) => {
      notify(String(err), true);
      return null;
    });
    if (next) applySnapshot(next, `"${label}" 마킹을 찍었습니다.`);
  }

  async function stampCertifiedCopyBottomRight(allPages: boolean) {
    if (!activeTab) return;
    const targets = allPages ? activeTab.pages : activePage ? [activePage] : [];
    if (targets.length === 0) return;
    const label = freeStampText.trim() || '원본대조필';
    const marginRightPt = (12 * 72) / 25.4;
    const marginBottomPt = (14 * 72) / 25.4;
    let latest: WorkspaceSnapshot | null = null;
    for (const p of targets) {
      const effW = p.rotation % 180 === 90 ? p.heightPt : p.widthPt;
      const effH = p.rotation % 180 === 90 ? p.widthPt : p.heightPt;
      const { wPct, hPct } = computeTextStampNormSize(p, textStampSizeMm, textStampVertical);
      const xPct = Math.max(0.02, 1 - wPct - marginRightPt / Math.max(1, effW));
      const yPct = Math.max(0.02, 1 - hPct - marginBottomPt / Math.max(1, effH));
      const layer: EditLayer = {
        kind: 'stamp',
        id: crypto.randomUUID(),
        x_pct: xPct,
        y_pct: yPct,
        w_pct: wPct,
        h_pct: hPct,
        label,
        color_hex: textStampColor,
        vertical: textStampVertical,
      };
      const res = await api.addLayer(activeTab.id, p.nodeId, layer).catch((err) => {
        notify(String(err), true);
        return null;
      });
      if (res) latest = res;
    }
    if (latest) {
      applySnapshot(
        latest,
        allPages
          ? `전체 ${targets.length}페이지 우하단에 "${label}" 마킹을 일괄 적용했습니다.`
          : `현재 페이지 우하단에 "${label}" 마킹을 적용했습니다.`,
      );
    }
  }

  function matchesShortcut(e: KeyboardEvent, combo: string): boolean {
    if (!combo) return false;
    const parts = combo.split('+').map((p) => p.trim().toLowerCase());
    const needCtrl = parts.includes('ctrl');
    const needAlt = parts.includes('alt');
    const needShift = parts.includes('shift');
    const mainKey = parts.find((p) => !['ctrl', 'alt', 'shift'].includes(p)) ?? '';

    if ((e.ctrlKey || e.metaKey) !== needCtrl) return false;
    if (e.altKey !== needAlt) return false;
    if (e.shiftKey !== needShift) return false;

    if (mainKey === ',') return e.key === ',' || e.code === 'Comma';
    if (mainKey === '.') return e.key === '.' || e.code === 'Period';
    if (mainKey === 'space') return e.key === ' ';
    if (mainKey === 'delete') return e.key === 'Delete';
    return e.key.toLowerCase() === mainKey;
  }

  function evidenceTokens(prefix: string, num: number, sub: string | null): string[] {
    const tokens: string[] = [];
    const p = prefix.trim();
    for (const ch of p) {
      if (ch.trim()) tokens.push(ch);
    }
    const cleanSub = sub?.trim() || '';
    if (p === '첨부') {
      tokens.push(String(num));
      if (cleanSub) {
        tokens.push('-');
        tokens.push(cleanSub);
      }
    } else {
      tokens.push('제', String(num), '호', '증');
      if (cleanSub) {
        tokens.push('의', cleanSub);
      }
    }
    return tokens;
  }

  function evidenceShortText(prefix: string, num: number, sub: string | null): string {
    const p = prefix.trim();
    const s = sub?.trim();
    if (p === '첨부') return s ? `첨부 ${num}-${s}` : `첨부 ${num}`;
    return s ? `${p} 제${num}호증의 ${s}` : `${p} 제${num}호증`;
  }

  function pageEvidenceLayers(page: PageNode): EvidenceStampLayer[] {
    return page.layers.filter((l): l is EvidenceStampLayer => l.kind === 'evidence_stamp');
  }

  function evidenceMatchKey(prefix: string, num: number, sub: string | null): string {
    return `${prefix.trim()}|${num}|${(sub ?? '').trim()}`;
  }

  function findDuplicateEvidencePages(
    tab: DocumentTab | null,
    prefix: string,
    num: number,
    sub: string | null,
    exclude?: { layerId?: string; replaceUnlockedSlot0NodeId?: string },
  ): number[] {
    if (!tab) return [];
    const targetKey = evidenceMatchKey(prefix, num, sub);
    const pages: number[] = [];
    tab.pages.forEach((p, idx) => {
      const hit = p.layers.some((l) => {
        if (l.kind !== 'evidence_stamp') return false;
        if (exclude?.layerId && l.id === exclude.layerId) return false;
        if (
          exclude?.replaceUnlockedSlot0NodeId &&
          p.nodeId === exclude.replaceUnlockedSlot0NodeId &&
          l.slot_index === 0 &&
          !l.locked
        ) {
          return false;
        }
        return evidenceMatchKey(l.prefix, l.number, l.sub_number) === targetKey;
      });
      if (hit) pages.push(idx + 1);
    });
    return pages;
  }

  function openEvidenceMiniPopup(
    nodeId: string,
    pageIdx: number,
    layer: EvidenceStampLayer,
    anchorEl: HTMLElement,
    preferRightSide = false,
  ) {
    const rect = anchorEl.getBoundingClientRect();
    const popupW = 264;
    const popupH = 244;
    const pad = 10;
    let x = preferRightSide ? rect.right + 8 : rect.left - popupW - 10;
    if (!preferRightSide && x < pad) {
      x = rect.right + 10;
    }
    if (x + popupW > window.innerWidth - pad) {
      x = Math.max(pad, window.innerWidth - popupW - pad);
    }
    let y = preferRightSide ? rect.top - 24 : rect.top + rect.height / 2 - popupH / 2;
    y = Math.max(pad, Math.min(window.innerHeight - popupH - pad, y));

    evidenceMiniEditor = {
      nodeId,
      pageIdx,
      layerId: layer.id,
      prefix: layer.prefix,
      numberVal: layer.number,
      subNumber: layer.sub_number ?? '',
      x: Math.round(x),
      y: Math.round(y),
    };
    duplicateEvidenceWarning = null;
    void tick().then(() => {
      evidenceMiniNumInputEl?.focus();
      evidenceMiniNumInputEl?.select();
    });
  }

  function dismissDuplicateEvidenceWarning() {
    duplicateEvidenceWarning = null;
    if (evidenceMiniEditor) {
      void tick().then(() => {
        evidenceMiniNumInputEl?.focus();
        evidenceMiniNumInputEl?.select();
      });
    }
  }

  function showDuplicateEvidenceWarning(warning: DuplicateEvidenceWarning) {
    duplicateEvidenceWarning = warning;
    void tick().then(() => {
      duplicateWarnModifyBtnEl?.focus();
    });
  }

  async function commitEvidenceMiniUpdate(
    tabId: string,
    nodeId: string,
    layerId: string,
    prefix: string,
    num: number,
    sub: string | null,
  ) {
    const next = await api
      .updateEvidenceStamp({
        tabId,
        nodeId,
        layerId,
        prefix,
        number: num,
        subNumber: sub,
      })
      .catch((e) => {
        notify(String(e), true);
        return null;
      });
    if (next) {
      applySnapshot(next);
      evidenceMiniEditor = null;
      duplicateEvidenceWarning = null;
    }
  }

  async function submitEvidenceMiniEditor() {
    if (!evidenceMiniEditor || !activeTab) return;
    const parsed = Math.floor(Number(evidenceMiniEditor.numberVal));
    if (!Number.isFinite(parsed) || parsed < 1) {
      notify('증거번호는 1 이상의 숫자로 입력해 주세요.', true);
      evidenceMiniNumInputEl?.focus();
      evidenceMiniNumInputEl?.select();
      return;
    }
    const cleanPrefix = evidenceMiniEditor.prefix.trim() || '노';
    const cleanSub = evidenceMiniEditor.subNumber.trim() || null;
    const tabId = activeTab.id;
    const { nodeId, layerId } = evidenceMiniEditor;

    const conflicts = findDuplicateEvidencePages(activeTab, cleanPrefix, parsed, cleanSub, {
      layerId,
    });
    if (conflicts.length > 0) {
      showDuplicateEvidenceWarning({
        label: evidenceShortText(cleanPrefix, parsed, cleanSub),
        conflictPages: conflicts,
        source: 'edit',
        onForceApply: () =>
          commitEvidenceMiniUpdate(tabId, nodeId, layerId, cleanPrefix, parsed, cleanSub),
      });
      return;
    }

    await commitEvidenceMiniUpdate(tabId, nodeId, layerId, cleanPrefix, parsed, cleanSub);
  }

  async function deleteEvidenceFromMiniEditor() {
    if (!evidenceMiniEditor) return;
    const { nodeId, layerId } = evidenceMiniEditor;
    evidenceMiniEditor = null;
    duplicateEvidenceWarning = null;
    await removeLayer(nodeId, layerId);
  }

  function shouldShowFooterOnPage(page: PageNode): boolean {
    const f = settings.corporateFooter;
    if (!f.enabled) return false;
    if (!f.firmName.trim() && !f.address.trim() && !f.contact.trim()) return false;
    return !f.applyToBriefOnly || page.role === 'brief';
  }

  async function executePlaceEvidenceStamp(
    tabId: string,
    nodeId: string,
    prefix: string,
    num: number,
    sub: string | null,
  ) {
    const next = await api
      .placeEvidenceStamp({
        tabId,
        nodeId,
        prefix,
        number: num,
        subNumber: sub,
        colorHex: settings.evidenceColor,
        fontSizePt: settings.evidenceFontPt,
        rightMarginMm: settings.evidenceRightMarginMm,
        locked: evLocked,
        appendMultiple: evAppendMultiple,
      })
      .catch((e) => {
        notify(String(e), true);
        return null;
      });
    if (next) {
      applySnapshot(next);
      if (!evAppendMultiple && !sub) {
        evNumber = num + 1;
      }
      selectCursorTool('hand');
    }
  }

  async function stampEvidenceFixedOnPage(nodeId: string) {
    if (!activeTab) return;
    const prefix = settings.evidencePrefix;
    const num = Math.max(1, Math.floor(Number(evNumber) || 1));
    const sub = evSubNumber.trim() || null;
    const tabId = activeTab.id;

    const conflicts = findDuplicateEvidencePages(
      activeTab,
      prefix,
      num,
      sub,
      evAppendMultiple ? undefined : { replaceUnlockedSlot0NodeId: nodeId },
    );
    if (conflicts.length > 0) {
      showDuplicateEvidenceWarning({
        label: evidenceShortText(prefix, num, sub),
        conflictPages: conflicts,
        source: 'place',
        onForceApply: async () => {
          duplicateEvidenceWarning = null;
          await executePlaceEvidenceStamp(tabId, nodeId, prefix, num, sub);
        },
      });
      return;
    }

    await executePlaceEvidenceStamp(tabId, nodeId, prefix, num, sub);
  }

  async function handleAutoNumberEvidence() {
    if (!activeTab) return;
    const next = await api
      .autoNumberEvidence({
        tabId: activeTab.id,
        prefix: settings.evidencePrefix,
        startNumber: Math.max(1, Number(evNumber) || 1),
        colorHex: settings.evidenceColor,
        fontSizePt: settings.evidenceFontPt,
        rightMarginMm: settings.evidenceRightMarginMm,
        everyPage: evAutoEveryPage,
      })
      .catch((e) => {
        notify(String(e), true);
        return null;
      });
    if (next) applySnapshot(next);
  }

  let imageStepsLeft = 0;
  let steppingImage = false;

  // Keys pressed while a photo is still opening add up to one jump, so a held arrow key never lags behind
  async function handleNavigateSiblingImage(delta: number) {
    if (!activeTab || !activeTab.siblingImageNav) return;
    imageStepsLeft += delta;
    if (steppingImage) return;
    steppingImage = true;
    const tabId = activeTab.id;
    while (imageStepsLeft !== 0 && activeTab?.id === tabId) {
      const steps = imageStepsLeft;
      imageStepsLeft = 0;
      const next = await api.navigateSiblingImage(tabId, steps).catch((e) => {
        notify(String(e), true);
        return null;
      });
      if (next) applySnapshot(next);
    }
    imageStepsLeft = 0;
    steppingImage = false;
  }

  async function handleDeleteCurrentImageFile() {
    if (!activeTab || !isStandaloneImageTab || deletingImageFile || !isTauri()) return;
    deletingImageFile = true;
    try {
      const next = await api.deleteSiblingImage(activeTab.id);
      imageInfoLoadedKey = '';
      applySnapshot(next);
    } catch (e) {
      notify(String(e), true);
    } finally {
      deletingImageFile = false;
    }
  }

  async function handleRevealCurrentImageInExplorer() {
    if (!activeTab || !activePage || !isTauri()) return;
    try {
      await api.revealImageInExplorer(activeTab.id, activePage.nodeId);
    } catch (e) {
      notify(String(e), true);
    }
  }

  function copyInfoText(text: string, label: string) {
    navigator.clipboard
      ?.writeText(text)
      .then(() => notify(`${label}을(를) 복사했습니다.`))
      .catch(() => notify('클립보드 복사에 실패했습니다.', true));
  }

  function clearTransientMemoryState() {
    aheadRun++;
    pagePictures.forgetKept();
    thumbPictures.forgetKept();
    searchHits = [];
    piiMatches = [];
    bookmarks = [];
    bookmarksLoadedKey = '';
    imageInfo = null;
    imageInfoLoadedKey = '';
    imageInfoError = null;
    areaSelection = null;
    extractedTextPreview = null;
    evidenceMiniEditor = null;
    textMiniEditor = null;
    textDrag = null;
    areaErasePrompt = null;
    pageContextMenu = null;
    canvasContextMenu = null;
  }

  function cancelCtrlQFlow() {
    if (ctrlQHoldRaf !== null) {
      cancelAnimationFrame(ctrlQHoldRaf);
      ctrlQHoldRaf = null;
    }
    if (ctrlQTrayTimer !== null) {
      clearTimeout(ctrlQTrayTimer);
      ctrlQTrayTimer = null;
    }
    ctrlQState = 'idle';
    ctrlQProgress = 0;
    ctrlQRemainSec = CTRL_Q_HOLD_MS / 1000;
  }

  async function hideWindowToTray() {
    cancelCtrlQFlow();
    showFileMenu = false;
    showPageOptionsMenu = false;
    if (!isTauri()) return;
    isHiddenInTray = true;
    clearTransientMemoryState();
    await api.hideToTray().catch(() => {});
  }

  function startCtrlQHold() {
    if (ctrlQTrayTimer !== null) {
      clearTimeout(ctrlQTrayTimer);
      ctrlQTrayTimer = null;
    }
    if (ctrlQState === 'holding') return;
    ctrlQState = 'holding';
    ctrlQHoldStart = performance.now();
    ctrlQProgress = 0;
    ctrlQRemainSec = CTRL_Q_HOLD_MS / 1000;

    const step = () => {
      if (ctrlQState !== 'holding') return;
      const elapsed = performance.now() - ctrlQHoldStart;
      ctrlQProgress = Math.min(1, elapsed / CTRL_Q_HOLD_MS);
      ctrlQRemainSec = Math.max(0, (CTRL_Q_HOLD_MS - elapsed) / 1000);
      if (elapsed >= CTRL_Q_HOLD_MS) {
        cancelCtrlQFlow();
        requestQuitApp();
        return;
      }
      ctrlQHoldRaf = requestAnimationFrame(step);
    };
    ctrlQHoldRaf = requestAnimationFrame(step);
  }

  function releaseCtrlQHoldEarly() {
    if (ctrlQState !== 'holding') return;
    if (ctrlQHoldRaf !== null) {
      cancelAnimationFrame(ctrlQHoldRaf);
      ctrlQHoldRaf = null;
    }
    ctrlQState = 'hiding_to_tray';
    ctrlQProgress = 0;
    ctrlQRemainSec = CTRL_Q_HOLD_MS / 1000;
    ctrlQTrayTimer = setTimeout(() => {
      ctrlQTrayTimer = null;
      void hideWindowToTray();
    }, CTRL_Q_TRAY_DELAY_MS);
  }

  async function requestCloseTab(tabId: string) {
    const tab = snapshot.tabs.find((t) => t.id === tabId);
    if (!tab) return;
    if (tab.dirty && tab.pages.length > 0) {
      unsavedPrompt = { mode: 'close_tab', tabs: [tab], targetTabId: tab.id };
      return;
    }
    const next = await api.closeTab(tab.id).catch((e) => {
      notify(String(e), true);
      return null;
    });
    if (next) {
      applySnapshot(next);
      if (next.tabs.length === 0) {
        clearTransientMemoryState();
        copiedPageRef = null;
      }
    }
  }

  async function handleCloseActiveTab() {
    if (!activeTab) {
      if (!isTauri()) return;
      cancelCtrlQFlow();
      showFileMenu = false;
      showPageOptionsMenu = false;
      await api.closeEmptyWindowOrHideToTray().catch(() => {});
      return;
    }
    await requestCloseTab(activeTab.id);
  }

  function requestCloseCurrentWindow() {
    cancelCtrlQFlow();
    showFileMenu = false;
    if (!isTauri()) return;
    const dirtyTabs = snapshot.tabs.filter((t) => t.dirty && t.pages.length > 0);
    if (dirtyTabs.length > 0) {
      unsavedPrompt = { mode: 'close_window', tabs: dirtyTabs };
      return;
    }
    void api.closeCurrentWindow();
  }

  function requestQuitApp() {
    cancelCtrlQFlow();
    showFileMenu = false;
    if (!isTauri()) return;
    const dirtyTabs = snapshot.tabs.filter((t) => t.dirty && t.pages.length > 0);
    if (dirtyTabs.length > 0) {
      unsavedPrompt = { mode: 'quit_app', tabs: dirtyTabs };
      return;
    }
    void api.quitApp(false);
  }

  async function handleUnsavedSaveAndProceed() {
    if (!unsavedPrompt || savingBeforeClose) return;
    const prompt = unsavedPrompt;
    savingBeforeClose = true;
    try {
      for (const tabRef of prompt.tabs) {
        const fresh = snapshot.tabs.find((t) => t.id === tabRef.id);
        if (!fresh || !fresh.dirty || fresh.pages.length === 0) continue;
        const ok = await saveTabToPdf(fresh, false);
        if (!ok) {
          const remaining = prompt.tabs
            .map((t) => snapshot.tabs.find((st) => st.id === t.id))
            .filter((t): t is DocumentTab => Boolean(t && t.dirty && t.pages.length > 0));
          unsavedPrompt = remaining.length > 0 ? { ...prompt, tabs: remaining } : null;
          return;
        }
      }
      unsavedPrompt = null;
      if (prompt.mode === 'quit_app') {
        if (isTauri()) await api.quitApp(false);
      } else if (prompt.mode === 'close_window') {
        if (isTauri()) await api.closeCurrentWindow();
      } else if (prompt.targetTabId) {
        const next = await api.closeTab(prompt.targetTabId).catch((e) => {
          notify(String(e), true);
          return null;
        });
        if (next) applySnapshot(next);
      }
    } finally {
      savingBeforeClose = false;
    }
  }

  async function handleUnsavedDiscardAndProceed() {
    if (!unsavedPrompt || savingBeforeClose) return;
    const prompt = unsavedPrompt;
    unsavedPrompt = null;
    if (prompt.mode === 'quit_app') {
      if (isTauri()) await api.quitApp(true);
    } else if (prompt.mode === 'close_window') {
      if (isTauri()) await api.closeCurrentWindow();
    } else if (prompt.targetTabId) {
      const next = await api.closeTab(prompt.targetTabId).catch((e) => {
        notify(String(e), true);
        return null;
      });
      if (next) applySnapshot(next);
    }
  }

  function adjustUiScale(dir: -1 | 1) {
    const nextFont = Math.max(MIN_UI_FONT_PX, Math.min(MAX_UI_FONT_PX, settings.uiFontPx + dir));
    const nextIcon = Math.max(
      MIN_TOOLBAR_ICON_PX,
      Math.min(MAX_TOOLBAR_ICON_PX, settings.toolbarIconPx + dir * 2),
    );
    if (nextFont === settings.uiFontPx && nextIcon === settings.toolbarIconPx) {
      notify(dir > 0 ? '인터페이스 크기가 최대입니다.' : '인터페이스 크기가 최소입니다.');
      return;
    }
    settings.uiFontPx = nextFont;
    settings.toolbarIconPx = nextIcon;
    notify(`인터페이스 크기: 글자 ${nextFont}px · 아이콘 ${nextIcon}px (Ctrl++ / Ctrl+-)`);
  }

  async function cycleTab(delta: number) {
    if (snapshot.tabs.length < 2) return;
    const cur = snapshot.tabs.findIndex((t) => t.id === activeTab?.id);
    const nextIdx = (cur + delta + snapshot.tabs.length) % snapshot.tabs.length;
    await activateTab(snapshot.tabs[nextIdx].id);
  }

  function resolveCtrlTabIndex(e: KeyboardEvent): number | null {
    if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return null;
    if (e.code.startsWith('Digit') || e.code.startsWith('Numpad')) {
      const d = e.code.replace('Digit', '').replace('Numpad', '');
      if (d.length === 1 && d >= '0' && d <= '9') {
        return d === '0' ? 9 : Number(d) - 1;
      }
    }
    if (e.key.length === 1 && e.key >= '0' && e.key <= '9') {
      return e.key === '0' ? 9 : Number(e.key) - 1;
    }
    return null;
  }

  async function switchToTabIndex(tabIdx: number) {
    const target = snapshot.tabs[tabIdx];
    if (target) await activateTab(target.id);
  }

  async function handleOpenNewWindow() {
    showFileMenu = false;
    tabContextMenu = null;
    if (!isTauri()) return;
    await api.openNewWindow().catch((err) => {
      notify(String(err), true);
    });
  }

  async function detachTabToNewWindow(tabId: string, useCursorPos: boolean) {
    tabContextMenu = null;
    if (!isTauri()) return;
    const res = await api.detachTabToWindow(tabId, useCursorPos).catch((err) => {
      notify(String(err), true);
      return null;
    });
    if (!res || res.closedSourceWindow) return;
    placesLeft.delete(tabId);
    applySnapshot(res.snapshot);
    if (res.snapshot.tabs.length === 0) {
      clearTransientMemoryState();
      copiedPageRef = null;
    }
    notify(
      res.action === 'docked'
        ? '탭을 다른 SuperPDF 창으로 합쳤습니다.'
        : '탭을 새 창 뷰어로 분리했습니다.',
    );
  }

  function onTabPointerDown(e: PointerEvent, tabId: string) {
    if (e.button !== 0 || (e.target as HTMLElement).closest('button')) return;
    tabContextMenu = null;
    if (activeTab?.id !== tabId) {
      void activateTab(tabId);
    }
    const originalTabs = snapshot.tabs;
    const tabTitle = originalTabs.find((t) => t.id === tabId)?.title ?? '';
    dragByMouse(
      e,
      {
        start: () => {
          draggedTabId = tabId;
          detachingTab = null;
        },
        follow: (x, y, elapsedMs) => {
          if (!tabStripEl) return;
          const strip = tabStripEl.getBoundingClientRect();
          if (
            isTauri() &&
            shouldDetachTab(x, y, strip, window.innerWidth, window.innerHeight, originalTabs.length)
          ) {
            detachingTab = { id: tabId, title: tabTitle, x, y };
            if (snapshot.tabs !== originalTabs && snapshot.tabs.length === originalTabs.length) {
              snapshot = { ...snapshot, tabs: originalTabs };
            }
            return;
          }
          if (detachingTab) detachingTab = null;
          // Held at an end of the strip, the tab goes on to where the other tabs are out of view
          tabStripEl.scrollLeft += edgeScrollSpeed(x, strip.left, strip.right) * elapsedMs;
          placeDraggedTab(x);
        },
        end: async (how) => {
          const shouldDetach = Boolean(detachingTab);
          draggedTabId = null;
          detachingTab = null;
          if (how === 'cancelled') {
            if (snapshot.tabs.length === originalTabs.length) {
              snapshot = { ...snapshot, tabs: originalTabs };
            }
            return;
          }
          if (shouldDetach) {
            await detachTabToNewWindow(tabId, true);
            return;
          }
          const to = snapshot.tabs.findIndex((t) => t.id === tabId);
          if (to < 0) return; // Closed meanwhile
          const next = await api.moveTab(tabId, to).catch((err) => {
            notify(String(err), true);
            return null;
          });
          applySnapshot(next ?? { ...(await api.getSnapshot()), lastStatus: null });
        },
      },
      { captureTarget: tabStripEl },
    );
  }

  function openTabContextMenu(e: MouseEvent, tab: DocumentTab) {
    e.preventDefault();
    e.stopPropagation();
    showFileMenu = false;
    pageContextMenu = null;
    const menuW = 196;
    const menuH = 128;
    tabContextMenu = {
      x: Math.max(8, Math.min(e.clientX, window.innerWidth - menuW - 8)),
      y: Math.max(8, Math.min(e.clientY, window.innerHeight - menuH - 8)),
      tabId: tab.id,
      title: tab.title,
    };
  }

  /** Puts the dragged tab behind the tabs whose middle is left of the mouse. */
  function placeDraggedTab(mouseX: number) {
    const tabs = snapshot.tabs;
    const from = tabs.findIndex((t) => t.id === draggedTabId);
    const to = tabs.filter((_, i) => {
      const box = tabStripEl?.children[i]?.getBoundingClientRect();
      return i !== from && box && box.left + box.width / 2 < mouseX;
    }).length;
    if (from < 0 || from === to) return;
    const moved = tabs.filter((_, i) => i !== from);
    moved.splice(to, 0, tabs[from]);
    snapshot = { ...snapshot, tabs: moved };
  }

  async function setActivePageRole(role: PageRole) {
    if (!activeTab || !activePage) return;
    const next = await api.setPagesRole(activeTab.id, [activePage.nodeId], role).catch((e) => {
      notify(String(e), true);
      return null;
    });
    if (next) applySnapshot(next);
  }

  async function copyAreaSelectionToClipboard() {
    if (!areaSelection || !isTauri() || copyingClipboard) return;
    const sel = areaSelection;
    copyingClipboard = true;
    try {
      const res = await api.copyPageImageToClipboard(sel.tabId, sel.nodeId, 1600, {
        xPct: sel.x,
        yPct: sel.y,
        wPct: sel.w,
        hPct: sel.h,
      });
      copiedPageRef = null;
      notify(`선택 영역을 클립보드에 복사했습니다 (${res.widthPx}×${res.heightPx}px · 모자이크/편집 반영)`);
    } catch (e) {
      notify(`선택 영역 복사 실패: ${e}`, true);
    } finally {
      copyingClipboard = false;
    }
  }

  async function copyWholePageToClipboard(rememberPageRef: boolean) {
    if (!activeTab || !activePage || !isTauri() || copyingClipboard) return;
    const tabId = activeTab.id;
    const nodeId = activePage.nodeId;
    const pageNum = selectedPageIdx + 1;
    copyingClipboard = true;
    try {
      const res = await api.copyPageImageToClipboard(tabId, nodeId, 1800, null);
      copiedPageRef = rememberPageRef
        ? { tabId, nodeId, clipboardSeq: res.clipboardSeq }
        : null;
      notify(
        rememberPageRef
          ? `${pageNum}페이지를 복사했습니다 (${res.widthPx}×${res.heightPx}px · 모자이크/편집 반영)`
          : `${pageNum}페이지 이미지를 클립보드에 복사했습니다 (${res.widthPx}×${res.heightPx}px · 모자이크/편집 반영)`,
      );
    } catch (e) {
      notify(`클립보드 복사 실패: ${e}`, true);
    } finally {
      copyingClipboard = false;
    }
  }

  async function copyCurrentPageImageToClipboard() {
    if (areaSelection && activeTab && areaSelection.tabId === activeTab.id) {
      await copyAreaSelectionToClipboard();
      return;
    }
    await copyWholePageToClipboard(false);
  }

  /** Shows an empty page to paste or drop something into. Files are only asked for with its own button. */
  async function openNewPage() {
    const next = await api.newTab().catch((e) => {
      notify(String(e), true);
      return null;
    });
    if (next) applySnapshot(next);
  }

  async function pickAndIngestFiles(
    targetMode: 'merge_end' | 'new_tab' = 'merge_end',
    filterPreset: 'all' | 'hwp' | 'docx' | 'image' = 'all',
  ) {
    showFileMenu = false;
    if (!isTauri()) {
      notify('데스크톱 앱(Tauri) 환경에서 파일 선택이 활성화됩니다.');
      return;
    }
    const filters =
      filterPreset === 'hwp'
        ? [{ name: '한글 문서 (HWP / HWPX)', extensions: ['hwp', 'hwpx'] }]
        : filterPreset === 'docx'
          ? [{ name: 'Word 문서 (DOCX)', extensions: ['docx'] }]
          : filterPreset === 'image'
            ? [{ name: '이미지 파일', extensions: ['png', 'jpg', 'jpeg', 'webp', 'bmp', 'gif', 'tif', 'tiff'] }]
            : [
                {
                  name: '지원 문서 및 이미지',
                  extensions: [
                    'pdf',
                    'png',
                    'jpg',
                    'jpeg',
                    'webp',
                    'bmp',
                    'gif',
                    'tif',
                    'tiff',
                    'hwp',
                    'hwpx',
                    'docx',
                  ],
                },
              ];

    const selected = await openDialog({
      multiple: true,
      title: 'PDF · 이미지 · HWP · HWPX · DOCX 파일 열기',
      filters,
    });
    if (!selected) return;
    const paths = Array.isArray(selected) ? selected : [selected];
    if (paths.length === 0) return;

    const next = await runBusy(`${paths.length}개 파일 변환 및 불러오는 중...`, () =>
      api.ingestFiles(paths, targetMode),
    );
    if (next) applySnapshot(next);
  }

  /** What a save dialog starts with: the file name, in the folder of the document if it has one. */
  async function defaultSavePath(tab: DocumentTab, fileName: string): Promise<string> {
    const dir = await api.getSaveDir(tab.id);
    return dir ? `${dir}\\${fileName}` : fileName;
  }

  async function saveTabToPdf(tab: DocumentTab, forceSaveAs: boolean): Promise<boolean> {
    showFileMenu = false;
    if (!isTauri()) return false;
    const tabExportableCount = tab.pages.filter((p) => includeBrief || p.role !== 'brief').length;
    if (tabExportableCount === 0) {
      notify(`"${tab.title}"에 저장할 페이지가 없습니다.`, true);
      return false;
    }

    let savePath: string | null = !forceSaveAs && tab.savePath ? tab.savePath : null;
    if (!savePath) {
      const fileName = tab.title.toLowerCase().endsWith('.pdf')
        ? tab.title
        : `${tab.title.replace(/\.[^.]+$/, '')}.pdf`;
      const defaultPath = tab.savePath ?? (await defaultSavePath(tab, fileName));
      const picked = await saveDialog({
        title: forceSaveAs ? '다른 이름으로 PDF 저장' : 'PDF 저장',
        defaultPath,
        filters: [{ name: 'PDF 문서', extensions: ['pdf'] }],
      });
      if (!picked) return false;
      savePath = picked;
    }

    const report = await runBusy('PDF 병합·증거번호 벡터 합성·보안 저장 중...', () =>
      api.exportTab(tab.id, {
        outputPath: savePath!,
        stripMetadata: settings.stripMetadata,
        normalizeA4: settings.normalizeA4,
        compression: settings.compression,
        redactDpi: 300,
        includeBrief,
        corporateFooter: settings.corporateFooter.enabled ? settings.corporateFooter : null,
      }),
    );
    if (!report) return false;

    const latest = await api.getSnapshot().catch(() => null);
    if (latest) applySnapshot(latest);

    const kb = (report.fileSizeBytes / 1024).toFixed(1);
    const savedName = savePath.split(/[\\/]/).pop() ?? tab.title;
    notify(
      `저장 완료: ${savedName} (${report.pageCount}p · ${kb} KB · ${report.elapsedMs}ms${
        report.sanitizedPages > 0 ? ` · 영구삭제 ${report.sanitizedPages}p` : ''
      })`,
    );
    return true;
  }

  async function handleSavePdf() {
    if (!activeTab) return;
    await saveTabToPdf(activeTab, false);
  }

  async function handleSavePdfAs() {
    if (!activeTab) return;
    await saveTabToPdf(activeTab, true);
  }

  function openPrintModal() {
    showFileMenu = false;
    pageContextMenu = null;
    canvasContextMenu = null;
    evidenceMiniEditor = null;
    textMiniEditor = null;
    areaErasePrompt = null;
    if (!activeTab || activeTab.pages.length === 0) {
      notify('인쇄할 문서가 열려 있지 않습니다.', true);
      return;
    }
    showPrintModal = true;
  }

  async function handleExportPngs() {
    showFileMenu = false;
    if (!activeTab || activeTab.pages.length === 0 || !isTauri()) return;
    const outDir = await openDialog({
      directory: true,
      title: 'PNG 이미지를 저장할 폴더 선택',
      defaultPath: (await api.getSaveDir(activeTab.id)) ?? undefined,
    });
    if (!outDir || Array.isArray(outDir)) return;
    const files = await runBusy('전체 페이지 고해상도 PNG 변환 중...', () =>
      api.exportTabPngs(activeTab.id, outDir, 1654),
    );
    if (files) notify(`${files.length}개 PNG 이미지 저장 완료`);
  }

  async function handleExtractText() {
    showFileMenu = false;
    if (!activeTab || activeTab.pages.length === 0 || !isTauri()) return;
    const text = await runBusy('문서 본문 텍스트 추출 중...', () =>
      api.extractTabText(activeTab.id),
    );
    if (text !== null) {
      extractedTextPreview = text || '(추출된 텍스트가 없습니다)';
    }
  }

  async function handleRotatePages(nodeIds: string[], delta = 90) {
    if (!activeTab || nodeIds.length === 0) return;
    pageContextMenu = null;
    canvasContextMenu = null;
    const next = await api.rotatePages(activeTab.id, nodeIds, delta).catch((e) => {
      notify(String(e), true);
      return null;
    });
    if (next) applySnapshot(next);
  }

  async function handleRotate(nodeId: string, delta = 90) {
    await handleRotatePages([nodeId], delta);
  }

  async function handleRotateSelected(delta = 90) {
    const ids = effectiveSelectedNodeIds;
    if (ids.length === 0) return;
    await handleRotatePages(ids, delta);
  }

  async function handleRotateAll(delta = 90) {
    showPageOptionsMenu = false;
    if (!activeTab || activeTab.pages.length === 0) return;
    const ids = activeTab.pages.map((p) => p.nodeId);
    await handleRotatePages(ids, delta);
  }

  async function handleDeletePages(nodeIds: string[]) {
    if (!activeTab || nodeIds.length === 0) return;
    pageContextMenu = null;
    canvasContextMenu = null;
    const next = await api.deletePages(activeTab.id, nodeIds).catch((e) => {
      notify(String(e), true);
      return null;
    });
    if (next) {
      selectedPageNodeIds = [];
      selectionAnchorIdx = null;
      applySnapshot(next);
    }
  }

  async function handleDelete(nodeId: string) {
    await handleDeletePages([nodeId]);
  }

  async function handleDeleteSelected() {
    const ids = effectiveSelectedNodeIds;
    if (ids.length === 0) return;
    await handleDeletePages(ids);
  }

  async function handleDuplicatePages(nodeIds: string[]) {
    if (!activeTab || nodeIds.length === 0) return;
    pageContextMenu = null;
    const next = await api.duplicatePages(activeTab.id, nodeIds).catch((e) => {
      notify(String(e), true);
      return null;
    });
    if (next) applySnapshot(next);
  }

  async function handleDuplicate(nodeId: string) {
    await handleDuplicatePages([nodeId]);
  }

  async function handleDuplicateSelected() {
    const ids = effectiveSelectedNodeIds;
    if (ids.length === 0) return;
    await handleDuplicatePages(ids);
  }

  function handleThumbnailClick(
    e: MouseEvent,
    page: PageNode,
    idx: number,
    stayInGrid = false,
    fromLeftPane = false,
  ) {
    if (!activeTab) return;
    pageContextMenu = null;
    if (fromLeftPane) markLeftPaneInteraction();
    const ctrl = e.ctrlKey || e.metaKey;
    const shift = e.shiftKey;

    if (shift) {
      e.preventDefault();
      const anchor = selectionAnchorIdx ?? selectedPageIdx;
      const lo = Math.min(anchor, idx);
      const hi = Math.max(anchor, idx);
      const rangeIds = activeTab.pages.slice(lo, hi + 1).map((p) => p.nodeId);
      if (ctrl) {
        const union = new Set([...effectiveSelectedNodeIds, ...rangeIds]);
        selectedPageNodeIds = activeTab.pages
          .filter((p) => union.has(p.nodeId))
          .map((p) => p.nodeId);
      } else {
        selectedPageNodeIds = rangeIds;
      }
      selectedPageIdx = idx;
      if (viewMode !== 'grid' && settings.continuousScroll) {
        void scrollToPageInContinuous(idx);
      }
      return;
    }

    if (ctrl) {
      e.preventDefault();
      const cur = effectiveSelectedNodeIds;
      if (cur.includes(page.nodeId)) {
        if (cur.length > 1) {
          const remaining = cur.filter((id) => id !== page.nodeId);
          selectedPageNodeIds = remaining;
          if (idx === selectedPageIdx) {
            const fallbackId = remaining[remaining.length - 1];
            const fallbackIdx = activeTab.pages.findIndex((p) => p.nodeId === fallbackId);
            if (fallbackIdx >= 0) selectedPageIdx = fallbackIdx;
          }
        }
      } else {
        const nextSet = new Set([...cur, page.nodeId]);
        selectedPageNodeIds = activeTab.pages
          .filter((p) => nextSet.has(p.nodeId))
          .map((p) => p.nodeId);
        selectedPageIdx = idx;
      }
      selectionAnchorIdx = idx;
      return;
    }

    selectedPageNodeIds = [page.nodeId];
    selectionAnchorIdx = idx;
    if (stayInGrid) {
      selectedPageIdx = idx;
    } else {
      jumpToPage(idx + 1);
    }
  }

  function handleThumbnailContextMenu(
    e: MouseEvent,
    page: PageNode,
    idx: number,
    fromLeftPane = false,
  ) {
    e.preventDefault();
    e.stopPropagation();
    if (!activeTab) return;
    evidenceMiniEditor = null;
    textMiniEditor = null;
    canvasContextMenu = null;
    if (!effectiveSelectedNodeIds.includes(page.nodeId)) {
      if (fromLeftPane) markLeftPaneInteraction();
      selectedPageNodeIds = [page.nodeId];
      selectionAnchorIdx = idx;
      selectedPageIdx = idx;
    }
    const menuW = 248;
    const menuH = 468;
    const pad = 8;
    const x = Math.max(pad, Math.min(window.innerWidth - menuW - pad, Math.round(e.clientX)));
    const y = Math.max(pad, Math.min(window.innerHeight - menuH - pad, Math.round(e.clientY)));
    pageContextMenu = { x, y, targetNodeId: page.nodeId, targetIdx: idx };
  }

  function handleCanvasContextMenu(e: MouseEvent, page: PageNode, idx: number) {
    e.preventDefault();
    e.stopPropagation();
    if (!activeTab) return;
    drawStart = null;
    drawCurrent = null;
    drawTargetNodeId = null;
    drawTargetEl = null;
    evidenceMiniEditor = null;
    textMiniEditor = null;
    pageContextMenu = null;
    tabContextMenu = null;
    selectedPageIdx = idx;
    syncSingleSelectionToIndex(idx);
    const menuW = 244;
    const menuH = 380;
    const pad = 8;
    const x = Math.max(pad, Math.min(window.innerWidth - menuW - pad, Math.round(e.clientX)));
    const y = Math.max(pad, Math.min(window.innerHeight - menuH - pad, Math.round(e.clientY)));
    canvasContextMenu = { x, y, nodeId: page.nodeId, pageIdx: idx };
  }

  function openTextMiniEditor(
    nodeId: string,
    pageIdx: number,
    layer: TextInsertLayer,
    anchorX: number,
    anchorY: number,
    isNew = false,
  ) {
    if (!activeTab) return;
    evidenceMiniEditor = null;
    canvasContextMenu = null;
    pageContextMenu = null;
    const popW = 320;
    const popH = 368;
    const pad = 10;
    let x = anchorX;
    let y = anchorY;
    if (x + popW > window.innerWidth - pad) {
      x = anchorX - popW - 24;
    }
    if (y + popH > window.innerHeight - pad) {
      y = window.innerHeight - popH - pad;
    }
    x = Math.max(pad, Math.min(window.innerWidth - popW - pad, Math.round(x)));
    y = Math.max(pad, Math.min(window.innerHeight - popH - pad, Math.round(y)));

    textMiniEditor = {
      tabId: activeTab.id,
      nodeId,
      pageIdx,
      layerId: layer.id,
      text: layer.text,
      origText: layer.text,
      fontSizePt: Math.max(6, Math.min(96, Math.round(layer.font_size_pt))),
      colorHex: layer.color_hex || '#111827',
      fontFamily: layer.font_family || 'malgun',
      bold: Boolean(layer.bold),
      x,
      y,
      isNew,
    };
    void tick().then(() => {
      textMiniInputEl?.focus();
      textMiniInputEl?.select();
    });
  }

  async function commitTextMiniEditor() {
    if (!textMiniEditor) return;
    const ed = textMiniEditor;
    textMiniEditor = null;
    if (!ed.text.trim()) {
      await removeLayer(ed.nodeId, ed.layerId);
      return;
    }
    const safeSize = Math.max(6, Math.min(96, Number(ed.fontSizePt) || 14));
    textDefaultFont = ed.fontFamily;
    textDefaultSizePt = safeSize;
    textDefaultColor = ed.colorHex;
    textDefaultBold = ed.bold;
    const next = await api
      .updateTextLayer({
        tabId: ed.tabId,
        nodeId: ed.nodeId,
        layerId: ed.layerId,
        text: ed.text,
        fontSizePt: safeSize,
        colorHex: ed.colorHex,
        fontFamily: ed.fontFamily,
        bold: ed.bold,
      })
      .catch((err) => {
        notify(String(err), true);
        return null;
      });
    if (next) applySnapshot(next);
  }

  function cancelTextMiniEditor() {
    if (!textMiniEditor) return;
    const ed = textMiniEditor;
    textMiniEditor = null;
    if (ed.isNew && ed.origText === '텍스트 입력' && ed.text.trim() === '텍스트 입력') {
      void removeLayer(ed.nodeId, ed.layerId);
    }
  }

  async function deleteTextFromMiniEditor() {
    if (!textMiniEditor) return;
    const { nodeId, layerId } = textMiniEditor;
    textMiniEditor = null;
    await removeLayer(nodeId, layerId);
  }

  function startTextLayerDrag(
    e: MouseEvent,
    page: PageNode,
    pageIdx: number,
    layer: TextInsertLayer,
  ) {
    if (e.button !== 0 || cursorTool !== 'hand' || !activeTab) return;
    e.preventDefault();
    e.stopPropagation();
    const surfaceEl = (e.currentTarget as HTMLElement).closest('[data-page-index]') as HTMLElement | null;
    if (!surfaceEl) {
      openTextMiniEditor(page.nodeId, pageIdx, layer, e.clientX + 12, e.clientY + 12, false);
      return;
    }
    textDrag = {
      tabId: activeTab.id,
      nodeId: page.nodeId,
      pageIdx,
      layer,
      surfaceEl,
      startClientX: e.clientX,
      startClientY: e.clientY,
      origX: layer.x_pct,
      origY: layer.y_pct,
      curX: layer.x_pct,
      curY: layer.y_pct,
      moved: false,
    };
  }

  async function applyAreaErase(scope: 'single' | 'all') {
    if (!areaErasePrompt || applyingAreaErase || !activeTab) return;
    const p = areaErasePrompt;
    applyingAreaErase = true;
    try {
      const templateLayer: EditLayer = {
        kind: 'true_redaction',
        id: crypto.randomUUID(),
        x_pct: p.x,
        y_pct: p.y,
        w_pct: p.w,
        h_pct: p.h,
        fill_hex: '#FFFFFF',
        replacement_label: null,
      };
      if (scope === 'all' && activeTab.pages.length > 1) {
        const allIds = activeTab.pages.map((pg) => pg.nodeId);
        const next = await api.addLayerToPages(p.tabId, allIds, templateLayer);
        applySnapshot(next);
        notify(`전체 ${allIds.length}페이지의 동일 영역을 삭제했습니다 (Ctrl+Z로 한 번에 되돌리기)`);
      } else {
        const next = await api.addLayer(p.tabId, p.nodeId, templateLayer);
        applySnapshot(next);
        notify(`${p.pageIdx + 1}페이지 선택 영역을 삭제했습니다 (Ctrl+Z로 되돌리기)`);
      }
      areaErasePrompt = null;
    } catch (err) {
      notify(String(err), true);
    } finally {
      applyingAreaErase = false;
    }
  }

  function buildSelectedPagesFilename(
    tabTitle: string,
    indices: number[],
    ext: ExportDocFormat,
  ): string {
    const base =
      tabTitle.replace(/\.(pdf|hwp|hwpx|docx|png|jpe?g|webp|bmp|gif|tiff?)$/i, '') || '문서';
    let suffix = '';
    if (indices.length === 1) {
      suffix = `_${indices[0] + 1}p`;
    } else if (indices.length > 1) {
      const isContiguous = indices.every((v, i) => i === 0 || v === indices[i - 1] + 1);
      if (isContiguous) {
        suffix = `_${indices[0] + 1}-${indices[indices.length - 1] + 1}p`;
      } else if (indices.length <= 4) {
        suffix = `_${indices.map((i) => i + 1).join('_')}p`;
      } else {
        suffix = `_${indices.length}p선택`;
      }
    }
    return `${base}${suffix}.${ext}`;
  }

  async function handleExportSelectedPages(format: ExportDocFormat) {
    pageContextMenu = null;
    if (!activeTab || effectiveSelectedNodeIds.length === 0) return;
    if (!isTauri()) {
      notify('데스크톱 앱(Tauri) 환경에서 내보내기를 지원합니다.');
      return;
    }

    const nodeIds = [...effectiveSelectedNodeIds];
    const indices = [...selectedPageIndices];
    const fmtMeta: Record<ExportDocFormat, { label: string; filterName: string }> = {
      pdf: { label: 'PDF', filterName: 'PDF 문서' },
      hwp: { label: 'HWP', filterName: '한글 문서 (HWP)' },
      hwpx: { label: 'HWPX', filterName: '한글 문서 (HWPX)' },
      docx: { label: 'DOCX', filterName: 'Word 문서 (DOCX)' },
    };
    const meta = fmtMeta[format];
    const fileName = buildSelectedPagesFilename(activeTab.title, indices, format);

    const chosen = await saveDialog({
      title: `선택한 ${nodeIds.length}페이지 ${meta.label}로 내보내기`,
      defaultPath: await defaultSavePath(activeTab, fileName),
      filters: [{ name: meta.filterName, extensions: [format] }],
    });
    if (!chosen || typeof chosen !== 'string') return;
    const outputPath = chosen.toLowerCase().endsWith(`.${format}`) ? chosen : `${chosen}.${format}`;

    const report = await runBusy(
      `선택한 ${nodeIds.length}페이지를 ${meta.label} 문서로 내보내는 중...`,
      () =>
        api.exportSelectedPages({
          tabId: activeTab.id,
          nodeIds,
          format,
          outputPath,
          stripMetadata: settings.stripMetadata,
          normalizeA4: settings.normalizeA4,
          compression: settings.compression,
          corporateFooter: settings.corporateFooter.enabled ? settings.corporateFooter : null,
        }),
    );

    if (report) {
      const savedName = report.outputPath.split(/[\\/]/).pop() ?? report.outputPath;
      const sizeStr =
        report.fileSizeBytes >= 1024 * 1024
          ? `${(report.fileSizeBytes / (1024 * 1024)).toFixed(2)} MB`
          : `${(report.fileSizeBytes / 1024).toFixed(1)} KB`;
      notify(
        `${report.pageCount}페이지를 ${meta.label}로 내보냈습니다: ${savedName} (${sizeStr} · ${report.engine})`,
      );
    }
  }

  async function movePagesToTargetIndex(nodeIds: string[], targetIndex: number, fromLeftPane = false) {
    if (!activeTab || nodeIds.length === 0) return;
    pageContextMenu = null;
    const next = await api.movePages(activeTab.id, nodeIds, targetIndex).catch((err) => {
      notify(String(err), true);
      return null;
    });
    if (next) {
      if (fromLeftPane) markLeftPaneInteraction();
      applySnapshot(next);
      const updatedTab = next.tabs.find((t) => t.id === activeTab.id);
      if (updatedTab) {
        const set = new Set(nodeIds);
        selectedPageNodeIds = updatedTab.pages
          .filter((p) => set.has(p.nodeId))
          .map((p) => p.nodeId);
        const firstNewIdx = updatedTab.pages.findIndex((p) => set.has(p.nodeId));
        if (firstNewIdx >= 0) {
          selectedPageIdx = firstNewIdx;
          selectionAnchorIdx = firstNewIdx;
          if (viewMode !== 'grid' && settings.continuousScroll) {
            void scrollToPageInContinuous(firstNewIdx);
          }
        }
      }
    }
  }

  function openMovePagesModal(nodeIds?: string[]) {
    if (!activeTab || activeTab.pages.length < 2) return;
    const ids = nodeIds && nodeIds.length > 0 ? nodeIds : effectiveSelectedNodeIds;
    if (ids.length === 0 || ids.length >= activeTab.pages.length) return;
    pageContextMenu = null;
    const firstSelIdx = activeTab.pages.findIndex((p) => ids.includes(p.nodeId));
    const suggested = firstSelIdx === 0 ? activeTab.pages.length : 1;
    movePagesModal = {
      nodeIds: [...ids],
      targetPageVal: suggested,
      position: suggested === activeTab.pages.length ? 'after' : 'before',
    };
    void tick().then(() => {
      movePagesInputEl?.focus();
      movePagesInputEl?.select();
    });
  }

  async function submitMovePagesModal() {
    if (!movePagesModal || !activeTab) return;
    const total = activeTab.pages.length;
    const parsed = Math.floor(Number(movePagesModal.targetPageVal));
    if (!Number.isFinite(parsed) || parsed < 1 || parsed > total) {
      notify(`이동할 페이지 번호는 1~${total} 사이로 입력해 주세요.`, true);
      movePagesInputEl?.focus();
      movePagesInputEl?.select();
      return;
    }
    const targetIndex = movePagesModal.position === 'before' ? parsed - 1 : parsed;
    const ids = movePagesModal.nodeIds;
    movePagesModal = null;
    await movePagesToTargetIndex(ids, targetIndex);
  }

  async function handleReversePages() {
    showPageOptionsMenu = false;
    if (!activeTab) return;
    const next = await api.reversePages(activeTab.id).catch((e) => {
      notify(String(e), true);
      return null;
    });
    if (next) applySnapshot(next);
  }

  async function handleSplitAfter(idx: number) {
    if (!activeTab) return;
    const next = await api.splitAtPage(activeTab.id, idx).catch((e) => {
      notify(String(e), true);
      return null;
    });
    if (next) applySnapshot(next);
  }

  async function handleRangeSplit() {
    if (!activeTab || !rangeExpr.trim()) return;
    const next = await api
      .splitByRange(activeTab.id, rangeExpr.trim(), rangeKeepSource)
      .catch((e) => {
        notify(String(e), true);
        return null;
      });
    if (next) {
      rangeExpr = '';
      applySnapshot(next);
    }
  }

  let searchRun = 0;

  async function runSearch(direction: 'first' | 'next' | 'prev' = 'first') {
    if (!activeTab || !searchQuery.trim()) {
      searchHits = [];
      return;
    }
    if (direction === 'first' || searchHits.length === 0) {
      const tabId = activeTab.id;
      const query = searchQuery.trim();
      const run = ++searchRun;
      notify(`"${query}" 검색 중...`);
      const hits = await api.searchTabText(tabId, query).catch((e) => {
        notify(String(e), true);
        return null;
      });
      // The user may have moved to another tab or started another search meanwhile
      if (!hits || run !== searchRun || activeTab?.id !== tabId) return;
      searchHits = hits;
      searchHitCursor = 0;
      if (hits.length > 0) {
        jumpToPage(hits[0].pageNumber);
        showNavPane = true;
        navPaneTab = 'search';
        notify(`"${query}" 검색 결과: ${hits.length}개 페이지 일치`);
      } else {
        notify(`"${query}" 검색 결과가 없습니다.`);
      }
      return;
    }
    if (direction === 'next') {
      searchHitCursor = (searchHitCursor + 1) % searchHits.length;
    } else {
      searchHitCursor = (searchHitCursor - 1 + searchHits.length) % searchHits.length;
    }
    jumpToPage(searchHits[searchHitCursor].pageNumber);
  }

  async function handleScanPii() {
    if (!activeTab) return;
    const tabId = activeTab.id;
    scanningPii = true;
    showNavPane = true;
    navPaneTab = 'pii';
    try {
      const found = await api.scanTabPii(tabId);
      if (activeTab?.id !== tabId) {
        notify('탐색 중 다른 탭으로 이동해 결과를 표시하지 않았습니다. 해당 탭에서 다시 탐색하세요.');
        return;
      }
      piiMatches = found.map((m) => ({
        ...m,
        maskPreview: settings.partialMasking
          ? m.maskPreview.replaceAll('*', settings.maskChar)
          : settings.maskChar.repeat(Math.max(3, m.value.length)),
      }));
      notify(
        piiMatches.length > 0
          ? `로컬 분석 완료: 개인정보 ${piiMatches.length}건 탐지됨`
          : '탐지된 개인정보 패턴이 없습니다.',
      );
    } catch (e) {
      notify(String(e), true);
    } finally {
      scanningPii = false;
    }
  }

  function togglePiiKindAll(kind: string) {
    const group = piiMatches.filter((m) => m.kind === kind);
    const anyOff = group.some((m) => !m.enabled);
    piiMatches = piiMatches.map((m) => (m.kind === kind ? { ...m, enabled: anyOff } : m));
  }

  function toggleSamePiiValue(value: string) {
    const group = piiMatches.filter((m) => m.value === value);
    const anyOff = group.some((m) => !m.enabled);
    piiMatches = piiMatches.map((m) => (m.value === value ? { ...m, enabled: anyOff } : m));
    notify(`"${value}" 동일 항목 ${group.length}건 일괄 ${anyOff ? '포함' : '제외'}`);
  }

  async function handleApplyPii(useMosaic: boolean) {
    if (!activeTab || piiMatches.length === 0) return;
    const next = await api.applyPiiLayers(activeTab.id, piiMatches, useMosaic).catch((e) => {
      notify(String(e), true);
      return null;
    });
    if (next) applySnapshot(next);
  }

  async function handleUndo() {
    if (!snapshot.canUndo) return;
    applyHistoryStep(await api.undo());
  }

  async function handleRedo() {
    if (!snapshot.canRedo) return;
    applyHistoryStep(await api.redo());
  }

  /** The selected page stays the current one when undoing or redoing a move puts it elsewhere. */
  function applyHistoryStep(next: WorkspaceSnapshot) {
    const tabId = activeTab?.id;
    const nodeId = activePage?.nodeId ?? '';
    applySnapshot(next);
    if (!activeTab || activeTab.id !== tabId || !selectedPageNodeIds.includes(nodeId)) return;
    const idx = activeTab.pages.findIndex((p) => p.nodeId === nodeId);
    if (idx < 0 || idx === selectedPageIdx) return;
    selectedPageIdx = idx;
    selectionAnchorIdx = idx;
    if (continuousShown) void scrollToPageInContinuous(idx);
  }

  // Dragging pages to another place, in the thumbnail list or the grid
  function onThumbMouseDown(e: MouseEvent, page: PageNode, inGrid = false) {
    if (e.shiftKey) e.preventDefault();
    if (e.button !== 0 || !activeTab || (e.target as HTMLElement).closest('button')) return;
    const tabId = activeTab.id;
    const selected = effectiveSelectedNodeIds;
    const nodeIds = new Set(selected.includes(page.nodeId) ? selected : [page.nodeId]);
    dragByMouse(e, {
      start: () => (pageDrag = { heldId: page.nodeId, nodeIds, inGrid }),
      follow: (x, y, elapsedMs) => {
        pageDragMouse = { x, y };
        const place = inGrid ? gridPlaceAt(x, y, elapsedMs) : thumbPlaceAt(x, y, elapsedMs);
        // Nowhere to go when another tab came to the front or the pages would stay as they are
        const at = (activeTab?.pages ?? []).flatMap((p, i) => (nodeIds.has(p.nodeId) ? [i] : []));
        const [first, last] = [at[0], at[at.length - 1]];
        const stays = last - first === at.length - 1 && place && place.before >= first && place.before <= last + 1;
        pageDropPlace = activeTab?.id === tabId && at.length > 0 && !stays ? place : null;
      },
      end: (how) => {
        const place = pageDropPlace;
        pageDrag = null;
        pageDropPlace = null;
        if (how === 'dropped' && place) void dropPages([...nodeIds], place.before, !inGrid);
      },
    });
  }

  function thumbPlaceAt(x: number, y: number, elapsedMs: number) {
    if (!navPaneScrollEl || !thumbListEl) return null;
    const pane = navPaneScrollEl.getBoundingClientRect();
    navPaneScrollEl.scrollTop += edgeScrollSpeed(y, pane.top, pane.bottom) * elapsedMs;
    // Taken out of the list, the pages stay where they are
    if (x > pane.right + 60) return null;
    const half = THUMB_BELOW_PX / 2;
    const before = gapAt(thumbTops, y - thumbListEl.getBoundingClientRect().top + half);
    const end = thumbTops[thumbTops.length - 1] - THUMB_BELOW_PX;
    return { before, left: 0, top: Math.max(-3, Math.min(end + 3, thumbTops[before] - half)) };
  }

  function gridPlaceAt(x: number, y: number, elapsedMs: number) {
    if (!viewportEl || !gridEl || !activeTab) return null;
    const view = viewportEl.getBoundingClientRect();
    viewportEl.scrollTop += edgeScrollSpeed(y, view.top, view.bottom) * elapsedMs;
    const grid = gridEl.getBoundingClientRect();
    const colPx = stackPageWidthPx + STACK_GAP_PX;
    const row = rowAt(stackTops, y - grid.top);
    const col = Math.max(0, Math.min(stackCols, Math.round((x - grid.left + STACK_GAP_PX / 2) / colPx)));
    const before = Math.min(activeTab.pages.length, row * stackCols + col);
    return { before, left: (before - row * stackCols) * colPx - STACK_GAP_PX / 2, top: stackTops[row] };
  }

  async function dropPages(nodeIds: string[], before: number, fromLeftPane: boolean) {
    if (!activeTab) return;
    if (nodeIds.length > 1) {
      await movePagesToTargetIndex(nodeIds, before, fromLeftPane);
      return;
    }
    const from = activeTab.pages.findIndex((p) => p.nodeId === nodeIds[0]);
    const targetIdx = before > from ? before - 1 : before;
    const next = await api.reorderPage(activeTab.id, from, targetIdx).catch((err) => {
      notify(String(err), true);
      return null;
    });
    if (next) {
      if (fromLeftPane) markLeftPaneInteraction();
      selectedPageIdx = targetIdx;
      selectedPageNodeIds = nodeIds;
      selectionAnchorIdx = targetIdx;
      applySnapshot(next);
      if (continuousShown) void scrollToPageInContinuous(targetIdx);
    }
  }

  // Interactive page drawing & FIXED evidence stamp placement
  function toNormalizedCoords(e: MouseEvent, el: HTMLElement): { x: number; y: number } {
    const rect = el.getBoundingClientRect();
    return {
      x: Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width)),
      y: Math.max(0, Math.min(1, (e.clientY - rect.top) / rect.height)),
    };
  }

  function onPageMouseDown(e: MouseEvent, page: PageNode, pageIdx: number) {
    if (e.button !== 0) return;
    selectedPageIdx = pageIdx;
    syncSingleSelectionToIndex(pageIdx);
    if (!activeTab || cursorTool === 'hand') return;

    if (cursorTool === 'evidence_stamp') {
      void stampEvidenceFixedOnPage(page.nodeId);
      return;
    }

    const target = e.currentTarget as HTMLElement;
    const pt = toNormalizedCoords(e, target);

    if (cursorTool === 'image_stamp') {
      if (!selectedStamp) {
        showStampModal = true;
        return;
      }
      void placeImageStampAt(page, pt.x, pt.y);
      return;
    }

    if (cursorTool === 'stamp') {
      void placeTextStampAt(page, pt.x, pt.y);
      return;
    }

    if (cursorTool === 'text_insert' || cursorTool === 'sticky_note') {
      void placeClickLayer(page.nodeId, pageIdx, pt.x, pt.y, e.clientX, e.clientY);
      return;
    }

    e.preventDefault();
    if (cursorTool === 'select_area') {
      areaSelection = null;
    }
    drawTargetNodeId = page.nodeId;
    drawTargetPageIdx = pageIdx;
    drawTargetEl = target;
    drawStart = pt;
    drawCurrent = pt;
  }

  function onPageMouseMove(e: MouseEvent, page: PageNode) {
    if (cursorTool === 'image_stamp' || cursorTool === 'stamp') {
      const target = e.currentTarget as HTMLElement;
      const pt = toNormalizedCoords(e, target);
      stampHover = { nodeId: page.nodeId, x: pt.x, y: pt.y };
      return;
    }
    if (!drawStart || drawTargetNodeId !== page.nodeId) return;
    const target = e.currentTarget as HTMLElement;
    drawCurrent = toNormalizedCoords(e, target);
  }

  async function finishActiveDraw() {
    if (!drawStart || !drawCurrent || !drawTargetNodeId || !activeTab) {
      drawStart = null;
      drawCurrent = null;
      drawTargetNodeId = null;
      drawTargetEl = null;
      return;
    }
    const targetNodeId = drawTargetNodeId;
    const targetPageIdx = drawTargetPageIdx;
    const x = Math.min(drawStart.x, drawCurrent.x);
    const y = Math.min(drawStart.y, drawCurrent.y);
    const w = Math.abs(drawCurrent.x - drawStart.x);
    const h = Math.abs(drawCurrent.y - drawStart.y);
    drawStart = null;
    drawCurrent = null;
    drawTargetNodeId = null;
    drawTargetEl = null;

    if (cursorTool === 'select_area') {
      if (w < 0.008 || h < 0.008) {
        areaSelection = null;
        return;
      }
      areaSelection = {
        tabId: activeTab.id,
        nodeId: targetNodeId,
        pageIdx: targetPageIdx,
        x,
        y,
        w,
        h,
      };
      return;
    }

    if (w < 0.012 || h < 0.008) return;

    if (cursorTool === 'area_erase') {
      areaErasePrompt = {
        tabId: activeTab.id,
        nodeId: targetNodeId,
        pageIdx: targetPageIdx,
        totalPages: activeTab.pages.length,
        x,
        y,
        w,
        h,
      };
      return;
    }

    const id = crypto.randomUUID();
    let layer: EditLayer;
    if (cursorTool === 'visual_mosaic') {
      layer = { kind: 'visual_mosaic', id, x_pct: x, y_pct: y, w_pct: w, h_pct: h, block_px: mosaicBlockPx };
    } else if (cursorTool === 'true_redaction') {
      layer = {
        kind: 'true_redaction',
        id,
        x_pct: x,
        y_pct: y,
        w_pct: w,
        h_pct: h,
        fill_hex: '#0F172A',
        replacement_label: null,
      };
    } else if (cursorTool === 'rect_outline') {
      layer = {
        kind: 'rect_outline',
        id,
        x_pct: x,
        y_pct: y,
        w_pct: w,
        h_pct: h,
        color_hex: outlineColor,
        stroke_pt: 2.0,
      };
    } else {
      layer = {
        kind: 'highlight',
        id,
        x_pct: x,
        y_pct: y,
        w_pct: w,
        h_pct: h,
        color_hex: highlightColor,
        opacity: 0.42,
      };
    }

    const next = await api.addLayer(activeTab.id, targetNodeId, layer).catch((err) => {
      notify(String(err), true);
      return null;
    });
    if (next) applySnapshot(next);
  }

  async function placeClickLayer(
    nodeId: string,
    pageIdx: number,
    x: number,
    y: number,
    clientX: number,
    clientY: number,
  ) {
    if (!activeTab) return;
    const id = crypto.randomUUID();
    let layer: EditLayer;
    if (cursorTool === 'stamp') {
      layer = {
        kind: 'stamp',
        id,
        x_pct: Math.min(0.8, x),
        y_pct: Math.min(0.88, y),
        w_pct: 0.19,
        h_pct: 0.06,
        label: freeStampText.trim() || '원본 대조필',
        color_hex: settings.evidenceColor,
        vertical: false,
      };
    } else if (cursorTool === 'sticky_note') {
      layer = {
        kind: 'sticky_note',
        id,
        x_pct: Math.min(0.75, x),
        y_pct: Math.min(0.88, y),
        text: insertTextVal.trim() || '검토 메모',
      };
    } else {
      const initialText =
        insertTextVal.trim() && insertTextVal.trim() !== '검토 완료'
          ? insertTextVal.trim()
          : '텍스트 입력';
      const textLayer: TextInsertLayer = {
        kind: 'text_insert',
        id,
        x_pct: Math.min(0.82, x),
        y_pct: Math.min(0.92, y),
        w_pct: 0.28,
        text: initialText,
        font_size_pt: textDefaultSizePt,
        color_hex: textDefaultColor,
        font_family: textDefaultFont,
        bold: textDefaultBold,
      };
      const next = await api.addLayer(activeTab.id, nodeId, textLayer).catch((err) => {
        notify(String(err), true);
        return null;
      });
      if (next) {
        applySnapshot(next);
        // One-shot text placement: switch immediately to Hand tool & open style/content editor
        selectCursorTool('hand');
        openTextMiniEditor(nodeId, pageIdx, textLayer, clientX + 12, clientY + 12, true);
      }
      return;
    }
    const next = await api.addLayer(activeTab.id, nodeId, layer).catch((err) => {
      notify(String(err), true);
      return null;
    });
    if (next) applySnapshot(next);
  }

  async function removeLayer(nodeId: string, layerId: string) {
    if (!activeTab) return;
    const next = await api.removeLayer(activeTab.id, nodeId, layerId).catch((err) => {
      notify(String(err), true);
      return null;
    });
    if (next) applySnapshot(next);
  }

  function formatShortName(fmt: FileFormat): string {
    return fmt === 'IMAGE' ? 'IMG' : fmt;
  }

  function layerLabel(layer: EditLayer): string {
    switch (layer.kind) {
      case 'evidence_stamp':
        return `🔖 ${evidenceShortText(layer.prefix, layer.number, layer.sub_number)}${layer.locked ? ' 🔒' : ''}`;
      case 'highlight':
        return '🖍 형광펜';
      case 'rect_outline':
        return '▭ 강조 테두리';
      case 'stamp':
        return `🏷 도장 (${layer.label})`;
      case 'image_stamp':
        return `🔴 도장 (${layer.stamp_name})`;
      case 'text_insert':
        return `T 텍스트 (${layer.text})`;
      case 'sticky_note':
        return `📝 메모 (${layer.text})`;
      case 'visual_mosaic':
        return '▒ 모자이크';
      case 'true_redaction':
        return layer.fill_hex.toUpperCase() === '#FFFFFF' ? '⬜ 영역 삭제' : '■ 영구 가림';
    }
  }

  onMount(() => {
    let unlistenDrag: (() => void) | null = null;
    let unlistenSnapshot: (() => void) | null = null;
    let unlistenCloseReq: (() => void) | null = null;
    let unlistenHiddenTray: (() => void) | null = null;
    let unlistenRestoredTray: (() => void) | null = null;
    let unlistenModifierChanged: (() => void) | null = null;
    let updateCheckTimer: ReturnType<typeof setTimeout> | null = null;
    let uiReadyFailsafeTimer: ReturnType<typeof setTimeout> | null = null;

    if (isTauri()) {
      const currentWin = getCurrentWebviewWindow();
      // Safety fallback: never wait more than 1200ms to reveal UI & thumbnails
      uiReadyFailsafeTimer = setTimeout(() => signalUiReady(), 1200);

      // Priority #1: fetch initial snapshot with ZERO competing startup IPCs!
      api
        .getSnapshot()
        .then((s) => {
          snapshot = s;
          const tab = s.tabs.find((t) => t.id === s.activeTabId) ?? s.tabs[0];
          if (!tab || tab.pages.length === 0 || !s.capabilities.pdfiumAvailable) {
            signalUiReady();
          }
        })
        .catch(() => {
          signalUiReady();
        });

      // Listen for instant warm single-instance file opens & cross-window tab docks targeted at THIS window
      currentWin.listen<void>('superpdf://snapshot-updated', async () => {
        applySnapshot(await api.getSnapshot());
      }).then(async (fn) => {
        unlistenSnapshot = fn;
        // A file may have arrived after the first snapshot but before this listener was in place
        const now = await api.getSnapshot();
        if (
          now.tabs.length !== snapshot.tabs.length ||
          now.converting !== snapshot.converting ||
          now.openFailures.length !== snapshot.openFailures.length
        ) {
          applySnapshot(now);
        }
      });

      // Listen for window X / Alt+F4 ('window') or Tray/App Quit ('app') when modified documents exist
      currentWin.listen<'window' | 'app' | undefined>('superpdf://close-requested', (ev) => {
        isHiddenInTray = false;
        if (ev.payload === 'window') {
          requestCloseCurrentWindow();
        } else {
          requestQuitApp();
        }
      }).then((fn) => {
        unlistenCloseReq = fn;
      });

      // Release decoded DOM image textures & transient caches whenever minimized to system tray
      currentWin.listen<void>('superpdf://hidden-to-tray', () => {
        isHiddenInTray = true;
        cancelCtrlQFlow();
        clearTransientMemoryState();
      }).then((fn) => {
        unlistenHiddenTray = fn;
      });

      currentWin.listen<void>('superpdf://restored-from-tray', () => {
        isHiddenInTray = false;
      }).then((fn) => {
        unlistenRestoredTray = fn;
      });

      listen<NewWindowModifier>('superpdf://new-window-modifier-changed', (ev) => {
        const next = normalizeNewWindowModifier(ev.payload);
        if (settings.newWindowModifier !== next) {
          settings.newWindowModifier = next;
        }
      }).then((fn) => {
        unlistenModifierChanged = fn;
      });

      // Silent background check against GitHub Releases well after first paint (primary window only)
      if (isMainWindow) {
        updateCheckTimer = setTimeout(() => {
          if (settings.autoCheckUpdates) {
            void checkForUpdates(false);
          }
        }, 2200);
      }

      currentWin.listen<DragDropEventPayload>('superpdf://drag-drop', async (event) => {
        const p = event.payload;
        const dpr = window.devicePixelRatio || 1;
        const cssX = p.x / dpr;
        const cssY = p.y / dpr;
        const overLeftPagePanel = showNavPane && cssX < 256;

        if (p.kind === 'enter') {
          dropActive = true;
          dropFileNames = p.paths.map((fp) => fp.split(/[\\/]/).pop() ?? fp);
          dropZoneHover = overLeftPagePanel
            ? 'page_panel'
            : cssY < window.innerHeight * 0.56
              ? 'merge'
              : 'new_tab';
        } else if (p.kind === 'over') {
          dropActive = true;
          dropZoneHover = overLeftPagePanel
            ? 'page_panel'
            : cssY < window.innerHeight * 0.56
              ? 'merge'
              : 'new_tab';
        } else if (p.kind === 'leave') {
          dropActive = false;
        } else if (p.kind === 'drop') {
          // Dropping onto left page panel ALWAYS appends pages into the active document!
          const targetMode =
            overLeftPagePanel || !activeTab || cssY < window.innerHeight * 0.56
              ? 'merge_end'
              : 'new_tab';
          dropActive = false;
          if (p.paths.length > 0) {
            const next = await runBusy(`${p.paths.length}개 파일 자동 변환·페이지 추가 중...`, () =>
              api.ingestFiles(p.paths, targetMode),
            );
            if (next) applySnapshot(next);
          }
        }
      }).then((fn) => {
        unlistenDrag = fn;
      });
    }

    const onKeyDown = (e: KeyboardEvent) => {
      if (showSettingsModal || showUpdateModal || showPrintModal) {
        if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'p') e.preventDefault();
        return; // Modals handle their own recording/ESC
      }
      if (showStampModal) {
        if (e.key === 'Escape') showStampModal = false;
        return;
      }

      const sc = settings.shortcuts;

      if (
        matchesShortcut(e, sc.printDoc) ||
        ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'p')
      ) {
        e.preventDefault();
        openPrintModal();
        return;
      }

      if (matchesShortcut(e, sc.openSettings)) {
        e.preventDefault();
        showSettingsModal = true;
        showFileMenu = false;
        return;
      }

      if (matchesShortcut(e, sc.newWindow)) {
        e.preventDefault();
        void handleOpenNewWindow();
        return;
      }

      const isQuitKey =
        matchesShortcut(e, sc.quitApp) ||
        (sc.quitApp.toLowerCase() === 'ctrl+q' &&
          (e.ctrlKey || e.metaKey) &&
          !e.altKey &&
          !e.shiftKey &&
          e.code === 'KeyQ');
      if (isQuitKey) {
        e.preventDefault();
        if (!e.repeat) {
          startCtrlQHold();
        }
        return;
      }

      const isCloseTabKey =
        matchesShortcut(e, sc.closeTab) ||
        (sc.closeTab.toLowerCase() === 'ctrl+w' &&
          (e.ctrlKey || e.metaKey) &&
          !e.altKey &&
          !e.shiftKey &&
          e.code === 'KeyW');
      if (isCloseTabKey) {
        e.preventDefault();
        if (!e.repeat) {
          void handleCloseActiveTab();
        }
        return;
      }

      if ((e.ctrlKey || e.metaKey) && e.key === 'Tab') {
        e.preventDefault();
        void cycleTab(e.shiftKey ? -1 : 1);
        return;
      }

      // Before the numbers: with NumLock off, PgUp and PgDn on the number pad share their keys with 9 and 3
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && (e.key === 'PageUp' || e.key === 'PageDown')) {
        e.preventDefault();
        void cycleTab(e.key === 'PageUp' ? -1 : 1);
        return;
      }

      const tabShortcutIdx = resolveCtrlTabIndex(e);
      if (tabShortcutIdx !== null) {
        e.preventDefault();
        void switchToTabIndex(tabShortcutIdx);
        return;
      }

      if (
        (e.ctrlKey || e.metaKey) &&
        !e.altKey &&
        (e.key === '+' || e.key === '=' || e.code === 'Equal' || e.code === 'NumpadAdd')
      ) {
        e.preventDefault();
        adjustUiScale(1);
        return;
      }
      if (
        (e.ctrlKey || e.metaKey) &&
        !e.altKey &&
        (e.key === '-' || e.key === '_' || e.code === 'Minus' || e.code === 'NumpadSubtract')
      ) {
        e.preventDefault();
        adjustUiScale(-1);
        return;
      }

      if (e.key === 'Escape') {
        if (ctrlQState !== 'idle') {
          cancelCtrlQFlow();
          return;
        }
        if (unsavedPrompt) {
          if (!savingBeforeClose) unsavedPrompt = null;
          return;
        }
        if (areaErasePrompt) {
          if (!applyingAreaErase) areaErasePrompt = null;
          return;
        }
        if (movePagesModal) {
          movePagesModal = null;
          return;
        }
        if (pageContextMenu) {
          pageContextMenu = null;
          return;
        }
        if (canvasContextMenu) {
          canvasContextMenu = null;
          return;
        }
        if (tabContextMenu) {
          tabContextMenu = null;
          return;
        }
        if (duplicateEvidenceWarning) {
          dismissDuplicateEvidenceWarning();
          return;
        }
        if (evidenceMiniEditor) {
          evidenceMiniEditor = null;
          return;
        }
        if (textMiniEditor) {
          cancelTextMiniEditor();
          return;
        }
        if (areaSelection) {
          areaSelection = null;
          return;
        }
        showFileMenu = false;
        showPageOptionsMenu = false;
        showResetConfirm = false;
        showDefaultViewerPrompt = false;
        showStampModal = false;
        cursorTool = 'hand';
        stampHover = null;
        return;
      }

      const tag = (e.target as HTMLElement)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;

      if (matchesShortcut(e, sc.openFile)) {
        e.preventDefault();
        void pickAndIngestFiles('new_tab');
      } else if ((e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && e.key.toLowerCase() === 's') {
        e.preventDefault();
        void handleSavePdfAs();
      } else if (matchesShortcut(e, sc.savePdf)) {
        e.preventDefault();
        void handleSavePdf();
      } else if (matchesShortcut(e, sc.undo)) {
        e.preventDefault();
        void handleUndo();
      } else if (matchesShortcut(e, sc.redo)) {
        e.preventDefault();
        void handleRedo();
      } else if (matchesShortcut(e, sc.findText)) {
        e.preventDefault();
        openNavPanel('search');
      } else if (matchesShortcut(e, sc.toggleNav)) {
        e.preventDefault();
        showNavPane = !showNavPane;
      } else if (matchesShortcut(e, sc.evidenceStamp)) {
        e.preventDefault();
        selectCursorTool('evidence_stamp');
        ribbonTab = 'edit';
        ribbonCollapsed = false;
      } else if (matchesShortcut(e, sc.stampTool)) {
        e.preventDefault();
        activateStampTool();
      } else if (matchesShortcut(e, sc.rotateCw) && activePage) {
        e.preventDefault();
        void handleRotateSelected(90);
      } else if (
        activePage &&
        (matchesShortcut(e, sc.deletePage) || (isStandaloneImageTab && e.key === 'Delete'))
      ) {
        e.preventDefault();
        if (isStandaloneImageTab) {
          void handleDeleteCurrentImageFile();
        } else {
          void handleDeleteSelected();
        }
      } else if (matchesShortcut(e, sc.view1Page)) {
        e.preventDefault();
        setPageViewMode('single');
      } else if (matchesShortcut(e, sc.view2Page)) {
        e.preventDefault();
        setPageViewMode('two_page');
      } else if (matchesShortcut(e, sc.view3Page)) {
        e.preventDefault();
        setPageViewMode('three_page');
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'c' && activeTab && activePage) {
        if (!extractedTextPreview && !window.getSelection()?.toString()) {
          e.preventDefault();
          if (areaSelection && areaSelection.tabId === activeTab.id) {
            void copyAreaSelectionToClipboard();
          } else {
            void copyWholePageToClipboard(true);
          }
        }
      } else if (e.key === 'ArrowRight' || e.key === 'PageDown') {
        // Standalone Image File -> Navigate to NEXT image in the same folder!
        if (activeTab?.siblingImageNav && activeTab.pages.length === 1) {
          e.preventDefault();
          void handleNavigateSiblingImage(1);
        } else if (activeTab && viewMode !== 'grid') {
          e.preventDefault();
          stepSpread(1);
        }
      } else if (e.key === 'ArrowLeft' || e.key === 'PageUp') {
        // Standalone Image File -> Navigate to PREVIOUS image in the same folder!
        if (activeTab?.siblingImageNav && activeTab.pages.length === 1) {
          e.preventDefault();
          void handleNavigateSiblingImage(-1);
        } else if (activeTab && viewMode !== 'grid') {
          e.preventDefault();
          stepSpread(-1);
        }
      }
    };

    const onPaste = async (e: ClipboardEvent) => {
      if (!isTauri()) return;
      // As with the keys: nothing goes into the document behind these windows
      if (showSettingsModal || showUpdateModal || showPrintModal || showStampModal) return;
      const tag = (document.activeElement as HTMLElement)?.tagName;
      if (tag === 'INPUT' || tag === 'TEXTAREA') return;

      // Capture clipboard files synchronously BEFORE any await (clipboardData clears after event turn)
      const items = e.clipboardData ? Array.from(e.clipboardData.items) : [];
      const files: File[] = [];
      for (const it of items) {
        if (it.kind === 'file') {
          const f = it.getAsFile();
          if (f) files.push(f);
        }
      }

      // Once the copied page is gone (its tab was closed, say), its picture on the clipboard is what there is to paste
      const source = snapshot.tabs.find((t) => t.id === copiedPageRef?.tabId);
      const copied = source?.pages.some((p) => p.nodeId === copiedPageRef?.nodeId) ? copiedPageRef : null;

      // If the Windows clipboard still holds our own whole-page Ctrl+C (unchanged sequence number),
      // paste the lossless page node (preserving vector quality & all layers including mosaic!)
      if (copied && activeTab) {
        const curSeq = await api.getClipboardSequenceNumber().catch(() => 0);
        if (curSeq !== 0 && curSeq === copied.clipboardSeq) {
          const next = await api
            .pasteCopiedPage(copied.tabId, copied.nodeId, activeTab.id, selectedPageIdx)
            .catch((err) => {
              notify(String(err), true);
              return null;
            });
          if (next) applySnapshot(next);
          return;
        }
      }

      await runBusy('클립보드 자료 변환·페이지 추가 중...', async () => {
        // Files copied in Explorer (CF_HDROP) come by their path. The web view may hand over a copy of them as well:
        // `files` is for everything else, or they would be pasted twice
        const fromExplorer = await api.pasteOsClipboardFiles('merge_end');
        if (fromExplorer) {
          applySnapshot(fromExplorer);
          return;
        }

        for (const file of files) {
          const bytes = new Uint8Array(await file.arrayBuffer());
          let binary = '';
          for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
          // Screenshots and copied pictures have no name of their own: the web view calls them all image.png
          const name = file.name && file.name !== 'image.png' ? file.name : '붙여넣은 이미지.png';
          applySnapshot(await api.ingestClipboardBytes(btoa(binary), name, 'merge_end'));
        }
        if (files.length > 0) return;

        if (copied && activeTab) {
          applySnapshot(await api.pasteCopiedPage(copied.tabId, copied.nodeId, activeTab.id, selectedPageIdx));
          return;
        }
        notify('붙여넣을 문서나 이미지가 클립보드에 없습니다.');
      });
    };

    const onWheel = (e: WheelEvent) => {
      if (e.ctrlKey || e.metaKey) {
        e.preventDefault();
        const zoomIn = e.deltaY < 0;
        const step = zoomIn ? (zoomPct >= 200 ? 20 : 10) : zoomPct > 200 ? 20 : 10;
        zoomPct = Math.max(MIN_ZOOM_PCT, Math.min(MAX_ZOOM_PCT, zoomPct + (zoomIn ? step : -step)));
        return;
      }

      // Paged (non-continuous) mouse-wheel spread flipping (1 / 2 / 3 pages per step)
      if (
        settings.continuousScroll ||
        viewMode === 'grid' ||
        !activeTab ||
        activeTab.pages.length <= 1 ||
        !viewportEl ||
        !(e.target instanceof Node) ||
        !viewportEl.contains(e.target) ||
        showSettingsModal ||
        showStampModal ||
        showPrintModal ||
        showUpdateModal ||
        showResetConfirm ||
        showDefaultViewerPrompt ||
        Boolean(evidenceMiniEditor) ||
        Boolean(textMiniEditor) ||
        Boolean(areaErasePrompt) ||
        Boolean(duplicateEvidenceWarning) ||
        Boolean(pageContextMenu) ||
        Boolean(canvasContextMenu) ||
        Boolean(movePagesModal) ||
        Boolean(unsavedPrompt) ||
        Boolean(extractedTextPreview)
      ) {
        return;
      }

      if (e.shiftKey || e.deltaY === 0 || Math.abs(e.deltaX) > Math.abs(e.deltaY)) {
        return;
      }

      const normDeltaY =
        e.deltaMode === 1
          ? e.deltaY * 40
          : e.deltaMode === 2
            ? e.deltaY * viewportEl.clientHeight
            : e.deltaY;

      const now = performance.now();
      if (now - lastWheelFlipAt < 220) {
        e.preventDefault();
        return;
      }

      const dir: -1 | 1 = normDeltaY > 0 ? 1 : -1;
      const maxScrollTop = Math.max(0, viewportEl.scrollHeight - viewportEl.clientHeight);
      const fitsVertically = maxScrollTop <= 2;
      const atEdge =
        fitsVertically ||
        (dir > 0 ? viewportEl.scrollTop >= maxScrollTop - 2 : viewportEl.scrollTop <= 2);

      if (!atEdge) {
        wheelDeltaAccum = 0;
        lastInnerScrollAt = now;
        return;
      }

      const canMove = dir > 0 ? canStepNext : canStepPrev;
      if (!canMove) {
        wheelDeltaAccum = 0;
        return;
      }

      e.preventDefault();

      // Let gentle trackpad momentum settle at the edge of a zoomed/tall page before flipping
      if (!fitsVertically && e.deltaMode === 0 && now - lastInnerScrollAt < 180 && Math.abs(normDeltaY) < 48) {
        return;
      }

      if (Math.sign(wheelDeltaAccum) !== dir || now - lastWheelEventAt > 260) {
        wheelDeltaAccum = 0;
      }
      lastWheelEventAt = now;
      wheelDeltaAccum += normDeltaY;

      if (Math.abs(wheelDeltaAccum) >= 30) {
        wheelDeltaAccum = 0;
        lastWheelFlipAt = now;
        stepSpread(dir);
      }
    };

    const onWindowMouseMove = (e: MouseEvent) => {
      if (textDrag) {
        const dx = e.clientX - textDrag.startClientX;
        const dy = e.clientY - textDrag.startClientY;
        if (!textDrag.moved && Math.hypot(dx, dy) >= 5) {
          textDrag.moved = true;
          textMiniEditor = null;
        }
        if (textDrag.moved) {
          const rect = textDrag.surfaceEl.getBoundingClientRect();
          if (rect.width > 0 && rect.height > 0) {
            textDrag.curX = Math.max(0, Math.min(0.94, textDrag.origX + dx / rect.width));
            textDrag.curY = Math.max(0, Math.min(0.95, textDrag.origY + dy / rect.height));
          }
        }
        return;
      }
      if (!drawStart || !drawTargetEl) return;
      drawCurrent = toNormalizedCoords(e, drawTargetEl);
    };

    const onWindowMouseUp = (e: MouseEvent) => {
      if (textDrag) {
        const td = textDrag;
        textDrag = null;
        if (td.moved) {
          void api
            .updateTextLayer({
              tabId: td.tabId,
              nodeId: td.nodeId,
              layerId: td.layer.id,
              text: td.layer.text,
              fontSizePt: td.layer.font_size_pt,
              colorHex: td.layer.color_hex,
              fontFamily: td.layer.font_family ?? 'malgun',
              bold: Boolean(td.layer.bold),
              xPct: td.curX,
              yPct: td.curY,
            })
            .then((next) => applySnapshot(next))
            .catch((err) => notify(String(err), true));
        } else {
          selectedPageIdx = td.pageIdx;
          syncSingleSelectionToIndex(td.pageIdx);
          openTextMiniEditor(td.nodeId, td.pageIdx, td.layer, e.clientX + 12, e.clientY + 12, false);
        }
        return;
      }
      if (!drawStart) return;
      void finishActiveDraw();
    };

    const onKeyUp = (e: KeyboardEvent) => {
      if (ctrlQState !== 'holding') return;
      const quitKeyTail = settings.shortcuts.quitApp.split('+').pop()?.toLowerCase() ?? 'q';
      if (
        e.key === 'Control' ||
        e.key === 'Meta' ||
        e.key.toLowerCase() === quitKeyTail ||
        (quitKeyTail === 'q' && e.code === 'KeyQ')
      ) {
        releaseCtrlQHoldEarly();
      }
    };

    const onWindowBlur = () => {
      if (ctrlQState === 'holding') {
        releaseCtrlQHoldEarly();
      }
    };

    const onStorage = (e: StorageEvent) => {
      if (e.key === SETTINGS_STORAGE_KEY && e.newValue) {
        settings = loadSettings();
      }
    };

    const onWindowMouseDownCloseMenus = () => {
      if (tabContextMenu) tabContextMenu = null;
    };

    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    window.addEventListener('blur', onWindowBlur);
    window.addEventListener('storage', onStorage);
    window.addEventListener('mousedown', onWindowMouseDownCloseMenus);
    window.addEventListener('paste', onPaste);
    window.addEventListener('wheel', onWheel, { passive: false });
    window.addEventListener('mousemove', onWindowMouseMove);
    window.addEventListener('mouseup', onWindowMouseUp);

    return () => {
      unlistenDrag?.();
      unlistenSnapshot?.();
      unlistenCloseReq?.();
      unlistenHiddenTray?.();
      unlistenRestoredTray?.();
      unlistenModifierChanged?.();
      cancelCtrlQFlow();
      if (updateCheckTimer) clearTimeout(updateCheckTimer);
      if (uiReadyFailsafeTimer) clearTimeout(uiReadyFailsafeTimer);
      if (scrollSyncRaf !== null) cancelAnimationFrame(scrollSyncRaf);
      if (thumbAlignResetRaf !== null) cancelAnimationFrame(thumbAlignResetRaf);
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('keyup', onKeyUp);
      window.removeEventListener('blur', onWindowBlur);
      window.removeEventListener('storage', onStorage);
      window.removeEventListener('mousedown', onWindowMouseDownCloseMenus);
      window.removeEventListener('paste', onPaste);
      window.removeEventListener('wheel', onWheel);
      window.removeEventListener('mousemove', onWindowMouseMove);
      window.removeEventListener('mouseup', onWindowMouseUp);
    };
  });
</script>

<svelte:window bind:innerWidth={windowWidthPx} />

{#snippet pageSurface(page: PageNode, idx: number, widthPx: number)}
  {@const effW = page.rotation % 180 === 90 ? page.heightPt : page.widthPt}
  {@const effH = page.rotation % 180 === 90 ? page.widthPt : page.heightPt}
  {@const scaleRatio = widthPx / Math.max(1, effW)}
  <div
    data-page-index={idx}
    class={`relative bg-white a4-shadow overflow-hidden shrink-0 ${
      cursorTool === 'hand'
        ? 'cursor-default'
        : cursorTool === 'evidence_stamp' || cursorTool === 'image_stamp' || cursorTool === 'stamp'
          ? 'cursor-pointer'
          : 'cursor-crosshair'
    } ${idx === selectedPageIdx && (viewMode !== 'single' || settings.continuousScroll) ? 'ring-2 ring-ez-red' : ''}`}
    style={`width: ${widthPx}px; aspect-ratio: ${effW} / ${effH};`}
    onmousedown={(e) => onPageMouseDown(e, page, idx)}
    onmousemove={(e) => onPageMouseMove(e, page)}
    oncontextmenu={(e) => handleCanvasContextMenu(e, page, idx)}
    onmouseleave={() => {
      if (stampHover?.nodeId === page.nodeId) stampHover = null;
    }}
    role="presentation"
  >
    {#if snapshot.capabilities.pdfiumAvailable && isTauri() && !isHiddenInTray}
      <!-- Decoded any other way, a page whose picture is at hand would still be blank paper at first -->
      <img
        use:pagePictures.show={pageImageUrl(activeTab!.id, page, widthPx)}
        alt={`${idx + 1}페이지 - ${page.sourceName}`}
        class="w-full h-full block pointer-events-none select-none"
        decoding="sync"
        fetchpriority={idx === selectedPageIdx ? 'high' : 'auto'}
        onload={(e) => {
          if (idx === selectedPageIdx) handleMainPageImageReady(e.currentTarget as HTMLImageElement);
          fetchAhead();
        }}
        onerror={() => {
          if (idx === selectedPageIdx) signalUiReady();
        }}
        draggable="false"
      />
    {:else}
      <div class="aspect-[1/1.414] w-full flex flex-col items-center justify-center p-10 text-center text-slate-500 gap-2">
        <div class="text-sm font-bold text-slate-700">{page.sourceName}</div>
        <div class="text-xs">PDFium 엔진 로드 대기 중</div>
      </div>
    {/if}

    <!-- Interactive Layers -->
    {#each page.layers as layer (layer.id)}
      {#if layer.kind === 'evidence_stamp'}
        {@const tokens = evidenceTokens(layer.prefix, layer.number, layer.sub_number)}
        {@const rightMarginPt = (layer.right_margin_mm * 72) / 25.4}
        {@const boxWPt = Math.min(46, Math.max(24, layer.font_size_pt * 1.95))}
        {@const gapPt = (2.0 * 72) / 25.4}
        {@const rightPx = (rightMarginPt + layer.slot_index * (boxWPt + gapPt)) * scaleRatio}
        {@const boxWPx = boxWPt * scaleRatio}
        {@const fontPx = Math.max(8, layer.font_size_pt * scaleRatio)}
        <div
          class={`absolute top-1/2 -translate-y-1/2 bg-white flex flex-col items-center justify-center shadow-sm select-none transition ${
            cursorTool === 'hand'
              ? 'pointer-events-auto cursor-pointer hover:ring-2 hover:ring-ez-red/70'
              : 'pointer-events-none'
          } ${evidenceMiniEditor?.layerId === layer.id ? 'ring-2 ring-ez-red' : ''}`}
          style={`right:${rightPx}px; width:${boxWPx}px; border:${Math.max(1.2, 1.4 * scaleRatio)}px solid ${layer.color_hex}; color:${layer.color_hex}; padding:${Math.max(3, layer.font_size_pt * 0.45 * scaleRatio)}px 2px; gap:${Math.max(1, layer.font_size_pt * 0.16 * scaleRatio)}px;`}
          title={
            cursorTool === 'hand'
              ? `${evidenceShortText(layer.prefix, layer.number, layer.sub_number)} — 클릭하여 구분(노/사/증)·번호 수정`
              : `${evidenceShortText(layer.prefix, layer.number, layer.sub_number)} (우측 여백 ${(layer.right_margin_mm / 10).toFixed(1)}cm 고정)`
          }
          onmousedown={(e) => {
            if (cursorTool === 'hand') e.stopPropagation();
          }}
          onclick={(e) => {
            if (cursorTool !== 'hand') return;
            e.stopPropagation();
            selectedPageIdx = idx;
            syncSingleSelectionToIndex(idx);
            openEvidenceMiniPopup(page.nodeId, idx, layer, e.currentTarget as HTMLElement, false);
          }}
          role="button"
          tabindex={cursorTool === 'hand' ? 0 : -1}
          onkeydown={(e) => {
            if (cursorTool === 'hand' && (e.key === 'Enter' || e.key === ' ')) {
              e.preventDefault();
              e.stopPropagation();
              selectedPageIdx = idx;
              syncSingleSelectionToIndex(idx);
              openEvidenceMiniPopup(page.nodeId, idx, layer, e.currentTarget as HTMLElement, false);
            }
          }}
        >
          {#each tokens as tok}
            <span
              class="font-bold leading-none text-center block"
              style={`font-size:${tok.length >= 3 ? fontPx * 0.72 : tok.length === 2 ? fontPx * 0.86 : fontPx}px;`}
            >
              {tok}
            </span>
          {/each}
        </div>
      {:else if layer.kind === 'highlight'}
        <div
          class="absolute pointer-events-none mix-blend-multiply"
          style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%; background:${layer.color_hex}; opacity:${layer.opacity};`}
        ></div>
      {:else if layer.kind === 'rect_outline'}
        <div
          class="absolute pointer-events-none"
          style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%; border:${layer.stroke_pt}px solid ${layer.color_hex};`}
        ></div>
      {:else if layer.kind === 'visual_mosaic'}
        <div
          class={`absolute pointer-events-none ${
            snapshot.capabilities.pdfiumAvailable && isTauri()
              ? 'border border-slate-400/35'
              : 'mosaic-fill border border-slate-500/40'
          }`}
          style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%;`}
        ></div>
      {:else if layer.kind === 'true_redaction'}
        {@const isWhiteOut = layer.fill_hex.toUpperCase() === '#FFFFFF'}
        <div
          class={`group/erase absolute flex items-center justify-center text-xs text-amber-300 font-mono ${
            cursorTool === 'hand'
              ? isWhiteOut
                ? 'pointer-events-auto hover:outline hover:outline-1 hover:outline-dashed hover:outline-rose-400'
                : 'pointer-events-auto hover:ring-1 hover:ring-rose-400'
              : 'pointer-events-none'
          }`}
          style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%; background:${layer.fill_hex};`}
          title={cursorTool === 'hand' ? (isWhiteOut ? '영역 삭제 (우상단 ×로 복원)' : '영구 가림 (우상단 ×로 제거)') : undefined}
        >
          <span class="overflow-hidden truncate">{layer.replacement_label ?? ''}</span>
          {#if cursorTool === 'hand'}
            <button
              type="button"
              onmousedown={(e) => e.stopPropagation()}
              onclick={(e) => {
                e.stopPropagation();
                void removeLayer(page.nodeId, layer.id);
              }}
              class="absolute -top-2 -right-2 w-4 h-4 rounded-full bg-rose-600 text-white text-[10px] leading-none flex items-center justify-center opacity-0 group-hover/erase:opacity-100 shadow transition"
              title={isWhiteOut ? '영역 삭제 취소' : '가림 제거'}
            >
              ×
            </button>
          {/if}
        </div>
      {:else if layer.kind === 'stamp'}
        {@const stampBoxH = layer.h_pct * (effH * scaleRatio)}
        {@const stampBoxW = layer.w_pct * (effW * scaleRatio)}
        {@const stampFontPx = layer.vertical
          ? Math.max(8, Math.min(stampBoxW * 0.52, (stampBoxH - 8) / Math.max(1, layer.label.length) * 0.84))
          : Math.max(8, Math.min(stampBoxH * 0.48, (stampBoxW - 10) / Math.max(1, layer.label.length * 0.92)))}
        <div
          class="group/stamp absolute bg-white/95 font-extrabold flex items-center justify-center text-center shadow-sm select-none pointer-events-auto"
          style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%; border:${Math.max(1.4, 1.6 * scaleRatio)}px solid ${layer.color_hex}; color:${layer.color_hex}; padding:${Math.max(1.5, 2 * scaleRatio)}px;`}
          title={`마킹: ${layer.label}`}
        >
          <div
            class={`w-full h-full flex items-center justify-center leading-none ${layer.vertical ? 'flex-col gap-0.5' : 'flex-row'}`}
            style={`border:${Math.max(0.7, 0.7 * scaleRatio)}px solid ${layer.color_hex}; font-size:${stampFontPx}px; letter-spacing:${layer.vertical ? '0' : '0.04em'};`}
          >
            {#if layer.vertical}
              {#each Array.from(layer.label) as ch}
                <span>{ch}</span>
              {/each}
            {:else}
              <span class="truncate px-0.5">{layer.label}</span>
            {/if}
          </div>
          {#if cursorTool === 'hand'}
            <button
              onclick={(e) => {
                e.stopPropagation();
                void removeLayer(page.nodeId, layer.id);
              }}
              class="absolute -top-2 -right-2 w-4 h-4 rounded-full bg-rose-600 text-white text-[10px] leading-none flex items-center justify-center opacity-0 group-hover/stamp:opacity-100 shadow transition"
              title="마킹 삭제"
            >
              ×
            </button>
          {/if}
        </div>
      {:else if layer.kind === 'image_stamp'}
        <div
          class="group/stamp absolute select-none pointer-events-auto"
          style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%;`}
          title={`날인된 도장: ${layer.stamp_name}`}
        >
          <img
            src={stampImageUrl(layer.stamp_id)}
            alt={layer.stamp_name}
            class="w-full h-full object-contain pointer-events-none select-none"
            style={`opacity:${layer.opacity};`}
            draggable="false"
          />
          {#if cursorTool === 'hand'}
            <button
              onclick={(e) => {
                e.stopPropagation();
                void removeLayer(page.nodeId, layer.id);
              }}
              class="absolute -top-2 -right-2 w-4 h-4 rounded-full bg-rose-600 text-white text-[10px] leading-none flex items-center justify-center opacity-0 group-hover/stamp:opacity-100 shadow transition"
              title="날인된 도장 삭제"
            >
              ×
            </button>
          {/if}
        </div>
      {:else if layer.kind === 'text_insert'}
        {@const editingThis = textMiniEditor?.layerId === layer.id ? textMiniEditor : null}
        {@const draggingThis = textDrag?.layer.id === layer.id ? textDrag : null}
        {@const dispText = editingThis ? editingThis.text : layer.text}
        {@const dispColor = editingThis ? editingThis.colorHex : layer.color_hex}
        {@const dispSizePt = editingThis
          ? Math.max(6, Math.min(96, Number(editingThis.fontSizePt) || 14))
          : layer.font_size_pt}
        {@const dispFont = editingThis ? editingThis.fontFamily : (layer.font_family ?? 'malgun')}
        {@const dispBold = editingThis ? editingThis.bold : Boolean(layer.bold)}
        {@const dispX = draggingThis ? draggingThis.curX : layer.x_pct}
        {@const dispY = draggingThis ? draggingThis.curY : layer.y_pct}
        <div
          class={`absolute px-1 py-0.5 leading-snug whitespace-pre-wrap select-none rounded-[2px] transition-shadow ${
            cursorTool === 'hand'
              ? 'pointer-events-auto cursor-move hover:ring-2 hover:ring-sky-500/75 hover:bg-sky-50/35'
              : 'pointer-events-none'
          } ${editingThis ? 'ring-2 ring-sky-500 bg-white/70 z-20' : ''}`}
          style={`left:${dispX * 100}%; top:${dispY * 100}%; color:${dispColor}; font-size:${Math.max(8, dispSizePt * scaleRatio)}px; font-family:${textFontCss(dispFont)}; font-weight:${dispBold ? 700 : 500};`}
          title={cursorTool === 'hand' ? '클릭하여 텍스트·색상·크기·글꼴 수정 / 드래그하여 위치 이동' : undefined}
          onmousedown={(e) => startTextLayerDrag(e, page, idx, layer)}
          role="button"
          tabindex={cursorTool === 'hand' ? 0 : -1}
          onkeydown={(e) => {
            if (cursorTool === 'hand' && (e.key === 'Enter' || e.key === ' ')) {
              e.preventDefault();
              e.stopPropagation();
              const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
              openTextMiniEditor(page.nodeId, idx, layer, rect.right + 12, rect.top, false);
            }
          }}
        >
          {dispText || ' '}
        </div>
      {:else if layer.kind === 'sticky_note'}
        <div
          class="absolute max-w-[180px] p-2 rounded bg-amber-100 border border-amber-400 text-amber-950 text-xs shadow pointer-events-none"
          style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%;`}
        >
          📝 {layer.text}
        </div>
      {/if}
    {/each}

    <!-- CDSS Corporate Footer Preview -->
    {#if shouldShowFooterOnPage(page)}
      {@const footerH = ((settings.corporateFooter.bottomMarginMm * 72) / 25.4) * scaleRatio}
      <div
        class="absolute left-0 right-0 bottom-0 pointer-events-none flex flex-col items-center justify-start px-8 pt-1.5 text-center"
        style={`height:${footerH}px;`}
      >
        <div class="w-full border-t border-slate-300 mb-1"></div>
        {#if settings.corporateFooter.firmName.trim()}
          <div class="font-bold text-slate-800 leading-tight" style={`font-size:${Math.max(8, 9.5 * scaleRatio)}px;`}>
            {settings.corporateFooter.firmName}
          </div>
        {/if}
        {#if settings.corporateFooter.address.trim() || settings.corporateFooter.contact.trim()}
          <div class="text-slate-500 leading-tight" style={`font-size:${Math.max(7, 8 * scaleRatio)}px;`}>
            {[settings.corporateFooter.address.trim(), settings.corporateFooter.contact.trim()].filter(Boolean).join('  |  ')}
          </div>
        {/if}
      </div>
    {/if}

    {#if cursorTool === 'image_stamp' && selectedStamp && stampHover?.nodeId === page.nodeId}
      {@const sz = computeImageStampNormSize(page, selectedStamp, stampSizeMm)}
      {@const gx = Math.max(0, Math.min(1 - sz.wPct, stampHover.x - sz.wPct / 2))}
      {@const gy = Math.max(0, Math.min(1 - sz.hPct, stampHover.y - sz.hPct / 2))}
      <div
        class="absolute pointer-events-none border border-dashed border-ez-red/80 rounded-sm"
        style={`left:${gx * 100}%; top:${gy * 100}%; width:${sz.wPct * 100}%; height:${sz.hPct * 100}%;`}
      >
        <img
          src={stampImageUrl(selectedStamp.id)}
          alt={selectedStamp.name}
          class="w-full h-full object-contain"
          style={`opacity:${Math.min(0.75, stampOpacity)};`}
          draggable="false"
        />
      </div>
    {/if}

    {#if cursorTool === 'stamp' && stampHover?.nodeId === page.nodeId}
      {@const sz = computeTextStampNormSize(page, textStampSizeMm, textStampVertical)}
      {@const gx = Math.max(0, Math.min(1 - sz.wPct, stampHover.x - sz.wPct / 2))}
      {@const gy = Math.max(0, Math.min(1 - sz.hPct, stampHover.y - sz.hPct / 2))}
      {@const gLabel = freeStampText.trim() || '원본대조필'}
      {@const gBoxH = sz.hPct * (effH * scaleRatio)}
      {@const gBoxW = sz.wPct * (effW * scaleRatio)}
      {@const gFontPx = textStampVertical
        ? Math.max(8, Math.min(gBoxW * 0.52, (gBoxH - 8) / Math.max(1, gLabel.length) * 0.84))
        : Math.max(8, Math.min(gBoxH * 0.48, (gBoxW - 10) / Math.max(1, gLabel.length * 0.92)))}
      <div
        class="absolute pointer-events-none bg-white/80 font-extrabold flex items-center justify-center text-center opacity-80"
        style={`left:${gx * 100}%; top:${gy * 100}%; width:${sz.wPct * 100}%; height:${sz.hPct * 100}%; border:1.5px dashed ${textStampColor}; color:${textStampColor}; font-size:${gFontPx}px;`}
      >
        {#if textStampVertical}
          <div class="flex flex-col items-center justify-center leading-none gap-0.5">
            {#each Array.from(gLabel) as ch}
              <span>{ch}</span>
            {/each}
          </div>
        {:else}
          <span class="truncate px-1">{gLabel}</span>
        {/if}
      </div>
    {/if}

    {#if drawStart && drawCurrent && drawTargetNodeId === page.nodeId}
      <div
        class={`absolute border-2 border-dashed pointer-events-none ${
          cursorTool === 'select_area'
            ? 'border-sky-500 bg-sky-500/15'
            : cursorTool === 'area_erase'
              ? 'border-rose-500 bg-white/85'
              : 'border-ez-red bg-ez-red/15'
        }`}
        style={`left:${Math.min(drawStart.x, drawCurrent.x) * 100}%; top:${Math.min(drawStart.y, drawCurrent.y) * 100}%; width:${Math.abs(drawCurrent.x - drawStart.x) * 100}%; height:${Math.abs(drawCurrent.y - drawStart.y) * 100}%;`}
      ></div>
    {/if}

    {#if areaErasePrompt && areaErasePrompt.tabId === activeTab?.id && areaErasePrompt.nodeId === page.nodeId}
      <div
        class="absolute border-2 border-dashed border-rose-500 bg-white/90 pointer-events-none z-20"
        style={`left:${areaErasePrompt.x * 100}%; top:${areaErasePrompt.y * 100}%; width:${areaErasePrompt.w * 100}%; height:${areaErasePrompt.h * 100}%;`}
      ></div>
    {/if}

    {#if areaSelection && areaSelection.tabId === activeTab?.id && areaSelection.nodeId === page.nodeId}
      {@const sel = areaSelection}
      {@const barAbove = sel.y + sel.h > 0.86 && sel.y > 0.12}
      <div
        class="absolute border-2 border-sky-500 pointer-events-none z-20"
        style={`left:${sel.x * 100}%; top:${sel.y * 100}%; width:${sel.w * 100}%; height:${sel.h * 100}%; box-shadow: 0 0 0 9999px rgba(15, 23, 42, 0.22);`}
      >
        <span class="absolute -top-1 -left-1 w-2 h-2 bg-white border border-sky-600 rounded-[1px]"></span>
        <span class="absolute -top-1 -right-1 w-2 h-2 bg-white border border-sky-600 rounded-[1px]"></span>
        <span class="absolute -bottom-1 -left-1 w-2 h-2 bg-white border border-sky-600 rounded-[1px]"></span>
        <span class="absolute -bottom-1 -right-1 w-2 h-2 bg-white border border-sky-600 rounded-[1px]"></span>
      </div>
      <div
        class="absolute z-30 flex items-center gap-1 px-1.5 py-1 rounded-md bg-slate-900/95 text-white shadow-xl border border-white/20 text-[11px] whitespace-nowrap"
        style={`left:${Math.min(Math.max(sel.x * 100, 1), 72)}%; ${
          barAbove
            ? `bottom:${(1 - sel.y) * 100}%; margin-bottom:6px;`
            : sel.y + sel.h > 0.86
              ? `top:${sel.y * 100}%; margin-top:6px;`
              : `top:${(sel.y + sel.h) * 100}%; margin-top:6px;`
        }`}
        onmousedown={(e) => e.stopPropagation()}
        role="toolbar"
        tabindex="-1"
      >
        <button
          type="button"
          onclick={(e) => {
            e.stopPropagation();
            void copyAreaSelectionToClipboard();
          }}
          disabled={copyingClipboard}
          class="px-2 py-0.5 rounded bg-sky-500 hover:bg-sky-400 text-white font-bold transition disabled:opacity-50"
          title="선택한 영역을 모자이크·편집 내용과 함께 클립보드에 이미지로 복사 (Ctrl+C)"
        >
          📋 {copyingClipboard ? '복사 중...' : '복사 (Ctrl+C)'}
        </button>
        <button
          type="button"
          onclick={(e) => {
            e.stopPropagation();
            areaSelection = null;
          }}
          class="px-1.5 py-0.5 rounded hover:bg-white/15 text-slate-300 hover:text-white transition"
          title="선택 해제 (ESC)"
        >
          ✕
        </button>
      </div>
    {/if}
  </div>
{/snippet}

<div
  class={`h-screen w-screen flex flex-col overflow-hidden bg-white text-slate-900 ui-text ${draggedTabId || pageDrag ? 'dragging' : ''}`}
  style={`--ui-icon-px: ${settings.toolbarIconPx}px; --ui-font-px: ${settings.uiFontPx}px;`}
>
  <!-- ==================== 1. QUICK ACCESS TOOLBAR + MULTI-DOCUMENT TABS ==================== -->
  <div class="min-h-[32px] px-2 py-0.5 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between gap-2 shrink-0">
    <div class="flex items-center gap-0.5 shrink-0">
      <div class="flex items-center gap-1.5 pr-2 mr-1 border-r border-ez-line">
        <span class="w-4 h-4 rounded-sm bg-ez-red text-white font-black text-[10px] flex items-center justify-center">S</span>
        <span class="font-bold text-slate-800 tracking-tight">SuperPDF</span>
      </div>
      <button onclick={() => pickAndIngestFiles('new_tab')} class="qa-btn rounded hover:bg-slate-200/80 flex items-center justify-center text-slate-700" title={`파일 열기 (${settings.shortcuts.openFile})`}>
        <svg class="qa-icon" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M3 7v10a2 2 0 002 2h14a2 2 0 002-2V9a2 2 0 00-2-2h-6l-2-2H5a2 2 0 00-2 2z"/></svg>
      </button>
      <button
        onclick={handleSavePdf}
        disabled={!activeTab || exportablePageCount === 0}
        class="qa-btn relative rounded hover:bg-slate-200/80 flex items-center justify-center text-slate-700 disabled:opacity-35"
        title={
          activeTab?.savePath
            ? `PDF 저장 (${settings.shortcuts.savePdf} · 현재 파일에 바로 저장)`
            : `PDF 저장 (${settings.shortcuts.savePdf})`
        }
      >
        <svg class="qa-icon" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M8 7H5a2 2 0 00-2 2v9a2 2 0 002 2h14a2 2 0 002-2V9a2 2 0 00-2-2h-3m-1 4l-3 3m0 0l-3-3m3 3V4"/></svg>
        {#if activeTab?.dirty && activeTab.pages.length > 0}
          <span class="absolute top-0.5 right-0.5 w-1.5 h-1.5 rounded-full bg-amber-500"></span>
        {/if}
      </button>
      <button
        onclick={openPrintModal}
        disabled={!activeTab || activeTab.pages.length === 0}
        class="qa-btn rounded hover:bg-slate-200/80 flex items-center justify-center text-slate-700 disabled:opacity-35"
        title={`문서 인쇄 (${settings.shortcuts.printDoc})`}
      >
        <svg class="qa-icon" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M6 9V4h12v5M6 18H4a2 2 0 01-2-2v-5a2 2 0 012-2h16a2 2 0 012 2v5a2 2 0 01-2 2h-2M6 14h12v6H6v-6z"/></svg>
      </button>
      <button onclick={() => pickAndIngestFiles('merge_end')} class="qa-btn rounded hover:bg-slate-200/80 flex items-center justify-center text-ez-red font-bold" title="현재 문서에 파일 병합 추가">＋</button>
      <span class="w-px h-4 bg-ez-line mx-1"></span>
      <button onclick={handleUndo} disabled={!snapshot.canUndo} class="qa-btn rounded hover:bg-slate-200/80 flex items-center justify-center text-slate-700 disabled:opacity-30" title={`실행 취소 (${settings.shortcuts.undo})`}>↶</button>
      <button onclick={handleRedo} disabled={!snapshot.canRedo} class="qa-btn rounded hover:bg-slate-200/80 flex items-center justify-center text-slate-700 disabled:opacity-30" title={`다시 실행 (${settings.shortcuts.redo})`}>↷</button>
    </div>

    <!-- Open Document Tabs (Ctrl+1..0 direct switch, Ctrl+W close, Middle-click close, Ctrl+PgUp/PgDn left/right, Ctrl+Tab cycle, drag to reorder or tear off into new window) -->
    <div bind:this={tabStripEl} class="flex-1 flex items-center gap-1 min-w-0 overflow-x-auto thin-scroll px-2">
      {#each snapshot.tabs as tab, tabIdx (tab.id)}
        <div
          class={`group flex items-center gap-1.5 px-2.5 py-0.5 min-h-[24px] rounded-t border cursor-pointer shrink-0 select-none ${
            activeTab?.id === tab.id
              ? 'bg-white border-ez-line border-b-white text-slate-900 font-semibold shadow-sm'
              : 'bg-slate-200/60 border-transparent text-slate-600 hover:bg-slate-200'
          } ${draggedTabId === tab.id ? 'ring-2 ring-inset ring-ez-red/70' : ''} ${detachingTab?.id === tab.id ? 'opacity-45' : ''}`}
          style="touch-action: none; -webkit-user-select: none;"
          onpointerdown={(e) => onTabPointerDown(e, tab.id)}
          oncontextmenu={(e) => openTabContextMenu(e, tab)}
          onauxclick={(e) => {
            if (e.button === 1) {
              e.preventDefault();
              void requestCloseTab(tab.id);
            }
          }}
          role="tab"
          tabindex="0"
          onkeydown={(e) => (e.key === 'Enter' || e.key === ' ') && activateTab(tab.id)}
          title={`${tab.title}${tab.dirty && tab.pages.length > 0 ? ' (수정됨 · 저장 필요)' : ''} (${tabIdx < 10 ? `Ctrl+${tabIdx === 9 ? 0 : tabIdx + 1} 이동 · ` : ''}끌어서 순서 변경 · 밖으로 끌어 새 창으로 분리 · 우클릭 메뉴 · 중간 클릭/${settings.shortcuts.closeTab} 닫기)`}
        >
          <span class={`w-1.5 h-1.5 rounded-full shrink-0 ${tab.dirty && tab.pages.length > 0 ? 'bg-amber-500' : tab.siblingImageNav ? 'bg-emerald-500' : 'bg-ez-red'}`}></span>
          <span class="max-w-[175px] truncate">{tab.title}</span>
          {#if tab.dirty && tab.pages.length > 0}
            <span class="text-amber-600 font-black -ml-1" title="저장되지 않은 변경 사항 있음">*</span>
          {/if}
          {#if tab.pages.length > 0}
            <span class="text-slate-400 tabular-nums">
              {tab.siblingImageNav ? `${tab.siblingImageNav.currentIndex + 1}/${tab.siblingImageNav.totalCount}` : `${tab.pages.length}p`}
            </span>
          {/if}
          <button
            class="w-4 h-4 rounded hover:bg-slate-300/70 flex items-center justify-center opacity-50 group-hover:opacity-100"
            title={`탭 닫기 (${settings.shortcuts.closeTab})`}
            onclick={(e) => {
              e.stopPropagation();
              void requestCloseTab(tab.id);
            }}
          >×</button>
        </div>
      {/each}
      <button
        onclick={openNewPage}
        class="qa-btn rounded hover:bg-slate-200/80 text-slate-500 hover:text-slate-900 flex items-center justify-center shrink-0"
        title="새 페이지"
      >＋</button>
    </div>

    <div class="flex items-center gap-2 shrink-0 text-slate-600">
      {#if stagedUpdate}
        <button
          onclick={() => (showUpdateModal = true)}
          class="px-2 py-0.5 rounded bg-emerald-600 hover:bg-emerald-700 text-white font-bold flex items-center gap-1 shadow-sm transition ui-text-sm"
          title={stagedUpdate.silentCapable
            ? `현재 v${appVersion} → v${stagedUpdate.version} 백그라운드 준비 완료 (배지를 누르지 않아도 종료·재시작 시 자동 적용 · 클릭해 즉시 적용 후 재실행)`
            : `현재 v${appVersion} → v${stagedUpdate.version} 다운로드 완료 (클릭해 업데이트 적용 후 자동 재실행)`}
        >
          <span class="font-mono opacity-90">v{appVersion}</span>
          <span class="opacity-80">→</span>
          <span class="font-mono">✨ v{stagedUpdate.version} 준비됨</span>
        </button>
      {:else if availableUpdate?.updateAvailable && stagingUpdate}
        <button
          onclick={() => (showUpdateModal = true)}
          class="px-2 py-0.5 rounded bg-amber-600 hover:bg-amber-700 text-white font-bold flex items-center gap-1 shadow-sm transition ui-text-sm"
          title={`현재 v${appVersion} → v${availableUpdate.latestVersion} 백그라운드 다운로드 중 (클릭해 상세 보기)`}
        >
          <span class="font-mono opacity-90">v{appVersion}</span>
          <span class="opacity-80">→</span>
          <span class="font-mono">⏳ v{availableUpdate.latestVersion} 준비 중</span>
        </button>
      {:else if availableUpdate?.updateAvailable}
        <button
          onclick={() => (showUpdateModal = true)}
          class="px-2 py-0.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold flex items-center gap-1 shadow-sm transition ui-text-sm"
          title={`현재 v${appVersion} → 새 버전 v${availableUpdate.latestVersion} 업데이트 가능 (클릭해 적용 후 재실행)`}
        >
          <span class="font-mono opacity-90">v{appVersion}</span>
          <span class="opacity-80">→</span>
          <span class="font-mono">⬆ v{availableUpdate.latestVersion} 업데이트</span>
        </button>
      {:else}
        <button
          onclick={() => void checkForUpdates(true)}
          class="px-2 py-0.5 rounded bg-white hover:bg-slate-200/70 text-slate-600 border border-slate-200 flex items-center gap-1 transition ui-text-sm font-mono"
          title={availableUpdate?.latestVersion
            ? `현재 버전 v${appVersion} · 최신 버전 v${availableUpdate.latestVersion} (클릭해 업데이트 다시 확인)`
            : `현재 버전 v${appVersion} (클릭해 최신 업데이트 확인)`}
        >
          <span class="font-semibold text-slate-700">v{appVersion}</span>
          {#if availableUpdate?.latestVersion}
            <span class="text-slate-400">/</span>
            <span class="text-emerald-700 font-semibold">최신 v{availableUpdate.latestVersion}</span>
          {/if}
        </button>
      {/if}
      <span class="hidden md:inline-flex items-center gap-1 px-2 py-0.5 rounded bg-emerald-50 text-emerald-700 border border-emerald-200 ui-text-sm">
        🔒 로컬 전용
        {#if snapshot.capabilities.hancomComAvailable}· 한글{/if}
        {#if snapshot.capabilities.wordComAvailable}· Word{/if}
      </span>
      <button
        onclick={() => (showSettingsModal = true)}
        class="px-2 py-0.5 rounded hover:bg-slate-200 text-slate-700 font-semibold flex items-center gap-1"
        title={`설정 열기 (${settings.shortcuts.openSettings})`}
      >
        <span>⚙ 설정</span>
        <kbd class="hidden sm:inline px-1 rounded bg-white border border-slate-300 text-[10px] font-mono text-slate-500">{settings.shortcuts.openSettings}</kbd>
      </button>
    </div>
  </div>

  <!-- ==================== 2. ezPDF 3.0 RIBBON MENU (리본명: 개인정보 적용!) ==================== -->
  <div class="bg-white border-b border-ez-line shrink-0 relative z-30">
    <div class="min-h-[28px] px-1.5 pt-0.5 flex items-end justify-between border-b border-ez-line bg-[#FAFAFB]">
      <div class="flex items-end gap-0.5 flex-wrap">
        <button
          onclick={() => (showFileMenu = !showFileMenu)}
          class="px-4 py-1 mr-1 bg-ez-red hover:bg-ez-redHover text-white font-bold rounded-t-sm transition"
        >
          파일
        </button>

        {#each [
          { id: 'home', label: '홈' },
          { id: 'edit', label: '편집' },
          { id: 'view', label: '보기' },
          { id: 'page', label: '문서·페이지' },
          { id: 'comment', label: '주석' },
          { id: 'security', label: '개인정보' },
          { id: 'convert', label: '변환' },
        ] as tab}
          <button
            onclick={() => {
              ribbonTab = tab.id as RibbonTab;
              ribbonCollapsed = false;
              showFileMenu = false;
            }}
            class={`px-3 py-1 rounded-t-sm border border-b-0 transition -mb-px ${
              ribbonTab === tab.id && !ribbonCollapsed
                ? 'bg-white border-ez-line text-ez-red font-bold'
                : 'bg-transparent border-transparent text-slate-700 hover:bg-slate-200/50 hover:text-slate-900'
            }`}
          >
            {tab.label}
          </button>
        {/each}
      </div>

      <div class="flex items-center gap-2 pb-1 pr-1 shrink-0">
        {#if briefCount > 0}
          <label class="flex items-center gap-1 text-[11px] text-slate-700 cursor-pointer">
            <input type="checkbox" bind:checked={includeBrief} class="accent-ez-red" />
            <span>앞에 서면 포함</span>
          </label>
        {/if}
        {#if activeTab && activeTab.pages.length > 0}
          <div class="flex items-center gap-1">
            <button
              onclick={handleSavePdf}
              disabled={exportablePageCount === 0}
              class="px-2.5 py-0.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold transition disabled:opacity-40"
              title={activeTab.savePath ? `현재 PDF 파일에 바로 저장 (${settings.shortcuts.savePdf})` : `PDF로 저장 (${settings.shortcuts.savePdf})`}
            >
              PDF 저장{activeTab.dirty ? ' *' : ''} ({exportablePageCount}p)
            </button>
            <button
              onclick={handleSavePdfAs}
              disabled={exportablePageCount === 0}
              class="px-2 py-0.5 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700 font-semibold transition disabled:opacity-40"
              title="다른 이름으로 PDF 저장 (Ctrl+Shift+S)"
            >
              다른 이름
            </button>
            <button
              onclick={openPrintModal}
              disabled={activeTab.pages.length === 0}
              class="px-2 py-0.5 rounded border border-slate-300 bg-white hover:bg-ez-soft hover:border-ez-softBorder text-slate-800 font-semibold transition disabled:opacity-40"
              title={`문서 콘텐츠 인쇄 (${settings.shortcuts.printDoc})`}
            >
              🖨 인쇄
            </button>
          </div>
        {/if}
        <button
          onclick={() => (ribbonCollapsed = !ribbonCollapsed)}
          class="w-6 h-5 rounded hover:bg-slate-200 text-slate-500 flex items-center justify-center"
          title={ribbonCollapsed ? '리본 메뉴 펼치기' : '리본 메뉴 접기'}
        >
          {ribbonCollapsed ? '⌄' : '⌃'}
        </button>
      </div>
    </div>

    <!-- [파일] Dropdown Menu -->
    {#if showFileMenu}
      <div class="absolute top-full left-1.5 z-50 min-w-[16rem] w-max max-w-[26rem] bg-white border border-ez-line shadow-xl rounded-b-md py-1.5 ui-text">
        <button onclick={() => pickAndIngestFiles('new_tab')} class="w-full px-3.5 py-2 text-left hover:bg-ez-soft flex items-center justify-between gap-4">
          <span>📂 파일 열기 (새 탭)</span><span class="text-slate-400 ui-text-sm">{settings.shortcuts.openFile}</span>
        </button>
        <button onclick={() => void handleOpenNewWindow()} class="w-full px-3.5 py-2 text-left hover:bg-ez-soft flex items-center justify-between gap-4">
          <span>🪟 새 창 뷰어 열기</span><span class="text-slate-400 ui-text-sm">{settings.shortcuts.newWindow}</span>
        </button>
        <button onclick={() => pickAndIngestFiles('merge_end')} class="w-full px-3.5 py-2 text-left hover:bg-ez-soft flex items-center justify-between gap-4">
          <span>➕ 현재 문서에 페이지 추가</span><span class="text-slate-400 ui-text-sm">Ctrl+V</span>
        </button>
        <div class="my-1 border-t border-ez-line"></div>
        <button
          onclick={handleSavePdf}
          disabled={!activeTab || exportablePageCount === 0}
          class="w-full px-3.5 py-2 text-left hover:bg-ez-soft flex items-center justify-between gap-4 font-bold text-ez-red disabled:opacity-40"
        >
          <span>💾 PDF 저장{activeTab?.dirty ? ' *' : ''}</span><span class="text-slate-400 font-normal ui-text-sm">{settings.shortcuts.savePdf}</span>
        </button>
        <button
          onclick={handleSavePdfAs}
          disabled={!activeTab || exportablePageCount === 0}
          class="w-full px-3.5 py-2 text-left hover:bg-ez-soft flex items-center justify-between gap-4 text-slate-800 disabled:opacity-40"
        >
          <span>📝 다른 이름으로 PDF 저장...</span><span class="text-slate-400 ui-text-sm">Ctrl+Shift+S</span>
        </button>
        <button
          onclick={openPrintModal}
          disabled={!activeTab || activeTab.pages.length === 0}
          class="w-full px-3.5 py-2 text-left hover:bg-ez-soft flex items-center justify-between gap-4 font-semibold text-slate-900 disabled:opacity-40"
        >
          <span>🖨 인쇄... (콘텐츠 영역)</span><span class="text-slate-400 font-normal ui-text-sm">{settings.shortcuts.printDoc}</span>
        </button>
        <button onclick={handleExportPngs} disabled={!activeTab || activeTab.pages.length === 0} class="w-full px-3.5 py-2 text-left hover:bg-ez-soft disabled:opacity-40">
          🖼 전체 페이지 PNG 추출
        </button>
        <button onclick={handleExtractText} disabled={!activeTab || activeTab.pages.length === 0} class="w-full px-3.5 py-2 text-left hover:bg-ez-soft disabled:opacity-40">
          📄 전체 본문 텍스트(.txt) 추출
        </button>
        <div class="my-1 border-t border-ez-line"></div>
        <button
          onclick={() => { showFileMenu = false; void handleCloseActiveTab(); }}
          disabled={!activeTab}
          class="w-full px-3.5 py-2 text-left hover:bg-ez-soft flex items-center justify-between gap-4 disabled:opacity-40"
        >
          <span>✕ 현재 탭 닫기</span><span class="text-slate-400 ui-text-sm">{settings.shortcuts.closeTab}</span>
        </button>
        <button onclick={() => { showFileMenu = false; showResetConfirm = true; }} class="w-full px-3.5 py-2 text-left hover:bg-ez-soft text-slate-700">
          🗑 새 문서 시작 (초기화)
        </button>
        <button onclick={() => { showFileMenu = false; showSettingsModal = true; }} class="w-full px-3.5 py-2 text-left hover:bg-ez-soft flex items-center justify-between gap-4 text-slate-700">
          <span>⚙ 설정 · 단축키 · 기본 뷰어</span><span class="text-slate-400 ui-text-sm">{settings.shortcuts.openSettings}</span>
        </button>
        <button onclick={() => { showFileMenu = false; void checkForUpdates(true); }} class="w-full px-3.5 py-2 text-left hover:bg-ez-soft flex items-center justify-between gap-4 text-slate-700">
          <span>⬆ GitHub 업데이트 확인</span><span class="text-slate-400 ui-text-sm">v{appVersion}</span>
        </button>
        <div class="my-1 border-t border-ez-line"></div>
        <button
          onclick={() => void hideWindowToTray()}
          class="w-full px-3.5 py-2 text-left hover:bg-ez-soft flex items-center justify-between gap-4 text-slate-700"
        >
          <span>⬇ 시스템 트레이로 숨기기</span><span class="text-slate-400 ui-text-sm">빈 화면 {settings.shortcuts.closeTab}</span>
        </button>
        <button onclick={requestQuitApp} class="w-full px-3.5 py-2 text-left hover:bg-rose-50 text-rose-700 flex items-center justify-between gap-4">
          <span>⏻ 프로그램 완전 종료</span><span class="text-slate-400 ui-text-sm">{settings.shortcuts.quitApp} (3초)</span>
        </button>
      </div>
    {/if}

    <!-- Ribbon Tool Panel -->
    {#if !ribbonCollapsed}
      <div class="min-h-[78px] px-1.5 py-1.5 flex items-stretch gap-0.5 overflow-x-auto thin-scroll bg-white">
        {#if ribbonTab === 'home'}
          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => selectCursorTool('hand')} class={`ribbon-btn ${cursorTool === 'hand' ? 'ribbon-btn-active' : ''}`}>
                <svg class="ribbon-icon text-ez-red" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M7 11.5V14m0-2.5v-6a1.5 1.5 0 113 0m-3 6a1.5 1.5 0 00-3 0v2a7.5 7.5 0 0015 0v-5a1.5 1.5 0 00-3 0m-6-3V11m0-5.5v-1a1.5 1.5 0 013 0v1m0 0V11m0-5.5a1.5 1.5 0 013 0v3m0 0V11"/></svg>
                <span>손 도구</span>
              </button>
              <button
                onclick={() => selectCursorTool('select_area')}
                class={`ribbon-btn ${cursorTool === 'select_area' ? 'ribbon-btn-active' : ''}`}
                title="페이지 컨텐츠 영역을 드래그해 선택한 뒤 Ctrl+C로 이미지 복사 (모자이크·편집 반영)"
              >
                <svg class="ribbon-icon text-sky-600" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24">
                  <path stroke-linecap="round" stroke-linejoin="round" stroke-dasharray="3 2.5" d="M4 7V5a1 1 0 011-1h10a1 1 0 011 1v10a1 1 0 01-1 1h-2M4 11v4a1 1 0 001 1h4" />
                  <path stroke-linecap="round" stroke-linejoin="round" fill="currentColor" stroke-width="1.2" d="M14 14l6 2.2-2.6 1-1.2 2.8L14 14z" />
                </svg>
                <span>선택 도구</span>
              </button>
              <button
                onclick={() => {
                  const presets = [100, 150, 200, 300, 400];
                  const next = presets.find((p) => p > zoomPct) ?? 100;
                  zoomPct = next;
                }}
                class="ribbon-btn"
                title="클릭해 배율 순환 (100% → 150% → 200% → 300% → 400%)"
              >
                <svg class="ribbon-icon text-sky-600" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M21 21l-5.197-5.197m0 0A7.5 7.5 0 105.196 5.196a7.5 7.5 0 0010.607 10.607zM10.5 7.5v6m3-3h-6"/></svg>
                <span>배율 {zoomPct}%</span>
              </button>
            </div>
            <div class="ribbon-group-label">도구</div>
          </div>

          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => selectCursorTool('highlight')} class={`ribbon-btn ${cursorTool === 'highlight' ? 'ribbon-btn-active' : ''}`}>
                <svg class="ribbon-icon text-amber-500" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M16.862 4.487l1.687-1.688a1.875 1.875 0 112.652 2.652L6.832 19.82a4.5 4.5 0 01-1.897 1.13l-2.685.8.8-2.685a4.5 4.5 0 011.13-1.897L16.863 4.487z"/></svg>
                <span>형광펜</span>
              </button>
              <button onclick={() => selectCursorTool('rect_outline')} class={`ribbon-btn ${cursorTool === 'rect_outline' ? 'ribbon-btn-active' : ''}`}>
                <svg class="ribbon-icon text-ez-red" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><rect x="4" y="6" width="16" height="12" rx="1.5"/></svg>
                <span>선·테두리</span>
              </button>
              <button onclick={() => selectCursorTool('text_insert')} class={`ribbon-btn ${cursorTool === 'text_insert' ? 'ribbon-btn-active' : ''}`}>
                <span class="ribbon-icon font-serif font-extrabold text-slate-800">T</span>
                <span>텍스트</span>
              </button>
              <button onclick={() => selectCursorTool('evidence_stamp')} class={`ribbon-btn ${cursorTool === 'evidence_stamp' ? 'ribbon-btn-active' : ''}`} title="어디를 클릭해도 우측 중앙(0.5cm)에 세로 증거번호 찍기">
                <svg class="ribbon-icon text-rose-600" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M5 19h14M7 15h10l-1-4H8l-1 4zm3-4V7a2 2 0 114 0v4"/></svg>
                <span>증거번호</span>
              </button>
              <button onclick={() => selectCursorTool('stamp')} class={`ribbon-btn ${cursorTool === 'stamp' ? 'ribbon-btn-active' : ''}`} title="원본대조필 마킹을 페이지 원하는 위치 또는 우하단에 찍기">
                <svg class="ribbon-icon text-rose-700" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><rect x="3" y="6" width="18" height="12" rx="1.5"/><rect x="5.5" y="8.5" width="13" height="7" rx="0.5" stroke-width="1.1"/><path stroke-linecap="round" stroke-linejoin="round" d="M9 12l2 2 4-4"/></svg>
                <span>원본대조필</span>
              </button>
              <button onclick={activateStampTool} class={`ribbon-btn ${cursorTool === 'image_stamp' ? 'ribbon-btn-active' : ''}`} title="등록된 도장을 PDF 원하는 위치에 날인">
                <svg class="ribbon-icon text-ez-red" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8"/><circle cx="12" cy="12" r="5" stroke-dasharray="2 1.5"/><path stroke-linecap="round" d="M9.5 10.5h5M12 8.5v7"/></svg>
                <span>도장 날인</span>
              </button>
              <button onclick={() => (showStampModal = true)} class={`ribbon-btn ${showStampModal ? 'ribbon-btn-active' : ''}`} title="이미지 도장 등록(흰 배경 투명화) · 텍스트 직인 만들기">
                <svg class="ribbon-icon text-rose-700" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M12 9v6m3-3H9m12 0a9 9 0 11-18 0 9 9 0 0118 0z"/></svg>
                <span>도장 등록</span>
              </button>
              <button onclick={() => selectCursorTool('sticky_note')} class={`ribbon-btn ${cursorTool === 'sticky_note' ? 'ribbon-btn-active' : ''}`}>
                <svg class="ribbon-icon text-amber-600" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M19.5 14.25v-2.625a3.375 3.375 0 00-3.375-3.375h-1.5A1.125 1.125 0 0113.5 7.125v-1.5a3.375 3.375 0 00-3.375-3.375H8.25m0 12.75h7.5m-7.5 3H12M10.5 2.25H5.625c-.621 0-1.125.504-1.125 1.125v17.25c0 .621.504 1.125 1.125 1.125h12.75c.621 0 1.125-.504 1.125-1.125V11.25a9 9 0 00-9-9z"/></svg>
                <span>메모</span>
              </button>
            </div>
            <div class="ribbon-group-label">주석 · 도장</div>
          </div>

          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => pickAndIngestFiles('new_tab')} class="ribbon-btn">
                <svg class="ribbon-icon text-ez-red" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M19.5 14.25v-2.625a3.375 3.375 0 00-3.375-3.375h-1.5A1.125 1.125 0 0113.5 7.125v-1.5a3.375 3.375 0 00-3.375-3.375H8.25m3.75 9v6m3-3H9m1.5-12H5.625c-.621 0-1.125.504-1.125 1.125v17.25c0 .621.504 1.125 1.125 1.125h12.75c.621 0 1.125-.504 1.125-1.125V11.25a9 9 0 00-9-9z"/></svg>
                <span>PDF 변환</span>
              </button>
              <button onclick={() => pickAndIngestFiles('merge_end')} class="ribbon-btn">
                <svg class="ribbon-icon text-sky-700" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M7.5 21L3 16.5m0 0L7.5 12M3 16.5h13.5m0-13.5L21 7.5m0 0L16.5 12M21 7.5H7.5"/></svg>
                <span>PDF 병합</span>
              </button>
              <button onclick={() => activeTab && activeTab.pages.length > 1 && handleSplitAfter(selectedPageIdx)} disabled={!activeTab || activeTab.pages.length < 2 || selectedPageIdx >= activeTab.pages.length - 1} class="ribbon-btn">
                <span class="ribbon-icon">✂</span>
                <span>페이지 분할</span>
              </button>
              <button onclick={() => handleRotateSelected(270)} disabled={!activePage} class="ribbon-btn" title="선택한 페이지를 반시계 방향(왼쪽) 90° 회전">
                <span class="ribbon-icon text-slate-700 font-bold">↺</span>
                <span>좌 90°</span>
              </button>
              <button onclick={() => handleRotateSelected(90)} disabled={!activePage} class="ribbon-btn" title={`선택한 페이지를 시계 방향(오른쪽) 90° 회전 (${settings.shortcuts.rotateCw})`}>
                <span class="ribbon-icon text-slate-700 font-bold">↻</span>
                <span>우 90°</span>
              </button>
            </div>
            <div class="ribbon-group-label">생성 · 정리 · 회전</div>
          </div>

          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button
                onclick={() => selectCursorTool('area_erase')}
                class={`ribbon-btn ${cursorTool === 'area_erase' ? 'ribbon-btn-active' : ''}`}
                title="드래그한 영역을 흰색으로 영구 삭제 (현재 페이지 / 전체 페이지 동일 영역 선택)"
              >
                <svg class="ribbon-icon text-rose-600" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24">
                  <path stroke-linecap="round" stroke-linejoin="round" d="M16.24 3.56l4.2 4.2a2 2 0 010 2.83l-8.48 8.48a2 2 0 01-1.41.59H6.34a2 2 0 01-1.41-.59l-1.37-1.37a2 2 0 010-2.83l9.85-9.85a2 2 0 012.83 0z" />
                  <path stroke-linecap="round" d="M8.5 10.5l5 5M12 19.66h8.5" />
                </svg>
                <span>영역 삭제</span>
              </button>
              <button onclick={() => selectCursorTool('true_redaction')} class={`ribbon-btn ${cursorTool === 'true_redaction' ? 'ribbon-btn-active' : ''}`}>
                <svg class="ribbon-icon text-slate-900" viewBox="0 0 24 24" fill="currentColor"><rect x="3" y="4" width="18" height="16" rx="2"/><rect x="6" y="8" width="12" height="2" fill="#fff"/><rect x="6" y="12" width="8" height="2" fill="#fff"/></svg>
                <span>영구 가림</span>
              </button>
              <button onclick={() => selectCursorTool('visual_mosaic')} class={`ribbon-btn ${cursorTool === 'visual_mosaic' ? 'ribbon-btn-active' : ''}`}>
                <span class="ribbon-icon rounded-sm mosaic-fill border border-slate-400"></span>
                <span>모자이크</span>
              </button>
            </div>
            <div class="ribbon-group-label">가림 · 보안</div>
          </div>

          <div class="ribbon-group border-r-0">
            <div class="flex items-center gap-0.5">
              <button onclick={() => openNavPanel('pages')} class={`ribbon-btn ${showNavPane && navPaneTab === 'pages' ? 'ribbon-btn-active' : ''}`} title="왼쪽 페이지 썸네일 패널 열기">
                <svg class="ribbon-icon text-sky-700" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M8.25 7.5h7.5M8.25 12h7.5m-7.5 4.5h4.5M6 20.25h12A2.25 2.25 0 0020.25 18V6A2.25 2.25 0 0018 3.75H6A2.25 2.25 0 003.75 6v12A2.25 2.25 0 006 20.25z"/></svg>
                <span>페이지</span>
              </button>
              <button onclick={() => openNavPanel('bookmarks')} class={`ribbon-btn ${showNavPane && navPaneTab === 'bookmarks' ? 'ribbon-btn-active' : ''}`} title="PDF 북마크 · 목차 패널 열기">
                <svg class="ribbon-icon text-ez-red" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M17.593 3.322c1.1.128 1.907 1.077 1.907 2.185V21L12 17.25 4.5 21V5.507c0-1.108.806-2.057 1.907-2.185a48.507 48.507 0 0111.186 0z"/></svg>
                <span>북마크</span>
              </button>
              <button onclick={() => openNavPanel('search')} class={`ribbon-btn ${showNavPane && navPaneTab === 'search' ? 'ribbon-btn-active' : ''}`} title={`본문 검색 (${settings.shortcuts.findText})`}>
                <svg class="ribbon-icon text-amber-600" fill="none" stroke="currentColor" stroke-width="1.9" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M21 21l-5.197-5.197m0 0A7.5 7.5 0 105.196 5.196a7.5 7.5 0 0010.607 10.607z"/></svg>
                <span>검색</span>
              </button>
              <button onclick={() => openNavPanel('pii')} class={`ribbon-btn ${showNavPane && navPaneTab === 'pii' ? 'ribbon-btn-active' : ''}`} title="개인정보 자동 탐색 및 비식별화 패널 열기">
                <svg class="ribbon-icon text-emerald-700" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M9 12.75L11.25 15 15 9.75m-3-7.036A11.959 11.959 0 013.598 6 11.99 11.99 0 003 9.749c0 5.592 3.824 10.29 9 11.623 5.176-1.332 9-6.03 9-11.622 0-1.31-.21-2.571-.598-3.751h-.152c-3.196 0-6.1-1.248-8.25-3.285z"/></svg>
                <span>개인정보</span>
              </button>
              <button onclick={() => (showNavPane = !showNavPane)} class={`ribbon-btn ${!showNavPane ? 'ribbon-btn-active' : ''}`} title={`탐색 패널 토글 (${settings.shortcuts.toggleNav})`}>
                <svg class="ribbon-icon text-slate-600" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24"><path stroke-linecap="round" stroke-linejoin="round" d="M3.75 6.75h16.5M3.75 12h16.5m-16.5 5.25H12"/></svg>
                <span>{showNavPane ? '탐색 숨김' : '탐색 열기'}</span>
              </button>
            </div>
            <div class="ribbon-group-label">탐색 · 퀵 뷰어</div>
          </div>

        {:else if ribbonTab === 'edit'}
          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => selectCursorTool('evidence_stamp')} class={`ribbon-btn ${cursorTool === 'evidence_stamp' ? 'ribbon-btn-active' : ''}`}>
                <span class="ribbon-icon text-rose-600">🔖</span><span>증거번호 찍기</span>
              </button>
              <button onclick={() => activePage && stampEvidenceFixedOnPage(activePage.nodeId)} disabled={!activePage} class="ribbon-btn">
                <span class="ribbon-icon text-ez-red font-bold">✓</span><span>현재 페이지 적용</span>
              </button>
              <button onclick={handleAutoNumberEvidence} disabled={!activeTab || activeTab.pages.length === 0} class="ribbon-btn">
                <span class="ribbon-icon text-sky-700 font-bold">#</span><span>일괄 자동 채번</span>
              </button>
            </div>
            <div class="ribbon-group-label">증거번호 (우측 중앙 0.5cm 고정)</div>
          </div>

          <div class="ribbon-group">
            <div class="flex flex-col justify-center gap-1 py-0.5">
              <div class="flex items-center gap-1.5">
                <select bind:value={settings.evidencePrefix} class="h-6 px-1.5 border border-slate-300 rounded-sm bg-white font-semibold">
                  <option value="노">노</option><option value="사">사</option><option value="증">증</option>
                  <option value="첨부">첨부</option><option value="갑">갑</option><option value="을">을</option>
                </select>
                <span>제</span>
                <input type="number" min="1" max="999" bind:value={evNumber} class="w-12 h-6 px-1 border border-slate-300 rounded-sm text-center font-bold" />
                <span>호증의</span>
                <input type="text" bind:value={evSubNumber} placeholder="가지" class="w-12 h-6 px-1 border border-slate-300 rounded-sm text-center" />
              </div>
              <div class="flex items-center gap-2.5 text-[11px] text-slate-600">
                <label class="flex items-center gap-1 cursor-pointer"><input type="checkbox" bind:checked={evLocked} class="accent-ez-red" /><span>번호 고정</span></label>
                <label class="flex items-center gap-1 cursor-pointer"><input type="checkbox" bind:checked={evAppendMultiple} class="accent-ez-red" /><span>복수 추가</span></label>
                <label class="flex items-center gap-1 cursor-pointer"><input type="checkbox" bind:checked={evAutoEveryPage} class="accent-ez-red" /><span>매 쪽 채번</span></label>
              </div>
            </div>
            <div class="ribbon-group-label">증거번호 설정</div>
          </div>

          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => selectCursorTool('stamp')} class={`ribbon-btn ${cursorTool === 'stamp' ? 'ribbon-btn-active' : ''}`} title="원본대조필 마킹을 페이지 원하는 위치 또는 우하단에 찍기"><span class="ribbon-icon text-rose-700">☑</span><span>원본대조필</span></button>
              <button onclick={activateStampTool} class={`ribbon-btn ${cursorTool === 'image_stamp' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon text-ez-red">🔴</span><span>도장 날인</span></button>
              <button onclick={() => (showStampModal = true)} class="ribbon-btn"><span class="ribbon-icon text-rose-700">＋</span><span>도장 등록</span></button>
              <button onclick={() => selectCursorTool('text_insert')} class={`ribbon-btn ${cursorTool === 'text_insert' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon font-serif font-extrabold">T</span><span>텍스트</span></button>
              <button onclick={() => selectCursorTool('sticky_note')} class={`ribbon-btn ${cursorTool === 'sticky_note' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon">📝</span><span>메모</span></button>
              <div class="flex flex-col justify-center gap-1 pl-1">
                <input type="text" bind:value={insertTextVal} placeholder="텍스트·메모" class="w-28 h-6 px-1.5 border border-slate-300 rounded-sm" />
              </div>
            </div>
            <div class="ribbon-group-label">도장 · 내용 삽입</div>
          </div>

          <div class="ribbon-group border-r-0">
            <div class="flex items-center gap-0.5">
              <button onclick={() => selectCursorTool('area_erase')} class={`ribbon-btn ${cursorTool === 'area_erase' ? 'ribbon-btn-active' : ''}`} title="드래그한 영역을 흰색으로 영구 삭제 (한 페이지 / 전체 페이지 선택)">
                <span class="ribbon-icon text-rose-600">◻</span><span>영역 삭제</span>
              </button>
              <button onclick={() => activeTab && activePage && api.clearPageLayers(activeTab.id, activePage.nodeId).then((s) => applySnapshot(s))} disabled={!activePage || activePage.layers.length === 0} class="ribbon-btn">
                <span class="ribbon-icon">🧹</span><span>페이지 초기화</span>
              </button>
            </div>
            <div class="ribbon-group-label">정리</div>
          </div>

        {:else if ribbonTab === 'view'}
          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => setPageViewMode('single')} class={`ribbon-btn ${viewMode === 'single' ? 'ribbon-btn-active' : ''}`} title={`1쪽 보기 (${settings.shortcuts.view1Page})`}>
                <span class="ribbon-icon font-bold">1</span><span>1페이지</span>
              </button>
              <button onclick={() => setPageViewMode('two_page')} class={`ribbon-btn ${viewMode === 'two_page' ? 'ribbon-btn-active' : ''}`} title={`2쪽 나란히 보기 (${settings.shortcuts.view2Page})`}>
                <span class="ribbon-icon font-bold">2</span><span>2페이지</span>
              </button>
              <button onclick={() => setPageViewMode('three_page')} class={`ribbon-btn ${viewMode === 'three_page' ? 'ribbon-btn-active' : ''}`} title={`3쪽 나란히 보기 (${settings.shortcuts.view3Page})`}>
                <span class="ribbon-icon font-bold">3</span><span>3페이지</span>
              </button>
              <button onclick={() => (viewMode = 'grid')} class={`ribbon-btn ${viewMode === 'grid' ? 'ribbon-btn-active' : ''}`}>
                <span class="ribbon-icon">⊞</span><span>그리드</span>
              </button>
            </div>
            <div class="ribbon-group-label">한 화면 페이지 수</div>
          </div>

          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              {#each [
                { on: true, icon: '☰', label: '연속', title: '연속해서 넘기기 — 모든 페이지를 이어서 스크롤합니다' },
                { on: false, icon: '▭', label: '화면 단위', title: '화면 단위로 넘기기 — 휠을 돌리면 보이는 페이지 수만큼 넘어갑니다' },
              ] as way}
                {@const active = settings.continuousScroll === way.on && viewMode !== 'grid'}
                <button
                  onclick={() => setContinuousScroll(way.on)}
                  class={`ribbon-btn ${active ? 'ribbon-btn-active' : ''}`}
                  aria-pressed={active}
                  title={way.title}
                >
                  <span class="ribbon-icon">{way.icon}</span><span>{way.label}</span>
                </button>
              {/each}
            </div>
            <div class="ribbon-group-label">넘기기 방식</div>
          </div>

          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => (zoomPct = 100)} class="ribbon-btn"><span class="ribbon-icon font-bold">1:1</span><span>100%</span></button>
              <button onclick={() => (zoomPct = Math.max(MIN_ZOOM_PCT, zoomPct - (zoomPct > 200 ? 25 : 15)))} class="ribbon-btn"><span class="ribbon-icon">−</span><span>축소</span></button>
              <button onclick={() => (zoomPct = Math.min(MAX_ZOOM_PCT, zoomPct + (zoomPct >= 200 ? 25 : 15)))} class="ribbon-btn"><span class="ribbon-icon">＋</span><span>확대</span></button>
            </div>
            <div class="ribbon-group-label">확대 · 축소</div>
          </div>

          <div class="ribbon-group">
            <div class="flex flex-col justify-center gap-1 py-0.5 px-1">
              <div class="flex items-center gap-1.5">
                <span class="w-12 text-slate-600">아이콘</span>
                <button onclick={() => (settings.toolbarIconPx = Math.max(MIN_TOOLBAR_ICON_PX, settings.toolbarIconPx - 2))} class="w-6 h-5 rounded border border-slate-300 bg-white hover:bg-ez-soft font-bold" title="아이콘 작게 (Ctrl+-)">−</button>
                <span class="w-9 text-center font-mono font-bold text-ez-red">{settings.toolbarIconPx}px</span>
                <button onclick={() => (settings.toolbarIconPx = Math.min(MAX_TOOLBAR_ICON_PX, settings.toolbarIconPx + 2))} class="w-6 h-5 rounded border border-slate-300 bg-white hover:bg-ez-soft font-bold" title="아이콘 크게 (Ctrl++)">＋</button>
              </div>
              <div class="flex items-center gap-1.5">
                <span class="w-12 text-slate-600">글자</span>
                <button onclick={() => (settings.uiFontPx = Math.max(MIN_UI_FONT_PX, settings.uiFontPx - 1))} class="w-6 h-5 rounded border border-slate-300 bg-white hover:bg-ez-soft font-bold" title="글자 작게 (Ctrl+-)">A-</button>
                <span class="w-9 text-center font-mono font-bold text-ez-red">{settings.uiFontPx}px</span>
                <button onclick={() => (settings.uiFontPx = Math.min(MAX_UI_FONT_PX, settings.uiFontPx + 1))} class="w-6 h-5 rounded border border-slate-300 bg-white hover:bg-ez-soft font-bold" title="글자 크게 (Ctrl++)">A+</button>
              </div>
            </div>
            <div class="ribbon-group-label">UI 크기 (Ctrl++ / Ctrl+-)</div>
          </div>

          <div class="ribbon-group border-r-0">
            <div class="flex items-center gap-0.5">
              <button onclick={() => { showNavPane = true; navPaneTab = 'bookmarks'; }} class="ribbon-btn"><span class="ribbon-icon">📑</span><span>북마크·목차</span></button>
              <button onclick={() => handleRotateSelected(270)} disabled={!activePage} class="ribbon-btn"><span class="ribbon-icon">↺</span><span>좌 90°</span></button>
              <button onclick={() => handleRotateSelected(90)} disabled={!activePage} class="ribbon-btn"><span class="ribbon-icon">↻</span><span>우 90°</span></button>
              <button onclick={() => (showNavPane = !showNavPane)} class="ribbon-btn"><span class="ribbon-icon">◧</span><span>탐색 창</span></button>
            </div>
            <div class="ribbon-group-label">목차 · 회전</div>
          </div>

        {:else if ribbonTab === 'page'}
          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => pickAndIngestFiles('merge_end')} class="ribbon-btn"><span class="ribbon-icon text-ez-red">＋</span><span>파일 삽입</span></button>
              <button onclick={() => handleDuplicateSelected()} disabled={!activePage} class="ribbon-btn"><span class="ribbon-icon">❐</span><span>복제</span></button>
              <button onclick={() => handleDeleteSelected()} disabled={!activePage} class="ribbon-btn"><span class="ribbon-icon text-rose-600">✕</span><span>삭제</span></button>
              <button onclick={() => openMovePagesModal()} disabled={!activeTab || activeTab.pages.length < 2 || effectiveSelectedNodeIds.length >= activeTab.pages.length} class="ribbon-btn" title="선택한 페이지를 원하는 위치로 이동"><span class="ribbon-icon text-sky-700 font-bold">↕</span><span>페이지 이동</span></button>
              <button onclick={() => activeTab && activeTab.pages.length > 1 && handleSplitAfter(selectedPageIdx)} disabled={!activeTab || activeTab.pages.length < 2 || selectedPageIdx >= activeTab.pages.length - 1} class="ribbon-btn"><span class="ribbon-icon">✂</span><span>뒤에서 분할</span></button>
            </div>
            <div class="ribbon-group-label">페이지 구성</div>
          </div>

          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => setActivePageRole('brief')} disabled={!activePage} class={`ribbon-btn ${activePage?.role === 'brief' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon text-sky-700 font-bold">서</span><span>서면 지정</span></button>
              <button onclick={() => setActivePageRole('evidence')} disabled={!activePage} class={`ribbon-btn ${activePage?.role === 'evidence' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon text-rose-600 font-bold">증</span><span>증거 지정</span></button>
              <button onclick={() => (showSettingsModal = true)} class={`ribbon-btn ${settings.corporateFooter.enabled ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon">🏢</span><span>법인 정보</span></button>
            </div>
            <div class="ribbon-group-label">서면 · 증거 · 법인</div>
          </div>

          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => handleRotateSelected(270)} disabled={!activePage} class="ribbon-btn" title="반시계 방향 90° 회전"><span class="ribbon-icon">↺</span><span>왼쪽 90°</span></button>
              <button onclick={() => handleRotateSelected(90)} disabled={!activePage} class="ribbon-btn" title={`시계 방향 90° 회전 (${settings.shortcuts.rotateCw})`}><span class="ribbon-icon">↻</span><span>오른쪽 90°</span></button>
              <button onclick={() => handleRotateSelected(180)} disabled={!activePage} class="ribbon-btn" title="180° 뒤집기"><span class="ribbon-icon">⇅</span><span>180°</span></button>
              <button onclick={() => handleRotateAll(90)} disabled={!activeTab || activeTab.pages.length === 0} class="ribbon-btn"><span class="ribbon-icon">⟳</span><span>전체 회전</span></button>
              <button onclick={handleReversePages} disabled={!activeTab || activeTab.pages.length < 2} class="ribbon-btn"><span class="ribbon-icon">⇄</span><span>역순 정렬</span></button>
            </div>
            <div class="ribbon-group-label">정렬 · 회전</div>
          </div>

          <div class="ribbon-group border-r-0">
            <div class="flex flex-col justify-center gap-1 py-0.5">
              <div class="flex items-center gap-1">
                <input type="text" bind:value={rangeExpr} placeholder="범위 예: 1-3, 5" class="w-32 h-6 px-1.5 border border-slate-300 rounded-sm focus:outline-none focus:border-ez-red" />
                <button onclick={handleRangeSplit} disabled={!activeTab || !rangeExpr.trim()} class="px-2 h-6 rounded-sm bg-ez-red hover:bg-ez-redHover text-white font-semibold disabled:opacity-40">분리·추출</button>
              </div>
              <label class="flex items-center gap-1.5 text-slate-600 cursor-pointer text-[11px]">
                <input type="checkbox" bind:checked={rangeKeepSource} class="accent-ez-red" /><span>원본에도 남기기</span>
              </label>
            </div>
            <div class="ribbon-group-label">범위 분할 · 추출</div>
          </div>

        {:else if ribbonTab === 'comment'}
          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => selectCursorTool('highlight')} class={`ribbon-btn ${cursorTool === 'highlight' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon">🖍</span><span>형광펜</span></button>
              <button onclick={() => selectCursorTool('rect_outline')} class={`ribbon-btn ${cursorTool === 'rect_outline' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon text-ez-red">▭</span><span>강조 테두리</span></button>
              <button onclick={() => selectCursorTool('text_insert')} class={`ribbon-btn ${cursorTool === 'text_insert' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon font-serif font-extrabold">T</span><span>텍스트 상자</span></button>
              <button onclick={() => selectCursorTool('sticky_note')} class={`ribbon-btn ${cursorTool === 'sticky_note' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon">📝</span><span>스티커 메모</span></button>
              <button onclick={() => selectCursorTool('evidence_stamp')} class={`ribbon-btn ${cursorTool === 'evidence_stamp' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon">🔖</span><span>증거번호</span></button>
              <button onclick={() => selectCursorTool('stamp')} class={`ribbon-btn ${cursorTool === 'stamp' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon text-rose-700">☑</span><span>원본대조필</span></button>
              <button onclick={activateStampTool} class={`ribbon-btn ${cursorTool === 'image_stamp' ? 'ribbon-btn-active' : ''}`}><span class="ribbon-icon text-ez-red">🔴</span><span>도장 날인</span></button>
              <button onclick={() => (showStampModal = true)} class="ribbon-btn"><span class="ribbon-icon text-rose-700">＋</span><span>도장 등록</span></button>
            </div>
            <div class="ribbon-group-label">주석 도구</div>
          </div>

          <div class="ribbon-group">
            <div class="flex flex-col justify-center gap-1.5 py-0.5">
              <div class="flex items-center gap-1.5">
                <span class="text-slate-600">형광펜 색:</span>
                {#each ['#FEF08A', '#BBF7D0', '#FBCFE8', '#BAE6FD'] as c}
                  <button onclick={() => { highlightColor = c; selectCursorTool('highlight'); }} class={`w-4 h-4 rounded-full border ${highlightColor === c ? 'ring-2 ring-ez-red border-white' : 'border-slate-300'}`} style={`background:${c};`} title={c}></button>
                {/each}
              </div>
              <div class="flex items-center gap-1.5">
                <span class="text-slate-600">테두리 색:</span>
                {#each ['#D9432B', '#2563EB', '#059669', '#111827'] as c}
                  <button onclick={() => { outlineColor = c; selectCursorTool('rect_outline'); }} class={`w-4 h-4 rounded-full border ${outlineColor === c ? 'ring-2 ring-ez-red border-white' : 'border-slate-300'}`} style={`background:${c};`} title={c}></button>
                {/each}
              </div>
            </div>
            <div class="ribbon-group-label">색상</div>
          </div>

          <div class="ribbon-group border-r-0">
            <div class="flex items-center gap-0.5">
              <button onclick={() => { showNavPane = true; navPaneTab = 'comments'; }} class="ribbon-btn"><span class="ribbon-icon">📋</span><span>주석 목록 ({totalLayersCount})</span></button>
              <button onclick={() => activeTab && activePage && api.clearPageLayers(activeTab.id, activePage.nodeId).then((s) => applySnapshot(s))} disabled={!activePage || activePage.layers.length === 0} class="ribbon-btn"><span class="ribbon-icon">🧹</span><span>페이지 비우기</span></button>
            </div>
            <div class="ribbon-group-label">관리</div>
          </div>

        {:else if ribbonTab === 'security'}
          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => selectCursorTool('area_erase')} class={`ribbon-btn ${cursorTool === 'area_erase' ? 'ribbon-btn-active' : ''}`} title="드래그한 영역을 흰색으로 영구 삭제 (한 페이지 / 전체 페이지 선택)">
                <svg class="ribbon-icon text-rose-600" fill="none" stroke="currentColor" stroke-width="1.8" viewBox="0 0 24 24">
                  <path stroke-linecap="round" stroke-linejoin="round" d="M16.24 3.56l4.2 4.2a2 2 0 010 2.83l-8.48 8.48a2 2 0 01-1.41.59H6.34a2 2 0 01-1.41-.59l-1.37-1.37a2 2 0 010-2.83l9.85-9.85a2 2 0 012.83 0z" />
                  <path stroke-linecap="round" d="M8.5 10.5l5 5M12 19.66h8.5" />
                </svg>
                <span>영역 삭제</span>
              </button>
              <button onclick={() => selectCursorTool('true_redaction')} class={`ribbon-btn ${cursorTool === 'true_redaction' ? 'ribbon-btn-active' : ''}`}>
                <svg class="ribbon-icon text-slate-900" viewBox="0 0 24 24" fill="currentColor"><rect x="3" y="4" width="18" height="16" rx="2"/><rect x="6" y="8" width="12" height="2" fill="#fff"/><rect x="6" y="12" width="8" height="2" fill="#fff"/></svg>
                <span>영구 가림</span>
              </button>
              <button onclick={() => selectCursorTool('visual_mosaic')} class={`ribbon-btn ${cursorTool === 'visual_mosaic' ? 'ribbon-btn-active' : ''}`}>
                <span class="ribbon-icon rounded-sm mosaic-fill border border-slate-400"></span>
                <span>모자이크</span>
              </button>
              <button onclick={() => selectCursorTool('rect_outline')} class={`ribbon-btn ${cursorTool === 'rect_outline' ? 'ribbon-btn-active' : ''}`}>
                <span class="ribbon-icon text-ez-red font-bold">▭</span>
                <span>테두리 강조</span>
              </button>
              <div class="flex flex-col justify-center px-2 text-slate-600">
                <span>모자이크: <strong>{mosaicBlockPx}px</strong></span>
                <input type="range" min="6" max="28" bind:value={mosaicBlockPx} class="w-24 accent-ez-red" />
              </div>
            </div>
            <div class="ribbon-group-label">영역 가림 · 모자이크</div>
          </div>

          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={handleScanPii} disabled={!activeTab || scanningPii} class="ribbon-btn">
                <span class="ribbon-icon">🔍</span><span>{scanningPii ? '탐색 중...' : '개인정보 탐색'}</span>
              </button>
              <button onclick={() => handleApplyPii(false)} disabled={piiMatches.length === 0} class="ribbon-btn">
                <span class="ribbon-icon">🛡</span><span>일괄 영구 가림</span>
              </button>
              <button onclick={() => handleApplyPii(true)} disabled={piiMatches.length === 0} class="ribbon-btn">
                <span class="ribbon-icon">▒</span><span>일괄 모자이크</span>
              </button>
              <button onclick={copyCurrentPageImageToClipboard} disabled={!activePage} class="ribbon-btn">
                <span class="ribbon-icon">📋</span><span>이미지 복사</span>
              </button>
            </div>
            <div class="ribbon-group-label">개인정보 자동 비식별</div>
          </div>

          <div class="ribbon-group border-r-0">
            <div class="flex flex-col justify-center gap-1 px-2 text-slate-700">
              <label class="flex items-center gap-1.5 cursor-pointer"><input type="checkbox" bind:checked={settings.stripMetadata} class="accent-ez-red" /><span>메타데이터 삭제</span></label>
              <label class="flex items-center gap-1.5 cursor-pointer"><input type="checkbox" bind:checked={settings.normalizeA4} class="accent-ez-red" /><span>영구삭제 A4 통일</span></label>
            </div>
            <div class="ribbon-group-label">문서 위생</div>
          </div>

        {:else}
          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={() => pickAndIngestFiles('merge_end', 'hwp')} class="ribbon-btn"><span class="ribbon-icon rounded bg-sky-100 text-sky-700 font-bold text-[10px]">HWP</span><span>한글 → PDF</span></button>
              <button onclick={() => pickAndIngestFiles('merge_end', 'docx')} class="ribbon-btn"><span class="ribbon-icon rounded bg-blue-100 text-blue-700 font-bold text-[10px]">DOC</span><span>Word → PDF</span></button>
              <button onclick={() => pickAndIngestFiles('merge_end', 'image')} class="ribbon-btn"><span class="ribbon-icon rounded bg-emerald-100 text-emerald-700 font-bold text-[10px]">IMG</span><span>이미지 → A4 ({(settings.imageMarginMm / 10).toFixed(1)}cm)</span></button>
            </div>
            <div class="ribbon-group-label">PDF로 변환 추가</div>
          </div>

          <div class="ribbon-group">
            <div class="flex items-center gap-0.5">
              <button onclick={handleExportPngs} disabled={!activeTab || activeTab.pages.length === 0} class="ribbon-btn"><span class="ribbon-icon">🖼</span><span>PNG 추출</span></button>
              <button onclick={handleExtractText} disabled={!activeTab || activeTab.pages.length === 0} class="ribbon-btn"><span class="ribbon-icon">📄</span><span>텍스트 추출</span></button>
            </div>
            <div class="ribbon-group-label">PDF 내보내기</div>
          </div>

          <div class="ribbon-group border-r-0">
            <div class="flex items-center gap-1 py-1">
              {#each [
                { id: 'original', label: '원본 화질' },
                { id: 'balanced', label: '균형 압축' },
                { id: 'compact', label: '초경량' },
              ] as pr}
                <button
                  onclick={() => (settings.compression = pr.id as CompressionPreset)}
                  class={`px-2.5 py-2 rounded border transition ${settings.compression === pr.id ? 'border-ez-softBorder bg-ez-soft text-ez-redDark font-bold' : 'border-slate-200 bg-white hover:bg-slate-50'}`}
                >{pr.label}</button>
              {/each}
            </div>
            <div class="ribbon-group-label">저장 압축 프리셋</div>
          </div>
        {/if}
      </div>
    {/if}
  </div>

  <!-- ==================== 3. MAIN SPLIT WORKSPACE (Left Nav Pane + Dark Charcoal Canvas) ==================== -->
  <div class="flex-1 flex min-h-0 overflow-hidden relative">
    {#if showNavPane}
      <aside
        class={`w-[252px] bg-white border-r flex flex-col shrink-0 min-h-0 transition-all relative ${
          dropActive && dropZoneHover === 'page_panel'
            ? 'border-2 border-dashed border-ez-red bg-cream z-50'
            : 'border-ez-line'
        }`}
      >
        <!-- Direct Page-Panel Drop Highlight Banner -->
        {#if dropActive && dropZoneHover === 'page_panel'}
          <div class="absolute inset-0 z-50 bg-cream/95 border-2 border-dashed border-ez-red flex flex-col items-center justify-center p-4 text-center pointer-events-none">
            <div class="text-2xl text-ez-red font-bold mb-1">＋</div>
            <div class="text-sm font-extrabold text-ez-redDark">여기에 놓으면 페이지 추가</div>
            <p class="text-[11px] text-slate-600 mt-1">
              이미지(A4 2.5cm) · HWP · HWPX · DOCX · PDF를 현재 문서에 바로 추가합니다
            </p>
          </div>
        {/if}

        <!-- Pane Header + [⚙ 옵션 ▾] -->
        <div class="px-2.5 pt-2 pb-1.5 border-b border-ez-line shrink-0 relative">
          <div class="flex items-center justify-between">
            <span class="font-bold text-ez-red">
              {navPaneTab === 'pages'
                ? '페이지'
                : navPaneTab === 'bookmarks'
                  ? '북마크 · 목차'
                  : navPaneTab === 'comments'
                    ? '주석 목록'
                    : navPaneTab === 'pii'
                      ? '개인정보 탐색'
                      : '본문 검색'}
            </span>
            {#if navPaneTab === 'pages'}
              <button
                onclick={() => (showPageOptionsMenu = !showPageOptionsMenu)}
                class="px-2 py-0.5 rounded border border-slate-300 bg-white hover:bg-slate-50 text-slate-700 flex items-center gap-1"
              >
                <span class="text-ez-red">⚙</span><span>옵션 ▾</span>
              </button>
            {/if}
          </div>

          {#if showPageOptionsMenu}
            <div class="absolute right-2 top-8 z-40 w-48 bg-white border border-ez-line shadow-lg rounded py-1">
              <button onclick={() => { showPageOptionsMenu = false; void pickAndIngestFiles('merge_end'); }} class="w-full px-3 py-1.5 text-left hover:bg-ez-soft">＋ 파일 삽입 (페이지 추가)</button>
              <button onclick={() => { showPageOptionsMenu = false; void handleAutoNumberEvidence(); }} class="w-full px-3 py-1.5 text-left hover:bg-ez-soft">🔖 증거번호 일괄 자동 채번</button>
              <button onclick={() => handleRotateAll(90)} class="w-full px-3 py-1.5 text-left hover:bg-ez-soft">↻ 전체 페이지 90° 회전</button>
              <button onclick={handleReversePages} class="w-full px-3 py-1.5 text-left hover:bg-ez-soft">⇅ 페이지 역순 정렬</button>
              <button onclick={() => { showPageOptionsMenu = false; viewMode = 'grid'; }} class="w-full px-3 py-1.5 text-left hover:bg-ez-soft">⊞ 전체 그리드로 보기</button>
            </div>
          {/if}
        </div>

        <!-- Pane Content -->
        <div
          bind:this={navPaneScrollEl}
          bind:clientHeight={navPaneHeightPx}
          onscroll={(e) => (navPaneScrollTop = e.currentTarget.scrollTop)}
          class="flex-1 overflow-y-auto thin-scroll p-2.5 bg-[#FCFCFD]"
        >
          {#if navPaneTab === 'pages'}
            {#if activeTab && activeTab.pages.length > 0}
              {#if effectiveSelectedNodeIds.length > 1}
                <div class="sticky top-0 z-20 mb-2 px-2 py-1.5 rounded bg-ez-soft border border-ez-softBorder flex items-center justify-between gap-1 text-[11px] shadow-sm">
                  <span class="font-bold text-ez-redDark truncate">{effectiveSelectedNodeIds.length}p 선택됨</span>
                  <div class="flex items-center gap-1 shrink-0">
                    <button
                      type="button"
                      onclick={() => openMovePagesModal()}
                      disabled={effectiveSelectedNodeIds.length >= activeTab.pages.length}
                      class="px-1.5 py-0.5 rounded bg-white border border-slate-300 hover:bg-slate-100 text-slate-700 font-semibold disabled:opacity-40"
                      title="선택한 페이지 이동"
                    >
                      ↕ 이동
                    </button>
                    <button
                      type="button"
                      onclick={() => void handleDeleteSelected()}
                      class="px-1.5 py-0.5 rounded bg-rose-600 hover:bg-rose-700 text-white font-semibold"
                      title="선택한 페이지 삭제 (Delete)"
                    >
                      삭제
                    </button>
                    <button
                      type="button"
                      onclick={() => {
                        selectedPageNodeIds = activePage ? [activePage.nodeId] : [];
                        selectionAnchorIdx = selectedPageIdx;
                      }}
                      class="px-1 py-0.5 rounded hover:bg-white/80 text-slate-500"
                      title="다중 선택 해제"
                    >
                      ×
                    </button>
                  </div>
                </div>
              {/if}
              <div class="flex flex-col items-center gap-1.5">
                <div
                  bind:this={thumbListEl}
                  class="relative w-full shrink-0"
                  style={`height: ${thumbTops[thumbTops.length - 1] - THUMB_BELOW_PX}px;`}
                >
                  {#each thumbRows as { page, idx } (page.nodeId)}
                    {@const evLayers = pageEvidenceLayers(page)}
                    {@const isSelected = effectiveSelectedNodeIds.includes(page.nodeId)}
                    {@const isCurrentView = idx === selectedPageIdx}
                    {@const thW = page.rotation % 180 === 90 ? page.heightPt : page.widthPt}
                    {@const thH = page.rotation % 180 === 90 ? page.widthPt : page.heightPt}
                    <div
                      class="absolute inset-x-0 flex flex-col items-center gap-1.5"
                      style={`top: ${thumbTops[idx]}px;`}
                    >
                      <div
                        data-thumb-index={idx}
                        onmousedown={(e) => onThumbMouseDown(e, page)}
                        onclick={(e) => handleThumbnailClick(e, page, idx, viewMode === 'grid', true)}
                        oncontextmenu={(e) => handleThumbnailContextMenu(e, page, idx, true)}
                        role="button"
                        tabindex="0"
                        onkeydown={(e) => e.key === 'Enter' && jumpToPage(idx + 1)}
                        title="클릭: 이동 · 끌기: 순서 변경 · Ctrl+클릭: 개별 다중 선택 · Shift+클릭: 연속 선택 · 우클릭: 이동/삭제 메뉴"
                        class={`group w-full flex flex-col items-center py-1.5 px-2 rounded cursor-grab active:cursor-grabbing select-none transition ${
                          isSelected && effectiveSelectedNodeIds.length > 1
                            ? 'bg-ez-soft/85 ring-1 ring-ez-softBorder'
                            : ''
                        } ${pageDrag?.nodeIds.has(page.nodeId) ? 'opacity-40' : ''}`}
                      >
                        <div class="relative">
                          <div
                            class={`relative w-[128px] bg-white overflow-hidden transition shadow-sm ${
                              isSelected
                                ? 'border-2 border-ez-red shadow-md'
                                : isCurrentView
                                  ? 'border-2 border-slate-500 shadow-sm'
                                  : 'border border-slate-300 group-hover:border-slate-400'
                            }`}
                            style={`aspect-ratio: ${thW} / ${thH};`}
                          >
                            {#if snapshot.capabilities.pdfiumAvailable && isTauri() && thumbnailsReady && !isHiddenInTray}
                              <img
                                use:thumbPictures.show={pageRenderUrl(activeTab.id, page.nodeId, 200, page.rotation, pageMosaicKey(page))}
                                alt={`${idx + 1}페이지`}
                                class="w-full h-full block bg-white"
                                decoding="async"
                                fetchpriority="low"
                              />
                              {#each page.layers as tl (tl.id)}
                                {#if tl.kind === 'true_redaction'}
                                  <div
                                    class="absolute pointer-events-none"
                                    style={`left:${tl.x_pct * 100}%; top:${tl.y_pct * 100}%; width:${tl.w_pct * 100}%; height:${tl.h_pct * 100}%; background:${tl.fill_hex};`}
                                  ></div>
                                {/if}
                              {/each}
                            {:else}
                              <div class="w-full h-full flex items-center justify-center text-slate-400">{idx + 1}</div>
                            {/if}
                          </div>

                          <span class="absolute top-1 left-1 px-1 rounded bg-black/65 text-white text-[9px] font-bold">{formatShortName(page.sourceFormat)}</span>
                          {#if isSelected && effectiveSelectedNodeIds.length > 1}
                            <span class="absolute top-1 right-1 w-4 h-4 rounded-full bg-ez-red text-white text-[10px] font-black flex items-center justify-center shadow group-hover:hidden">✓</span>
                          {/if}
                          {#if page.role === 'brief' && evLayers.length === 0}
                            <span class="absolute bottom-1 left-1 px-1.5 rounded bg-sky-700/90 text-white text-[9px] font-bold">서면</span>
                          {:else if evLayers.length > 0}
                            <div class="absolute bottom-1 left-1 flex flex-wrap gap-0.5 max-w-[120px]">
                              {#if page.role === 'brief'}
                                <span class="px-1 rounded bg-sky-700/90 text-white text-[9px] font-bold">서면</span>
                              {/if}
                              {#each evLayers as evLayer (evLayer.id)}
                                <button
                                  type="button"
                                  onmousedown={(e) => e.stopPropagation()}
                                  onclick={(e) => {
                                    e.stopPropagation();
                                    markLeftPaneInteraction();
                                    jumpToPage(idx + 1);
                                    openEvidenceMiniPopup(page.nodeId, idx, evLayer, e.currentTarget as HTMLElement, true);
                                  }}
                                  class={`px-1.5 py-0.5 rounded bg-rose-700/95 hover:bg-ez-red text-white text-[9px] font-bold leading-tight shadow-sm cursor-pointer hover:ring-2 hover:ring-amber-300/90 transition ${
                                    evidenceMiniEditor?.layerId === evLayer.id ? 'ring-2 ring-amber-300' : ''
                                  }`}
                                  title={`${evidenceShortText(evLayer.prefix, evLayer.number, evLayer.sub_number)} — 클릭하여 구분(노/사/증)·번호 수정`}
                                >
                                  {evidenceShortText(evLayer.prefix, evLayer.number, evLayer.sub_number)}
                                </button>
                              {/each}
                            </div>
                          {/if}

                          <div class="absolute top-1 right-1 hidden group-hover:flex gap-0.5">
                            <button onclick={(e) => { e.stopPropagation(); void handleRotate(page.nodeId, 90); }} class="w-5 h-5 rounded bg-white/95 border border-slate-300 text-[10px] hover:bg-ez-soft" title="90° 회전">↻</button>
                            <button onclick={(e) => { e.stopPropagation(); void handleDelete(page.nodeId); }} class="w-5 h-5 rounded bg-white/95 border border-slate-300 text-[10px] hover:bg-rose-100 hover:text-rose-700" title="삭제">✕</button>
                          </div>
                        </div>

                        <div class="mt-1 flex items-center gap-1.5">
                          <span class={`px-2 py-0.5 rounded-sm text-[11px] font-bold tabular-nums leading-none ${isSelected ? 'bg-ez-red text-white' : 'text-slate-600'}`}>{idx + 1}</span>
                          {#if page.layers.length > 0}
                            <span class="text-[10px] text-ez-red font-semibold">· 편집 {page.layers.length}</span>
                          {/if}
                        </div>
                      </div>

                      {#if idx < activeTab.pages.length - 1}
                        <button onclick={() => handleSplitAfter(idx)} class="text-[10px] px-2 py-0.5 rounded-full text-slate-400 hover:text-ez-red hover:bg-ez-soft transition">✂ 여기서 분할</button>
                      {/if}
                    </div>
                  {/each}
                  {#if pageDropPlace && !pageDrag?.inGrid}
                    <div class="absolute inset-x-1 h-1 -translate-y-1/2 rounded-full bg-ez-red pointer-events-none" style={`top: ${pageDropPlace.top}px;`}></div>
                  {/if}
                </div>

                <button
                  onclick={() => pickAndIngestFiles('merge_end')}
                  class="mt-2 w-full py-2.5 px-2 rounded border border-dashed border-slate-300 hover:border-ez-red hover:bg-cream text-slate-500 hover:text-ez-red font-semibold transition text-center"
                >
                  ＋ 이미지·HWP·DOCX 끌어놓기 / Ctrl+V 추가
                </button>
              </div>
            {:else}
              <div class="text-slate-400 text-center py-10 leading-relaxed">
                열린 페이지가 없습니다.<br />이미지·HWP·DOCX·PDF를<br />이 영역에 끌어놓거나 <kbd class="px-1 bg-slate-100 border rounded">Ctrl+V</kbd> 하세요.
              </div>
            {/if}

          {:else if navPaneTab === 'bookmarks'}
            {#if bookmarks.length > 0}
              <div class="space-y-1">
                {#each bookmarks as bm}
                  <button
                    onclick={() => jumpToPage(bm.pageNumber)}
                    class={`w-full text-left py-1.5 pr-2 rounded transition flex items-center justify-between gap-2 ${
                      selectedPageIdx + 1 === bm.pageNumber
                        ? 'bg-ez-soft text-ez-redDark font-bold'
                        : 'hover:bg-slate-100 text-slate-700'
                    }`}
                    style={`padding-left: ${8 + Math.min(bm.level, 5) * 12}px;`}
                    title={`${bm.title} (${bm.pageNumber}페이지)`}
                  >
                    <span class="truncate flex items-center gap-1.5">
                      <span class="text-[10px] opacity-70">{bm.isDocumentHeader ? '📄' : '▸'}</span>
                      <span class="truncate">{bm.title}</span>
                    </span>
                    <span class="text-[10px] text-slate-400 tabular-nums shrink-0">{bm.pageNumber}p</span>
                  </button>
                {/each}
              </div>
            {:else}
              <div class="text-slate-400 text-center py-10 leading-relaxed">
                문서를 열면 PDF 북마크와<br />문서 목차가 여기에 표시됩니다.
              </div>
            {/if}

          {:else if navPaneTab === 'comments'}
            {#if activeTab && totalLayersCount > 0}
              <div class="space-y-1.5">
                {#each activeTab.pages as page, pIdx (page.nodeId)}
                  {#each page.layers as layer (layer.id)}
                    <div
                      onclick={() => jumpToPage(pIdx + 1)}
                      role="button"
                      tabindex="0"
                      onkeydown={(e) => e.key === 'Enter' && jumpToPage(pIdx + 1)}
                      class="p-2 rounded border border-slate-200 bg-white hover:border-ez-softBorder cursor-pointer flex items-center justify-between gap-2"
                    >
                      <div class="min-w-0">
                        <div class="font-semibold text-slate-800 truncate">{layerLabel(layer)}</div>
                        <div class="text-[11px] text-slate-400">{pIdx + 1}페이지 · {page.sourceName}</div>
                      </div>
                      <button onclick={(e) => { e.stopPropagation(); void removeLayer(page.nodeId, layer.id); }} class="text-[11px] text-rose-600 hover:underline shrink-0">삭제</button>
                    </div>
                  {/each}
                {/each}
              </div>
            {:else}
              <div class="text-slate-400 text-center py-10 leading-relaxed">추가된 증거번호·주석·가리기가<br />여기에 표시됩니다.</div>
            {/if}

          {:else if navPaneTab === 'pii'}
            <div class="space-y-2">
              <button onclick={handleScanPii} disabled={!activeTab || scanningPii} class="w-full py-2 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold disabled:opacity-40">
                {scanningPii ? '로컬 탐색 중...' : '🔍 개인정보 자동 탐색'}
              </button>

              {#if piiKindsPresent.length > 0}
                <div class="flex flex-wrap gap-1 pt-1">
                  {#each piiKindsPresent as grp}
                    <button
                      onclick={() => togglePiiKindAll(grp.kind)}
                      class={`px-2 py-0.5 rounded-full text-[11px] border font-semibold transition ${grp.enabled === grp.total ? 'bg-ez-soft border-ez-softBorder text-ez-redDark' : 'bg-white border-slate-300 text-slate-500'}`}
                    >{grp.label} {grp.enabled}/{grp.total}</button>
                  {/each}
                </div>

                <div class="space-y-1.5">
                  {#each piiMatches as m (m.id)}
                    <div class="p-2 rounded border border-slate-200 bg-white space-y-1">
                      <label class="flex items-start gap-2 cursor-pointer">
                        <input type="checkbox" bind:checked={m.enabled} class="mt-0.5 accent-ez-red" />
                        <div class="min-w-0 flex-1">
                          <div class="font-bold text-slate-800 truncate">{m.kindLabel} · {m.value}</div>
                          <div class="text-[11px] text-slate-500">{m.pageNumber}p → {m.maskPreview}</div>
                        </div>
                      </label>
                      <div class="flex justify-end gap-2 text-[10px]">
                        <button onclick={() => jumpToPage(m.pageNumber)} class="text-sky-700 hover:underline">이동</button>
                        <button onclick={() => toggleSamePiiValue(m.value)} class="text-ez-red hover:underline">같은 값 일괄 토글</button>
                      </div>
                    </div>
                  {/each}
                </div>

                <div class="grid grid-cols-2 gap-1.5 pt-1">
                  <button onclick={() => handleApplyPii(false)} class="py-1.5 rounded bg-slate-900 text-white font-bold">■ 영구 가림</button>
                  <button onclick={() => handleApplyPii(true)} class="py-1.5 rounded border border-slate-300 bg-white font-bold text-slate-700 hover:bg-slate-50">▒ 모자이크</button>
                </div>
              {:else}
                <p class="text-[11px] text-slate-400 text-center py-6 leading-relaxed">
                  성명·주민번호·연락처·계좌·이메일을<br />로컬에서 탐색하고 동일 인물은<br />일관 기호(홍AA)로 치환합니다.
                </p>
              {/if}
            </div>

          {:else}
            <div class="space-y-2">
              <div class="flex gap-1">
                <input bind:this={leftSearchInputEl} type="text" bind:value={searchQuery} onkeydown={(e) => e.key === 'Enter' && runSearch('first')} placeholder="검색어 입력..." class="flex-1 min-w-0 px-2 py-1 border border-slate-300 rounded-sm focus:outline-none focus:border-ez-red" />
                <button onclick={() => runSearch('first')} class="px-2.5 py-1 rounded-sm bg-ez-red text-white font-semibold">찾기</button>
              </div>
              {#if searchHits.length > 0}
                <div class="space-y-1.5">
                  {#each searchHits as hit, i}
                    <button
                      onclick={() => { searchHitCursor = i; jumpToPage(hit.pageNumber); }}
                      class={`w-full text-left p-2 rounded border transition ${searchHitCursor === i ? 'border-ez-red bg-cream' : 'border-slate-200 bg-white hover:border-slate-300'}`}
                    >
                      <div class="flex items-center justify-between font-bold text-slate-800">
                        <span class="text-ez-red">{hit.pageNumber}페이지</span>
                        <span class="text-[10px] text-slate-500">{hit.matchCount}건</span>
                      </div>
                      <div class="text-[11px] text-slate-600 mt-0.5 line-clamp-2">{hit.snippet}</div>
                    </button>
                  {/each}
                </div>
              {:else}
                <p class="text-[11px] text-slate-400 text-center py-6">검색어를 입력하고 Enter를 누르세요.</p>
              {/if}
            </div>
          {/if}
        </div>

        <!-- Bottom Left Navigation Sub-Tabs: 페이지 | 북마크 | 주석 | 개인정보 | 검색 -->
        <div class="min-h-[28px] bg-[#F0F1F4] border-t border-ez-line flex items-stretch ui-text-sm shrink-0">
          {#each [
            { id: 'pages', label: '페이지' },
            { id: 'bookmarks', label: '북마크' },
            { id: 'comments', label: '주석' },
            { id: 'pii', label: '개인정보' },
            { id: 'search', label: '검색' },
          ] as st}
            <button
              onclick={() => (navPaneTab = st.id as NavPaneTab)}
              class={`flex-1 border-r border-ez-line last:border-r-0 transition px-0.5 truncate ${
                navPaneTab === st.id
                  ? 'bg-white text-ez-red font-bold border-t-2 border-t-ez-red -mt-px'
                  : 'text-slate-600 hover:bg-slate-200/60'
              }`}
            >
              {st.label}
            </button>
          {/each}
        </div>
      </aside>
    {/if}

    <!-- Main Expansive Dark Charcoal Document Canvas (#2B2D30) -->
    <main class="flex-1 bg-ez-canvas relative flex flex-col min-w-0 overflow-hidden">
      {#if cursorTool !== 'hand' && activePage}
        <div class="min-h-[30px] px-4 py-1 bg-[#202225] border-b border-white/10 text-[11px] text-slate-200 flex items-center justify-between gap-3 shrink-0 flex-wrap">
          {#if cursorTool === 'image_stamp'}
            <div class="flex items-center gap-2.5 flex-wrap">
              <span class="font-bold text-amber-300">🔴 도장 날인:</span>
              {#if registeredStamps.length > 0}
                <select
                  value={selectedStamp?.id ?? ''}
                  onchange={(e) => {
                    const id = (e.currentTarget as HTMLSelectElement).value;
                    selectedStampId = id;
                    const found = registeredStamps.find((s) => s.id === id);
                    if (found) stampSizeMm = found.defaultSizeMm;
                  }}
                  class="h-6 px-2 rounded bg-[#2F3237] border border-white/20 text-white text-[11px] font-semibold"
                >
                  {#each registeredStamps as st (st.id)}
                    <option value={st.id}>{st.name}</option>
                  {/each}
                </select>
                <div class="flex items-center gap-1.5">
                  <span class="text-slate-300">크기</span>
                  <input type="range" min="10" max="65" step="1" bind:value={stampSizeMm} class="w-24 accent-ez-red" />
                  <span class="font-mono font-bold text-amber-300 w-9">{Math.round(stampSizeMm)}mm</span>
                </div>
                <span class="text-slate-400 hidden lg:inline">페이지 원하는 위치를 클릭해 날인하세요</span>
              {/if}
              <button
                onclick={() => (showStampModal = true)}
                class="px-2 py-0.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold"
              >
                도장 등록·관리
              </button>
            </div>
          {:else if cursorTool === 'stamp'}
            <div class="flex items-center gap-2.5 flex-wrap">
              <span class="font-bold text-amber-300">☑ 원본대조필:</span>
              <input
                type="text"
                bind:value={freeStampText}
                placeholder="원본대조필"
                class="w-28 h-6 px-2 rounded bg-[#2F3237] border border-white/20 text-white text-[11px] font-bold focus:outline-none focus:border-ez-red"
              />
              <div class="flex items-center gap-0.5 bg-[#2F3237] rounded p-0.5 border border-white/15">
                <button
                  onclick={() => (textStampVertical = false)}
                  class={`px-2 py-0.5 rounded text-[10.5px] font-bold transition ${!textStampVertical ? 'bg-ez-red text-white' : 'text-slate-300 hover:text-white'}`}
                >
                  가로
                </button>
                <button
                  onclick={() => (textStampVertical = true)}
                  class={`px-2 py-0.5 rounded text-[10.5px] font-bold transition ${textStampVertical ? 'bg-ez-red text-white' : 'text-slate-300 hover:text-white'}`}
                >
                  세로
                </button>
              </div>
              <div class="flex items-center gap-1.5">
                <span class="text-slate-300">크기</span>
                <input type="range" min="22" max="56" step="1" bind:value={textStampSizeMm} class="w-20 accent-ez-red" />
                <span class="font-mono font-bold text-amber-300 w-9">{Math.round(textStampSizeMm)}mm</span>
              </div>
              <div class="flex items-center gap-1">
                {#each ['#C81E1E', '#1D4ED8', '#111827'] as c}
                  <button
                    onclick={() => (textStampColor = c)}
                    class={`w-4 h-4 rounded-full border ${textStampColor === c ? 'ring-2 ring-amber-300 border-white' : 'border-white/30'}`}
                    style={`background:${c};`}
                    title={c}
                  ></button>
                {/each}
              </div>
              <button
                onclick={() => void stampCertifiedCopyBottomRight(false)}
                class="px-2 py-0.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold"
                title="현재 페이지 우측 하단에 원본대조필 마킹 적용"
              >
                우하단 찍기
              </button>
              <button
                onclick={() => void stampCertifiedCopyBottomRight(true)}
                class="px-2 py-0.5 rounded bg-sky-600 hover:bg-sky-700 text-white font-bold"
                title="현재 문서의 모든 페이지 우측 하단에 원본대조필 일괄 적용"
              >
                전체 페이지 일괄
              </button>
              <span class="text-slate-400 hidden xl:inline">또는 페이지 원하는 위치를 클릭하세요</span>
            </div>
          {:else if cursorTool === 'select_area'}
            <div class="flex items-center gap-2.5 flex-wrap">
              <span class="font-bold text-sky-300">⬚ 선택 도구:</span>
              <span class="text-slate-200">
                {#if areaSelection && areaSelection.tabId === activeTab?.id}
                  선택된 영역을 <kbd class="px-1 py-0.5 rounded bg-white/15 font-mono text-[10px]">Ctrl+C</kbd>로 복사하세요 (모자이크·편집 반영)
                {:else}
                  페이지에서 복사할 컨텐츠 영역을 드래그해 선택하세요
                {/if}
              </span>
              {#if areaSelection && areaSelection.tabId === activeTab?.id}
                <button
                  onclick={() => void copyAreaSelectionToClipboard()}
                  disabled={copyingClipboard}
                  class="px-2 py-0.5 rounded bg-sky-500 hover:bg-sky-400 text-white font-bold disabled:opacity-50"
                >
                  📋 선택 영역 복사 (Ctrl+C)
                </button>
                <button
                  onclick={() => (areaSelection = null)}
                  class="px-2 py-0.5 rounded bg-white/10 hover:bg-white/20 text-slate-200"
                >
                  선택 해제
                </button>
              {/if}
            </div>
          {:else if cursorTool === 'visual_mosaic'}
            <div class="flex items-center gap-2.5 flex-wrap">
              <span class="font-bold text-amber-300">▒ 모자이크:</span>
              <div class="flex items-center gap-1.5">
                <span class="text-slate-300">블록 크기</span>
                <input type="range" min="6" max="28" step="1" bind:value={mosaicBlockPx} class="w-24 accent-ez-red" />
                <span class="font-mono font-bold text-amber-300 w-9">{mosaicBlockPx}px</span>
              </div>
              <span class="text-slate-300">드래그 영역에 실제 모자이크를 적용합니다 (Ctrl+C · 영역 복사 자동 반영)</span>
              <button
                onclick={() => selectCursorTool('select_area')}
                class="px-2 py-0.5 rounded bg-sky-600 hover:bg-sky-500 text-white font-bold"
                title="선택 도구로 전환해 모자이크된 영역 복사"
              >
                ⬚ 영역 선택 복사
              </button>
            </div>
          {:else}
            <span>
              활성 도구:
              <strong class="text-amber-300">
                {cursorTool === 'evidence_stamp'
                  ? `증거번호 "${evidenceShortText(settings.evidencePrefix, evNumber, evSubNumber)}" — 페이지 클릭 시 우측 중앙(${(settings.evidenceRightMarginMm / 10).toFixed(1)}cm)에 찍힌 뒤 손 도구로 전환됩니다`
                  : cursorTool === 'highlight'
                    ? '형광펜 (페이지 위를 드래그하세요)'
                    : cursorTool === 'rect_outline'
                      ? '강조 테두리 (페이지 위를 드래그하세요)'
                      : cursorTool === 'area_erase'
                        ? '영역 삭제 (지울 영역을 드래그하면 현재 페이지 / 전체 페이지 동일 영역 삭제를 선택합니다)'
                        : cursorTool === 'true_redaction'
                          ? '영구 가림 (드래그 영역을 저장 시 복원 불가하게 삭제)'
                          : cursorTool === 'sticky_note'
                            ? '스티커 메모 (원하는 위치를 클릭하세요)'
                            : '텍스트 입력 (원하는 위치를 1회 클릭하면 입력 후 손 도구로 전환되며, 손 도구에서 클릭해 언제든 수정 가능)'}
              </strong>
            </span>
          {/if}
          <button onclick={() => selectCursorTool('hand')} class="px-2 py-0.5 rounded bg-white/10 hover:bg-white/20 text-white shrink-0">손 도구 (ESC)</button>
        </div>
      {/if}

      <!-- Quick Image Viewer Left/Right Floating Arrows positioned safely inside main canvas -->
      {#if activeTab?.siblingImageNav && activeTab.siblingImageNav.totalCount > 1 && activeTab.pages.length === 1}
        <button
          onclick={() => handleNavigateSiblingImage(-1)}
          class="absolute left-3 top-1/2 -translate-y-1/2 z-20 w-9 h-14 rounded-lg bg-black/45 hover:bg-ez-red text-white text-lg font-bold flex items-center justify-center transition shadow-lg"
          title="같은 폴더 이전 그림 (←)"
        >
          ‹
        </button>
        <button
          onclick={() => handleNavigateSiblingImage(1)}
          class="absolute right-3 top-1/2 -translate-y-1/2 z-20 w-9 h-14 rounded-lg bg-black/45 hover:bg-ez-red text-white text-lg font-bold flex items-center justify-center transition shadow-lg"
          title="같은 폴더 다음 그림 (→)"
        >
          ›
        </button>
      {/if}

      <!-- Scrollable Viewport -->
      <div
        bind:this={viewportEl}
        bind:clientHeight={viewportHeightPx}
        onscroll={onViewportScroll}
        class="flex-1 overflow-auto thin-scroll p-6 flex flex-col gap-5 relative"
      >

        {#if activeTab && activeTab.pages.length === 0}
          <!-- A click on the page itself does nothing: files are asked for with the button only -->
          <div class="m-auto h-full min-h-[360px] aspect-[210/297] shrink-0 bg-white a4-shadow p-6 flex flex-col items-center justify-center gap-5 text-center text-slate-500">
            <div class="text-sm leading-relaxed">
              <div class="text-base font-bold text-slate-800 mb-1.5">빈 페이지</div>
              복사한 문서나 이미지를<br />
              <kbd class="px-1.5 py-0.5 bg-slate-100 border border-slate-300 rounded text-slate-700">Ctrl+V</kbd> 로 바로 붙여넣으세요
            </div>
            <button
              onclick={() => pickAndIngestFiles('new_tab')}
              class="px-4 py-2 rounded bg-ez-red hover:bg-ez-redHover text-white text-xs font-bold shadow-sm transition"
              title={`파일 열기 (${settings.shortcuts.openFile})`}
            >📂 파일 열기</button>
            <div class="text-[11px] leading-relaxed text-slate-400">
              PDF · HWP · HWPX · DOCX · 이미지<br />파일을 끌어다 놓아도 됩니다
            </div>
          </div>

        {:else if !activeTab}
          <button
            onclick={() => pickAndIngestFiles('merge_end')}
            class="m-auto w-full max-w-xl rounded-xl border-2 border-dashed border-slate-500 hover:border-ez-red bg-white/[0.04] hover:bg-white/[0.08] p-12 text-center text-slate-200 transition flex flex-col items-center gap-3"
          >
            <div class="w-14 h-14 rounded-xl bg-ez-red/20 text-ez-red flex items-center justify-center text-2xl font-bold">＋</div>
            <div class="text-lg font-bold text-white">파일을 끌어놓거나 클릭해 바로 열어보세요</div>
            <p class="text-xs text-slate-300 leading-relaxed max-w-md">
              <strong>PDF · 그림파일 · HWP · HWPX · DOCX</strong> 즉시 변환·병합·퀵 뷰어<br />
              그림파일은 <strong>A4 상하좌우 {(settings.imageMarginMm / 10).toFixed(1)}cm</strong> 비율 맞춤 및 폴더 내 <strong>← / → 키</strong>로 넘겨볼 수 있습니다.
            </p>
            <div class="text-[11px] text-slate-400">
              <kbd class="px-1.5 py-0.5 bg-white/10 rounded">Ctrl+V</kbd> 파일·이미지 붙여넣기 · <kbd class="px-1.5 py-0.5 bg-white/10 rounded">{settings.shortcuts.openSettings}</kbd> 설정 · <kbd class="px-1.5 py-0.5 bg-white/10 rounded">{settings.shortcuts.closeTab}</kbd> 트레이 최소화 · <kbd class="px-1.5 py-0.5 bg-white/10 rounded">{settings.shortcuts.quitApp} (3초)</kbd> 완전 종료
            </div>
          </button>

        {:else if viewMode === 'grid'}
          <div class="mx-auto w-full max-w-5xl flex flex-col gap-3">
            <div class="flex items-center justify-between gap-2 px-3 py-1.5 rounded bg-white/10 text-xs text-slate-200">
              <span>
                {#if effectiveSelectedNodeIds.length > 1}
                  <strong class="text-amber-300">{formatSelectedPagesLabel(selectedPageIndices)}</strong> 선택됨 · 끌어서 함께 이동 · 우클릭하여 이동·삭제
                {:else}
                  끌기: 순서 변경 · Ctrl+클릭: 여러 페이지 선택 · Shift+클릭: 연속 선택 · 우클릭: 이동/삭제 · 더블클릭: 페이지 열기
                {/if}
              </span>
              {#if effectiveSelectedNodeIds.length > 0}
                <div class="flex items-center gap-1.5 shrink-0">
                  <button
                    type="button"
                    onclick={() => openMovePagesModal()}
                    disabled={activeTab.pages.length < 2 || effectiveSelectedNodeIds.length >= activeTab.pages.length}
                    class="px-2 py-0.5 rounded bg-white/15 hover:bg-white/25 text-white font-semibold disabled:opacity-35"
                  >
                    ↕ 페이지 이동
                  </button>
                  <button
                    type="button"
                    onclick={() => void handleDeleteSelected()}
                    class="px-2 py-0.5 rounded bg-rose-600 hover:bg-rose-700 text-white font-semibold"
                  >
                    🗑 삭제 ({effectiveSelectedNodeIds.length}p)
                  </button>
                </div>
              {/if}
            </div>
            <div
              bind:this={gridEl}
              bind:clientWidth={gridWidthPx}
              class="relative"
              style={`height: ${stackTops[stackTops.length - 1] - STACK_GAP_PX}px;`}
            >
              {#each stackRows as row (row.pages[0].page.nodeId)}
                <div
                  class="absolute inset-x-0 grid grid-cols-3 lg:grid-cols-4 gap-5"
                  style={`top: ${row.top}px;`}
                >
                  {#each row.pages as { page: p, idx } (p.nodeId)}
                    {@const isSelected = effectiveSelectedNodeIds.includes(p.nodeId)}
                    <div
                      onmousedown={(e) => onThumbMouseDown(e, p, true)}
                      onclick={(e) => handleThumbnailClick(e, p, idx, true)}
                      ondblclick={() => jumpToPage(idx + 1)}
                      oncontextmenu={(e) => handleThumbnailContextMenu(e, p, idx)}
                      role="button"
                      tabindex="0"
                      onkeydown={(e) => { if (e.key === 'Enter') jumpToPage(idx + 1); }}
                      class={`flex flex-col items-center cursor-pointer group select-none ${pageDrag?.nodeIds.has(p.nodeId) ? 'opacity-40' : ''}`}
                    >
                      <div class={`relative w-full bg-white aspect-[1/1.414] overflow-hidden shadow-lg transition ${isSelected ? 'ring-2 ring-ez-red' : 'hover:ring-2 hover:ring-white/40'}`}>
                        {#if snapshot.capabilities.pdfiumAvailable && isTauri() && !isHiddenInTray}
                          <img use:thumbPictures.show={pageRenderUrl(activeTab.id, p.nodeId, 320, p.rotation, pageMosaicKey(p))} alt={`${idx + 1}페이지`} class="w-full h-full object-contain" />
                        {:else}
                          <div class="w-full h-full flex items-center justify-center text-xs text-slate-400">Page {idx + 1}</div>
                        {/if}
                        {#if isSelected && effectiveSelectedNodeIds.length > 1}
                          <span class="absolute top-1.5 right-1.5 w-5 h-5 rounded-full bg-ez-red text-white text-xs font-black flex items-center justify-center shadow">✓</span>
                        {/if}
                      </div>
                      <div class="mt-2 flex items-center gap-1.5 text-xs text-slate-200">
                        <span class={`px-2 py-0.5 rounded-sm font-bold ${isSelected ? 'bg-ez-red text-white' : 'bg-white/10'}`}>{idx + 1}</span>
                        <span class="truncate max-w-[140px] opacity-80">{p.sourceName}</span>
                      </div>
                    </div>
                  {/each}
                </div>
              {/each}
              {#if pageDropPlace && pageDrag?.inGrid}
                <div
                  class="absolute w-1 -translate-x-1/2 rounded-full bg-ez-red pointer-events-none"
                  style={`left: ${pageDropPlace.left}px; top: ${pageDropPlace.top}px; height: ${stackPageWidthPx * 1.414}px;`}
                ></div>
              {/if}
            </div>
          </div>

        {:else if settings.continuousScroll}
          <div
            class="relative m-auto shrink-0"
            style={`width: ${stackPageWidthPx * stackCols + (stackCols - 1) * (stackCols === 3 ? 12 : 16)}px; height: ${stackTops[stackTops.length - 1] - STACK_GAP_PX}px;`}
          >
            {#each stackRows as row (row.pages[0].page.nodeId)}
              <div
                class={`absolute inset-x-0 flex items-start justify-center ${stackCols === 3 ? 'gap-3' : 'gap-4'}`}
                style={`top: ${row.top}px;`}
              >
                {#each row.pages as item (item.page.nodeId)}
                  {@render pageSurface(item.page, item.idx, stackPageWidthPx)}
                {/each}
              </div>
            {/each}
          </div>

        {:else if viewMode === 'two_page'}
          <div class="m-auto flex items-start justify-center gap-4 shrink-0">
            {#each currentSpreadPages as item (item.page.nodeId)}
              {@render pageSurface(item.page, item.idx, stackPageWidthPx)}
            {/each}
          </div>

        {:else if viewMode === 'three_page'}
          <div class="m-auto flex items-start justify-center gap-3 shrink-0">
            {#each currentSpreadPages as item (item.page.nodeId)}
              {@render pageSurface(item.page, item.idx, stackPageWidthPx)}
            {/each}
          </div>

        {:else if activePage}
          <div class="m-auto shrink-0">
            {@render pageSurface(activePage, selectedPageIdx, stackPageWidthPx)}
          </div>
        {/if}
      </div>

      {#if busyMessage}
        <div class="absolute inset-0 z-40 bg-black/55 flex items-center justify-center">
          <div class="bg-white rounded-lg px-5 py-3.5 shadow-2xl flex items-center gap-3 text-xs font-bold text-slate-800">
            <div class="w-4 h-4 rounded-full border-2 border-ez-red border-t-transparent animate-spin"></div>
            <span>{busyMessage}</span>
          </div>
        </div>
      {/if}

      {#if snapshot.converting > 0}
        <div role="status" class="absolute top-3 inset-x-0 z-40 flex justify-center pointer-events-none">
          <div class="bg-white rounded-lg px-4 py-2.5 shadow-xl flex items-center gap-3 text-xs font-bold text-slate-800">
            <div class="w-4 h-4 rounded-full border-2 border-ez-red border-t-transparent animate-spin"></div>
            <span>한글·Word 문서 {snapshot.converting}개 변환 중...</span>
          </div>
        </div>
      {/if}

      {#if snapshot.openFailures.length > 0}
        <div
          role="alert"
          class="absolute top-16 inset-x-4 mx-auto max-w-lg z-40 bg-white rounded-lg px-4 py-3 shadow-2xl border border-rose-300 text-xs text-slate-800"
        >
          <div class="flex items-center justify-between gap-3">
            <strong class="text-rose-700">확인이 필요한 파일 {snapshot.openFailures.length}개</strong>
            <button
              onclick={async () => applySnapshot(await api.dismissOpenFailures())}
              class="px-2.5 py-1 rounded border border-slate-300 hover:bg-slate-100 font-semibold shrink-0"
            >
              닫기
            </button>
          </div>
          <ul class="mt-2 max-h-40 overflow-y-auto thin-scroll space-y-1 break-keep break-words">
            {#each snapshot.openFailures as failure}
              <li>{failure}</li>
            {/each}
          </ul>
        </div>
      {/if}

      {#if toastMessage}
        <div class={`absolute top-3 right-4 z-50 rounded-md px-3.5 py-2 text-xs shadow-xl flex items-center gap-2 max-w-md border ${toastError ? 'bg-rose-950 text-rose-100 border-rose-500/50' : 'bg-[#1F2328] text-white border-white/15'}`}>
          <span class={toastError ? 'text-rose-400 font-bold' : 'text-ez-red font-bold'}>{toastError ? '!' : '✓'}</span>
          <span>{toastMessage}</span>
        </div>
      {/if}

      {#if ctrlQState !== 'idle'}
        <div class="absolute inset-x-0 top-6 z-[70] flex justify-center pointer-events-none px-4">
          <div class="pointer-events-auto w-full max-w-md rounded-xl bg-[#181B20]/96 text-white shadow-2xl border border-white/20 p-4 space-y-2.5 backdrop-blur-sm">
            <div class="flex items-start justify-between gap-3">
              <div class="space-y-0.5">
                <div class="text-[13px] font-extrabold text-white flex items-center gap-1.5">
                  <span class={ctrlQState === 'holding' ? 'text-rose-400' : 'text-sky-400'}>
                    {ctrlQState === 'holding' ? '⏻' : '⬇'}
                  </span>
                  <span>
                    {ctrlQState === 'holding'
                      ? `완전 종료하려면 ${settings.shortcuts.quitApp}를 3초 동안 누르고 계세요`
                      : '시스템 트레이에 남겨두고 창을 숨깁니다'}
                  </span>
                </div>
                <p class="text-[11px] text-slate-300 leading-relaxed">
                  {#if ctrlQState === 'holding'}
                    계속 누르고 계시면 <strong>{ctrlQRemainSec.toFixed(1)}초</strong> 후 완전 종료됩니다. 키를 떼면 시스템 트레이에 남겨둡니다.
                  {:else}
                    완전 종료를 원하시면 <kbd class="px-1.5 py-0.5 bg-white/15 rounded font-mono text-white">{settings.shortcuts.quitApp}</kbd>를 <strong>3초 동안</strong> 길게 누르고 계세요.
                  {/if}
                </p>
              </div>
              {#if ctrlQState === 'holding'}
                <span class="shrink-0 px-2 py-0.5 rounded bg-rose-600/90 text-white font-mono text-xs font-extrabold tabular-nums">
                  {ctrlQRemainSec.toFixed(1)}s
                </span>
              {/if}
            </div>

            {#if ctrlQState === 'holding'}
              <div class="w-full h-2 rounded-full bg-white/15 overflow-hidden">
                <div
                  class="h-full bg-gradient-to-r from-amber-400 via-ez-red to-rose-500 transition-[width] duration-75"
                  style={`width: ${Math.round(ctrlQProgress * 100)}%;`}
                ></div>
              </div>
            {:else}
              <div class="flex items-center justify-end gap-2 pt-0.5">
                <button
                  type="button"
                  onclick={cancelCtrlQFlow}
                  class="px-2.5 py-1 rounded bg-white/10 hover:bg-white/20 text-[11px] text-slate-200 font-semibold"
                >
                  취소 (ESC)
                </button>
                <button
                  type="button"
                  onclick={() => void hideWindowToTray()}
                  class="px-2.5 py-1 rounded bg-sky-600 hover:bg-sky-500 text-[11px] text-white font-bold"
                >
                  지금 트레이로 숨기기
                </button>
              </div>
            {/if}
          </div>
        </div>
      {/if}
    </main>

    <!-- Right-Side Professional Image Details Panel (Auto-shown when opening image files) -->
    {#if showImageInfoEligible && showImageInfoPane}
      <ImageInfoPanel
        info={imageInfo}
        loading={imageInfoLoading}
        error={imageInfoError}
        siblingNav={activeTab?.siblingImageNav ?? null}
        canDeleteFile={isStandaloneImageTab}
        deletingFile={deletingImageFile}
        onClose={() => (showImageInfoPane = false)}
        onRevealInExplorer={handleRevealCurrentImageInExplorer}
        onDeleteFile={handleDeleteCurrentImageFile}
        onCopyText={copyInfoText}
      />
    {/if}

    <!-- Smart Split-Zone Drop Overlay (Only over Main Canvas when NOT hovering left page panel!) -->
    {#if dropActive && dropZoneHover !== 'page_panel'}
      <div
        class="fixed top-0 right-0 bottom-0 z-50 bg-[#1B1D20]/90 backdrop-blur-[2px] p-6 flex flex-col gap-4 pointer-events-none"
        style={`left: ${showNavPane ? '252px' : '0px'};`}
      >
        <div class="text-center text-xs text-white font-semibold">
          📄 {dropFileNames.slice(0, 3).join(', ')}{dropFileNames.length > 3 ? ` 외 ${dropFileNames.length - 3}건` : ''} — 왼쪽 페이지 영역 또는 위쪽 절반에 놓으면 페이지가 추가됩니다
        </div>
        <div class={`flex-1 rounded-xl border-2 border-dashed flex flex-col items-center justify-center text-center p-6 transition-all ${dropZoneHover === 'merge' ? 'border-ez-red bg-cream text-slate-900 scale-[1.005]' : 'border-slate-500 bg-[#2B2D30] text-slate-200 opacity-85'}`}>
          <div class="text-2xl font-bold mb-2 text-ez-red">＋</div>
          <div class="text-xl font-extrabold">위쪽 절반에 놓아서 현재 문서에 페이지 추가 (병합)</div>
          <p class="text-xs mt-1.5 opacity-80">
            PDF · HWP · HWPX · DOCX 자동 변환 / 이미지는 A4 상하좌우 {(settings.imageMarginMm / 10).toFixed(1)}cm 비율 맞춤
          </p>
        </div>
        <div class={`flex-1 rounded-xl border-2 border-dashed flex flex-col items-center justify-center text-center p-6 transition-all ${dropZoneHover === 'new_tab' ? 'border-ez-red bg-cream text-slate-900 scale-[1.005]' : 'border-slate-500 bg-[#2B2D30] text-slate-200 opacity-85'}`}>
          <div class="text-2xl font-bold mb-2 text-ez-red">❐</div>
          <div class="text-xl font-extrabold">아래쪽 절반에 놓아서 새 탭으로 열기</div>
          <p class="text-xs mt-1.5 opacity-80">기존 문서를 유지한 채 새 탭에서 독립적으로 엽니다</p>
        </div>
      </div>
    {/if}

    <!-- Settings Modal (Ctrl + ,) with Shortcuts, Windows Default Viewer & Updates -->
    <SettingsModal
      bind:open={showSettingsModal}
      bind:settings={settings}
      capabilities={snapshot.capabilities}
      appVersion={appVersion}
      availableUpdate={availableUpdate}
      stagedUpdate={stagedUpdate}
      onCheckUpdates={() => checkForUpdates(true)}
      onOpenUpdateModal={() => (showUpdateModal = true)}
      onApplyStagedNow={applyStagedRestartNow}
      onApplyBackend={syncBackendSettings}
      onResetDefaults={resetAllSettings}
      onNotify={notify}
    />

    <!-- GitHub Release Auto-Update Modal -->
    <UpdateModal
      bind:open={showUpdateModal}
      info={availableUpdate}
      staged={stagedUpdate}
      onSkipVersion={(ver) => {
        settings.skippedUpdateVersion = ver;
        notify(`v${ver} 자동 알림을 건너뜁니다. (설정에서 언제든 다시 확인 가능)`);
      }}
      onNotify={notify}
    />

    <!-- Seal / Stamp Registration & Stamping Modal -->
    <StampModal
      bind:open={showStampModal}
      bind:stamps={registeredStamps}
      bind:selectedStampId={selectedStampId}
      bind:stampSizeMm={stampSizeMm}
      bind:stampOpacity={stampOpacity}
      onStartStamping={startStampingWith}
      onNotify={notify}
    />

    <!-- Native Windows Content-Only Print Preview & Spooler Modal (Ctrl+P) -->
    <PrintModal
      bind:open={showPrintModal}
      tab={activeTab}
      currentPageIdx={selectedPageIdx}
      selectedPageIndices={selectedPageIndices}
      includeBriefDefault={includeBrief}
      corporateFooter={settings.corporateFooter}
      pdfiumAvailable={snapshot.capabilities.pdfiumAvailable}
      onNotify={notify}
    />

    <!-- Startup Default Viewer Prompt -->
    {#if showDefaultViewerPrompt}
      <div class="fixed inset-0 z-50 bg-black/50 backdrop-blur-[1px] flex items-center justify-center p-4">
        <div class="bg-white rounded-lg max-w-md w-full shadow-2xl border border-ez-line overflow-hidden text-xs">
          <div class="px-5 py-3 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between">
            <div class="flex items-center gap-2">
              <span class="w-5 h-5 rounded-sm bg-ez-red text-white font-bold flex items-center justify-center">S</span>
              <h2 class="text-sm font-bold text-slate-900">기본 뷰어로 설정할까요?</h2>
            </div>
            <button
              onclick={() => {
                if (promptDontAsk) settings.dontAskDefaultViewer = true;
                showDefaultViewerPrompt = false;
              }}
              class="text-slate-400 hover:text-slate-700 text-base"
            >
              ×
            </button>
          </div>

          <div class="p-5 space-y-4">
            <p class="text-slate-700 leading-relaxed">
              <strong>SuperPDF</strong>가 아직 Windows 기본 뷰어로 등록되어 있지 않습니다.<br />
              <strong>PDF(.pdf)</strong>와 <strong>그림파일(.png, .jpg, .webp 등)</strong>을 더블클릭할 때 SuperPDF로 바로 열리도록 등록할까요?
            </p>
            <p class="text-[11px] text-slate-500">
              언제든지 설정(<kbd class="px-1 bg-slate-100 border rounded font-mono">{settings.shortcuts.openSettings}</kbd> → 기본 뷰어 설정)에서 변경할 수 있습니다.
            </p>

            <label class="flex items-center gap-2 text-slate-700 cursor-pointer pt-1">
              <input type="checkbox" bind:checked={promptDontAsk} class="accent-ez-red" />
              <span>다시 묻지 않기</span>
            </label>
          </div>

          <div class="px-5 py-3 bg-[#F4F5F7] border-t border-ez-line flex items-center justify-end gap-2">
            <button
              onclick={() => {
                if (promptDontAsk) settings.dontAskDefaultViewer = true;
                showDefaultViewerPrompt = false;
              }}
              class="px-3.5 py-1.5 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700 font-semibold"
            >
              나중에
            </button>
            <button
              disabled={promptRegistering}
              onclick={async () => {
                if (promptDontAsk) settings.dontAskDefaultViewer = true;
                promptRegistering = true;
                try {
                  const msg = await api.registerDefaultViewer(true);
                  notify(msg);
                  showDefaultViewerPrompt = false;
                } catch (e) {
                  notify(String(e), true);
                } finally {
                  promptRegistering = false;
                }
              }}
              class="px-4 py-1.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold disabled:opacity-50"
            >
              {promptRegistering ? '등록 중...' : '기본 뷰어로 설정하기'}
            </button>
          </div>
        </div>
      </div>
    {/if}

    <!-- Safe Reset Confirmation Modal -->
    {#if showResetConfirm}
      <div class="fixed inset-0 z-50 bg-black/50 flex items-center justify-center p-4">
        <div class="bg-white rounded-lg max-w-md w-full p-5 shadow-2xl space-y-4 text-xs border border-ez-line">
          <h2 class="text-sm font-bold text-slate-900">새 문서를 시작할까요?</h2>
          <p class="text-slate-600 leading-relaxed">
            현재 열려 있는 탭과 증거번호, 실행 취소 기록을 모두 비웁니다.<br />
            <strong>PC 원본 파일과 법인 정보·단축키·환경 설정은 유지됩니다.</strong>
          </p>
          <div class="flex justify-end gap-2">
            <button onclick={() => (showResetConfirm = false)} class="px-3.5 py-1.5 rounded border border-slate-300 text-slate-700 font-semibold">취소</button>
            <button
              onclick={() => {
                showResetConfirm = false;
                piiMatches = [];
                api.clearWorkspace().then((s) => applySnapshot(s));
              }}
              class="px-4 py-1.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold"
            >모두 비우고 새 문서 시작</button>
          </div>
        </div>
      </div>
    {/if}

    <!-- Extracted Text Modal -->
    {#if extractedTextPreview !== null}
      <div class="fixed inset-0 z-50 bg-black/50 flex items-center justify-center p-4">
        <div class="bg-white rounded-lg max-w-2xl w-full p-5 shadow-2xl space-y-3 text-xs border border-ez-line">
          <div class="flex items-center justify-between border-b border-ez-line pb-2">
            <h2 class="text-sm font-bold text-slate-900">추출된 문서 텍스트</h2>
            <button onclick={() => (extractedTextPreview = null)} class="text-slate-400 hover:text-slate-700 text-base">×</button>
          </div>
          <textarea readonly value={extractedTextPreview} class="w-full h-80 p-3 rounded border border-slate-200 bg-slate-50 font-mono text-xs resize-none"></textarea>
          <div class="flex justify-end gap-2">
            <button onclick={() => { navigator.clipboard.writeText(extractedTextPreview ?? ''); notify('텍스트를 클립보드에 복사했습니다.'); }} class="px-3.5 py-1.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold">클립보드 복사</button>
            <button onclick={() => (extractedTextPreview = null)} class="px-3.5 py-1.5 rounded border border-slate-300 text-slate-700 font-semibold">닫기</button>
          </div>
        </div>
      </div>
    {/if}

    <!-- Evidence Stamp Mini-Popup Editor (Triggered on Hand-Tool Canvas Click or Left Page Badge Click) -->
    {#if evidenceMiniEditor}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="fixed inset-0 z-40"
        onmousedown={() => {
          if (!duplicateEvidenceWarning) evidenceMiniEditor = null;
        }}
      ></div>
      <div
        class="fixed z-50 w-[264px] bg-white rounded-lg shadow-2xl border border-slate-300 overflow-hidden text-xs text-slate-800"
        style={`left: ${evidenceMiniEditor.x}px; top: ${evidenceMiniEditor.y}px;`}
        onmousedown={(e) => e.stopPropagation()}
        role="dialog"
        aria-label="증거번호 수정"
        tabindex="-1"
      >
        <div class="px-3 py-2 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between">
          <div class="flex items-center gap-1.5 font-bold text-slate-900">
            <span class="text-ez-red">🔖</span>
            <span>증거번호 수정</span>
            <span class="px-1.5 py-0.5 rounded bg-white border border-slate-200 text-[10px] font-semibold text-slate-500 tabular-nums">
              {evidenceMiniEditor.pageIdx + 1}p
            </span>
          </div>
          <button
            type="button"
            onclick={() => (evidenceMiniEditor = null)}
            class="w-5 h-5 rounded hover:bg-slate-200 text-slate-500 hover:text-slate-800 flex items-center justify-center text-sm leading-none"
            title="닫기 (ESC)"
          >
            ×
          </button>
        </div>

        <form
          class="p-3 space-y-2.5"
          onsubmit={(e) => {
            e.preventDefault();
            void submitEvidenceMiniEditor();
          }}
        >
          <!-- Primary Prefix Selector: 노 / 사 / 증 -->
          <div>
            <div class="text-[11px] font-semibold text-slate-500 mb-1">구분 선택</div>
            <div class="grid grid-cols-3 gap-1.5">
              {#each ['노', '사', '증'] as p}
                <button
                  type="button"
                  onclick={() => {
                    if (evidenceMiniEditor) evidenceMiniEditor.prefix = p;
                  }}
                  class={`py-1.5 rounded border text-xs font-bold transition ${
                    evidenceMiniEditor.prefix === p
                      ? 'bg-ez-red border-ez-red text-white shadow-sm'
                      : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft hover:border-ez-softBorder'
                  }`}
                >
                  {p}
                </button>
              {/each}
            </div>
            <div class="mt-1.5 flex items-center gap-1 text-[10px] text-slate-500">
              <span class="shrink-0">기타:</span>
              {#each ['갑', '을', '첨부'] as p}
                <button
                  type="button"
                  onclick={() => {
                    if (evidenceMiniEditor) evidenceMiniEditor.prefix = p;
                  }}
                  class={`px-1.5 py-0.5 rounded border transition ${
                    evidenceMiniEditor.prefix === p
                      ? 'bg-ez-red border-ez-red text-white font-bold'
                      : 'bg-white border-slate-200 text-slate-600 hover:bg-slate-100'
                  }`}
                >
                  {p}
                </button>
              {/each}
            </div>
          </div>

          <!-- Number & Optional Sub-Number Editor -->
          <div>
            <div class="text-[11px] font-semibold text-slate-500 mb-1">번호 수정</div>
            <div class="flex items-center gap-1">
              <button
                type="button"
                onclick={() => {
                  if (!evidenceMiniEditor) return;
                  const cur = Math.max(1, Math.floor(Number(evidenceMiniEditor.numberVal) || 1));
                  evidenceMiniEditor.numberVal = Math.max(1, cur - 1);
                }}
                class="w-7 h-7 rounded border border-slate-300 bg-slate-50 hover:bg-slate-100 font-bold text-slate-700 flex items-center justify-center shrink-0"
                title="번호 감소"
              >
                −
              </button>
              <input
                bind:this={evidenceMiniNumInputEl}
                type="number"
                min="1"
                max="9999"
                bind:value={evidenceMiniEditor.numberVal}
                class="w-16 h-7 px-1.5 rounded border border-slate-300 text-center font-bold text-slate-900 tabular-nums focus:outline-none focus:border-ez-red focus:ring-1 focus:ring-ez-red"
              />
              <button
                type="button"
                onclick={() => {
                  if (!evidenceMiniEditor) return;
                  const cur = Math.max(0, Math.floor(Number(evidenceMiniEditor.numberVal) || 0));
                  evidenceMiniEditor.numberVal = Math.min(9999, cur + 1);
                }}
                class="w-7 h-7 rounded border border-slate-300 bg-slate-50 hover:bg-slate-100 font-bold text-slate-700 flex items-center justify-center shrink-0"
                title="번호 증가"
              >
                ＋
              </button>
              <span class="text-[11px] text-slate-500 ml-1 shrink-0">의</span>
              <input
                type="text"
                bind:value={evidenceMiniEditor.subNumber}
                placeholder="가지"
                class="w-12 h-7 px-1.5 rounded border border-slate-300 text-center text-slate-800 focus:outline-none focus:border-ez-red"
              />
            </div>
          </div>

          <!-- Live Preview + Inline Duplicate Hint -->
          <div class="px-2 py-1.5 rounded bg-slate-50 border border-slate-200 flex items-center justify-between gap-2">
            <span class="font-bold text-ez-red truncate">
              {evidenceShortText(
                evidenceMiniEditor.prefix,
                Math.max(1, Math.floor(Number(evidenceMiniEditor.numberVal) || 1)),
                evidenceMiniEditor.subNumber.trim() || null,
              )}
            </span>
            {#if miniEditorLiveConflicts.length > 0}
              <span class="px-1.5 py-0.5 rounded bg-amber-100 text-amber-800 border border-amber-300 text-[10px] font-bold shrink-0">
                ⚠ {miniEditorLiveConflicts.join(',')}p 중복
              </span>
            {/if}
          </div>

          <!-- Action Footer -->
          <div class="pt-1 flex items-center justify-between gap-2 border-t border-slate-200">
            <button
              type="button"
              onclick={() => void deleteEvidenceFromMiniEditor()}
              class="px-2 py-1 rounded text-rose-600 hover:bg-rose-50 font-semibold transition"
              title="이 증거번호 표식 삭제"
            >
              삭제
            </button>
            <div class="flex items-center gap-1.5">
              <button
                type="button"
                onclick={() => (evidenceMiniEditor = null)}
                class="px-2.5 py-1 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700 font-semibold"
              >
                취소
              </button>
              <button
                type="submit"
                class="px-3 py-1 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold shadow-sm"
              >
                적용
              </button>
            </div>
          </div>
        </form>
      </div>
    {/if}

    <!-- Duplicate Evidence Number Warning Popup -->
    {#if duplicateEvidenceWarning}
      <div class="fixed inset-0 z-[60] bg-black/45 backdrop-blur-[1px] flex items-center justify-center p-4">
        <div
          class="bg-white rounded-lg max-w-sm w-full shadow-2xl border border-amber-300 overflow-hidden text-xs"
          role="alertdialog"
          aria-modal="true"
          aria-label="중복 증거번호 경고"
        >
          <div class="px-4 py-2.5 bg-amber-50 border-b border-amber-200 flex items-center justify-between">
            <div class="flex items-center gap-2">
              <span class="w-5 h-5 rounded-full bg-amber-500 text-white font-black flex items-center justify-center text-[11px]">!</span>
              <h2 class="text-sm font-bold text-amber-950">중복된 증거번호 경고</h2>
            </div>
            <button
              type="button"
              onclick={dismissDuplicateEvidenceWarning}
              class="text-amber-700/70 hover:text-amber-950 text-base leading-none"
              title="닫기 (ESC)"
            >
              ×
            </button>
          </div>
          <div class="p-4 space-y-2.5 text-slate-700 leading-relaxed">
            <p>
              같은 문서의
              <strong class="text-slate-900">
                {duplicateEvidenceWarning.conflictPages.map((p) => `${p}페이지`).join(', ')}
              </strong>에 이미
              <strong class="text-ez-red">"{duplicateEvidenceWarning.label}"</strong>이(가) 지정되어 있습니다.
            </p>
            <p class="text-[11px] text-slate-500">
              중복 번호가 맞는지 확인해 주세요. 번호를 다시 수정하거나 그대로 적용할 수 있습니다.
            </p>
          </div>
          <div class="px-4 py-2.5 bg-[#F4F5F7] border-t border-ez-line flex items-center justify-end gap-2">
            <button
              type="button"
              onclick={() => void duplicateEvidenceWarning?.onForceApply()}
              class="px-3 py-1.5 rounded border border-amber-400 bg-amber-50 hover:bg-amber-100 text-amber-900 font-semibold"
            >
              그래도 적용
            </button>
            <button
              bind:this={duplicateWarnModifyBtnEl}
              type="button"
              onclick={dismissDuplicateEvidenceWarning}
              class="px-3.5 py-1.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold"
            >
              번호 다시 수정
            </button>
          </div>
        </div>
      </div>
    {/if}

    <!-- Right-Click Page Context Menu (Move, Delete, Rotate, Duplicate for Single or Multi-Selected Pages) -->
    {#if pageContextMenu && activeTab}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="fixed inset-0 z-40"
        onmousedown={() => (pageContextMenu = null)}
        oncontextmenu={(e) => {
          e.preventDefault();
          pageContextMenu = null;
        }}
      ></div>
      <div
        class="fixed z-50 w-[240px] bg-white rounded-lg shadow-2xl border border-slate-300 py-1 text-xs text-slate-800 select-none"
        style={`left: ${pageContextMenu.x}px; top: ${pageContextMenu.y}px;`}
        onmousedown={(e) => e.stopPropagation()}
        role="menu"
        aria-label="페이지 작업 메뉴"
        tabindex="-1"
      >
        <div class="px-3 py-1.5 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between gap-2 text-[11px]">
          <span class="font-bold text-slate-800 truncate">{formatSelectedPagesLabel(selectedPageIndices)}</span>
          <span class="text-slate-400 tabular-nums shrink-0">/ {activeTab.pages.length}p</span>
        </div>

        <button
          type="button"
          disabled={activeTab.pages.length < 2 || effectiveSelectedNodeIds.length >= activeTab.pages.length}
          onclick={() => openMovePagesModal(effectiveSelectedNodeIds)}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-2 font-semibold text-slate-800 disabled:opacity-40 disabled:hover:bg-transparent"
          role="menuitem"
        >
          <span>⇄ 지정 페이지로 이동...</span>
        </button>
        <button
          type="button"
          disabled={!canMoveSelectionToStart}
          onclick={() => void movePagesToTargetIndex(effectiveSelectedNodeIds, 0)}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-2 text-slate-700 disabled:opacity-40 disabled:hover:bg-transparent"
          role="menuitem"
        >
          <span>⤒ 맨 앞으로 이동</span><span class="text-[10px] text-slate-400">1p</span>
        </button>
        <button
          type="button"
          disabled={!canMoveSelectionUp}
          onclick={() => void movePagesToTargetIndex(effectiveSelectedNodeIds, Math.max(0, selectedPageIndices[0] - 1))}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-2 text-slate-700 disabled:opacity-40 disabled:hover:bg-transparent"
          role="menuitem"
        >
          <span>↑ 앞으로 한 칸 이동</span>
        </button>
        <button
          type="button"
          disabled={!canMoveSelectionDown}
          onclick={() =>
            void movePagesToTargetIndex(
              effectiveSelectedNodeIds,
              Math.min(activeTab.pages.length, selectedPageIndices[selectedPageIndices.length - 1] + 2),
            )}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-2 text-slate-700 disabled:opacity-40 disabled:hover:bg-transparent"
          role="menuitem"
        >
          <span>↓ 뒤로 한 칸 이동</span>
        </button>
        <button
          type="button"
          disabled={!canMoveSelectionToEnd}
          onclick={() => void movePagesToTargetIndex(effectiveSelectedNodeIds, activeTab.pages.length)}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-2 text-slate-700 disabled:opacity-40 disabled:hover:bg-transparent"
          role="menuitem"
        >
          <span>⤓ 맨 뒤로 이동</span><span class="text-[10px] text-slate-400">{activeTab.pages.length}p</span>
        </button>

        <div class="my-1 border-t border-ez-line"></div>

        <div class="px-2.5 py-1.5 space-y-1.5">
          <div class="flex items-center justify-between text-[11px] font-bold text-slate-700">
            <span>📤 선택 페이지 내보내기</span>
            <span class="text-[10px] font-semibold text-ez-red">{effectiveSelectedNodeIds.length}p</span>
          </div>
          <div class="grid grid-cols-2 gap-1">
            <button
              type="button"
              onclick={() => void handleExportSelectedPages('pdf')}
              class="px-2 py-1.5 rounded border border-rose-200 bg-rose-50/80 hover:bg-rose-100 text-rose-800 font-bold text-[11px] transition text-center"
              role="menuitem"
              title="선택한 페이지만 PDF 문서로 내보내기"
            >
              PDF
            </button>
            <button
              type="button"
              onclick={() => void handleExportSelectedPages('hwp')}
              class="px-2 py-1.5 rounded border border-sky-200 bg-sky-50/80 hover:bg-sky-100 text-sky-800 font-bold text-[11px] transition text-center"
              role="menuitem"
              title="선택한 페이지만 한글(.hwp) 문서로 내보내기"
            >
              HWP
            </button>
            <button
              type="button"
              onclick={() => void handleExportSelectedPages('hwpx')}
              class="px-2 py-1.5 rounded border border-cyan-200 bg-cyan-50/80 hover:bg-cyan-100 text-cyan-800 font-bold text-[11px] transition text-center"
              role="menuitem"
              title="선택한 페이지만 한글(.hwpx) 문서로 내보내기"
            >
              HWPX
            </button>
            <button
              type="button"
              onclick={() => void handleExportSelectedPages('docx')}
              class="px-2 py-1.5 rounded border border-blue-200 bg-blue-50/80 hover:bg-blue-100 text-blue-800 font-bold text-[11px] transition text-center"
              role="menuitem"
              title="선택한 페이지만 Word(.docx) 문서로 내보내기"
            >
              DOCX
            </button>
          </div>
        </div>

        <div class="my-1 border-t border-ez-line"></div>

        <div class="px-2.5 py-1.5 space-y-1">
          <div class="flex items-center justify-between text-[11px] font-bold text-slate-700">
            <span>↻ 페이지 회전</span>
            <span class="text-[10px] font-normal text-slate-400">{settings.shortcuts.rotateCw}</span>
          </div>
          <div class="grid grid-cols-3 gap-1">
            <button
              type="button"
              onclick={() => void handleRotateSelected(270)}
              class="px-1.5 py-1 rounded border border-slate-200 bg-slate-50 hover:bg-ez-soft hover:border-ez-softBorder text-slate-800 font-semibold text-[11px] transition text-center"
              role="menuitem"
            >
              ↺ 좌 90°
            </button>
            <button
              type="button"
              onclick={() => void handleRotateSelected(90)}
              class="px-1.5 py-1 rounded border border-slate-200 bg-slate-50 hover:bg-ez-soft hover:border-ez-softBorder text-slate-800 font-semibold text-[11px] transition text-center"
              role="menuitem"
            >
              ↻ 우 90°
            </button>
            <button
              type="button"
              onclick={() => void handleRotateSelected(180)}
              class="px-1.5 py-1 rounded border border-slate-200 bg-slate-50 hover:bg-ez-soft hover:border-ez-softBorder text-slate-800 font-semibold text-[11px] transition text-center"
              role="menuitem"
            >
              ⇅ 180°
            </button>
          </div>
          {#if activeTab.pages.length > 1}
            <button
              type="button"
              onclick={() => void handleRotateAll(90)}
              class="w-full px-2 py-1 rounded text-left hover:bg-ez-soft text-[11px] text-slate-600 font-medium transition"
              role="menuitem"
            >
              ⟳ 전체 {activeTab.pages.length}페이지 시계 90° 회전
            </button>
          {/if}
        </div>
        <button
          type="button"
          onclick={() => void handleDuplicateSelected()}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-2 text-slate-700"
          role="menuitem"
        >
          <span>❐ 페이지 복제</span>
        </button>

        <div class="my-1 border-t border-ez-line"></div>

        <button
          type="button"
          onclick={() => void handleDeleteSelected()}
          class="w-full px-3 py-1.5 text-left hover:bg-rose-50 flex items-center justify-between gap-2 font-bold text-rose-700"
          role="menuitem"
        >
          <span>🗑 페이지 삭제 ({effectiveSelectedNodeIds.length}p)</span><span class="text-[10px] font-normal text-rose-400">Del</span>
        </button>
      </div>
    {/if}

    <!-- Main Document Canvas Right-Click Context Menu (Rotation + Quick Edit Tools) -->
    {#if canvasContextMenu && activeTab}
      {@const ctx = canvasContextMenu}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="fixed inset-0 z-40"
        onmousedown={() => (canvasContextMenu = null)}
        oncontextmenu={(e) => {
          e.preventDefault();
          canvasContextMenu = null;
        }}
      ></div>
      <div
        class="fixed z-50 w-[244px] bg-white rounded-lg shadow-2xl border border-slate-300 py-1 text-xs text-slate-800 select-none"
        style={`left: ${ctx.x}px; top: ${ctx.y}px;`}
        onmousedown={(e) => e.stopPropagation()}
        role="menu"
        aria-label="문서 페이지 메뉴"
        tabindex="-1"
      >
        <div class="px-3 py-1.5 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between gap-2 text-[11px]">
          <span class="font-bold text-slate-800">{ctx.pageIdx + 1}페이지 작업</span>
          <span class="text-slate-400 tabular-nums">/ {activeTab.pages.length}p</span>
        </div>

        <div class="px-2.5 py-1.5 space-y-1">
          <div class="flex items-center justify-between text-[11px] font-bold text-slate-700">
            <span>↻ 페이지 회전</span>
            <span class="text-[10px] font-normal text-slate-400">{settings.shortcuts.rotateCw}</span>
          </div>
          <div class="grid grid-cols-3 gap-1">
            <button
              type="button"
              onclick={() => void handleRotate(ctx.nodeId, 270)}
              class="px-1.5 py-1.5 rounded border border-slate-200 bg-slate-50 hover:bg-ez-soft hover:border-ez-softBorder text-slate-800 font-semibold text-[11px] transition text-center"
              role="menuitem"
            >
              ↺ 좌 90°
            </button>
            <button
              type="button"
              onclick={() => void handleRotate(ctx.nodeId, 90)}
              class="px-1.5 py-1.5 rounded border border-slate-200 bg-slate-50 hover:bg-ez-soft hover:border-ez-softBorder text-slate-800 font-semibold text-[11px] transition text-center"
              role="menuitem"
            >
              ↻ 우 90°
            </button>
            <button
              type="button"
              onclick={() => void handleRotate(ctx.nodeId, 180)}
              class="px-1.5 py-1.5 rounded border border-slate-200 bg-slate-50 hover:bg-ez-soft hover:border-ez-softBorder text-slate-800 font-semibold text-[11px] transition text-center"
              role="menuitem"
            >
              ⇅ 180°
            </button>
          </div>
          {#if activeTab.pages.length > 1}
            <button
              type="button"
              onclick={() => void handleRotateAll(90)}
              class="w-full px-2 py-1 rounded text-left hover:bg-ez-soft text-[11px] text-slate-600 font-medium transition"
              role="menuitem"
            >
              ⟳ 전체 {activeTab.pages.length}페이지 시계 90° 회전
            </button>
          {/if}
        </div>

        <div class="my-1 border-t border-ez-line"></div>

        <button
          type="button"
          onclick={() => {
            canvasContextMenu = null;
            selectCursorTool('area_erase');
          }}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-2 text-slate-700"
          role="menuitem"
        >
          <span>◻ 영역 삭제 도구</span>
        </button>
        <button
          type="button"
          onclick={() => {
            canvasContextMenu = null;
            selectCursorTool('text_insert');
          }}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-2 text-slate-700"
          role="menuitem"
        >
          <span>T 텍스트 입력 도구</span>
        </button>
        <button
          type="button"
          onclick={() => {
            canvasContextMenu = null;
            selectCursorTool('select_area');
          }}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-2 text-slate-700"
          role="menuitem"
        >
          <span>⬚ 영역 선택 복사</span>
        </button>
        <button
          type="button"
          onclick={() => {
            canvasContextMenu = null;
            void copyWholePageToClipboard(false);
          }}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-2 text-slate-700"
          role="menuitem"
        >
          <span>📋 현재 페이지 이미지 복사</span><span class="text-[10px] text-slate-400">Ctrl+C</span>
        </button>

        <div class="my-1 border-t border-ez-line"></div>

        <button
          type="button"
          onclick={() => {
            canvasContextMenu = null;
            openPrintModal();
          }}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-2 text-slate-700"
          role="menuitem"
        >
          <span>🖨 인쇄...</span><span class="text-[10px] text-slate-400">Ctrl+P</span>
        </button>
        <button
          type="button"
          onclick={() => void handleDelete(ctx.nodeId)}
          class="w-full px-3 py-1.5 text-left hover:bg-rose-50 flex items-center justify-between gap-2 font-bold text-rose-700"
          role="menuitem"
        >
          <span>🗑 현재 페이지 삭제</span><span class="text-[10px] font-normal text-rose-400">Del</span>
        </button>
      </div>
    {/if}

    <!-- Area Erase Scope Choice Modal (Current Page Only vs All Pages Same Region) -->
    {#if areaErasePrompt && activeTab}
      {@const ep = areaErasePrompt}
      <div class="fixed inset-0 z-[68] bg-black/45 backdrop-blur-[1px] flex items-center justify-center p-4">
        <div
          class="bg-white rounded-lg max-w-md w-full shadow-2xl border border-ez-line overflow-hidden text-xs"
          role="dialog"
          aria-modal="true"
          aria-label="영역 삭제 범위 선택"
        >
          <div class="px-4 py-3 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between">
            <div class="flex items-center gap-2">
              <span class="w-6 h-6 rounded bg-rose-100 text-rose-700 font-bold flex items-center justify-center">◻</span>
              <h2 class="text-sm font-bold text-slate-900">영역 삭제 범위 선택</h2>
            </div>
            <button
              type="button"
              disabled={applyingAreaErase}
              onclick={() => (areaErasePrompt = null)}
              class="text-slate-400 hover:text-slate-800 text-lg leading-none disabled:opacity-40"
              title="닫기 (ESC)"
            >
              ×
            </button>
          </div>
          <div class="p-4 space-y-3">
            <p class="text-slate-700 leading-relaxed">
              선택한 영역(<strong class="text-slate-900">{Math.round(ep.w * 100)}% × {Math.round(ep.h * 100)}%</strong>)을 흰색으로 지우고
              저장·인쇄 시 원본 텍스트도 영구 제거합니다. 적용 범위를 선택하세요.
            </p>
            <div class="space-y-2">
              <button
                type="button"
                disabled={applyingAreaErase}
                onclick={() => void applyAreaErase('single')}
                class="w-full px-3.5 py-2.5 rounded-md border border-slate-300 bg-white hover:bg-ez-soft hover:border-ez-red text-left flex items-center justify-between gap-2 transition disabled:opacity-50"
              >
                <div>
                  <div class="font-bold text-slate-900">현재 페이지만 삭제 ({ep.pageIdx + 1}페이지)</div>
                  <div class="text-[11px] text-slate-500">방금 드래그한 {ep.pageIdx + 1}페이지의 해당 영역만 지웁니다.</div>
                </div>
                <span class="px-2 py-0.5 rounded bg-slate-100 text-slate-700 font-bold shrink-0">1p</span>
              </button>

              <button
                type="button"
                disabled={applyingAreaErase || ep.totalPages <= 1}
                onclick={() => void applyAreaErase('all')}
                class="w-full px-3.5 py-2.5 rounded-md border border-ez-softBorder bg-ez-soft/60 hover:bg-ez-soft hover:border-ez-red text-left flex items-center justify-between gap-2 transition disabled:opacity-45 disabled:hover:border-ez-softBorder"
              >
                <div>
                  <div class="font-bold text-ez-redDark">
                    전체 페이지 같은 영역 삭제 (총 {ep.totalPages}페이지)
                  </div>
                  <div class="text-[11px] text-slate-600">
                    {#if ep.totalPages > 1}
                      문서의 모든 페이지에서 동일한 위치(머리글·꼬리글·워터마크 등)를 한 번에 지웁니다.
                    {:else}
                      현재 문서가 1페이지뿐이어서 단일 페이지만 적용할 수 있습니다.
                    {/if}
                  </div>
                </div>
                <span class="px-2 py-0.5 rounded bg-ez-red text-white font-bold shrink-0">{ep.totalPages}p</span>
              </button>
            </div>
          </div>
          <div class="px-4 py-2.5 bg-[#F4F5F7] border-t border-ez-line flex items-center justify-between">
            <span class="text-[11px] text-slate-500">실행 후에도 Ctrl+Z로 한 번에 되돌릴 수 있습니다.</span>
            <button
              type="button"
              disabled={applyingAreaErase}
              onclick={() => (areaErasePrompt = null)}
              class="px-3 py-1.5 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700 font-semibold disabled:opacity-40"
            >
              취소
            </button>
          </div>
        </div>
      </div>
    {/if}

    <!-- Text Layer Mini-Editor Popover (Triggered on First Placement & Hand-Tool Click) -->
    {#if textMiniEditor}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="fixed inset-0 z-40"
        onmousedown={() => void commitTextMiniEditor()}
      ></div>
      <div
        class="fixed z-50 w-[320px] bg-white rounded-lg shadow-2xl border border-slate-300 overflow-hidden text-xs text-slate-800"
        style={`left: ${textMiniEditor.x}px; top: ${textMiniEditor.y}px;`}
        onmousedown={(e) => e.stopPropagation()}
        role="dialog"
        aria-label="텍스트 편집"
        tabindex="-1"
      >
        <div class="px-3 py-2 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between">
          <div class="flex items-center gap-1.5 font-bold text-slate-900">
            <span class="font-serif font-black text-ez-red text-sm">T</span>
            <span>텍스트 편집</span>
            <span class="px-1.5 py-0.5 rounded bg-white border border-slate-200 text-[10px] font-semibold text-slate-500 tabular-nums">
              {textMiniEditor.pageIdx + 1}p
            </span>
          </div>
          <button
            type="button"
            onclick={cancelTextMiniEditor}
            class="w-5 h-5 rounded hover:bg-slate-200 text-slate-500 hover:text-slate-800 flex items-center justify-center text-sm leading-none"
            title="취소 (ESC)"
          >
            ×
          </button>
        </div>

        <div class="p-3 space-y-2.5">
          <!-- Text Content -->
          <div>
            <div class="flex items-center justify-between text-[11px] font-semibold text-slate-500 mb-1">
              <span>텍스트 내용</span>
              <span class="text-[10px] font-normal text-slate-400">Ctrl+Enter 적용 · 바깥 클릭 저장</span>
            </div>
            <textarea
              bind:this={textMiniInputEl}
              bind:value={textMiniEditor.text}
              rows="2"
              placeholder="텍스트를 입력하세요..."
              onkeydown={(e) => {
                if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
                  e.preventDefault();
                  void commitTextMiniEditor();
                } else if (e.key === 'Escape') {
                  e.preventDefault();
                  cancelTextMiniEditor();
                }
              }}
              class="w-full px-2 py-1.5 rounded border border-slate-300 text-slate-900 resize-y min-h-[54px] max-h-[140px] focus:outline-none focus:border-ez-red focus:ring-1 focus:ring-ez-red"
              style={`font-family:${textFontCss(textMiniEditor.fontFamily)}; font-weight:${textMiniEditor.bold ? 700 : 400};`}
            ></textarea>
          </div>

          <!-- Font Family & Bold -->
          <div class="grid grid-cols-[1fr_auto] gap-1.5 items-end">
            <div>
              <div class="text-[11px] font-semibold text-slate-500 mb-1">글꼴</div>
              <select
                bind:value={textMiniEditor.fontFamily}
                class="w-full h-7 px-2 rounded border border-slate-300 bg-white text-slate-900 font-medium focus:outline-none focus:border-ez-red"
              >
                {#each TEXT_FONT_OPTIONS as opt (opt.id)}
                  <option value={opt.id}>{opt.label}</option>
                {/each}
              </select>
            </div>
            <button
              type="button"
              onclick={() => {
                if (textMiniEditor) textMiniEditor.bold = !textMiniEditor.bold;
              }}
              aria-pressed={textMiniEditor.bold}
              class={`h-7 px-2.5 rounded border font-black transition ${
                textMiniEditor.bold
                  ? 'bg-slate-900 border-slate-900 text-white'
                  : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-slate-100'
              }`}
              title="굵게"
            >
              B
            </button>
          </div>

          <!-- Font Size -->
          <div>
            <div class="flex items-center justify-between text-[11px] font-semibold text-slate-500 mb-1">
              <span>글자 크기 (pt)</span>
              <div class="flex items-center gap-1">
                {#each [10, 12, 14, 18, 24] as sz}
                  <button
                    type="button"
                    onclick={() => {
                      if (textMiniEditor) textMiniEditor.fontSizePt = sz;
                    }}
                    class={`px-1.5 py-0.5 rounded border text-[10px] tabular-nums transition ${
                      Math.round(textMiniEditor.fontSizePt) === sz
                        ? 'bg-ez-red border-ez-red text-white font-bold'
                        : 'bg-white border-slate-200 text-slate-600 hover:bg-slate-100'
                    }`}
                  >
                    {sz}
                  </button>
                {/each}
              </div>
            </div>
            <div class="flex items-center gap-1.5">
              <button
                type="button"
                onclick={() => {
                  if (textMiniEditor) {
                    textMiniEditor.fontSizePt = Math.max(6, Math.round(textMiniEditor.fontSizePt) - 1);
                  }
                }}
                class="w-7 h-7 rounded border border-slate-300 bg-slate-50 hover:bg-slate-100 font-bold"
                title="크기 줄이기"
              >
                −
              </button>
              <input
                type="number"
                min="6"
                max="96"
                bind:value={textMiniEditor.fontSizePt}
                class="w-16 h-7 px-1.5 rounded border border-slate-300 text-center font-bold tabular-nums focus:outline-none focus:border-ez-red"
              />
              <button
                type="button"
                onclick={() => {
                  if (textMiniEditor) {
                    textMiniEditor.fontSizePt = Math.min(96, Math.round(textMiniEditor.fontSizePt) + 1);
                  }
                }}
                class="w-7 h-7 rounded border border-slate-300 bg-slate-50 hover:bg-slate-100 font-bold"
                title="크기 키우기"
              >
                ＋
              </button>
              <input
                type="range"
                min="8"
                max="48"
                bind:value={textMiniEditor.fontSizePt}
                class="flex-1 accent-ez-red"
              />
            </div>
          </div>

          <!-- Text Color -->
          <div>
            <div class="text-[11px] font-semibold text-slate-500 mb-1">글자 색상</div>
            <div class="flex items-center justify-between gap-1.5">
              <div class="flex items-center gap-1.5">
                {#each TEXT_COLOR_PRESETS as col}
                  <button
                    type="button"
                    onclick={() => {
                      if (textMiniEditor) textMiniEditor.colorHex = col;
                    }}
                    class={`w-5 h-5 rounded-full border transition ${
                      textMiniEditor.colorHex.toUpperCase() === col.toUpperCase()
                        ? 'ring-2 ring-ez-red ring-offset-1 border-white scale-105'
                        : 'border-slate-300 hover:scale-105'
                    }`}
                    style={`background:${col};`}
                    title={col}
                  ></button>
                {/each}
              </div>
              <label
                class="flex items-center gap-1 px-1.5 py-0.5 rounded border border-slate-300 bg-slate-50 hover:bg-slate-100 cursor-pointer text-[10px] font-semibold text-slate-700"
                title="사용자 지정 색상 선택"
              >
                <input
                  type="color"
                  bind:value={textMiniEditor.colorHex}
                  class="w-4 h-4 p-0 border-0 bg-transparent cursor-pointer"
                />
                <span>직접</span>
              </label>
            </div>
          </div>

          <!-- Footer Actions -->
          <div class="pt-1.5 flex items-center justify-between gap-2 border-t border-slate-200">
            <button
              type="button"
              onclick={() => void deleteTextFromMiniEditor()}
              class="px-2 py-1 rounded text-rose-600 hover:bg-rose-50 font-semibold transition"
              title="이 텍스트 삭제"
            >
              삭제
            </button>
            <div class="flex items-center gap-1.5">
              <button
                type="button"
                onclick={cancelTextMiniEditor}
                class="px-2.5 py-1 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700 font-semibold"
              >
                취소
              </button>
              <button
                type="button"
                onclick={() => void commitTextMiniEditor()}
                class="px-3 py-1 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold shadow-sm"
              >
                적용
              </button>
            </div>
          </div>
        </div>
      </div>
    {/if}

    <!-- Move Pages Target Position Modal -->
    {#if movePagesModal && activeTab}
      <div class="fixed inset-0 z-[65] bg-black/45 backdrop-blur-[1px] flex items-center justify-center p-4">
        <div
          class="bg-white rounded-lg max-w-sm w-full shadow-2xl border border-ez-line overflow-hidden text-xs"
          role="dialog"
          aria-modal="true"
          aria-label="페이지 이동"
        >
          <div class="px-4 py-2.5 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between">
            <div class="flex items-center gap-2 font-bold text-slate-900 text-sm">
              <span class="text-ez-red">↕</span>
              <span>페이지 이동</span>
              <span class="px-1.5 py-0.5 rounded bg-white border border-slate-200 text-[11px] font-semibold text-slate-600">
                {movePagesModal.nodeIds.length}페이지 선택
              </span>
            </div>
            <button
              type="button"
              onclick={() => (movePagesModal = null)}
              class="text-slate-400 hover:text-slate-700 text-base leading-none"
              title="닫기 (ESC)"
            >
              ×
            </button>
          </div>

          <form
            class="p-4 space-y-3"
            onsubmit={(e) => {
              e.preventDefault();
              void submitMovePagesModal();
            }}
          >
            <div class="flex items-center gap-2">
              <button
                type="button"
                onclick={() => {
                  if (!movePagesModal) return;
                  movePagesModal.targetPageVal = 1;
                  movePagesModal.position = 'before';
                }}
                class="flex-1 py-1.5 rounded border border-slate-300 bg-slate-50 hover:bg-ez-soft font-semibold text-slate-700"
              >
                ⤒ 맨 앞 (1p 앞)
              </button>
              <button
                type="button"
                onclick={() => {
                  if (!movePagesModal || !activeTab) return;
                  movePagesModal.targetPageVal = activeTab.pages.length;
                  movePagesModal.position = 'after';
                }}
                class="flex-1 py-1.5 rounded border border-slate-300 bg-slate-50 hover:bg-ez-soft font-semibold text-slate-700"
              >
                ⤓ 맨 뒤 ({activeTab.pages.length}p 뒤)
              </button>
            </div>

            <div class="space-y-1.5">
              <div class="text-[11px] font-semibold text-slate-600">이동할 기준 페이지 (1 ~ {activeTab.pages.length})</div>
              <div class="flex items-center gap-2">
                <input
                  bind:this={movePagesInputEl}
                  type="number"
                  min="1"
                  max={activeTab.pages.length}
                  bind:value={movePagesModal.targetPageVal}
                  class="w-20 h-8 px-2 rounded border border-slate-300 text-center font-bold text-slate-900 tabular-nums focus:outline-none focus:border-ez-red focus:ring-1 focus:ring-ez-red"
                />
                <span class="text-slate-600 font-semibold">페이지의</span>
                <div class="flex-1 grid grid-cols-2 gap-1">
                  <button
                    type="button"
                    onclick={() => {
                      if (movePagesModal) movePagesModal.position = 'before';
                    }}
                    class={`py-1.5 rounded border font-bold transition ${
                      movePagesModal.position === 'before'
                        ? 'bg-ez-red border-ez-red text-white'
                        : 'bg-white border-slate-300 text-slate-700 hover:bg-slate-50'
                    }`}
                  >
                    앞으로
                  </button>
                  <button
                    type="button"
                    onclick={() => {
                      if (movePagesModal) movePagesModal.position = 'after';
                    }}
                    class={`py-1.5 rounded border font-bold transition ${
                      movePagesModal.position === 'after'
                        ? 'bg-ez-red border-ez-red text-white'
                        : 'bg-white border-slate-300 text-slate-700 hover:bg-slate-50'
                    }`}
                  >
                    뒤로
                  </button>
                </div>
              </div>
            </div>

            <div class="px-2.5 py-1.5 rounded bg-slate-50 border border-slate-200 text-[11px] text-slate-600">
              선택한 <strong class="text-slate-900">{movePagesModal.nodeIds.length}페이지</strong>를
              <strong class="text-ez-red">
                {Math.max(1, Math.min(activeTab.pages.length, Math.floor(Number(movePagesModal.targetPageVal) || 1)))}페이지 {movePagesModal.position === 'before' ? '앞' : '뒤'}
              </strong>로 이동합니다.
            </div>

            <div class="pt-1 flex justify-end gap-2">
              <button
                type="button"
                onclick={() => (movePagesModal = null)}
                class="px-3 py-1.5 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700 font-semibold"
              >
                취소
              </button>
              <button
                type="submit"
                class="px-4 py-1.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold"
              >
                이동 적용
              </button>
            </div>
          </form>
        </div>
      </div>
    {/if}

    <!-- Floating Tab Tear-Off Ghost Pill (GPU-composited, zero reflow while dragging outside tab strip) -->
    {#if detachingTab}
      {@const pillX = Math.max(12, Math.min(detachingTab.x - 95, windowWidthPx - 252))}
      {@const pillY = Math.max(12, Math.min(detachingTab.y + 14, viewportHeightPx))}
      <div
        class="fixed top-0 left-0 z-[95] pointer-events-none select-none will-change-transform"
        style={`transform: translate3d(${Math.round(pillX)}px, ${Math.round(pillY)}px, 0);`}
      >
        <div class="px-3 py-2 rounded-lg bg-[#181B20]/95 text-white border border-ez-red/80 shadow-2xl flex items-center gap-2 max-w-[240px]">
          <span class="text-sm shrink-0">🪟</span>
          <div class="min-w-0">
            <div class="text-[11px] font-bold truncate">{detachingTab.title}</div>
            <div class="text-[10px] text-rose-300 font-semibold">놓으면 새 창 뷰어로 열기</div>
          </div>
        </div>
      </div>
    {/if}

    <!-- Tab Bar Right-Click Context Menu -->
    {#if tabContextMenu}
      <div
        class="fixed z-[85] min-w-[192px] bg-white border border-ez-line shadow-2xl rounded-md py-1 text-xs text-slate-800"
        style={`left: ${tabContextMenu.x}px; top: ${tabContextMenu.y}px;`}
        onmousedown={(e) => e.stopPropagation()}
        role="menu"
        tabindex="-1"
      >
        <div class="px-3 py-1 text-[10px] font-bold text-slate-400 border-b border-slate-100 truncate max-w-[220px]">
          {tabContextMenu.title}
        </div>
        <button
          type="button"
          onclick={() => tabContextMenu && void detachTabToNewWindow(tabContextMenu.tabId, false)}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-3 font-semibold text-slate-900"
        >
          <span>↗ 새 창으로 분리</span>
        </button>
        <button
          type="button"
          onclick={() => void handleOpenNewWindow()}
          class="w-full px-3 py-1.5 text-left hover:bg-ez-soft flex items-center justify-between gap-3"
        >
          <span>🪟 빈 새 창 열기</span>
          <span class="text-[10px] text-slate-400 font-mono">{settings.shortcuts.newWindow}</span>
        </button>
        <div class="my-1 border-t border-slate-200"></div>
        <button
          type="button"
          onclick={() => {
            const id = tabContextMenu?.tabId;
            tabContextMenu = null;
            if (id) void requestCloseTab(id);
          }}
          class="w-full px-3 py-1.5 text-left hover:bg-rose-50 text-rose-700 flex items-center justify-between gap-3"
        >
          <span>✕ 탭 닫기</span>
          <span class="text-[10px] text-slate-400 font-mono">{settings.shortcuts.closeTab}</span>
        </button>
      </div>
    {/if}

    <!-- Unsaved Changes Confirmation Modal (App Exit, Window Close & Dirty Tab Close) -->
    {#if unsavedPrompt}
      <div class="fixed inset-0 z-[70] bg-black/50 backdrop-blur-[1px] flex items-center justify-center p-4">
        <div
          class="bg-white rounded-lg max-w-md w-full shadow-2xl border border-ez-line overflow-hidden text-xs"
          role="alertdialog"
          aria-modal="true"
          aria-label="변경 사항 저장 확인"
        >
          <div class="px-5 py-3 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between">
            <div class="flex items-center gap-2">
              <span class="w-5 h-5 rounded-sm bg-ez-red text-white font-bold flex items-center justify-center">💾</span>
              <h2 class="text-sm font-bold text-slate-900">
                {unsavedPrompt.mode === 'quit_app'
                  ? '종료하기 전에 변경 사항을 저장할까요?'
                  : unsavedPrompt.mode === 'close_window'
                    ? '창을 닫기 전에 변경 사항을 저장할까요?'
                    : '탭을 닫기 전에 변경 사항을 저장할까요?'}
              </h2>
            </div>
            <button
              type="button"
              disabled={savingBeforeClose}
              onclick={() => (unsavedPrompt = null)}
              class="text-slate-400 hover:text-slate-700 text-base leading-none disabled:opacity-40"
              title="취소 (ESC)"
            >
              ×
            </button>
          </div>

          <div class="p-5 space-y-3">
            <p class="text-slate-700 leading-relaxed">
              저장되지 않은 수정 문서가 <strong>{unsavedPrompt.tabs.length}개</strong> 있습니다.
              저장하지 않고 {unsavedPrompt.mode === 'quit_app' ? '종료하면' : '닫으면'} 수정한 증거번호·도장·페이지 편집 내용이 사라집니다.
            </p>
            <div class="max-h-36 overflow-y-auto thin-scroll rounded border border-slate-200 bg-slate-50 divide-y divide-slate-200">
              {#each unsavedPrompt.tabs as dTab (dTab.id)}
                <div class="px-3 py-1.5 flex items-center justify-between gap-2">
                  <div class="flex items-center gap-1.5 min-w-0">
                    <span class="w-1.5 h-1.5 rounded-full bg-amber-500 shrink-0"></span>
                    <span class="font-semibold text-slate-800 truncate">{dTab.title}</span>
                    <span class="text-[10px] text-slate-400 shrink-0 tabular-nums">({dTab.pages.length}p)</span>
                  </div>
                  <span class="text-[10px] text-slate-500 shrink-0">
                    {dTab.savePath ? '기존 PDF에 저장' : '저장 위치 선택'}
                  </span>
                </div>
              {/each}
            </div>
          </div>

          <div class="px-5 py-3 bg-[#F4F5F7] border-t border-ez-line flex items-center justify-between gap-2">
            <button
              type="button"
              disabled={savingBeforeClose}
              onclick={() => void handleUnsavedDiscardAndProceed()}
              class="px-3 py-1.5 rounded border border-rose-300 bg-white hover:bg-rose-50 text-rose-700 font-semibold disabled:opacity-40"
            >
              저장 안 함
            </button>
            <div class="flex items-center gap-2">
              <button
                type="button"
                disabled={savingBeforeClose}
                onclick={() => (unsavedPrompt = null)}
                class="px-3 py-1.5 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700 font-semibold disabled:opacity-40"
              >
                취소
              </button>
              <button
                type="button"
                disabled={savingBeforeClose}
                onclick={() => void handleUnsavedSaveAndProceed()}
                class="px-4 py-1.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold disabled:opacity-50"
              >
                {savingBeforeClose
                  ? '저장 중...'
                  : unsavedPrompt.mode === 'quit_app'
                    ? '저장 후 종료'
                    : '저장 후 닫기'}
              </button>
            </div>
          </div>
        </div>
      </div>
    {/if}
  </div>

  <!-- ==================== 4. ICONIC ezPDF 3.0 CRIMSON-RED BOTTOM STATUS BAR ==================== -->
  <footer class="min-h-[28px] px-3 py-0.5 bg-ez-red text-white flex items-center justify-between gap-3 ui-text-sm shrink-0">
    <div class="flex items-center gap-2 min-w-0 truncate">
      {#if activeTab?.siblingImageNav && activeTab.pages.length === 1}
        <span class="px-1.5 py-0.2 rounded bg-white/20 font-bold shrink-0">
          🖼 폴더 그림 {activeTab.siblingImageNav.currentIndex + 1} / {activeTab.siblingImageNav.totalCount} (←/→ · Del 삭제)
        </span>
        <span class="font-semibold truncate">{activeTab.title}</span>
      {:else if activePage}
        <span class="font-semibold truncate">{activePage.sourceName}</span>
        <span class="opacity-85 hidden sm:inline">· {activePage.conversionLabel}</span>
        <span class="opacity-75 hidden md:inline">· {Math.round(activePage.widthPt)}×{Math.round(activePage.heightPt)}pt</span>
      {:else}
        <span class="opacity-90">준비됨 · 이미지 A4 {(settings.imageMarginMm / 10).toFixed(1)}cm · 설정 {settings.shortcuts.openSettings} · {activeTab ? '탭 닫기' : '트레이로 최소화'} {settings.shortcuts.closeTab}</span>
      {/if}
    </div>

    <div class="flex items-center gap-2.5 shrink-0">
      <!-- Page Jumper or Sibling Image Jumper -->
      {#if activeTab?.siblingImageNav && activeTab.pages.length === 1}
        <div class="flex items-center gap-1">
          <button onclick={() => handleNavigateSiblingImage(-1)} class="px-1.5 rounded hover:bg-white/20 font-bold" title="이전 그림 (←)">◀ 이전</button>
          <span class="tabular-nums font-semibold px-1">{activeTab.siblingImageNav.currentIndex + 1} / {activeTab.siblingImageNav.totalCount}</span>
          <button onclick={() => handleNavigateSiblingImage(1)} class="px-1.5 rounded hover:bg-white/20 font-bold" title="다음 그림 (→)">다음 ▶</button>
          <button
            onclick={handleDeleteCurrentImageFile}
            disabled={deletingImageFile}
            class="ml-1 px-1.5 rounded bg-black/25 hover:bg-rose-800/80 disabled:opacity-40 font-bold transition"
            title="현재 이미지 파일 휴지통으로 삭제 (Delete)"
          >
            🗑 삭제
          </button>
        </div>
      {:else}
        <div class="flex items-center gap-1">
          <button onclick={() => jumpToPage(1)} disabled={!activeTab || selectedPageIdx === 0} class="px-1 rounded hover:bg-white/20 disabled:opacity-35" title="첫 페이지">⏮</button>
          <button onclick={() => stepSpread(-1)} disabled={!canStepPrev} class="px-1 rounded hover:bg-white/20 disabled:opacity-35" title={pagesPerSpread > 1 ? `이전 ${pagesPerSpread}페이지 (← / PageUp)` : '이전 페이지 (← / PageUp)'}>◀</button>
          <input type="text" bind:value={pageInputText} onkeydown={(e) => e.key === 'Enter' && commitPageInput()} onblur={commitPageInput} class="w-10 h-4 text-center text-[11px] text-slate-900 bg-white rounded-sm font-semibold focus:outline-none" />
          <span class="tabular-nums opacity-95">/ {activeTab?.pages.length ?? 0}</span>
          {#if !settings.continuousScroll && viewMode !== 'grid' && currentSpreadPages.length > 1}
            <span class="tabular-nums opacity-80 text-[10px]">({currentSpreadPages[0].idx + 1}-{currentSpreadPages[currentSpreadPages.length - 1].idx + 1})</span>
          {/if}
          <button onclick={() => stepSpread(1)} disabled={!canStepNext} class="px-1 rounded hover:bg-white/20 disabled:opacity-35" title={pagesPerSpread > 1 ? `다음 ${pagesPerSpread}페이지 (→ / PageDown)` : '다음 페이지 (→ / PageDown)'}>▶</button>
          <button onclick={() => activeTab && jumpToPage(activeTab.pages.length)} disabled={!activeTab || selectedPageIdx >= activeTab.pages.length - 1} class="px-1 rounded hover:bg-white/20 disabled:opacity-35" title="마지막 페이지">⏭</button>
        </div>
      {/if}

      <span class="w-px h-3.5 bg-white/30"></span>

      <!-- Quick View Mode Buttons: 1쪽 | 2쪽 | 3쪽 | 연속 토글 | 그리드 -->
      <div class="flex items-center gap-0.5">
        <button onclick={() => setPageViewMode('single')} class={`px-1.5 h-5 rounded-sm font-bold transition ${viewMode === 'single' ? 'bg-white/25' : 'hover:bg-white/15 opacity-85'}`} title={`1페이지 보기 (${settings.shortcuts.view1Page})`}>1</button>
        <button onclick={() => setPageViewMode('two_page')} class={`px-1.5 h-5 rounded-sm font-bold transition ${viewMode === 'two_page' ? 'bg-white/25' : 'hover:bg-white/15 opacity-85'}`} title={`2페이지 나란히 보기 (${settings.shortcuts.view2Page})`}>2</button>
        <button onclick={() => setPageViewMode('three_page')} class={`px-1.5 h-5 rounded-sm font-bold transition ${viewMode === 'three_page' ? 'bg-white/25' : 'hover:bg-white/15 opacity-85'}`} title={`3페이지 나란히 보기 (${settings.shortcuts.view3Page})`}>3</button>
        <button
          onclick={() => setContinuousScroll(!continuousShown)}
          class={`px-1.5 h-5 rounded-sm flex items-center gap-1 transition text-[10px] font-bold ${continuousShown ? 'bg-white/30 text-white ring-1 ring-white/50' : 'hover:bg-white/15 opacity-80'}`}
          aria-pressed={continuousShown}
          title={continuousShown ? '연속해서 넘기기 켜짐 (클릭하면 화면 단위로 넘기기)' : '연속해서 넘기기'}
        >
          <span>☰</span><span>연속</span>
        </button>
        <button onclick={() => (viewMode = 'grid')} class={`w-6 h-5 rounded-sm flex items-center justify-center transition ${viewMode === 'grid' ? 'bg-white/25 font-bold' : 'hover:bg-white/15 opacity-85'}`} title="썸네일 그리드 보기">⊞</button>
        {#if showImageInfoEligible}
          <button
            onclick={() => (showImageInfoPane = !showImageInfoPane)}
            class={`px-1.5 h-5 rounded-sm flex items-center gap-1 transition text-[10px] font-bold ${showImageInfoPane ? 'bg-white/30 text-white ring-1 ring-white/50' : 'hover:bg-white/15 opacity-80'}`}
            aria-pressed={showImageInfoPane}
            title={showImageInfoPane ? '오른쪽 이미지 정보 패널 숨기기' : '오른쪽 이미지 정보 패널 보이기'}
          >
            <span>ℹ</span><span>정보</span>
          </button>
        {/if}
      </div>

      <span class="w-px h-3.5 bg-white/30"></span>

      <!-- Zoom Slider (50% ~ 400%) -->
      <div class="flex items-center gap-1.5">
        <button onclick={() => (zoomPct = 100)} class="w-10 text-right tabular-nums hover:underline font-semibold" title="클릭해 화면 너비 맞춤(100%)으로 초기화">{zoomPct}%</button>
        <button onclick={() => (zoomPct = Math.max(MIN_ZOOM_PCT, zoomPct - (zoomPct > 200 ? 20 : 10)))} class="w-4 h-4 rounded hover:bg-white/20 flex items-center justify-center font-bold" title="문서 축소 (Ctrl+휠)">−</button>
        <input type="range" min={MIN_ZOOM_PCT} max={MAX_ZOOM_PCT} step="5" bind:value={zoomPct} class="ez-slider w-24 cursor-pointer" title={`문서 배율 조절 (${MIN_ZOOM_PCT}% ~ ${MAX_ZOOM_PCT}%)`} />
        <button onclick={() => (zoomPct = Math.min(MAX_ZOOM_PCT, zoomPct + (zoomPct >= 200 ? 20 : 10)))} class="w-4 h-4 rounded hover:bg-white/20 flex items-center justify-center font-bold" title="문서 확대 (Ctrl+휠)">+</button>
      </div>
    </div>
  </footer>

  <!-- The page held with the mouse, with the number of pages that move along with it -->
  {#if activeTab && pageDrag}
    {@const held = activeTab.pages.find((p) => p.nodeId === pageDrag?.heldId)}
    {#if held}
      <div
        class="fixed z-[80] w-16 bg-white border border-ez-red shadow-xl pointer-events-none"
        style={`left: ${pageDragMouse.x + 14}px; top: ${pageDragMouse.y + 10}px; height: ${pageHeightPx(held, 64)}px;`}
      >
        {#if snapshot.capabilities.pdfiumAvailable && isTauri()}
          <img src={pageRenderUrl(activeTab.id, held.nodeId, 200, held.rotation, pageMosaicKey(held))} alt="" class="w-full h-full block" />
        {/if}
        {#if pageDrag.nodeIds.size > 1}
          <span class="absolute -top-2.5 -right-2.5 min-w-5 h-5 px-1 rounded-full bg-ez-red text-white text-[11px] font-bold flex items-center justify-center shadow">{pageDrag.nodeIds.size}</span>
        {/if}
      </div>
    {/if}
  {/if}
</div>
