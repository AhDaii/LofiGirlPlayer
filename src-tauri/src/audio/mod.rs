pub mod output;
pub mod streamer;

use crate::audio::output::{AudioRenderState, OutputHandle};
use crate::audio::streamer::{run_stream_session, StreamSessionConfig, StreamWorkerEvent};
use crate::config::AppConfig;
use crate::youtube::resolver::{resolve_channel_stream, StreamResolverCache};
use crate::youtube::Channel;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackStatus {
    Stopped,
    Buffering,
    Playing,
    Paused,
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamDiagnostics {
    pub bitrate_kbps: Option<u32>,
    pub codec: Option<String>,
    pub error: Option<String>,
}

struct ActiveSession {
    stop_flag: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

/// Core pure-Rust audio controller owning CPAL output, lock-free ring buffer,
/// async live segment streaming, atomic generation-guarded channel switching, and cancellable prewarming.
pub struct AudioEngine {
    output: Mutex<Option<OutputHandle>>,
    render_state: Arc<AudioRenderState>,
    active_session: Mutex<Option<ActiveSession>>,
    prewarm_task: Mutex<Option<JoinHandle<()>>>,
    /// Serializes playback transition commits (stop/flush/spawn/pause) so concurrent requests can never race.
    transition_lock: tokio::sync::Mutex<()>,
    switch_generation: AtomicU64,
    pub cache: StreamResolverCache,
}

impl AudioEngine {
    pub fn new(initial_volume: f32, initial_muted: bool) -> Self {
        Self {
            output: Mutex::new(None),
            render_state: Arc::new(AudioRenderState::new(initial_volume, initial_muted)),
            active_session: Mutex::new(None),
            prewarm_task: Mutex::new(None),
            transition_lock: tokio::sync::Mutex::new(()),
            switch_generation: AtomicU64::new(0),
            cache: StreamResolverCache::default(),
        }
    }

    pub fn next_session_generation(&self) -> u64 {
        self.switch_generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn current_session_generation(&self) -> u64 {
        self.switch_generation.load(Ordering::Acquire)
    }

    fn ensure_output(
        &self,
        preferred_device: Option<String>,
    ) -> Result<(u32, u16, Arc<Mutex<ringbuf::HeapProd<f32>>>), String> {
        let mut guard = self.output.lock().map_err(|_| "音频引擎锁异常".to_string())?;
        if guard.is_none() {
            let handle = OutputHandle::start(preferred_device, self.render_state.clone())?;
            *guard = Some(handle);
        }
        let h = guard.as_ref().unwrap();
        Ok((h.sample_rate, h.channels, h.producer()))
    }

    pub fn set_volume(&self, volume: f32) {
        self.render_state.set_volume(volume);
    }

    pub fn set_muted(&self, muted: bool) {
        self.render_state.set_muted(muted);
    }

    /// Transactionally switch audio output device. Callers should pause/stop active decoding first
    /// so the decoder is cleanly restarted with the new device's sample rate and channel count.
    pub fn switch_output_device(
        &self,
        device_name: Option<String>,
        keep_playing: bool,
    ) -> Result<(), String> {
        let mut guard = self.output.lock().map_err(|_| "音频引擎锁异常".to_string())?;
        if let Some(handle) = guard.as_mut() {
            handle.switch_device(device_name, keep_playing)?;
        } else {
            let handle = OutputHandle::start(device_name, self.render_state.clone())?;
            if keep_playing {
                handle.play();
            }
            *guard = Some(handle);
        }
        Ok(())
    }

    /// Smoothly fade out the outgoing channel IN PARALLEL with resolving the incoming channel,
    /// then commit the switch atomically under `transition_lock` gated by `session_gen`.
    pub async fn play_channel(
        &self,
        session_gen: u64,
        channel: Channel,
        client: reqwest::Client,
        config: &AppConfig,
        on_status: Arc<dyn Fn(StreamWorkerEvent) + Send + Sync>,
    ) -> Result<bool, String> {
        let (out_sr, out_ch, producer) = self.ensure_output(config.audio_device.clone())?;
        let cache_gen = self.cache.current_generation();
        let proxy_for_ytdlp = config.ytdlp_proxy();

        let fade_out_ms = (config.crossfade_ms / 2).min(220);
        let should_fade =
            self.has_active_session() && fade_out_ms > 0 && self.render_state.current_fade() > 0.02;

        // Kick off outgoing fade-out AND incoming stream resolution concurrently!
        let fade_fut = async {
            if should_fade {
                self.render_state.set_fade_target(0.0, fade_out_ms, out_sr);
                tokio::time::sleep(std::time::Duration::from_millis(fade_out_ms as u64)).await;
            }
        };

        let resolve_fut = async {
            if let Some(cached) = self.cache.get_fresh(&channel.id).await {
                return Ok(cached);
            }
            let res = resolve_channel_stream(
                &client,
                &channel,
                &config.audio_quality,
                &proxy_for_ytdlp,
                &config.ytdlp_path,
            )
            .await;
            if let Ok(ref resolved) = res {
                self.cache
                    .insert_if_gen(channel.id.clone(), resolved.clone(), cache_gen)
                    .await;
            }
            res
        };

        let ((), pre_resolved_res) = tokio::join!(fade_fut, resolve_fut);

        // Atomic commit section: re-verify generation so concurrent switches can NEVER race!
        let _commit_guard = self.transition_lock.lock().await;
        if self.switch_generation.load(Ordering::Acquire) != session_gen {
            return Ok(false);
        }

        // Stop previous streaming worker cleanly and flush stale PCM
        self.stop_active_session_inner();
        self.render_state.set_fade_target(0.0, 1, out_sr);
        self.render_state.request_flush();

        // Ensure CPAL output stream is running
        if let Ok(guard) = self.output.lock() {
            if let Some(h) = guard.as_ref() {
                h.play();
            }
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let session_cfg = StreamSessionConfig {
            channel,
            client,
            proxy_mode: config.proxy_mode.clone(),
            proxy_url: config.proxy_url.clone(),
            quality: config.audio_quality.clone(),
            proxy_for_ytdlp,
            ytdlp_path: config.ytdlp_path.clone(),
            cache: self.cache.clone(),
            cache_gen,
            pre_resolved: pre_resolved_res.ok(),
            producer,
            render_state: self.render_state.clone(),
            out_sample_rate: out_sr,
            out_channels: out_ch,
            crossfade_ms: config.crossfade_ms,
            stop_flag: stop_flag.clone(),
            on_status,
        };

        let task = tokio::spawn(async move {
            run_stream_session(session_cfg).await;
        });

        if let Ok(mut guard) = self.active_session.lock() {
            *guard = Some(ActiveSession { stop_flag, task });
        }

        Ok(true)
    }

    /// Gracefully fade out, stop network streaming (0 bandwidth/CPU while paused), and pause CPAL.
    /// Re-checks `session_gen` under `transition_lock` after fading so an older pause can never stop newer playback!
    pub async fn pause_or_stop(&self, fade_ms: u32) -> bool {
        let gen = self.next_session_generation();

        let out_sr = self
            .output
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|h| h.sample_rate))
            .unwrap_or(48_000);

        if fade_ms > 0 && self.render_state.current_fade() > 0.02 {
            self.render_state.set_fade_target(0.0, fade_ms, out_sr);
            tokio::time::sleep(std::time::Duration::from_millis(fade_ms as u64)).await;
        }

        let _commit_guard = self.transition_lock.lock().await;
        if self.switch_generation.load(Ordering::Acquire) != gen {
            return false;
        }

        self.stop_active_session_inner();
        self.render_state.request_flush();

        if let Ok(guard) = self.output.lock() {
            if let Some(h) = guard.as_ref() {
                h.pause();
            }
        }
        true
    }

    /// Cancel any in-flight background prewarming (called on channel switch or network/quality settings change).
    pub fn cancel_prewarm(&self) {
        if let Ok(mut guard) = self.prewarm_task.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }

    /// Background-prewarm stream manifests for adjacent channels using the shared pooled HTTP client.
    /// Automatically cancels any previous prewarm batch and validates cache generation before inserting.
    pub fn prewarm_channels(
        &self,
        channels: Vec<Channel>,
        client: reqwest::Client,
        config: AppConfig,
    ) {
        self.cancel_prewarm();
        if !config.prewarm_adjacent || channels.is_empty() {
            return;
        }

        let cache = self.cache.clone();
        let cache_gen = cache.current_generation();
        let proxy_for_ytdlp = config.ytdlp_proxy();

        let handle = tokio::spawn(async move {
            for ch in channels.into_iter().take(2) {
                if cache.current_generation() != cache_gen {
                    return;
                }
                if cache.get_fresh(&ch.id).await.is_some() {
                    continue;
                }
                if let Ok(stream) = resolve_channel_stream(
                    &client,
                    &ch,
                    &config.audio_quality,
                    &proxy_for_ytdlp,
                    &config.ytdlp_path,
                )
                .await
                {
                    cache.insert_if_gen(ch.id, stream, cache_gen).await;
                }
            }
        });

        if let Ok(mut guard) = self.prewarm_task.lock() {
            *guard = Some(handle);
        }
    }

    fn has_active_session(&self) -> bool {
        self.active_session
            .lock()
            .ok()
            .is_some_and(|g| g.is_some())
    }

    fn stop_active_session_inner(&self) {
        if let Ok(mut guard) = self.active_session.lock() {
            if let Some(session) = guard.take() {
                session.stop_flag.store(true, Ordering::Release);
                session.task.abort();
            }
        }
    }
}
