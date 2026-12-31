<script lang="ts">
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  import { api, isTauri, pageRenderUrl, stampImageUrl } from './api';
  import { textFontCss } from './textFonts';
  import type {
    CorporateFooter,
    DocumentTab,
    PageNode,
    PrinterInfo,
    PrintProgress,
  } from './types';

  let {
    open = $bindable(false),
    tab,
    currentPageIdx = 0,
    selectedPageIndices = [],
    includeBriefDefault = true,
    corporateFooter,
    pdfiumAvailable = false,
    onNotify,
  }: {
    open: boolean;
    tab: DocumentTab | null;
    currentPageIdx: number;
    selectedPageIndices: number[];
    includeBriefDefault: boolean;
    corporateFooter: CorporateFooter;
    pdfiumAvailable: boolean;
    onNotify: (msg: string, isError?: boolean) => void;
  } = $props();

  type NupValue = 1 | 2 | 4 | 6 | 9 | 16;
  type DuplexChoice = 'driver' | 'simplex' | 'long_edge' | 'short_edge' | 'manual';

  let printers = $state<PrinterInfo[]>([]);
  let loadingPrinters = $state(false);
  let selectedPrinter = $state('');
  let devmodeB64 = $state<string | null>(null);
  let driverCustomApplied = $state(false);
  let openingProps = $state(false);

  // Page selection
  let rangeMode = $state<'all' | 'current' | 'selected' | 'pick' | 'custom'>('all');
  let customRangeExpr = $state('');
  let pickedPages = $state<number[]>([]);
  let lastPickedAnchor = $state<number | null>(null);
  let parity = $state<'all' | 'odd' | 'even'>('all');

  // Print layout & N-Up
  let copies = $state(1);
  let collate = $state(true);
  let orientation = $state<'auto' | 'portrait' | 'landscape'>('auto');
  let scaleMode = $state<'fit' | 'shrink' | 'actual'>('fit');
  let grayscale = $state(false);
  let pagesPerSheet = $state<NupValue>(1);
  let nupOrder = $state<'horizontal' | 'vertical'>('horizontal');
  let nupBorder = $state(false);

  // Duplex (Hardware & Guided Manual Duplex)
  let duplex = $state<DuplexChoice>('driver');
  let manualReverseBack = $state(true);
  let manualDuplexStage = $state<'idle' | 'awaiting_back'>('idle');

  let includeBrief = $state(true);
  let includeFooter = $state(true);

  let previewSheetCursor = $state(0);
  let printing = $state(false);
  let printProgress = $state<PrintProgress | null>(null);

  const briefCount = $derived(tab ? tab.pages.filter((p) => p.role === 'brief').length : 0);
  const footerConfigured = $derived(
    Boolean(
      corporateFooter.enabled &&
        (corporateFooter.firmName.trim() ||
          corporateFooter.address.trim() ||
          corporateFooter.contact.trim()),
    ),
  );

  const selectedPrinterInfo = $derived(
    printers.find((p) => p.name === selectedPrinter) ?? null,
  );

  const pickedSet = $derived(new Set(pickedPages));

  function parseRangeExpression(
    expr: string,
    maxPages: number,
  ): { indices: number[]; error: string | null } {
    const clean = expr.trim();
    if (!clean) return { indices: [], error: '예: 1-3, 5, 8-10 형식으로 입력하세요.' };
    const out: number[] = [];
    for (const raw of clean.split(',')) {
      const part = raw.trim();
      if (!part) continue;
      if (part.includes('-')) {
        const pieces = part.split('-');
        if (pieces.length !== 2) return { indices: [], error: `잘못된 범위 형식: ${part}` };
        const a = Number(pieces[0].trim());
        const b = Number(pieces[1].trim());
        if (!Number.isInteger(a) || !Number.isInteger(b) || a < 1 || b < 1 || a > b || b > maxPages) {
          return { indices: [], error: `유효 범위(1~${maxPages})를 벗어났습니다: ${part}` };
        }
        for (let p = a; p <= b; p++) {
          if (!out.includes(p - 1)) out.push(p - 1);
        }
      } else {
        const p = Number(part);
        if (!Number.isInteger(p) || p < 1 || p > maxPages) {
          return { indices: [], error: `유효 범위(1~${maxPages})를 벗어났습니다: ${part}` };
        }
        if (!out.includes(p - 1)) out.push(p - 1);
      }
    }
    if (out.length === 0) return { indices: [], error: '인쇄할 페이지를 입력하세요.' };
    return { indices: out, error: null };
  }

  const resolvedRange = $derived.by(() => {
    if (!tab || tab.pages.length === 0) {
      return { indices: [] as number[], error: '인쇄할 페이지가 없습니다.' };
    }
    const total = tab.pages.length;
    let base: number[] = [];
    let error: string | null = null;

    if (rangeMode === 'current') {
      const clamped = Math.max(0, Math.min(total - 1, currentPageIdx));
      base = [clamped];
    } else if (rangeMode === 'selected' && selectedPageIndices.length > 0) {
      base = selectedPageIndices.filter((i) => i >= 0 && i < total);
    } else if (rangeMode === 'pick') {
      base = [...pickedPages].filter((i) => i >= 0 && i < total).sort((a, b) => a - b);
      if (base.length === 0) {
        error = '출력할 페이지를 하나 이상 클릭해 선택하세요.';
      }
    } else if (rangeMode === 'custom') {
      const parsed = parseRangeExpression(customRangeExpr, total);
      base = parsed.indices;
      error = parsed.error;
    } else {
      base = tab.pages.map((_, idx) => idx);
    }

    if (!includeBrief) {
      base = base.filter((idx) => tab.pages[idx]?.role !== 'brief');
    }
    if (parity === 'odd') {
      base = base.filter((idx) => (idx + 1) % 2 === 1);
    } else if (parity === 'even') {
      base = base.filter((idx) => (idx + 1) % 2 === 0);
    }
    if (!error && base.length === 0) {
      error = '선택한 조건에 해당하는 인쇄 페이지가 없습니다.';
    }
    return { indices: base, error };
  });

  // Group resolved pages into physical sheets based on pagesPerSheet (N-Up)
  const previewSheets = $derived.by(() => {
    const indices = resolvedRange.indices;
    const sheets: number[][] = [];
    const nup = pagesPerSheet;
    for (let i = 0; i < indices.length; i += nup) {
      sheets.push(indices.slice(i, i + nup));
    }
    return sheets;
  });

  const activeSheetPageIndices = $derived<number[]>(
    previewSheets.length > 0
      ? (previewSheets[Math.min(previewSheetCursor, previewSheets.length - 1)] ?? [])
      : [],
  );

  const activeLeadPage = $derived<PageNode | null>(
    tab && activeSheetPageIndices.length > 0
      ? (tab.pages[activeSheetPageIndices[0]] ?? null)
      : null,
  );

  function computeNupGrid(nup: NupValue, sheetLandscape: boolean): { cols: number; rows: number } {
    switch (nup) {
      case 2:
        return sheetLandscape ? { cols: 2, rows: 1 } : { cols: 1, rows: 2 };
      case 4:
        return { cols: 2, rows: 2 };
      case 6:
        return sheetLandscape ? { cols: 3, rows: 2 } : { cols: 2, rows: 3 };
      case 9:
        return { cols: 3, rows: 3 };
      case 16:
        return { cols: 4, rows: 4 };
      default:
        return { cols: 1, rows: 1 };
    }
  }

  const previewPaperLandscape = $derived.by(() => {
    if (orientation === 'landscape') return true;
    if (orientation === 'portrait') return false;
    if (!activeLeadPage) return pagesPerSheet === 2 || pagesPerSheet === 6;
    const effW =
      activeLeadPage.rotation % 180 === 90 ? activeLeadPage.heightPt : activeLeadPage.widthPt;
    const effH =
      activeLeadPage.rotation % 180 === 90 ? activeLeadPage.widthPt : activeLeadPage.heightPt;
    const pageLandscape = effW > effH;
    // Matches win_print::choose_sheet_landscape exactly
    if (pagesPerSheet === 2 || pagesPerSheet === 6) {
      return !pageLandscape;
    }
    return pageLandscape;
  });

  const previewGrid = $derived(computeNupGrid(pagesPerSheet, previewPaperLandscape));

  // Build slot array (cols * rows) honoring horizontal vs vertical order
  const previewGridCells = $derived.by(() => {
    const { cols, rows } = previewGrid;
    const totalSlots = cols * rows;
    const cells: Array<{ pageIdx: number | null; page: PageNode | null }> = Array.from(
      { length: totalSlots },
      () => ({ pageIdx: null, page: null }),
    );
    if (!tab) return cells;
    activeSheetPageIndices.forEach((pIdx, slotIdx) => {
      const col = nupOrder === 'vertical' ? Math.floor(slotIdx / rows) : slotIdx % cols;
      const row = nupOrder === 'vertical' ? slotIdx % rows : Math.floor(slotIdx / cols);
      const gridPos = row * cols + col;
      if (gridPos >= 0 && gridPos < totalSlots) {
        cells[gridPos] = { pageIdx: pIdx, page: tab.pages[pIdx] ?? null };
      }
    });
    return cells;
  });

  const totalSheetsPerCopy = $derived(previewSheets.length);
  const manualOddSheetCount = $derived(Math.ceil(totalSheetsPerCopy / 2));
  const manualEvenSheetCount = $derived(Math.floor(totalSheetsPerCopy / 2));
  const effectivePaperCountPerCopy = $derived(
    duplex === 'long_edge' || duplex === 'short_edge' || duplex === 'manual'
      ? Math.ceil(totalSheetsPerCopy / 2)
      : totalSheetsPerCopy,
  );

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

  function togglePickPage(idx: number, e?: MouseEvent) {
    if (!tab) return;
    if (e?.shiftKey && lastPickedAnchor !== null) {
      const lo = Math.min(lastPickedAnchor, idx);
      const hi = Math.max(lastPickedAnchor, idx);
      const next = new Set(pickedPages);
      const shouldAdd = !next.has(idx);
      for (let i = lo; i <= hi; i++) {
        if (shouldAdd) next.add(i);
        else next.delete(i);
      }
      pickedPages = Array.from(next).sort((a, b) => a - b);
    } else {
      const next = new Set(pickedPages);
      if (next.has(idx)) next.delete(idx);
      else next.add(idx);
      pickedPages = Array.from(next).sort((a, b) => a - b);
      lastPickedAnchor = idx;
    }
    manualDuplexStage = 'idle';
    // Jump preview to the sheet containing this page if selected
    const sheetIdx = previewSheets.findIndex((s) => s.includes(idx));
    if (sheetIdx >= 0) previewSheetCursor = sheetIdx;
  }

  function setPickQuick(kind: 'all' | 'none' | 'odd' | 'even' | 'invert') {
    if (!tab) return;
    const total = tab.pages.length;
    if (kind === 'all') {
      pickedPages = Array.from({ length: total }, (_, i) => i);
    } else if (kind === 'none') {
      pickedPages = [];
    } else if (kind === 'odd') {
      pickedPages = Array.from({ length: total }, (_, i) => i).filter((i) => (i + 1) % 2 === 1);
    } else if (kind === 'even') {
      pickedPages = Array.from({ length: total }, (_, i) => i).filter((i) => (i + 1) % 2 === 0);
    } else {
      const cur = new Set(pickedPages);
      pickedPages = Array.from({ length: total }, (_, i) => i).filter((i) => !cur.has(i));
    }
    lastPickedAnchor = null;
    manualDuplexStage = 'idle';
  }

  async function refreshPrinters() {
    if (!isTauri()) return;
    loadingPrinters = true;
    try {
      const list = await api.listPrinters();
      printers = list;
      if (list.length > 0 && !list.some((p) => p.name === selectedPrinter)) {
        const def = list.find((p) => p.isDefault) ?? list[0];
        selectedPrinter = def.name;
        devmodeB64 = null;
        driverCustomApplied = false;
      }
    } catch (e) {
      onNotify(`프린터 목록 조회 실패: ${e}`, true);
    } finally {
      loadingPrinters = false;
    }
  }

  $effect(() => {
    if (!open) return;
    includeBrief = includeBriefDefault;
    includeFooter = footerConfigured;
    previewSheetCursor = 0;
    printProgress = null;
    manualDuplexStage = 'idle';
    if (rangeMode === 'selected' && selectedPageIndices.length <= 1) {
      rangeMode = 'all';
    }
    if (tab && tab.pages.length > 0) {
      if (!customRangeExpr.trim()) {
        customRangeExpr = tab.pages.length === 1 ? '1' : `1-${tab.pages.length}`;
      }
      pickedPages =
        selectedPageIndices.length > 1
          ? [...selectedPageIndices].filter((i) => i >= 0 && i < tab.pages.length)
          : tab.pages.map((_, idx) => idx);
      lastPickedAnchor = null;
    } else {
      pickedPages = [];
    }
    void refreshPrinters();
  });

  $effect(() => {
    const len = previewSheets.length;
    if (len === 0) {
      previewSheetCursor = 0;
    } else if (previewSheetCursor >= len) {
      previewSheetCursor = len - 1;
    }
  });

  $effect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !printing) {
        e.preventDefault();
        open = false;
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  });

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
      if (cleanSub) tokens.push('의', cleanSub);
    }
    return tokens;
  }

  async function handleOpenDriverProperties() {
    if (!selectedPrinter || !isTauri() || openingProps) return;
    openingProps = true;
    try {
      const res = await api.openPrinterProperties(selectedPrinter, devmodeB64);
      if (res) {
        devmodeB64 = res.devmodeB64;
        driverCustomApplied = true;
        if (res.orientation === 'landscape' || res.orientation === 'portrait') {
          orientation = res.orientation;
        }
        if (
          res.duplex === 'simplex' ||
          res.duplex === 'long_edge' ||
          res.duplex === 'short_edge' ||
          res.duplex === 'driver'
        ) {
          duplex = res.duplex;
          manualDuplexStage = 'idle';
        }
        grayscale = res.grayscale;
        if (res.copies >= 1 && res.copies <= 99) {
          copies = res.copies;
        }
        onNotify(`"${selectedPrinter}" 프린터 속성을 적용했습니다.`);
      }
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      openingProps = false;
    }
  }

  async function executePrintPass(opts: {
    duplexArg: 'driver' | 'simplex' | 'long_edge' | 'short_edge';
    sheetSubset: 'all' | 'odd' | 'even';
    reverseSheets: boolean;
    labelPrefix?: string;
  }) {
    if (!tab || printing || !isTauri()) return null;
    if (!selectedPrinter) {
      onNotify('인쇄할 프린터를 선택해 주세요.', true);
      return null;
    }
    if (resolvedRange.error || resolvedRange.indices.length === 0) {
      onNotify(resolvedRange.error ?? '인쇄할 페이지가 없습니다.', true);
      return null;
    }

    printing = true;
    const safeCopies = Math.max(1, Math.min(99, Math.floor(Number(copies) || 1)));
    printProgress = {
      current: 0,
      total: resolvedRange.indices.length * safeCopies,
      message: `${opts.labelPrefix ?? ''}인쇄 문서 생성 중...`,
    };

    let unlisten: (() => void) | null = null;
    try {
      unlisten = await getCurrentWebviewWindow().listen<PrintProgress>(
        'superpdf://print-progress',
        (ev) => {
          printProgress = {
            ...ev.payload,
            message: `${opts.labelPrefix ?? ''}${ev.payload.message}`,
          };
        },
      );
      const report = await api.printTab({
        tabId: tab.id,
        pageIndices: resolvedRange.indices,
        printerName: selectedPrinter,
        copies: safeCopies,
        collate,
        orientation,
        scaleMode,
        grayscale,
        duplex: opts.duplexArg,
        pagesPerSheet,
        nupOrder,
        nupBorder,
        sheetSubset: opts.sheetSubset,
        reverseSheets: opts.reverseSheets,
        devmodeB64,
        corporateFooter: includeFooter && footerConfigured ? corporateFooter : null,
      });
      return report;
    } catch (e) {
      const msg = String(e);
      if (msg.includes('취소')) {
        onNotify('인쇄가 취소되었습니다.');
      } else {
        onNotify(`인쇄 실패: ${msg}`, true);
      }
      return null;
    } finally {
      unlisten?.();
      printing = false;
      printProgress = null;
    }
  }

  async function handleStartPrint() {
    if (duplex === 'manual' && totalSheetsPerCopy >= 2) {
      if (manualDuplexStage === 'idle') {
        const report = await executePrintPass({
          duplexArg: 'simplex',
          sheetSubset: 'odd',
          reverseSheets: false,
          labelPrefix: '[수동 양면 1단계·앞면] ',
        });
        if (report) {
          manualDuplexStage = 'awaiting_back';
          onNotify(
            `수동 양면 1단계(앞면 ${report.printedSheets}매) 전송 완료 — 용지를 뒤집어 넣은 뒤 2단계(뒷면)를 눌러주세요.`,
          );
        }
        return;
      } else {
        const report = await executePrintPass({
          duplexArg: 'simplex',
          sheetSubset: 'even',
          reverseSheets: manualReverseBack,
          labelPrefix: '[수동 양면 2단계·뒷면] ',
        });
        if (report) {
          manualDuplexStage = 'idle';
          onNotify(
            `수동 양면 인쇄 완료: "${report.printerName}" (뒷면 ${report.printedSheets}매 · ${(report.elapsedMs / 1000).toFixed(1)}초)`,
          );
          open = false;
        }
        return;
      }
    }

    const duplexArg = duplex === 'manual' ? 'simplex' : duplex;
    const report = await executePrintPass({
      duplexArg,
      sheetSubset: 'all',
      reverseSheets: false,
    });
    if (report) {
      const nupTag = pagesPerSheet > 1 ? ` · ${pagesPerSheet}쪽 모아찍기` : '';
      onNotify(
        `인쇄 전송 완료: "${report.printerName}" (${report.printedPages}쪽 · ${report.printedSheets}매${nupTag} · ${(report.elapsedMs / 1000).toFixed(1)}초)`,
      );
      open = false;
    }
  }
</script>

{#if open && tab}
  <div class="fixed inset-0 z-[75] bg-black/55 backdrop-blur-[1px] flex items-center justify-center p-4">
    <div
      class="bg-white rounded-lg w-full max-w-5xl h-[min(90vh,760px)] shadow-2xl border border-ez-line overflow-hidden flex flex-col text-xs text-slate-800"
      role="dialog"
      aria-modal="true"
      aria-label="문서 인쇄"
    >
      <!-- Header -->
      <div class="px-5 py-3 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between shrink-0">
        <div class="flex items-center gap-2 min-w-0">
          <span class="w-6 h-6 rounded bg-ez-red text-white flex items-center justify-center font-bold text-sm shrink-0">🖨</span>
          <div class="min-w-0">
            <h2 class="text-sm font-bold text-slate-900 truncate">인쇄 — {tab.title}</h2>
            <p class="text-[11px] text-slate-500">
              출력 페이지 선택 · 한 페이지 모아찍기(1~16쪽) · 자동/수동 양면 출력 지원
            </p>
          </div>
        </div>
        <button
          type="button"
          disabled={printing}
          onclick={() => (open = false)}
          class="w-7 h-7 rounded hover:bg-slate-200 text-slate-500 hover:text-slate-900 text-lg leading-none flex items-center justify-center disabled:opacity-40"
          title="닫기 (ESC)"
        >
          ×
        </button>
      </div>

      <!-- Main Split Body: Left WYSIWYG Sheet Preview + Right Print Controls -->
      <div class="flex-1 flex min-h-0 overflow-hidden">
        <!-- LEFT: Content-Only Live Physical Sheet Preview (Supports 1-Up through 16-Up!) -->
        <div class="w-[49%] bg-[#2B2D30] border-r border-slate-700 flex flex-col min-h-0">
          <div class="px-3 py-2 bg-[#232528] border-b border-white/10 flex items-center justify-between text-[11px] text-slate-300 shrink-0 gap-2">
            <span class="flex items-center gap-1.5 truncate">
              <span class="w-2 h-2 rounded-full bg-emerald-400 shrink-0"></span>
              <span class="truncate">
                {pagesPerSheet > 1
                  ? `모아찍기 미리보기 (${pagesPerSheet}쪽/매 · ${previewGrid.cols}×${previewGrid.rows})`
                  : '콘텐츠 영역 인쇄 미리보기'}
              </span>
            </span>
            {#if activeSheetPageIndices.length > 0}
              <span class="text-slate-400 tabular-nums shrink-0">
                {#if activeSheetPageIndices.length === 1}
                  문서 {activeSheetPageIndices[0] + 1}p
                {:else}
                  문서 {activeSheetPageIndices.map((i) => i + 1).join(', ')}p
                {/if}
                · {previewPaperLandscape ? '가로' : '세로'}
              </span>
            {/if}
          </div>

          <div class="flex-1 flex items-center justify-center p-5 overflow-hidden">
            {#if activeSheetPageIndices.length > 0}
              {@const paperW = previewPaperLandscape ? 378 : 272}
              {@const paperH = previewPaperLandscape ? 268 : 384}
              {@const innerPad = pagesPerSheet > 1 ? 10 : scaleMode === 'actual' ? 4 : 12}
              {@const gapPx = pagesPerSheet >= 9 ? 4 : pagesPerSheet > 1 ? 6 : 0}
              {@const availW = paperW - innerPad * 2}
              {@const availH = paperH - innerPad * 2}
              {@const cellW = (availW - gapPx * (previewGrid.cols - 1)) / previewGrid.cols}
              {@const cellH = (availH - gapPx * (previewGrid.rows - 1)) / previewGrid.rows}
              <!-- Simulated Physical Paper Sheet -->
              <div
                class="bg-white shadow-2xl relative overflow-hidden transition-all"
                style={`width: ${paperW}px; height: ${paperH}px; padding: ${innerPad}px; filter: ${grayscale ? 'grayscale(100%)' : 'none'};`}
              >
                <div
                  class="w-full h-full grid"
                  style={`grid-template-columns: repeat(${previewGrid.cols}, minmax(0, 1fr)); grid-template-rows: repeat(${previewGrid.rows}, minmax(0, 1fr)); gap: ${gapPx}px;`}
                >
                  {#each previewGridCells as cell, slotIdx (slotIdx)}
                    <div class="w-full h-full flex items-center justify-center overflow-hidden">
                      {#if cell.page && cell.pageIdx !== null}
                        {@const pg = cell.page}
                        {@const effW = pg.rotation % 180 === 90 ? pg.heightPt : pg.widthPt}
                        {@const effH = pg.rotation % 180 === 90 ? pg.widthPt : pg.heightPt}
                        {@const fitScale = Math.min(cellW / Math.max(1, effW), cellH / Math.max(1, effH))}
                        {@const renderW = effW * fitScale}
                        {@const renderH = effH * fitScale}
                        <div
                          class="relative bg-white overflow-hidden shrink-0"
                          style={`width: ${renderW}px; height: ${renderH}px; ${nupBorder ? 'outline: 1px solid #8c94a0;' : ''}`}
                        >
                          {#if pdfiumAvailable && isTauri()}
                            <img
                              src={pageRenderUrl(
                                tab.id,
                                pg.nodeId,
                                pagesPerSheet >= 6 ? 320 : pagesPerSheet >= 2 ? 480 : 800,
                                pg.rotation,
                                pageMosaicKey(pg),
                              )}
                              alt={`${cell.pageIdx + 1}페이지 미리보기`}
                              class="w-full h-full block select-none pointer-events-none"
                              draggable="false"
                            />
                          {:else}
                            <div class="w-full h-full flex items-center justify-center text-slate-400 text-[10px]">
                              {cell.pageIdx + 1}p
                            </div>
                          {/if}

                          <!-- Preview Overlays (WYSIWYG with real GDI printout) -->
                          {#each pg.layers as layer (layer.id)}
                            {#if layer.kind === 'evidence_stamp'}
                              {@const tokens = evidenceTokens(layer.prefix, layer.number, layer.sub_number)}
                              {@const rightMarginPt = (layer.right_margin_mm * 72) / 25.4}
                              {@const boxWPt = Math.min(46, Math.max(24, layer.font_size_pt * 1.95))}
                              {@const gapPt = (2.0 * 72) / 25.4}
                              {@const rightPx = (rightMarginPt + layer.slot_index * (boxWPt + gapPt)) * fitScale}
                              {@const boxWPx = boxWPt * fitScale}
                              {@const fontPx = Math.max(3.5, layer.font_size_pt * fitScale)}
                              <div
                                class="absolute top-1/2 -translate-y-1/2 bg-white flex flex-col items-center justify-center pointer-events-none"
                                style={`right:${rightPx}px; width:${boxWPx}px; border:${Math.max(0.6, 1.4 * fitScale)}px solid ${layer.color_hex}; color:${layer.color_hex}; padding:${Math.max(1, layer.font_size_pt * 0.45 * fitScale)}px 0.5px; gap:${Math.max(0.4, layer.font_size_pt * 0.16 * fitScale)}px;`}
                              >
                                {#each tokens as tok}
                                  <span
                                    class="font-bold leading-none text-center block"
                                    style={`font-size:${tok.length >= 3 ? fontPx * 0.72 : tok.length === 2 ? fontPx * 0.86 : fontPx}px;`}
                                  >{tok}</span>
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
                                style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%; border:${Math.max(0.8, layer.stroke_pt * fitScale)}px solid ${layer.color_hex};`}
                              ></div>
                            {:else if layer.kind === 'visual_mosaic'}
                              <div
                                class="absolute pointer-events-none"
                                style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%;`}
                              ></div>
                            {:else if layer.kind === 'true_redaction'}
                              <div
                                class="absolute pointer-events-none"
                                style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%; background:${layer.fill_hex};`}
                              ></div>
                            {:else if layer.kind === 'stamp'}
                              <div
                                class="absolute bg-white/95 font-extrabold flex items-center justify-center text-center pointer-events-none"
                                style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%; border:0.8px solid ${layer.color_hex}; color:${layer.color_hex}; font-size:${Math.max(4, layer.h_pct * renderH * 0.45)}px;`}
                              >
                                <span class="truncate px-0.5">{layer.label}</span>
                              </div>
                            {:else if layer.kind === 'image_stamp'}
                              <img
                                src={stampImageUrl(layer.stamp_id)}
                                alt={layer.stamp_name}
                                class="absolute object-contain pointer-events-none"
                                style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%; opacity:${layer.opacity};`}
                              />
                            {:else if layer.kind === 'text_insert'}
                              <div
                                class="absolute whitespace-pre-wrap leading-snug pointer-events-none"
                                style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; color:${layer.color_hex}; font-size:${Math.max(3.5, layer.font_size_pt * fitScale)}px; font-family:${textFontCss(layer.font_family)}; font-weight:${layer.bold ? 700 : 500};`}
                              >
                                {layer.text}
                              </div>
                            {/if}
                          {/each}

                          {#if includeFooter && footerConfigured && (!corporateFooter.applyToBriefOnly || pg.role === 'brief')}
                            {@const footerH = ((corporateFooter.bottomMarginMm * 72) / 25.4) * fitScale}
                            <div
                              class="absolute left-0 right-0 bottom-0 pointer-events-none flex flex-col items-center justify-start px-2 pt-0.5 text-center"
                              style={`height:${footerH}px;`}
                            >
                              <div class="w-full border-t border-slate-300 mb-0.5"></div>
                              {#if corporateFooter.firmName.trim()}
                                <div class="font-bold text-slate-800 leading-tight truncate max-w-full" style={`font-size:${Math.max(3.5, 9 * fitScale)}px;`}>
                                  {corporateFooter.firmName}
                                </div>
                              {/if}
                            </div>
                          {/if}
                        </div>
                      {/if}
                    </div>
                  {/each}
                </div>

                <!-- Duplex front/back visual indicator badge on sheet preview -->
                {#if duplex === 'long_edge' || duplex === 'short_edge' || duplex === 'manual'}
                  <span
                    class="absolute bottom-1.5 right-1.5 px-1.5 py-0.5 rounded bg-slate-900/75 text-white text-[9px] font-bold pointer-events-none"
                  >
                    {(previewSheetCursor + 1) % 2 === 1 ? '앞면' : '뒷면'} · {Math.floor(previewSheetCursor / 2) + 1}장째
                  </span>
                {/if}
              </div>
            {:else}
              <div class="text-slate-400 text-center text-xs px-6">
                {resolvedRange.error ?? '미리볼 페이지가 없습니다.'}
              </div>
            {/if}
          </div>

          <!-- Sheet Preview Pagination Bar -->
          <div class="px-3 py-2 bg-[#232528] border-t border-white/10 flex items-center justify-center gap-2 text-slate-200 shrink-0">
            <button
              type="button"
              disabled={previewSheetCursor <= 0}
              onclick={() => (previewSheetCursor = 0)}
              class="px-1.5 py-0.5 rounded hover:bg-white/15 disabled:opacity-30"
              title="첫 인쇄 용지"
            >⏮</button>
            <button
              type="button"
              disabled={previewSheetCursor <= 0}
              onclick={() => (previewSheetCursor = Math.max(0, previewSheetCursor - 1))}
              class="px-2 py-0.5 rounded hover:bg-white/15 disabled:opacity-30"
            >◀ 이전</button>
            <span class="px-2.5 py-0.5 rounded bg-white/10 font-bold tabular-nums min-w-[92px] text-center">
              {previewSheets.length > 0
                ? `${previewSheetCursor + 1} / ${previewSheets.length}매`
                : '0 / 0매'}
            </span>
            <button
              type="button"
              disabled={previewSheetCursor >= previewSheets.length - 1}
              onclick={() =>
                (previewSheetCursor = Math.min(previewSheets.length - 1, previewSheetCursor + 1))}
              class="px-2 py-0.5 rounded hover:bg-white/15 disabled:opacity-30"
            >다음 ▶</button>
            <button
              type="button"
              disabled={previewSheetCursor >= previewSheets.length - 1}
              onclick={() => (previewSheetCursor = Math.max(0, previewSheets.length - 1))}
              class="px-1.5 py-0.5 rounded hover:bg-white/15 disabled:opacity-30"
              title="마지막 인쇄 용지"
            >⏭</button>
          </div>
        </div>

        <!-- RIGHT: Windows Printer, Page Picker, N-Up, and Duplex Settings -->
        <div class="w-[51%] flex flex-col min-h-0 bg-white">
          <div class="flex-1 overflow-y-auto thin-scroll p-4 space-y-3.5">
            <!-- 1. Printer Selection + Native Windows Properties Dialog -->
            <div class="space-y-1.5">
              <div class="flex items-center justify-between">
                <span class="font-bold text-slate-800">프린터</span>
                <button
                  type="button"
                  disabled={loadingPrinters || printing}
                  onclick={() => void refreshPrinters()}
                  class="text-[11px] text-slate-500 hover:text-ez-red disabled:opacity-40"
                >
                  {loadingPrinters ? '조회 중...' : '↻ 새로고침'}
                </button>
              </div>
              <div class="flex items-center gap-1.5">
                <select
                  bind:value={selectedPrinter}
                  onchange={() => {
                    devmodeB64 = null;
                    driverCustomApplied = false;
                    manualDuplexStage = 'idle';
                  }}
                  disabled={printing || printers.length === 0}
                  class="flex-1 min-w-0 h-8 px-2 rounded border border-slate-300 bg-white font-semibold text-slate-900 focus:outline-none focus:border-ez-red"
                >
                  {#if printers.length === 0}
                    <option value="">설치된 프린터가 없습니다</option>
                  {:else}
                    {#each printers as pr (pr.name)}
                      <option value={pr.name}>
                        {pr.isDefault ? `★ ${pr.name} (기본)` : pr.name}
                      </option>
                    {/each}
                  {/if}
                </select>
                <button
                  type="button"
                  disabled={!selectedPrinter || openingProps || printing}
                  onclick={() => void handleOpenDriverProperties()}
                  class="h-8 px-2.5 rounded border border-slate-300 bg-slate-50 hover:bg-ez-soft hover:border-ez-softBorder font-semibold text-slate-700 shrink-0 disabled:opacity-40"
                  title="Windows 기본 프린터 드라이버 속성(용지함·양면·품질·용지 크기 등) 열기"
                >
                  {openingProps ? '여는 중...' : '⚙ 속성...'}
                </button>
              </div>
              {#if selectedPrinterInfo}
                <div class="flex items-center justify-between gap-2 text-[11px] text-slate-500">
                  <span class="truncate">
                    상태: <strong class="text-slate-700">{selectedPrinterInfo.statusLabel}</strong>
                    {#if selectedPrinterInfo.driverName} · {selectedPrinterInfo.driverName}{/if}
                  </span>
                  <div class="flex items-center gap-1 shrink-0">
                    {#if selectedPrinterInfo.supportsDuplex}
                      <span class="px-1.5 py-0.5 rounded bg-emerald-50 text-emerald-700 border border-emerald-200 text-[10px] font-bold">
                        자동 양면 ✓
                      </span>
                    {:else}
                      <span class="px-1.5 py-0.5 rounded bg-slate-100 text-slate-600 border border-slate-200 text-[10px] font-semibold">
                        단면 장치
                      </span>
                    {/if}
                    {#if driverCustomApplied}
                      <span class="px-1.5 py-0.5 rounded bg-sky-50 text-sky-700 border border-sky-200 text-[10px] font-bold">
                        드라이버 적용됨
                      </span>
                    {/if}
                  </div>
                </div>
              {/if}
            </div>

            <div class="border-t border-slate-200"></div>

            <!-- 2. Output Page Selection (All / Current / Interactive Pick / Custom Range) -->
            <div class="space-y-2">
              <div class="flex items-center justify-between">
                <span class="font-bold text-slate-800">출력 페이지 선택</span>
                <span class="text-[11px] text-slate-500 tabular-nums">
                  {resolvedRange.indices.length} / {tab.pages.length}페이지 선택됨
                </span>
              </div>
              <div class={`grid gap-1 ${selectedPageIndices.length > 1 ? 'grid-cols-5' : 'grid-cols-4'}`}>
                <button
                  type="button"
                  onclick={() => {
                    rangeMode = 'all';
                    manualDuplexStage = 'idle';
                  }}
                  class={`py-1.5 px-1.5 rounded border font-semibold transition text-[11px] ${
                    rangeMode === 'all'
                      ? 'bg-ez-red border-ez-red text-white'
                      : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                  }`}
                >
                  전체 ({tab.pages.length})
                </button>
                <button
                  type="button"
                  onclick={() => {
                    rangeMode = 'current';
                    manualDuplexStage = 'idle';
                  }}
                  class={`py-1.5 px-1.5 rounded border font-semibold transition text-[11px] ${
                    rangeMode === 'current'
                      ? 'bg-ez-red border-ez-red text-white'
                      : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                  }`}
                >
                  현재 ({currentPageIdx + 1}p)
                </button>
                {#if selectedPageIndices.length > 1}
                  <button
                    type="button"
                    onclick={() => {
                      rangeMode = 'selected';
                      manualDuplexStage = 'idle';
                    }}
                    class={`py-1.5 px-1.5 rounded border font-semibold transition text-[11px] ${
                      rangeMode === 'selected'
                        ? 'bg-ez-red border-ez-red text-white'
                        : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                    }`}
                  >
                    탐색선택 ({selectedPageIndices.length})
                  </button>
                {/if}
                <button
                  type="button"
                  onclick={() => {
                    rangeMode = 'pick';
                    manualDuplexStage = 'idle';
                  }}
                  class={`py-1.5 px-1.5 rounded border font-semibold transition text-[11px] ${
                    rangeMode === 'pick'
                      ? 'bg-ez-red border-ez-red text-white'
                      : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                  }`}
                >
                  직접 선택
                </button>
                <button
                  type="button"
                  onclick={() => {
                    rangeMode = 'custom';
                    manualDuplexStage = 'idle';
                  }}
                  class={`py-1.5 px-1.5 rounded border font-semibold transition text-[11px] ${
                    rangeMode === 'custom'
                      ? 'bg-ez-red border-ez-red text-white'
                      : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                  }`}
                >
                  범위 입력
                </button>
              </div>

              {#if rangeMode === 'pick'}
                <div class="p-2 rounded border border-slate-200 bg-slate-50/80 space-y-2">
                  <div class="flex items-center justify-between gap-1 text-[10px]">
                    <div class="flex items-center gap-1 flex-wrap">
                      <button
                        type="button"
                        onclick={() => setPickQuick('all')}
                        class="px-1.5 py-0.5 rounded border border-slate-300 bg-white hover:bg-ez-soft font-semibold text-slate-700"
                      >전체 선택</button>
                      <button
                        type="button"
                        onclick={() => setPickQuick('none')}
                        class="px-1.5 py-0.5 rounded border border-slate-300 bg-white hover:bg-slate-100 font-semibold text-slate-600"
                      >모두 해제</button>
                      <button
                        type="button"
                        onclick={() => setPickQuick('odd')}
                        class="px-1.5 py-0.5 rounded border border-slate-300 bg-white hover:bg-ez-soft font-semibold text-slate-700"
                      >홀수</button>
                      <button
                        type="button"
                        onclick={() => setPickQuick('even')}
                        class="px-1.5 py-0.5 rounded border border-slate-300 bg-white hover:bg-ez-soft font-semibold text-slate-700"
                      >짝수</button>
                      <button
                        type="button"
                        onclick={() => setPickQuick('invert')}
                        class="px-1.5 py-0.5 rounded border border-slate-300 bg-white hover:bg-ez-soft font-semibold text-slate-700"
                      >반전</button>
                    </div>
                    <span class="text-slate-400 shrink-0">Shift+클릭 구간 선택</span>
                  </div>
                  <div class="max-h-[112px] overflow-y-auto thin-scroll grid grid-cols-7 gap-1 pr-0.5">
                    {#each tab.pages as pg, idx (pg.nodeId)}
                      {@const checked = pickedSet.has(idx)}
                      <button
                        type="button"
                        disabled={printing}
                        onclick={(e) => togglePickPage(idx, e)}
                        class={`h-7 rounded border text-[11px] font-bold tabular-nums flex items-center justify-center gap-0.5 transition ${
                          checked
                            ? 'bg-ez-red border-ez-red text-white shadow-sm'
                            : 'bg-white border-slate-300 text-slate-600 hover:border-ez-red hover:text-ez-red'
                        }`}
                        title={`${idx + 1}페이지 ${checked ? '제외' : '포함'} (Shift+클릭으로 연속 선택)`}
                      >
                        {#if checked}<span class="text-[9px]">✓</span>{/if}
                        <span>{idx + 1}</span>
                      </button>
                    {/each}
                  </div>
                  {#if resolvedRange.error}
                    <p class="text-[11px] text-rose-600 font-semibold">{resolvedRange.error}</p>
                  {/if}
                </div>
              {:else if rangeMode === 'custom'}
                <div class="space-y-1">
                  <input
                    type="text"
                    bind:value={customRangeExpr}
                    placeholder="예: 1-3, 5, 8-10"
                    disabled={printing}
                    class="w-full h-8 px-2.5 rounded border border-slate-300 text-slate-900 focus:outline-none focus:border-ez-red"
                  />
                  {#if resolvedRange.error}
                    <p class="text-[11px] text-rose-600 font-semibold">{resolvedRange.error}</p>
                  {/if}
                </div>
              {/if}

              <div class="flex items-center gap-1.5 text-[11px]">
                <span class="text-slate-500 shrink-0">페이지 필터:</span>
                {#each [
                  { id: 'all', label: '모두' },
                  { id: 'odd', label: '홀수 쪽만' },
                  { id: 'even', label: '짝수 쪽만' },
                ] as opt}
                  <button
                    type="button"
                    onclick={() => {
                      parity = opt.id as 'all' | 'odd' | 'even';
                      manualDuplexStage = 'idle';
                    }}
                    class={`px-2 py-0.5 rounded border transition ${
                      parity === opt.id
                        ? 'bg-slate-800 border-slate-800 text-white font-bold'
                        : 'bg-white border-slate-300 text-slate-600 hover:bg-slate-100'
                    }`}
                  >
                    {opt.label}
                  </button>
                {/each}
              </div>
            </div>

            <div class="border-t border-slate-200"></div>

            <!-- 3. N-Up (한 페이지에 여러 페이지 모아찍기) -->
            <div class="space-y-2">
              <div class="flex items-center justify-between">
                <span class="font-bold text-slate-800">한 페이지에 여러 페이지 모아찍기</span>
                {#if pagesPerSheet > 1}
                  <span class="text-[11px] font-semibold text-ez-red tabular-nums">
                    {pagesPerSheet}쪽/매 ({previewGrid.cols}×{previewGrid.rows}) → 총 {totalSheetsPerCopy}매
                  </span>
                {/if}
              </div>
              <div class="grid grid-cols-6 gap-1">
                {#each [1, 2, 4, 6, 9, 16] as n}
                  <button
                    type="button"
                    disabled={printing}
                    onclick={() => {
                      pagesPerSheet = n as NupValue;
                      manualDuplexStage = 'idle';
                    }}
                    class={`py-1.5 rounded border font-bold tabular-nums transition ${
                      pagesPerSheet === n
                        ? 'bg-ez-red border-ez-red text-white shadow-sm'
                        : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                    }`}
                  >
                    {n === 1 ? '1쪽(기본)' : `${n}쪽`}
                  </button>
                {/each}
              </div>

              {#if pagesPerSheet > 1}
                <div class="flex items-center justify-between gap-2 pt-0.5 text-[11px]">
                  <div class="flex items-center gap-1">
                    <span class="text-slate-500">배치 순서:</span>
                    <button
                      type="button"
                      disabled={printing}
                      onclick={() => (nupOrder = 'horizontal')}
                      class={`px-2 py-0.5 rounded border transition ${
                        nupOrder === 'horizontal'
                          ? 'bg-slate-800 border-slate-800 text-white font-bold'
                          : 'bg-white border-slate-300 text-slate-600 hover:bg-slate-100'
                      }`}
                    >
                      → 가로 우선
                    </button>
                    <button
                      type="button"
                      disabled={printing}
                      onclick={() => (nupOrder = 'vertical')}
                      class={`px-2 py-0.5 rounded border transition ${
                        nupOrder === 'vertical'
                          ? 'bg-slate-800 border-slate-800 text-white font-bold'
                          : 'bg-white border-slate-300 text-slate-600 hover:bg-slate-100'
                      }`}
                    >
                      ↓ 세로 우선
                    </button>
                  </div>
                  <label class="flex items-center gap-1.5 text-slate-700 cursor-pointer shrink-0">
                    <input type="checkbox" bind:checked={nupBorder} disabled={printing} class="accent-ez-red" />
                    <span>페이지 테두리 선</span>
                  </label>
                </div>
              {/if}
            </div>

            <div class="border-t border-slate-200"></div>

            <!-- 4. Duplex Printing (Auto Hardware + Manual Duplex Helper) -->
            <div class="space-y-2">
              <div class="flex items-center justify-between">
                <span class="font-bold text-slate-800">양면 출력</span>
                {#if duplex === 'long_edge' || duplex === 'short_edge'}
                  <span class="text-[11px] text-slate-500">
                    {duplex === 'long_edge' ? '책처럼 좌우 넘김' : '수첩처럼 상하 넘김'}
                  </span>
                {:else if duplex === 'manual'}
                  <span class="text-[11px] font-semibold text-amber-700">앞면 → 용지 뒤집기 → 뒷면</span>
                {/if}
              </div>

              <div class="grid grid-cols-5 gap-1 text-[11px]">
                {#each [
                  { id: 'simplex', label: '단면' },
                  { id: 'long_edge', label: '양면(긴쪽)' },
                  { id: 'short_edge', label: '양면(짧은쪽)' },
                  { id: 'manual', label: '수동 양면' },
                  { id: 'driver', label: '기본값' },
                ] as d}
                  <button
                    type="button"
                    disabled={printing}
                    onclick={() => {
                      duplex = d.id as DuplexChoice;
                      manualDuplexStage = 'idle';
                    }}
                    class={`py-1.5 px-1 rounded border font-semibold transition ${
                      duplex === d.id
                        ? 'bg-ez-red border-ez-red text-white shadow-sm'
                        : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                    }`}
                  >
                    {d.label}
                  </button>
                {/each}
              </div>

              {#if (duplex === 'long_edge' || duplex === 'short_edge') && selectedPrinterInfo && !selectedPrinterInfo.supportsDuplex}
                <div class="px-2.5 py-1.5 rounded bg-amber-50 border border-amber-200 text-[11px] text-amber-900 flex items-center justify-between gap-2">
                  <span>이 프린터는 자동 양면을 지원하지 않을 수 있습니다.</span>
                  <button
                    type="button"
                    onclick={() => {
                      duplex = 'manual';
                      manualDuplexStage = 'idle';
                    }}
                    class="px-2 py-0.5 rounded bg-amber-600 hover:bg-amber-700 text-white font-bold shrink-0"
                  >
                    수동 양면 전환
                  </button>
                </div>
              {/if}

              {#if duplex === 'manual'}
                <div class="p-2.5 rounded border border-amber-300 bg-amber-50/75 space-y-2 text-[11px] text-amber-950">
                  {#if totalSheetsPerCopy <= 1}
                    <div>총 1매이므로 단면으로 바로 출력됩니다.</div>
                  {:else if manualDuplexStage === 'idle'}
                    <div class="font-semibold">
                      1단계: 앞면(홀수 매, {manualOddSheetCount}매)을 먼저 출력한 뒤, 용지를 뒤집어 2단계 뒷면({manualEvenSheetCount}매)을 출력합니다.
                    </div>
                    <label class="flex items-center gap-1.5 cursor-pointer text-amber-900">
                      <input type="checkbox" bind:checked={manualReverseBack} disabled={printing} class="accent-ez-red" />
                      <span>2단계 뒷면 인쇄 시 역순으로 출력 (일반 프린터 권장)</span>
                    </label>
                  {:else}
                    <div class="font-bold text-emerald-800">
                      ✓ 1단계 앞면({manualOddSheetCount}매) 전송 완료!
                    </div>
                    <div class="leading-relaxed">
                      출력된 용지를 뒤집어 급지함에 다시 넣은 뒤 아래
                      <strong>[2단계: 뒷면 인쇄 ({manualEvenSheetCount}매)]</strong> 버튼을 눌러주세요.
                      {#if totalSheetsPerCopy % 2 === 1}
                        <div class="mt-1 font-semibold text-rose-700">
                          ※ 총 {totalSheetsPerCopy}매(홀수)입니다. 마지막 1매(뒷면 없음)는 빼고 나머지 {manualEvenSheetCount}매만 넣어주세요.
                        </div>
                      {/if}
                    </div>
                    <div class="flex items-center justify-between pt-0.5">
                      <label class="flex items-center gap-1.5 cursor-pointer text-amber-900">
                        <input type="checkbox" bind:checked={manualReverseBack} disabled={printing} class="accent-ez-red" />
                        <span>뒷면 역순 출력</span>
                      </label>
                      <button
                        type="button"
                        disabled={printing}
                        onclick={() => (manualDuplexStage = 'idle')}
                        class="text-[11px] underline text-slate-600 hover:text-slate-900"
                      >
                        1단계부터 다시
                      </button>
                    </div>
                  {/if}
                </div>
              {/if}
            </div>

            <div class="border-t border-slate-200"></div>

            <!-- 5. Copies, Collate, Color, Orientation, Scale -->
            <div class="grid grid-cols-2 gap-3">
              <div class="space-y-1">
                <div class="font-bold text-slate-800">인쇄 매수</div>
                <div class="flex items-center gap-1">
                  <button
                    type="button"
                    disabled={printing || copies <= 1}
                    onclick={() => (copies = Math.max(1, copies - 1))}
                    class="w-7 h-7 rounded border border-slate-300 bg-slate-50 hover:bg-slate-100 font-bold disabled:opacity-40"
                  >−</button>
                  <input
                    type="number"
                    min="1"
                    max="99"
                    bind:value={copies}
                    disabled={printing}
                    class="w-14 h-7 px-1 rounded border border-slate-300 text-center font-bold tabular-nums focus:outline-none focus:border-ez-red"
                  />
                  <button
                    type="button"
                    disabled={printing || copies >= 99}
                    onclick={() => (copies = Math.min(99, copies + 1))}
                    class="w-7 h-7 rounded border border-slate-300 bg-slate-50 hover:bg-slate-100 font-bold disabled:opacity-40"
                  >＋</button>
                </div>
                <label class="flex items-center gap-1.5 text-[11px] text-slate-600 cursor-pointer pt-0.5">
                  <input type="checkbox" bind:checked={collate} disabled={printing || copies <= 1} class="accent-ez-red" />
                  <span>한 부씩 인쇄 (1,2,3…)</span>
                </label>
              </div>

              <div class="space-y-1">
                <div class="font-bold text-slate-800">색상</div>
                <div class="grid grid-cols-2 gap-1">
                  <button
                    type="button"
                    onclick={() => (grayscale = false)}
                    class={`h-7 rounded border font-semibold transition ${
                      !grayscale
                        ? 'bg-ez-red border-ez-red text-white'
                        : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                    }`}
                  >컬러</button>
                  <button
                    type="button"
                    onclick={() => (grayscale = true)}
                    class={`h-7 rounded border font-semibold transition ${
                      grayscale
                        ? 'bg-slate-800 border-slate-800 text-white'
                        : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-slate-100'
                    }`}
                  >흑백</button>
                </div>
              </div>
            </div>

            <div class="grid grid-cols-2 gap-3">
              <div class="space-y-1">
                <div class="font-bold text-slate-800">용지 방향</div>
                <select
                  bind:value={orientation}
                  disabled={printing}
                  class="w-full h-8 px-2 rounded border border-slate-300 bg-white text-slate-800 focus:outline-none focus:border-ez-red"
                >
                  <option value="auto">자동 (페이지·모아찍기 맞춤)</option>
                  <option value="portrait">세로</option>
                  <option value="landscape">가로</option>
                </select>
              </div>

              <div class="space-y-1">
                <div class="font-bold text-slate-800">크기 맞춤</div>
                <select
                  bind:value={scaleMode}
                  disabled={printing}
                  class="w-full h-8 px-2 rounded border border-slate-300 bg-white text-slate-800 focus:outline-none focus:border-ez-red"
                >
                  <option value="fit">용지에 맞춤 (여백 보호)</option>
                  <option value="shrink">큰 페이지만 축소</option>
                  <option value="actual" disabled={pagesPerSheet > 1}>
                    {pagesPerSheet > 1 ? '실제 크기 (1쪽 출력 전용)' : '실제 크기 (100%)'}
                  </option>
                </select>
              </div>
            </div>

            {#if briefCount > 0 || footerConfigured}
              <div class="pt-1 flex flex-wrap items-center gap-4 text-[11px] text-slate-700">
                {#if briefCount > 0}
                  <label class="flex items-center gap-1.5 cursor-pointer">
                    <input type="checkbox" bind:checked={includeBrief} disabled={printing} class="accent-ez-red" />
                    <span>앞에 서면 포함 ({briefCount}p)</span>
                  </label>
                {/if}
                {#if footerConfigured}
                  <label class="flex items-center gap-1.5 cursor-pointer">
                    <input type="checkbox" bind:checked={includeFooter} disabled={printing} class="accent-ez-red" />
                    <span>법인 꼬리말 인쇄</span>
                  </label>
                {/if}
              </div>
            {/if}

            {#if printing && printProgress}
              <div class="p-2.5 rounded bg-ez-soft border border-ez-softBorder space-y-1.5">
                <div class="flex items-center justify-between text-[11px] font-bold text-ez-redDark">
                  <span>{printProgress.message}</span>
                  <span class="tabular-nums">
                    {printProgress.total > 0
                      ? `${Math.round((printProgress.current / printProgress.total) * 100)}%`
                      : ''}
                  </span>
                </div>
                <div class="w-full h-2 rounded-full bg-white overflow-hidden border border-ez-softBorder">
                  <div
                    class="h-full bg-ez-red transition-all duration-150"
                    style={`width: ${printProgress.total > 0 ? Math.max(8, Math.round((printProgress.current / printProgress.total) * 100)) : 25}%;`}
                  ></div>
                </div>
              </div>
            {/if}
          </div>

          <!-- Footer -->
          <div class="px-4 py-3 bg-[#F4F5F7] border-t border-ez-line flex items-center justify-between gap-2 shrink-0">
            <div class="text-[11px] text-slate-600 tabular-nums">
              {#if resolvedRange.indices.length > 0}
                <strong class="text-slate-900">{resolvedRange.indices.length}페이지</strong>
                {#if pagesPerSheet > 1}
                  · <strong class="text-ez-red">{totalSheetsPerCopy}면</strong> ({pagesPerSheet}쪽/면)
                {/if}
                {#if duplex === 'long_edge' || duplex === 'short_edge' || duplex === 'manual'}
                  · 용지 <strong class="text-emerald-700">{effectivePaperCountPerCopy * copies}장</strong> (양면)
                {:else if copies > 1}
                  × {copies}부 = <strong class="text-ez-red">{totalSheetsPerCopy * copies}장</strong>
                {/if}
              {:else}
                <span class="text-rose-600 font-semibold">인쇄할 페이지 없음</span>
              {/if}
            </div>
            <div class="flex items-center gap-2">
              <button
                type="button"
                disabled={printing}
                onclick={() => (open = false)}
                class="px-3.5 py-1.5 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700 font-semibold disabled:opacity-40"
              >
                {manualDuplexStage === 'awaiting_back' ? '닫기' : '취소'}
              </button>
              <button
                type="button"
                disabled={printing || !selectedPrinter || Boolean(resolvedRange.error) || resolvedRange.indices.length === 0}
                onclick={() => void handleStartPrint()}
                class={`px-5 py-1.5 rounded text-white font-bold shadow-sm disabled:opacity-40 ${
                  manualDuplexStage === 'awaiting_back'
                    ? 'bg-emerald-600 hover:bg-emerald-700'
                    : 'bg-ez-red hover:bg-ez-redHover'
                }`}
              >
                {#if printing}
                  인쇄 중...
                {:else if duplex === 'manual' && totalSheetsPerCopy >= 2}
                  {manualDuplexStage === 'awaiting_back'
                    ? `🖨 2단계: 뒷면 인쇄 (${manualEvenSheetCount}매)`
                    : `🖨 1단계: 앞면 인쇄 (${manualOddSheetCount}매)`}
                {:else}
                  🖨 인쇄
                {/if}
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  </div>
{/if}
