<script lang="ts">
  import { listen } from '@tauri-apps/api/event';
  import { api, isTauri } from './api';
  import type { StagedUpdate, UpdateInfo, UpdateProgress } from './types';

  interface Props {
    open: boolean;
    info: UpdateInfo | null;
    staged?: StagedUpdate | null;
    onSkipVersion: (version: string) => void;
    onNotify: (msg: string, isError?: boolean) => void;
  }

  let { open = $bindable(false), info, staged = null, onSkipVersion, onNotify }: Props = $props();

  let updating = $state(false);
  let progress = $state<UpdateProgress | null>(null);
  let errorMsg = $state<string | null>(null);

  function formatSizeMb(bytes: number): string {
    if (!bytes || bytes <= 0) return '';
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }

  function formatDate(iso: string): string {
    if (!iso) return '';
    return iso.slice(0, 10);
  }

  async function handleStartUpdate() {
    if (!info || !isTauri()) return;
    if (!info.assetUrl || !info.assetName) {
      await api.openExternalUrl(info.releaseUrl).catch(() => {});
      return;
    }

    updating = true;
    errorMsg = null;

    if (staged && staged.version === info.latestVersion) {
      progress = {
        stage: 'applying',
        downloadedBytes: info.assetSizeBytes,
        totalBytes: info.assetSizeBytes,
        percent: 100,
        message: '미리 내려받은 업데이트를 즉시 적용하고 다시 시작합니다...',
      };
      try {
        const applied = await api.applyStagedUpdateNow(true);
        if (applied) return;
      } catch (e) {
        errorMsg = String(e);
        updating = false;
        onNotify(`업데이트 적용 실패: ${e}`, true);
        return;
      }
    }

    progress = {
      stage: 'downloading',
      downloadedBytes: 0,
      totalBytes: info.assetSizeBytes,
      percent: 0,
      message: 'GitHub 릴리스에서 업데이트 파일 다운로드 준비 중...',
    };

    let unlisten: (() => void) | null = null;
    try {
      unlisten = await listen<UpdateProgress>('superpdf://update-progress', (ev) => {
        progress = ev.payload;
      });
      await api.downloadAndApplyUpdate(info.assetUrl, info.assetName, info.installKind);
    } catch (e) {
      errorMsg = String(e);
      updating = false;
      onNotify(`업데이트 실패: ${e}`, true);
    } finally {
      unlisten?.();
    }
  }

  function handleWindowKeyDown(e: KeyboardEvent) {
    if (!open || updating) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      open = false;
    }
  }
</script>

<svelte:window onkeydown={handleWindowKeyDown} />

{#if open && info}
  <div
    class="fixed inset-0 z-50 bg-black/55 backdrop-blur-[1px] flex items-center justify-center p-4"
    onclick={(e) => {
      if (e.target === e.currentTarget && !updating) open = false;
    }}
    role="dialog"
    aria-modal="true"
    tabindex="-1"
    onkeydown={(e) => e.key === 'Escape' && !updating && (open = false)}
  >
    <div class="bg-white rounded-lg max-w-lg w-full shadow-2xl border border-ez-line overflow-hidden text-xs">
      <!-- Header -->
      <div class="px-5 py-3 bg-[#F4F5F7] border-b border-ez-line flex items-center justify-between">
        <div class="flex items-center gap-2">
          <span class="w-5 h-5 rounded-sm bg-ez-red text-white font-bold flex items-center justify-center text-[11px]">⬆</span>
          <h2 class="text-sm font-bold text-slate-900">SuperPDF 새 버전 업데이트</h2>
        </div>
        {#if !updating}
          <button
            onclick={() => (open = false)}
            class="w-7 h-7 rounded hover:bg-slate-200 text-slate-500 hover:text-slate-900 text-base flex items-center justify-center"
          >
            ×
          </button>
        {/if}
      </div>

      <!-- Body -->
      <div class="p-5 space-y-4">
        <div class="p-3.5 rounded-lg bg-ez-soft/40 border border-ez-softBorder/70 flex items-center justify-between gap-3">
          <div>
            <div class="text-slate-600">GitHub에 새로운 버전이 배포되었습니다.</div>
            <div class="mt-1 flex items-center gap-2">
              <span class="px-2 py-0.5 rounded bg-white border border-slate-300 font-mono text-slate-600">
                현재 v{info.currentVersion}
              </span>
              <span class="text-ez-red font-bold">→</span>
              <span class="px-2 py-0.5 rounded bg-ez-red text-white font-mono font-bold">
                최신 v{info.latestVersion}
              </span>
              {#if info.publishedAt}
                <span class="text-[11px] text-slate-500">{formatDate(info.publishedAt)}</span>
              {/if}
            </div>
          </div>
          <div class="text-right shrink-0">
            <div class="px-2 py-0.5 rounded-full bg-white border border-slate-200 text-[10px] font-bold text-slate-700">
              {info.installKind === 'installer' ? '설치형 업그레이드' : '포터블 자동 교체'}
            </div>
            {#if info.assetSizeBytes > 0}
              <div class="text-[10px] text-slate-500 mt-1">{formatSizeMb(info.assetSizeBytes)}</div>
            {/if}
          </div>
        </div>

        {#if info.releaseNotes.trim()}
          <div class="space-y-1">
            <div class="font-bold text-slate-700">변경 사항 ({info.releaseName || info.tagName})</div>
            <div class="max-h-44 overflow-y-auto thin-scroll p-3 rounded border border-slate-200 bg-slate-50 whitespace-pre-wrap text-[11px] text-slate-700 leading-relaxed">
              {info.releaseNotes.trim()}
            </div>
          </div>
        {/if}

        {#if updating && progress}
          <div class="p-3.5 rounded-lg border border-slate-200 bg-slate-50 space-y-2">
            <div class="flex items-center justify-between font-bold text-slate-800">
              <span>{progress.message}</span>
              <span class="font-mono text-ez-red">{progress.percent}%</span>
            </div>
            <div class="w-full h-2.5 rounded-full bg-slate-200 overflow-hidden">
              <div
                class="h-full bg-ez-red transition-all duration-150"
                style={`width: ${progress.percent}%;`}
              ></div>
            </div>
            {#if progress.totalBytes > 0 && progress.stage === 'downloading'}
              <div class="text-[11px] text-slate-500 text-right tabular-nums">
                {formatSizeMb(progress.downloadedBytes)} / {formatSizeMb(progress.totalBytes)}
              </div>
            {/if}
          </div>
        {/if}

        {#if errorMsg}
          <div class="p-3 rounded-lg border border-rose-200 bg-rose-50 text-rose-800 text-[11px] leading-relaxed">
            <strong>업데이트 중 오류가 발생했습니다:</strong> {errorMsg}
          </div>
        {/if}

        <div class="text-[11px] text-slate-500 leading-relaxed">
          {#if staged && staged.version === info.latestVersion && staged.silentCapable}
            이미 백그라운드로 다운로드·검증이 완료되었습니다. 아래 버튼을 누르거나 프로그램을 닫으면 <strong>업데이트 진행률 창(프로그레스바)</strong>이 표시되며, 실제 설치·버전 검증이 끝날 때까지 안전하게 대기한 뒤 적용됩니다.
          {:else if info.installKind === 'portable'}
            업데이트 적용을 누르면 최신 SuperPDF.exe를 내려받아 진행률 창에서 교체·검증한 뒤 <strong>SuperPDF가 자동으로 다시 실행</strong>됩니다.
          {:else}
            업데이트 적용을 누르면 최신 설치 패키지를 내려받아 진행률 창에서 설치·검증한 뒤 <strong>SuperPDF가 자동으로 다시 실행</strong>됩니다.
          {/if}
        </div>
      </div>

      <!-- Footer -->
      <div class="px-5 py-3 bg-[#F4F5F7] border-t border-ez-line flex items-center justify-between gap-2">
        <div class="flex items-center gap-2">
          <button
            disabled={updating}
            onclick={() => {
              onSkipVersion(info.latestVersion);
              open = false;
            }}
            class="px-2.5 py-1.5 rounded text-slate-500 hover:text-slate-800 hover:bg-slate-200/70 disabled:opacity-40"
          >
            이 버전 건너뛰기
          </button>
          <button
            disabled={updating}
            onclick={() => api.openExternalUrl(info.releaseUrl).catch(() => {})}
            class="px-2.5 py-1.5 rounded text-sky-700 hover:underline disabled:opacity-40"
          >
            GitHub 릴리스 보기 ↗
          </button>
        </div>

        <div class="flex items-center gap-2">
          <button
            disabled={updating}
            onclick={() => (open = false)}
            class="px-3.5 py-1.5 rounded border border-slate-300 bg-white hover:bg-slate-100 text-slate-700 font-semibold disabled:opacity-40"
          >
            {staged && staged.version === info.latestVersion && staged.silentCapable ? '종료 시 자동 적용' : '나중에'}
          </button>
          <button
            disabled={updating}
            onclick={handleStartUpdate}
            class="px-4 py-1.5 rounded bg-ez-red hover:bg-ez-redHover text-white font-bold disabled:opacity-50"
          >
            {updating ? '업데이트 적용 및 재실행 중...' : '지금 업데이트 적용 · 재실행'}
          </button>
        </div>
      </div>
    </div>
  </div>
{/if}
