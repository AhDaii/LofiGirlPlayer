# Lofi Girl Player

<p align="center">
  <strong>English</strong> | <a href="./README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="https://github.com/AhDaii/LofiGirlPlayer/actions/workflows/ci.yml">
    <img src="https://github.com/AhDaii/LofiGirlPlayer/actions/workflows/ci.yml/badge.svg" alt="CI" />
  </a>
  <a href="https://github.com/AhDaii/LofiGirlPlayer/actions/workflows/release.yml">
    <img src="https://github.com/AhDaii/LofiGirlPlayer/actions/workflows/release.yml/badge.svg" alt="Release" />
  </a>
  <a href="./LICENSE">
    <img src="https://img.shields.io/github/license/AhDaii/LofiGirlPlayer" alt="License" />
  </a>
</p>

An ultra-lightweight, cross-platform desktop floating radio player for **Lofi Girl** YouTube live streams, built with **Rust + Tauri v2 + Svelte 5**.

Switch between live Lofi Girl radio channels as effortlessly as skipping tracks — with audiophile-grade pure-Rust playback, minimal memory usage, and a tiny standalone binary.

---

## Highlights

- **Pure-Rust Native Audio Engine**: Zero FFmpeg, zero Electron, zero external runtime dependencies. Directly resolves and decodes live audio-only streams (`144 kbps AAC-LC · 44.1 kHz` or `64 kbps` data-saver mode) using a persistent Symphonia decoder for gapless segment transitions, 4-point Catmull-Rom cubic resampling, perceptual volume scaling, and parallel fade-out/resolve smooth crossfade switching.
- **Ultra-Low Memory & Tiny Footprint**: Standalone Windows release binary is only **~6 MB**. Hiding the player to the system tray destroys the floating WebView and keeps only the pure-Rust audio core running in the background (~10 MB private memory).
- **Thoughtful Floating UI / UX**:
  - Switch seamlessly between the **A3 Ultra-Compact Studio Card** (`308 × 68 px`) and the **Mini Capsule** (`224 × 40 px`).
  - Click the circular cover art on the Mini Capsule to smoothly extend an aligned floating channel list directly underneath (or upward automatically when docked near the bottom edge).
  - Slim custom scrollbar with dynamic top/bottom fade masks for 20+ live channels, always-on-top pin, opacity slider, remembered position, and magnetic screen-edge snapping.
  - Independent lightweight Settings window that destroys its WebView immediately upon closing.
- **Native System Integration**:
  - Cross-platform media keys & OS media widget integration (**Windows SMTC** with a hidden message window so media keys keep working even after the WebView is destroyed, **macOS Now Playing**, and **Linux MPRIS**).
  - Automatic live discovery from `@LofiGirl/streams`, curated built-in fallback list, and support for custom YouTube live URLs or direct `.m3u8` / audio stream URLs.
  - Built-in proxy controls: native OS system proxy, direct connection, or custom HTTP / SOCKS5 proxy with live connectivity test, plus optional `yt-dlp` fallback path.
  - **Privacy-First Anonymous Playback**: Fully anonymous read-only requests — no Google account login, no browser cookie scraping, zero linkage to your personal account.

---

## Download

Grab the latest prebuilt installers and binaries from [GitHub Releases](https://github.com/AhDaii/LofiGirlPlayer/releases):

- **Windows (x64)**: `.msi` / `-setup.exe` installer, or standalone portable `lofi-girl-player-windows-x64-portable.exe`
- **macOS (Apple Silicon & Intel)**: `.dmg`
- **Linux (x64)**: `.AppImage` / `.deb` / `.rpm`

---

## Development & Building

### Prerequisites

- Rust `stable` (`rustc` / `cargo`)
- Node.js `>= 20` & `pnpm`
- **Linux additional packages**:
  ```bash
  sudo apt-get install -y \
    libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev \
    patchelf libasound2-dev libdbus-1-dev libssl-dev libxdo-dev
  ```

### Common Commands

```bash
# Install frontend dependencies
pnpm install

# Run in development mode
pnpm tauri dev

# Frontend typecheck & production bundle
pnpm check && pnpm build

# Run offline deterministic Rust unit tests
cargo test --manifest-path src-tauri/Cargo.toml

# Run live @LofiGirl discovery & gapless AAC decoding E2E test (requires YouTube access)
cargo test --manifest-path src-tauri/Cargo.toml -- --ignored --nocapture

# Build production application & installers
pnpm tauri build
```

---

## CI / CD Workflows

- **CI** ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)): Runs frontend typecheck/build plus cross-platform Rust compilation & unit tests on **Windows, macOS, and Ubuntu 22.04** on every push to `main` and pull request.
- **Release** ([`.github/workflows/release.yml`](.github/workflows/release.yml)): Triggered automatically on pushing a `v*` tag (e.g. `git tag v0.1.0 && git push origin v0.1.0`) or manually via `workflow_dispatch` to build and publish installers for Windows, macOS (arm64 + x64), and Linux.

---

## Disclaimer

This is an unofficial, fan-made desktop player for personal listening and is not affiliated with or endorsed by Lofi Girl or YouTube. All live radio audio belongs to their respective creators.

## License

[MIT](LICENSE)
