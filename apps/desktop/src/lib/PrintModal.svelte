<script lang="ts">
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  import { api, isTauri, pageRenderUrl, stampImageUrl } from './api';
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

  let printers = $state<PrinterInfo[]>([]);
  let loadingPrinters = $state(false);
  let selectedPrinter = $state('');
  let devmodeB64 = $state<string | null>(null);
  let driverCustomApplied = $state(false);
  let openingProps = $state(false);

  let rangeMode = $state<'all' | 'current' | 'selected' | 'custom'>('all');
  let customRangeExpr = $state('');
  let parity = $state<'all' | 'odd' | 'even'>('all');
  let copies = $state(1);
  let collate = $state(true);
  let orientation = $state<'auto' | 'portrait' | 'landscape'>('auto');
  let scaleMode = $state<'fit' | 'shrink' | 'actual'>('fit');
  let grayscale = $state(false);
  let duplex = $state<'driver' | 'simplex' | 'long_edge' | 'short_edge'>('driver');
  let includeBrief = $state(true);
  let includeFooter = $state(true);

  let previewCursor = $state(0);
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

  function parseRangeExpression(expr: string, maxPages: number): { indices: number[]; error: string | null } {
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

  const activePreviewPageIndex = $derived.by(() => {
    const list = resolvedRange.indices;
    if (list.length === 0) return -1;
    return list[Math.min(previewCursor, list.length - 1)];
  });

  const activePreviewPage = $derived<PageNode | null>(
    tab && activePreviewPageIndex >= 0 ? (tab.pages[activePreviewPageIndex] ?? null) : null,
  );

  const previewPaperLandscape = $derived.by(() => {
    if (orientation === 'landscape') return true;
    if (orientation === 'portrait') return false;
    if (!activePreviewPage) return false;
    const effW = activePreviewPage.rotation % 180 === 90 ? activePreviewPage.heightPt : activePreviewPage.widthPt;
    const effH = activePreviewPage.rotation % 180 === 90 ? activePreviewPage.widthPt : activePreviewPage.heightPt;
    return effW > effH;
  });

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
    previewCursor = 0;
    printProgress = null;
    if (rangeMode === 'selected' && selectedPageIndices.length <= 1) {
      rangeMode = 'all';
    }
    if (!customRangeExpr.trim() && tab && tab.pages.length > 0) {
      customRangeExpr = tab.pages.length === 1 ? '1' : `1-${tab.pages.length}`;
    }
    void refreshPrinters();
  });

  $effect(() => {
    const len = resolvedRange.indices.length;
    if (len === 0) {
      previewCursor = 0;
    } else if (previewCursor >= len) {
      previewCursor = len - 1;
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

  async function handleStartPrint() {
    if (!tab || printing || !isTauri()) return;
    if (!selectedPrinter) {
      onNotify('인쇄할 프린터를 선택해 주세요.', true);
      return;
    }
    if (resolvedRange.error || resolvedRange.indices.length === 0) {
      onNotify(resolvedRange.error ?? '인쇄할 페이지가 없습니다.', true);
      return;
    }

    printing = true;
    printProgress = {
      current: 0,
      total: resolvedRange.indices.length * Math.max(1, Math.min(99, Math.floor(Number(copies) || 1))),
      message: '인쇄 문서 생성 중...',
    };

    let unlisten: (() => void) | null = null;
    try {
      unlisten = await getCurrentWebviewWindow().listen<PrintProgress>('superpdf://print-progress', (ev) => {
        printProgress = ev.payload;
      });
      const safeCopies = Math.max(1, Math.min(99, Math.floor(Number(copies) || 1)));
      const report = await api.printTab({
        tabId: tab.id,
        pageIndices: resolvedRange.indices,
        printerName: selectedPrinter,
        copies: safeCopies,
        collate,
        orientation,
        scaleMode,
        grayscale,
        duplex,
        devmodeB64,
        corporateFooter: includeFooter && footerConfigured ? corporateFooter : null,
      });
      onNotify(
        `인쇄 전송 완료: "${report.printerName}" (${report.printedPages}쪽 · ${(report.elapsedMs / 1000).toFixed(1)}초)`,
      );
      open = false;
    } catch (e) {
      const msg = String(e);
      if (msg.includes('취소')) {
        onNotify('인쇄가 취소되었습니다.');
      } else {
        onNotify(`인쇄 실패: ${msg}`, true);
      }
    } finally {
      unlisten?.();
      printing = false;
      printProgress = null;
    }
  }
</script>

{#if open && tab}
  <div class="fixed inset-0 z-[75] bg-black/55 backdrop-blur-[1px] flex items-center justify-center p-4">
    <div
      class="bg-white rounded-lg w-full max-w-4xl h-[min(86vh,700px)] shadow-2xl border border-ez-line overflow-hidden flex flex-col text-xs text-slate-800"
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
              PDF · 이미지 · HWP · HWPX · DOCX 문서 콘텐츠 영역만 Windows 프린터로 고해상도 출력합니다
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

      <!-- Main Split Body: Left Content Preview + Right Windows Print Settings -->
      <div class="flex-1 flex min-h-0 overflow-hidden">
        <!-- LEFT: Content-Only Live Print Preview -->
        <div class="w-[52%] bg-[#2B2D30] border-r border-slate-700 flex flex-col min-h-0">
          <div class="px-3 py-2 bg-[#232528] border-b border-white/10 flex items-center justify-between text-[11px] text-slate-300 shrink-0">
            <span class="flex items-center gap-1.5">
              <span class="w-2 h-2 rounded-full bg-emerald-400"></span>
              <span>콘텐츠 영역 인쇄 미리보기</span>
            </span>
            {#if activePreviewPage}
              <span class="text-slate-400 tabular-nums">
                문서 {activePreviewPageIndex + 1}p · {Math.round(activePreviewPage.widthPt)}×{Math.round(activePreviewPage.heightPt)}pt
              </span>
            {/if}
          </div>

          <div class="flex-1 flex items-center justify-center p-5 overflow-hidden">
            {#if activePreviewPage}
              {@const effW = activePreviewPage.rotation % 180 === 90 ? activePreviewPage.heightPt : activePreviewPage.widthPt}
              {@const effH = activePreviewPage.rotation % 180 === 90 ? activePreviewPage.widthPt : activePreviewPage.heightPt}
              {@const paperW = previewPaperLandscape ? 356 : 262}
              {@const paperH = previewPaperLandscape ? 252 : 370}
              {@const innerPad = scaleMode === 'actual' ? 4 : 12}
              {@const availW = paperW - innerPad * 2}
              {@const availH = paperH - innerPad * 2}
              {@const fitScale = Math.min(availW / Math.max(1, effW), availH / Math.max(1, effH))}
              {@const renderW = effW * fitScale}
              {@const renderH = effH * fitScale}
              <!-- Simulated Physical Paper Sheet -->
              <div
                class="bg-white shadow-2xl flex items-center justify-center relative overflow-hidden transition-all"
                style={`width: ${paperW}px; height: ${paperH}px; filter: ${grayscale ? 'grayscale(100%)' : 'none'};`}
              >
                <div
                  class="relative bg-white overflow-hidden"
                  style={`width: ${renderW}px; height: ${renderH}px;`}
                >
                  {#if pdfiumAvailable && isTauri()}
                    <img
                      src={pageRenderUrl(tab.id, activePreviewPage.nodeId, 800, activePreviewPage.rotation)}
                      alt="인쇄 미리보기"
                      class="w-full h-full block select-none pointer-events-none"
                      draggable="false"
                    />
                  {:else}
                    <div class="w-full h-full flex items-center justify-center text-slate-400 text-xs">
                      {activePreviewPage.sourceName}
                    </div>
                  {/if}

                  <!-- Preview Overlays (WYSIWYG with real GDI printout) -->
                  {#each activePreviewPage.layers as layer (layer.id)}
                    {#if layer.kind === 'evidence_stamp'}
                      {@const tokens = evidenceTokens(layer.prefix, layer.number, layer.sub_number)}
                      {@const rightMarginPt = (layer.right_margin_mm * 72) / 25.4}
                      {@const boxWPt = Math.min(46, Math.max(24, layer.font_size_pt * 1.95))}
                      {@const gapPt = (2.0 * 72) / 25.4}
                      {@const rightPx = (rightMarginPt + layer.slot_index * (boxWPt + gapPt)) * fitScale}
                      {@const boxWPx = boxWPt * fitScale}
                      {@const fontPx = Math.max(5, layer.font_size_pt * fitScale)}
                      <div
                        class="absolute top-1/2 -translate-y-1/2 bg-white flex flex-col items-center justify-center pointer-events-none"
                        style={`right:${rightPx}px; width:${boxWPx}px; border:${Math.max(0.8, 1.4 * fitScale)}px solid ${layer.color_hex}; color:${layer.color_hex}; padding:${Math.max(1.5, layer.font_size_pt * 0.45 * fitScale)}px 1px; gap:${Math.max(0.5, layer.font_size_pt * 0.16 * fitScale)}px;`}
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
                        style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%; border:${Math.max(1, layer.stroke_pt * fitScale)}px solid ${layer.color_hex};`}
                      ></div>
                    {:else if layer.kind === 'visual_mosaic'}
                      <div
                        class="absolute mosaic-fill pointer-events-none"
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
                        style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; width:${layer.w_pct * 100}%; height:${layer.h_pct * 100}%; border:1px solid ${layer.color_hex}; color:${layer.color_hex}; font-size:${Math.max(5, layer.h_pct * renderH * 0.45)}px;`}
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
                        class="absolute font-medium pointer-events-none bg-white/75 px-0.5"
                        style={`left:${layer.x_pct * 100}%; top:${layer.y_pct * 100}%; color:${layer.color_hex}; font-size:${Math.max(5, layer.font_size_pt * fitScale)}px;`}
                      >
                        {layer.text}
                      </div>
                    {/if}
                  {/each}

                  {#if includeFooter && footerConfigured && (!corporateFooter.applyToBriefOnly || activePreviewPage.role === 'brief')}
                    {@const footerH = ((corporateFooter.bottomMarginMm * 72) / 25.4) * fitScale}
                    <div
                      class="absolute left-0 right-0 bottom-0 pointer-events-none flex flex-col items-center justify-start px-3 pt-0.5 text-center"
                      style={`height:${footerH}px;`}
                    >
                      <div class="w-full border-t border-slate-300 mb-0.5"></div>
                      {#if corporateFooter.firmName.trim()}
                        <div class="font-bold text-slate-800 leading-tight" style={`font-size:${Math.max(4.5, 9 * fitScale)}px;`}>
                          {corporateFooter.firmName}
                        </div>
                      {/if}
                    </div>
                  {/if}
                </div>
              </div>
            {:else}
              <div class="text-slate-400 text-center text-xs px-6">
                {resolvedRange.error ?? '미리볼 페이지가 없습니다.'}
              </div>
            {/if}
          </div>

          <!-- Preview Pagination Bar -->
          <div class="px-3 py-2 bg-[#232528] border-t border-white/10 flex items-center justify-center gap-2 text-slate-200 shrink-0">
            <button
              type="button"
              disabled={previewCursor <= 0}
              onclick={() => (previewCursor = 0)}
              class="px-1.5 py-0.5 rounded hover:bg-white/15 disabled:opacity-30"
              title="첫 인쇄 페이지"
            >⏮</button>
            <button
              type="button"
              disabled={previewCursor <= 0}
              onclick={() => (previewCursor = Math.max(0, previewCursor - 1))}
              class="px-2 py-0.5 rounded hover:bg-white/15 disabled:opacity-30"
            >◀ 이전</button>
            <span class="px-2 py-0.5 rounded bg-white/10 font-bold tabular-nums min-w-[78px] text-center">
              {resolvedRange.indices.length > 0 ? `${previewCursor + 1} / ${resolvedRange.indices.length}` : '0 / 0'}
            </span>
            <button
              type="button"
              disabled={previewCursor >= resolvedRange.indices.length - 1}
              onclick={() => (previewCursor = Math.min(resolvedRange.indices.length - 1, previewCursor + 1))}
              class="px-2 py-0.5 rounded hover:bg-white/15 disabled:opacity-30"
            >다음 ▶</button>
            <button
              type="button"
              disabled={previewCursor >= resolvedRange.indices.length - 1}
              onclick={() => (previewCursor = Math.max(0, resolvedRange.indices.length - 1))}
              class="px-1.5 py-0.5 rounded hover:bg-white/15 disabled:opacity-30"
              title="마지막 인쇄 페이지"
            >⏭</button>
          </div>
        </div>

        <!-- RIGHT: Windows Printer & Page Setup Controls -->
        <div class="w-[48%] flex flex-col min-h-0 bg-white">
          <div class="flex-1 overflow-y-auto thin-scroll p-4 space-y-4">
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
                <div class="flex items-center justify-between text-[11px] text-slate-500">
                  <span class="truncate">
                    상태: <strong class="text-slate-700">{selectedPrinterInfo.statusLabel}</strong>
                    {#if selectedPrinterInfo.driverName} · {selectedPrinterInfo.driverName}{/if}
                  </span>
                  {#if driverCustomApplied}
                    <span class="px-1.5 py-0.5 rounded bg-emerald-50 text-emerald-700 border border-emerald-200 text-[10px] font-bold shrink-0">
                      드라이버 속성 적용됨
                    </span>
                  {/if}
                </div>
              {/if}
            </div>

            <div class="border-t border-slate-200"></div>

            <!-- 2. Page Range -->
            <div class="space-y-2">
              <div class="font-bold text-slate-800">인쇄 범위</div>
              <div class={`grid gap-1.5 ${selectedPageIndices.length > 1 ? 'grid-cols-2' : 'grid-cols-3'}`}>
                <button
                  type="button"
                  onclick={() => (rangeMode = 'all')}
                  class={`py-1.5 px-2 rounded border font-semibold transition ${
                    rangeMode === 'all'
                      ? 'bg-ez-red border-ez-red text-white'
                      : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                  }`}
                >
                  전체 ({tab.pages.length}p)
                </button>
                <button
                  type="button"
                  onclick={() => (rangeMode = 'current')}
                  class={`py-1.5 px-2 rounded border font-semibold transition ${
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
                    onclick={() => (rangeMode = 'selected')}
                    class={`py-1.5 px-2 rounded border font-semibold transition ${
                      rangeMode === 'selected'
                        ? 'bg-ez-red border-ez-red text-white'
                        : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                    }`}
                  >
                    선택 ({selectedPageIndices.length}p)
                  </button>
                {/if}
                <button
                  type="button"
                  onclick={() => (rangeMode = 'custom')}
                  class={`py-1.5 px-2 rounded border font-semibold transition ${
                    rangeMode === 'custom'
                      ? 'bg-ez-red border-ez-red text-white'
                      : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                  }`}
                >
                  페이지 지정
                </button>
              </div>

              {#if rangeMode === 'custom'}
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
                    onclick={() => (parity = opt.id as 'all' | 'odd' | 'even')}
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

            <!-- 3. Copies, Collate, Orientation, Scale, Color, Duplex -->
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
                  <option value="auto">자동 (페이지 비율 맞춤)</option>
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
                  <option value="actual">실제 크기 (100%)</option>
                </select>
              </div>
            </div>

            <div class="space-y-1">
              <div class="font-bold text-slate-800">양면 인쇄</div>
              <div class="grid grid-cols-4 gap-1 text-[11px]">
                {#each [
                  { id: 'driver', label: '기본값' },
                  { id: 'simplex', label: '단면' },
                  { id: 'long_edge', label: '양면(긴쪽)' },
                  { id: 'short_edge', label: '양면(짧은쪽)' },
                ] as d}
                  <button
                    type="button"
                    onclick={() => (duplex = d.id as 'driver' | 'simplex' | 'long_edge' | 'short_edge')}
                    class={`py-1.5 rounded border font-semibold transition ${
                      duplex === d.id
                        ? 'bg-ez-red border-ez-red text-white'
                        : 'bg-slate-50 border-slate-300 text-slate-700 hover:bg-ez-soft'
                    }`}
                  >
                    {d.label}
                  </button>
                {/each}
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
                인쇄 대상: <strong class="text-slate-900">{resolvedRange.indices.length}페이지</strong>
                {#if copies > 1} × {copies}부 = <strong class="text-ez-red">{resolvedRange.indices.length * copies}쪽</strong>{/if}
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
                취소
              </button>
              <button
                type="button"
                disabled={printing || !selectedPrinter || Boolean(resolvedRange.error) || resolvedRange.indices.length === 0}
                onclick={() => void handleStartPrint()}
                class="px-5 py-1.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold shadow-sm disabled:opacity-40"
              >
                {printing ? '인쇄 중...' : '🖨 인쇄'}
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  </div>
{/if}
