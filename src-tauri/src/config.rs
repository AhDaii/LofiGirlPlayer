use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static CONFIG_SAVE_LOCK: Mutex<()> = Mutex::new(());
static CONFIG_SAVE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub enum YtdlpProxy {
    /// Inherit system/environment proxy.
    System,
    /// Explicitly disable proxy (`--proxy ""`).
    Disable,
    /// Explicit custom proxy URL.
    Custom(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    System,
    None,
    Custom,
}

impl Default for ProxyMode {
    fn default() -> Self {
        Self::System
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioQuality {
    High,
    DataSaver,
}

impl Default for AudioQuality {
    fn default() -> Self {
        Self::High
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomChannelConfig {
    pub id: String,
    pub title: String,
    pub source: String, // YouTube video ID / URL or direct stream URL
    #[serde(default)]
    pub tint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowPosition {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub last_channel_id: Option<String>,
    /// Default false (paused on startup); when enabled, auto-resumes last channel
    /// and picks a random live channel if the last one is offline.
    #[serde(default)]
    pub auto_play_on_start: bool,
    #[serde(default = "default_true")]
    pub always_on_top: bool,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default = "default_true")]
    pub edge_snap: bool,
    #[serde(default)]
    pub mini_mode: bool,
    #[serde(default)]
    pub window_position: Option<WindowPosition>,
    /// Destroy floating player WebView when hidden to tray for ultra-low RAM playback.
    #[serde(default = "default_true")]
    pub destroy_webview_on_hide: bool,
    /// Optional explicit output device name; None = follow system default.
    #[serde(default)]
    pub audio_device: Option<String>,
    /// Crossfade duration in milliseconds when switching channels.
    #[serde(default = "default_crossfade_ms")]
    pub crossfade_ms: u32,
    /// Pre-resolve adjacent channels' stream URLs in background for instant switching.
    #[serde(default = "default_true")]
    pub prewarm_adjacent: bool,
    #[serde(default)]
    pub audio_quality: AudioQuality,
    #[serde(default)]
    pub proxy_mode: ProxyMode,
    #[serde(default)]
    pub proxy_url: String,
    #[serde(default)]
    pub ytdlp_path: String,
    #[serde(default)]
    pub custom_channels: Vec<CustomChannelConfig>,
    /// Silently check GitHub Releases for new versions after startup.
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    /// Automatically download signed update packages in the background when a new version is found.
    #[serde(default)]
    pub auto_download_updates: bool,
}

fn default_volume() -> f32 {
    0.72
}

fn default_true() -> bool {
    true
}

fn default_opacity() -> f32 {
    0.96
}

fn default_crossfade_ms() -> u32 {
    320
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            volume: default_volume(),
            muted: false,
            last_channel_id: None,
            auto_play_on_start: false,
            always_on_top: true,
            opacity: default_opacity(),
            edge_snap: true,
            mini_mode: false,
            window_position: None,
            destroy_webview_on_hide: true,
            audio_device: None,
            crossfade_ms: default_crossfade_ms(),
            prewarm_adjacent: true,
            audio_quality: AudioQuality::High,
            proxy_mode: ProxyMode::System,
            proxy_url: String::new(),
            ytdlp_path: String::new(),
            custom_channels: Vec::new(),
            auto_check_updates: true,
            auto_download_updates: false,
        }
    }
}

impl AppConfig {
    pub fn load(config_path: &PathBuf) -> Self {
        match fs::read_to_string(config_path) {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn ytdlp_proxy(&self) -> YtdlpProxy {
        match self.proxy_mode {
            ProxyMode::System => YtdlpProxy::System,
            ProxyMode::None => YtdlpProxy::Disable,
            ProxyMode::Custom => {
                let trimmed = self.proxy_url.trim();
                if trimmed.is_empty() {
                    YtdlpProxy::System
                } else {
                    YtdlpProxy::Custom(trimmed.to_string())
                }
            }
        }
    }

    pub fn save(&self, config_path: &PathBuf) -> Result<(), String> {
        let _guard = CONFIG_SAVE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(parent) = config_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed to create config dir: {e}"))?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize config: {e}"))?;

        let seq = CONFIG_SAVE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp_path = config_path.with_extension(format!("json.{pid}.{seq}.tmp"));

        fs::write(&tmp_path, &json).map_err(|e| format!("Failed to write temp config: {e}"))?;

        // Try atomic rename first (works directly on POSIX and when target doesn't exist on Windows).
        // On Windows where renaming over an existing file returns AlreadyExists/PermissionDenied,
        // write into the target in-place ONLY AFTER temp write succeeded, never unlinking a valid file!
        if let Err(_rename_err) = fs::rename(&tmp_path, config_path) {
            let copy_res = fs::copy(&tmp_path, config_path);
            let _ = fs::remove_file(&tmp_path);
            copy_res.map_err(|e| format!("Failed to commit config: {e}"))?;
        }
        Ok(())
    }
}

/// Build a persistent pooled reqwest::Client tuned for low-latency streaming & 24/7 radio playback.
/// Uses `read_timeout` (resets on every received chunk) rather than a whole-body timeout so continuous
/// progressive audio streams can play indefinitely while stalled sockets fail fast.
pub fn build_http_client(
    proxy_mode: &ProxyMode,
    proxy_url: &str,
    read_timeout_secs: u64,
) -> Result<reqwest::Client, String> {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let mut builder = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(8))
        .read_timeout(std::time::Duration::from_secs(read_timeout_secs.max(10)))
        .tcp_nodelay(true)
        .tcp_keepalive(std::time::Duration::from_secs(30))
        .pool_idle_timeout(std::time::Duration::from_secs(90))
        .pool_max_idle_per_host(6)
        .http2_keep_alive_interval(std::time::Duration::from_secs(20))
        .http2_keep_alive_timeout(std::time::Duration::from_secs(10))
        .http2_keep_alive_while_idle(true);

    match proxy_mode {
        ProxyMode::System => {
            // reqwest uses system/env proxy by default
        }
        ProxyMode::None => {
            builder = builder.no_proxy();
        }
        ProxyMode::Custom => {
            let trimmed = proxy_url.trim();
            if !trimmed.is_empty() {
                let proxy = reqwest::Proxy::all(trimmed)
                    .map_err(|e| format!("无效的代理地址 '{trimmed}': {e}"))?;
                builder = builder.proxy(proxy);
            }
        }
    }

    builder
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))
}
