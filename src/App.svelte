<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import type { Channel, PlayerSnapshot, UpdateInfo } from './lib/types';
  import { getFallbackArtDataUri } from './lib/art';

  interface DrawerStatePayload {
    open: boolean;
    upward: boolean;
    miniMode: boolean;
  }

  let snapshot = $state<PlayerSnapshot | null>(null);
  let lastSnapshotVersion = -1;
  let drawerOpen = $state(false);
  let updateInfo = $state<UpdateInfo | null>(null);
  let failedThumbs = $state<Record<string, boolean>>({});
  let localVolume = $state(0.72);
  let draggingVolume = $state(false);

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
  const isError = $derived(snapshot?.status === 'error');
  const isActive = $derived(isPlaying || isBuffering);
  const isMini = $derived(snapshot?.config.miniMode ?? false);
  const isPinned = $derived(snapshot?.config.alwaysOnTop ?? true);
  const isMuted = $derived(snapshot?.config.muted ?? false);
  const opacity = $derived(snapshot?.config.opacity ?? 0.96);

  const tint = $derived(currentChannel?.tint ?? '#f59e0b');
  const tintSoft = $derived(currentChannel?.tintSoft ?? 'rgba(245,158,11,0.18)');
  const tintRing = $derived(currentChannel?.tintRing ?? 'rgba(245,158,11,0.45)');
  const errorMsg = $derived(snapshot?.diagnostics.error ?? null);
  const availableUpdateVersion = $derived(
    updateInfo && (updateInfo.status === 'available' || updateInfo.status === 'ready')
      ? updateInfo.latestVersion
      : null,
  );

  async function toggleDrawer() {
    try {
      await invoke('toggle_drawer');
    } catch (e) {
      console.error('toggle_drawer failed', e);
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

  async function handleTogglePin() {
    try {
      await invoke('set_always_on_top', { alwaysOnTop: !isPinned });
    } catch (e) {
      console.error('set_always_on_top failed', e);
    }
  }

  async function handleToggleMini() {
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
    if (target?.closest('button, input')) return;
    if (drawerOpen) {
      // Dismiss channel popover cleanly without blocking native mouse-down drag initiation
      invoke('close_drawer_immediate').catch(() => {});
    }
    try {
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
    } else if (e.code === 'Escape' && drawerOpen) {
      invoke('close_drawer').catch(() => {});
    }
  }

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
    let unlistenDrawer: (() => void) | null = null;
    let unlistenUpdate: (() => void) | null = null;
    let disposed = false;

    (async () => {
      const stopState = await listen<PlayerSnapshot>('player-state', (event) => {
        applySnapshot(event.payload);
      });
      if (disposed) {
        stopState();
        return;
      }
      unlistenState = stopState;

      const stopDrawer = await listen<DrawerStatePayload>('drawer-state', (event) => {
        drawerOpen = event.payload.open;
      });
      if (disposed) {
        stopDrawer();
        return;
      }
      unlistenDrawer = stopDrawer;

      const stopUpdate = await listen<UpdateInfo>('update-state', (event) => {
        updateInfo = event.payload;
      });
      if (disposed) {
        stopUpdate();
        return;
      }
      unlistenUpdate = stopUpdate;

      try {
        const [snap, dState, upd] = await Promise.all([
          invoke<PlayerSnapshot>('get_player_snapshot'),
          invoke<DrawerStatePayload>('get_drawer_state'),
          invoke<UpdateInfo>('get_update_info').catch(() => null),
        ]);
        if (disposed) return;

        applySnapshot(snap);
        drawerOpen = dState.open;
        updateInfo = upd;

        await tick();
        await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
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
      if (volTimer) clearTimeout(volTimer);
      if (unlistenState) unlistenState();
      if (unlistenDrawer) unlistenDrawer();
      if (unlistenUpdate) unlistenUpdate();
    };
  });
</script>

<svelte:window onkeydown={handleKeydown} oncontextmenu={(e) => e.preventDefault()} />

<div
  class="viewport"
  class:paused={!isPlaying}
  class:buffering={isBuffering}
  style="--tint: {tint}; --tint-soft: {tintSoft}; --tint-ring: {tintRing}; opacity: {opacity};"
>
  {#if isMini}
    <!-- MINI CAPSULE: Fixed 224x40 pill (channel list opens in dedicated zero-flicker popover window) -->
    <div
      class="mini-pill mode-enter"
      class:has-error={Boolean(errorMsg)}
      onpointerdown={handleStartDrag}
      role="region"
      aria-label="Lofi Girl Mini Player"
    >
      <button
        class="mp-art-btn"
        class:toggled={drawerOpen}
        onclick={toggleDrawer}
        title={drawerOpen ? '收起频道列表' : '点击封面展开频道列表'}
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
          <svg class="ico-xs chev-spin" class:flipped={drawerOpen} viewBox="0 0 24 24">
            <path d="M7.41 8.59L12 13.17l4.59-4.58L18 10l-6 6-6-6z" />
          </svg>
        </span>
      </button>

      <div
        class="mp-info"
        ondblclick={handleToggleMini}
        title={errorMsg ? `${errorMsg}（点击播放键重试，双击展开完整微卡）` : '双击展开完整微卡，拖拽可移动窗口'}
        role="presentation"
      >
        <div class="mp-title">{currentChannel?.title ?? 'Lofi Girl Radio'}</div>
        <div class="mp-sub" class:err-sub={Boolean(errorMsg)}>
          {#if errorMsg}
            <span class="err-dot"></span>
            <span>{isError ? 'RETRY' : 'RECONNECT'}</span>
          {:else if isBuffering}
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
          class:is-err={isError}
          onclick={handleTogglePlay}
          title={errorMsg ? `${errorMsg}（点击重试）` : isActive ? '暂停' : '播放'}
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
  {:else}
    <!-- VARIANT A3 ULTRA-COMPACT FULL-HEIGHT ART CARD (fixed 308x68px, zero resize flicker!) -->
    <div
      class="glass-shell a3-card mode-enter"
      class:has-error={Boolean(errorMsg)}
      onpointerdown={handleStartDrag}
      role="region"
      aria-label="Lofi Girl Floating Player"
    >
      <div class="a3-body">
        <button
          class="a3-art-btn"
          class:toggled={drawerOpen}
          onclick={toggleDrawer}
          title={drawerOpen ? '收起频道列表' : '点击展开频道列表'}
        >
          <img
            class="art-img"
            src={channelCoverSrc(currentChannel)}
            alt={currentChannel?.title ?? 'Lofi Girl'}
            onerror={() => currentChannel && handleThumbError(currentChannel.id)}
            draggable="false"
          />
          <div class="a3-art-hover">
            <svg class="ico chev-spin" class:flipped={drawerOpen} viewBox="0 0 24 24">
              <path d="M7.41 8.59L12 13.17l4.59-4.58L18 10l-6 6-6-6z" />
            </svg>
          </div>
        </button>

        <div class="a3-right">
          <div class="a3-row1">
            <button
              class="a3-ch-hit"
              class:toggled={drawerOpen}
              class:err-hit={Boolean(errorMsg)}
              onclick={toggleDrawer}
              title={errorMsg
                ? `${errorMsg}（点击播放键可手动重试，点击此处切换频道）`
                : currentChannel
                  ? `${currentChannel.title} — ${currentChannel.subtitle}`
                  : '点击展开频道列表'}
            >
              {#if errorMsg}
                <span class="err-dot"></span>
              {:else if isBuffering}
                <span class="buf-dot"></span>
              {:else}
                <span class="eq"><span></span><span></span><span></span></span>
              {/if}
              <span class="a3-title">
                {errorMsg ? (isError ? '连接异常 · 点播放重试' : '切换路线重连中…') : currentChannel?.title ?? 'Lofi Girl Radio'}
              </span>
              <svg class="chev" class:rotated={drawerOpen} viewBox="0 0 24 24">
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

              <button
                class="micro-btn settings-btn"
                onclick={handleOpenSettings}
                title={availableUpdateVersion
                  ? `发现新版本 v${availableUpdateVersion} — 点击打开设置更新`
                  : '设置'}
              >
                <svg class="ico-xs" viewBox="0 0 24 24">
                  <path d="M19.14 12.94a7.43 7.43 0 0 0 .05-.94 7.43 7.43 0 0 0-.05-.94l2.03-1.58a.5.5 0 0 0 .12-.64l-1.92-3.32a.5.5 0 0 0-.6-.22l-2.39.96a7.28 7.28 0 0 0-1.63-.94l-.36-2.54a.49.49 0 0 0-.49-.42h-3.84a.49.49 0 0 0-.49.42l-.36 2.54c-.58.23-1.13.55-1.63.94l-2.39-.96a.5.5 0 0 0-.6.22L2.7 8.84a.5.5 0 0 0 .12.64l2.03 1.58a7.43 7.43 0 0 0-.05.94c0 .32.02.63.05.94L2.82 14.52a.5.5 0 0 0-.12.64l1.92 3.32c.13.22.39.3.6.22l2.39-.96c.5.39 1.05.71 1.63.94l.36 2.54c.04.24.25.42.49.42h3.84c.24 0 .45-.18.49-.42l.36-2.54c.58-.23 1.13-.55 1.63-.94l2.39.96c.22.08.47 0 .6-.22l1.92-3.32a.5.5 0 0 0-.12-.64l-2.03-1.58zM12 15.5A3.5 3.5 0 1 1 12 8.5a3.5 3.5 0 0 1 0 7z" />
                </svg>
                {#if availableUpdateVersion}
                  <span class="upd-badge"></span>
                {/if}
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
                class:err-play={isError}
                onclick={handleTogglePlay}
                title={errorMsg ? `${errorMsg}（点击重试）` : isActive ? '暂停' : '播放'}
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
              class:toggled={drawerOpen}
              onclick={toggleDrawer}
              title={drawerOpen ? '收起频道列表' : '频道列表'}
            >
              <svg class="ico-sm" viewBox="0 0 24 24">
                <path d="M4.93 4.93A9.97 9.97 0 0 0 2 12c0 2.76 1.12 5.26 2.93 7.07l1.41-1.41A7.96 7.96 0 0 1 4 12c0-2.21.9-4.21 2.34-5.66L4.93 4.93zm14.14 0l-1.41 1.41A7.96 7.96 0 0 1 20 12c0 2.21-.9 4.21-2.34 5.66l1.41 1.41A9.97 9.97 0 0 0 22 12c0-2.76-1.12-5.26-2.93-7.07zM7.76 7.76A5.98 5.98 0 0 0 6 12c0 1.66.67 3.16 1.76 4.24l1.41-1.41A3.99 3.99 0 0 1 8 12c0-1.1.45-2.1 1.17-2.83L7.76 7.76zm8.48 0l-1.41 1.41c.72.73 1.17 1.73 1.17 2.83s-.45 2.1-1.17 2.83l1.41 1.41A5.98 5.98 0 0 0 18 12c0-1.66-.67-3.16-1.76-4.24zM12 10a2 2 0 1 0 0 4 2 2 0 0 0 0-4z" />
              </svg>
            </button>
          </div>
        </div>
      </div>
    </div>
  {/if}
</div>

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

  .mode-enter {
    animation: mode-pop 170ms cubic-bezier(0.22, 1, 0.36, 1);
  }

  @keyframes mode-pop {
    from {
      opacity: 0.55;
      transform: scale(0.975);
    }
    to {
      opacity: 1;
      transform: scale(1);
    }
  }

  /* =========================================================
     A3 ULTRA-COMPACT FULL-HEIGHT ART CARD (308x68px)
     ========================================================= */
  .glass-shell {
    border-radius: 15px;
    background:
      radial-gradient(118% 112% at 8% 0%, var(--tint-soft), transparent 60%),
      rgba(15, 17, 25, 0.92);
    border: 1px solid rgba(255, 255, 255, 0.13);
    box-shadow:
      0 4px 12px rgba(0, 0, 0, 0.42),
      inset 0 1px 0 rgba(255, 255, 255, 0.09);
    color: #f8fafc;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    transition: background 0.4s ease, border-color 0.25s ease;
  }

  .glass-shell.has-error,
  .mini-pill.has-error {
    border-color: rgba(248, 113, 113, 0.42);
  }

  .a3-card {
    width: 308px;
    height: 68px;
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
    transition: transform 200ms cubic-bezier(0.22, 1, 0.36, 1);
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
    transition: background 0.14s ease, color 0.14s ease;
  }

  .a3-ch-hit:hover,
  .a3-ch-hit.toggled {
    background: rgba(255, 255, 255, 0.08);
  }

  .a3-ch-hit.err-hit {
    background: rgba(127, 29, 29, 0.32);
    color: #fecaca;
  }

  .a3-title {
    font-size: 12px;
    font-weight: 600;
    color: inherit;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .chev {
    width: 12px;
    height: 12px;
    fill: rgba(203, 213, 225, 0.6);
    flex-shrink: 0;
    transition: transform 200ms cubic-bezier(0.22, 1, 0.36, 1), fill 0.15s ease;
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

  .settings-btn {
    position: relative;
  }

  .upd-badge {
    position: absolute;
    top: 2px;
    right: 2px;
    width: 5px;
    height: 5px;
    border-radius: 50%;
    background: #22c55e;
    box-shadow: 0 0 6px rgba(34, 197, 94, 0.9);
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

  .play-btn.err-play {
    background: #f87171;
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

  /* =========================================================
     MINI CAPSULE (Pure permanent 224x40 pill)
     ========================================================= */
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

  .mp-sub.err-sub {
    color: #fca5a5;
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

  .mp-btn.is-err {
    color: #f87171;
  }

  .mp-expand {
    color: rgba(203, 213, 225, 0.52);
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

  .err-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: #f87171;
    animation: pulse 1.1s ease-in-out infinite;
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
