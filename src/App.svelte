<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import type { Channel, PlayerSnapshot } from './lib/types';
  import { getFallbackArtDataUri } from './lib/art';

  // Exact logical layout constants synced with src-tauri/src/system/window_manager.rs
  const WINDOW_PAD = 6;
  const CARD_WIDTH = 308;
  const CARD_HEIGHT = 68;
  const CAPSULE_WIDTH = 224;
  const CAPSULE_HEIGHT = 40;
  const CAPSULE_POPOVER_GAP = 6;
  const DRAWER_HEADER_HEIGHT = 28;
  const DRAWER_ROW_HEIGHT = 33;
  const DRAWER_MAX_LIST_HEIGHT = 206; // ~6.2 visible rows + sleek scrollbar when channels > 6
  const DRAWER_VPAD = 10;
  const ERROR_BAR_HEIGHT = 24;
  const CLOSE_ANIM_MS = 215;

  interface WindowAnchorState {
    fixedCanvas: boolean;
    anchorBottom: boolean;
  }

  let snapshot = $state<PlayerSnapshot | null>(null);
  let lastSnapshotVersion = 0;

  // Single tokenized transition controller owning all drawer animations & OS window regions/resizes
  let fixedCanvas = $state(false);
  let drawerTargetOpen = $state(false);
  let drawerMounted = $state(false);
  let drawerExpanded = $state(false);
  let drawerUpward = $state(false);
  let windowExpanded = false;
  let isTransitioning = false;
  let transitionToken = 0;
  let closeTimer: ReturnType<typeof setTimeout> | null = null;
  let raf1: number | null = null;
  let raf2: number | null = null;

  let drawerListEl = $state<HTMLDivElement | null>(null);
  let canScrollTop = $state(false);
  let canScrollBottom = $state(false);
  let failedThumbs = $state<Record<string, boolean>>({});
  let localVolume = $state(0.72);
  let draggingVolume = $state(false);

  const currentChannel = $derived.by<Channel | null>(() => {
    if (!snapshot) return null;
    return (
      snapshot.channels.find((c) => c.id === snapshot!.currentChannelId) ??
      snapshot.channels[0] ??
      null
    );
  });

  const isPlaying = $derived(snapshot?.status === 'playing');
  const isBuffering = $derived(snapshot?.status === 'buffering');
  const isActive = $derived(isPlaying || isBuffering);
  const isMini = $derived(snapshot?.config.miniMode ?? false);
  const isPinned = $derived(snapshot?.config.alwaysOnTop ?? true);
  const isMuted = $derived(snapshot?.config.muted ?? false);
  const opacity = $derived(snapshot?.config.opacity ?? 0.96);
  const errorMsg = $derived(snapshot?.diagnostics.error ?? null);

  const tint = $derived(currentChannel?.tint ?? '#f59e0b');
  const tintSoft = $derived(currentChannel?.tintSoft ?? 'rgba(245, 158, 11, 0.26)');
  const tintRing = $derived(currentChannel?.tintRing ?? 'rgba(245, 158, 11, 0.45)');

  const drawerTargetHeight = $derived.by(() => {
    const rows = Math.max(1, snapshot?.channels.length ?? 1);
    const listHeight = Math.min(rows * DRAWER_ROW_HEIGHT, DRAWER_MAX_LIST_HEIGHT);
    return DRAWER_HEADER_HEIGHT + listHeight + DRAWER_VPAD;
  });

  function computeCollapsedHeight(): number {
    const hasErr = Boolean(errorMsg) && !isMini;
    const extraErr = hasErr ? ERROR_BAR_HEIGHT : 0;
    return (isMini ? CAPSULE_HEIGHT : CARD_HEIGHT + extraErr) + WINDOW_PAD * 2;
  }

  function computeWindowDimensions(withDrawer: boolean) {
    const hasErr = Boolean(errorMsg) && !isMini;
    const extraErr = hasErr ? ERROR_BAR_HEIGHT : 0;

    if (isMini) {
      const extra = withDrawer ? CAPSULE_POPOVER_GAP + drawerTargetHeight : 0;
      return {
        width: CAPSULE_WIDTH + WINDOW_PAD * 2,
        height: CAPSULE_HEIGHT + extra + WINDOW_PAD * 2,
        extraHeight: CAPSULE_POPOVER_GAP + drawerTargetHeight,
      };
    }

    const extra = withDrawer ? drawerTargetHeight : 0;
    return {
      width: CARD_WIDTH + WINDOW_PAD * 2,
      height: CARD_HEIGHT + extraErr + extra + WINDOW_PAD * 2,
      extraHeight: drawerTargetHeight,
    };
  }

  async function syncDrawerRegion(open: boolean) {
    if (!fixedCanvas) return;
    try {
      await invoke('set_drawer_region', {
        open,
        collapsedHeight: computeCollapsedHeight(),
      });
    } catch {
      // ignore if window is transitioning
    }
  }

  async function applyWindowSize(withDrawer: boolean, anchorBottom: boolean) {
    if (!snapshot || fixedCanvas) return;
    const { width, height } = computeWindowDimensions(withDrawer);
    try {
      await invoke('resize_player_window', { width, height, anchorBottom });
    } catch {
      // Ignore if window is transitioning
    }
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
    // Scroll ONLY drawerListEl directly (never Element.scrollIntoView, which can scroll outer viewport!)
    const targetTop =
      activeRow.offsetTop - Math.max(0, (drawerListEl.clientHeight - activeRow.offsetHeight) / 2);
    drawerListEl.scrollTop = Math.max(0, targetTop);
  }

  function nextFrame(): Promise<void> {
    return new Promise((resolve) => {
      raf1 = requestAnimationFrame(() => {
        raf1 = null;
        resolve();
      });
    });
  }

  function cancelPendingMotion() {
    if (closeTimer) {
      clearTimeout(closeTimer);
      closeTimer = null;
    }
    if (raf1 !== null) {
      cancelAnimationFrame(raf1);
      raf1 = null;
    }
    if (raf2 !== null) {
      cancelAnimationFrame(raf2);
      raf2 = null;
    }
  }

  async function openDrawer() {
    const token = ++transitionToken;
    cancelPendingMotion();
    drawerTargetOpen = true;

    // If interrupting an in-progress close, re-expand smoothly in place
    if (drawerMounted) {
      isTransitioning = false;
      if (fixedCanvas) {
        await syncDrawerRegion(true);
        if (token !== transitionToken) return;
      }
      drawerExpanded = true;
      await tick();
      if (token !== transitionToken) return;
      scrollActiveIntoView();
      updateScrollMasks();
      return;
    }

    isTransitioning = true;

    if (fixedCanvas) {
      // Windows zero-flicker path: NEVER resize HWND! Just unclip SetWindowRgn (<0.05ms) and animate in GPU!
      await syncDrawerRegion(true);
      if (token !== transitionToken) return;
    } else if (!windowExpanded) {
      const { extraHeight } = computeWindowDimensions(true);
      let upward = false;
      try {
        upward = await invoke<boolean>('check_drawer_upward', { extraHeight });
      } catch {
        upward = false;
      }
      if (token !== transitionToken) return;

      drawerUpward = upward;
      await tick();
      if (token !== transitionToken) return;

      await applyWindowSize(true, upward);
      if (token !== transitionToken) return;
      windowExpanded = true;

      await nextFrame();
      if (token !== transitionToken) return;
    }

    // Mount drawer collapsed (0fr, opacity 0), position list scroll cleanly, then glide open
    drawerMounted = true;
    drawerExpanded = false;
    await tick();
    if (token !== transitionToken) return;
    scrollActiveIntoView();
    updateScrollMasks();

    raf2 = requestAnimationFrame(() => {
      raf2 = null;
      if (token !== transitionToken) return;
      drawerExpanded = true;
      isTransitioning = false;
      updateScrollMasks();
    });
  }

  function closeDrawer() {
    const token = ++transitionToken;
    cancelPendingMotion();
    drawerTargetOpen = false;
    const wasUpward = drawerUpward;

    if (!drawerMounted) {
      if (fixedCanvas) {
        syncDrawerRegion(false);
        isTransitioning = false;
      } else if (windowExpanded) {
        isTransitioning = true;
        (async () => {
          await applyWindowSize(false, wasUpward);
          if (token !== transitionToken) return;
          windowExpanded = false;
          await nextFrame();
          if (token !== transitionToken) return;
          drawerUpward = false;
          isTransitioning = false;
        })();
      } else {
        drawerUpward = false;
        isTransitioning = false;
      }
      return;
    }

    isTransitioning = true;
    drawerExpanded = false;

    closeTimer = setTimeout(async () => {
      closeTimer = null;
      if (token !== transitionToken) return;

      drawerMounted = false;
      await tick();
      if (token !== transitionToken) return;

      if (fixedCanvas) {
        // Windows zero-flicker path: clip SetWindowRgn back to collapsed card rect (ZERO WM_SIZE!)
        await syncDrawerRegion(false);
        if (token !== transitionToken) return;
        isTransitioning = false;
      } else {
        if (windowExpanded) {
          await applyWindowSize(false, wasUpward);
          if (token !== transitionToken) return;
          windowExpanded = false;
        }
        await nextFrame();
        if (token !== transitionToken) return;
        drawerUpward = false;
        isTransitioning = false;
      }
    }, CLOSE_ANIM_MS);
  }

  function toggleDrawer() {
    if (drawerTargetOpen) {
      closeDrawer();
    } else {
      openDrawer();
    }
  }

  async function handleSelectChannel(id: string) {
    try {
      await invoke('select_channel', { channelId: id });
    } catch (e) {
      console.error('select_channel failed', e);
    }
  }

  async function handleTogglePlay() {
    try {
      await invoke('toggle_play');
    } catch (e) {
      console.error('toggle_play failed', e);
    }
  }

  async function handleStep(delta: number) {
    try {
      await invoke('step_channel', { delta });
    } catch (e) {
      console.error('step_channel failed', e);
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

  async function handleTogglePin() {
    try {
      await invoke('set_always_on_top', { alwaysOnTop: !isPinned });
    } catch (e) {
      console.error('set_always_on_top failed', e);
    }
  }

  async function handleToggleMini() {
    ++transitionToken;
    cancelPendingMotion();
    isTransitioning = false;
    drawerTargetOpen = false;
    windowExpanded = false;
    drawerExpanded = false;
    drawerMounted = false;
    if (!fixedCanvas) {
      drawerUpward = false;
    }
    try {
      await invoke('set_mini_mode', { miniMode: !isMini });
    } catch (e) {
      console.error('set_mini_mode failed', e);
    }
  }

  async function handleOpenSettings() {
    try {
      await invoke('open_settings');
    } catch (e) {
      console.error('open_settings failed', e);
    }
  }

  async function handleHideToTray() {
    try {
      await invoke('hide_to_tray');
    } catch (e) {
      console.error('hide_to_tray failed', e);
    }
  }

  async function handleToggleMute() {
    try {
      await invoke('toggle_mute');
    } catch (e) {
      console.error('toggle_mute failed', e);
    }
  }

  let volTimer: ReturnType<typeof setTimeout> | null = null;
  function handleVolumeInput(e: Event) {
    const val = Number((e.currentTarget as HTMLInputElement).value) / 100;
    localVolume = val;
    draggingVolume = true;
    if (volTimer) clearTimeout(volTimer);
    volTimer = setTimeout(() => {
      invoke('set_volume', { volume: val }).catch(() => {});
    }, 35);
  }

  function handleVolumeCommit(e: Event) {
    const val = Number((e.currentTarget as HTMLInputElement).value) / 100;
    localVolume = val;
    draggingVolume = false;
    if (volTimer) clearTimeout(volTimer);
    invoke('set_volume', { volume: val }).catch(() => {});
  }

  async function handleStartDrag(e: PointerEvent) {
    if (e.button !== 0) return;
    const target = e.target as HTMLElement | null;
    if (target?.closest('button, input, .drawer-list')) return;
    try {
      // Edge snapping & position persistence are handled natively in Rust on drag completion (`WindowEvent::Moved`)
      await getCurrentWindow().startDragging();
    } catch {
      // Drag cancelled or unsupported
    }
  }

  function handleThumbError(id: string) {
    failedThumbs = { ...failedThumbs, [id]: true };
  }

  function channelCoverSrc(ch: Channel | null): string {
    if (!ch) return getFallbackArtDataUri('study');
    if (ch.thumbnailUrl && !failedThumbs[ch.id]) {
      return ch.thumbnailUrl;
    }
    return getFallbackArtDataUri(ch.artKind);
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.target instanceof HTMLInputElement) return;
    if (e.code === 'Space') {
      e.preventDefault();
      handleTogglePlay();
    } else if (e.code === 'Escape' && drawerExpanded) {
      closeDrawer();
    }
  }

  // Sync region or non-Windows window bounds on dynamic content changes when idle
  let prevContentKey = '';
  $effect(() => {
    if (!snapshot) return;
    const nextKey = `${snapshot.channels.length}|${isMini ? 1 : 0}|${errorMsg ? 1 : 0}`;
    if (nextKey === prevContentKey) return;
    prevContentKey = nextKey;

    if (isTransitioning) return;
    if (fixedCanvas) {
      if (!drawerMounted) {
        syncDrawerRegion(false);
      } else {
        tick().then(updateScrollMasks);
      }
    } else if (drawerMounted && drawerExpanded) {
      applyWindowSize(true, drawerUpward);
      tick().then(updateScrollMasks);
    } else if (!drawerMounted) {
      applyWindowSize(false, false);
    }
  });

  function applySnapshot(incoming: PlayerSnapshot) {
    if (incoming.version < lastSnapshotVersion) return;
    lastSnapshotVersion = incoming.version;
    snapshot = incoming;
    if (!draggingVolume) {
      localVolume = incoming.config.volume;
    }
  }

  onMount(() => {
    let unlistenState: (() => void) | null = null;
    let unlistenAnchor: (() => void) | null = null;
    let disposed = false;

    (async () => {
      // Subscribe BEFORE fetching initial state so zero transitions slip through
      const stopState = await listen<PlayerSnapshot>('player-state', (event) => {
        applySnapshot(event.payload);
      });
      if (disposed) {
        stopState();
        return;
      }
      unlistenState = stopState;

      const stopAnchor = await listen<WindowAnchorState>('window-anchor-changed', (event) => {
        fixedCanvas = event.payload.fixedCanvas;
        if (event.payload.fixedCanvas) {
          drawerUpward = event.payload.anchorBottom;
        }
      });
      if (disposed) {
        stopAnchor();
        return;
      }
      unlistenAnchor = stopAnchor;

      try {
        const anchor = await invoke<WindowAnchorState>('get_window_anchor_state');
        fixedCanvas = anchor.fixedCanvas;
        if (anchor.fixedCanvas) {
          drawerUpward = anchor.anchorBottom;
        }

        const snap = await invoke<PlayerSnapshot>('get_player_snapshot');
        applySnapshot(snap);
        if (anchor.fixedCanvas) {
          await syncDrawerRegion(false);
        } else {
          await applyWindowSize(false, false);
        }

        await tick();
        await nextFrame();
        if (!disposed) {
          const win = getCurrentWindow();
          await win.show();
          await win.setFocus();
        }
      } catch (e) {
        console.error('Failed to load initial snapshot', e);
      }
    })();

    return () => {
      disposed = true;
      ++transitionToken;
      cancelPendingMotion();
      if (unlistenState) unlistenState();
      if (unlistenAnchor) unlistenAnchor();
    };
  });
</script>

<svelte:window onkeydown={handleKeydown} oncontextmenu={(e) => e.preventDefault()} />

<div
  class="viewport"
  class:paused={!isPlaying}
  class:buffering={isBuffering}
  class:anchor-bottom={drawerUpward}
  style="--tint: {tint}; --tint-soft: {tintSoft}; --tint-ring: {tintRing}; --drawer-h: {drawerTargetHeight}px; opacity: {opacity};"
>
  {#if isMini}
    <!-- MINI CAPSULE: Always stays a pure 224x40 pill; floating channel list extends directly below (or above near bottom edge) -->
    <div
      class="mini-stack mode-enter"
      class:upward={drawerUpward}
      role="region"
      aria-label="Lofi Girl Mini Player"
    >
      <div class="mini-pill" onpointerdown={handleStartDrag} role="presentation">
        <button
          class="mp-art-btn"
          class:toggled={drawerExpanded}
          onclick={toggleDrawer}
          title={drawerExpanded ? '收起频道列表' : '点击封面展开频道列表'}
          aria-label="切换频道列表"
        >
          <img
            class="art-img"
            src={channelCoverSrc(currentChannel)}
            alt={currentChannel?.title ?? 'Lofi Girl'}
            onerror={() => currentChannel && handleThumbError(currentChannel.id)}
            draggable="false"
          />
          <span class="mp-art-hover">
            <svg class="ico-xs chev-spin" class:flipped={drawerExpanded} viewBox="0 0 24 24">
              <path d="M7.41 8.59L12 13.17l4.59-4.58L18 10l-6 6-6-6z" />
            </svg>
          </span>
        </button>

        <div
          class="mp-info"
          ondblclick={handleToggleMini}
          title="双击展开完整微卡，拖拽可移动窗口"
          role="presentation"
        >
          <div class="mp-title">{currentChannel?.title ?? 'Lofi Girl Radio'}</div>
          <div class="mp-sub">
            {#if isBuffering}
              <span class="buf-dot"></span>
              <span>CONNECTING</span>
            {:else}
              <span class="eq"><span></span><span></span><span></span></span>
              <span>{currentChannel?.shortTag ?? 'LOFI'}</span>
            {/if}
          </div>
        </div>

        <div class="mp-controls">
          <button
            class="icon-btn mp-btn"
            class:is-playing={isActive}
            onclick={handleTogglePlay}
            title={isActive ? '暂停' : '播放'}
          >
            {#if isBuffering}
              <span class="spinner-xs"></span>
            {:else if isPlaying}
              <svg class="ico-xs" viewBox="0 0 24 24"><path d="M6 19h4V5H6v14zm8-14v14h4V5h-4z" /></svg>
            {:else}
              <svg class="ico-xs" viewBox="0 0 24 24"><path d="M8 5v14l11-7z" /></svg>
            {/if}
          </button>

          <button class="icon-btn mp-btn" onclick={() => handleStep(1)} title="下一频道">
            <svg class="ico-xs" viewBox="0 0 24 24"><path d="M6 18l8.5-6L6 6v12zM16 6v12h2V6h-2z" /></svg>
          </button>

          <button class="icon-btn mp-btn mp-expand" onclick={handleToggleMini} title="展开为完整微卡">
            <svg class="ico-xs" viewBox="0 0 24 24"><path d="M19 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V5a2 2 0 0 0-2-2zm0 16H5V7h14v12z" /></svg>
          </button>
        </div>
      </div>

      {#if drawerMounted}
        <div
          class="mini-popover-wrap"
          class:open={drawerExpanded}
          class:upward={drawerUpward}
        >
          <div class="mini-popover-slot">
            <div class="mini-popover-card">
              {@render channelDrawerContent(true)}
            </div>
          </div>
        </div>
      {/if}
    </div>
  {:else}
    <!-- VARIANT A3 ULTRA-COMPACT FULL-HEIGHT ART CARD (308x68px) with silky spring unfold drawer -->
    <div
      class="glass-shell a3-card mode-enter"
      class:upward={drawerUpward}
      onpointerdown={handleStartDrag}
      role="region"
      aria-label="Lofi Girl Floating Player"
    >
      <div class="a3-main">
        <div class="a3-body">
          <button
            class="a3-art-btn"
            class:toggled={drawerExpanded}
            onclick={toggleDrawer}
            title={drawerExpanded ? '收起频道列表' : '点击展开频道列表'}
          >
            <img
              class="art-img"
              src={channelCoverSrc(currentChannel)}
              alt={currentChannel?.title ?? 'Lofi Girl'}
              onerror={() => currentChannel && handleThumbError(currentChannel.id)}
              draggable="false"
            />
            <div class="a3-art-hover">
              <svg class="ico chev-spin" class:flipped={drawerExpanded} viewBox="0 0 24 24">
                <path d="M7.41 8.59L12 13.17l4.59-4.58L18 10l-6 6-6-6z" />
              </svg>
            </div>
          </button>

          <div class="a3-right">
            <div class="a3-row1">
              <button
                class="a3-ch-hit"
                class:toggled={drawerExpanded}
                onclick={toggleDrawer}
                title={currentChannel ? `${currentChannel.title} — ${currentChannel.subtitle}` : '点击展开频道列表'}
              >
                {#if isBuffering}
                  <span class="buf-dot"></span>
                {:else}
                  <span class="eq"><span></span><span></span><span></span></span>
                {/if}
                <span class="a3-title">{currentChannel?.title ?? 'Lofi Girl Radio'}</span>
                <svg class="chev" class:rotated={drawerExpanded} viewBox="0 0 24 24">
                  <path d="M7.41 8.59L12 13.17l4.59-4.58L18 10l-6 6-6-6z" />
                </svg>
              </button>

              <div class="micro-actions">
                <button
                  class="micro-btn"
                  class:active={isPinned}
                  onclick={handleTogglePin}
                  title={isPinned ? '取消始终置顶' : '始终置顶'}
                >
                  <svg class="ico-xs" viewBox="0 0 24 24">
                    <path d="M16 3l5 5-2 2-2-1-4 4 1 5-2 2-4-4-5 5-1-1 5-5-4-4 2-2 5 1 4-4-1-2 2-2z" />
                  </svg>
                </button>

                <button class="micro-btn" onclick={handleToggleMini} title="折叠为迷你胶囊">
                  <svg class="ico-xs" viewBox="0 0 24 24"><path d="M19 11H5v2h14v-2z" /></svg>
                </button>

                <button class="micro-btn" onclick={handleOpenSettings} title="设置">
                  <svg class="ico-xs" viewBox="0 0 24 24">
                    <path d="M19.14 12.94a7.43 7.43 0 0 0 .05-.94 7.43 7.43 0 0 0-.05-.94l2.03-1.58a.5.5 0 0 0 .12-.64l-1.92-3.32a.5.5 0 0 0-.6-.22l-2.39.96a7.28 7.28 0 0 0-1.63-.94l-.36-2.54a.49.49 0 0 0-.49-.42h-3.84a.49.49 0 0 0-.49.42l-.36 2.54c-.58.23-1.13.55-1.63.94l-2.39-.96a.5.5 0 0 0-.6.22L2.7 8.84a.5.5 0 0 0 .12.64l2.03 1.58a7.43 7.43 0 0 0-.05.94c0 .32.02.63.05.94L2.82 14.52a.5.5 0 0 0-.12.64l1.92 3.32c.13.22.39.3.6.22l2.39-.96c.5.39 1.05.71 1.63.94l.36 2.54c.04.24.25.42.49.42h3.84c.24 0 .45-.18.49-.42l.36-2.54c.58-.23 1.13-.55 1.63-.94l2.39.96c.22.08.47 0 .6-.22l1.92-3.32a.5.5 0 0 0-.12-.64l-2.03-1.58zM12 15.5A3.5 3.5 0 1 1 12 8.5a3.5 3.5 0 0 1 0 7z" />
                  </svg>
                </button>

                <button class="micro-btn" onclick={handleHideToTray} title="收起至托盘后台（极省内存）">
                  <svg class="ico-xs" viewBox="0 0 24 24">
                    <path d="M18.3 5.71a1 1 0 0 0-1.41 0L12 10.59 7.11 5.7A1 1 0 0 0 5.7 7.11L10.59 12 5.7 16.89a1 1 0 1 0 1.41 1.41L12 13.41l4.89 4.89a1 1 0 0 0 1.41-1.41L13.41 12l4.89-4.89a1 1 0 0 0 0-1.4z" />
                  </svg>
                </button>
              </div>
            </div>

            <div class="a3-row2">
              <div class="transport">
                <button class="icon-btn a3-icon" onclick={() => handleStep(-1)} title="上一频道">
                  <svg class="ico-xs" viewBox="0 0 24 24"><path d="M6 6h2v12H6zm3.5 6l8.5 6V6z" /></svg>
                </button>

                <button
                  class="play-btn a3-play"
                  onclick={handleTogglePlay}
                  title={isActive ? '暂停' : '播放'}
                >
                  {#if isBuffering}
                    <span class="spinner-dark"></span>
                  {:else if isPlaying}
                    <svg class="ico-sm" viewBox="0 0 24 24"><path d="M6 19h4V5H6v14zm8-14v14h4V5h-4z" /></svg>
                  {:else}
                    <svg class="ico-sm" viewBox="0 0 24 24"><path d="M8 5v14l11-7z" /></svg>
                  {/if}
                </button>

                <button class="icon-btn a3-icon" onclick={() => handleStep(1)} title="下一频道">
                  <svg class="ico-xs" viewBox="0 0 24 24"><path d="M6 18l8.5-6L6 6v12zM16 6v12h2V6h-2z" /></svg>
                </button>
              </div>

              <div class="vol-wrap">
                <button
                  class="vol-icon-btn"
                  onclick={handleToggleMute}
                  title={isMuted ? '取消静音' : '静音'}
                >
                  {#if isMuted || localVolume <= 0.005}
                    <svg class="ico-xs" viewBox="0 0 24 24">
                      <path d="M16.5 12A4.5 4.5 0 0 0 14 7.97v2.21l2.45 2.45c.03-.2.05-.41.05-.63zm2.5 0c0 .94-.2 1.82-.54 2.64l1.51 1.51A8.8 8.8 0 0 0 21 12c0-4.28-2.99-7.86-7-8.77v2.06c2.89.86 5 3.54 5 6.71zM4.27 3L3 4.27 7.73 9H3v6h4l5 5v-6.73l4.25 4.25c-.67.52-1.42.93-2.25 1.18v2.06a8.99 8.99 0 0 0 3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3zM12 4L9.91 6.09 12 8.18V4z" />
                    </svg>
                  {:else}
                    <svg class="ico-xs" viewBox="0 0 24 24">
                      <path d="M3 9v6h4l5 5V4L7 9H3zm13.5 3A4.5 4.5 0 0 0 14 7.97v8.05c1.48-.73 2.5-2.25 2.5-4.02z" />
                    </svg>
                  {/if}
                </button>
                <input
                  class="slider"
                  type="range"
                  min="0"
                  max="100"
                  value={isMuted ? 0 : Math.round(localVolume * 100)}
                  style="--fill: {isMuted ? 0 : Math.round(localVolume * 100)}%;"
                  oninput={handleVolumeInput}
                  onchange={handleVolumeCommit}
                  aria-label="音量"
                />
              </div>

              <button
                class="icon-btn a3-icon"
                class:toggled={drawerExpanded}
                onclick={toggleDrawer}
                title={drawerExpanded ? '收起频道列表' : '频道列表'}
              >
                <svg class="ico-sm" viewBox="0 0 24 24">
                  <path d="M4.93 4.93A9.97 9.97 0 0 0 2 12c0 2.76 1.12 5.26 2.93 7.07l1.41-1.41A7.96 7.96 0 0 1 4 12c0-2.21.9-4.21 2.34-5.66L4.93 4.93zm14.14 0l-1.41 1.41A7.96 7.96 0 0 1 20 12c0 2.21-.9 4.21-2.34 5.66l1.41 1.41A9.97 9.97 0 0 0 22 12c0-2.76-1.12-5.26-2.93-7.07zM7.76 7.76A5.98 5.98 0 0 0 6 12c0 1.66.67 3.16 1.76 4.24l1.41-1.41A3.99 3.99 0 0 1 8 12c0-1.1.45-2.1 1.17-2.83L7.76 7.76zm8.48 0l-1.41 1.41c.72.73 1.17 1.73 1.17 2.83s-.45 2.1-1.17 2.83l1.41 1.41A5.98 5.98 0 0 0 18 12c0-1.66-.67-3.16-1.76-4.24zM12 10a2 2 0 1 0 0 4 2 2 0 0 0 0-4z" />
                </svg>
              </button>
            </div>
          </div>
        </div>

        {#if errorMsg}
          <button class="error-strip" onclick={handleTogglePlay} title="点击重试播放">
            <span class="error-dot"></span>
            <span class="error-text">{errorMsg}</span>
          </button>
        {/if}
      </div>

      {#if drawerMounted}
        <div
          class="card-drawer-wrap"
          class:open={drawerExpanded}
          class:upward={drawerUpward}
        >
          <div class="card-drawer-inner">
            {@render channelDrawerContent(false)}
          </div>
        </div>
      {/if}
    </div>
  {/if}
</div>

{#snippet channelDrawerContent(compact: boolean)}
  <div class="drawer-head" class:compact>
    <div class="drawer-meta">
      <span class="live-dot"></span>
      <span>{snapshot?.channels.length ?? 0} 直播</span>
      {#if snapshot?.diagnostics.bitrateKbps && isPlaying && !compact}
        <span class="quality-badge">{snapshot.diagnostics.codec ?? 'AAC'} {snapshot.diagnostics.bitrateKbps}k</span>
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
        title={`${ch.title} · ${ch.subtitle}`}
      >
        <span class="d-thumb">
          <img
            class="art-img"
            src={channelCoverSrc(ch)}
            alt=""
            loading="lazy"
            onerror={() => handleThumbError(ch.id)}
            draggable="false"
          />
        </span>
        <span class="d-name">{ch.title}</span>
        {#if active && isPlaying}
          <span class="eq d-eq"><span></span><span></span><span></span></span>
        {:else if ch.watchingText}
          <span class="d-tag">{ch.watchingText}</span>
        {:else}
          <span class="d-tag">{ch.shortTag}</span>
        {/if}
      </button>
    {/each}
  </div>
{/snippet}

<style>
  .viewport {
    width: 100%;
    height: 100%;
    padding: 6px;
    display: flex;
    flex-direction: column;
    justify-content: flex-start;
    align-items: flex-start;
  }

  /* When unfolding upward near bottom taskbar, pin player to bottom edge so it never jumps */
  .viewport.anchor-bottom {
    justify-content: flex-end;
  }

  .mode-enter {
    animation: mode-pop 190ms cubic-bezier(0.22, 1, 0.36, 1);
  }

  @keyframes mode-pop {
    from {
      opacity: 0.4;
      transform: scale(0.97);
    }
    to {
      opacity: 1;
      transform: scale(1);
    }
  }

  /* =========================================================
     A3 ULTRA-COMPACT FULL-HEIGHT ART CARD (308px)
     ========================================================= */
  .glass-shell {
    border-radius: 15px;
    background:
      radial-gradient(118% 112% at 8% 0%, var(--tint-soft), transparent 60%),
      rgba(15, 17, 25, 0.91);
    border: 1px solid rgba(255, 255, 255, 0.13);
    box-shadow:
      0 4px 12px rgba(0, 0, 0, 0.42),
      inset 0 1px 0 rgba(255, 255, 255, 0.09);
    color: #f8fafc;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    transition: background 0.4s ease;
  }

  .a3-card {
    width: 308px;
  }

  .a3-card.upward {
    flex-direction: column-reverse;
  }

  .a3-main {
    flex-shrink: 0;
  }

  .a3-body {
    height: 66px;
    padding: 6px 9px 6px 7px;
    display: flex;
    align-items: center;
    gap: 9px;
  }

  .a3-art-btn {
    position: relative;
    width: 52px;
    height: 52px;
    border-radius: 10px;
    overflow: hidden;
    flex-shrink: 0;
    border: 1px solid rgba(255, 255, 255, 0.14);
    padding: 0;
    background: #141722;
    cursor: pointer;
    box-shadow: 0 3px 10px rgba(0, 0, 0, 0.38);
    transition: transform 0.14s ease, border-color 0.2s ease, box-shadow 0.2s ease;
  }

  .a3-art-btn:active {
    transform: scale(0.95);
  }

  .a3-art-btn.toggled {
    border-color: var(--tint);
    box-shadow: 0 0 0 1px var(--tint-ring), 0 3px 10px rgba(0, 0, 0, 0.4);
  }

  .art-img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }

  .a3-art-hover {
    position: absolute;
    inset: 0;
    background: rgba(10, 12, 18, 0.5);
    display: flex;
    align-items: center;
    justify-content: center;
    opacity: 0;
    color: #fff;
    transition: opacity 0.16s ease;
  }

  .a3-art-btn:hover .a3-art-hover,
  .a3-art-btn.toggled .a3-art-hover {
    opacity: 1;
  }

  .chev-spin {
    transition: transform 220ms cubic-bezier(0.22, 1, 0.36, 1);
  }

  .chev-spin.flipped {
    transform: rotate(180deg);
  }

  .a3-right {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .a3-row1 {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 4px;
  }

  .a3-ch-hit {
    display: flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
    flex: 1;
    border: none;
    background: transparent;
    color: inherit;
    padding: 2px 4px;
    margin: -2px -4px;
    border-radius: 6px;
    cursor: pointer;
    text-align: left;
    transition: background 0.14s ease;
  }

  .a3-ch-hit:hover,
  .a3-ch-hit.toggled {
    background: rgba(255, 255, 255, 0.08);
  }

  .a3-title {
    font-size: 12px;
    font-weight: 600;
    color: #f8fafc;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .chev {
    width: 12px;
    height: 12px;
    fill: rgba(203, 213, 225, 0.6);
    flex-shrink: 0;
    transition: transform 220ms cubic-bezier(0.22, 1, 0.36, 1), fill 0.15s ease;
  }

  .chev.rotated {
    transform: rotate(180deg);
    fill: var(--tint);
  }

  .micro-actions {
    display: flex;
    align-items: center;
    gap: 1px;
    flex-shrink: 0;
  }

  .micro-btn {
    border: none;
    background: transparent;
    color: rgba(226, 232, 240, 0.52);
    width: 19px;
    height: 19px;
    border-radius: 5px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    transition: all 0.14s ease;
  }

  .micro-btn:hover {
    background: rgba(255, 255, 255, 0.11);
    color: #fff;
  }

  .micro-btn.active {
    color: var(--tint);
  }

  .a3-row2 {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .transport {
    display: flex;
    align-items: center;
    gap: 2px;
    flex-shrink: 0;
  }

  .icon-btn {
    border: none;
    background: transparent;
    color: rgba(241, 245, 249, 0.82);
    width: 24px;
    height: 24px;
    border-radius: 999px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    transition: all 0.14s ease;
  }

  .icon-btn:hover {
    background: rgba(255, 255, 255, 0.11);
    color: #fff;
  }

  .icon-btn.toggled {
    background: var(--tint-soft);
    color: var(--tint);
    box-shadow: inset 0 0 0 1px var(--tint-ring);
  }

  .a3-icon {
    width: 22px;
    height: 22px;
  }

  .play-btn {
    width: 24px;
    height: 24px;
    border-radius: 999px;
    border: none;
    background: var(--tint);
    color: #0b0d12;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    box-shadow: 0 2px 10px var(--tint-soft);
    transition: transform 0.12s ease, filter 0.14s ease, background 0.35s ease;
    flex-shrink: 0;
  }

  .play-btn:hover {
    filter: brightness(1.08);
    transform: scale(1.05);
  }

  .play-btn:active {
    transform: scale(0.95);
  }

  .vol-wrap {
    display: flex;
    align-items: center;
    gap: 4px;
    flex: 1;
    min-width: 0;
  }

  .vol-icon-btn {
    border: none;
    background: transparent;
    color: rgba(203, 213, 225, 0.62);
    width: 18px;
    height: 18px;
    border-radius: 4px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    flex-shrink: 0;
    transition: color 0.14s ease;
  }

  .vol-icon-btn:hover {
    color: #fff;
  }

  .slider {
    -webkit-appearance: none;
    appearance: none;
    width: 100%;
    height: 3px;
    border-radius: 999px;
    background: linear-gradient(
      to right,
      var(--tint) 0%,
      var(--tint) var(--fill, 72%),
      rgba(255, 255, 255, 0.16) var(--fill, 72%),
      rgba(255, 255, 255, 0.16) 100%
    );
    outline: none;
    cursor: pointer;
  }

  .slider::-webkit-slider-thumb {
    -webkit-appearance: none;
    width: 8.5px;
    height: 8.5px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.45);
    transition: transform 0.12s ease;
  }

  .slider::-webkit-slider-thumb:hover {
    transform: scale(1.22);
  }

  /* Smooth GPU-composited grid drawer unfold/collapse inside A3 Card (zero jump/flicker) */
  .card-drawer-wrap {
    display: grid;
    grid-template-rows: 0fr;
    opacity: 0;
    transform: translateY(-5px);
    transition:
      grid-template-rows 205ms cubic-bezier(0.22, 1, 0.36, 1),
      opacity 170ms ease-out,
      transform 205ms cubic-bezier(0.22, 1, 0.36, 1);
  }

  .card-drawer-wrap.upward {
    transform: translateY(5px);
  }

  .card-drawer-wrap.open {
    grid-template-rows: 1fr;
    opacity: 1;
    transform: translateY(0);
  }

  .card-drawer-inner {
    min-height: 0;
    overflow: hidden;
    border-top: 1px solid rgba(255, 255, 255, 0.08);
    background: rgba(9, 11, 17, 0.62);
    display: flex;
    flex-direction: column;
  }

  .card-drawer-wrap.upward .card-drawer-inner {
    border-top: none;
    border-bottom: 1px solid rgba(255, 255, 255, 0.08);
  }

  /* =========================================================
     MINI CAPSULE (Pure permanent 224x40 pill + floating popover list directly below/above)
     ========================================================= */
  .mini-stack {
    width: 224px;
    display: flex;
    flex-direction: column;
    align-items: stretch;
  }

  .mini-stack.upward {
    flex-direction: column-reverse;
  }

  .mini-pill {
    width: 224px;
    height: 40px;
    flex-shrink: 0;
    border-radius: 999px;
    padding: 4px 6px 4px 5px;
    background:
      radial-gradient(100% 150% at 10% 50%, var(--tint-soft), transparent 60%),
      rgba(15, 17, 25, 0.92);
    border: 1px solid rgba(255, 255, 255, 0.14);
    box-shadow:
      0 4px 12px rgba(0, 0, 0, 0.44),
      inset 0 1px 0 rgba(255, 255, 255, 0.09);
    display: flex;
    align-items: center;
    gap: 7px;
    color: #f8fafc;
    transition: background 0.4s ease, border-color 0.2s ease;
  }

  .mp-art-btn {
    position: relative;
    width: 30px;
    height: 30px;
    border-radius: 50%;
    overflow: hidden;
    flex-shrink: 0;
    border: 1px solid rgba(255, 255, 255, 0.18);
    padding: 0;
    background: #141722;
    cursor: pointer;
    transition: border-color 0.18s ease, box-shadow 0.18s ease, transform 0.12s ease;
  }

  .mp-art-btn:active {
    transform: scale(0.92);
  }

  .mp-art-btn:hover {
    border-color: rgba(255, 255, 255, 0.42);
  }

  .mp-art-btn.toggled {
    border-color: var(--tint);
    box-shadow: 0 0 0 1.5px var(--tint-ring);
  }

  .mp-art-hover {
    position: absolute;
    inset: 0;
    background: rgba(9, 11, 17, 0.56);
    color: #fff;
    display: flex;
    align-items: center;
    justify-content: center;
    opacity: 0;
    transition: opacity 0.16s ease;
  }

  .mp-art-btn:hover .mp-art-hover,
  .mp-art-btn.toggled .mp-art-hover {
    opacity: 1;
  }

  .mp-info {
    flex: 1;
    min-width: 0;
    cursor: grab;
  }

  .mp-title {
    font-size: 11.5px;
    font-weight: 600;
    line-height: 1.2;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .mp-sub {
    font-size: 9px;
    letter-spacing: 0.03em;
    color: var(--tint);
    display: flex;
    align-items: center;
    gap: 4px;
    margin-top: 1px;
  }

  .mp-controls {
    display: flex;
    align-items: center;
    gap: 1px;
    flex-shrink: 0;
  }

  .mp-btn {
    width: 21px;
    height: 21px;
  }

  .mp-btn.is-playing {
    color: var(--tint);
  }

  .mp-expand {
    color: rgba(203, 213, 225, 0.52);
  }

  /* Smoothly extending floating channel list directly beneath (or above) the intact Mini Capsule */
  .mini-popover-wrap {
    display: grid;
    grid-template-rows: 0fr;
    opacity: 0;
    transform: translateY(-6px) scale(0.98);
    transform-origin: top center;
    transition:
      grid-template-rows 205ms cubic-bezier(0.22, 1, 0.36, 1),
      opacity 170ms ease-out,
      transform 205ms cubic-bezier(0.22, 1, 0.36, 1);
  }

  .mini-popover-wrap.upward {
    transform: translateY(6px) scale(0.98);
    transform-origin: bottom center;
  }

  .mini-popover-wrap.open {
    grid-template-rows: 1fr;
    opacity: 1;
    transform: translateY(0) scale(1);
  }

  /* Gap sits INSIDE the 0fr->1fr grid track so collapsed height is strictly 0px with zero margin jump */
  .mini-popover-slot {
    min-height: 0;
    overflow: hidden;
    padding-top: 6px;
  }

  .mini-popover-wrap.upward .mini-popover-slot {
    padding-top: 0;
    padding-bottom: 6px;
  }

  .mini-popover-card {
    width: 224px;
    border-radius: 14px;
    overflow: hidden;
    background:
      radial-gradient(120% 45% at 24% 0%, var(--tint-soft), transparent 72%),
      rgba(13, 15, 23, 0.94);
    border: 1px solid rgba(255, 255, 255, 0.13);
    box-shadow:
      0 6px 16px rgba(0, 0, 0, 0.45),
      inset 0 1px 0 rgba(255, 255, 255, 0.08);
    display: flex;
    flex-direction: column;
  }

  .mini-popover-wrap.upward .mini-popover-card {
    background:
      radial-gradient(120% 45% at 24% 100%, var(--tint-soft), transparent 72%),
      rgba(13, 15, 23, 0.94);
  }

  /* =========================================================
     SHARED CHANNEL DRAWER CONTENT & SLEEK SCROLLBAR
     ========================================================= */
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
    color: rgba(203, 213, 225, 0.7);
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

  .drawer-list {
    max-height: 206px;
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

  /* Error strip */
  .error-strip {
    width: 100%;
    height: 24px;
    padding: 0 10px;
    border: none;
    border-top: 1px solid rgba(248, 113, 113, 0.22);
    background: rgba(127, 29, 29, 0.42);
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

  /* Icons & animations */
  .ico {
    width: 14px;
    height: 14px;
    display: block;
    fill: currentColor;
  }

  .ico-sm {
    width: 12.5px;
    height: 12.5px;
    display: block;
    fill: currentColor;
  }

  .ico-xs {
    width: 11px;
    height: 11px;
    display: block;
    fill: currentColor;
  }

  .eq {
    display: inline-flex;
    align-items: flex-end;
    gap: 1.8px;
    height: 9.5px;
    color: var(--tint);
    flex-shrink: 0;
  }

  .eq span {
    width: 2px;
    border-radius: 2px;
    background: currentColor;
    transform-origin: bottom;
    animation: eq-anim 1.05s ease-in-out infinite;
  }

  .eq span:nth-child(1) {
    height: 4px;
    animation-delay: 0s;
  }
  .eq span:nth-child(2) {
    height: 9px;
    animation-delay: 0.2s;
  }
  .eq span:nth-child(3) {
    height: 6px;
    animation-delay: 0.4s;
  }

  .paused .eq span {
    animation: none !important;
    height: 2.5px !important;
    opacity: 0.42;
  }

  .buf-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--tint);
    animation: pulse 0.9s ease-in-out infinite;
    flex-shrink: 0;
  }

  .spinner-dark {
    width: 11px;
    height: 11px;
    border: 1.8px solid rgba(11, 13, 18, 0.25);
    border-top-color: #0b0d12;
    border-radius: 50%;
    animation: spin 0.7s linear infinite;
  }

  .spinner-xs {
    width: 10px;
    height: 10px;
    border: 1.6px solid rgba(255, 255, 255, 0.25);
    border-top-color: var(--tint);
    border-radius: 50%;
    animation: spin 0.7s linear infinite;
  }

  .spinning svg {
    animation: spin 0.85s linear infinite;
  }

  @keyframes eq-anim {
    0%,
    100% {
      transform: scaleY(0.35);
    }
    50% {
      transform: scaleY(1);
    }
  }

  @keyframes pulse {
    0%,
    100% {
      opacity: 1;
      transform: scale(1);
    }
    50% {
      opacity: 0.35;
      transform: scale(0.75);
    }
  }

  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
