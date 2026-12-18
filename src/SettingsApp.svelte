<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import type {
    AppConfig,
    AudioDeviceInfo,
    PlayerSnapshot,
    ProxyMode,
    ProxyTestResult,
    UpdateInfo,
  } from './lib/types';

  type TabId = 'general' | 'audio' | 'channels' | 'network';

  let activeTab = $state<TabId>('general');
  let snapshot = $state<PlayerSnapshot | null>(null);
  let draft = $state<AppConfig | null>(null);
  let audioDevices = $state<AudioDeviceInfo[]>([]);
  let saving = $state(false);
  let toast = $state<string | null>(null);
  let toastTimer: ReturnType<typeof setTimeout> | null = null;

  // Custom channel form
  let newTitle = $state('');
  let newSource = $state('');
  let newTint = $state('#f59e0b');
  let addingChannel = $state(false);

  // Network test state
  let testingNet = $state(false);
  let netResult = $state<ProxyTestResult | null>(null);

  // Online updater state
  let updateInfo = $state<UpdateInfo | null>(null);

  const updateBusy = $derived(
    updateInfo?.status === 'checking' ||
      updateInfo?.status === 'downloading' ||
      updateInfo?.status === 'installing',
  );
  const updateHasNew = $derived(
    updateInfo?.status === 'available' || updateInfo?.status === 'ready',
  );
  const updateProgressPct = $derived.by(() => {
    if (!updateInfo) return 0;
    if (updateInfo.status === 'ready' || updateInfo.status === 'installing') return 100;
    if (!updateInfo.totalBytes || updateInfo.totalBytes <= 0) return 0;
    return Math.min(100, Math.round((updateInfo.downloadedBytes / updateInfo.totalBytes) * 100));
  });

  function formatBytesMb(bytes: number): string {
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  }

  async function handleCheckUpdates() {
    try {
      const info = await invoke<UpdateInfo>('check_for_updates');
      updateInfo = info;
      if (info.status === 'up_to_date') {
        showToast(`当前已是最新版本 v${info.currentVersion}`);
      } else if (info.status === 'available' && info.latestVersion) {
        showToast(`发现新版本 v${info.latestVersion}`);
      } else if (info.status === 'ready' && info.latestVersion) {
        showToast(`v${info.latestVersion} 已下载并校验完成`);
      }
    } catch (err) {
      showToast(String(err));
    }
  }

  async function handleInstallUpdate() {
    try {
      await invoke('install_available_update');
    } catch (err) {
      showToast(String(err));
    }
  }

  async function handleOpenReleasePage() {
    try {
      await invoke('open_release_page');
    } catch (err) {
      showToast(`打开页面失败: ${String(err)}`);
    }
  }

  const SWATCHES = ['#f59e0b', '#c084fc', '#60a5fa', '#fb7185', '#34d399', '#fb923c'];

  const currentChannel = $derived.by(() => {
    if (!snapshot) return null;
    return (
      snapshot.channels.find((c) => c.id === snapshot!.currentChannelId) ??
      snapshot.channels[0] ??
      null
    );
  });

  const tint = $derived(currentChannel?.tint ?? '#f59e0b');
  const tintSoft = $derived(currentChannel?.tintSoft ?? 'rgba(245, 158, 11, 0.24)');
  const tintRing = $derived(currentChannel?.tintRing ?? 'rgba(245, 158, 11, 0.45)');

  const customChannels = $derived(snapshot?.channels.filter((c) => c.isCustom) ?? []);
  const discoveredCount = $derived(snapshot?.channels.filter((c) => !c.isCustom).length ?? 0);

  function showToast(msg: string) {
    toast = msg;
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      toast = null;
    }, 2400);
  }

  async function applyDraft(next: AppConfig, feedback?: string) {
    draft = next;
    saving = true;
    try {
      await invoke('update_settings', { newConfig: next });
      if (feedback) showToast(feedback);
    } catch (e) {
      showToast(`保存失败: ${String(e)}`);
    } finally {
      saving = false;
    }
  }

  function patchConfig(partial: Partial<AppConfig>, feedback?: string) {
    if (!draft) return;
    const next: AppConfig = { ...draft, ...partial };
    applyDraft(next, feedback);
  }

  async function loadAudioDevices() {
    try {
      audioDevices = await invoke<AudioDeviceInfo[]>('get_audio_devices');
    } catch {
      audioDevices = [];
    }
  }

  async function handleRefreshLive() {
    try {
      const count = await invoke<number>('refresh_channels');
      showToast(`已发现 ${count} 个 @LofiGirl 实时直播频道`);
    } catch (e) {
      showToast(`刷新失败: ${String(e)}`);
    }
  }

  async function handleAddCustom(e: SubmitEvent) {
    e.preventDefault();
    if (!newTitle.trim() || !newSource.trim()) {
      showToast('请填写频道名称与链接');
      return;
    }
    addingChannel = true;
    try {
      await invoke('add_custom_channel', {
        input: {
          title: newTitle.trim(),
          source: newSource.trim(),
          tint: newTint,
        },
      });
      newTitle = '';
      newSource = '';
      showToast('已添加自定义频道');
    } catch (err) {
      showToast(`添加失败: ${String(err)}`);
    } finally {
      addingChannel = false;
    }
  }

  async function handleRemoveCustom(id: string) {
    try {
      await invoke('remove_custom_channel', { channelId: id });
      showToast('已移除自定义频道');
    } catch (err) {
      showToast(`移除失败: ${String(err)}`);
    }
  }

  async function handlePlayChannel(id: string) {
    try {
      await invoke('select_channel', { channelId: id });
    } catch (err) {
      showToast(`播放失败: ${String(err)}`);
    }
  }

  async function handleTestConnection() {
    if (!draft) return;
    testingNet = true;
    netResult = null;
    try {
      netResult = await invoke<ProxyTestResult>('test_network_connection', {
        proxyMode: draft.proxyMode,
        proxyUrl: draft.proxyUrl,
      });
    } catch (err) {
      netResult = { ok: false, latencyMs: 0, message: String(err) };
    } finally {
      testingNet = false;
    }
  }

  async function handleClose() {
    try {
      await invoke('close_settings');
    } catch {
      await getCurrentWindow().destroy();
    }
  }

  async function handleTitleDrag(e: PointerEvent) {
    if (e.button !== 0) return;
    if ((e.target as HTMLElement | null)?.closest('button')) return;
    try {
      await getCurrentWindow().startDragging();
    } catch {
      // ignore
    }
  }

  function formatRefreshedTime(ts: number | null): string {
    if (!ts) return '尚未联网刷新（使用内置预设）';
    const d = new Date(ts * 1000);
    return `上次刷新 ${d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' })}`;
  }

  let lastSnapshotVersion = 0;

  function applySettingsSnapshot(incoming: PlayerSnapshot) {
    if (incoming.version < lastSnapshotVersion) return;
    lastSnapshotVersion = incoming.version;
    snapshot = incoming;
    if (!saving) {
      draft = { ...incoming.config };
    }
  }

  onMount(() => {
    let unlisten: (() => void) | null = null;
    let unlistenUpdate: (() => void) | null = null;
    let disposed = false;

    (async () => {
      // Subscribe BEFORE fetching initial snapshot so no intermediate state is lost
      const stop = await listen<PlayerSnapshot>('player-state', (ev) => {
        applySettingsSnapshot(ev.payload);
      });
      if (disposed) {
        stop();
        return;
      }
      unlisten = stop;

      const stopUpd = await listen<UpdateInfo>('update-state', (ev) => {
        updateInfo = ev.payload;
      });
      if (disposed) {
        stopUpd();
        return;
      }
      unlistenUpdate = stopUpd;

      try {
        const [snap, upd] = await Promise.all([
          invoke<PlayerSnapshot>('get_player_snapshot'),
          invoke<UpdateInfo>('get_update_info').catch(() => null),
        ]);
        applySettingsSnapshot(snap);
        updateInfo = upd;
      } catch (e) {
        console.error('Failed to load settings snapshot', e);
      }

      // Show hidden settings window ONLY after first transparent frame is ready (zero white flash!)
      await tick();
      requestAnimationFrame(async () => {
        if (disposed) return;
        try {
          const win = getCurrentWindow();
          await win.show();
          await win.setFocus();
        } catch {
          // ignore
        }
      });

      await loadAudioDevices();
    })();

    return () => {
      disposed = true;
      if (unlisten) unlisten();
      if (unlistenUpdate) unlistenUpdate();
    };
  });
</script>

<svelte:window
  onkeydown={(e) => e.key === 'Escape' && handleClose()}
  oncontextmenu={(e) => {
    const t = e.target as HTMLElement | null;
    if (!t?.closest('input, textarea')) e.preventDefault();
  }}
/>

<div class="settings-viewport">
<div
  class="settings-shell"
  style="--tint: {tint}; --tint-soft: {tintSoft}; --tint-ring: {tintRing};"
>
  <header class="titlebar" role="presentation" onpointerdown={handleTitleDrag}>
    <div class="brand">
      <span class="brand-dot"></span>
      <span class="brand-name">Lofi Girl Player</span>
      <span class="brand-sub">设置</span>
      {#if updateInfo}
        <span class="ver-pill">v{updateInfo.currentVersion}</span>
      {/if}
    </div>
    <button class="close-btn" onclick={handleClose} title="关闭设置并释放内存">
      <svg viewBox="0 0 24 24" class="ico">
        <path d="M18.3 5.71a1 1 0 0 0-1.41 0L12 10.59 7.11 5.7A1 1 0 0 0 5.7 7.11L10.59 12 5.7 16.89a1 1 0 1 0 1.41 1.41L12 13.41l4.89 4.89a1 1 0 0 0 1.41-1.41L13.41 12l4.89-4.89a1 1 0 0 0 0-1.4z" />
      </svg>
    </button>
  </header>

  <nav class="tabs" aria-label="设置分类">
    <button class:active={activeTab === 'general'} onclick={() => (activeTab = 'general')}>
      窗口与行为
    </button>
    <button class:active={activeTab === 'audio'} onclick={() => (activeTab = 'audio')}>
      音频与切台
    </button>
    <button class:active={activeTab === 'channels'} onclick={() => (activeTab = 'channels')}>
      频道管理
    </button>
    <button class:active={activeTab === 'network'} onclick={() => (activeTab = 'network')}>
      网络与兜底
    </button>
  </nav>

  {#if draft}
    <main class="content">
      {#if activeTab === 'general'}
        <section class="group">
          <div class="row">
            <div class="row-info">
              <div class="row-title">启动时自动续播上次频道</div>
              <div class="row-desc">开启后打开软件即自动播放上次频道；若该频道已离线，自动随机播放一个在线直播</div>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={draft.autoPlayOnStart}
                onchange={(e) => patchConfig({ autoPlayOnStart: e.currentTarget.checked })}
              />
              <span class="track"></span>
            </label>
          </div>

          <div class="row">
            <div class="row-info">
              <div class="row-title">悬浮窗始终置顶</div>
              <div class="row-desc">保持悬浮窗位于其他桌面窗口上方，随时切台调音量</div>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={draft.alwaysOnTop}
                onchange={(e) => patchConfig({ alwaysOnTop: e.currentTarget.checked })}
              />
              <span class="track"></span>
            </label>
          </div>

          <div class="row">
            <div class="row-info">
              <div class="row-title">屏幕边缘磁吸吸附</div>
              <div class="row-desc">拖拽悬浮窗靠近屏幕四边时自动优雅贴边对齐，并记住位置</div>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={draft.edgeSnap}
                onchange={(e) => patchConfig({ edgeSnap: e.currentTarget.checked })}
              />
              <span class="track"></span>
            </label>
          </div>

          <div class="row col-row">
            <div class="row-top">
              <div class="row-title">悬浮窗不透明度</div>
              <span class="mono-val">{Math.round(draft.opacity * 100)}%</span>
            </div>
            <input
              class="range"
              type="range"
              min="45"
              max="100"
              value={Math.round(draft.opacity * 100)}
              oninput={(e) => {
                const v = Number(e.currentTarget.value) / 100;
                patchConfig({ opacity: v });
              }}
            />
          </div>

          <div class="row">
            <div class="row-info">
              <div class="row-title">隐藏至托盘时销毁界面（极省内存）</div>
              <div class="row-desc">收起悬浮窗时销毁 WebView 仅保留纯 Rust 音频内核后台播放，点击托盘图标即刻恢复</div>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={draft.destroyWebviewOnHide}
                onchange={(e) => patchConfig({ destroyWebviewOnHide: e.currentTarget.checked })}
              />
              <span class="track"></span>
            </label>
          </div>
        </section>

        <section class="group">
          <div class="row col-row">
            <div class="row-top">
              <div class="row-info">
                <div class="row-title upd-title">
                  <span>版本与在线更新</span>
                  {#if updateInfo}
                    <span class="ver-tag">v{updateInfo.currentVersion}</span>
                  {/if}
                  {#if updateHasNew && updateInfo?.latestVersion}
                    <span class="ver-tag new">→ v{updateInfo.latestVersion}</span>
                  {/if}
                </div>
                <div class="row-desc">
                  {#if !updateInfo || updateInfo.status === 'idle'}
                    支持 GitHub Releases 签名校验与原地自动更新（跟随当前网络代理设置）
                  {:else if updateInfo.status === 'checking'}
                    正在连接 GitHub Releases 检查最新版本...
                  {:else if updateInfo.status === 'up_to_date'}
                    <span class="ok-text">当前已是最新版本 (v{updateInfo.currentVersion})</span>
                  {:else if updateInfo.status === 'available'}
                    <span class="ok-text">发现新版本 v{updateInfo.latestVersion}，点击即可校验签名并自动更新</span>
                  {:else if updateInfo.status === 'downloading'}
                    正在下载 v{updateInfo.latestVersion ?? ''} · {formatBytesMb(updateInfo.downloadedBytes)}{updateInfo.totalBytes ? ` / ${formatBytesMb(updateInfo.totalBytes)} (${updateProgressPct}%)` : ''}
                  {:else if updateInfo.status === 'ready'}
                    <span class="ok-text">v{updateInfo.latestVersion} 已下载并校验签名完成，点击立即安装并重启</span>
                  {:else if updateInfo.status === 'installing'}
                    正在安装更新并准备重启，请稍候...
                  {:else if updateInfo.status === 'error'}
                    <span class="err-text">{updateInfo.error ?? '检查更新失败'}</span>
                  {/if}
                </div>
              </div>
              <div class="upd-actions">
                {#if updateHasNew}
                  <button class="primary-btn upd-btn" disabled={updateBusy} onclick={handleInstallUpdate}>
                    {updateInfo?.status === 'ready' ? '立即安装重启' : '下载并更新'}
                  </button>
                {:else}
                  <button class="ghost-btn" disabled={updateBusy} onclick={handleCheckUpdates}>
                    {updateInfo?.status === 'checking' ? '检查中...' : updateInfo?.status === 'downloading' ? `${updateProgressPct}%` : '检查更新'}
                  </button>
                {/if}
                <button class="ghost-btn" onclick={handleOpenReleasePage} title="在浏览器打开 GitHub Releases 页面">
                  Release
                </button>
              </div>
            </div>

            {#if updateInfo && (updateInfo.status === 'downloading' || updateInfo.status === 'ready' || updateInfo.status === 'installing')}
              <div class="upd-progress-track">
                <div
                  class="upd-progress-bar"
                  class:indeterminate={updateInfo.status === 'downloading' && !updateInfo.totalBytes}
                  style="width: {updateInfo.totalBytes || updateInfo.status !== 'downloading' ? updateProgressPct : 45}%;"
                ></div>
              </div>
            {/if}

            {#if updateHasNew && updateInfo?.releaseNotes}
              <div class="upd-notes">{updateInfo.releaseNotes}</div>
            {/if}
          </div>

          <div class="row">
            <div class="row-info">
              <div class="row-title">启动时静默检查更新</div>
              <div class="row-desc">打开软件 6 秒后静默检查一次新版本，检查完零后台内存占用</div>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={draft.autoCheckUpdates}
                onchange={(e) => patchConfig({ autoCheckUpdates: e.currentTarget.checked })}
              />
              <span class="track"></span>
            </label>
          </div>

          <div class="row">
            <div class="row-info">
              <div class="row-title">发现新版本时后台自动下载</div>
              <div class="row-desc">开启后检测到新版即自动下载并校验签名，点击按钮即可秒级安装重启</div>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={draft.autoDownloadUpdates}
                onchange={(e) => patchConfig({ autoDownloadUpdates: e.currentTarget.checked })}
              />
              <span class="track"></span>
            </label>
          </div>
        </section>
      {:else if activeTab === 'audio'}
        <section class="group">
          <div class="row col-row">
            <div class="row-top">
              <div>
                <div class="row-title">音频输出设备</div>
                <div class="row-desc">默认跟随系统默认输出，也可手动指定耳机、外置 DAC 或桌面音箱</div>
              </div>
              <button class="ghost-btn" onclick={loadAudioDevices}>刷新设备</button>
            </div>
            <select
              class="select"
              value={draft.audioDevice ?? ''}
              onchange={(e) => {
                const val = e.currentTarget.value;
                patchConfig({ audioDevice: val === '' ? null : val }, '已切换音频输出设备');
              }}
            >
              <option value="">跟随系统默认输出（推荐）</option>
              {#each audioDevices as dev (dev.name)}
                <option value={dev.name}>
                  {dev.name}{dev.isDefault ? ' (当前系统默认)' : ''}
                </option>
              {/each}
            </select>
          </div>

          <div class="row col-row">
            <div class="row-title">直播流音质偏好</div>
            <div class="row-desc">采用纯 Rust 原生 AAC-LC 解码与 Catmull-Rom 三次插值重采样输出</div>
            <div class="seg-group">
              <button
                class:active={draft.audioQuality === 'high'}
                onclick={() => patchConfig({ audioQuality: 'high' }, '已切换至高音质')}
              >
                高音质 (144kbps · 44.1kHz)
              </button>
              <button
                class:active={draft.audioQuality === 'data_saver'}
                onclick={() => patchConfig({ audioQuality: 'data_saver' }, '已切换至省流量模式')}
              >
                省流量 (64kbps)
              </button>
            </div>
          </div>

          <div class="row col-row">
            <div class="row-top">
              <div class="row-title">切台平滑淡入淡出</div>
              <span class="mono-val">{draft.crossfadeMs === 0 ? '关闭' : `${draft.crossfadeMs} ms`}</span>
            </div>
            <div class="seg-group">
              {#each [0, 220, 320, 500] as ms}
                <button
                  class:active={draft.crossfadeMs === ms}
                  onclick={() => patchConfig({ crossfadeMs: ms })}
                >
                  {ms === 0 ? '关闭' : ms === 220 ? '快速' : ms === 320 ? '丝滑' : '柔和'}
                </button>
              {/each}
            </div>
          </div>

          <div class="row">
            <div class="row-info">
              <div class="row-title">后台预热相邻频道</div>
              <div class="row-desc">在播放当前电台时静默预解析上一台与下一台流地址，显著缩短切台等待</div>
            </div>
            <label class="switch">
              <input
                type="checkbox"
                checked={draft.prewarmAdjacent}
                onchange={(e) => patchConfig({ prewarmAdjacent: e.currentTarget.checked })}
              />
              <span class="track"></span>
            </label>
          </div>
        </section>
      {:else if activeTab === 'channels'}
        <section class="group">
          <div class="row">
            <div class="row-info">
              <div class="row-title">@LofiGirl 实时直播源 ({discoveredCount} 个在线)</div>
              <div class="row-desc">
                {snapshot?.liveDiscoveryError
                  ? `最近一次刷新异常：${snapshot.liveDiscoveryError}`
                  : formatRefreshedTime(snapshot?.lastRefreshedAt ?? null)}
              </div>
            </div>
            <button
              class="accent-btn"
              disabled={snapshot?.refreshingChannels}
              onclick={handleRefreshLive}
            >
              {snapshot?.refreshingChannels ? '刷新中...' : '立即刷新'}
            </button>
          </div>
        </section>

        <section class="group">
          <div class="group-title">添加自定义直播频道</div>
          <form class="custom-form" onsubmit={handleAddCustom}>
            <input
              class="input"
              type="text"
              placeholder="频道显示名称（如：Chillhop 24/7 Radio）"
              bind:value={newTitle}
            />
            <input
              class="input"
              type="text"
              placeholder="YouTube 直播链接 / Video ID，或直链 .m3u8 / 音频流地址"
              bind:value={newSource}
            />
            <div class="form-footer">
              <div class="swatches">
                {#each SWATCHES as color}
                  <button
                    type="button"
                    class="swatch"
                    class:selected={newTint === color}
                    style="background: {color};"
                    onclick={() => (newTint = color)}
                    aria-label={`选择主题色 ${color}`}
                  ></button>
                {/each}
              </div>
              <button type="submit" class="accent-btn" disabled={addingChannel}>
                {addingChannel ? '添加中...' : '添加到频道列表'}
              </button>
            </div>
          </form>

          {#if customChannels.length > 0}
            <div class="custom-list">
              {#each customChannels as ch (ch.id)}
                <div class="custom-item">
                  <span class="custom-dot" style="background: {ch.tint};"></span>
                  <div class="custom-meta">
                    <div class="custom-name">{ch.title}</div>
                    <div class="custom-src">{ch.videoId ?? ch.directUrl}</div>
                  </div>
                  <button class="ghost-btn" onclick={() => handlePlayChannel(ch.id)}>播放</button>
                  <button class="danger-btn" onclick={() => handleRemoveCustom(ch.id)}>删除</button>
                </div>
              {/each}
            </div>
          {:else}
            <div class="empty-note">暂未添加自定义频道，可添加任何其他 YouTube 直播或网络电台。</div>
          {/if}
        </section>
      {:else if activeTab === 'network'}
        <section class="group">
          <div class="row col-row">
            <div class="row-title">YouTube 访问代理模式</div>
            <div class="row-desc">支持默认跟随系统代理，或独立指定 HTTP / SOCKS5 代理地址</div>
            <div class="seg-group">
              {#each [['system', '跟随系统'], ['none', '直连'], ['custom', '自定义代理']] as [mode, label]}
                <button
                  class:active={draft.proxyMode === mode}
                  onclick={() => patchConfig({ proxyMode: mode as ProxyMode })}
                >
                  {label}
                </button>
              {/each}
            </div>
          </div>

          {#if draft.proxyMode === 'custom'}
            <div class="row col-row">
              <div class="row-title">代理服务器地址</div>
              <div class="input-row">
                <input
                  class="input"
                  type="text"
                  placeholder="例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:7891"
                  value={draft.proxyUrl}
                  onchange={(e) => patchConfig({ proxyUrl: e.currentTarget.value }, '代理配置已更新')}
                />
              </div>
            </div>
          {/if}

          <div class="row">
            <div class="row-info">
              <div class="row-title">连通性测试</div>
              <div class="row-desc">
                {#if netResult}
                  <span class:ok-text={netResult.ok} class:err-text={!netResult.ok}>
                    {netResult.message}
                  </span>
                {:else}
                  检测当前网络策略下访问 YouTube 的连通性与延迟
                {/if}
              </div>
            </div>
            <button class="ghost-btn" disabled={testingNet} onclick={handleTestConnection}>
              {testingNet ? '测试中...' : '测试连接'}
            </button>
          </div>
        </section>

        <section class="group">
          <div class="row col-row">
            <div class="row-title">可选 yt-dlp 兜底路径（留空自动检测 PATH）</div>
            <div class="row-desc">
              默认全程使用纯 Rust 解析，不依赖外部程序；仅当未来 YouTube 接口变动导致纯 Rust 解析失败时才会触发 yt-dlp 兜底。
            </div>
            <input
              class="input"
              type="text"
              placeholder="留空自动搜索系统 PATH，或填入绝对路径如 C:\tools\yt-dlp.exe"
              value={draft.ytdlpPath}
              onchange={(e) => patchConfig({ ytdlpPath: e.currentTarget.value }, 'yt-dlp 路径已保存')}
            />
          </div>
        </section>
      {/if}
    </main>
  {/if}

  <footer class="footer">
    <span class="footer-hint">所有修改即时生效 · 关闭此窗口即释放界面内存</span>
    {#if toast}
      <span class="toast">{toast}</span>
    {/if}
  </footer>
</div>
</div>

<style>
  .settings-viewport {
    width: 100%;
    height: 100%;
    padding: 10px;
    background: transparent;
  }

  .settings-shell {
    width: 100%;
    height: 100%;
    border-radius: 14px;
    background:
      radial-gradient(120% 55% at 15% 0%, var(--tint-soft), transparent 62%),
      rgba(17, 19, 28, 0.97);
    border: 1px solid rgba(255, 255, 255, 0.13);
    box-shadow:
      0 8px 20px rgba(0, 0, 0, 0.52),
      inset 0 1px 0 rgba(255, 255, 255, 0.08);
    display: flex;
    flex-direction: column;
    overflow: hidden;
    color: #f1f5f9;
    animation: settings-enter 180ms cubic-bezier(0.22, 1, 0.36, 1);
  }

  @keyframes settings-enter {
    from {
      opacity: 0;
      transform: scale(0.975) translateY(4px);
    }
    to {
      opacity: 1;
      transform: scale(1) translateY(0);
    }
  }

  .titlebar {
    height: 44px;
    padding: 0 12px 0 16px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    border-bottom: 1px solid rgba(255, 255, 255, 0.07);
    flex-shrink: 0;
    cursor: grab;
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .brand-dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--tint);
    box-shadow: 0 0 10px var(--tint);
  }

  .brand-name {
    font-size: 13px;
    font-weight: 600;
  }

  .brand-sub {
    font-size: 11px;
    color: rgba(203, 213, 225, 0.55);
    padding: 1px 6px;
    border-radius: 999px;
    background: rgba(255, 255, 255, 0.06);
  }

  .close-btn {
    width: 26px;
    height: 26px;
    border-radius: 7px;
    border: none;
    background: transparent;
    color: rgba(226, 232, 240, 0.65);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    transition: all 0.14s ease;
  }

  .close-btn:hover {
    background: rgba(248, 113, 113, 0.22);
    color: #fecaca;
  }

  .ico {
    width: 14px;
    height: 14px;
    fill: currentColor;
  }

  .tabs {
    display: flex;
    gap: 4px;
    padding: 8px 14px;
    border-bottom: 1px solid rgba(255, 255, 255, 0.06);
    flex-shrink: 0;
  }

  .tabs button {
    flex: 1;
    border: 1px solid transparent;
    background: transparent;
    color: rgba(203, 213, 225, 0.68);
    font-size: 12px;
    font-weight: 500;
    padding: 6px 8px;
    border-radius: 8px;
    cursor: pointer;
    transition: all 0.14s ease;
  }

  .tabs button:hover {
    background: rgba(255, 255, 255, 0.06);
    color: #fff;
  }

  .tabs button.active {
    background: var(--tint-soft);
    border-color: var(--tint-ring);
    color: #fff;
    font-weight: 600;
  }

  .content {
    flex: 1;
    overflow-y: auto;
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .content::-webkit-scrollbar {
    width: 5px;
  }
  .content::-webkit-scrollbar-thumb {
    background: rgba(255, 255, 255, 0.16);
    border-radius: 999px;
  }

  .group {
    background: rgba(255, 255, 255, 0.035);
    border: 1px solid rgba(255, 255, 255, 0.07);
    border-radius: 11px;
    padding: 4px 12px;
    display: flex;
    flex-direction: column;
  }

  .group-title {
    font-size: 12px;
    font-weight: 600;
    padding: 10px 0 6px;
    color: #e2e8f0;
  }

  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 10px 0;
    border-bottom: 1px solid rgba(255, 255, 255, 0.055);
  }

  .row:last-child {
    border-bottom: none;
  }

  .col-row {
    flex-direction: column;
    align-items: stretch;
    gap: 8px;
  }

  .row-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .row-info {
    flex: 1;
    min-width: 0;
  }

  .row-title {
    font-size: 12.5px;
    font-weight: 550;
    color: #f8fafc;
  }

  .row-desc {
    font-size: 11px;
    line-height: 1.4;
    color: rgba(148, 163, 184, 0.85);
    margin-top: 2px;
  }

  .mono-val {
    font-size: 11.5px;
    color: var(--tint);
    font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
  }

  /* Toggle Switch */
  .switch {
    position: relative;
    display: inline-block;
    width: 34px;
    height: 19px;
    flex-shrink: 0;
    cursor: pointer;
  }

  .switch input {
    opacity: 0;
    width: 0;
    height: 0;
  }

  .track {
    position: absolute;
    inset: 0;
    border-radius: 999px;
    background: rgba(255, 255, 255, 0.16);
    transition: background 0.16s ease;
  }

  .track::after {
    content: '';
    position: absolute;
    left: 2.5px;
    top: 2.5px;
    width: 14px;
    height: 14px;
    border-radius: 50%;
    background: #fff;
    transition: transform 0.16s ease;
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.35);
  }

  .switch input:checked + .track {
    background: var(--tint);
  }

  .switch input:checked + .track::after {
    transform: translateX(15px);
  }

  /* Controls */
  .range {
    -webkit-appearance: none;
    appearance: none;
    width: 100%;
    height: 4px;
    border-radius: 999px;
    background: rgba(255, 255, 255, 0.15);
    outline: none;
    cursor: pointer;
  }

  .range::-webkit-slider-thumb {
    -webkit-appearance: none;
    width: 13px;
    height: 13px;
    border-radius: 50%;
    background: var(--tint);
    border: 2px solid #fff;
    box-shadow: 0 1px 4px rgba(0, 0, 0, 0.45);
  }

  .select,
  .input {
    width: 100%;
    padding: 7px 10px;
    border-radius: 8px;
    border: 1px solid rgba(255, 255, 255, 0.12);
    background: rgba(9, 11, 17, 0.72);
    color: #f8fafc;
    font-size: 12px;
    outline: none;
    transition: border-color 0.14s ease;
  }

  .select:focus,
  .input:focus {
    border-color: var(--tint);
  }

  .select option {
    background: #141724;
    color: #f8fafc;
  }

  .seg-group {
    display: flex;
    gap: 5px;
  }

  .seg-group button {
    flex: 1;
    padding: 6px 8px;
    border-radius: 8px;
    border: 1px solid rgba(255, 255, 255, 0.1);
    background: rgba(255, 255, 255, 0.04);
    color: rgba(203, 213, 225, 0.78);
    font-size: 11.5px;
    cursor: pointer;
    transition: all 0.14s ease;
  }

  .seg-group button:hover {
    background: rgba(255, 255, 255, 0.09);
    color: #fff;
  }

  .seg-group button.active {
    background: var(--tint-soft);
    border-color: var(--tint-ring);
    color: #fff;
    font-weight: 600;
  }

  .accent-btn,
  .ghost-btn,
  .danger-btn {
    padding: 6px 11px;
    border-radius: 8px;
    font-size: 11.5px;
    font-weight: 550;
    cursor: pointer;
    flex-shrink: 0;
    transition: all 0.14s ease;
  }

  .accent-btn {
    border: none;
    background: var(--tint);
    color: #0b0d12;
  }

  .accent-btn:hover:not(:disabled) {
    filter: brightness(1.08);
  }

  .accent-btn:disabled {
    opacity: 0.55;
    cursor: default;
  }

  .ghost-btn {
    border: 1px solid rgba(255, 255, 255, 0.14);
    background: rgba(255, 255, 255, 0.05);
    color: #e2e8f0;
  }

  .ghost-btn:hover:not(:disabled) {
    background: rgba(255, 255, 255, 0.11);
    color: #fff;
  }

  .danger-btn {
    border: 1px solid rgba(248, 113, 113, 0.25);
    background: rgba(248, 113, 113, 0.12);
    color: #fca5a5;
  }

  .danger-btn:hover {
    background: rgba(248, 113, 113, 0.22);
    color: #fecaca;
  }

  /* Custom Channels */
  .custom-form {
    display: flex;
    flex-direction: column;
    gap: 7px;
    padding-bottom: 10px;
  }

  .form-footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-top: 2px;
  }

  .swatches {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .swatch {
    width: 17px;
    height: 17px;
    border-radius: 50%;
    border: 2px solid transparent;
    cursor: pointer;
    transition: transform 0.12s ease;
  }

  .swatch.selected {
    border-color: #fff;
    transform: scale(1.12);
  }

  .custom-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 0 10px;
    border-top: 1px solid rgba(255, 255, 255, 0.06);
  }

  .custom-item {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    border-radius: 8px;
    background: rgba(255, 255, 255, 0.04);
  }

  .custom-dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    flex-shrink: 0;
  }

  .custom-meta {
    flex: 1;
    min-width: 0;
  }

  .custom-name {
    font-size: 12px;
    font-weight: 550;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .custom-src {
    font-size: 10px;
    color: rgba(148, 163, 184, 0.78);
    font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .empty-note {
    font-size: 11px;
    color: rgba(148, 163, 184, 0.72);
    padding: 2px 0 10px;
  }

  .input-row {
    display: flex;
    gap: 6px;
  }

  .ok-text {
    color: #4ade80;
  }

  .err-text {
    color: #fca5a5;
  }

  .footer {
    height: 34px;
    padding: 0 14px;
    border-top: 1px solid rgba(255, 255, 255, 0.07);
    display: flex;
    align-items: center;
    justify-content: space-between;
    font-size: 10.5px;
    color: rgba(148, 163, 184, 0.7);
    flex-shrink: 0;
  }

  .toast {
    color: var(--tint);
    font-weight: 550;
  }

  .ver-pill {
    font-size: 10px;
    font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
    color: rgba(203, 213, 225, 0.55);
    padding: 1px 6px;
    border-radius: 999px;
    background: rgba(255, 255, 255, 0.05);
  }

  .upd-title {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .ver-tag {
    font-size: 10px;
    font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
    padding: 1px 5px;
    border-radius: 5px;
    background: rgba(255, 255, 255, 0.07);
    color: rgba(226, 232, 240, 0.8);
    font-weight: 500;
  }

  .ver-tag.new {
    background: rgba(34, 197, 94, 0.18);
    color: #4ade80;
    border: 1px solid rgba(34, 197, 94, 0.35);
  }

  .upd-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
  }

  .upd-btn {
    padding: 5px 10px;
    font-size: 11px;
  }

  .upd-progress-track {
    width: 100%;
    height: 4px;
    border-radius: 999px;
    background: rgba(255, 255, 255, 0.08);
    overflow: hidden;
  }

  .upd-progress-bar {
    height: 100%;
    border-radius: 999px;
    background: var(--tint);
    transition: width 120ms linear;
  }

  .upd-progress-bar.indeterminate {
    animation: upd-pulse 1.2s ease-in-out infinite;
  }

  .upd-notes {
    max-height: 76px;
    overflow-y: auto;
    padding: 7px 9px;
    border-radius: 8px;
    background: rgba(0, 0, 0, 0.24);
    border: 1px solid rgba(255, 255, 255, 0.06);
    font-size: 10.5px;
    line-height: 1.45;
    color: rgba(203, 213, 225, 0.78);
    white-space: pre-wrap;
  }

  @keyframes upd-pulse {
    0%,
    100% {
      opacity: 0.55;
    }
    50% {
      opacity: 1;
    }
  }
</style>
