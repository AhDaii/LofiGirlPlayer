use crate::config::ProxyMode;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Url};
use tauri_plugin_updater::{Update, Updater, UpdaterExt};
use tokio::sync::{Mutex, RwLock};

pub const RELEASES_PAGE_URL: &str = "https://github.com/AhDaii/LofiGirlPlayer/releases/latest";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStateKind {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Ready,
    Installing,
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub status: UpdateStateKind,
    pub latest_version: Option<String>,
    pub release_notes: Option<String>,
    pub published_at: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub error: Option<String>,
    pub checked_at: Option<u64>,
}

impl Default for UpdateInfo {
    fn default() -> Self {
        Self {
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            status: UpdateStateKind::Idle,
            latest_version: None,
            release_notes: None,
            published_at: None,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
            checked_at: None,
        }
    }
}

struct StagedUpdate {
    update: Update,
    downloaded_file: Option<PathBuf>,
}

impl Drop for StagedUpdate {
    fn drop(&mut self) {
        if let Some(ref path) = self.downloaded_file {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub struct UpdateManager {
    state: RwLock<UpdateInfo>,
    staged: Mutex<Option<StagedUpdate>>,
    op_lock: Mutex<()>,
}

impl Default for UpdateManager {
    fn default() -> Self {
        Self {
            state: RwLock::new(UpdateInfo::default()),
            staged: Mutex::new(None),
            op_lock: Mutex::new(()),
        }
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn format_updater_error(err: &str) -> String {
    let lower = err.to_lowercase();
    if lower.contains("404") || lower.contains("not found") {
        "当前 Release 尚未包含签名更新清单 (latest.json)，可稍后再试或前往 Release 页面下载".to_string()
    } else if lower.contains("signature") || lower.contains("minisign") {
        format!("更新包签名校验失败，已中止安装 ({err})")
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "连接 GitHub 检查更新超时，请检查网络或代理设置".to_string()
    } else if lower.contains("dns") || lower.contains("connect") || lower.contains("network") {
        "无法连接到 GitHub 更新源，请检查网络或代理配置".to_string()
    } else {
        format!("更新失败: {err}")
    }
}

fn build_updater(
    app: &AppHandle,
    proxy_mode: &ProxyMode,
    proxy_url: &str,
) -> Result<Updater, String> {
    let mut builder = app.updater_builder().timeout(Duration::from_secs(20));

    match proxy_mode {
        ProxyMode::System => {
            // tauri-plugin-updater enables reqwest/system-proxy by default
        }
        ProxyMode::None => {
            builder = builder.no_proxy();
        }
        ProxyMode::Custom => {
            let trimmed = proxy_url.trim();
            if !trimmed.is_empty() {
                let parsed = Url::parse(trimmed)
                    .map_err(|e| format!("自定义代理地址格式无效 '{trimmed}': {e}"))?;
                builder = builder.proxy(parsed);
            }
        }
    }

    builder
        .build()
        .map_err(|e| format!("初始化更新引擎失败: {e}"))
}

impl UpdateManager {
    pub async fn snapshot(&self) -> UpdateInfo {
        self.state.read().await.clone()
    }

    async fn emit_state(&self, app: &AppHandle) {
        let snap = self.state.read().await.clone();
        let _ = app.emit("update-state", &snap);
    }

    /// Check GitHub Releases (`latest.json`) for a newer signed version.
    /// If `auto_download` is enabled and a new version is found, downloads & verifies the package
    /// into a temporary file (0 MB resident RAM) and transitions state to `Ready`.
    pub async fn check_for_updates(
        &self,
        app: &AppHandle,
        proxy_mode: &ProxyMode,
        proxy_url: &str,
        silent: bool,
        auto_download: bool,
    ) -> Result<UpdateInfo, String> {
        let Ok(_op_guard) = self.op_lock.try_lock() else {
            return Ok(self.snapshot().await);
        };

        if !silent {
            {
                let mut st = self.state.write().await;
                st.status = UpdateStateKind::Checking;
                st.error = None;
            }
            self.emit_state(app).await;
        }

        let updater = match build_updater(app, proxy_mode, proxy_url) {
            Ok(u) => u,
            Err(err) => {
                if !silent {
                    {
                        let mut st = self.state.write().await;
                        st.status = UpdateStateKind::Error;
                        st.error = Some(err.clone());
                        st.checked_at = Some(now_unix_secs());
                    }
                    self.emit_state(app).await;
                }
                return Err(err);
            }
        };

        match updater.check().await {
            Ok(Some(update)) => {
                let latest_ver = update.version.clone();
                let notes = update.body.clone();
                let published = update.date.map(|d| d.to_string());

                // Check if we already downloaded & staged this exact version
                let already_ready = {
                    let guard = self.staged.lock().await;
                    guard.as_ref().is_some_and(|s| {
                        s.update.version == latest_ver
                            && s.downloaded_file
                                .as_ref()
                                .is_some_and(|p| p.exists())
                    })
                };

                if already_ready {
                    {
                        let mut st = self.state.write().await;
                        st.status = UpdateStateKind::Ready;
                        st.latest_version = Some(latest_ver);
                        st.release_notes = notes;
                        st.published_at = published;
                        st.error = None;
                        st.checked_at = Some(now_unix_secs());
                    }
                    self.emit_state(app).await;
                    return Ok(self.snapshot().await);
                }

                *self.staged.lock().await = Some(StagedUpdate {
                    update,
                    downloaded_file: None,
                });

                {
                    let mut st = self.state.write().await;
                    st.status = UpdateStateKind::Available;
                    st.latest_version = Some(latest_ver);
                    st.release_notes = notes;
                    st.published_at = published;
                    st.downloaded_bytes = 0;
                    st.total_bytes = None;
                    st.error = None;
                    st.checked_at = Some(now_unix_secs());
                }
                self.emit_state(app).await;

                if auto_download {
                    let _ = self.download_staged_to_disk(app).await;
                }

                Ok(self.snapshot().await)
            }
            Ok(None) => {
                *self.staged.lock().await = None;
                {
                    let mut st = self.state.write().await;
                    st.status = if silent && st.status == UpdateStateKind::Idle {
                        UpdateStateKind::Idle
                    } else {
                        UpdateStateKind::UpToDate
                    };
                    st.latest_version = None;
                    st.release_notes = None;
                    st.published_at = None;
                    st.downloaded_bytes = 0;
                    st.total_bytes = None;
                    st.error = None;
                    st.checked_at = Some(now_unix_secs());
                }
                self.emit_state(app).await;
                Ok(self.snapshot().await)
            }
            Err(e) => {
                let friendly = format_updater_error(&e.to_string());
                if !silent {
                    {
                        let mut st = self.state.write().await;
                        st.status = UpdateStateKind::Error;
                        st.error = Some(friendly.clone());
                        st.checked_at = Some(now_unix_secs());
                    }
                    self.emit_state(app).await;
                }
                Err(friendly)
            }
        }
    }

    async fn download_staged_to_disk(&self, app: &AppHandle) -> Result<PathBuf, String> {
        let mut staged_guard = self.staged.lock().await;
        let staged = staged_guard
            .as_mut()
            .ok_or_else(|| "当前没有可下载的更新".to_string())?;

        if let Some(ref existing) = staged.downloaded_file {
            if existing.exists() {
                return Ok(existing.clone());
            }
        }

        {
            let mut st = self.state.write().await;
            st.status = UpdateStateKind::Downloading;
            st.downloaded_bytes = 0;
            st.total_bytes = None;
            st.error = None;
        }
        self.emit_state(app).await;

        let downloaded = Arc::new(AtomicU64::new(0));
        let downloaded_cb = downloaded.clone();
        let last_emit = Arc::new(std::sync::Mutex::new(
            Instant::now() - Duration::from_secs(1),
        ));
        let last_emit_cb = last_emit.clone();
        let app_cb = app.clone();
        let base_info = self.state.read().await.clone();

        let bytes = match staged
            .update
            .download(
                move |chunk_len, content_len| {
                    let total_dl =
                        downloaded_cb.fetch_add(chunk_len as u64, Ordering::Relaxed) + chunk_len as u64;
                    let should_emit = last_emit_cb
                        .lock()
                        .map(|mut t| {
                            if t.elapsed() >= Duration::from_millis(85) {
                                *t = Instant::now();
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if should_emit {
                        let mut prog = base_info.clone();
                        prog.status = UpdateStateKind::Downloading;
                        prog.downloaded_bytes = total_dl;
                        prog.total_bytes = content_len;
                        let _ = app_cb.emit("update-state", &prog);
                    }
                },
                || {},
            )
            .await
        {
            Ok(b) => b,
            Err(e) => {
                let friendly = format_updater_error(&e.to_string());
                {
                    let mut st = self.state.write().await;
                    st.status = UpdateStateKind::Error;
                    st.error = Some(friendly.clone());
                }
                self.emit_state(app).await;
                return Err(friendly);
            }
        };

        let ver_safe: String = staged
            .update
            .version
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
            .collect();
        let temp_path = std::env::temp_dir().join(format!(
            "lofi-girl-player-update-{}-{}.pkg",
            ver_safe,
            std::process::id()
        ));
        std::fs::write(&temp_path, &bytes).map_err(|e| format!("暂存更新文件失败: {e}"))?;

        let final_len = bytes.len() as u64;
        staged.downloaded_file = Some(temp_path.clone());

        {
            let mut st = self.state.write().await;
            st.status = UpdateStateKind::Ready;
            st.downloaded_bytes = final_len;
            st.total_bytes = Some(final_len);
            st.error = None;
        }
        self.emit_state(app).await;

        Ok(temp_path)
    }

    /// Download (if not already staged) and install the verified update, invoking `before_install`
    /// right before launching the OS installer / restarting the app.
    pub async fn download_and_install<F, Fut>(
        &self,
        app: &AppHandle,
        proxy_mode: &ProxyMode,
        proxy_url: &str,
        before_install: F,
    ) -> Result<(), String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let Ok(_op_guard) = self.op_lock.try_lock() else {
            return Err("更新任务正在进行中，请稍候".to_string());
        };

        // Ensure we have a staged update metadata handle
        let needs_check = self.staged.lock().await.is_none();
        if needs_check {
            let updater = build_updater(app, proxy_mode, proxy_url)?;
            match updater.check().await {
                Ok(Some(update)) => {
                    let latest_ver = update.version.clone();
                    let notes = update.body.clone();
                    let published = update.date.map(|d| d.to_string());
                    *self.staged.lock().await = Some(StagedUpdate {
                        update,
                        downloaded_file: None,
                    });
                    {
                        let mut st = self.state.write().await;
                        st.status = UpdateStateKind::Available;
                        st.latest_version = Some(latest_ver);
                        st.release_notes = notes;
                        st.published_at = published;
                        st.error = None;
                    }
                    self.emit_state(app).await;
                }
                Ok(None) => {
                    {
                        let mut st = self.state.write().await;
                        st.status = UpdateStateKind::UpToDate;
                        st.error = None;
                    }
                    self.emit_state(app).await;
                    return Ok(());
                }
                Err(e) => {
                    let friendly = format_updater_error(&e.to_string());
                    {
                        let mut st = self.state.write().await;
                        st.status = UpdateStateKind::Error;
                        st.error = Some(friendly.clone());
                    }
                    self.emit_state(app).await;
                    return Err(friendly);
                }
            }
        }

        // Download & verify Ed25519 signature (or reuse already-staged temp file)
        let pkg_path = self.download_staged_to_disk(app).await?;
        let bytes = std::fs::read(&pkg_path).map_err(|e| format!("读取已下载更新包失败: {e}"))?;

        {
            let mut st = self.state.write().await;
            st.status = UpdateStateKind::Installing;
            st.error = None;
        }
        self.emit_state(app).await;

        // Gracefully fade out & pause audio and flush config before replacing binary / restarting
        before_install().await;

        let install_res = {
            let guard = self.staged.lock().await;
            let staged = guard
                .as_ref()
                .ok_or_else(|| "更新包状态已失效，请重新检查更新".to_string())?;
            staged.update.install(&bytes)
        };

        match install_res {
            Ok(()) => {
                // Clean up staged temp file before restart
                *self.staged.lock().await = None;
                // On Windows, `install()` already launches the installer and exits the app cleanly;
                // on macOS / Linux, relaunch explicitly to boot into the newly installed binary.
                #[cfg(not(target_os = "windows"))]
                {
                    app.restart();
                }
                #[cfg(target_os = "windows")]
                {
                    Ok(())
                }
            }
            Err(e) => {
                let friendly = format_updater_error(&e.to_string());
                {
                    let mut st = self.state.write().await;
                    st.status = UpdateStateKind::Error;
                    st.error = Some(friendly.clone());
                }
                self.emit_state(app).await;
                Err(friendly)
            }
        }
    }
}

/// Open the GitHub Releases page in the user's default browser without pulling extra plugin crates.
pub fn open_releases_page() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", RELEASES_PAGE_URL])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("打开浏览器失败: {e}"))?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(RELEASES_PAGE_URL)
            .spawn()
            .map_err(|e| format!("打开浏览器失败: {e}"))?;
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(RELEASES_PAGE_URL)
            .spawn()
            .map_err(|e| format!("打开浏览器失败: {e}"))?;
        return Ok(());
    }
}
