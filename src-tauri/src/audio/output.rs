use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use ringbuf::traits::{Consumer, Observer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
}

/// Shared lock-free playback parameters read by the real-time audio callback.
pub struct AudioRenderState {
    /// Target user volume [0.0, 1.0] stored as f32 bits.
    target_volume_bits: AtomicU32,
    /// Target envelope gain [0.0, 1.0] for smooth fade-in / fade-out / pause / crossfade.
    target_fade_bits: AtomicU32,
    /// Slew rate per frame for envelope transitions (higher = faster fade).
    fade_step_bits: AtomicU32,
    /// Muted flag.
    muted: AtomicBool,
    /// Signal callback to flush ring buffer once fade reaches near-silence.
    flush_requested: AtomicBool,
    /// Indicates whether audio callback currently has non-zero envelope (for graceful fade-out wait).
    current_fade_bits: AtomicU32,
}

impl AudioRenderState {
    pub fn new(volume: f32, muted: bool) -> Self {
        Self {
            target_volume_bits: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()),
            target_fade_bits: AtomicU32::new(0.0f32.to_bits()),
            fade_step_bits: AtomicU32::new(0.00012f32.to_bits()),
            muted: AtomicBool::new(muted),
            flush_requested: AtomicBool::new(false),
            current_fade_bits: AtomicU32::new(0.0f32.to_bits()),
        }
    }

    pub fn set_volume(&self, vol: f32) {
        self.target_volume_bits
            .store(vol.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_fade_target(&self, target: f32, duration_ms: u32, sample_rate: u32) {
        let clamped = target.clamp(0.0, 1.0);
        let frames = ((duration_ms as f64 / 1000.0) * sample_rate as f64).max(1.0);
        let step = (1.0 / frames) as f32;
        self.fade_step_bits
            .store(step.clamp(0.00001, 1.0).to_bits(), Ordering::Relaxed);
        self.target_fade_bits
            .store(clamped.to_bits(), Ordering::Relaxed);
    }

    pub fn request_flush(&self) {
        self.flush_requested.store(true, Ordering::Release);
    }

    pub fn current_fade(&self) -> f32 {
        f32::from_bits(self.current_fade_bits.load(Ordering::Relaxed))
    }

    fn effective_target_volume(&self) -> f32 {
        if self.muted.load(Ordering::Relaxed) {
            return 0.0;
        }
        let v = f32::from_bits(self.target_volume_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0);
        // Perceptual quadratic curve gives natural loudness & silky low-volume study control
        v * v
    }
}

/// Enumerate all available system audio output devices across Win / macOS / Linux.
pub fn list_output_devices() -> Vec<AudioDeviceInfo> {
    let host = cpal::default_host();
    let default_name = host.default_output_device().and_then(|d| d.name().ok());
    let mut devices = Vec::new();

    if let Ok(iter) = host.output_devices() {
        for dev in iter {
            if let Ok(name) = dev.name() {
                if !devices.iter().any(|d: &AudioDeviceInfo| d.name == name) {
                    let is_default = default_name.as_deref() == Some(name.as_str());
                    devices.push(AudioDeviceInfo { name, is_default });
                }
            }
        }
    }

    // Keep default device at the top of the list
    devices.sort_by(|a, b| b.is_default.cmp(&a.is_default).then_with(|| a.name.cmp(&b.name)));
    devices
}

/// Holds the active CPAL stream and producer end of the lock-free audio ring buffer.
/// Because `cpal::Stream` is !Send on some platforms, we own it on a dedicated lightweight
/// control thread or recreate it safely via channel messages!
pub struct OutputHandle {
    pub sample_rate: u32,
    pub channels: u16,
    producer: Arc<Mutex<HeapProd<f32>>>,
    render_state: Arc<AudioRenderState>,
    cmd_tx: std::sync::mpsc::Sender<OutputThreadCmd>,
}

enum OutputThreadCmd {
    Play,
    Pause,
    SwitchDevice {
        device_name: Option<String>,
        reply: std::sync::mpsc::Sender<Result<(u32, u16, HeapProd<f32>), String>>,
    },
}

impl OutputHandle {
    pub fn start(
        device_name: Option<String>,
        render_state: Arc<AudioRenderState>,
    ) -> Result<Self, String> {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<OutputThreadCmd>();
        let (init_tx, init_rx) =
            std::sync::mpsc::channel::<Result<(u32, u16, HeapProd<f32>), String>>();

        let state_for_thread = render_state.clone();
        std::thread::Builder::new()
            .name("lofi-audio-out".into())
            .spawn(move || {
                let mut active_stream: Option<Stream> = None;

                let open_device = |slot: &mut Option<Stream>,
                                   dev_name: Option<&str>|
                 -> Result<(u32, u16, HeapProd<f32>), String> {
                    // Build the replacement stream BEFORE dropping the working output so
                    // switching to an unavailable/broken device never destroys working audio.
                    let (stream, sr, ch, prod) =
                        build_cpal_stream(dev_name, state_for_thread.clone())?;
                    let _ = stream.pause();
                    let _old = slot.replace(stream);
                    Ok((sr, ch, prod))
                };

                let init_res = open_device(&mut active_stream, device_name.as_deref());
                let _ = init_tx.send(init_res);

                while let Ok(cmd) = cmd_rx.recv() {
                    match cmd {
                        OutputThreadCmd::Play => {
                            if let Some(s) = &active_stream {
                                let _ = s.play();
                            }
                        }
                        OutputThreadCmd::Pause => {
                            if let Some(s) = &active_stream {
                                let _ = s.pause();
                            }
                        }
                        OutputThreadCmd::SwitchDevice { device_name, reply } => {
                            let res = open_device(&mut active_stream, device_name.as_deref());
                            let _ = reply.send(res);
                        }
                    }
                }
            })
            .map_err(|e| format!("启动音频输出线程失败: {e}"))?;

        let (sample_rate, channels, prod) = init_rx
            .recv()
            .map_err(|_| "音频输出线程提前退出".to_string())??;

        Ok(Self {
            sample_rate,
            channels,
            producer: Arc::new(Mutex::new(prod)),
            render_state,
            cmd_tx,
        })
    }

    pub fn play(&self) {
        let _ = self.cmd_tx.send(OutputThreadCmd::Play);
    }

    pub fn pause(&self) {
        let _ = self.cmd_tx.send(OutputThreadCmd::Pause);
    }

    pub fn switch_device(&mut self, device_name: Option<String>, keep_playing: bool) -> Result<(), String> {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        self.cmd_tx
            .send(OutputThreadCmd::SwitchDevice {
                device_name,
                reply: reply_tx,
            })
            .map_err(|_| "音频输出线程未响应".to_string())?;

        let (sr, ch, new_prod) = reply_rx
            .recv()
            .map_err(|_| "切换音频设备失败".to_string())??;

        self.sample_rate = sr;
        self.channels = ch;
        if let Ok(mut guard) = self.producer.lock() {
            *guard = new_prod;
        }
        if keep_playing {
            self.play();
        }
        Ok(())
    }

    pub fn producer(&self) -> Arc<Mutex<HeapProd<f32>>> {
        self.producer.clone()
    }

    pub fn render_state(&self) -> Arc<AudioRenderState> {
        self.render_state.clone()
    }
}

fn build_cpal_stream(
    preferred_name: Option<&str>,
    render_state: Arc<AudioRenderState>,
) -> Result<(Stream, u32, u16, HeapProd<f32>), String> {
    let host = cpal::default_host();

    let device = if let Some(target) = preferred_name {
        host.output_devices()
            .ok()
            .and_then(|mut iter| iter.find(|d| d.name().ok().as_deref() == Some(target)))
            .or_else(|| host.default_output_device())
    } else {
        host.default_output_device()
    }
    .ok_or_else(|| "未找到可用的系统音频输出设备".to_string())?;

    let default_cfg = device
        .default_output_config()
        .map_err(|e| format!("读取音频设备默认配置失败: {e}"))?;

    let sample_format = default_cfg.sample_format();
    let sample_rate = default_cfg.sample_rate().0;
    let channels = default_cfg.channels().max(1);
    let stream_config: StreamConfig = default_cfg.into();

    // ~2.0 seconds bounded stereo/multichannel ring buffer (~768 KB @ 48kHz stereo f32)
    let rb_samples = (sample_rate as usize) * (channels as usize) * 2;
    let rb = HeapRb::<f32>::new(rb_samples);
    let (prod, cons) = rb.split();

    let err_fn = |err| {
        log::error!("cpal audio stream error: {err}");
    };

    let stream = match sample_format {
        SampleFormat::F32 => build_typed_stream::<f32>(&device, &stream_config, cons, render_state, err_fn, |s| s),
        SampleFormat::I16 => build_typed_stream::<i16>(&device, &stream_config, cons, render_state, err_fn, |s| {
            (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
        }),
        SampleFormat::U16 => build_typed_stream::<u16>(&device, &stream_config, cons, render_state, err_fn, |s| {
            ((s.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32) as u16
        }),
        other => return Err(format!("不支持的音频采样格式: {other:?}")),
    }
    .map_err(|e| format!("创建音频输出流失败: {e}"))?;

    Ok((stream, sample_rate, channels, prod))
}

fn build_typed_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut cons: HeapCons<f32>,
    state: Arc<AudioRenderState>,
    err_fn: impl FnMut(cpal::StreamError) + Send + 'static,
    convert: impl Fn(f32) -> T + Send + 'static,
) -> Result<Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample,
{
    let channels = config.channels.max(1) as usize;
    let mut current_vol = state.effective_target_volume();
    let mut current_fade = 0.0f32;
    let vol_slew = 0.0025f32;

    device.build_output_stream(
        config,
        move |output: &mut [T], _| {
            if state.flush_requested.swap(false, Ordering::AcqRel) {
                let len = cons.occupied_len();
                cons.skip(len);
            }

            let target_vol = state.effective_target_volume();
            let target_fade = f32::from_bits(state.target_fade_bits.load(Ordering::Relaxed));
            let fade_step = f32::from_bits(state.fade_step_bits.load(Ordering::Relaxed));

            for frame in output.chunks_mut(channels) {
                // Smooth volume slew (eliminates zipper noise when dragging slider)
                current_vol += (target_vol - current_vol) * vol_slew;

                // Smooth linear envelope ramp (fade-in / fade-out / pause / crossfade)
                if (current_fade - target_fade).abs() <= fade_step {
                    current_fade = target_fade;
                } else if current_fade < target_fade {
                    current_fade += fade_step;
                } else {
                    current_fade -= fade_step;
                }

                let gain = current_vol * current_fade;

                if cons.occupied_len() >= channels {
                    for ch_out in frame.iter_mut() {
                        let sample = cons.try_pop().unwrap_or(0.0);
                        *ch_out = convert(sample * gain);
                    }
                } else {
                    for ch_out in frame.iter_mut() {
                        *ch_out = convert(0.0);
                    }
                }
            }

            state
                .current_fade_bits
                .store(current_fade.to_bits(), Ordering::Relaxed);
        },
        err_fn,
        None,
    )
}

/// High-quality 4-point Catmull-Rom cubic spline stereo resampler (zero extra dependencies).
/// Smoothly converts any input sample rate (e.g., 44.1kHz or 22.05kHz) to device rate (e.g., 48kHz)
/// with dramatically lower aliasing than linear interpolation.
pub struct CubicResampler {
    in_rate: u32,
    out_rate: u32,
    channels: usize,
    pos: f64,
    /// Last 4 frames kept for cubic history: [frame_n-3, frame_n-2, frame_n-1, frame_n]
    history: Vec<f32>,
    /// Reusable scratch buffer eliminating per-frame heap allocations on the audio hot path.
    work_buf: Vec<f32>,
    initialized: bool,
}

impl CubicResampler {
    pub fn new(in_rate: u32, out_rate: u32, channels: usize) -> Self {
        let ch = channels.max(1);
        Self {
            in_rate: in_rate.max(1),
            out_rate: out_rate.max(1),
            channels: ch,
            pos: 0.0,
            history: vec![0.0; 4 * ch],
            work_buf: Vec::with_capacity(2048 * ch),
            initialized: false,
        }
    }

    pub fn matches(&self, in_rate: u32, out_rate: u32, channels: usize) -> bool {
        self.in_rate == in_rate && self.out_rate == out_rate && self.channels == channels
    }

    pub fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        output.clear();
        let ch = self.channels;
        let in_frames = input.len() / ch;
        if in_frames == 0 {
            return;
        }

        if self.in_rate == self.out_rate {
            output.extend_from_slice(&input[..in_frames * ch]);
            return;
        }

        // Reuse contiguous scratch buffer: [4 history frames | new input frames]
        self.work_buf.clear();
        let needed = (4 + in_frames) * ch;
        if self.work_buf.capacity() < needed {
            self.work_buf.reserve(needed - self.work_buf.capacity());
        }
        if !self.initialized {
            // Seed history with first input frame to avoid startup impulse click
            for _ in 0..4 {
                self.work_buf.extend_from_slice(&input[..ch]);
            }
            self.initialized = true;
            self.pos = 1.0;
        } else {
            self.work_buf.extend_from_slice(&self.history);
        }
        self.work_buf.extend_from_slice(&input[..in_frames * ch]);

        let total_frames = 4 + in_frames;
        let ratio = self.in_rate as f64 / self.out_rate as f64;
        let max_pos = (total_frames - 2) as f64;

        let estimated_out = ((in_frames as f64 / ratio) as usize + 8) * ch;
        if output.capacity() < estimated_out {
            output.reserve(estimated_out - output.capacity());
        }

        let buf = self.work_buf.as_slice();
        while self.pos < max_pos {
            let i1 = self.pos.floor() as usize;
            let t = (self.pos - i1 as f64) as f32;
            let i0 = i1.saturating_sub(1);
            let i2 = (i1 + 1).min(total_frames - 1);
            let i3 = (i1 + 2).min(total_frames - 1);

            for c in 0..ch {
                let y0 = buf[i0 * ch + c];
                let y1 = buf[i1 * ch + c];
                let y2 = buf[i2 * ch + c];
                let y3 = buf[i3 * ch + c];

                // Catmull-Rom cubic interpolation
                let c0 = y1;
                let c1 = 0.5 * (y2 - y0);
                let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
                let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
                let val = ((c3 * t + c2) * t + c1) * t + c0;
                output.push(val.clamp(-1.0, 1.0));
            }

            self.pos += ratio;
        }

        // Preserve last 4 frames for next call and rebase pos
        let start_tail = (total_frames - 4) * ch;
        self.history.copy_from_slice(&buf[start_tail..]);
        self.pos -= in_frames as f64;
        if self.pos < 1.0 {
            self.pos = 1.0;
        }
    }
}
