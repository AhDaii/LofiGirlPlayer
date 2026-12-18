<h1 align="center">Lofi Girl Player</h1>

<p align="center">
  <strong>English</strong> · <a href="./README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  An ultra-lightweight, pure-Rust desktop floating radio player for <strong>Lofi Girl</strong> YouTube live streams.<br />
  Switch live lo-fi stations like skipping tracks — minimal footprint, native audio quality, zero browser bloat.
</p>

<p align="center">
  <a href="https://github.com/AhDaii/LofiGirlPlayer/actions/workflows/ci.yml">
    <img src="https://github.com/AhDaii/LofiGirlPlayer/actions/workflows/ci.yml/badge.svg" alt="CI" />
  </a>
  <a href="https://github.com/AhDaii/LofiGirlPlayer/actions/workflows/release.yml">
    <img src="https://github.com/AhDaii/LofiGirlPlayer/actions/workflows/release.yml/badge.svg" alt="Release" />
  </a>
  <a href="https://github.com/AhDaii/LofiGirlPlayer/releases">
    <img src="https://img.shields.io/github/v/release/AhDaii/LofiGirlPlayer?color=f59e0b" alt="Latest Release" />
  </a>
  <a href="./LICENSE">
    <img src="https://img.shields.io/github/license/AhDaii/LofiGirlPlayer" alt="License" />
  </a>
</p>

<p align="center">
  <img src="./docs/assets/preview.png" alt="Lofi Girl Player UI Preview — A3 Studio Card, Mini Capsule & Settings" width="100%" />
</p>

---

## Why Lofi Girl Player?

Listening to Lofi Girl in a browser tab wastes hundreds of megabytes of RAM rendering looping video frames, burns battery decoding video you aren't watching, and makes switching between live channels clunky. **Lofi Girl Player** is engineered from the ground up in **Rust + Tauri v2 + Svelte 5** to solve every one of those pain points:

| Dimension | **Lofi Girl Player** | Browser Tab (YouTube Web) | Typical Electron Player |
| :--- | :--- | :--- | :--- |
| **Executable Size** | **~6 MB** standalone binary | Full browser required | 120 – 200 MB |
| **Background RAM** | **~9 – 12 MB** (WebView destroyed in tray) | 300 – 600 MB per tab | 150 – 350 MB |
| **Network Bandwidth** | **~18 KB/s** (`144 kbps` audio-only) | 1 – 4 Mbps (video + audio) | Often pulls full video |
| **Channel Switching** | **1-click floating card/capsule** + crossfade | Hunt tabs / search manually | Heavy page reloads |
| **External Dependencies** | **Zero** (pure-Rust Symphonia + CPAL) | Browser engine | Often bundles FFmpeg / yt-dlp |
| **Account Privacy** | **100% anonymous** (no login / cookies) | Logged into your Google account | Often requires cookies |

---

## Key Advantages in Detail

### 1. Pure-Rust Audiophile Playback Engine
- **Direct Audio-Only Live Streaming**: Fetches pure audio fMP4 segments directly (`144 kbps AAC-LC · 44.1 kHz` or `64 kbps` Data Saver) with zero video bandwidth wasted.
- **Gapless Persistent Decoding**: Reuses a persistent Symphonia AAC decoder across consecutive live segments so MDCT overlap-add state stays intact — **zero clicks, pops, or boundary gaps** during 24/7 study sessions.
- **Clean Resampling & Perceptual Volume**: 4-point Catmull-Rom cubic spline resampling matches native OS output sample rates (`44.1 kHz → 48 kHz` / USB DACs), paired with a perceptual quadratic volume curve and lock-free `ringbuf` rendering callback (zero mutexes or allocations on the real-time audio thread).
- **Silky, Low-Latency Channel Switching**: Fades out the outgoing channel **in parallel** with resolving the incoming channel, prewarms adjacent channels in the background, and triggers smooth fade-in after just `~160 ms` of PCM prebuffering.

### 2. Ultra-Low Memory & Power Efficiency
- **Destroy-on-Hide Tray Mode**: Minimizing/hiding the floating player destroys the WebView completely, reclaiming ~80–150 MB of UI memory while the pure-Rust audio engine continues playing smoothly at **~10 MB** private memory. Clicking the tray icon restores the floating UI right where you left it.
- **Destroy-on-Close Settings Window**: The independent Settings window is spawned on demand and destroys its WebView the instant you close it (0 MB idle overhead).
- **0% Network & Audio CPU While Paused**: Pausing cleanly fades out, halts live segment polling, and suspends the OS audio stream (`cpal::Stream::pause()`).
- **Persistent HTTP/2 Connection Pool & Edge Pacing**: Reuses warm HTTP/2 + TLS sockets across switches and paces live-edge requests to eliminate 80%+ redundant polling, auto-refreshing expiring URLs and recovering seamlessly from Wi-Fi hiccups or laptop sleep.

### 3. Crafted Desktop Floating UI / UX
- **Two Refined Floating Modes**:
  - **A3 Ultra-Compact Studio Card (`308 × 68 px`)**: Full-height `52 × 52 px` album art on the left, tight two-row controls on the right, and a smooth unfolding channel drawer accessible via cover art, title bar, or radio-wave icon.
  - **Mini Capsule (`224 × 40 px`)**: Stays a pure floating pill permanently — clicking the circular cover smoothly unfolds an exact-width floating channel popover directly underneath (or automatically flips **upward** when docked near the bottom taskbar so the capsule stays motionless under your cursor).
- **Adaptive Ambient Lighting**: Dynamically tints the frosted glass card and controls to match each station's vibe (Warm Study Amber, Synthwave Violet, Sleep Midnight Blue, Sakura Rose, Dark Ambient Emerald).
- **Built for 20+ Live Stations**: Fixed-height drawer with an ultra-slim `3.5 px` custom scrollbar and dynamic top/bottom fade masks.
- **Effortless Window Ergonomics**: Drag anywhere on the card, magnetic screen-edge snapping, remembered coordinates, always-on-top pin, and live opacity slider (`45% – 100%`).

### 4. Deep Native OS Integration & Flexible Networking
- **Hardware Media Keys Always Active**: Integrates **Windows SMTC** (using a dedicated hidden `HWND_MESSAGE` thread so keyboard Play/Pause/Next/Prev keys still work even when all WebViews are destroyed), **macOS Now Playing**, and **Linux MPRIS**.
- **Hot-Swappable Output Devices**: Defaults to following the system audio device, with a live device picker in Settings for headphones, external USB DACs, or speakers.
- **Smart Live Discovery + Custom Streams**: Automatically discovers all active livestreams on `@LofiGirl/streams` (with built-in fallback presets) and lets you add any custom YouTube live URL/Video ID or direct `.m3u8` / Icecast / MP3 / AAC / FLAC / OGG radio stream.
- **Native Proxy & Optional Fallback**: Supports native OS system proxy (Windows Registry / macOS SystemConfiguration), direct connection, or custom HTTP / SOCKS5 proxy with built-in latency testing, plus an optional `yt-dlp` fallback path if YouTube ever changes its player API.
- **Zero Account Risk**: Uses strictly anonymous, unauthenticated public requests — never touches your browser cookies or Google credentials.

---

## Download

Get prebuilt installers and standalone binaries from [GitHub Releases](https://github.com/AhDaii/LofiGirlPlayer/releases):

| Platform | Available Artifacts |
| :--- | :--- |
| **Windows (x64)** | `.msi` / `-setup.exe` installer, plus standalone `lofi-girl-player-windows-x64-portable.exe` |
| **macOS (Apple Silicon & Intel)** | `.dmg` (`aarch64` & `x86_64`) |
| **Linux (x64)** | `.AppImage` / `.deb` / `.rpm` |

---

## Development & Building

### Prerequisites

- Rust `stable` (`rustc` / `cargo`)
- Node.js `>= 20` & `pnpm`
- **Linux system packages**:
  ```bash
  sudo apt-get install -y \
    libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev \
    patchelf libasound2-dev libdbus-1-dev libssl-dev libxdo-dev
  ```

### Commands

```bash
# Install frontend dependencies
pnpm install

# Launch in development mode
pnpm tauri dev

# Frontend typecheck & production build
pnpm check && pnpm build

# Run offline deterministic Rust tests
cargo test --manifest-path src-tauri/Cargo.toml

# Run live @LofiGirl discovery & gapless AAC decoding E2E test (requires YouTube access)
cargo test --manifest-path src-tauri/Cargo.toml -- --ignored --nocapture

# Build optimized release installers / binaries
pnpm tauri build
```

---

## CI / CD Workflows

- **CI** ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)): Runs Svelte/TypeScript verification and cross-platform Rust compilation & unit tests across **Windows, macOS, and Ubuntu 22.04** on every push to `main` and pull request.
- **Release** ([`.github/workflows/release.yml`](.github/workflows/release.yml)): Automatically builds and publishes installers for **Windows x64**, **macOS (Apple Silicon & Intel)**, and **Linux x64** whenever a `v*` tag is pushed (or via manual `workflow_dispatch`).

---

## Disclaimer

This is an unofficial, fan-made desktop player for personal listening and is not affiliated with or endorsed by Lofi Girl or YouTube. All music and live broadcasts belong to their respective creators.

## License

[MIT](LICENSE)
