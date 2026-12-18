<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import type { Channel, PlayerSnapshot } from './lib/types';
  import { getFallbackArtDataUri } from './lib/art';

  interface DrawerStatePayload {
    open: boolean;
    upward: boolean;
    miniMode: boolean;
  }

  let snapshot = $state<PlayerSnapshot | null>(null);
  let lastSnapshotVersion = -1;
  let visible = $state(false);
  let upward = $state(false);
  let compact = $state(false);
  let failedThumbs = $state<Record<string, boolean>>({});
  let drawerListEl = $state<HTMLDivElement | null>(null);
  let canScrollTop = $state(false);
  let canScrollBottom = $state(false);

  let hideTimer: ReturnType<typeof setTimeout> | null = null;
  let rafId: number | null = null;
  let stateSeq = 0;

  const currentChannel = $derived.by<Channel | null>(() => {
    if (!snapshot || snapshot.channels.length === 0) return null;
    if (snapshot.currentChannelId) {
      const found = snapshot.channels.find((c) => c.id === snapshot!.currentChannelId);
      if (found) return found;
    }
    return snapshot.channels[0];
  });

  const isPlaying = $derived(snapshot?.status === 'playing');
  const isBuffering = $derived(snapshot?.status === 'buffering');
  const opacity = $derived(snapshot?.config.opacity ?? 0.96);
  const tint = $derived(currentChannel?.tint ?? '#f59e0b');
  const tintSoft = $derived(currentChannel?.tintSoft ?? 'rgba(245,158,11,0.18)');
  const tintRing = $derived(currentChannel?.tintRing ?? 'rgba(245,158,11,0.45)');
  const errorMsg = $derived(snapshot?.diagnostics.error ?? null);

  function channelCoverSrc(ch: Channel | null): string {
    if (!ch) return getFallbackArtDataUri('study');
    if (ch.thumbnailUrl && !failedThumbs[ch.id]) {
      return ch.thumbnailUrl;
    }
    return getFallbackArtDataUri(ch.artKind);
  }

  function handleThumbError(id: string) {
    failedThumbs = { ...failedThumbs, [id]: true };
  }

  function updateScrollMasks() {
    if (!drawerListEl) {
      canScrollTop = false;
      canScrollBottom = false;
      return;
    }
    const { scrollTop, scrollHeight, clientHeight } = drawerListEl;
    canScrollTop = scrollTop > 4;
    canScrollBottom = scrollTop + clientHeight < scrollHeight - 4;
  }

  function scrollActiveIntoView() {
    if (!drawerListEl) return;
    const activeRow = drawerListEl.querySelector('.d-row.active') as HTMLElement | null;
    if (!activeRow) return;
    const targetTop =
      activeRow.offsetTop - Math.max(0, (drawerListEl.clientHeight - activeRow.offsetHeight) / 2);
    drawerListEl.scrollTop = Math.max(0, targetTop);
  }

  function clearPendingAnim() {
    if (hideTimer) {
      clearTimeout(hideTimer);
      hideTimer = null;
    }
    if (rafId !== null) {
      cancelAnimationFrame(rafId);
      rafId = null;
    }
  }

  async function applyDrawerState(payload: DrawerStatePayload) {
    const seq = ++stateSeq;
    clearPendingAnim();
    upward = payload.upward;
    compact = payload.miniMode;

    if (payload.open) {
      visible = false;
      await tick();
      if (seq !== stateSeq) return;
      scrollActiveIntoView();
      updateScrollMasks();
      rafId = requestAnimationFrame(() => {
        rafId = null;
        if (seq !== stateSeq) return;
        visible = true;
        updateScrollMasks();
      });
    } else {
      visible = false;
      hideTimer = setTimeout(() => {
        hideTimer = null;
        if (seq !== stateSeq) return;
        invoke('commit_hide_drawer').catch(() => {});
      }, 135);
    }
  }

  function applySnapshot(incoming: PlayerSnapshot) {
    if (incoming.version < lastSnapshotVersion) return;
    lastSnapshotVersion = incoming.version;
    snapshot = incoming;
    compact = incoming.config.miniMode;
    tick().then(updateScrollMasks);
  }

  async function handleSelectChannel(id: string) {
    try {
      await invoke('select_channel', { channelId: id });
    } catch (e) {
      console.error('select_channel failed', e);
    }
  }

  async function handleRandom() {
    try {
      await invoke('random_channel');
    } catch (e) {
      console.error('random_channel failed', e);
    }
  }

  async function handleRefresh() {
    try {
      await invoke('refresh_channels');
    } catch (e) {
      console.error('refresh_channels failed', e);
    }
  }

  async function handleRetryPlay() {
    try {
      await invoke('toggle_play');
    } catch (e) {
      console.error('toggle_play failed', e);
    }
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.code === 'Escape') {
      e.preventDefault();
      invoke('close_drawer').catch(() => {});
    } else if (e.code === 'Space') {
      e.preventDefault();
      invoke('toggle_play').catch(() => {});
    }
  }

  onMount(() => {
    let unlistenPlayer: (() => void) | null = null;
    let unlistenDrawer: (() => void) | null = null;
    let disposed = false;

    (async () => {
      const stopPlayer = await listen<PlayerSnapshot>('player-state', (event) => {
        applySnapshot(event.payload);
      });
      if (disposed) {
        stopPlayer();
        return;
      }
      unlistenPlayer = stopPlayer;

      const stopDrawer = await listen<DrawerStatePayload>('drawer-state', (event) => {
        applyDrawerState(event.payload);
      });
      if (disposed) {
        stopDrawer();
        return;
      }
      unlistenDrawer = stopDrawer;

      try {
        const [snap, dState] = await Promise.all([
          invoke<PlayerSnapshot>('get_player_snapshot'),
          invoke<DrawerStatePayload>('get_drawer_state'),
        ]);
        if (disposed) return;

        applySnapshot(snap);
        upward = dState.upward;
        compact = dState.miniMode;
        await tick();
        if (disposed) return;

        scrollActiveIntoView();
        updateScrollMasks();

        await invoke('drawer_ready');
        if (disposed) return;

        if (dState.open) {
          rafId = requestAnimationFrame(() => {
            rafId = null;
            if (disposed) return;
            visible = true;
            updateScrollMasks();
          });
        }
      } catch (e) {
        console.error('Drawer init failed', e);
      }
    })();

    return () => {
      disposed = true;
      ++stateSeq;
      clearPendingAnim();
      if (unlistenPlayer) unlistenPlayer();
      if (unlistenDrawer) unlistenDrawer();
    };
  });
</script>

<svelte:window onkeydown={handleKeydown} oncontextmenu={(e) => e.preventDefault()} />

<div
  class="drawer-viewport"
  class:paused={!isPlaying}
  class:buffering={isBuffering}
  style="--tint: {tint}; --tint-soft: {tintSoft}; --tint-ring: {tintRing}; opacity: {opacity};"
>
  <div
    class="drawer-card"
    class:visible
    class:upward
    class:compact
    role="region"
    aria-label="Lofi Girl 频道列表"
  >
    <div class="drawer-head" class:compact>
      <div class="drawer-meta">
        <span class="live-dot"></span>
        <span>{snapshot?.channels.length ?? 0} 直播</span>
        {#if snapshot?.diagnostics.bitrateKbps && isPlaying && !compact}
          <span class="quality-badge">
            {snapshot.diagnostics.codec ?? 'AAC'} {snapshot.diagnostics.bitrateKbps}k
          </span>
        {/if}
      </div>
      <div class="drawer-tools">
        <button class="micro-btn" onclick={handleRandom} title="随机切台">
          <svg class="ico-xs" viewBox="0 0 24 24">
            <path d="M10.59 9.17L5.41 4 4 5.41l5.17 5.17 1.42-1.41zM14.5 4l2.04 2.04L4 18.59 5.41 20 17.96 7.46 20 9.5V4h-5.5zm.33 9.41l-1.41 1.41 3.13 3.13L14.5 20H20v-5.5l-2.04 2.04-3.13-3.13z" />
          </svg>
        </button>
        <button
          class="micro-btn"
          class:spinning={snapshot?.refreshingChannels}
          onclick={handleRefresh}
          title="刷新 @LofiGirl 实时直播列表"
        >
          <svg class="ico-xs" viewBox="0 0 24 24">
            <path d="M17.65 6.35A7.96 7.96 0 0 0 12 4a8 8 0 1 0 7.73 10h-2.08A6 6 0 1 1 12 6c1.66 0 3.14.69 4.22 1.78L13 11h7V4l-2.35 2.35z" />
          </svg>
        </button>
      </div>
    </div>

    <div
      class="drawer-list"
      class:compact
      class:fade-top={canScrollTop}
      class:fade-bottom={canScrollBottom}
      bind:this={drawerListEl}
      onscroll={updateScrollMasks}
    >
      {#each snapshot?.channels ?? [] as ch (ch.id)}
        {@const active = ch.id === currentChannel?.id}
        <button
          class="d-row"
          class:active
          onclick={() => handleSelectChannel(ch.id)}
          title={`${ch.title}${ch.subtitle ? ` — ${ch.subtitle}` : ''}${ch.watchingText ? ` (${ch.watchingText})` : ''}`}
        >
          <span class="d-thumb">
            <img
              class="art-img"
              src={channelCoverSrc(ch)}
              alt=""
              onerror={() => handleThumbError(ch.id)}
              draggable="false"
            />
          </span>
          <span class="d-name">{ch.title}</span>
          {#if active && isPlaying}
            <span class="eq d-eq"><span></span><span></span><span></span></span>
          {:else if active && isBuffering}
            <span class="buf-dot"></span>
          {/if}
          {#if !compact}
            <span class="d-tag">{ch.watchingText ?? ch.shortTag}</span>
          {/if}
        </button>
      {/each}
    </div>

    {#if errorMsg}
      <button class="error-strip" onclick={handleRetryPlay} title={errorMsg}>
        <span class="error-dot"></span>
        <span class="error-text">{errorMsg}</span>
      </button>
    {/if}
  </div>
</div>

<style>
  .drawer-viewport {
    width: 100vw;
    height: 100vh;
    padding: 6px;
    background: transparent;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }

  .drawer-card {
    width: 100%;
    height: 100%;
    border-radius: 14px;
    overflow: hidden;
    background:
      radial-gradient(120% 45% at 24% 0%, var(--tint-soft), transparent 72%),
      rgba(13, 15, 23, 0.94);
    border: 1px solid rgba(255, 255, 255, 0.13);
    box-shadow:
      0 6px 16px rgba(0, 0, 0, 0.44),
      inset 0 1px 0 rgba(255, 255, 255, 0.08);
    display: flex;
    flex-direction: column;
    opacity: 0;
    transform: translateY(-6px) scale(0.985);
    transform-origin: top center;
    transition:
      opacity 170ms cubic-bezier(0.22, 1, 0.36, 1),
      transform 170ms cubic-bezier(0.22, 1, 0.36, 1);
  }

  .drawer-card.upward {
    background:
      radial-gradient(120% 45% at 24% 100%, var(--tint-soft), transparent 72%),
      rgba(13, 15, 23, 0.94);
    transform: translateY(6px) scale(0.985);
    transform-origin: bottom center;
  }

  .drawer-card.visible {
    opacity: 1;
    transform: translateY(0) scale(1);
  }

  .drawer-head {
    height: 28px;
    padding: 0 8px 0 10px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    border-bottom: 1px solid rgba(255, 255, 255, 0.06);
    flex-shrink: 0;
  }

  .drawer-head.compact {
    padding: 0 7px 0 9px;
  }

  .drawer-meta {
    display: flex;
    align-items: center;
    gap: 5px;
    font-size: 10px;
    color: rgba(203, 213, 225, 0.72);
  }

  .live-dot {
    width: 5.5px;
    height: 5.5px;
    border-radius: 50%;
    background: #22c55e;
    box-shadow: 0 0 6px rgba(34, 197, 94, 0.7);
  }

  .quality-badge {
    font-size: 9px;
    padding: 1px 4px;
    border-radius: 4px;
    background: rgba(255, 255, 255, 0.07);
    color: var(--tint);
    font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
  }

  .drawer-tools {
    display: flex;
    align-items: center;
    gap: 2px;
  }

  .micro-btn {
    width: 19px;
    height: 19px;
    border: none;
    border-radius: 5px;
    background: transparent;
    color: rgba(226, 232, 240, 0.56);
    display: grid;
    place-items: center;
    cursor: pointer;
    padding: 0;
    transition: background 0.14s ease, color 0.14s ease;
  }

  .micro-btn:hover {
    background: rgba(255, 255, 255, 0.1);
    color: #fff;
  }

  .micro-btn.spinning svg {
    animation: spin 0.8s linear infinite;
  }

  .drawer-list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overflow-x: hidden;
    overscroll-behavior: contain;
    padding: 5px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    scrollbar-width: thin;
    scrollbar-color: rgba(255, 255, 255, 0.18) transparent;
  }

  .drawer-list.compact {
    padding: 4px 5px;
  }

  .drawer-list::-webkit-scrollbar {
    width: 3.5px;
  }

  .drawer-list::-webkit-scrollbar-track {
    background: transparent;
    margin: 4px 0;
  }

  .drawer-list::-webkit-scrollbar-thumb {
    background: rgba(255, 255, 255, 0.16);
    border-radius: 999px;
  }

  .drawer-list:hover::-webkit-scrollbar-thumb {
    background: rgba(255, 255, 255, 0.3);
  }

  .drawer-list::-webkit-scrollbar-thumb:hover {
    background: var(--tint);
  }

  .drawer-list.fade-top.fade-bottom {
    mask-image: linear-gradient(
      to bottom,
      transparent 0%,
      #000 12px,
      #000 calc(100% - 12px),
      transparent 100%
    );
    -webkit-mask-image: linear-gradient(
      to bottom,
      transparent 0%,
      #000 12px,
      #000 calc(100% - 12px),
      transparent 100%
    );
  }

  .drawer-list.fade-bottom:not(.fade-top) {
    mask-image: linear-gradient(to bottom, #000 0%, #000 calc(100% - 14px), transparent 100%);
    -webkit-mask-image: linear-gradient(to bottom, #000 0%, #000 calc(100% - 14px), transparent 100%);
  }

  .drawer-list.fade-top:not(.fade-bottom) {
    mask-image: linear-gradient(to bottom, transparent 0%, #000 14px, #000 100%);
    -webkit-mask-image: linear-gradient(to bottom, transparent 0%, #000 14px, #000 100%);
  }

  .d-row {
    height: 31px;
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 7px;
    padding: 0 7px;
    border-radius: 8px;
    border: none;
    background: transparent;
    color: rgba(226, 232, 240, 0.8);
    font-size: 11px;
    cursor: pointer;
    text-align: left;
    transition: background 0.14s ease, color 0.14s ease, box-shadow 0.18s ease;
  }

  .d-row:hover {
    background: rgba(255, 255, 255, 0.08);
    color: #fff;
  }

  .d-row.active {
    background: var(--tint-soft);
    box-shadow: inset 0 0 0 1px var(--tint-ring);
    color: #fff;
    font-weight: 600;
  }

  .d-thumb {
    width: 19px;
    height: 19px;
    border-radius: 5px;
    overflow: hidden;
    flex-shrink: 0;
    background: #141722;
  }

  .art-img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
    pointer-events: none;
  }

  .d-name {
    flex: 1;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .d-tag {
    font-size: 9.5px;
    opacity: 0.56;
    font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
    flex-shrink: 0;
  }

  .d-eq {
    margin-right: 2px;
  }

  .eq {
    display: inline-flex;
    align-items: flex-end;
    gap: 1.5px;
    height: 9px;
    flex-shrink: 0;
  }

  .eq span {
    width: 2px;
    border-radius: 1px;
    background: var(--tint);
    animation: eq-bounce 1.05s ease-in-out infinite;
  }

  .eq span:nth-child(1) {
    height: 55%;
    animation-delay: 0s;
  }
  .eq span:nth-child(2) {
    height: 100%;
    animation-delay: 0.18s;
  }
  .eq span:nth-child(3) {
    height: 40%;
    animation-delay: 0.36s;
  }

  .drawer-viewport.paused .eq span {
    animation-play-state: paused;
    height: 30%;
    opacity: 0.5;
  }

  .buf-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--tint);
    flex-shrink: 0;
    animation: pulse-dot 0.9s ease-in-out infinite;
  }

  .error-strip {
    width: 100%;
    height: 24px;
    flex-shrink: 0;
    padding: 0 10px;
    border: none;
    border-top: 1px solid rgba(248, 113, 113, 0.22);
    background: rgba(127, 29, 29, 0.44);
    color: #fecaca;
    font-size: 10px;
    display: flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
    text-align: left;
  }

  .error-dot {
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: #f87171;
    flex-shrink: 0;
  }

  .error-text {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .ico-xs {
    width: 11px;
    height: 11px;
    display: block;
    fill: currentColor;
  }

  @keyframes eq-bounce {
    0%,
    100% {
      transform: scaleY(0.35);
    }
    50% {
      transform: scaleY(1);
    }
  }

  @keyframes pulse-dot {
    0%,
    100% {
      opacity: 0.35;
      transform: scale(0.8);
    }
    50% {
      opacity: 1;
      transform: scale(1.1);
    }
  }

  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
