use crate::config::{AudioQuality, YtdlpProxy};
use crate::youtube::discovery::extract_balanced_json_object;
use crate::youtube::Channel;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

const INNERTUBE_PLAYER_URL: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
const INNERTUBE_VISITOR_URL: &str =
    "https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false";

pub const ANDROID_VR_USER_AGENT: &str =
    "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip";
pub const IOS_USER_AGENT: &str =
    "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iPhone OS 18_3_2 like Mac OS X)";
const ANDROID_USER_AGENT: &str =
    "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip";
const WEB_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36";

const VISITOR_DATA_TTL: Duration = Duration::from_secs(25 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResolveStrategy {
    Direct,
    AndroidVr,
    Ios,
    Android,
    WebWatch,
    Ytdlp,
}

#[derive(Debug, Clone)]
pub enum StreamKind {
    /// YouTube Live segmented fMP4 stream (`url&sq=N`) — native pure-Rust fast path.
    YoutubeLiveFmp4 {
        base_url: String,
        target_duration_sec: u64,
    },
    /// HLS playlist (.m3u8) — e.g. from InnerTube HLS, yt-dlp, or custom live radio.
    HlsPlaylist {
        playlist_url: String,
    },
    /// Continuous progressive HTTP audio stream (Icecast / MP3 / AAC / OGG / VOD).
    Progressive {
        url: String,
    },
}

#[derive(Debug, Clone)]
pub struct ResolvedStream {
    pub kind: StreamKind,
    pub strategy: ResolveStrategy,
    pub user_agent: String,
    pub bitrate_kbps: u32,
    pub codec_label: String,
    pub resolved_at: Instant,
    pub expires_in: Duration,
}

impl ResolvedStream {
    pub fn is_fresh(&self) -> bool {
        // Refresh proactively 15 minutes before YouTube URL expiry (or after 30 min in cache)
        let max_cache = Duration::from_secs(30 * 60);
        let safe_exp = self.expires_in.saturating_sub(Duration::from_secs(15 * 60));
        self.resolved_at.elapsed() < max_cache.min(safe_exp.max(Duration::from_secs(120)))
    }
}

static VISITOR_DATA_CACHE: OnceLock<RwLock<Option<(String, Instant)>>> = OnceLock::new();

fn visitor_cache() -> &'static RwLock<Option<(String, Instant)>> {
    VISITOR_DATA_CACHE.get_or_init(|| RwLock::new(None))
}

/// Clear cached YouTube `visitorData` (called on HTTP 403 recovery or proxy/network change).
pub async fn invalidate_visitor_data() {
    *visitor_cache().write().await = None;
}

async fn get_or_fetch_visitor_data(client: &reqwest::Client) -> Option<String> {
    {
        let guard = visitor_cache().read().await;
        if let Some((ref vd, fetched_at)) = *guard {
            if fetched_at.elapsed() < VISITOR_DATA_TTL {
                return Some(vd.clone());
            }
        }
    }

    let payload = json!({
        "context": {
            "client": {
                "clientName": "ANDROID_VR",
                "clientVersion": "1.65.10",
                "deviceMake": "Oculus",
                "deviceModel": "Quest 3",
                "osName": "Android",
                "osVersion": "12L",
                "androidSdkVersion": 32,
                "hl": "en",
                "gl": "US"
            }
        }
    });

    let resp = client
        .post(INNERTUBE_VISITOR_URL)
        .timeout(Duration::from_secs(6))
        .header("Content-Type", "application/json")
        .header("User-Agent", ANDROID_VR_USER_AGENT)
        .json(&payload)
        .send()
        .await
        .ok()?;

    let body: Value = resp.json().await.ok()?;
    let vd = body
        .pointer("/responseContext/visitorData")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())?
        .to_string();

    *visitor_cache().write().await = Some((vd.clone(), Instant::now()));
    Some(vd)
}

/// Thread-safe prewarm cache for resolved stream endpoints to enable instant channel switching.
/// Tracks a settings generation counter so stale in-flight resolves never repopulate after proxy/quality changes.
#[derive(Clone, Default)]
pub struct StreamResolverCache {
    entries: Arc<RwLock<HashMap<String, ResolvedStream>>>,
    generation: Arc<AtomicU64>,
}

impl StreamResolverCache {
    pub fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub async fn get_fresh(&self, channel_id: &str) -> Option<ResolvedStream> {
        let map = self.entries.read().await;
        map.get(channel_id).filter(|s| s.is_fresh()).cloned()
    }

    pub async fn insert_if_gen(&self, channel_id: String, stream: ResolvedStream, expected_gen: u64) {
        if self.generation.load(Ordering::Acquire) != expected_gen {
            return;
        }
        let mut map = self.entries.write().await;
        if self.generation.load(Ordering::Acquire) != expected_gen {
            return;
        }
        // Keep cache bounded to 12 channels to keep memory tiny
        if map.len() >= 12 {
            map.retain(|_, v| v.is_fresh());
            if map.len() >= 12 {
                if let Some(oldest_key) = map
                    .iter()
                    .min_by_key(|(_, v)| v.resolved_at)
                    .map(|(k, _)| k.clone())
                {
                    map.remove(&oldest_key);
                }
            }
        }
        map.insert(channel_id, stream);
    }

    pub async fn invalidate(&self, channel_id: &str) {
        self.entries.write().await.remove(channel_id);
    }

    pub async fn clear(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.entries.write().await.clear();
        invalidate_visitor_data().await;
    }
}

/// Resolve a Channel into a playable audio stream using pure Rust first,
/// with optional `yt-dlp` fallback if configured / installed.
pub async fn resolve_channel_stream(
    client: &reqwest::Client,
    channel: &Channel,
    quality: &AudioQuality,
    proxy_for_ytdlp: &YtdlpProxy,
    ytdlp_custom_path: &str,
) -> Result<ResolvedStream, String> {
    resolve_channel_stream_with_skip(
        client,
        channel,
        quality,
        proxy_for_ytdlp,
        ytdlp_custom_path,
        &[],
    )
    .await
}

/// Resolve a Channel while skipping strategies that recently returned HTTP 403/401/410
/// so streaming sessions immediately rotate to a healthy InnerTube client.
pub async fn resolve_channel_stream_with_skip(
    client: &reqwest::Client,
    channel: &Channel,
    quality: &AudioQuality,
    proxy_for_ytdlp: &YtdlpProxy,
    ytdlp_custom_path: &str,
    skip_strategies: &[ResolveStrategy],
) -> Result<ResolvedStream, String> {
    if let Some(direct) = &channel.direct_url {
        let lower = direct.to_lowercase();
        let kind = if lower.contains(".m3u8") || lower.contains("m3u8?") {
            StreamKind::HlsPlaylist {
                playlist_url: direct.clone(),
            }
        } else {
            StreamKind::Progressive {
                url: direct.clone(),
            }
        };
        return Ok(ResolvedStream {
            kind,
            strategy: ResolveStrategy::Direct,
            user_agent: WEB_USER_AGENT.to_string(),
            bitrate_kbps: 128,
            codec_label: "DIRECT".to_string(),
            resolved_at: Instant::now(),
            expires_in: Duration::from_secs(6 * 3600),
        });
    }

    let video_id = channel
        .video_id
        .as_deref()
        .ok_or_else(|| "频道缺少有效的视频 ID 或流地址".to_string())?;

    let visitor_data = get_or_fetch_visitor_data(client).await;
    let mut errors = Vec::new();

    // 1. Primary pure-Rust client: ANDROID_VR 1.65.10 + visitorData
    //    Direct audio-only fMP4 (itag 140/139), exempt from YouTube iOS PO-Token 403 blocks.
    if !skip_strategies.contains(&ResolveStrategy::AndroidVr) {
        match resolve_via_innertube_android_vr(client, video_id, quality, visitor_data.as_deref())
            .await
        {
            Ok(stream) => return Ok(stream),
            Err(e) => errors.push(format!("ANDROID_VR: {e}")),
        }
    }

    // 2. Secondary pure-Rust client: InnerTube IOS 20.10.4 + visitorData
    if !skip_strategies.contains(&ResolveStrategy::Ios) {
        match resolve_via_innertube_ios(client, video_id, quality, visitor_data.as_deref()).await {
            Ok(stream) => return Ok(stream),
            Err(e) => errors.push(format!("IOS: {e}")),
        }
    }

    // 3. Tertiary pure-Rust client: InnerTube ANDROID 20.10.38 + visitorData
    if !skip_strategies.contains(&ResolveStrategy::Android) {
        match resolve_via_innertube_android(client, video_id, quality, visitor_data.as_deref())
            .await
        {
            Ok(stream) => return Ok(stream),
            Err(e) => errors.push(format!("ANDROID: {e}")),
        }
    }

    // 4. Web watch page ytInitialPlayerResponse fallback
    if !skip_strategies.contains(&ResolveStrategy::WebWatch) {
        match resolve_via_web_watch_page(client, video_id, quality).await {
            Ok(stream) => return Ok(stream),
            Err(e) => errors.push(format!("WEB: {e}")),
        }
    }

    // 5. Optional yt-dlp fallback if user installed it or specified a path
    if !skip_strategies.contains(&ResolveStrategy::Ytdlp) {
        match resolve_via_ytdlp(video_id, proxy_for_ytdlp, ytdlp_custom_path).await {
            Ok(stream) => return Ok(stream),
            Err(e) => errors.push(format!("yt-dlp: {e}")),
        }
    }

    Err(format!("解析音频流失败 ({})", errors.join(" | ")))
}

async fn resolve_via_innertube_android_vr(
    client: &reqwest::Client,
    video_id: &str,
    quality: &AudioQuality,
    visitor_data: Option<&str>,
) -> Result<ResolvedStream, String> {
    let mut client_ctx = json!({
        "clientName": "ANDROID_VR",
        "clientVersion": "1.65.10",
        "deviceMake": "Oculus",
        "deviceModel": "Quest 3",
        "osName": "Android",
        "osVersion": "12L",
        "androidSdkVersion": 32,
        "hl": "en",
        "gl": "US"
    });
    if let Some(vd) = visitor_data {
        client_ctx["visitorData"] = Value::String(vd.to_string());
    }
    let payload = json!({
        "videoId": video_id,
        "context": { "client": client_ctx }
    });

    let mut req = client
        .post(INNERTUBE_PLAYER_URL)
        .timeout(Duration::from_secs(10))
        .header("Content-Type", "application/json")
        .header("User-Agent", ANDROID_VR_USER_AGENT)
        .header("X-YouTube-Client-Name", "28")
        .header("X-YouTube-Client-Version", "1.65.10");
    if let Some(vd) = visitor_data {
        req = req.header("X-Goog-Visitor-Id", vd);
    }

    let resp = req
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;

    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("JSON 解析失败: {e}"))?;

    extract_stream_from_player_response(
        &body,
        quality,
        ANDROID_VR_USER_AGENT,
        ResolveStrategy::AndroidVr,
    )
}

async fn resolve_via_innertube_ios(
    client: &reqwest::Client,
    video_id: &str,
    quality: &AudioQuality,
    visitor_data: Option<&str>,
) -> Result<ResolvedStream, String> {
    let mut client_ctx = json!({
        "clientName": "IOS",
        "clientVersion": "20.10.4",
        "deviceMake": "Apple",
        "deviceModel": "iPhone16,2",
        "osName": "iPhone",
        "osVersion": "18.3.2.22D82",
        "hl": "en",
        "gl": "US"
    });
    if let Some(vd) = visitor_data {
        client_ctx["visitorData"] = Value::String(vd.to_string());
    }
    let payload = json!({
        "videoId": video_id,
        "context": { "client": client_ctx }
    });

    let mut req = client
        .post(INNERTUBE_PLAYER_URL)
        .timeout(Duration::from_secs(10))
        .header("Content-Type", "application/json")
        .header("User-Agent", IOS_USER_AGENT)
        .header("X-YouTube-Client-Name", "5")
        .header("X-YouTube-Client-Version", "20.10.4");
    if let Some(vd) = visitor_data {
        req = req.header("X-Goog-Visitor-Id", vd);
    }

    let resp = req
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;

    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("JSON 解析失败: {e}"))?;

    extract_stream_from_player_response(&body, quality, IOS_USER_AGENT, ResolveStrategy::Ios)
}

async fn resolve_via_innertube_android(
    client: &reqwest::Client,
    video_id: &str,
    quality: &AudioQuality,
    visitor_data: Option<&str>,
) -> Result<ResolvedStream, String> {
    let mut client_ctx = json!({
        "clientName": "ANDROID",
        "clientVersion": "20.10.38",
        "osName": "Android",
        "osVersion": "14",
        "androidSdkVersion": 34,
        "hl": "en",
        "gl": "US"
    });
    if let Some(vd) = visitor_data {
        client_ctx["visitorData"] = Value::String(vd.to_string());
    }
    let payload = json!({
        "videoId": video_id,
        "context": { "client": client_ctx }
    });

    let mut req = client
        .post(INNERTUBE_PLAYER_URL)
        .timeout(Duration::from_secs(10))
        .header("Content-Type", "application/json")
        .header("User-Agent", ANDROID_USER_AGENT)
        .header("X-YouTube-Client-Name", "3")
        .header("X-YouTube-Client-Version", "20.10.38");
    if let Some(vd) = visitor_data {
        req = req.header("X-Goog-Visitor-Id", vd);
    }

    let resp = req
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;

    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("JSON 解析失败: {e}"))?;

    extract_stream_from_player_response(
        &body,
        quality,
        ANDROID_USER_AGENT,
        ResolveStrategy::Android,
    )
}

async fn resolve_via_web_watch_page(
    client: &reqwest::Client,
    video_id: &str,
    quality: &AudioQuality,
) -> Result<ResolvedStream, String> {
    let url = format!("https://www.youtube.com/watch?v={video_id}");
    let html = client
        .get(&url)
        .timeout(Duration::from_secs(10))
        .header("User-Agent", WEB_USER_AGENT)
        .header("Accept-Language", "en-US,en;q=0.9")
        .header("Cookie", "CONSENT=YES+cb.20240101-01-p0.en+FX+999")
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?
        .text()
        .await
        .map_err(|e| format!("读取失败: {e}"))?;

    let marker = "var ytInitialPlayerResponse = ";
    let pos = html
        .find(marker)
        .ok_or_else(|| "未找到 ytInitialPlayerResponse".to_string())?;
    let json_str = extract_balanced_json_object(&html[pos + marker.len()..])
        .ok_or_else(|| "ytInitialPlayerResponse 结构无效".to_string())?;
    let body: Value = serde_json::from_str(json_str).map_err(|e| format!("JSON 失败: {e}"))?;

    extract_stream_from_player_response(&body, quality, WEB_USER_AGENT, ResolveStrategy::WebWatch)
}

fn extract_stream_from_player_response(
    body: &Value,
    quality: &AudioQuality,
    user_agent: &str,
    strategy: ResolveStrategy,
) -> Result<ResolvedStream, String> {
    let status = body
        .pointer("/playabilityStatus/status")
        .and_then(|v| v.as_str())
        .unwrap_or("UNKNOWN");
    if status != "OK" {
        let reason = body
            .pointer("/playabilityStatus/reason")
            .and_then(|v| v.as_str())
            .unwrap_or("stream unavailable");
        return Err(format!("{status}: {reason}"));
    }

    let is_live = body
        .pointer("/videoDetails/isLive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || body
            .pointer("/videoDetails/isLiveContent")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

    let streaming = body
        .get("streamingData")
        .ok_or_else(|| "缺少 streamingData".to_string())?;

    let expires_secs = streaming
        .get("expiresInSeconds")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(21_600);

    // Prefer direct audio-only adaptiveFormats (MP4/AAC — zero video overhead, super low RAM)
    if let Some(formats) = streaming.get("adaptiveFormats").and_then(|v| v.as_array()) {
        let mut audio_candidates: Vec<(&Value, u64, String, u64)> = formats
            .iter()
            .filter_map(|f| {
                let url = f.get("url")?.as_str()?;
                if url.is_empty() {
                    return None;
                }
                let mime = f.get("mimeType")?.as_str()?;
                // Prioritize audio/mp4 (AAC-LC / HE-AAC) which Symphonia decodes with zero extra deps
                if !mime.starts_with("audio/mp4") {
                    return None;
                }
                let bitrate = f.get("bitrate").and_then(|b| b.as_u64()).unwrap_or(0);
                let target_dur = f
                    .get("targetDurationSec")
                    .and_then(|d| d.as_u64())
                    .unwrap_or(5);
                Some((f, bitrate, url.to_string(), target_dur))
            })
            .collect();

        if !audio_candidates.is_empty() {
            match quality {
                AudioQuality::High => audio_candidates.sort_by(|a, b| b.1.cmp(&a.1)),
                AudioQuality::DataSaver => audio_candidates.sort_by(|a, b| a.1.cmp(&b.1)),
            }

            let (chosen, bitrate, url, target_dur) = &audio_candidates[0];
            let has_live_segments = is_live || chosen.get("targetDurationSec").is_some();
            let kind = if has_live_segments {
                StreamKind::YoutubeLiveFmp4 {
                    base_url: url.clone(),
                    target_duration_sec: (*target_dur).max(2),
                }
            } else {
                StreamKind::Progressive { url: url.clone() }
            };

            return Ok(ResolvedStream {
                kind,
                strategy,
                user_agent: user_agent.to_string(),
                bitrate_kbps: (*bitrate / 1000).max(48) as u32,
                codec_label: "AAC".to_string(),
                resolved_at: Instant::now(),
                expires_in: Duration::from_secs(expires_secs),
            });
        }
    }

    // Fallback to HLS manifest URL if present
    if let Some(hls_url) = streaming.get("hlsManifestUrl").and_then(|v| v.as_str()) {
        if !hls_url.is_empty() {
            return Ok(ResolvedStream {
                kind: StreamKind::HlsPlaylist {
                    playlist_url: hls_url.to_string(),
                },
                strategy,
                user_agent: user_agent.to_string(),
                bitrate_kbps: 128,
                codec_label: "HLS".to_string(),
                resolved_at: Instant::now(),
                expires_in: Duration::from_secs(expires_secs),
            });
        }
    }

    Err("无可用的直接音频流地址".to_string())
}

async fn resolve_via_ytdlp(
    video_id: &str,
    proxy: &YtdlpProxy,
    custom_path: &str,
) -> Result<ResolvedStream, String> {
    let bin = if custom_path.trim().is_empty() {
        "yt-dlp"
    } else {
        custom_path.trim()
    };

    let mut cmd = tokio::process::Command::new(bin);
    cmd.kill_on_drop(true);
    cmd.args([
        "--no-warnings",
        "--no-playlist",
        "-f",
        "bestaudio[ext=m4a]/bestaudio/best",
        "--print",
        "%(protocol)s\t%(abr)s\t%(url)s",
    ]);

    match proxy {
        YtdlpProxy::System => {}
        YtdlpProxy::Disable => {
            // Explicitly override any inherited HTTP_PROXY / HTTPS_PROXY env vars
            cmd.args(["--proxy", ""]);
        }
        YtdlpProxy::Custom(url) => {
            cmd.args(["--proxy", url.as_str()]);
        }
    }

    cmd.arg(format!("https://www.youtube.com/watch?v={video_id}"));

    #[cfg(target_os = "windows")]
    {
        // Prevent flashing console window on Windows
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = tokio::time::timeout(Duration::from_secs(12), cmd.output())
        .await
        .map_err(|_| "yt-dlp 解析超时 (12s)".to_string())?
        .map_err(|_| "未检测到 yt-dlp（可忽略或于设置中指定路径）".to_string())?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("yt-dlp 执行失败: {}", stderr.trim()));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .map(str::trim)
        .find(|l| l.contains("http"))
        .ok_or_else(|| "yt-dlp 未返回有效流地址".to_string())?;

    let mut parts = line.splitn(3, '\t');
    let protocol = parts.next().unwrap_or("").to_lowercase();
    let abr_str = parts.next().unwrap_or("");
    let url = parts.next().unwrap_or(line).trim().to_string();

    let bitrate_kbps = abr_str
        .parse::<f32>()
        .ok()
        .map(|v| v.round() as u32)
        .filter(|&v| v > 0)
        .unwrap_or(128);

    let kind = if protocol.contains("m3u8")
        || url.contains(".m3u8")
        || url.contains("manifest.googlevideo.com")
    {
        StreamKind::HlsPlaylist { playlist_url: url }
    } else {
        StreamKind::Progressive { url }
    };

    Ok(ResolvedStream {
        kind,
        strategy: ResolveStrategy::Ytdlp,
        user_agent: WEB_USER_AGENT.to_string(),
        bitrate_kbps,
        codec_label: "YT-DLP".to_string(),
        resolved_at: Instant::now(),
        expires_in: Duration::from_secs(4 * 3600),
    })
}
