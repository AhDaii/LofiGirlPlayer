use crate::audio::output::{AudioRenderState, CubicResampler};
use crate::config::{build_http_client, AudioQuality, ProxyMode, YtdlpProxy};
use crate::youtube::resolver::{
    invalidate_visitor_data, resolve_channel_stream_with_skip, ResolveStrategy, ResolvedStream,
    StreamKind, StreamResolverCache,
};
use crate::youtube::Channel;
use bytes::Bytes;
use futures_util::StreamExt;
use ringbuf::traits::{Observer, Producer};
use ringbuf::HeapProd;
use std::collections::VecDeque;
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CodecParameters, Decoder, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::default::formats::IsoMp4Reader;

const MAX_PLAYLIST_BYTES: usize = 512 * 1024;
const MAX_SEGMENT_BYTES: usize = 4 * 1024 * 1024;

/// Context passed into the async streaming worker for a single playback session.
pub struct StreamSessionConfig {
    pub channel: Channel,
    pub client: reqwest::Client,
    pub proxy_mode: ProxyMode,
    pub proxy_url: String,
    pub quality: AudioQuality,
    pub proxy_for_ytdlp: YtdlpProxy,
    pub ytdlp_path: String,
    pub cache: StreamResolverCache,
    pub cache_gen: u64,
    /// Optional stream already resolved in parallel with the previous channel's fade-out.
    pub pre_resolved: Option<ResolvedStream>,
    pub producer: Arc<Mutex<HeapProd<f32>>>,
    pub render_state: Arc<AudioRenderState>,
    pub out_sample_rate: u32,
    pub out_channels: u16,
    pub crossfade_ms: u32,
    pub stop_flag: Arc<AtomicBool>,
    pub on_status: Arc<dyn Fn(StreamWorkerEvent) + Send + Sync>,
}

#[derive(Debug, Clone)]
pub enum StreamWorkerEvent {
    Buffering,
    Playing { bitrate_kbps: u32, codec: String },
    Reconnecting(String),
    Error(String),
}

struct SegmentPayload {
    bytes: Bytes,
    init_segment: Option<Bytes>,
    reset_decoder: bool,
}

/// Persistent decoder state reused across consecutive fMP4 / HLS segments so AAC
/// MDCT overlap-add state remains unbroken (zero clicks, zero gaps!).
struct PersistentAudioDecoder {
    decoder: Option<Box<dyn Decoder>>,
    codec_params: Option<CodecParameters>,
    resampler: Option<CubicResampler>,
    out_sample_rate: u32,
    out_channels: usize,
    sample_buf: Option<SampleBuffer<f32>>,
    interleaved_out: Vec<f32>,
    resampled_out: Vec<f32>,
    total_frames_pushed: usize,
}

impl PersistentAudioDecoder {
    fn new(out_sample_rate: u32, out_channels: u16) -> Self {
        Self {
            decoder: None,
            codec_params: None,
            resampler: None,
            out_sample_rate,
            out_channels: out_channels.max(1) as usize,
            sample_buf: None,
            interleaved_out: Vec::with_capacity(4096),
            resampled_out: Vec::with_capacity(4608),
            total_frames_pushed: 0,
        }
    }

    fn reset(&mut self) {
        self.decoder = None;
        self.codec_params = None;
        self.resampler = None;
    }

    fn ensure_decoder(&mut self, params: &CodecParameters) -> Result<(), String> {
        let same = self.codec_params.as_ref().is_some_and(|prev| {
            prev.codec == params.codec
                && prev.sample_rate == params.sample_rate
                && prev.channels == params.channels
                && prev.extra_data == params.extra_data
        });

        if !same || self.decoder.is_none() {
            let dec = symphonia::default::get_codecs()
                .make(params, &DecoderOptions::default())
                .map_err(|e| format!("初始化音频解码器失败: {e}"))?;
            self.decoder = Some(dec);
            self.codec_params = Some(params.clone());
        }
        Ok(())
    }

    /// Decode a self-contained fMP4 segment (`ftyp -> moov -> moof -> mdat`) with zero Bytes->Vec copy.
    fn decode_fmp4_segment<F>(
        &mut self,
        bytes: Bytes,
        producer: &Arc<Mutex<HeapProd<f32>>>,
        stop_flag: &AtomicBool,
        on_prebuffered: &mut F,
    ) -> Result<usize, String>
    where
        F: FnMut(),
    {
        let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
        let mut reader = IsoMp4Reader::try_new(mss, &FormatOptions::default())
            .map_err(|e| format!("解析 fMP4 分片失败: {e}"))?;

        let track = reader
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
            .ok_or_else(|| "fMP4 分片中无音频轨道".to_string())?;

        let track_id = track.id;
        let params = track.codec_params.clone();
        self.ensure_decoder(&params)?;

        self.decode_format_packets(&mut reader, track_id, producer, stop_flag, on_prebuffered)
    }

    /// Decode any generic audio segment (fMP4, ADTS AAC, MP3, OGG, FLAC, WAV) via Symphonia probe.
    fn decode_generic_segment<F>(
        &mut self,
        bytes: Bytes,
        hint_ext: Option<&str>,
        producer: &Arc<Mutex<HeapProd<f32>>>,
        stop_flag: &AtomicBool,
        on_prebuffered: &mut F,
    ) -> Result<usize, String>
    where
        F: FnMut(),
    {
        let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = hint_ext {
            hint.with_extension(ext);
        }
        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("探测音频格式失败: {e}"))?;

        let mut reader = probed.format;
        let track = reader
            .default_track()
            .or_else(|| reader.tracks().first())
            .ok_or_else(|| "音频流中无音轨".to_string())?;
        let track_id = track.id;
        let params = track.codec_params.clone();
        self.ensure_decoder(&params)?;

        self.decode_format_packets(&mut *reader, track_id, producer, stop_flag, on_prebuffered)
    }

    fn decode_format_packets<F>(
        &mut self,
        reader: &mut dyn FormatReader,
        track_id: u32,
        producer: &Arc<Mutex<HeapProd<f32>>>,
        stop_flag: &AtomicBool,
        on_prebuffered: &mut F,
    ) -> Result<usize, String>
    where
        F: FnMut(),
    {
        // Trigger smooth fade-in after only ~160ms of PCM is buffered — eliminates multi-second
        // silent waits when a 5s segment exceeds the 2s ring buffer!
        let prebuffer_threshold_frames = (self.out_sample_rate as usize / 6).max(2048);
        let mut segment_frames_written = 0usize;

        while !stop_flag.load(Ordering::Acquire) {
            let packet = match reader.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(SymphoniaError::ResetRequired) => break,
                Err(e) => return Err(format!("读取数据包失败: {e}")),
            };

            if packet.track_id() != track_id {
                continue;
            }

            let Some(dec) = self.decoder.as_mut() else {
                break;
            };

            let decoded = match dec.decode(&packet) {
                Ok(buf) => buf,
                Err(SymphoniaError::DecodeError(_)) => continue, // Skip corrupted single frame
                Err(SymphoniaError::IoError(_)) => break,
                Err(e) => return Err(format!("解码音频帧失败: {e}")),
            };

            let spec = *decoded.spec();
            let in_rate = spec.rate;
            let in_ch = spec.channels.count().max(1);
            let frame_count = decoded.frames();
            if frame_count == 0 {
                continue;
            }

            let need_new_buf = self
                .sample_buf
                .as_ref()
                .is_none_or(|b| b.capacity() < frame_count * in_ch);
            if need_new_buf {
                self.sample_buf = Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
            }
            let sbuf = self.sample_buf.as_mut().unwrap();
            sbuf.copy_interleaved_ref(decoded);
            let raw_samples = sbuf.samples();

            // Channel remap to output device channel count (mono -> stereo, stereo -> stereo/multi)
            self.interleaved_out.clear();
            let needed_out = frame_count * self.out_channels;
            if self.interleaved_out.capacity() < needed_out {
                self.interleaved_out
                    .reserve(needed_out - self.interleaved_out.capacity());
            }
            if in_ch == self.out_channels {
                self.interleaved_out.extend_from_slice(raw_samples);
            } else {
                for frame in raw_samples.chunks_exact(in_ch) {
                    let l = frame[0];
                    let r = if in_ch > 1 { frame[1] } else { l };
                    for out_c in 0..self.out_channels {
                        let s = match out_c {
                            0 => l,
                            1 => r,
                            _ => 0.0,
                        };
                        self.interleaved_out.push(s);
                    }
                }
            }

            // Resample to match OS audio device sample rate
            let need_new_resampler = self
                .resampler
                .as_ref()
                .is_none_or(|r| !r.matches(in_rate, self.out_sample_rate, self.out_channels));
            if need_new_resampler {
                self.resampler = Some(CubicResampler::new(
                    in_rate,
                    self.out_sample_rate,
                    self.out_channels,
                ));
            }
            self.resampler
                .as_mut()
                .unwrap()
                .process(&self.interleaved_out, &mut self.resampled_out);

            push_samples_blocking(&self.resampled_out, producer, stop_flag, self.out_channels);

            let pushed_frames = self.resampled_out.len() / self.out_channels;
            segment_frames_written += pushed_frames;
            self.total_frames_pushed += pushed_frames;

            if self.total_frames_pushed >= prebuffer_threshold_frames {
                on_prebuffered();
            }
        }

        if segment_frames_written > 0 {
            on_prebuffered();
        }

        Ok(segment_frames_written)
    }
}

fn push_samples_blocking(
    samples: &[f32],
    producer: &Arc<Mutex<HeapProd<f32>>>,
    stop_flag: &AtomicBool,
    channels: usize,
) {
    let mut offset = 0usize;
    let total = samples.len();

    while offset < total && !stop_flag.load(Ordering::Acquire) {
        let written = {
            if let Ok(mut prod) = producer.lock() {
                let avail = prod.vacant_len();
                // Always write aligned frame multiples so channels never slip out of phase!
                let aligned_avail = (avail / channels) * channels;
                if aligned_avail > 0 {
                    let to_write = (total - offset).min(aligned_avail);
                    prod.push_slice(&samples[offset..offset + to_write])
                } else {
                    0
                }
            } else {
                return;
            }
        };

        if written > 0 {
            offset += written;
        } else {
            // Buffer full (~2s buffered ahead); yield lightly until playback drains
            std::thread::sleep(Duration::from_millis(16));
        }
    }
}

/// Safely read a bounded HTTP body into `Bytes` with a strict size limit so malformed
/// or unexpected responses can never spike memory.
async fn read_bounded_bytes(resp: reqwest::Response, max_bytes: usize) -> Result<Bytes, String> {
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            return Err(format!("音频分片体积超过上限 ({len} > {max_bytes})"));
        }
    }

    let mut out = Vec::with_capacity(
        resp.content_length()
            .map(|l| (l as usize).min(max_bytes))
            .unwrap_or(8192),
    );
    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("读取网络数据失败: {e}"))?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err("音频数据超过安全体积上限".to_string());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(out))
}

async fn read_bounded_text(resp: reqwest::Response, max_bytes: usize) -> Result<String, String> {
    let bytes = read_bounded_bytes(resp, max_bytes).await?;
    String::from_utf8(bytes.to_vec()).map_err(|e| format!("清单不是有效的 UTF-8 文本: {e}"))
}

fn is_auth_or_forbidden_error(err: &str) -> bool {
    err.contains("403") || err.contains("401") || err.contains("410") || err.contains("Forbidden")
}

/// Main async streaming task for an active channel. Handles resolution, segment prefetching,
/// persistent decoding, rapid prebuffer fade-in, automatic HTTP 403 client rotation, and recovery.
pub async fn run_stream_session(mut cfg: StreamSessionConfig) {
    (cfg.on_status)(StreamWorkerEvent::Buffering);

    let mut consecutive_failures = 0u32;
    let mut failed_strategies: Vec<ResolveStrategy> = Vec::new();

    while !cfg.stop_flag.load(Ordering::Acquire) {
        let resolved = if let Some(pre) = cfg.pre_resolved.take() {
            pre
        } else {
            let force_refresh = consecutive_failures > 0 || !failed_strategies.is_empty();
            match get_or_resolve_stream(&cfg, force_refresh, &failed_strategies).await {
                Ok(s) => s,
                Err(e) => {
                    // If every InnerTube strategy was tried and skipped, reset once with fresh client + visitorData
                    if !failed_strategies.is_empty() {
                        failed_strategies.clear();
                        invalidate_visitor_data().await;
                        if let Ok(fresh) = build_http_client(&cfg.proxy_mode, &cfg.proxy_url, 15) {
                            cfg.client = fresh;
                        }
                    }
                    consecutive_failures += 1;
                    if consecutive_failures >= 6 {
                        (cfg.on_status)(StreamWorkerEvent::Error(e));
                        return;
                    }
                    let backoff = reconnect_backoff(consecutive_failures);
                    (cfg.on_status)(StreamWorkerEvent::Reconnecting(e));
                    sleep_interruptible(backoff, &cfg.stop_flag).await;
                    continue;
                }
            }
        };

        let attempt_started = std::time::Instant::now();
        let result = match &resolved.kind {
            StreamKind::YoutubeLiveFmp4 {
                base_url,
                target_duration_sec,
            } => {
                stream_youtube_live_fmp4(&cfg, &resolved, base_url, *target_duration_sec).await
            }
            StreamKind::HlsPlaylist { playlist_url } => {
                stream_hls_playlist(&cfg, &resolved, playlist_url).await
            }
            StreamKind::Progressive { url } => stream_progressive(&cfg, &resolved, url).await,
        };

        if cfg.stop_flag.load(Ordering::Acquire) {
            return;
        }

        match result {
            Ok(()) => {
                consecutive_failures = 0;
                failed_strategies.clear();
                cfg.cache.invalidate(&cfg.channel.id).await;
            }
            Err(e) => {
                cfg.cache.invalidate(&cfg.channel.id).await;

                // If playback ran smoothly for >12s before failing (e.g. URL expired or proxy IP rotated),
                // treat as a fresh reconnect rather than accumulating previous failures.
                if attempt_started.elapsed() > Duration::from_secs(12) {
                    consecutive_failures = 0;
                    failed_strategies.clear();
                }

                let mut fast_rotate = false;
                if is_auth_or_forbidden_error(&e) {
                    // Clear stale visitorData AND rebuild reqwest::Client to drop any pooled HTTP/2
                    // connection pinned to a different proxy exit IP!
                    invalidate_visitor_data().await;
                    if let Ok(fresh) = build_http_client(&cfg.proxy_mode, &cfg.proxy_url, 15) {
                        cfg.client = fresh;
                    }
                    if resolved.strategy != ResolveStrategy::Direct
                        && !failed_strategies.contains(&resolved.strategy)
                    {
                        failed_strategies.push(resolved.strategy);
                        fast_rotate = true;
                    }
                }

                consecutive_failures += 1;
                if consecutive_failures >= 7 {
                    (cfg.on_status)(StreamWorkerEvent::Error(e));
                    return;
                }

                let backoff = if fast_rotate {
                    Duration::from_millis(350)
                } else {
                    reconnect_backoff(consecutive_failures)
                };
                (cfg.on_status)(StreamWorkerEvent::Reconnecting(e));
                sleep_interruptible(backoff, &cfg.stop_flag).await;
            }
        }
    }
}

fn reconnect_backoff(attempt: u32) -> Duration {
    match attempt {
        1 => Duration::from_secs(1),
        2 => Duration::from_secs(2),
        3 => Duration::from_secs(4),
        4 => Duration::from_secs(6),
        _ => Duration::from_secs(8),
    }
}

async fn get_or_resolve_stream(
    cfg: &StreamSessionConfig,
    force_refresh: bool,
    skip_strategies: &[ResolveStrategy],
) -> Result<ResolvedStream, String> {
    if !force_refresh && skip_strategies.is_empty() {
        if let Some(cached) = cfg.cache.get_fresh(&cfg.channel.id).await {
            return Ok(cached);
        }
    }

    let resolved = resolve_channel_stream_with_skip(
        &cfg.client,
        &cfg.channel,
        &cfg.quality,
        &cfg.proxy_for_ytdlp,
        &cfg.ytdlp_path,
        skip_strategies,
    )
    .await?;

    cfg.cache
        .insert_if_gen(cfg.channel.id.clone(), resolved.clone(), cfg.cache_gen)
        .await;
    Ok(resolved)
}

/// Fast-path pure-Rust YouTube Live fMP4 segmented streamer (`&sq=N`).
/// Fetches 1 segment ahead with bounded memory (~165 KB) and feeds a persistent AAC decoder.
async fn stream_youtube_live_fmp4(
    cfg: &StreamSessionConfig,
    resolved: &ResolvedStream,
    base_url: &str,
    target_duration_sec: u64,
) -> Result<(), String> {
    let head_resp = cfg
        .client
        .get(base_url)
        .timeout(Duration::from_secs(12))
        .header("User-Agent", &resolved.user_agent)
        .header("Accept-Encoding", "identity")
        .send()
        .await
        .map_err(|e| format!("连接音频直播流失败: {e}"))?;

    if head_resp.status().as_u16() == 204 || !head_resp.status().is_success() {
        return Err(format!("直播流返回 HTTP {}", head_resp.status()));
    }

    let head_seq: Option<u64> = head_resp
        .headers()
        .get("x-head-seqnum")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());

    let first_bytes = read_bounded_bytes(head_resp, MAX_SEGMENT_BYTES).await?;
    if first_bytes.len() < 128 {
        return Err("首个直播分片为空，稍后重连".to_string());
    }

    if cfg.stop_flag.load(Ordering::Acquire) {
        return Ok(());
    }

    let (seg_tx, mut seg_rx) = tokio::sync::mpsc::channel::<SegmentPayload>(2);
    let _ = seg_tx
        .send(SegmentPayload {
            bytes: first_bytes,
            init_segment: None,
            reset_decoder: false,
        })
        .await;

    let stop_for_fetch = cfg.stop_flag.clone();
    let local_cancel = Arc::new(AtomicBool::new(false));
    let local_cancel_fetch = local_cancel.clone();
    let client_for_fetch = cfg.client.clone();
    let ua_for_fetch = resolved.user_agent.clone();
    let url_for_fetch = base_url.to_string();
    let start_seq = head_seq.map(|s| s + 1);
    let expires_in = resolved.expires_in;

    let fetcher = tokio::spawn(async move {
        let Some(mut next_seq) = start_seq else {
            return Ok(());
        };
        let started_at = std::time::Instant::now();
        let refresh_after = expires_in
            .saturating_sub(Duration::from_secs(20 * 60))
            .max(Duration::from_secs(600));
        let mut not_ready_streak = 0u32;
        let mut need_reset_next = false;

        let edge_pace = Duration::from_millis(
            target_duration_sec
                .saturating_mul(1000)
                .saturating_sub(1800)
                .clamp(1200, 3400),
        );
        sleep_interruptible(Duration::from_millis(1200), &stop_for_fetch).await;

        while !stop_for_fetch.load(Ordering::Acquire) && !local_cancel_fetch.load(Ordering::Acquire)
        {
            if started_at.elapsed() >= refresh_after {
                return Ok(());
            }

            let seg_url = format!("{url_for_fetch}&sq={next_seq}");
            let resp = match client_for_fetch
                .get(&seg_url)
                .timeout(Duration::from_secs(12))
                .header("User-Agent", &ua_for_fetch)
                .header("Accept-Encoding", "identity")
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => return Err(format!("获取直播分片失败: {e}")),
            };

            let status = resp.status();
            let code = status.as_u16();
            let remote_head = resp
                .headers()
                .get("x-head-seqnum")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());

            // Explicitly handle 204 / 404 / 503 BEFORE is_success() (since 204 is 2xx!)
            if code == 204 || code == 404 || code == 503 {
                not_ready_streak += 1;
                if let Some(rh) = remote_head {
                    if rh > next_seq + 4 {
                        next_seq = rh.saturating_sub(1);
                        need_reset_next = true;
                        not_ready_streak = 0;
                        continue;
                    }
                }
                if not_ready_streak > 22 {
                    return Err("直播分片长时间未更新，尝试重新连接".to_string());
                }
                let wait_ms = (target_duration_sec * 160).clamp(450, 950);
                sleep_interruptible(Duration::from_millis(wait_ms), &stop_for_fetch).await;
            } else if code == 403 || code == 410 {
                return Ok(());
            } else if status.is_success() {
                let bytes = read_bounded_bytes(resp, MAX_SEGMENT_BYTES).await?;

                if bytes.len() < 128 {
                    not_ready_streak += 1;
                    if not_ready_streak > 22 {
                        return Err("直播分片持续为空，尝试重新连接".to_string());
                    }
                    sleep_interruptible(Duration::from_millis(450), &stop_for_fetch).await;
                    continue;
                }

                not_ready_streak = 0;
                let mut at_live_edge = true;
                let reset_this = need_reset_next;
                need_reset_next = false;

                if let Some(rh) = remote_head {
                    if rh > next_seq + 6 {
                        next_seq = rh.saturating_sub(1);
                        need_reset_next = true;
                        at_live_edge = false;
                    } else {
                        at_live_edge = next_seq >= rh;
                        next_seq += 1;
                    }
                } else {
                    next_seq += 1;
                }

                if seg_tx
                    .send(SegmentPayload {
                        bytes,
                        init_segment: None,
                        reset_decoder: reset_this,
                    })
                    .await
                    .is_err()
                {
                    return Ok(());
                }

                if at_live_edge {
                    sleep_interruptible(edge_pace, &stop_for_fetch).await;
                }
            } else {
                return Err(format!("音频分片返回异常状态码 HTTP {status}"));
            }
        }
        Ok(())
    });

    let producer = cfg.producer.clone();
    let render_state = cfg.render_state.clone();
    let stop_for_dec = cfg.stop_flag.clone();
    let out_sr = cfg.out_sample_rate;
    let out_ch = cfg.out_channels;
    let fade_in_ms = (cfg.crossfade_ms / 2).max(90);
    let on_status = cfg.on_status.clone();
    let bitrate_kbps = resolved.bitrate_kbps;
    let codec = resolved.codec_label.clone();

    let decode_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let mut decoder = PersistentAudioDecoder::new(out_sr, out_ch);
        let mut announced_playing = false;

        let mut trigger_ready = || {
            if !announced_playing && !stop_for_dec.load(Ordering::Acquire) {
                announced_playing = true;
                render_state.set_fade_target(1.0, fade_in_ms, out_sr);
                (on_status)(StreamWorkerEvent::Playing {
                    bitrate_kbps,
                    codec: codec.clone(),
                });
            }
        };

        while !stop_for_dec.load(Ordering::Acquire) {
            let Some(seg) = seg_rx.blocking_recv() else {
                break;
            };
            if stop_for_dec.load(Ordering::Acquire) {
                break;
            }
            if seg.reset_decoder {
                decoder.reset();
            }
            decoder.decode_fmp4_segment(seg.bytes, &producer, &stop_for_dec, &mut trigger_ready)?;
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("解码任务异常: {e}"))?;

    if decode_res.is_err() {
        local_cancel.store(true, Ordering::Release);
        fetcher.abort();
        return decode_res;
    }

    let fetch_res = fetcher
        .await
        .map_err(|e| format!("拉流任务异常: {e}"))?;

    decode_res?;
    fetch_res
}

/// HLS (.m3u8) live playlist streamer — supports standard RFC 8216 fMP4 (`EXT-X-MAP`),
/// discontinuity resets (`EXT-X-DISCONTINUITY`), encryption detection, ADTS, and MPEG-TS.
async fn stream_hls_playlist(
    cfg: &StreamSessionConfig,
    resolved: &ResolvedStream,
    playlist_url: &str,
) -> Result<(), String> {
    let media_playlist_url =
        resolve_hls_media_playlist(&cfg.client, playlist_url, &resolved.user_agent).await?;

    let (seg_tx, mut seg_rx) = tokio::sync::mpsc::channel::<SegmentPayload>(2);
    let stop_for_fetch = cfg.stop_flag.clone();
    let local_cancel = Arc::new(AtomicBool::new(false));
    let local_cancel_fetch = local_cancel.clone();
    let client = cfg.client.clone();
    let ua = resolved.user_agent.clone();

    let fetcher = tokio::spawn(async move {
        let mut seen: VecDeque<String> = VecDeque::with_capacity(48);
        let mut cached_map_uri: Option<String> = None;
        let mut cached_map_bytes: Option<Bytes> = None;
        let mut empty_poll_streak = 0u32;
        let mut seg_fail_streak = 0u32;

        while !stop_for_fetch.load(Ordering::Acquire) && !local_cancel_fetch.load(Ordering::Acquire)
        {
            let pl_resp = client
                .get(&media_playlist_url)
                .timeout(Duration::from_secs(10))
                .header("User-Agent", &ua)
                .send()
                .await
                .map_err(|e| format!("拉取 HLS 清单失败: {e}"))?;

            if !pl_resp.status().is_success() {
                return Err(format!("HLS 清单返回 HTTP {}", pl_resp.status()));
            }

            let text = read_bounded_text(pl_resp, MAX_PLAYLIST_BYTES).await?;

            // Parse RFC 8216 media playlist directives cleanly
            let mut target_dur = 4u64;
            let mut current_map_uri: Option<String> = None;
            let mut pending_discontinuity = false;
            let mut entries: Vec<(String, Option<String>, bool)> = Vec::new();

            for raw_line in text.lines() {
                let line = raw_line.trim();
                if line.is_empty() {
                    continue;
                }
                if let Some(rest) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
                    if let Ok(d) = rest.parse::<u64>() {
                        target_dur = d.clamp(2, 10);
                    }
                } else if line.starts_with("#EXT-X-KEY:") {
                    if let Some(method) = extract_hls_attr(line, "METHOD") {
                        if method != "NONE" {
                            return Err(format!("暂不支持加密的 HLS 音频流 (METHOD={method})"));
                        }
                    }
                } else if line.starts_with("#EXT-X-MAP:") {
                    if let Some(uri) = extract_hls_quoted_attr(line, "URI") {
                        current_map_uri = Some(resolve_relative_url(&media_playlist_url, uri));
                    }
                } else if line == "#EXT-X-DISCONTINUITY" {
                    pending_discontinuity = true;
                } else if !line.starts_with('#') {
                    let abs = resolve_relative_url(&media_playlist_url, line);
                    entries.push((abs, current_map_uri.clone(), pending_discontinuity));
                    pending_discontinuity = false;
                }
            }

            // On first poll, start from last 2 segments for fast live edge join
            if seen.is_empty() && entries.len() > 2 {
                for (url, _, _) in &entries[..entries.len() - 2] {
                    seen.push_back(url.clone());
                }
            }

            let mut fetched_any = false;
            for (url, map_uri_opt, disc) in entries {
                if stop_for_fetch.load(Ordering::Acquire)
                    || local_cancel_fetch.load(Ordering::Acquire)
                {
                    return Ok(());
                }
                if seen.contains(&url) {
                    continue;
                }

                // Fetch & cache EXT-X-MAP initialization segment when present or changed
                if let Some(ref map_uri) = map_uri_opt {
                    if cached_map_uri.as_deref() != Some(map_uri.as_str()) {
                        let m_resp = client
                            .get(map_uri)
                            .timeout(Duration::from_secs(10))
                            .header("User-Agent", &ua)
                            .header("Accept-Encoding", "identity")
                            .send()
                            .await
                            .map_err(|e| format!("获取 HLS 初始化段失败: {e}"))?;
                        if !m_resp.status().is_success() {
                            return Err(format!("HLS 初始化段返回 HTTP {}", m_resp.status()));
                        }
                        let m_bytes = read_bounded_bytes(m_resp, MAX_SEGMENT_BYTES).await?;
                        cached_map_uri = Some(map_uri.clone());
                        cached_map_bytes = Some(m_bytes);
                    }
                }

                let resp = client
                    .get(&url)
                    .timeout(Duration::from_secs(12))
                    .header("User-Agent", &ua)
                    .header("Accept-Encoding", "identity")
                    .send()
                    .await
                    .map_err(|e| format!("下载 HLS 分片失败: {e}"))?;

                if resp.status().is_success() {
                    let bytes = read_bounded_bytes(resp, MAX_SEGMENT_BYTES).await?;
                    seen.push_back(url);
                    while seen.len() > 48 {
                        seen.pop_front();
                    }
                    fetched_any = true;
                    seg_fail_streak = 0;

                    if seg_tx
                        .send(SegmentPayload {
                            bytes,
                            init_segment: if map_uri_opt.is_some() {
                                cached_map_bytes.clone()
                            } else {
                                None
                            },
                            reset_decoder: disc,
                        })
                        .await
                        .is_err()
                    {
                        return Ok(());
                    }
                } else {
                    seg_fail_streak += 1;
                    if seg_fail_streak >= 4 {
                        return Err(format!("HLS 分片连续拉取失败 (HTTP {})", resp.status()));
                    }
                }
            }

            if text.contains("#EXT-X-ENDLIST") {
                return Ok(());
            }

            if fetched_any {
                empty_poll_streak = 0;
            } else {
                empty_poll_streak += 1;
                if empty_poll_streak > 20 {
                    return Err("HLS 直播清单长时间无新分片，尝试重新连接".to_string());
                }
            }

            let wait = if fetched_any {
                Duration::from_millis(target_dur * 500)
            } else {
                Duration::from_millis(850)
            };
            sleep_interruptible(wait, &stop_for_fetch).await;
        }
        Ok(())
    });

    let producer = cfg.producer.clone();
    let render_state = cfg.render_state.clone();
    let stop_for_dec = cfg.stop_flag.clone();
    let out_sr = cfg.out_sample_rate;
    let out_ch = cfg.out_channels;
    let fade_in_ms = (cfg.crossfade_ms / 2).max(90);
    let on_status = cfg.on_status.clone();
    let bitrate_kbps = resolved.bitrate_kbps;
    let codec = resolved.codec_label.clone();

    let decode_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let mut decoder = PersistentAudioDecoder::new(out_sr, out_ch);
        let mut announced_playing = false;

        let mut trigger_ready = || {
            if !announced_playing && !stop_for_dec.load(Ordering::Acquire) {
                announced_playing = true;
                render_state.set_fade_target(1.0, fade_in_ms, out_sr);
                (on_status)(StreamWorkerEvent::Playing {
                    bitrate_kbps,
                    codec: codec.clone(),
                });
            }
        };

        while !stop_for_dec.load(Ordering::Acquire) {
            let Some(seg) = seg_rx.blocking_recv() else {
                break;
            };
            if stop_for_dec.load(Ordering::Acquire) {
                break;
            }
            if seg.reset_decoder {
                decoder.reset();
            }

            if let Some(init_bytes) = seg.init_segment {
                let mut combined = Vec::with_capacity(init_bytes.len() + seg.bytes.len());
                combined.extend_from_slice(&init_bytes);
                combined.extend_from_slice(&seg.bytes);
                decoder.decode_fmp4_segment(
                    Bytes::from(combined),
                    &producer,
                    &stop_for_dec,
                    &mut trigger_ready,
                )?;
            } else if looks_like_mp4(&seg.bytes) {
                decoder.decode_fmp4_segment(
                    seg.bytes,
                    &producer,
                    &stop_for_dec,
                    &mut trigger_ready,
                )?;
            } else {
                let audio_bytes = if looks_like_mpeg_ts(&seg.bytes) {
                    Bytes::from(extract_audio_from_mpeg_ts(&seg.bytes))
                } else {
                    seg.bytes
                };
                if !audio_bytes.is_empty() {
                    decoder.decode_generic_segment(
                        audio_bytes,
                        Some("aac"),
                        &producer,
                        &stop_for_dec,
                        &mut trigger_ready,
                    )?;
                }
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("HLS 解码任务异常: {e}"))?;

    if decode_res.is_err() {
        local_cancel.store(true, Ordering::Release);
        fetcher.abort();
        return decode_res;
    }

    let fetch_res = fetcher.await.map_err(|e| format!("HLS 拉流异常: {e}"))?;
    decode_res?;
    fetch_res
}

/// Progressive HTTP audio streamer (Icecast / MP3 / AAC / OGG / FLAC / direct audio URLs).
/// Uses an async bounded Tokio channel so backpressure never blocks a Tokio runtime worker!
async fn stream_progressive(
    cfg: &StreamSessionConfig,
    resolved: &ResolvedStream,
    url: &str,
) -> Result<(), String> {
    let resp = cfg
        .client
        .get(url)
        .header("User-Agent", &resolved.user_agent)
        .header("Accept-Encoding", "identity")
        .send()
        .await
        .map_err(|e| format!("连接音频流失败: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("音频流返回 HTTP {}", resp.status()));
    }

    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();

    let hint_ext = if content_type.contains("mpeg") || url.contains(".mp3") {
        Some("mp3")
    } else if content_type.contains("aac") || url.contains(".aac") {
        Some("aac")
    } else if content_type.contains("ogg") || url.contains(".ogg") {
        Some("ogg")
    } else if content_type.contains("mp4") || url.contains(".m4a") {
        Some("m4a")
    } else if content_type.contains("flac") || url.contains(".flac") {
        Some("flac")
    } else {
        None
    };

    // Bounded async channel: non-blocking backpressure on Tokio side, blocking_recv on decoder thread
    let (tx, rx) = tokio::sync::mpsc::channel::<Bytes>(16);
    let stop_for_net = cfg.stop_flag.clone();
    let local_cancel = Arc::new(AtomicBool::new(false));
    let local_cancel_net = local_cancel.clone();

    let net_task = tokio::spawn(async move {
        let mut byte_stream = resp.bytes_stream();
        while !stop_for_net.load(Ordering::Acquire) && !local_cancel_net.load(Ordering::Acquire) {
            match byte_stream.next().await {
                Some(Ok(chunk)) => {
                    if !chunk.is_empty() && tx.send(chunk).await.is_err() {
                        break;
                    }
                }
                Some(Err(e)) => return Err(format!("音频流读取中断: {e}")),
                None => break,
            }
        }
        Ok(())
    });

    struct AsyncChannelReader {
        rx: Mutex<tokio::sync::mpsc::Receiver<Bytes>>,
        cur: Bytes,
        pos: usize,
        stop: Arc<AtomicBool>,
    }

    impl Read for AsyncChannelReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.stop.load(Ordering::Acquire) {
                return Ok(0);
            }
            while self.pos >= self.cur.len() {
                if self.stop.load(Ordering::Acquire) {
                    return Ok(0);
                }
                let next_chunk = {
                    let mut guard = self.rx.lock().map_err(|_| {
                        std::io::Error::new(std::io::ErrorKind::Other, "channel lock poisoned")
                    })?;
                    guard.blocking_recv()
                };
                match next_chunk {
                    Some(chunk) => {
                        self.cur = chunk;
                        self.pos = 0;
                    }
                    None => return Ok(0),
                }
            }
            let avail = self.cur.len() - self.pos;
            let n = avail.min(buf.len());
            buf[..n].copy_from_slice(&self.cur[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    impl std::io::Seek for AsyncChannelReader {
        fn seek(&mut self, _pos: std::io::SeekFrom) -> std::io::Result<u64> {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "live stream is not seekable",
            ))
        }
    }

    impl symphonia::core::io::MediaSource for AsyncChannelReader {
        fn is_seekable(&self) -> bool {
            false
        }
        fn byte_len(&self) -> Option<u64> {
            None
        }
    }

    let producer = cfg.producer.clone();
    let render_state = cfg.render_state.clone();
    let stop_for_dec = cfg.stop_flag.clone();
    let out_sr = cfg.out_sample_rate;
    let out_ch = cfg.out_channels;
    let fade_in_ms = (cfg.crossfade_ms / 2).max(90);
    let on_status = cfg.on_status.clone();
    let bitrate_kbps = resolved.bitrate_kbps;
    let codec = resolved.codec_label.clone();

    let dec_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let reader = AsyncChannelReader {
            rx: Mutex::new(rx),
            cur: Bytes::new(),
            pos: 0,
            stop: stop_for_dec.clone(),
        };
        let mss = MediaSourceStream::new(Box::new(reader), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = hint_ext {
            hint.with_extension(ext);
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("无法识别音频流格式: {e}"))?;

        let mut format = probed.format;
        let track = format
            .default_track()
            .or_else(|| format.tracks().first())
            .ok_or_else(|| "音频流无有效音轨".to_string())?;
        let track_id = track.id;
        let params = track.codec_params.clone();

        let mut decoder = PersistentAudioDecoder::new(out_sr, out_ch);
        decoder.ensure_decoder(&params)?;

        let mut announced_playing = false;
        let mut trigger_ready = || {
            if !announced_playing && !stop_for_dec.load(Ordering::Acquire) {
                announced_playing = true;
                render_state.set_fade_target(1.0, fade_in_ms, out_sr);
                (on_status)(StreamWorkerEvent::Playing {
                    bitrate_kbps,
                    codec: codec.clone(),
                });
            }
        };

        decoder.decode_format_packets(
            &mut *format,
            track_id,
            &producer,
            &stop_for_dec,
            &mut trigger_ready,
        )?;
        Ok(())
    })
    .await
    .map_err(|e| format!("流解码任务异常: {e}"))?;

    if dec_res.is_err() {
        local_cancel.store(true, Ordering::Release);
        net_task.abort();
        return dec_res;
    }

    let net_res = net_task.await.map_err(|e| format!("流读取任务异常: {e}"))?;
    dec_res?;
    net_res
}

async fn resolve_hls_media_playlist(
    client: &reqwest::Client,
    url: &str,
    user_agent: &str,
) -> Result<String, String> {
    let resp = client
        .get(url)
        .timeout(Duration::from_secs(10))
        .header("User-Agent", user_agent)
        .send()
        .await
        .map_err(|e| format!("获取 HLS 主清单失败: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("HLS 主清单返回 HTTP {}", resp.status()));
    }

    let text = read_bounded_text(resp, MAX_PLAYLIST_BYTES).await?;

    let mut best_audio_uri: Option<String> = None;
    for line in text.lines() {
        if line.starts_with("#EXT-X-MEDIA:") && line.contains("TYPE=AUDIO") {
            if let Some(uri) = extract_hls_quoted_attr(line, "URI") {
                best_audio_uri = Some(resolve_relative_url(url, uri));
            }
        }
    }
    if let Some(audio_uri) = best_audio_uri {
        return Ok(audio_uri);
    }

    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut best_variant: Option<(u64, String)> = None;
    for i in 0..lines.len() {
        if lines[i].starts_with("#EXT-X-STREAM-INF:") {
            let bw = extract_hls_attr(lines[i], "BANDWIDTH")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(u64::MAX);
            if let Some(next_url) = lines.get(i + 1) {
                if !next_url.is_empty() && !next_url.starts_with('#') {
                    if best_variant.as_ref().is_none_or(|(b, _)| bw < *b) {
                        best_variant = Some((bw, resolve_relative_url(url, next_url)));
                    }
                }
            }
        }
    }
    if let Some((_, v_url)) = best_variant {
        return Ok(v_url);
    }

    Ok(url.to_string())
}

fn extract_hls_quoted_attr<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}=\"");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

fn extract_hls_attr<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}=");
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let val = rest.split(',').next()?.trim().trim_matches('"');
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

fn resolve_relative_url(base: &str, uri: &str) -> String {
    if uri.starts_with("http://") || uri.starts_with("https://") {
        return uri.to_string();
    }
    if let Ok(parsed_base) = reqwest::Url::parse(base) {
        if let Ok(joined) = parsed_base.join(uri) {
            return joined.to_string();
        }
    }
    uri.to_string()
}

fn looks_like_mp4(bytes: &[u8]) -> bool {
    bytes.len() >= 8
        && (&bytes[4..8] == b"ftyp" || &bytes[4..8] == b"styp" || &bytes[4..8] == b"moof")
}

fn looks_like_mpeg_ts(bytes: &[u8]) -> bool {
    bytes.len() >= 376 && bytes[0] == 0x47 && bytes[188] == 0x47
}

/// Minimal pure-Rust MPEG-TS audio PES extractor (extracts AAC/MP3 audio payload from 188-byte TS packets).
fn extract_audio_from_mpeg_ts(ts: &[u8]) -> Vec<u8> {
    let mut audio_pid: Option<u16> = None;
    let mut out = Vec::with_capacity(ts.len() / 4);

    for pkt in ts.chunks_exact(188) {
        if pkt[0] != 0x47 {
            continue;
        }
        let pusi = (pkt[1] & 0x40) != 0;
        let pid = (((pkt[1] & 0x1F) as u16) << 8) | (pkt[2] as u16);
        let afc = (pkt[3] >> 4) & 0x03;

        let mut off = 4usize;
        if afc == 2 {
            continue;
        }
        if afc == 3 {
            let af_len = pkt[4] as usize;
            off = 5 + af_len;
        }
        if off >= 188 {
            continue;
        }

        let payload = &pkt[off..];
        if pusi && payload.len() >= 9 && payload[0] == 0 && payload[1] == 0 && payload[2] == 1 {
            let stream_id = payload[3];
            if (0xC0..=0xDF).contains(&stream_id) {
                audio_pid = Some(pid);
                let pes_hdr_len = payload[8] as usize;
                let data_start = 9 + pes_hdr_len;
                if data_start < payload.len() {
                    out.extend_from_slice(&payload[data_start..]);
                }
            }
        } else if Some(pid) == audio_pid {
            out.extend_from_slice(payload);
        }
    }

    out
}

async fn sleep_interruptible(dur: Duration, stop_flag: &AtomicBool) {
    let deadline = std::time::Instant::now() + dur;
    while std::time::Instant::now() < deadline {
        if stop_flag.load(Ordering::Acquire) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}
