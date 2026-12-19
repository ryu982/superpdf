<script lang="ts">
  import { open as openDialog } from '@tauri-apps/plugin-dialog';
  import { api, isTauri, stampImageUrl } from './api';
  import type { RegisteredStamp } from './types';

  type ModalTab = 'library' | 'upload' | 'create';
  type SealShape = 'circle' | 'square' | 'oval' | 'rect_horiz';

  interface Props {
    open: boolean;
    stamps: RegisteredStamp[];
    selectedStampId: string | null;
    stampSizeMm: number;
    stampOpacity: number;
    onStartStamping: (stamp: RegisteredStamp) => void;
    onNotify: (msg: string, isError?: boolean) => void;
  }

  let {
    open = $bindable(),
    stamps = $bindable(),
    selectedStampId = $bindable(),
    stampSizeMm = $bindable(),
    stampOpacity = $bindable(),
    onStartStamping,
    onNotify,
  }: Props = $props();

  let activeTab = $state<ModalTab>('library');
  let busy = $state(false);

  // Image file registration state
  let uploadPath = $state('');
  let uploadName = $state('');
  let uploadRemoveWhiteBg = $state(true);
  let uploadSizeMm = $state(24);

  // Text seal generator state
  let sealShape = $state<SealShape>('circle');
  let sealText = $state('청인직인');
  let sealSubText = $state('');
  let sealName = $state('');
  let sealColor = $state('#C81E1E');
  let sealFont = $state<'Gungsuh' | 'Batang' | 'Malgun Gothic'>('Gungsuh');
  let sealSizeMm = $state(22);
  let sealBorderDouble = $state(false);
  let canvasEl = $state<HTMLCanvasElement | null>(null);

  const selectedStamp = $derived(
    stamps.find((s) => s.id === selectedStampId) ?? stamps[0] ?? null,
  );

  function todayStampDate(): string {
    const d = new Date();
    const y = d.getFullYear();
    const m = String(d.getMonth() + 1).padStart(2, '0');
    const day = String(d.getDate()).padStart(2, '0');
    return `${y}. ${m}. ${day}.`;
  }

  function applyShapeDefaults(shape: SealShape) {
    sealShape = shape;
    if (shape === 'circle') {
      sealSizeMm = 22;
      if (!sealText.trim() || sealText === '원본대조필') sealText = '청인직인';
    } else if (shape === 'square') {
      sealSizeMm = 24;
      if (!sealText.trim() || sealText === '원본대조필') sealText = '대표이사인';
    } else if (shape === 'oval') {
      sealSizeMm = 18;
      if (!sealText.trim() || sealText.length > 4) sealText = '홍길동';
    } else {
      sealSizeMm = 42;
      if (!sealText.trim() || sealText === '청인직인') sealText = '원본대조필';
      if (!sealSubText.trim()) sealSubText = todayStampDate();
    }
  }

  function drawSealPreview(canvas: HTMLCanvasElement) {
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const clean = sealText.replace(/\s+/g, '') || '도장';
    const rawText = sealText.trim() || '원본대조필';
    const sub = sealSubText.trim();
    const fontFamily = `"${sealFont}", "Batang", "Malgun Gothic", serif`;

    if (sealShape === 'rect_horiz') {
      canvas.width = 520;
      canvas.height = sub ? 210 : 156;
    } else if (sealShape === 'oval') {
      canvas.width = 250;
      canvas.height = 400;
    } else {
      canvas.width = 400;
      canvas.height = 400;
    }

    const W = canvas.width;
    const H = canvas.height;
    ctx.clearRect(0, 0, W, H);
    ctx.strokeStyle = sealColor;
    ctx.fillStyle = sealColor;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';

    if (sealShape === 'circle') {
      const cx = W / 2;
      const cy = H / 2;
      const r = W * 0.45;
      ctx.lineWidth = 14;
      ctx.beginPath();
      ctx.arc(cx, cy, r, 0, Math.PI * 2);
      ctx.stroke();

      if (sealBorderDouble) {
        ctx.lineWidth = 4;
        ctx.beginPath();
        ctx.arc(cx, cy, r - 14, 0, Math.PI * 2);
        ctx.stroke();
      }

      const chars = Array.from(clean);
      if (chars.length <= 3) {
        // Vertical centered column
        const fs = chars.length === 1 ? 185 : chars.length === 2 ? 128 : 92;
        ctx.font = `900 ${fs}px ${fontFamily}`;
        const step = (r * 1.42) / chars.length;
        const startY = cy - ((chars.length - 1) * step) / 2;
        chars.forEach((ch, i) => {
          ctx.fillText(ch, cx, startY + i * step);
        });
      } else if (chars.length === 4) {
        // Classic 2x2 Korean seal layout: right column top->bottom, left column top->bottom
        const fs = 108;
        ctx.font = `900 ${fs}px ${fontFamily}`;
        const dx = 62;
        const dy = 64;
        ctx.fillText(chars[0], cx + dx, cy - dy);
        ctx.fillText(chars[1], cx + dx, cy + dy);
        ctx.fillText(chars[2], cx - dx, cy - dy);
        ctx.fillText(chars[3], cx - dx, cy + dy);
      } else {
        // Circular text around ring or multi-grid inside circle
        const cols = Math.ceil(Math.sqrt(chars.length));
        const rows = Math.ceil(chars.length / cols);
        const box = r * 1.28;
        const cellW = box / cols;
        const cellH = box / rows;
        const fs = Math.floor(Math.min(cellW, cellH) * 0.84);
        ctx.font = `900 ${fs}px ${fontFamily}`;
        chars.forEach((ch, idx) => {
          const col = Math.floor(idx / rows);
          const row = idx % rows;
          const x = cx + box / 2 - cellW * (col + 0.5);
          const y = cy - box / 2 + cellH * (row + 0.5);
          ctx.fillText(ch, x, y);
        });
      }
    } else if (sealShape === 'square') {
      const pad = 22;
      const bw = W - pad * 2;
      const bh = H - pad * 2;
      ctx.lineWidth = 15;
      ctx.strokeRect(pad, pad, bw, bh);

      if (sealBorderDouble) {
        ctx.lineWidth = 4;
        ctx.strokeRect(pad + 14, pad + 14, bw - 28, bh - 28);
      }

      const chars = Array.from(clean);
      const innerPad = sealBorderDouble ? 48 : 38;
      const iw = W - innerPad * 2;
      const ih = H - innerPad * 2;

      if (chars.length <= 2) {
        const fs = chars.length === 1 ? 210 : 140;
        ctx.font = `900 ${fs}px ${fontFamily}`;
        const step = ih / chars.length;
        chars.forEach((ch, i) => {
          ctx.fillText(ch, W / 2, innerPad + step * (i + 0.5));
        });
      } else {
        const cols = chars.length <= 4 ? 2 : chars.length <= 9 ? 3 : 4;
        const rows = Math.ceil(chars.length / cols);
        const cellW = iw / cols;
        const cellH = ih / rows;
        const fs = Math.floor(Math.min(cellW, cellH) * 0.86);
        ctx.font = `900 ${fs}px ${fontFamily}`;
        // Traditional Korean square seal reading: top-to-bottom per column, right-to-left columns
        chars.forEach((ch, idx) => {
          const col = Math.floor(idx / rows);
          const row = idx % rows;
          const x = W - innerPad - cellW * (col + 0.5);
          const y = innerPad + cellH * (row + 0.5);
          ctx.fillText(ch, x, y);
        });
      }
    } else if (sealShape === 'oval') {
      const cx = W / 2;
      const cy = H / 2;
      const rx = W * 0.43;
      const ry = H * 0.45;
      ctx.lineWidth = 13;
      ctx.beginPath();
      ctx.ellipse(cx, cy, rx, ry, 0, 0, Math.PI * 2);
      ctx.stroke();

      if (sealBorderDouble) {
        ctx.lineWidth = 3.5;
        ctx.beginPath();
        ctx.ellipse(cx, cy, rx - 13, ry - 13, 0, 0, Math.PI * 2);
        ctx.stroke();
      }

      const chars = Array.from(clean).slice(0, 5);
      const fs = chars.length <= 2 ? 112 : chars.length === 3 ? 92 : 74;
      ctx.font = `900 ${fs}px ${fontFamily}`;
      const span = ry * 1.48;
      const step = span / chars.length;
      const startY = cy - span / 2 + step / 2;
      chars.forEach((ch, i) => {
        ctx.fillText(ch, cx, startY + i * step);
      });
    } else {
      // Horizontal office rubber stamp (원본대조필 / 확인필)
      const pad = 16;
      const r = 18;
      const bw = W - pad * 2;
      const bh = H - pad * 2;
      ctx.lineWidth = 10;
      ctx.beginPath();
      ctx.roundRect(pad, pad, bw, bh, r);
      ctx.stroke();

      if (sealBorderDouble) {
        ctx.lineWidth = 3;
        ctx.beginPath();
        ctx.roundRect(pad + 10, pad + 10, bw - 20, bh - 20, Math.max(6, r - 6));
        ctx.stroke();
      }

      const maxTextW = bw - 56;
      let mainFs = rawText.length <= 4 ? 76 : rawText.length <= 6 ? 64 : 50;
      ctx.font = `900 ${mainFs}px ${fontFamily}`;
      while (ctx.measureText(rawText).width > maxTextW && mainFs > 28) {
        mainFs -= 2;
        ctx.font = `900 ${mainFs}px ${fontFamily}`;
      }

      if (sub) {
        const divY = H * 0.62;
        ctx.fillText(rawText, W / 2, H * 0.36);
        ctx.lineWidth = 3;
        ctx.beginPath();
        ctx.moveTo(pad + 22, divY);
        ctx.lineTo(W - pad - 22, divY);
        ctx.stroke();

        ctx.font = `700 32px "Malgun Gothic", sans-serif`;
        ctx.fillText(sub, W / 2, H * 0.79);
      } else {
        ctx.fillText(rawText, W / 2, H / 2 + 2);
      }
    }
  }

  $effect(() => {
    if (!open || activeTab !== 'create' || !canvasEl) return;
    // Touch reactive deps explicitly
    void sealShape;
    void sealText;
    void sealSubText;
    void sealColor;
    void sealFont;
    void sealBorderDouble;
    drawSealPreview(canvasEl);
  });

  async function pickStampImageFile() {
    if (!isTauri()) return;
    const picked = await openDialog({
      multiple: false,
      title: '도장 이미지 선택 (PNG · JPG · WEBP · BMP)',
      filters: [{ name: '이미지 파일', extensions: ['png', 'jpg', 'jpeg', 'webp', 'bmp'] }],
    });
    if (!picked || Array.isArray(picked)) return;
    uploadPath = picked;
    if (!uploadName.trim()) {
      const base = picked.split(/[\\/]/).pop() ?? '도장';
      uploadName = base.replace(/\.[^.]+$/, '');
    }
  }

  async function handleRegisterUpload(startImmediately: boolean) {
    if (!uploadPath.trim() || !isTauri()) return;
    busy = true;
    try {
      const created = await api.registerStampFromFile(
        uploadPath,
        uploadName.trim() || null,
        uploadRemoveWhiteBg,
        uploadSizeMm,
      );
      stamps = [...stamps, created];
      selectedStampId = created.id;
      stampSizeMm = created.defaultSizeMm;
      uploadPath = '';
      uploadName = '';
      onNotify(`"${created.name}" 도장을 등록했습니다.`);
      if (startImmediately) {
        open = false;
        onStartStamping(created);
      } else {
        activeTab = 'library';
      }
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      busy = false;
    }
  }

  async function handleRegisterGenerated(startImmediately: boolean) {
    if (!canvasEl || !isTauri()) return;
    drawSealPreview(canvasEl);
    const dataUrl = canvasEl.toDataURL('image/png');
    const b64 = dataUrl.replace(/^data:image\/png;base64,/, '');
    const finalName = sealName.trim() || sealText.trim() || '도장';

    busy = true;
    try {
      const created = await api.registerStampFromBytes(b64, finalName, false, sealSizeMm);
      stamps = [...stamps, created];
      selectedStampId = created.id;
      stampSizeMm = created.defaultSizeMm;
      sealName = '';
      onNotify(`"${created.name}" 텍스트 도장을 등록했습니다.`);
      if (startImmediately) {
        open = false;
        onStartStamping(created);
      } else {
        activeTab = 'library';
      }
    } catch (e) {
      onNotify(String(e), true);
    } finally {
      busy = false;
    }
  }

  async function handleDeleteStamp(stampId: string, name: string) {
    if (!isTauri()) return;
    try {
      const next = await api.deleteStamp(stampId);
      stamps = next;
      if (selectedStampId === stampId) {
        selectedStampId = next[0]?.id ?? null;
      }
      onNotify(`"${name}" 도장을 삭제했습니다.`);
    } catch (e) {
      onNotify(String(e), true);
    }
  }
</script>

{#if open}
  <div
    class="fixed inset-0 z-50 bg-black/50 backdrop-blur-[1px] flex items-center justify-center p-4"
    onclick={(e) => {
      if (e.target === e.currentTarget) open = false;
    }}
    role="presentation"
  >
    <div class="bg-white rounded-lg w-full max-w-[680px] max-h-[86vh] shadow-2xl border border-ez-line flex flex-col overflow-hidden text-xs">
      <!-- Header -->
      <div class="px-5 py-3 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between shrink-0">
        <div class="flex items-center gap-2">
          <span class="w-5 h-5 rounded-sm bg-ez-red text-white font-bold flex items-center justify-center text-[11px]">인</span>
          <h2 class="text-sm font-bold text-slate-900">도장 등록 및 날인</h2>
          <span class="text-[11px] text-slate-500">({stamps.length}개 등록됨)</span>
        </div>
        <button
          onclick={() => (open = false)}
          class="w-7 h-7 rounded hover:bg-slate-200 text-slate-500 hover:text-slate-900 flex items-center justify-center text-base"
        >
          ×
        </button>
      </div>

      <!-- Tabs -->
      <div class="px-5 pt-2 bg-[#FAFAFB] border-b border-ez-line flex items-end gap-1 shrink-0">
        {#each [
          { id: 'library', label: `보유 도장 (${stamps.length})` },
          { id: 'upload', label: '이미지 파일 등록 (배경 투명화)' },
          { id: 'create', label: '텍스트 도장 바로 만들기' },
        ] as tab}
          <button
            onclick={() => (activeTab = tab.id as ModalTab)}
            class={`px-3.5 py-2 rounded-t border border-b-0 -mb-px transition font-semibold ${
              activeTab === tab.id
                ? 'bg-white border-ez-line text-ez-red font-bold'
                : 'bg-transparent border-transparent text-slate-600 hover:bg-slate-200/50'
            }`}
          >
            {tab.label}
          </button>
        {/each}
      </div>

      <!-- Body -->
      <div class="flex-1 overflow-y-auto thin-scroll p-5 space-y-4">
        {#if activeTab === 'library'}
          {#if stamps.length === 0}
            <div class="py-10 px-6 rounded-lg border-2 border-dashed border-slate-300 bg-slate-50 text-center space-y-3">
              <div class="text-2xl">🔴</div>
              <div class="text-sm font-bold text-slate-800">아직 등록된 도장이 없습니다</div>
              <p class="text-slate-500 leading-relaxed">
                스캔한 인감·직인 이미지를 올리면 흰 배경을 자동으로 투명하게 바꿔주며,<br />
                이미지가 없어도 원형 직인·사각 직인·원본대조필 도장을 바로 만들 수 있습니다.
              </p>
              <div class="flex items-center justify-center gap-2 pt-2">
                <button
                  onclick={() => (activeTab = 'upload')}
                  class="px-4 py-2 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold"
                >
                  📂 이미지 도장 등록
                </button>
                <button
                  onclick={() => (activeTab = 'create')}
                  class="px-4 py-2 rounded border border-slate-300 bg-white hover:bg-ez-soft text-slate-800 font-bold"
                >
                  🖋 텍스트 도장 만들기
                </button>
              </div>
            </div>
          {:else}
            <div class="grid grid-cols-3 sm:grid-cols-4 gap-3">
              {#each stamps as stamp (stamp.id)}
                <div
                  onclick={() => {
                    selectedStampId = stamp.id;
                    stampSizeMm = stamp.defaultSizeMm;
                  }}
                  ondblclick={() => {
                    selectedStampId = stamp.id;
                    stampSizeMm = stamp.defaultSizeMm;
                    open = false;
                    onStartStamping(stamp);
                  }}
                  role="button"
                  tabindex="0"
                  onkeydown={(e) => {
                    if (e.key === 'Enter') {
                      selectedStampId = stamp.id;
                      stampSizeMm = stamp.defaultSizeMm;
                      open = false;
                      onStartStamping(stamp);
                    }
                  }}
                  class={`group relative rounded-lg border p-2.5 flex flex-col items-center gap-1.5 cursor-pointer transition ${
                    selectedStamp?.id === stamp.id
                      ? 'border-2 border-ez-red bg-ez-soft/40 shadow-sm'
                      : 'border-slate-200 bg-white hover:border-slate-400'
                  }`}
                >
                  <button
                    onclick={(e) => {
                      e.stopPropagation();
                      void handleDeleteStamp(stamp.id, stamp.name);
                    }}
                    class="absolute top-1.5 right-1.5 w-5 h-5 rounded-full bg-white/90 border border-slate-300 text-slate-500 hover:bg-rose-600 hover:text-white hover:border-rose-600 opacity-0 group-hover:opacity-100 flex items-center justify-center text-[11px] transition"
                    title="도장 삭제"
                  >
                    ×
                  </button>
                  <div
                    class="w-full h-24 rounded border border-slate-200 flex items-center justify-center p-2"
                    style="background-image: repeating-conic-gradient(#f1f5f9 0% 25%, #ffffff 0% 50%); background-size: 12px 12px;"
                  >
                    <img
                      src={stampImageUrl(stamp.id)}
                      alt={stamp.name}
                      class="max-w-full max-h-full object-contain pointer-events-none select-none"
                    />
                  </div>
                  <div class="w-full text-center">
                    <div class="font-bold text-slate-800 truncate">{stamp.name}</div>
                    <div class="text-[10px] text-slate-500">기본 {Math.round(stamp.defaultSizeMm)}mm</div>
                  </div>
                </div>
              {/each}
            </div>

            <!-- Stamp Placement Settings -->
            <div class="p-3.5 rounded-lg border border-slate-200 bg-slate-50 space-y-3">
              <div class="flex flex-wrap items-center justify-between gap-2">
                <div class="font-bold text-slate-800">날인 크기 설정 (A4 실측 기준)</div>
                <div class="flex items-center gap-1">
                  {#each [
                    { mm: 18, label: '18mm 개인인장' },
                    { mm: 24, label: '24mm 법인직인' },
                    { mm: 30, label: '30mm 대형' },
                    { mm: 42, label: '42mm 고무인' },
                  ] as preset}
                    <button
                      onclick={() => (stampSizeMm = preset.mm)}
                      class={`px-2 py-0.5 rounded border text-[11px] transition ${
                        Math.round(stampSizeMm) === preset.mm
                          ? 'border-ez-red bg-ez-red text-white font-bold'
                          : 'border-slate-300 bg-white text-slate-700 hover:bg-slate-100'
                      }`}
                    >
                      {preset.label}
                    </button>
                  {/each}
                </div>
              </div>

              <div class="grid grid-cols-1 sm:grid-cols-2 gap-4">
                <div class="flex items-center gap-2">
                  <span class="w-12 text-slate-600 shrink-0">크기</span>
                  <input type="range" min="10" max="65" step="1" bind:value={stampSizeMm} class="flex-1 accent-ez-red" />
                  <span class="w-12 text-right font-mono font-bold text-ez-red">{Math.round(stampSizeMm)}mm</span>
                </div>
                <div class="flex items-center gap-2">
                  <span class="w-12 text-slate-600 shrink-0">투명도</span>
                  <input type="range" min="0.35" max="1" step="0.05" bind:value={stampOpacity} class="flex-1 accent-ez-red" />
                  <span class="w-12 text-right font-mono font-bold text-slate-700">{Math.round(stampOpacity * 100)}%</span>
                </div>
              </div>
              <p class="text-[11px] text-slate-500">
                도장을 선택한 뒤 <strong>날인 시작</strong>을 누르면 PDF 페이지 위에서 마우스를 따라 실시간 미리보기가 표시되며, 클릭하는 위치에 투명 PNG로 날인됩니다.
              </p>
            </div>
          {/if}

        {:else if activeTab === 'upload'}
          <div class="space-y-4">
            <div class="p-4 rounded-lg border border-slate-200 bg-slate-50 space-y-3">
              <div class="font-bold text-slate-800">1. 도장 이미지 파일 선택</div>
              <div class="flex items-center gap-2">
                <input
                  type="text"
                  readonly
                  value={uploadPath}
                  placeholder="PNG, JPG, WEBP, BMP 도장 스캔 이미지를 선택하세요..."
                  class="flex-1 h-8 px-2.5 rounded border border-slate-300 bg-white text-slate-700"
                />
                <button
                  onclick={pickStampImageFile}
                  class="px-3.5 h-8 rounded bg-slate-800 hover:bg-slate-900 text-white font-bold shrink-0"
                >
                  파일 찾기...
                </button>
              </div>
            </div>

            <div class="grid grid-cols-1 sm:grid-cols-2 gap-3">
              <label class="space-y-1">
                <span class="font-bold text-slate-700">도장 이름</span>
                <input
                  type="text"
                  bind:value={uploadName}
                  placeholder="예: 회사 법인직인, 홍길동 인감"
                  class="w-full h-8 px-2.5 rounded border border-slate-300 focus:outline-none focus:border-ez-red"
                />
              </label>

              <label class="space-y-1">
                <span class="font-bold text-slate-700">기본 날인 크기 (mm)</span>
                <div class="flex items-center gap-2">
                  <input
                    type="number"
                    min="10"
                    max="65"
                    bind:value={uploadSizeMm}
                    class="w-20 h-8 px-2 rounded border border-slate-300 text-center font-bold"
                  />
                  <span class="text-slate-500">mm (개인 18 / 법인 24)</span>
                </div>
              </label>
            </div>

            <label class="flex items-start gap-2.5 p-3 rounded-lg border border-emerald-200 bg-emerald-50/70 cursor-pointer">
              <input type="checkbox" bind:checked={uploadRemoveWhiteBg} class="mt-0.5 accent-ez-red" />
              <div>
                <div class="font-bold text-emerald-900">흰 종이 배경 자동 투명화 (권장)</div>
                <div class="text-[11px] text-emerald-800 mt-0.5">
                  흰 종이에 찍어 스캔·촬영한 도장 사진에서 종이 배경만 자동으로 제거하고 붉은 인주·잉크 부분만 선명한 투명 PNG로 등록합니다.
                </div>
              </div>
            </label>

            <div class="flex items-center justify-end gap-2 pt-1">
              <button
                disabled={!uploadPath || busy}
                onclick={() => handleRegisterUpload(false)}
                class="px-4 py-2 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-800 font-bold disabled:opacity-40"
              >
                보관함에 등록만 하기
              </button>
              <button
                disabled={!uploadPath || busy}
                onclick={() => handleRegisterUpload(true)}
                class="px-4 py-2 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold disabled:opacity-40"
              >
                {busy ? '등록 중...' : '등록 후 바로 날인하기'}
              </button>
            </div>
          </div>

        {:else}
          <!-- Text Seal Generator -->
          <div class="grid grid-cols-1 md:grid-cols-[220px_1fr] gap-5 items-start">
            <div class="flex flex-col items-center gap-2">
              <div
                class="w-[210px] h-[210px] rounded-lg border border-slate-300 flex items-center justify-center p-3 shadow-inner"
                style="background-image: repeating-conic-gradient(#f1f5f9 0% 25%, #ffffff 0% 50%); background-size: 14px 14px;"
              >
                <canvas
                  bind:this={canvasEl}
                  class="max-w-full max-h-full object-contain"
                ></canvas>
              </div>
              <div class="text-[11px] text-slate-500">투명 배경 PNG 실시간 미리보기</div>
            </div>

            <div class="space-y-3">
              <div>
                <div class="font-bold text-slate-700 mb-1.5">도장 모양</div>
                <div class="grid grid-cols-4 gap-1.5">
                  {#each [
                    { id: 'circle', label: '원형 직인' },
                    { id: 'square', label: '사각 직인' },
                    { id: 'oval', label: '타원 막도장' },
                    { id: 'rect_horiz', label: '가로 고무인' },
                  ] as sh}
                    <button
                      onclick={() => applyShapeDefaults(sh.id as SealShape)}
                      class={`py-1.5 px-2 rounded border font-semibold transition ${
                        sealShape === sh.id
                          ? 'border-ez-red bg-ez-soft text-ez-redDark font-bold'
                          : 'border-slate-300 bg-white hover:bg-slate-50 text-slate-700'
                      }`}
                    >
                      {sh.label}
                    </button>
                  {/each}
                </div>
              </div>

              <div class="space-y-1">
                <div class="flex items-center justify-between">
                  <span class="font-bold text-slate-700">도장 문구</span>
                  <div class="flex items-center gap-1">
                    {#each ['청인직인', '대표이사인', '원본대조필', '확인필'] as preset}
                      <button
                        onclick={() => {
                          sealText = preset;
                          if (preset === '원본대조필' || preset === '확인필') {
                            sealShape = 'rect_horiz';
                            sealSizeMm = 42;
                          }
                        }}
                        class="px-1.5 py-0.5 rounded bg-slate-100 hover:bg-ez-soft text-[10px] text-slate-700"
                      >
                        {preset}
                      </button>
                    {/each}
                  </div>
                </div>
                <input
                  type="text"
                  bind:value={sealText}
                  maxlength="16"
                  placeholder="예: 청인직인, 홍길동인, 원본대조필"
                  class="w-full h-8 px-2.5 rounded border border-slate-300 font-bold focus:outline-none focus:border-ez-red"
                />
              </div>

              {#if sealShape === 'rect_horiz'}
                <label class="block space-y-1">
                  <span class="font-bold text-slate-700">하단 보조 문구 / 날짜 (선택)</span>
                  <input
                    type="text"
                    bind:value={sealSubText}
                    placeholder="예: 2026. 12. 20. (비워두면 1줄)"
                    class="w-full h-8 px-2.5 rounded border border-slate-300 focus:outline-none focus:border-ez-red"
                  />
                </label>
              {/if}

              <div class="grid grid-cols-2 gap-3">
                <label class="space-y-1">
                  <span class="font-bold text-slate-700">글꼴</span>
                  <select bind:value={sealFont} class="w-full h-8 px-2 rounded border border-slate-300 bg-white">
                    <option value="Gungsuh">궁서체 (전통 인장)</option>
                    <option value="Batang">바탕체 (명조)</option>
                    <option value="Malgun Gothic">맑은 고딕 (고무인)</option>
                  </select>
                </label>

                <label class="space-y-1">
                  <span class="font-bold text-slate-700">기본 크기 (mm)</span>
                  <input
                    type="number"
                    min="10"
                    max="65"
                    bind:value={sealSizeMm}
                    class="w-full h-8 px-2 rounded border border-slate-300 text-center font-bold"
                  />
                </label>
              </div>

              <div class="flex flex-wrap items-center justify-between gap-2 pt-0.5">
                <div class="flex items-center gap-1.5">
                  <span class="font-bold text-slate-700 mr-1">인주 색:</span>
                  {#each [
                    { hex: '#C81E1E', label: '인주 빨강' },
                    { hex: '#B91C1C', label: '진홍' },
                    { hex: '#1D4ED8', label: '청색' },
                    { hex: '#111827', label: '먹색' },
                  ] as col}
                    <button
                      onclick={() => (sealColor = col.hex)}
                      class={`w-6 h-6 rounded-full border transition ${
                        sealColor === col.hex ? 'ring-2 ring-offset-1 ring-ez-red border-white' : 'border-slate-300'
                      }`}
                      style={`background:${col.hex};`}
                      title={col.label}
                    ></button>
                  {/each}
                </div>
                <label class="flex items-center gap-1.5 cursor-pointer text-slate-700">
                  <input type="checkbox" bind:checked={sealBorderDouble} class="accent-ez-red" />
                  <span>이중 테두리</span>
                </label>
              </div>

              <label class="block space-y-1">
                <span class="font-bold text-slate-700">보관함 저장 이름 (선택)</span>
                <input
                  type="text"
                  bind:value={sealName}
                  placeholder={`비워두면 "${sealText.trim() || '도장'}" 으로 저장`}
                  class="w-full h-8 px-2.5 rounded border border-slate-300 focus:outline-none focus:border-ez-red"
                />
              </label>

              <div class="flex items-center justify-end gap-2 pt-1">
                <button
                  disabled={!sealText.trim() || busy}
                  onclick={() => handleRegisterGenerated(false)}
                  class="px-3.5 py-2 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-800 font-bold disabled:opacity-40"
                >
                  보관함에 등록
                </button>
                <button
                  disabled={!sealText.trim() || busy}
                  onclick={() => handleRegisterGenerated(true)}
                  class="px-4 py-2 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold disabled:opacity-40"
                >
                  {busy ? '생성 중...' : '등록 후 바로 날인하기'}
                </button>
              </div>
            </div>
          </div>
        {/if}
      </div>

      <!-- Footer -->
      <div class="px-5 py-3 bg-[#F4F5F7] border-t border-ez-line flex items-center justify-between shrink-0">
        <div class="text-[11px] text-slate-500">
          등록된 도장은 내 PC에만 영구 보관되며 PDF 저장 시 투명 PNG로 선명하게 합성됩니다.
        </div>
        <div class="flex items-center gap-2">
          <button
            onclick={() => (open = false)}
            class="px-3.5 py-1.5 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700 font-semibold"
          >
            닫기
          </button>
          {#if activeTab === 'library' && selectedStamp}
            <button
              onclick={() => {
                open = false;
                onStartStamping(selectedStamp);
              }}
              class="px-4 py-1.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold"
            >
              "{selectedStamp.name}" 날인 시작
            </button>
          {/if}
        </div>
      </div>
    </div>
  </div>
{/if}
