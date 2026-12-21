<script lang="ts">
  import type { ImageDetailedInfo, SiblingImageNav } from './types';

  interface Props {
    info: ImageDetailedInfo | null;
    loading: boolean;
    error: string | null;
    siblingNav: SiblingImageNav | null;
    canDeleteFile: boolean;
    deletingFile: boolean;
    onClose: () => void;
    onRevealInExplorer: () => void;
    onDeleteFile: () => void;
    onCopyText: (text: string, label: string) => void;
  }

  let {
    info,
    loading,
    error,
    siblingNav,
    canDeleteFile,
    deletingFile,
    onClose,
    onRevealInExplorer,
    onDeleteFile,
    onCopyText,
  }: Props = $props();

  let histMode = $state<'rgb' | 'luma'>('rgb');

  function formatBytes(bytes: number): string {
    if (bytes < 1024) return `${bytes.toLocaleString()} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }

  function formatTimestamp(ms: number | null): string {
    if (!ms) return '-';
    const d = new Date(ms);
    if (Number.isNaN(d.getTime())) return '-';
    const pad = (n: number) => String(n).padStart(2, '0');
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  }

  function buildHistAreaPath(bins: number[]): string {
    if (!bins || bins.length === 0) return '';
    const w = 256;
    const h = 68;
    const step = w / Math.max(1, bins.length - 1);
    let d = `M 0 ${h}`;
    for (let i = 0; i < bins.length; i++) {
      const x = (i * step).toFixed(1);
      const y = (h - (Math.min(100, Math.max(0, bins[i])) / 100) * (h - 4)).toFixed(1);
      d += ` L ${x} ${y}`;
    }
    d += ` L ${w} ${h} Z`;
    return d;
  }

  function buildHistLinePath(bins: number[]): string {
    if (!bins || bins.length === 0) return '';
    const w = 256;
    const h = 68;
    const step = w / Math.max(1, bins.length - 1);
    let d = '';
    for (let i = 0; i < bins.length; i++) {
      const x = (i * step).toFixed(1);
      const y = (h - (Math.min(100, Math.max(0, bins[i])) / 100) * (h - 4)).toFixed(1);
      d += `${i === 0 ? 'M' : ' L'} ${x} ${y}`;
    }
    return d;
  }

  const hasExposureStrip = $derived(
    Boolean(
      info?.exif &&
        (info.exif.focalLength ||
          info.exif.fNumber ||
          info.exif.exposureTime ||
          info.exif.iso !== null),
    ),
  );

  const cameraDisplay = $derived.by(() => {
    const ex = info?.exif;
    if (!ex) return null;
    const make = ex.make?.trim() ?? '';
    const model = ex.model?.trim() ?? '';
    if (!make && !model) return null;
    if (make && model && model.toLowerCase().startsWith(make.toLowerCase())) return model;
    return [make, model].filter(Boolean).join(' ');
  });

  const lensDisplay = $derived.by(() => {
    const ex = info?.exif;
    if (!ex) return null;
    const lm = ex.lensMake?.trim() ?? '';
    const lmod = ex.lensModel?.trim() ?? '';
    if (!lm && !lmod) return null;
    if (lm && lmod && lmod.toLowerCase().startsWith(lm.toLowerCase())) return lmod;
    return [lm, lmod].filter(Boolean).join(' ');
  });
</script>

<aside
  class="w-[320px] bg-[#1F2227] border-l border-white/10 text-slate-200 flex flex-col shrink-0 min-h-0 select-text"
>
  <!-- Header -->
  <div class="px-3 py-2 border-b border-white/10 bg-[#181B1F] flex items-center justify-between gap-2 shrink-0">
    <div class="flex items-center gap-2 min-w-0">
      <span class="w-5 h-5 rounded bg-emerald-500/20 text-emerald-300 border border-emerald-500/30 flex items-center justify-center text-[11.7px] font-extrabold shrink-0">i</span>
      <span class="font-bold text-white text-[12.7px] truncate">이미지 세부 정보</span>
      {#if info}
        <span class="px-1.5 py-0.5 rounded bg-ez-red/85 text-white text-[10.7px] font-bold tracking-wide shrink-0">
          {info.formatLabel}
        </span>
      {/if}
    </div>
    <div class="flex items-center gap-1.5 shrink-0">
      {#if siblingNav}
        <span class="text-[10.7px] font-mono text-slate-400 tabular-nums">
          {siblingNav.currentIndex + 1}/{siblingNav.totalCount}
        </span>
      {/if}
      <button
        onclick={onClose}
        class="w-6 h-6 rounded hover:bg-white/10 text-slate-400 hover:text-white flex items-center justify-center transition"
        title="이미지 정보 패널 닫기"
      >
        ×
      </button>
    </div>
  </div>

  <!-- Scrollable Inspector Body -->
  <div class="flex-1 overflow-y-auto thin-scroll p-3 space-y-3 text-[12.2px]">
    {#if loading && !info}
      <div class="py-10 flex flex-col items-center justify-center gap-2 text-slate-400">
        <div class="w-5 h-5 rounded-full border-2 border-emerald-400 border-t-transparent animate-spin"></div>
        <span>이미지 메타데이터 분석 중...</span>
      </div>
    {:else if error && !info}
      <div class="p-3 rounded-lg bg-rose-950/50 border border-rose-500/30 text-rose-200 text-[11.7px]">
        {error}
      </div>
    {:else if info}
      <!-- Filename & Quick Resolution Summary -->
      <div class="p-2.5 rounded-lg bg-white/[0.04] border border-white/10">
        <div class="font-bold text-white text-[13.2px] break-all leading-snug">{info.fileName}</div>
        <div class="mt-1.5 flex flex-wrap items-center gap-1.5 text-[11.2px] font-mono">
          <span class="px-1.5 py-0.5 rounded bg-sky-500/20 text-sky-200 border border-sky-400/25 font-bold">
            {info.widthPx.toLocaleString()} × {info.heightPx.toLocaleString()}
          </span>
          <span class="px-1.5 py-0.5 rounded bg-white/10 text-slate-200">
            {info.megapixels >= 0.1 ? `${info.megapixels.toFixed(2)} MP` : `${(info.widthPx * info.heightPx).toLocaleString()} px`}
          </span>
          <span class="px-1.5 py-0.5 rounded bg-white/10 text-slate-200">
            {formatBytes(info.fileSizeBytes)}
          </span>
          {#if info.frameCount > 1}
            <span class="px-1.5 py-0.5 rounded bg-amber-500/20 text-amber-200 border border-amber-400/30">
              {info.frameCount}프레임
            </span>
          {/if}
        </div>
      </div>

      <!-- Histogram + Dominant Palette -->
      <div class="p-2.5 rounded-lg bg-[#16191D] border border-white/10">
        <div class="flex items-center justify-between mb-1.5">
          <span class="text-[11.2px] font-bold uppercase tracking-wider text-slate-400">히스토그램 · 색 분포</span>
          <div class="flex items-center gap-1 text-[10.7px]">
            <button
              onclick={() => (histMode = 'rgb')}
              class={`px-1.5 py-0.5 rounded transition ${histMode === 'rgb' ? 'bg-white/20 text-white font-bold' : 'text-slate-400 hover:text-white'}`}
            >
              RGB
            </button>
            <button
              onclick={() => (histMode = 'luma')}
              class={`px-1.5 py-0.5 rounded transition ${histMode === 'luma' ? 'bg-white/20 text-white font-bold' : 'text-slate-400 hover:text-white'}`}
            >
              밝기
            </button>
          </div>
        </div>

        <div class="rounded bg-[#101215] border border-white/5 overflow-hidden relative">
          <svg viewBox="0 0 256 68" class="w-full h-[68px] block" preserveAspectRatio="none">
            <!-- Subtle vertical exposure grid lines -->
            <line x1="64" y1="0" x2="64" y2="68" stroke="rgba(255,255,255,0.06)" stroke-width="1" />
            <line x1="128" y1="0" x2="128" y2="68" stroke="rgba(255,255,255,0.09)" stroke-width="1" />
            <line x1="192" y1="0" x2="192" y2="68" stroke="rgba(255,255,255,0.06)" stroke-width="1" />
            {#if histMode === 'rgb'}
              <path d={buildHistAreaPath(info.histR)} fill="rgba(239, 68, 68, 0.34)" />
              <path d={buildHistAreaPath(info.histG)} fill="rgba(34, 197, 94, 0.32)" />
              <path d={buildHistAreaPath(info.histB)} fill="rgba(59, 130, 246, 0.36)" />
              <path d={buildHistLinePath(info.histR)} fill="none" stroke="rgba(248, 113, 113, 0.85)" stroke-width="1" />
              <path d={buildHistLinePath(info.histG)} fill="none" stroke="rgba(74, 222, 128, 0.85)" stroke-width="1" />
              <path d={buildHistLinePath(info.histB)} fill="none" stroke="rgba(96, 165, 250, 0.9)" stroke-width="1" />
            {:else}
              <path d={buildHistAreaPath(info.histLuma)} fill="rgba(226, 232, 240, 0.32)" />
              <path d={buildHistLinePath(info.histLuma)} fill="none" stroke="rgba(248, 250, 252, 0.92)" stroke-width="1.2" />
            {/if}
          </svg>
        </div>

        <div class="mt-2 flex items-center justify-between gap-2 text-[11.2px]">
          <span class="text-slate-400">평균 밝기 <strong class="text-slate-200 font-mono">{info.avgBrightnessPct}%</strong></span>
          {#if info.dominantColors.length > 0}
            <div class="flex items-center gap-1">
              {#each info.dominantColors as hex}
                <button
                  onclick={() => onCopyText(hex, `색상 코드 ${hex}`)}
                  class="w-4 h-4 rounded-sm border border-white/25 hover:scale-110 transition shadow-sm"
                  style={`background:${hex};`}
                  title={`주요 색상 ${hex} (클릭해 복사)`}
                ></button>
              {/each}
            </div>
          {/if}
        </div>
      </div>

      <!-- Camera Exposure Strip (Lightroom / Honeyview Style) -->
      {#if hasExposureStrip && info.exif}
        <div class="grid grid-cols-4 gap-1 text-center">
          <div class="p-1.5 rounded bg-white/[0.05] border border-white/10">
            <div class="text-[10.2px] text-slate-400">초점</div>
            <div class="font-mono font-bold text-amber-300 text-[11.7px] truncate">
              {info.exif.focalLength35mm ?? info.exif.focalLength ?? '-'}
            </div>
          </div>
          <div class="p-1.5 rounded bg-white/[0.05] border border-white/10">
            <div class="text-[10.2px] text-slate-400">조리개</div>
            <div class="font-mono font-bold text-emerald-300 text-[11.7px] truncate">
              {info.exif.fNumber ?? '-'}
            </div>
          </div>
          <div class="p-1.5 rounded bg-white/[0.05] border border-white/10">
            <div class="text-[10.2px] text-slate-400">셔터</div>
            <div class="font-mono font-bold text-sky-300 text-[11.7px] truncate">
              {info.exif.exposureTime ?? '-'}
            </div>
          </div>
          <div class="p-1.5 rounded bg-white/[0.05] border border-white/10">
            <div class="text-[10.2px] text-slate-400">ISO</div>
            <div class="font-mono font-bold text-rose-300 text-[11.7px] truncate">
              {info.exif.iso ?? '-'}
            </div>
          </div>
        </div>
      {/if}

      <!-- Section 1: Image Specs -->
      <div class="rounded-lg bg-white/[0.03] border border-white/10 overflow-hidden">
        <div class="px-2.5 py-1.5 bg-white/[0.04] border-b border-white/10 text-[11.2px] font-bold text-slate-300">
          이미지 사양
        </div>
        <dl class="divide-y divide-white/[0.06] text-[11.7px]">
          <div class="px-2.5 py-1.5 flex justify-between gap-2">
            <dt class="text-slate-300/90 shrink-0">해상도</dt>
            <dd class="text-right font-mono text-slate-100">{info.widthPx.toLocaleString()} × {info.heightPx.toLocaleString()} px</dd>
          </div>
          <div class="px-2.5 py-1.5 flex justify-between gap-2">
            <dt class="text-slate-300/90 shrink-0">화면비 · 방향</dt>
            <dd class="text-right text-slate-100">{info.aspectRatioLabel} · {info.orientationLabel.split(' ')[0]}</dd>
          </div>
          <div class="px-2.5 py-1.5 flex justify-between gap-2">
            <dt class="text-slate-300/90 shrink-0">색상 · 비트심도</dt>
            <dd class="text-right text-slate-100">
              {info.colorType}
              {#if info.hasAlpha}
                <span class="text-[10.7px] text-emerald-300">
                  ({info.hasTransparentPixels ? '투명 영역 포함' : '불투명 알파'})
                </span>
              {/if}
            </dd>
          </div>
          {#if info.dpiX && info.dpiY}
            <div class="px-2.5 py-1.5 flex justify-between gap-2">
              <dt class="text-slate-300/90 shrink-0">해상도 (DPI)</dt>
              <dd class="text-right font-mono text-slate-100">
                {Math.round(info.dpiX)} × {Math.round(info.dpiY)} DPI
              </dd>
            </div>
          {/if}
          {#if info.printSizeMm}
            <div class="px-2.5 py-1.5 flex justify-between gap-2">
              <dt class="text-slate-300/90 shrink-0">인쇄 크기</dt>
              <dd class="text-right font-mono text-slate-100">
                {(info.printSizeMm[0] / 10).toFixed(1)} × {(info.printSizeMm[1] / 10).toFixed(1)} cm
              </dd>
            </div>
          {/if}
          {#if info.colorSpace}
            <div class="px-2.5 py-1.5 flex justify-between gap-2">
              <dt class="text-slate-300/90 shrink-0">색 공간</dt>
              <dd class="text-right text-slate-100">{info.colorSpace}</dd>
            </div>
          {/if}
          {#if info.iccProfile}
            <div class="px-2.5 py-1.5 flex justify-between gap-2">
              <dt class="text-slate-300/90 shrink-0">ICC 프로파일</dt>
              <dd class="text-right text-slate-100 break-all">{info.iccProfile}</dd>
            </div>
          {/if}
          {#if info.formatDetail}
            <div class="px-2.5 py-1.5 flex justify-between gap-2">
              <dt class="text-slate-300/90 shrink-0">인코딩 상세</dt>
              <dd class="text-right text-slate-100">{info.formatDetail}</dd>
            </div>
          {/if}
          {#if info.compressionRatio}
            <div class="px-2.5 py-1.5 flex justify-between gap-2">
              <dt class="text-slate-300/90 shrink-0">압축률</dt>
              <dd class="text-right font-mono text-slate-100">{info.compressionRatio}</dd>
            </div>
          {/if}
          {#if info.exifOrientation}
            <div class="px-2.5 py-1.5 flex justify-between gap-2">
              <dt class="text-slate-300/90 shrink-0">EXIF 방향</dt>
              <dd class="text-right text-slate-100">{info.exifOrientation}</dd>
            </div>
          {/if}
        </dl>
      </div>

      <!-- Section 2: Camera & EXIF -->
      {#if info.exif}
        <div class="rounded-lg bg-white/[0.03] border border-white/10 overflow-hidden">
          <div class="px-2.5 py-1.5 bg-white/[0.04] border-b border-white/10 text-[11.2px] font-bold text-slate-300">
            카메라 · 촬영 정보 (EXIF)
          </div>
          <dl class="divide-y divide-white/[0.06] text-[11.7px]">
            {#if cameraDisplay}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">카메라</dt>
                <dd class="text-right text-white font-semibold break-words">{cameraDisplay}</dd>
              </div>
            {/if}
            {#if lensDisplay}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">렌즈</dt>
                <dd class="text-right text-slate-100 break-words">{lensDisplay}</dd>
              </div>
            {/if}
            {#if info.exif.dateTaken}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">촬영 일시</dt>
                <dd class="text-right font-mono text-slate-100">{info.exif.dateTaken}</dd>
              </div>
            {/if}
            {#if info.exif.focalLength}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">초점 거리</dt>
                <dd class="text-right font-mono text-slate-100">
                  {info.exif.focalLength}{info.exif.focalLength35mm ? ` (35mm 환산 ${info.exif.focalLength35mm})` : ''}
                </dd>
              </div>
            {/if}
            {#if info.exif.exposureProgram}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">노출 모드</dt>
                <dd class="text-right text-slate-100">{info.exif.exposureProgram}</dd>
              </div>
            {/if}
            {#if info.exif.exposureBias}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">노출 보정</dt>
                <dd class="text-right font-mono text-slate-100">{info.exif.exposureBias}</dd>
              </div>
            {/if}
            {#if info.exif.meteringMode}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">측광 방식</dt>
                <dd class="text-right text-slate-100">{info.exif.meteringMode}</dd>
              </div>
            {/if}
            {#if info.exif.whiteBalance}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">화이트 밸런스</dt>
                <dd class="text-right text-slate-100">{info.exif.whiteBalance}</dd>
              </div>
            {/if}
            {#if info.exif.flash}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">플래시</dt>
                <dd class="text-right text-slate-100">{info.exif.flash}</dd>
              </div>
            {/if}
            {#if info.exif.software}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">소프트웨어</dt>
                <dd class="text-right text-slate-100 break-words">{info.exif.software}</dd>
              </div>
            {/if}
            {#if info.exif.artist}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">작성자</dt>
                <dd class="text-right text-slate-100 break-words">{info.exif.artist}</dd>
              </div>
            {/if}
            {#if info.exif.copyright}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">저작권</dt>
                <dd class="text-right text-slate-100 break-words">{info.exif.copyright}</dd>
              </div>
            {/if}
          </dl>
        </div>
      {/if}

      <!-- Section 3: GPS -->
      {#if info.exif?.gps}
        {@const gps = info.exif.gps}
        <div class="rounded-lg bg-white/[0.03] border border-white/10 overflow-hidden">
          <div class="px-2.5 py-1.5 bg-white/[0.04] border-b border-white/10 text-[11.2px] font-bold text-slate-300 flex items-center justify-between">
            <span>위치 정보 (GPS)</span>
            <button
              onclick={() => onCopyText(`${gps.latitude}, ${gps.longitude}`, 'GPS 좌표')}
              class="text-[10.7px] text-sky-300 hover:underline font-normal"
            >
              좌표 복사
            </button>
          </div>
          <dl class="divide-y divide-white/[0.06] text-[11.7px]">
            <div class="px-2.5 py-1.5 flex justify-between gap-2">
              <dt class="text-slate-300/90 shrink-0">위도</dt>
              <dd class="text-right font-mono text-slate-100">{gps.latDms}</dd>
            </div>
            <div class="px-2.5 py-1.5 flex justify-between gap-2">
              <dt class="text-slate-300/90 shrink-0">경도</dt>
              <dd class="text-right font-mono text-slate-100">{gps.lngDms}</dd>
            </div>
            <div class="px-2.5 py-1.5 flex justify-between gap-2">
              <dt class="text-slate-300/90 shrink-0">좌표</dt>
              <dd class="text-right font-mono text-slate-200">{gps.latitude.toFixed(6)}, {gps.longitude.toFixed(6)}</dd>
            </div>
            {#if gps.altitudeM !== null}
              <div class="px-2.5 py-1.5 flex justify-between gap-2">
                <dt class="text-slate-300/90 shrink-0">고도</dt>
                <dd class="text-right font-mono text-slate-100">{gps.altitudeM.toFixed(1)} m</dd>
              </div>
            {/if}
          </dl>
        </div>
      {/if}

      <!-- Section 4: File Details -->
      <div class="rounded-lg bg-white/[0.03] border border-white/10 overflow-hidden">
        <div class="px-2.5 py-1.5 bg-white/[0.04] border-b border-white/10 text-[11.2px] font-bold text-slate-300">
          파일 정보
        </div>
        <dl class="divide-y divide-white/[0.06] text-[11.7px]">
          <div class="px-2.5 py-1.5 flex justify-between gap-2">
            <dt class="text-slate-300/90 shrink-0">크기</dt>
            <dd class="text-right font-mono text-slate-100">
              {formatBytes(info.fileSizeBytes)}
              <span class="block text-[10.2px] text-slate-400">({info.fileSizeBytes.toLocaleString()} bytes)</span>
            </dd>
          </div>
          <div class="px-2.5 py-1.5 flex justify-between gap-2">
            <dt class="text-slate-300/90 shrink-0">수정 일시</dt>
            <dd class="text-right font-mono text-slate-100">{formatTimestamp(info.modifiedMs)}</dd>
          </div>
          <div class="px-2.5 py-1.5 flex justify-between gap-2">
            <dt class="text-slate-300/90 shrink-0">생성 일시</dt>
            <dd class="text-right font-mono text-slate-100">{formatTimestamp(info.createdMs)}</dd>
          </div>
          <div class="px-2.5 py-1.5">
            <dt class="text-slate-300/90 mb-0.5">저장 경로</dt>
            <dd class="font-mono text-[10.7px] text-slate-300 break-all leading-relaxed">{info.folderPath}</dd>
          </div>
        </dl>
      </div>

      <!-- Section 5: Extra Container Text Tags (PNG tEXt etc.) -->
      {#if info.extraTags.length > 0}
        <div class="rounded-lg bg-white/[0.03] border border-white/10 overflow-hidden">
          <div class="px-2.5 py-1.5 bg-white/[0.04] border-b border-white/10 text-[11.2px] font-bold text-slate-300">
            추가 메타데이터 ({info.extraTags.length})
          </div>
          <dl class="divide-y divide-white/[0.06] text-[11.2px]">
            {#each info.extraTags as [k, v]}
              <div class="px-2.5 py-1.5">
                <dt class="text-slate-300/90 font-semibold">{k}</dt>
                <dd class="text-slate-200 break-all mt-0.5">{v}</dd>
              </div>
            {/each}
          </dl>
        </div>
      {/if}
    {/if}
  </div>

  <!-- Bottom Quick Actions -->
  {#if info}
    <div class="p-2.5 border-t border-white/10 bg-[#181B1F] flex flex-col gap-1.5 shrink-0">
      <div class="grid grid-cols-2 gap-1.5">
        <button
          onclick={onRevealInExplorer}
          class="px-2 py-1.5 rounded bg-white/10 hover:bg-white/15 text-slate-100 text-[11.7px] font-semibold transition flex items-center justify-center gap-1"
          title="Windows 탐색기에서 이 이미지 파일 위치 열기"
        >
          <span>📂</span><span>폴더 열기</span>
        </button>
        <button
          onclick={() => onCopyText(info.filePath, '파일 경로')}
          class="px-2 py-1.5 rounded bg-white/10 hover:bg-white/15 text-slate-100 text-[11.7px] font-semibold transition flex items-center justify-center gap-1"
          title="전체 파일 경로 복사"
        >
          <span>📋</span><span>경로 복사</span>
        </button>
      </div>
      {#if canDeleteFile}
        <button
          onclick={onDeleteFile}
          disabled={deletingFile}
          class="w-full px-2.5 py-1.5 rounded bg-rose-600/85 hover:bg-rose-600 disabled:opacity-50 text-white text-[11.7px] font-bold transition flex items-center justify-center gap-1.5"
          title="이 이미지 파일을 Windows 휴지통으로 삭제하고 다음 이미지로 이동 (Delete)"
        >
          <span>🗑</span><span>{deletingFile ? '삭제 중...' : '이미지 파일 삭제 (Del)'}</span>
        </button>
      {/if}
    </div>
  {/if}
</aside>
