<script module lang="ts">
  import type { CompressionPreset, CorporateFooter, NewWindowModifier } from './types';

  export type { NewWindowModifier };

  export interface ShortcutMap {
    openFile: string;
    newWindow: string;
    savePdf: string;
    printDoc: string;
    closeTab: string;
    quitApp: string;
    openSettings: string;
    undo: string;
    redo: string;
    findText: string;
    toggleNav: string;
    evidenceStamp: string;
    stampTool: string;
    rotateCw: string;
    deletePage: string;
    view1Page: string;
    view2Page: string;
    view3Page: string;
  }

  export const DEFAULT_SHORTCUTS: ShortcutMap = {
    openFile: 'Ctrl+O',
    newWindow: 'Ctrl+N',
    savePdf: 'Ctrl+S',
    printDoc: 'Ctrl+P',
    closeTab: 'Ctrl+W',
    quitApp: 'Ctrl+Q',
    openSettings: 'Ctrl+,',
    undo: 'Ctrl+Z',
    redo: 'Ctrl+Y',
    findText: 'Ctrl+F',
    toggleNav: 'Ctrl+B',
    evidenceStamp: 'E',
    stampTool: 'D',
    rotateCw: 'R',
    deletePage: 'Delete',
    view1Page: 'Alt+1',
    view2Page: 'Alt+2',
    view3Page: 'Alt+3',
  };

  export const SHORTCUT_LABELS: Array<{ key: keyof ShortcutMap; label: string }> = [
    { key: 'openFile', label: '파일 열기 (새 탭)' },
    { key: 'newWindow', label: '새 창 열기' },
    { key: 'savePdf', label: 'PDF 저장' },
    { key: 'printDoc', label: '문서 인쇄' },
    { key: 'closeTab', label: '현재 탭 닫기 (빈 화면: 트레이)' },
    { key: 'quitApp', label: '종료 (짧게: 트레이 / 3초: 완전 종료)' },
    { key: 'openSettings', label: '설정 창 열기' },
    { key: 'undo', label: '실행 취소' },
    { key: 'redo', label: '다시 실행' },
    { key: 'findText', label: '본문 검색' },
    { key: 'toggleNav', label: '왼쪽 탐색 창 숨기기/보이기' },
    { key: 'evidenceStamp', label: '증거번호 찍기 도구' },
    { key: 'stampTool', label: '도장 날인 도구' },
    { key: 'rotateCw', label: '현재 페이지 90° 회전' },
    { key: 'deletePage', label: '현재 페이지 삭제' },
    { key: 'view1Page', label: '한 화면에 1페이지 보기' },
    { key: 'view2Page', label: '한 화면에 2페이지 보기' },
    { key: 'view3Page', label: '한 화면에 3페이지 보기' },
  ];

  export interface AppSettings {
    toolbarIconPx: number;
    uiFontPx: number;
    imageMarginMm: number;
    preferNativeCom: boolean;
    evidencePrefix: string;
    evidenceColor: string;
    evidenceFontPt: number;
    evidenceRightMarginMm: number;
    corporateFooter: CorporateFooter;
    stripMetadata: boolean;
    normalizeA4: boolean;
    compression: CompressionPreset;
    maskChar: '*' | '●' | '■';
    partialMasking: boolean;
    dontAskDefaultViewer: boolean;
    continuousScroll: boolean;
    autoCheckUpdates: boolean;
    silentAutoUpdate: boolean;
    skippedUpdateVersion: string;
    newWindowModifier: NewWindowModifier;
    shortcuts: ShortcutMap;
  }
</script>

<script lang="ts">
  import { listen } from '@tauri-apps/api/event';
  import { api, isTauri } from './api';
  import type { EngineCapabilities, StagedUpdate, UpdateInfo } from './types';

  let {
    open = $bindable(false),
    settings = $bindable<AppSettings>(),
    capabilities,
    appVersion = '0.3.12',
    availableUpdate = null,
    stagedUpdate = null,
    onCheckUpdates,
    onOpenUpdateModal,
    onApplyStagedNow,
    onApplyBackend,
    onResetDefaults,
    onNotify,
  }: {
    open: boolean;
    settings: AppSettings;
    capabilities: EngineCapabilities;
    appVersion?: string;
    availableUpdate?: UpdateInfo | null;
    stagedUpdate?: StagedUpdate | null;
    onCheckUpdates?: () => Promise<UpdateInfo | null>;
    onOpenUpdateModal?: () => void;
    onApplyStagedNow?: () => void;
    onApplyBackend: () => void;
    onResetDefaults: () => void;
    onNotify: (msg: string, isError?: boolean) => void;
  } = $props();

  let activeTab = $state<'ui' | 'shortcuts' | 'viewer' | 'convert' | 'evidence' | 'security' | 'update'>('ui');
  let recordingKey = $state<keyof ShortcutMap | null>(null);
  let viewerRegistered = $state(false);
  let viewerBusy = $state(false);
  let autostartTray = $state(false);
  let autostartBusy = $state(false);
  let trimBusy = $state(false);
  let lastTrimSummary = $state<string | null>(null);
  let checkingUpdate = $state(false);
  let updateStatusText = $state<string | null>(null);

  $effect(() => {
    if (open && isTauri()) {
      api
        .isDefaultViewerRegistered()
        .then((v) => (viewerRegistered = v))
        .catch(() => {});
      api
        .isAutostartTrayEnabled()
        .then((v) => (autostartTray = v))
        .catch(() => {});
      const unlistenPromise = listen<boolean>('superpdf://autostart-changed', (ev) => {
        autostartTray = Boolean(ev.payload);
      });
      return () => {
        void unlistenPromise.then((fn) => fn());
      };
    }
    if (!open) {
      recordingKey = null;
    }
  });

  async function handleToggleAutostartTray() {
    if (!isTauri() || autostartBusy) return;
    autostartBusy = true;
    try {
      const next = await api.setAutostartTrayEnabled(!autostartTray);
      autostartTray = next;
      onNotify(
        next
          ? 'Windows 시작 시 시스템 트레이로 자동 실행하도록 등록했습니다.'
          : 'Windows 시작 시 자동 실행을 해제했습니다.',
      );
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      autostartBusy = false;
    }
  }

  async function handleTrimMemoryNow() {
    if (!isTauri() || trimBusy) return;
    trimBusy = true;
    try {
      const rep = await api.trimMemoryNow();
      lastTrimSummary = `${rep.beforeMb.toFixed(1)} MB → ${rep.afterMb.toFixed(1)} MB (${rep.trimmedProcesses}개 프로세스 정리)`;
      onNotify(`메모리 정리 완료: ${lastTrimSummary}`);
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      trimBusy = false;
    }
  }

  function formatKeyEvent(e: KeyboardEvent): string | null {
    const ignored = ['Control', 'Shift', 'Alt', 'Meta'];
    if (ignored.includes(e.key)) return null;
    const parts: string[] = [];
    if (e.ctrlKey || e.metaKey) parts.push('Ctrl');
    if (e.altKey) parts.push('Alt');
    if (e.shiftKey) parts.push('Shift');

    let k = e.key;
    if (e.code === 'Comma') k = ',';
    else if (e.code === 'Period') k = '.';
    else if (k === ' ') k = 'Space';
    else if (k.length === 1) k = k.toUpperCase();
    parts.push(k);
    return parts.join('+');
  }

  function handleWindowKeyDown(e: KeyboardEvent) {
    if (!open) return;
    if (recordingKey) {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === 'Escape') {
        recordingKey = null;
        return;
      }
      const combo = formatKeyEvent(e);
      if (!combo) return;
      settings.shortcuts[recordingKey] = combo;
      const label = SHORTCUT_LABELS.find((x) => x.key === recordingKey)?.label ?? '';
      recordingKey = null;
      onNotify(`단축키 변경: ${label} → ${combo}`);
      return;
    }
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      open = false;
    }
  }

  async function handleRegisterDefaultViewer(openWinSettings: boolean) {
    if (!isTauri()) return;
    viewerBusy = true;
    try {
      const msg = await api.registerDefaultViewer(openWinSettings);
      viewerRegistered = await api.isDefaultViewerRegistered();
      onNotify(msg);
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      viewerBusy = false;
    }
  }

  async function handleUnregisterDefaultViewer() {
    if (!isTauri()) return;
    viewerBusy = true;
    try {
      const msg = await api.unregisterDefaultViewer();
      viewerRegistered = await api.isDefaultViewerRegistered();
      onNotify(msg);
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      viewerBusy = false;
    }
  }
</script>

<svelte:window onkeydown={handleWindowKeyDown} />

{#if open}
  <div
    class="fixed inset-0 z-50 bg-black/55 backdrop-blur-[1px] flex items-center justify-center p-4"
    onclick={(e) => {
      if (e.target === e.currentTarget && !recordingKey) open = false;
    }}
    role="dialog"
    aria-modal="true"
    tabindex="-1"
    onkeydown={(e) => e.key === 'Escape' && !recordingKey && (open = false)}
  >
    <div class="bg-white rounded-lg max-w-2xl w-full shadow-2xl border border-ez-line overflow-hidden flex flex-col max-h-[88vh]">
      <!-- Header -->
      <div class="px-5 py-3 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between">
        <div class="flex items-center gap-2">
          <span class="w-5 h-5 rounded-sm bg-ez-red text-white font-bold text-xs flex items-center justify-center">⚙</span>
          <h2 class="text-sm font-bold text-slate-900">SuperPDF 설정</h2>
          <kbd class="px-1.5 py-0.5 text-[10px] font-mono bg-white border border-slate-300 rounded text-slate-500">{settings.shortcuts.openSettings}</kbd>
        </div>
        <button
          onclick={() => (open = false)}
          class="w-7 h-7 rounded hover:bg-slate-200 text-slate-500 hover:text-slate-900 text-base flex items-center justify-center"
        >
          ×
        </button>
      </div>

      <!-- Body -->
      <div class="flex flex-1 min-h-[420px] overflow-hidden">
        <nav class="w-44 bg-[#FAFAFB] border-r border-ez-line p-2 space-y-1 text-xs shrink-0">
          {#each [
            { id: 'ui', label: '🎨 화면 · 아이콘/글자' },
            { id: 'shortcuts', label: '⌨ 단축키 설정' },
            { id: 'viewer', label: '🖥 뷰어 · 시작/트레이' },
            { id: 'convert', label: '🖼 이미지 · 변환 엔진' },
            { id: 'evidence', label: '🔖 증거번호 · 법인정보' },
            { id: 'security', label: '🛡 개인정보 · 저장' },
            { id: 'update', label: '⬆ 업데이트 · 버전' },
          ] as item}
            <button
              onclick={() => {
                recordingKey = null;
                activeTab = item.id as typeof activeTab;
              }}
              class={`w-full text-left px-3 py-2 rounded font-medium transition ${
                activeTab === item.id
                  ? 'bg-ez-soft text-ez-redDark font-bold border border-ez-softBorder/50'
                  : 'text-slate-700 hover:bg-slate-200/60'
              }`}
            >
              {item.label}
            </button>
          {/each}
        </nav>

        <div class="flex-1 overflow-y-auto thin-scroll p-5 space-y-4 text-xs">
          {#if activeTab === 'ui'}
            <div class="space-y-4">
              <div>
                <div class="flex items-center justify-between mb-1.5">
                  <span class="font-bold text-slate-800">툴바 아이콘 크기</span>
                  <span class="font-mono font-bold text-ez-red">{settings.toolbarIconPx}px</span>
                </div>
                <input type="range" min="14" max="36" step="2" bind:value={settings.toolbarIconPx} class="w-full accent-ez-red" />
                <div class="flex flex-wrap gap-1.5 mt-2">
                  {#each [
                    { v: 16, label: '작게 (16px)' },
                    { v: 20, label: '보통 (20px)' },
                    { v: 24, label: '크게 (24px)' },
                    { v: 30, label: '특대 (30px)' },
                    { v: 36, label: '최대 (36px)' },
                  ] as p}
                    <button
                      onclick={() => (settings.toolbarIconPx = p.v)}
                      class={`px-2.5 py-1 rounded border transition ${
                        settings.toolbarIconPx === p.v ? 'bg-ez-red text-white border-ez-red font-bold' : 'bg-white border-slate-300 hover:bg-slate-50'
                      }`}
                    >{p.label}</button>
                  {/each}
                </div>
              </div>

              <div class="pt-3 border-t border-slate-200">
                <div class="flex items-center justify-between mb-1.5">
                  <span class="font-bold text-slate-800">UI 글자 크기 (리본·메뉴·패널)</span>
                  <span class="font-mono font-bold text-ez-red">{settings.uiFontPx}px</span>
                </div>
                <input type="range" min="10" max="20" step="1" bind:value={settings.uiFontPx} class="w-full accent-ez-red" />
                <div class="flex flex-wrap gap-1.5 mt-2">
                  {#each [
                    { v: 11, label: '작게 (11px)' },
                    { v: 12, label: '보통 (12px)' },
                    { v: 14, label: '크게 (14px)' },
                    { v: 16, label: '아주 크게 (16px)' },
                    { v: 18, label: '특대 (18px)' },
                  ] as p}
                    <button
                      onclick={() => (settings.uiFontPx = p.v)}
                      class={`px-2.5 py-1 rounded border transition ${
                        settings.uiFontPx === p.v ? 'bg-ez-red text-white border-ez-red font-bold' : 'bg-white border-slate-300 hover:bg-slate-50'
                      }`}
                    >{p.label}</button>
                  {/each}
                </div>
                <p class="text-[11px] text-slate-500 mt-2">
                  팁: 메인 화면에서 <kbd class="px-1 bg-white border rounded font-mono text-slate-700">Ctrl++</kbd> / <kbd class="px-1 bg-white border rounded font-mono text-slate-700">Ctrl+-</kbd> 단축키로 메뉴·리본·아이콘·글자 크기를 한 번에 키우거나 줄일 수 있습니다.
                </p>
              </div>

              <div class="pt-3 border-t border-slate-200">
                <fieldset class="space-y-1.5">
                  <legend class="font-bold text-slate-800">넘기기 방식</legend>
                  {#each [
                    { on: true, label: '연속해서 넘기기 (기본)', desc: '모든 페이지를 세로로 이어서 스크롤합니다.' },
                    { on: false, label: '화면 단위로 넘기기', desc: '1·2·3페이지 보기에서 휠을 돌리면 화면에 보이는 페이지 수만큼 넘어갑니다. 페이지가 화면보다 길면 끝까지 내린 다음 넘어갑니다.' },
                  ] as way}
                    <label class="flex items-start gap-2.5 p-3 rounded-lg bg-slate-50 border border-slate-200 cursor-pointer hover:bg-slate-100/70 transition">
                      <input
                        type="radio"
                        name="page-turning"
                        bind:group={settings.continuousScroll}
                        value={way.on}
                        class="mt-0.5 w-4 h-4 accent-ez-red cursor-pointer shrink-0"
                      />
                      <div>
                        <div class="font-bold text-slate-800">{way.label}</div>
                        <div class="text-[11px] text-slate-500 mt-0.5 leading-relaxed">{way.desc}</div>
                      </div>
                    </label>
                  {/each}
                </fieldset>
              </div>

              <div class="p-3 rounded-lg bg-slate-50 border border-slate-200">
                <div class="text-[11px] text-slate-500 mb-2">실시간 툴바 미리보기</div>
                <div class="inline-flex items-center gap-2 bg-white border border-ez-line rounded px-2 py-1">
                  <div class="ribbon-btn ribbon-btn-active pointer-events-none">
                    <span class="ribbon-icon">✋</span><span>손 도구</span>
                  </div>
                  <div class="ribbon-btn pointer-events-none">
                    <span class="ribbon-icon">🔖</span><span>증거번호</span>
                  </div>
                  <div class="ribbon-btn pointer-events-none">
                    <span class="ribbon-icon">🔍</span><span>개인정보</span>
                  </div>
                </div>
              </div>
            </div>

          {:else if activeTab === 'shortcuts'}
            <div class="space-y-4">
              <fieldset class="p-3.5 rounded-lg bg-slate-50 border border-slate-200 space-y-2.5">
                <legend class="font-bold text-slate-900 px-1">탐색기에서 새 창으로 열기 조합 키</legend>
                <p class="text-[11px] text-slate-600 leading-relaxed">
                  Windows 탐색기에서 아래 키를 누른 채 파일을 더블클릭(또는 Enter)하면 기존 SuperPDF 창이 열려 있어도 <strong>새 창 뷰어</strong>로 실행합니다.
                </p>
                <div class="grid grid-cols-3 gap-2">
                  {#each [
                    { value: 'shift', label: 'Shift', sub: '쉬프트 (기본)' },
                    { value: 'ctrl', label: 'Ctrl', sub: '컨트롤' },
                    { value: 'shift_ctrl', label: 'Shift + Ctrl', sub: '쉬프트+컨트롤' },
                  ] as opt (opt.value)}
                    <label
                      class={`flex items-center gap-2 p-2.5 rounded-lg border cursor-pointer transition ${
                        settings.newWindowModifier === opt.value
                          ? 'bg-ez-soft border-ez-red text-ez-redDark shadow-sm'
                          : 'bg-white border-slate-300 text-slate-700 hover:bg-slate-100/70'
                      }`}
                    >
                      <input
                        type="radio"
                        name="new-window-modifier"
                        bind:group={settings.newWindowModifier}
                        value={opt.value}
                        onchange={() => {
                          onApplyBackend();
                          onNotify(`탐색기 새 창 열기 키 변경: ${opt.label} (${opt.sub})`);
                        }}
                        class="w-3.5 h-3.5 accent-ez-red cursor-pointer shrink-0"
                      />
                      <div class="min-w-0">
                        <div class="font-mono font-bold text-[12px] leading-tight">{opt.label}</div>
                        <div class="text-[10px] opacity-80 leading-tight mt-0.5">{opt.sub}</div>
                      </div>
                    </label>
                  {/each}
                </div>
              </fieldset>

              <div class="flex items-center justify-between">
                <p class="text-[11px] text-slate-600">
                  단축키 버튼을 클릭한 뒤 원하는 키 조합을 누르면 즉시 변경됩니다. (ESC로 취소)
                </p>
                <button
                  type="button"
                  onclick={() => {
                    settings.shortcuts = { ...DEFAULT_SHORTCUTS };
                    settings.newWindowModifier = 'shift';
                    onApplyBackend();
                    onNotify('단축키와 새 창 조합 키를 기본값으로 복원했습니다.');
                  }}
                  class="px-2.5 py-1 rounded border border-slate-300 bg-white hover:bg-slate-50 text-[11px] font-semibold shrink-0"
                >
                  단축키 초기화
                </button>
              </div>

              <div class="divide-y divide-slate-200 border border-slate-200 rounded-lg overflow-hidden bg-white">
                {#each SHORTCUT_LABELS as item}
                  <div class="px-3 py-2 flex items-center justify-between hover:bg-slate-50">
                    <span class="text-slate-800 font-medium">{item.label}</span>
                    <button
                      type="button"
                      onclick={() => (recordingKey = recordingKey === item.key ? null : item.key)}
                      class={`px-2.5 py-1 rounded border font-mono text-[11px] min-w-[92px] text-center transition ${
                        recordingKey === item.key
                          ? 'bg-ez-red text-white border-ez-red font-bold animate-pulse'
                          : 'bg-slate-100 border-slate-300 text-slate-800 hover:border-ez-red'
                      }`}
                    >
                      {recordingKey === item.key ? '키 입력 중...' : settings.shortcuts[item.key]}
                    </button>
                  </div>
                {/each}
              </div>

              <div class="p-3 rounded-lg bg-slate-50 border border-slate-200 text-[11px] text-slate-600 space-y-1">
                <div class="font-bold text-slate-700">고정 탐색 단축키 · 새 창 분리</div>
                <div>• <strong>탭을 창 밖(또는 아래쪽)으로 끌어다 놓기</strong> : 해당 탭을 <strong>새 창 뷰어</strong>로 분리 (다른 SuperPDF 창 탭바에 놓으면 합치기)</div>
                <div>• <kbd class="px-1 bg-white border rounded font-mono">←</kbd> / <kbd class="px-1 bg-white border rounded font-mono">→</kbd> : 그림파일일 때 <strong>같은 폴더 이전·다음 그림</strong> / PDF일 때 이전·다음 페이지</div>
                <div>• <kbd class="px-1 bg-white border rounded font-mono">Ctrl++</kbd> / <kbd class="px-1 bg-white border rounded font-mono">Ctrl+-</kbd> : <strong>메뉴·리본·아이콘·글자(UI) 크기</strong> 즉시 키우기/줄이기 · <kbd class="px-1 bg-white border rounded font-mono">Ctrl+휠</kbd> : 문서 배율 확대/축소</div>
                <div>• <kbd class="px-1 bg-white border rounded font-mono">Ctrl+1</kbd> ~ <kbd class="px-1 bg-white border rounded font-mono">Ctrl+9</kbd>, <kbd class="px-1 bg-white border rounded font-mono">Ctrl+0</kbd> : <strong>1~10번째 열린 탭</strong>으로 바로 이동</div>
                <div>• <kbd class="px-1 bg-white border rounded font-mono">Ctrl+PgUp</kbd> / <kbd class="px-1 bg-white border rounded font-mono">Ctrl+PgDn</kbd> : <strong>왼쪽 / 오른쪽 탭</strong>으로 이동 (보던 위치 기억)</div>
                <div>• <kbd class="px-1 bg-white border rounded font-mono">Ctrl+Tab</kbd> : 열린 탭 순서대로 전환 · <kbd class="px-1 bg-white border rounded font-mono">Ctrl+C</kbd> / <kbd class="px-1 bg-white border rounded font-mono">Ctrl+V</kbd> : 파일·이미지·페이지 복사/추가</div>
              </div>
            </div>

          {:else if activeTab === 'viewer'}
            <div class="space-y-4">
              <div class="p-4 rounded-lg bg-slate-50 border border-slate-200 space-y-3">
                <div class="flex items-center justify-between gap-2">
                  <div class="font-bold text-slate-900 text-sm">시스템 트레이 상주 · 부팅 시 자동 실행</div>
                  <span class={`px-2 py-0.5 rounded-full text-[11px] font-bold ${autostartTray ? 'bg-emerald-100 text-emerald-700' : 'bg-slate-200 text-slate-600'}`}>
                    {autostartTray ? '부팅 시 트레이 실행 ✓' : '사용 안 함'}
                  </span>
                </div>
                <p class="text-slate-600 leading-relaxed">
                  Windows 시작 시 SuperPDF를 시스템 트레이에 가볍게 미리 띄워두어, PDF·이미지·한글 파일을 열 때 지연 없이 즉시 실행할 수 있습니다. 트레이 대기 중에는 캐시와 메모리를 자동으로 비워 점유율을 최소화합니다.
                </p>
                <div class="flex flex-wrap items-center gap-2 pt-0.5">
                  <button
                    onclick={handleToggleAutostartTray}
                    disabled={autostartBusy}
                    class={`px-3.5 py-1.5 rounded font-bold transition disabled:opacity-50 ${
                      autostartTray
                        ? 'border border-rose-300 bg-white hover:bg-rose-50 text-rose-700'
                        : 'bg-ez-red hover:bg-ez-redHover text-white'
                    }`}
                  >
                    {autostartBusy
                      ? '적용 중...'
                      : autostartTray
                        ? '부팅 시 트레이 자동 실행 해제'
                        : '부팅 시 시스템 트레이로 자동 실행 켜기'}
                  </button>
                  <button
                    onclick={handleTrimMemoryNow}
                    disabled={trimBusy}
                    class="px-3 py-1.5 rounded border border-slate-300 bg-white hover:bg-slate-100 font-semibold text-slate-700 disabled:opacity-50"
                  >
                    {trimBusy ? '정리 중...' : '🧹 지금 메모리 정리'}
                  </button>
                </div>
                {#if lastTrimSummary}
                  <div class="text-[11px] text-emerald-700 font-semibold">최근 메모리 정리: {lastTrimSummary}</div>
                {/if}
                <div class="pt-2 border-t border-slate-200 text-[11px] text-slate-600 space-y-1">
                  <div>• 마지막 탭을 닫고 <kbd class="px-1 bg-white border rounded font-mono">{settings.shortcuts.closeTab}</kbd>를 한 번 더 누르면 <strong>시스템 트레이로 최소화</strong></div>
                  <div>• <kbd class="px-1 bg-white border rounded font-mono">{settings.shortcuts.quitApp}</kbd> 짧게 누름 → <strong>시스템 트레이 유지</strong> · <strong>3초 동안 길게 누름 → 완전 종료</strong></div>
                </div>
              </div>

              <div class="p-4 rounded-lg bg-slate-50 border border-slate-200 space-y-3">
                <div class="flex items-center justify-between">
                  <div class="font-bold text-slate-900 text-sm">Windows PDF · 그림파일 기본 뷰어 설정</div>
                  <span class={`px-2 py-0.5 rounded-full text-[11px] font-bold ${viewerRegistered ? 'bg-emerald-100 text-emerald-700' : 'bg-slate-200 text-slate-600'}`}>
                    {viewerRegistered ? 'Windows 등록됨 ✓' : '미등록'}
                  </span>
                </div>
                <p class="text-slate-600 leading-relaxed">
                  SuperPDF를 Windows의 <strong>PDF (.pdf)</strong> 및 <strong>그림파일 (.png, .jpg, .jpeg, .webp, .bmp, .gif, .tif)</strong> 기본 뷰어로 등록합니다.
                  관리자 권한 없이 현재 사용자 계정에 안전하게 등록되며, Windows 10/11 보안 정책상 열린 <strong>'기본 앱'</strong> 창에서 SuperPDF를 선택해 주시면 완료됩니다.
                </p>

                <div class="flex flex-wrap gap-2 pt-1">
                  <button
                    onclick={() => handleRegisterDefaultViewer(true)}
                    disabled={viewerBusy}
                    class="px-4 py-2 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold disabled:opacity-50"
                  >
                    {viewerBusy ? '등록 중...' : '기본 뷰어 등록 + Windows 기본 앱 열기'}
                  </button>
                  <button
                    onclick={() => api.openWindowsDefaultApps().catch((e) => onNotify(String(e), true))}
                    class="px-3 py-2 rounded border border-slate-300 bg-white hover:bg-slate-100 font-semibold text-slate-700"
                  >
                    Windows 기본 앱 창만 열기
                  </button>
                  {#if viewerRegistered}
                    <button
                      onclick={handleUnregisterDefaultViewer}
                      disabled={viewerBusy}
                      class="px-3 py-2 rounded border border-rose-300 text-rose-700 bg-white hover:bg-rose-50 font-semibold"
                    >
                      등록 해제
                    </button>
                  {/if}
                </div>

                <div class="pt-2 border-t border-slate-200">
                  <label class="flex items-center gap-2 text-slate-700 cursor-pointer">
                    <input
                      type="checkbox"
                      bind:checked={settings.dontAskDefaultViewer}
                      class="accent-ez-red"
                    />
                    <span>처음 실행할 때 기본 뷰어 설정 여부 <strong>다시 묻지 않기</strong></span>
                  </label>
                </div>
              </div>

              <div class="p-3.5 rounded-lg bg-slate-50 border border-slate-200 space-y-1.5 text-[11px] text-slate-600">
                <div class="font-bold text-slate-800">퀵 뷰어 편의 기능 안내</div>
                <div>• 탐색기에서 <strong>그림파일을 더블클릭</strong>해 열면 <kbd class="px-1 bg-white border rounded font-mono">←</kbd> <kbd class="px-1 bg-white border rounded font-mono">→</kbd> 키로 같은 폴더의 모든 이미지를 탐색기 순서대로 빠르게 넘겨볼 수 있습니다.</div>
                <div>• <strong>PDF 파일</strong>을 열면 왼쪽 <strong>북마크</strong> 패널에서 목차로 바로 이동하고, 한 화면에 <strong>1쪽 · 2쪽 · 3쪽</strong>을 나란히 볼 수 있습니다.</div>
              </div>
            </div>

          {:else if activeTab === 'convert'}
            <div class="space-y-4">
              <div class="p-3.5 rounded-lg bg-slate-50 border border-slate-200 space-y-2.5">
                <div class="flex items-center justify-between">
                  <span class="font-bold text-slate-800">이미지 → A4 자동 맞춤 여백 (상하좌우)</span>
                  <span class="font-mono font-bold text-ez-red">
                    {(settings.imageMarginMm / 10).toFixed(1)} cm ({settings.imageMarginMm} mm)
                  </span>
                </div>
                <input type="range" min="0" max="40" step="5" bind:value={settings.imageMarginMm} onchange={onApplyBackend} class="w-full accent-ez-red" />
                <p class="text-[11px] text-slate-500 leading-relaxed">
                  이미지를 추가하면 <strong>A4 세로(210×297mm)</strong> 용지의 상하좌우 <strong>{(settings.imageMarginMm / 10).toFixed(1)}cm</strong> 여백 안쪽에 원본 비율이 깨지지 않도록 자동으로 비례 조정해 중앙 배치합니다. (기본값: 2.5cm)
                </p>
              </div>

              <div class="space-y-2 p-3.5 rounded-lg bg-slate-50 border border-slate-200">
                <div class="font-bold text-slate-800 mb-1">로컬 변환 · 렌더링 엔진 상태</div>
                <div class="flex justify-between"><span>PDFium 고해상도 렌더러</span><strong class={capabilities.pdfiumAvailable ? 'text-emerald-600' : 'text-rose-600'}>{capabilities.pdfiumAvailable ? '활성' : '미감지'}</strong></div>
                <div class="flex justify-between"><span>한컴오피스 COM (HWP/HWPX 원본)</span><strong class={capabilities.hancomComAvailable ? 'text-emerald-600' : 'text-slate-400'}>{capabilities.hancomComAvailable ? '감지됨' : '미설치'}</strong></div>
                <div class="flex justify-between"><span>MS Word COM (DOCX 원본)</span><strong class={capabilities.wordComAvailable ? 'text-emerald-600' : 'text-slate-400'}>{capabilities.wordComAvailable ? '감지됨' : '미설치'}</strong></div>
                <div class="flex justify-between"><span>내장 Rust HWP/HWPX/DOCX 엔진</span><strong class="text-emerald-600">항상 사용 가능</strong></div>
              </div>

              <label class="flex items-center gap-2 text-slate-700 cursor-pointer">
                <input type="checkbox" bind:checked={settings.preferNativeCom} onchange={onApplyBackend} class="accent-ez-red" />
                <span>한글·워드 설치 시 100% 원본 레이아웃(COM) 우선 변환</span>
              </label>
            </div>

          {:else if activeTab === 'evidence'}
            <div class="space-y-4">
              <div class="p-3.5 rounded-lg bg-slate-50 border border-slate-200 space-y-3">
                <div class="font-bold text-slate-800">증거번호 표식 기본값 (우측 중앙 · 0.5cm 고정)</div>
                <div class="grid grid-cols-2 gap-3">
                  <label class="space-y-1">
                    <span class="text-slate-600">기본 구분</span>
                    <select bind:value={settings.evidencePrefix} class="w-full px-2 py-1.5 border border-slate-300 rounded bg-white">
                      <option value="노">노 (노 제1호증)</option>
                      <option value="사">사 (사 제1호증)</option>
                      <option value="증">증 (증 제1호증)</option>
                      <option value="첨부">첨부 (첨부 1)</option>
                      <option value="갑">갑 (갑 제1호증)</option>
                      <option value="을">을 (을 제1호증)</option>
                    </select>
                  </label>
                  <label class="space-y-1">
                    <span class="text-slate-600">번호표 글자 크기 ({settings.evidenceFontPt}pt)</span>
                    <input type="range" min="12" max="22" step="1" bind:value={settings.evidenceFontPt} class="w-full accent-ez-red mt-1.5" />
                  </label>
                </div>
                <div class="grid grid-cols-2 gap-3 items-center">
                  <div class="space-y-1">
                    <span class="text-slate-600 block">표식 색상</span>
                    <div class="flex items-center gap-2">
                      {#each ['#C81E1E', '#1D4ED8', '#111827', '#047857'] as c}
                        <button
                          onclick={() => (settings.evidenceColor = c)}
                          class={`w-5 h-5 rounded-full border ${settings.evidenceColor === c ? 'ring-2 ring-ez-red ring-offset-1' : 'border-slate-300'}`}
                          style={`background:${c};`}
                          title={c}
                        ></button>
                      {/each}
                    </div>
                  </div>
                  <div class="space-y-1">
                    <span class="text-slate-600 block">오른쪽 여백 (고정)</span>
                    <div class="font-mono font-bold text-slate-800">
                      {(settings.evidenceRightMarginMm / 10).toFixed(1)} cm · 세로/숫자 정립
                    </div>
                  </div>
                </div>
              </div>

              <div class="p-3.5 rounded-lg bg-slate-50 border border-slate-200 space-y-2.5">
                <div class="flex items-center justify-between">
                  <span class="font-bold text-slate-800">법인 정보 (페이지 하단 공통 바닥글)</span>
                  <label class="flex items-center gap-1.5 cursor-pointer font-semibold text-ez-red">
                    <input type="checkbox" bind:checked={settings.corporateFooter.enabled} class="accent-ez-red" />
                    <span>사용함</span>
                  </label>
                </div>
                <div class="grid grid-cols-1 gap-2">
                  <input type="text" bind:value={settings.corporateFooter.firmName} placeholder="법인 / 상호명 (예: 노무법인 청인)" class="w-full px-2.5 py-1.5 border border-slate-300 rounded bg-white" />
                  <input type="text" bind:value={settings.corporateFooter.address} placeholder="주소" class="w-full px-2.5 py-1.5 border border-slate-300 rounded bg-white" />
                  <input type="text" bind:value={settings.corporateFooter.contact} placeholder="전화 / 팩스 / 이메일" class="w-full px-2.5 py-1.5 border border-slate-300 rounded bg-white" />
                </div>
                <div class="flex items-center justify-between gap-3 pt-1">
                  <label class="flex items-center gap-1.5 text-slate-700 cursor-pointer">
                    <input type="checkbox" bind:checked={settings.corporateFooter.applyToBriefOnly} class="accent-ez-red" />
                    <span>'서면' 페이지에만 적용</span>
                  </label>
                  <label class="flex items-center gap-1 text-slate-600 shrink-0">
                    <span>하단 여백</span>
                    <input type="number" min="10" max="40" bind:value={settings.corporateFooter.bottomMarginMm} class="w-14 px-1.5 py-0.5 border border-slate-300 rounded bg-white text-center" />
                    <span>mm</span>
                  </label>
                </div>
              </div>
            </div>

          {:else if activeTab === 'security'}
            <div class="space-y-4">
              <div class="p-3.5 rounded-lg bg-slate-50 border border-slate-200 space-y-2.5">
                <div class="font-bold text-slate-800">개인정보 마스킹 기본 설정</div>
                <div class="flex items-center gap-2">
                  <span class="text-slate-600">마스킹 기호:</span>
                  {#each ['*', '●', '■'] as ch}
                    <button
                      onclick={() => (settings.maskChar = ch as '*' | '●' | '■')}
                      class={`px-3 py-1 rounded border font-mono ${settings.maskChar === ch ? 'bg-ez-red text-white border-ez-red font-bold' : 'bg-white border-slate-300'}`}
                    >{ch}</button>
                  {/each}
                </div>
                <label class="flex items-center gap-2 text-slate-700 cursor-pointer">
                  <input type="checkbox" bind:checked={settings.partialMasking} class="accent-ez-red" />
                  <span>부분 마스킹 미리보기 유지 (예: 890412-1****** / 김AA)</span>
                </label>
              </div>

              <div class="p-3.5 rounded-lg bg-slate-50 border border-slate-200 space-y-2">
                <div class="font-bold text-slate-800">PDF 저장 기본 보안 옵션</div>
                <label class="flex items-center gap-2 text-slate-700 cursor-pointer">
                  <input type="checkbox" bind:checked={settings.stripMetadata} class="accent-ez-red" />
                  <span>저장 시 작성자·수정 이력 메타데이터 자동 삭제</span>
                </label>
                <label class="flex items-center gap-2 text-slate-700 cursor-pointer">
                  <input type="checkbox" bind:checked={settings.normalizeA4} class="accent-ez-red" />
                  <span>영구 삭제 페이지 A4 크기 통일</span>
                </label>
              </div>
            </div>

          {:else}
            <div class="space-y-4">
              <div class="p-4 rounded-lg bg-slate-50 border border-slate-200 space-y-3">
                <div class="flex items-center justify-between">
                  <div>
                    <div class="font-bold text-slate-800">SuperPDF 버전 및 GitHub 자동 업데이트</div>
                    <div class="text-[11px] text-slate-500 mt-0.5">
                      현재 버전: <strong class="font-mono text-slate-800">v{appVersion}</strong> · 배포 저장소: <span class="font-mono">ryu982/superpdf</span>
                    </div>
                  </div>
                  {#if availableUpdate?.updateAvailable}
                    <span class="px-2 py-0.5 rounded-full bg-ez-red text-white font-bold text-[11px]">
                      v{availableUpdate.latestVersion} 사용 가능
                    </span>
                  {:else}
                    <span class="px-2 py-0.5 rounded-full bg-emerald-100 text-emerald-800 font-semibold text-[11px]">
                      최신 확인 준비됨
                    </span>
                  {/if}
                </div>

                <label class="flex items-center gap-2 text-slate-700 cursor-pointer pt-1">
                  <input type="checkbox" bind:checked={settings.autoCheckUpdates} class="accent-ez-red" />
                  <span>프로그램 실행 시 GitHub 최신 배포 버전 자동 확인</span>
                </label>

                <label class="flex items-start gap-2 text-slate-700 cursor-pointer pl-4">
                  <input
                    type="checkbox"
                    bind:checked={settings.silentAutoUpdate}
                    disabled={!settings.autoCheckUpdates}
                    class="mt-0.5 accent-ez-red"
                  />
                  <div>
                    <div class="font-semibold text-slate-800">무음 자동 업데이트 (잠수함 패치)</div>
                    <div class="text-[11px] text-slate-500">
                      백그라운드로 새 버전을 미리 내려받아 두고, 프로그램 종료 또는 재시작 시 전용 진행률 창(프로그레스바)을 띄워 설치·버전 검증을 완료합니다.
                    </div>
                  </div>
                </label>

                {#if stagedUpdate}
                  <div class="p-2.5 rounded border border-emerald-200 bg-emerald-50 text-emerald-900 flex items-center justify-between gap-2 text-[11px]">
                    <span>
                      ✨ <strong>v{stagedUpdate.version}</strong> 백그라운드 준비 완료 —
                      {stagedUpdate.silentCapable ? '프로그램 종료 시 자동 적용됩니다.' : '아래 버튼으로 업그레이드할 수 있습니다.'}
                    </span>
                    {#if onApplyStagedNow}
                      <button
                        onclick={() => {
                          open = false;
                          onApplyStagedNow();
                        }}
                        class="px-2.5 py-1 rounded bg-emerald-700 hover:bg-emerald-800 text-white font-bold shrink-0"
                      >
                        지금 업데이트 적용 · 재실행
                      </button>
                    {/if}
                  </div>
                {/if}

                <div class="flex flex-wrap items-center gap-2 pt-1">
                  <button
                    disabled={checkingUpdate || !onCheckUpdates}
                    onclick={async () => {
                      if (!onCheckUpdates) return;
                      checkingUpdate = true;
                      updateStatusText = null;
                      try {
                        const info = await onCheckUpdates();
                        if (info) {
                          updateStatusText = info.updateAvailable
                            ? `새 버전 v${info.latestVersion}이 배포되었습니다.`
                            : `현재 최신 버전(v${info.currentVersion})을 사용 중입니다.`;
                        }
                      } finally {
                        checkingUpdate = false;
                      }
                    }}
                    class="px-3.5 py-2 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold disabled:opacity-50"
                  >
                    {checkingUpdate ? 'GitHub 확인 중...' : '지금 업데이트 확인'}
                  </button>

                  {#if availableUpdate?.updateAvailable && onOpenUpdateModal}
                    <button
                      onclick={() => {
                        open = false;
                        onOpenUpdateModal();
                      }}
                      class="px-3.5 py-2 rounded border border-ez-red bg-ez-soft text-ez-redDark font-bold hover:bg-ez-red hover:text-white transition"
                    >
                      v{availableUpdate.latestVersion} 업데이트 진행
                    </button>
                  {/if}

                  <button
                    onclick={() => api.openExternalUrl('https://github.com/ryu982/superpdf/releases').catch(() => {})}
                    class="px-3 py-2 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700 font-semibold"
                  >
                    GitHub 릴리스 열기 ↗
                  </button>
                </div>

                {#if updateStatusText}
                  <div class="text-[11px] font-semibold text-slate-700 pt-1">{updateStatusText}</div>
                {/if}
              </div>

              <div class="p-3.5 rounded-lg bg-emerald-50/70 border border-emerald-200 text-[11px] text-emerald-900 leading-relaxed">
                <strong>개인정보 보호 안내:</strong> 열람·편집하는 PDF·한글·이미지 문서는 100% 로컬 PC에서만 처리되며 외부로 전송되지 않습니다. 업데이트 확인 기능은 GitHub 릴리스 버전 번호(<code class="font-mono">api.github.com/repos/ryu982/superpdf/releases/latest</code>)만 조회합니다.
              </div>
            </div>
          {/if}
        </div>
      </div>

      <!-- Footer -->
      <div class="px-5 py-3 bg-[#F4F5F7] border-t border-ez-line flex items-center justify-between text-xs">
        <button onclick={onResetDefaults} class="px-3 py-1.5 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700">
          전체 기본값 복원
        </button>
        <button
          onclick={() => {
            onApplyBackend();
            open = false;
          }}
          class="px-5 py-1.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold"
        >
          적용 및 닫기
        </button>
      </div>
    </div>
  </div>
{/if}
