pub mod audio;
pub mod config;
pub mod system;
pub mod youtube;

use crate::audio::output::{list_output_devices, AudioDeviceInfo};
use crate::audio::streamer::StreamWorkerEvent;
use crate::audio::{AudioEngine, PlaybackStatus, StreamDiagnostics};
use crate::config::{build_http_client, AppConfig, CustomChannelConfig, ProxyMode};
use crate::system::media_controls::{MediaCommand, MediaControlsController};
use crate::system::tray::{refresh_tray, setup_tray};
use crate::system::updater::{open_releases_page, UpdateInfo, UpdateManager, UpdateStateKind};
use crate::system::window_manager::{
    close_settings_window, commit_hide_drawer as wm_commit_hide_drawer,
    create_or_show_main_window, current_drawer_state, hide_drawer_immediately, hide_main_window,
    is_drawer_open, is_left_mouse_button_down, is_main_window_visible, is_programmatic_move_active,
    mark_drawer_ready, open_drawer_window, open_settings_window, reposition_drawer_if_open,
    request_close_drawer, snap_and_get_position, switch_mode_window_size,
    sync_drawer_always_on_top, DrawerStatePayload,
};
use crate::youtube::discovery::fetch_lofigirl_live_channels;
use crate::youtube::{builtin_fallback_channels, channel_from_custom, Channel};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::RwLock;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerSnapshot {
    pub version: u64,
    pub channels: Vec<Channel>,
    pub current_channel_id: Option<String>,
    pub status: PlaybackStatus,
    pub diagnostics: StreamDiagnostics,
    pub config: AppConfig,
    pub refreshing_channels: bool,
    pub last_refreshed_at: Option<u64>,
    pub live_discovery_error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCustomChannelInput {
    pub title: String,
    pub source: String,
    pub tint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TraySyncKey {
    current_id: Option<String>,
    status: PlaybackStatus,
    visible: bool,
    mini_mode: bool,
    channel_ids: Vec<String>,
    available_update: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MediaSyncKey {
    current_id: Option<String>,
    playing: bool,
    stopped: bool,
}

pub struct AppController {
    pub config_path: PathBuf,
    pub config: RwLock<AppConfig>,
    pub http_client: RwLock<reqwest::Client>,
    pub discovered_channels: RwLock<Vec<Channel>>,
    pub channels: RwLock<Vec<Channel>>,
    pub current_channel_id: RwLock<Option<String>>,
    pub status: RwLock<PlaybackStatus>,
    pub diagnostics: RwLock<StreamDiagnostics>,
    pub refreshing_channels: RwLock<bool>,
    pub last_refreshed_at: RwLock<Option<u64>>,
    pub live_discovery_error: RwLock<Option<String>>,
    pub audio: AudioEngine,
    pub updater: UpdateManager,
    pub media_controls: Mutex<Option<MediaControlsController>>,
    state_version: AtomicU64,
    drag_move_seq: AtomicU64,
    user_interacted: AtomicBool,
    last_tray_key: Mutex<Option<TraySyncKey>>,
    last_media_key: Mutex<Option<MediaSyncKey>>,
}

impl AppController {
    pub fn new(config_path: PathBuf) -> Self {
        let cfg = AppConfig::load(&config_path);
        let http_client = build_http_client(&cfg.proxy_mode, &cfg.proxy_url, 15)
            .unwrap_or_else(|_| reqwest::Client::new());
        let initial_discovered = builtin_fallback_channels();
        let merged = merge_channels(&initial_discovered, &cfg.custom_channels);
        let initial_selected = cfg
            .last_channel_id
            .clone()
            .filter(|id| merged.iter().any(|c| &c.id == id))
            .or_else(|| merged.first().map(|c| c.id.clone()));

        let audio = AudioEngine::new(cfg.volume, cfg.muted);

        Self {
            config_path,
            config: RwLock::new(cfg),
            http_client: RwLock::new(http_client),
            discovered_channels: RwLock::new(initial_discovered),
            channels: RwLock::new(merged),
            current_channel_id: RwLock::new(initial_selected),
            status: RwLock::new(PlaybackStatus::Paused),
            diagnostics: RwLock::new(StreamDiagnostics {
                bitrate_kbps: None,
                codec: None,
                error: None,
            }),
            refreshing_channels: RwLock::new(false),
            last_refreshed_at: RwLock::new(None),
            live_discovery_error: RwLock::new(None),
            audio,
            updater: UpdateManager::default(),
            media_controls: Mutex::new(None),
            state_version: AtomicU64::new(1),
            drag_move_seq: AtomicU64::new(0),
            user_interacted: AtomicBool::new(false),
            last_tray_key: Mutex::new(None),
            last_media_key: Mutex::new(None),
        }
    }

    pub async fn shared_http_client(&self) -> reqwest::Client {
        self.http_client.read().await.clone()
    }

    pub async fn rebuild_http_client(
        &self,
        proxy_mode: &ProxyMode,
        proxy_url: &str,
    ) -> Result<(), String> {
        let client = build_http_client(proxy_mode, proxy_url, 15)?;
        *self.http_client.write().await = client;
        Ok(())
    }

    pub async fn snapshot(&self) -> PlayerSnapshot {
        PlayerSnapshot {
            version: self.state_version.load(Ordering::Acquire),
            channels: self.channels.read().await.clone(),
            current_channel_id: self.current_channel_id.read().await.clone(),
            status: self.status.read().await.clone(),
            diagnostics: self.diagnostics.read().await.clone(),
            config: self.config.read().await.clone(),
            refreshing_channels: *self.refreshing_channels.read().await,
            last_refreshed_at: *self.last_refreshed_at.read().await,
            live_discovery_error: self.live_discovery_error.read().await.clone(),
        }
    }

    pub async fn broadcast(&self, app: &AppHandle) {
        let next_ver = self.state_version.fetch_add(1, Ordering::AcqRel) + 1;
        let mut snap = self.snapshot().await;
        snap.version = next_ver;

        // Only emits if windows exist — zero overhead when WebView is destroyed in tray mode
        let _ = app.emit("player-state", &snap);
        reposition_drawer_if_open(
            app,
            snap.config.mini_mode,
            snap.channels.len(),
            snap.diagnostics.error.is_some(),
        );

        // Diff tray state before rebuilding OS menu (avoids spamming menu rebuilds on volume drag!)
        let visible = is_main_window_visible(app);
        let upd_snap = self.updater.snapshot().await;
        let available_update = match upd_snap.status {
            UpdateStateKind::Available | UpdateStateKind::Downloading | UpdateStateKind::Ready => {
                upd_snap.latest_version.clone()
            }
            _ => None,
        };
        let tray_key = TraySyncKey {
            current_id: snap.current_channel_id.clone(),
            status: snap.status.clone(),
            visible,
            mini_mode: snap.config.mini_mode,
            channel_ids: snap.channels.iter().take(12).map(|c| c.id.clone()).collect(),
            available_update: available_update.clone(),
        };
        let tray_changed = self
            .last_tray_key
            .lock()
            .map(|mut guard| {
                if guard.as_ref() != Some(&tray_key) {
                    *guard = Some(tray_key);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(true);

        if tray_changed {
            refresh_tray(
                app,
                &snap.channels,
                snap.current_channel_id.as_deref(),
                &snap.status,
                visible,
                snap.config.mini_mode,
                available_update.as_deref(),
            );
        }

        // Diff SMTC / Now Playing / MPRIS updates so volume drags don't spam OS media IPC!
        let is_playing = matches!(
            snap.status,
            PlaybackStatus::Playing | PlaybackStatus::Buffering
        );
        let is_stopped = matches!(snap.status, PlaybackStatus::Stopped);
        let media_key = MediaSyncKey {
            current_id: snap.current_channel_id.clone(),
            playing: is_playing,
            stopped: is_stopped,
        };
        let (meta_changed, pb_changed) = self
            .last_media_key
            .lock()
            .map(|mut guard| {
                let prev = guard.as_ref();
                let mc = prev.is_none_or(|p| p.current_id != media_key.current_id);
                let pc = prev.is_none_or(|p| {
                    p.playing != media_key.playing || p.stopped != media_key.stopped
                });
                if mc || pc {
                    *guard = Some(media_key);
                }
                (mc, pc)
            })
            .unwrap_or((true, true));

        if meta_changed || pb_changed {
            if let Ok(guard) = self.media_controls.lock() {
                if let Some(mc) = guard.as_ref() {
                    if meta_changed {
                        if let Some(ch) = snap
                            .current_channel_id
                            .as_deref()
                            .and_then(|id| snap.channels.iter().find(|c| c.id == id))
                        {
                            mc.update_metadata(
                                ch.title.clone(),
                                ch.subtitle.clone(),
                                ch.thumbnail_url.clone(),
                            );
                        }
                    }
                    if pb_changed {
                        mc.update_playback(is_playing, is_stopped);
                    }
                }
            }
        }
    }

    pub async fn save_config_snapshot(&self) {
        let cfg = self.config.read().await.clone();
        let _ = cfg.save(&self.config_path);
    }

    pub async fn play_channel_by_id(
        self: &Arc<Self>,
        app: &AppHandle,
        channel_id: String,
    ) -> Result<(), String> {
        self.user_interacted.store(true, Ordering::Release);

        let (channel, adjacent) = {
            let list = self.channels.read().await;
            let idx = list
                .iter()
                .position(|c| c.id == channel_id)
                .ok_or_else(|| "找不到指定的频道".to_string())?;
            let ch = list[idx].clone();
            let mut adj = Vec::new();
            if list.len() > 1 {
                adj.push(list[(idx + 1) % list.len()].clone());
                if list.len() > 2 {
                    adj.push(list[(idx + list.len() - 1) % list.len()].clone());
                }
            }
            (ch, adj)
        };

        let session_gen = self.audio.next_session_generation();

        *self.current_channel_id.write().await = Some(channel.id.clone());
        *self.status.write().await = PlaybackStatus::Buffering;
        *self.diagnostics.write().await = StreamDiagnostics {
            bitrate_kbps: None,
            codec: None,
            error: None,
        };

        let cfg = {
            let mut c = self.config.write().await;
            c.last_channel_id = Some(channel.id.clone());
            c.clone()
        };
        let _ = cfg.save(&self.config_path);

        self.broadcast(app).await;

        let ctrl_weak = Arc::downgrade(self);
        let app_for_cb = app.clone();

        let on_status: Arc<dyn Fn(StreamWorkerEvent) + Send + Sync> = Arc::new(move |ev| {
            let Some(ctrl) = ctrl_weak.upgrade() else {
                return;
            };
            let app_inner = app_for_cb.clone();
            tauri::async_runtime::spawn(async move {
                // Gate events strictly by session generation (handles rapid switches & restarts on same channel!)
                if ctrl.audio.current_session_generation() != session_gen {
                    return;
                }
                match ev {
                    StreamWorkerEvent::Buffering => {
                        *ctrl.status.write().await = PlaybackStatus::Buffering;
                    }
                    StreamWorkerEvent::Playing {
                        bitrate_kbps,
                        codec,
                    } => {
                        *ctrl.status.write().await = PlaybackStatus::Playing;
                        *ctrl.diagnostics.write().await = StreamDiagnostics {
                            bitrate_kbps: Some(bitrate_kbps),
                            codec: Some(codec),
                            error: None,
                        };
                    }
                    StreamWorkerEvent::Reconnecting(reason) => {
                        *ctrl.status.write().await = PlaybackStatus::Buffering;
                        ctrl.diagnostics.write().await.error = Some(format!("重连中: {reason}"));
                    }
                    StreamWorkerEvent::Error(err) => {
                        *ctrl.status.write().await = PlaybackStatus::Error;
                        ctrl.diagnostics.write().await.error = Some(err);
                    }
                }
                ctrl.broadcast(&app_inner).await;
            });
        });

        let client = self.shared_http_client().await;
        let res = self
            .audio
            .play_channel(session_gen, channel, client.clone(), &cfg, on_status)
            .await;

        match res {
            Ok(true) => {
                // Prewarm next & previous channels in background using the shared pooled HTTP client
                self.audio.prewarm_channels(adjacent, client, cfg);
                Ok(())
            }
            Ok(false) => {
                // Superseded by a newer channel switch or pause; no-op cleanly
                Ok(())
            }
            Err(e) => {
                if self.audio.current_session_generation() == session_gen {
                    *self.status.write().await = PlaybackStatus::Error;
                    self.diagnostics.write().await.error = Some(e.clone());
                    self.broadcast(app).await;
                }
                Err(e)
            }
        }
    }

    pub async fn pause(self: &Arc<Self>, app: &AppHandle) {
        self.user_interacted.store(true, Ordering::Release);
        let committed = self.audio.pause_or_stop(130).await;
        if committed {
            *self.status.write().await = PlaybackStatus::Paused;
            self.diagnostics.write().await.error = None;
            self.broadcast(app).await;
        }
    }

    pub async fn toggle_play(self: &Arc<Self>, app: &AppHandle) -> Result<(), String> {
        let cur_status = self.status.read().await.clone();
        match cur_status {
            PlaybackStatus::Playing | PlaybackStatus::Buffering => {
                self.pause(app).await;
                Ok(())
            }
            _ => {
                let target_id = {
                    let cur = self.current_channel_id.read().await.clone();
                    let list = self.channels.read().await;
                    cur.filter(|id| list.iter().any(|c| &c.id == id))
                        .or_else(|| list.first().map(|c| c.id.clone()))
                };
                if let Some(id) = target_id {
                    self.play_channel_by_id(app, id).await
                } else {
                    Err("暂无可播放频道".to_string())
                }
            }
        }
    }

    pub async fn step_channel(self: &Arc<Self>, app: &AppHandle, delta: isize) -> Result<(), String> {
        let next_id = {
            let list = self.channels.read().await;
            if list.is_empty() {
                return Err("频道列表为空".to_string());
            }
            let cur = self.current_channel_id.read().await.clone();
            let cur_idx = cur
                .as_deref()
                .and_then(|id| list.iter().position(|c| c.id == id))
                .unwrap_or(0);
            let len = list.len() as isize;
            let next_idx = ((cur_idx as isize + delta) % len + len) % len;
            list[next_idx as usize].id.clone()
        };

        self.play_channel_by_id(app, next_id).await
    }

    pub async fn play_random_channel(self: &Arc<Self>, app: &AppHandle) -> Result<(), String> {
        let chosen_id = {
            let list = self.channels.read().await;
            if list.is_empty() {
                return Err("频道列表为空".to_string());
            }
            let cur = self.current_channel_id.read().await.clone();
            let candidates: Vec<&Channel> = if list.len() > 1 {
                list.iter()
                    .filter(|c| Some(&c.id) != cur.as_ref())
                    .collect()
            } else {
                list.iter().collect()
            };
            let idx = fast_random_index(candidates.len());
            candidates[idx].id.clone()
        };

        self.play_channel_by_id(app, chosen_id).await
    }

    pub async fn refresh_live_channels(self: &Arc<Self>, app: &AppHandle) -> Result<usize, String> {
        *self.refreshing_channels.write().await = true;
        *self.live_discovery_error.write().await = None;
        self.broadcast(app).await;

        let cfg = self.config.read().await.clone();
        let client = self.shared_http_client().await;
        let fetch_res = fetch_lofigirl_live_channels(&client).await;

        let result = match fetch_res {
            Ok(live_list) => {
                let count = live_list.len();
                *self.discovered_channels.write().await = live_list.clone();
                let merged = merge_channels(&live_list, &cfg.custom_channels);
                *self.channels.write().await = merged.clone();

                let mut cur_guard = self.current_channel_id.write().await;
                let still_exists = cur_guard
                    .as_deref()
                    .is_some_and(|id| merged.iter().any(|c| c.id == id));
                if !still_exists {
                    *cur_guard = merged.first().map(|c| c.id.clone());
                }
                drop(cur_guard);

                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                *self.last_refreshed_at.write().await = Some(now);
                *self.live_discovery_error.write().await = None;
                Ok(count)
            }
            Err(e) => {
                *self.live_discovery_error.write().await = Some(e.clone());
                Err(e)
            }
        };

        *self.refreshing_channels.write().await = false;
        self.broadcast(app).await;
        result
    }
}

fn merge_channels(discovered: &[Channel], custom: &[CustomChannelConfig]) -> Vec<Channel> {
    let mut out = discovered.to_vec();
    for cfg in custom {
        let ch = channel_from_custom(cfg);
        if !out.iter().any(|existing| existing.id == ch.id) {
            out.push(ch);
        }
    }
    out
}

fn fast_random_index(len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let mut x = nanos ^ (nanos << 13);
    x ^= x >> 7;
    x ^= x << 17;
    (x as usize) % len
}

// ============================================================================
// Tauri Commands
// ============================================================================

#[tauri::command]
async fn get_player_snapshot(ctrl: State<'_, Arc<AppController>>) -> Result<PlayerSnapshot, String> {
    Ok(ctrl.snapshot().await)
}

#[tauri::command]
async fn select_channel(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
    channel_id: String,
) -> Result<(), String> {
    ctrl.inner().play_channel_by_id(&app, channel_id).await
}

#[tauri::command]
async fn toggle_play(app: AppHandle, ctrl: State<'_, Arc<AppController>>) -> Result<(), String> {
    ctrl.inner().toggle_play(&app).await
}

#[tauri::command]
async fn step_channel(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
    delta: isize,
) -> Result<(), String> {
    ctrl.inner().step_channel(&app, delta).await
}

#[tauri::command]
async fn random_channel(app: AppHandle, ctrl: State<'_, Arc<AppController>>) -> Result<(), String> {
    ctrl.inner().play_random_channel(&app).await
}

#[tauri::command]
async fn set_volume(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
    volume: f32,
) -> Result<(), String> {
    let clamped = volume.clamp(0.0, 1.0);
    ctrl.audio.set_volume(clamped);
    {
        let mut cfg = ctrl.config.write().await;
        cfg.volume = clamped;
        if clamped > 0.001 && cfg.muted {
            cfg.muted = false;
            ctrl.audio.set_muted(false);
        }
    }
    ctrl.save_config_snapshot().await;
    ctrl.broadcast(&app).await;
    Ok(())
}

#[tauri::command]
async fn toggle_mute(app: AppHandle, ctrl: State<'_, Arc<AppController>>) -> Result<(), String> {
    let new_muted = {
        let mut cfg = ctrl.config.write().await;
        cfg.muted = !cfg.muted;
        cfg.muted
    };
    ctrl.audio.set_muted(new_muted);
    ctrl.save_config_snapshot().await;
    ctrl.broadcast(&app).await;
    Ok(())
}

#[tauri::command]
async fn refresh_channels(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
) -> Result<usize, String> {
    ctrl.inner().refresh_live_channels(&app).await
}

#[tauri::command]
async fn set_always_on_top(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
    always_on_top: bool,
) -> Result<(), String> {
    ctrl.config.write().await.always_on_top = always_on_top;
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.set_always_on_top(always_on_top);
    }
    sync_drawer_always_on_top(&app, always_on_top);
    ctrl.save_config_snapshot().await;
    ctrl.broadcast(&app).await;
    Ok(())
}

#[tauri::command]
async fn set_mini_mode(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
    mini_mode: bool,
) -> Result<(), String> {
    ctrl.config.write().await.mini_mode = mini_mode;
    switch_mode_window_size(&app, mini_mode)?;
    ctrl.save_config_snapshot().await;
    ctrl.broadcast(&app).await;
    Ok(())
}

#[tauri::command]
fn get_drawer_state() -> DrawerStatePayload {
    current_drawer_state()
}

#[tauri::command]
async fn toggle_drawer(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
) -> Result<(), String> {
    if is_drawer_open() {
        request_close_drawer(&app);
        return Ok(());
    }
    let cfg = ctrl.config.read().await.clone();
    let ch_count = ctrl.channels.read().await.len();
    let has_err = ctrl.diagnostics.read().await.error.is_some();
    open_drawer_window(&app, &cfg, ch_count, has_err)
}

#[tauri::command]
fn close_drawer(app: AppHandle) {
    request_close_drawer(&app);
}

#[tauri::command]
fn close_drawer_immediate(app: AppHandle) {
    hide_drawer_immediately(&app);
}

#[tauri::command]
fn drawer_ready(app: AppHandle) {
    mark_drawer_ready(&app);
}

#[tauri::command]
fn commit_hide_drawer(app: AppHandle) {
    wm_commit_hide_drawer(&app);
}

#[tauri::command]
async fn finish_window_drag(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
) -> Result<(), String> {
    let snap = ctrl.config.read().await.edge_snap;
    if let Some(pos) = snap_and_get_position(&app, snap) {
        ctrl.config.write().await.window_position = Some(pos);
        ctrl.save_config_snapshot().await;
    }
    Ok(())
}

#[tauri::command]
async fn hide_to_tray(app: AppHandle, ctrl: State<'_, Arc<AppController>>) -> Result<(), String> {
    let destroy = ctrl.config.read().await.destroy_webview_on_hide;
    if let Some(pos) = hide_main_window(&app, destroy) {
        ctrl.config.write().await.window_position = Some(pos);
        ctrl.save_config_snapshot().await;
    }
    ctrl.broadcast(&app).await;
    Ok(())
}

#[tauri::command]
async fn open_settings(app: AppHandle) -> Result<(), String> {
    open_settings_window(&app)
}

#[tauri::command]
async fn close_settings(app: AppHandle) -> Result<(), String> {
    close_settings_window(&app);
    Ok(())
}

#[tauri::command]
fn get_audio_devices() -> Vec<AudioDeviceInfo> {
    list_output_devices()
}

#[tauri::command]
async fn update_settings(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
    new_config: AppConfig,
) -> Result<(), String> {
    let prev = ctrl.config.read().await.clone();

    let device_changed = prev.audio_device != new_config.audio_device;
    let proxy_changed =
        prev.proxy_mode != new_config.proxy_mode || prev.proxy_url != new_config.proxy_url;
    let network_or_quality_changed = proxy_changed
        || prev.audio_quality != new_config.audio_quality
        || prev.ytdlp_path != new_config.ytdlp_path;
    let always_on_top_changed = prev.always_on_top != new_config.always_on_top;

    // Validate & rebuild shared HTTP client before persisting if proxy settings changed
    if proxy_changed {
        ctrl.rebuild_http_client(&new_config.proxy_mode, &new_config.proxy_url)
            .await?;
    }

    let is_active = matches!(
        *ctrl.status.read().await,
        PlaybackStatus::Playing | PlaybackStatus::Buffering
    );
    // Clone current_channel_id in its own statement so read guard drops BEFORE play_channel_by_id!
    let active_ch_id = ctrl.current_channel_id.read().await.clone();

    if device_changed {
        // Stop old decoder first so no old-sample-rate PCM enters the new device ring buffer,
        // then switch transactionally (retaining old stream if new device fails!).
        if is_active {
            let _ = ctrl.audio.pause_or_stop(50).await;
        }
        if let Err(err) = ctrl
            .audio
            .switch_output_device(new_config.audio_device.clone(), false)
        {
            // Restore previous playback cleanly if switching device failed
            if is_active {
                if let Some(ch_id) = active_ch_id {
                    let _ = ctrl.inner().play_channel_by_id(&app, ch_id).await;
                }
            }
            return Err(err);
        }
    }

    // Commit updated configuration fields
    {
        let mut cfg = ctrl.config.write().await;
        cfg.auto_play_on_start = new_config.auto_play_on_start;
        cfg.always_on_top = new_config.always_on_top;
        cfg.opacity = new_config.opacity.clamp(0.45, 1.0);
        cfg.edge_snap = new_config.edge_snap;
        cfg.destroy_webview_on_hide = new_config.destroy_webview_on_hide;
        cfg.audio_device = new_config.audio_device.clone();
        cfg.crossfade_ms = new_config.crossfade_ms.min(800);
        cfg.prewarm_adjacent = new_config.prewarm_adjacent;
        cfg.audio_quality = new_config.audio_quality.clone();
        cfg.proxy_mode = new_config.proxy_mode.clone();
        cfg.proxy_url = new_config.proxy_url.clone();
        cfg.ytdlp_path = new_config.ytdlp_path.clone();
        cfg.auto_check_updates = new_config.auto_check_updates;
        cfg.auto_download_updates = new_config.auto_download_updates;
    }

    if always_on_top_changed {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.set_always_on_top(new_config.always_on_top);
        }
        sync_drawer_always_on_top(&app, new_config.always_on_top);
    }

    if network_or_quality_changed {
        ctrl.audio.cancel_prewarm();
        ctrl.audio.cache.clear().await;
    }

    ctrl.save_config_snapshot().await;

    if (device_changed || network_or_quality_changed) && is_active {
        if let Some(ch_id) = active_ch_id {
            let _ = ctrl.inner().play_channel_by_id(&app, ch_id).await;
        }
    } else {
        ctrl.broadcast(&app).await;
    }

    Ok(())
}

#[tauri::command]
async fn add_custom_channel(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
    input: AddCustomChannelInput,
) -> Result<Channel, String> {
    let title = input.title.trim().to_string();
    let source = input.source.trim().to_string();
    if title.is_empty() || source.is_empty() {
        return Err("频道名称和链接不能为空".to_string());
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let custom_cfg = CustomChannelConfig {
        id: format!("custom-{ts}"),
        title,
        source,
        tint: input.tint,
    };

    let ch = channel_from_custom(&custom_cfg);
    {
        let mut cfg = ctrl.config.write().await;
        cfg.custom_channels.push(custom_cfg);
    }
    let merged = merge_channels(
        &ctrl.discovered_channels.read().await,
        &ctrl.config.read().await.custom_channels,
    );
    *ctrl.channels.write().await = merged;

    ctrl.save_config_snapshot().await;
    ctrl.broadcast(&app).await;
    Ok(ch)
}

#[tauri::command]
async fn remove_custom_channel(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
    channel_id: String,
) -> Result<(), String> {
    {
        let mut cfg = ctrl.config.write().await;
        cfg.custom_channels.retain(|c| c.id != channel_id);
    }
    let merged = merge_channels(
        &ctrl.discovered_channels.read().await,
        &ctrl.config.read().await.custom_channels,
    );
    *ctrl.channels.write().await = merged.clone();

    let is_removing_current =
        ctrl.current_channel_id.read().await.as_deref() == Some(channel_id.as_str());
    if is_removing_current {
        ctrl.inner().pause(&app).await;
        *ctrl.current_channel_id.write().await = merged.first().map(|c| c.id.clone());
    }

    ctrl.save_config_snapshot().await;
    ctrl.broadcast(&app).await;
    Ok(())
}

#[tauri::command]
async fn test_network_connection(
    proxy_mode: ProxyMode,
    proxy_url: String,
) -> Result<ProxyTestResult, String> {
    let client = build_http_client(&proxy_mode, &proxy_url, 10)?;
    let start = std::time::Instant::now();
    match client
        .head("https://www.youtube.com/generate_204")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    {
        Ok(resp) => {
            let ms = start.elapsed().as_millis() as u64;
            Ok(ProxyTestResult {
                ok: resp.status().is_success() || resp.status().as_u16() == 204,
                latency_ms: ms,
                message: format!("连接成功 (HTTP {}, {ms} ms)", resp.status().as_u16()),
            })
        }
        Err(e) => Ok(ProxyTestResult {
            ok: false,
            latency_ms: start.elapsed().as_millis() as u64,
            message: format!("连接失败: {e}"),
        }),
    }
}

#[tauri::command]
async fn get_update_info(ctrl: State<'_, Arc<AppController>>) -> Result<UpdateInfo, String> {
    Ok(ctrl.updater.snapshot().await)
}

#[tauri::command]
async fn check_for_updates(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
) -> Result<UpdateInfo, String> {
    let (proxy_mode, proxy_url, auto_dl) = {
        let cfg = ctrl.config.read().await;
        (
            cfg.proxy_mode.clone(),
            cfg.proxy_url.clone(),
            cfg.auto_download_updates,
        )
    };
    let res = ctrl
        .updater
        .check_for_updates(&app, &proxy_mode, &proxy_url, false, auto_dl)
        .await;
    ctrl.broadcast(&app).await;
    res
}

#[tauri::command]
async fn install_available_update(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
) -> Result<(), String> {
    let (proxy_mode, proxy_url) = {
        let cfg = ctrl.config.read().await;
        (cfg.proxy_mode.clone(), cfg.proxy_url.clone())
    };
    let ctrl_ref = ctrl.inner().clone();
    ctrl.updater
        .download_and_install(&app, &proxy_mode, &proxy_url, || async move {
            ctrl_ref.audio.cancel_prewarm();
            let _ = ctrl_ref.audio.pause_or_stop(50).await;
            ctrl_ref.save_config_snapshot().await;
        })
        .await
}

#[tauri::command]
fn open_release_page() -> Result<(), String> {
    open_releases_page()
}

// ============================================================================
// Application Entry Point
// ============================================================================

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let config_dir = app
                .path()
                .app_config_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("lofi-girl-player"));
            let config_path = config_dir.join("config.json");

            let controller = Arc::new(AppController::new(config_path));
            app.manage(controller.clone());

            let initial_cfg =
                tauri::async_runtime::block_on(async { controller.config.read().await.clone() });
            let initial_channels =
                tauri::async_runtime::block_on(async { controller.channels.read().await.clone() });
            let initial_id = tauri::async_runtime::block_on(async {
                controller.current_channel_id.read().await.clone()
            });

            // 1. Create floating player window at remembered position/size
            if let Err(e) = create_or_show_main_window(app.handle(), &initial_cfg) {
                log::error!("Failed to create main window: {e}");
            }

            // 2. Initialize system tray icon & dynamic menu
            let ctrl_for_menu = controller.clone();
            let ctrl_for_click = controller.clone();
            if let Err(e) = setup_tray(
                app.handle(),
                &initial_channels,
                initial_id.as_deref(),
                &PlaybackStatus::Paused,
                true,
                initial_cfg.mini_mode,
                move |app_handle, menu_id| {
                    let ctrl = ctrl_for_menu.clone();
                    let app_h = app_handle.clone();
                    tauri::async_runtime::spawn(async move {
                        handle_tray_action(&app_h, &ctrl, &menu_id).await;
                    });
                },
                move |app_handle| {
                    let ctrl = ctrl_for_click.clone();
                    let app_h = app_handle.clone();
                    tauri::async_runtime::spawn(async move {
                        toggle_main_window_visibility(&app_h, &ctrl).await;
                    });
                },
            ) {
                log::error!("Failed to setup tray: {e}");
            }

            // 3. Start system media controls (Win SMTC / macOS Now Playing / Linux MPRIS)
            let (mc_tx, mut mc_rx) = tokio::sync::mpsc::unbounded_channel::<MediaCommand>();
            if let Some(mc) = MediaControlsController::start(mc_tx) {
                if let Some(ch) = initial_id
                    .as_deref()
                    .and_then(|id| initial_channels.iter().find(|c| c.id == id))
                    .or_else(|| initial_channels.first())
                {
                    mc.update_metadata(
                        ch.title.clone(),
                        ch.subtitle.clone(),
                        ch.thumbnail_url.clone(),
                    );
                    mc.update_playback(false, false);
                }
                if let Ok(mut guard) = controller.media_controls.lock() {
                    *guard = Some(mc);
                }
            }

            let ctrl_for_mc = controller.clone();
            let app_for_mc = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                while let Some(cmd) = mc_rx.recv().await {
                    match cmd {
                        MediaCommand::Play => {
                            let st = ctrl_for_mc.status.read().await.clone();
                            if !matches!(st, PlaybackStatus::Playing | PlaybackStatus::Buffering) {
                                let _ = ctrl_for_mc.toggle_play(&app_for_mc).await;
                            }
                        }
                        MediaCommand::Pause | MediaCommand::Stop => {
                            ctrl_for_mc.pause(&app_for_mc).await;
                        }
                        MediaCommand::Toggle => {
                            let _ = ctrl_for_mc.toggle_play(&app_for_mc).await;
                        }
                        MediaCommand::Next => {
                            let _ = ctrl_for_mc.step_channel(&app_for_mc, 1).await;
                        }
                        MediaCommand::Previous => {
                            let _ = ctrl_for_mc.step_channel(&app_for_mc, -1).await;
                        }
                    }
                }
            });

            // 4. Async startup discovery of @LofiGirl live streams + smart auto-resume/random fallback
            let ctrl_for_boot = controller.clone();
            let app_for_boot = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let saved_last = ctrl_for_boot.config.read().await.last_channel_id.clone();
                let auto_play = ctrl_for_boot.config.read().await.auto_play_on_start;

                let _ = ctrl_for_boot.refresh_live_channels(&app_for_boot).await;

                // Never override a channel or playback action the user already initiated during discovery!
                if ctrl_for_boot.user_interacted.load(Ordering::Acquire) {
                    return;
                }

                let list = ctrl_for_boot.channels.read().await.clone();
                if list.is_empty() {
                    return;
                }

                // Determine startup target: last played channel if still live, else random live channel!
                let target_id = match saved_last {
                    Some(ref id) if list.iter().any(|c| &c.id == id) => id.clone(),
                    _ => {
                        let idx = fast_random_index(list.len());
                        list[idx].id.clone()
                    }
                };

                *ctrl_for_boot.current_channel_id.write().await = Some(target_id.clone());
                ctrl_for_boot.broadcast(&app_for_boot).await;

                if auto_play {
                    let _ = ctrl_for_boot
                        .play_channel_by_id(&app_for_boot, target_id)
                        .await;
                } else {
                    // Stay paused cleanly, but prewarm selected channel so pressing Play is instant!
                    let cfg = ctrl_for_boot.config.read().await.clone();
                    let client = ctrl_for_boot.shared_http_client().await;
                    if let Some(ch) = list.into_iter().find(|c| c.id == target_id) {
                        ctrl_for_boot.audio.prewarm_channels(vec![ch], client, cfg);
                    }
                }
            });

            // 5. Silent one-shot background update check 6s after startup (zero idle RAM once done)
            let ctrl_for_upd = controller.clone();
            let app_for_upd = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                let (enabled, auto_dl, proxy_mode, proxy_url) = {
                    let cfg = ctrl_for_upd.config.read().await;
                    (
                        cfg.auto_check_updates,
                        cfg.auto_download_updates,
                        cfg.proxy_mode.clone(),
                        cfg.proxy_url.clone(),
                    )
                };
                if !enabled {
                    return;
                }
                if let Ok(info) = ctrl_for_upd
                    .updater
                    .check_for_updates(&app_for_upd, &proxy_mode, &proxy_url, true, auto_dl)
                    .await
                {
                    if matches!(
                        info.status,
                        UpdateStateKind::Available | UpdateStateKind::Ready
                    ) {
                        ctrl_for_upd.broadcast(&app_for_upd).await;
                    }
                }
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            let label = window.label();
            if label == "drawer" {
                match event {
                    tauri::WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        request_close_drawer(window.app_handle());
                    }
                    // Dismiss channel popover cleanly when user clicks outside BOTH `drawer` and `main`
                    tauri::WindowEvent::Focused(false) => {
                        let app = window.app_handle().clone();
                        tauri::async_runtime::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(95)).await;
                            if !is_drawer_open() {
                                return;
                            }
                            let drawer_focused = app
                                .get_webview_window("drawer")
                                .and_then(|w| w.is_focused().ok())
                                .unwrap_or(false);
                            let main_focused = app
                                .get_webview_window("main")
                                .and_then(|w| w.is_focused().ok())
                                .unwrap_or(false);
                            if !drawer_focused && !main_focused {
                                request_close_drawer(&app);
                            }
                        });
                    }
                    _ => {}
                }
                return;
            }

            if label != "main" {
                return;
            }
            match event {
                // Dismiss open channel popover when focus leaves BOTH `main` and `drawer`
                tauri::WindowEvent::Focused(false) => {
                    if is_drawer_open() {
                        let app = window.app_handle().clone();
                        tauri::async_runtime::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(95)).await;
                            if !is_drawer_open() {
                                return;
                            }
                            let drawer_focused = app
                                .get_webview_window("drawer")
                                .and_then(|w| w.is_focused().ok())
                                .unwrap_or(false);
                            let main_focused = app
                                .get_webview_window("main")
                                .and_then(|w| w.is_focused().ok())
                                .unwrap_or(false);
                            if !drawer_focused && !main_focused {
                                request_close_drawer(&app);
                            }
                        });
                    }
                }
                // Keep app running silently in tray if main window is closed
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let app = window.app_handle().clone();
                    if let Some(ctrl) = app.try_state::<Arc<AppController>>() {
                        let ctrl = ctrl.inner().clone();
                        tauri::async_runtime::spawn(async move {
                            let destroy = ctrl.config.read().await.destroy_webview_on_hide;
                            if let Some(pos) = hide_main_window(&app, destroy) {
                                ctrl.config.write().await.window_position = Some(pos);
                                ctrl.save_config_snapshot().await;
                            }
                            ctrl.broadcast(&app).await;
                        });
                    }
                }
                // Detect real user drag completion reliably on Windows/macOS/Linux
                // (`startDragging()` resolves when drag starts, not when the user releases the mouse!)
                tauri::WindowEvent::Moved(_) => {
                    if is_programmatic_move_active() {
                        return;
                    }
                    let app = window.app_handle().clone();
                    // Dismiss channel popover immediately so it never floats detached during drags
                    hide_drawer_immediately(&app);
                    if let Some(ctrl) = app.try_state::<Arc<AppController>>() {
                        let ctrl = ctrl.inner().clone();
                        let seq = ctrl.drag_move_seq.fetch_add(1, Ordering::AcqRel) + 1;
                        tauri::async_runtime::spawn(async move {
                            loop {
                                tokio::time::sleep(std::time::Duration::from_millis(85)).await;
                                if ctrl.drag_move_seq.load(Ordering::Acquire) != seq {
                                    return;
                                }
                                if !is_left_mouse_button_down() {
                                    break;
                                }
                            }
                            if ctrl.drag_move_seq.load(Ordering::Acquire) != seq
                                || is_programmatic_move_active()
                            {
                                return;
                            }
                            let snap = ctrl.config.read().await.edge_snap;
                            if let Some(pos) = snap_and_get_position(&app, snap) {
                                ctrl.config.write().await.window_position = Some(pos);
                                ctrl.save_config_snapshot().await;
                            }
                        });
                    }
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_player_snapshot,
            select_channel,
            toggle_play,
            step_channel,
            random_channel,
            set_volume,
            toggle_mute,
            refresh_channels,
            set_always_on_top,
            set_mini_mode,
            get_drawer_state,
            toggle_drawer,
            close_drawer,
            close_drawer_immediate,
            drawer_ready,
            commit_hide_drawer,
            finish_window_drag,
            hide_to_tray,
            open_settings,
            close_settings,
            get_audio_devices,
            update_settings,
            add_custom_channel,
            remove_custom_channel,
            test_network_connection,
            get_update_info,
            check_for_updates,
            install_available_update,
            open_release_page,
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Lofi Girl Player")
        .run(|_app_handle, event| {
            // Keep Rust background audio & tray alive even when 0 WebViews are open!
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        });
}

async fn toggle_main_window_visibility(app: &AppHandle, ctrl: &Arc<AppController>) {
    if is_main_window_visible(app) {
        let destroy = ctrl.config.read().await.destroy_webview_on_hide;
        if let Some(pos) = hide_main_window(app, destroy) {
            ctrl.config.write().await.window_position = Some(pos);
            ctrl.save_config_snapshot().await;
        }
    } else {
        let cfg = ctrl.config.read().await.clone();
        let _ = create_or_show_main_window(app, &cfg);
    }
    ctrl.broadcast(app).await;
}

async fn handle_tray_action(app: &AppHandle, ctrl: &Arc<AppController>, menu_id: &str) {
    if let Some(ch_id) = menu_id.strip_prefix("ch:") {
        let _ = ctrl.play_channel_by_id(app, ch_id.to_string()).await;
        return;
    }

    match menu_id {
        "toggle_play" => {
            let _ = ctrl.toggle_play(app).await;
        }
        "next_ch" => {
            let _ = ctrl.step_channel(app, 1).await;
        }
        "prev_ch" => {
            let _ = ctrl.step_channel(app, -1).await;
        }
        "random_ch" => {
            let _ = ctrl.play_random_channel(app).await;
        }
        "toggle_window" => {
            toggle_main_window_visibility(app, ctrl).await;
        }
        "toggle_mini" => {
            let next_mini = {
                let mut cfg = ctrl.config.write().await;
                cfg.mini_mode = !cfg.mini_mode;
                cfg.mini_mode
            };
            let _ = switch_mode_window_size(app, next_mini);
            ctrl.save_config_snapshot().await;
            ctrl.broadcast(app).await;
        }
        "update_now" | "open_settings" => {
            let _ = open_settings_window(app);
        }
        "quit" => {
            ctrl.audio.cancel_prewarm();
            let _ = ctrl.audio.pause_or_stop(80).await;
            app.exit(0);
        }
        _ => {}
    }
}
