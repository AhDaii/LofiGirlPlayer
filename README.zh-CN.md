# Lofi Girl Player

<p align="center">
  <a href="./README.md">English</a> | <strong>简体中文</strong>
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

基于 **Rust + Tauri v2 + Svelte 5** 开发的极轻量跨平台 **Lofi Girl 直播电台悬浮窗播放器**。像切歌一样丝滑切换 Lofi Girl 实时直播频道，兼顾高音质、极低内存占用与小巧体积。

---

## 核心特性

- **纯 Rust 原生音频引擎**：无 FFmpeg、无 Electron、无外部依赖，直接解析 `@LofiGirl` 实时直播纯音频流（`144 kbps AAC-LC · 44.1 kHz` / `64 kbps` 省流量），持久 Symphonia 解码器无缝跨分片播放 + Catmull-Rom 三次插值重采样 + 对数听感音量曲线 + 并行淡出解析丝滑切台。
- **极致轻量与极省内存**：Windows 单文件 Release 体积仅 **~6 MB**；隐藏至系统托盘时自动销毁悬浮窗 WebView，仅保留纯 Rust 音频内核后台常驻（私有内存约 ~10 MB）。
- **克制且顺手的桌面悬浮窗交互**：
  - **A3 紧凑悬浮微卡**（`308 × 68 px`）与 **迷你胶囊**（`224 × 40 px`）自由切换；
  - 迷你胶囊点击圆形封面直接在其下方（靠近屏幕底边自动向上锚定）平滑延伸等宽悬浮频道列表；
  - 支持 20+ 频道的纤细自定义滚动条与上下渐隐遮罩、始终置顶、不透明度调节、记住位置与屏幕边缘磁吸吸附；
  - 独立轻量设置窗口，关闭即销毁 WebView 释放内存。
- **系统级集成**：
  - 跨平台系统媒体键与媒体卡片集成（**Windows SMTC** 使用独立隐藏消息窗口，销毁 WebView 后仍可用键盘多媒体键控制 / **macOS Now Playing** / **Linux MPRIS**）；
  - 自动发现 `@LofiGirl` 在线直播 + 内置兜底 + 支持自定义添加任意 YouTube 直播或 `.m3u8` / 音频直链；
  - 支持原生系统代理 / 直连 / 自定义 HTTP & SOCKS5 代理（含连通性测速），并预留可选 `yt-dlp` 兜底路径；
  - **完全匿名拉流**：不登录、不读取浏览器 Cookie，与个人 Google 账号零关联。

---

## 下载安装

前往 [GitHub Releases](https://github.com/AhDaii/LofiGirlPlayer/releases) 下载对应平台版本：

- **Windows (x64)**：`.msi` / `-setup.exe` 安装包，或单文件绿色版 `lofi-girl-player-windows-x64-portable.exe`
- **macOS (Apple Silicon & Intel)**：`.dmg`
- **Linux (x64)**：`.AppImage` / `.deb` / `.rpm`

---

## 开发与构建

### 环境要求

- Rust `stable`（`rustc` / `cargo`）
- Node.js `>= 20` 与 `pnpm`
- **Linux 额外依赖**：
  ```bash
  sudo apt-get install -y \
    libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev \
    patchelf libasound2-dev libdbus-1-dev libssl-dev libxdo-dev
  ```

### 常用命令

```bash
# 安装前端依赖
pnpm install

# 启动开发模式
pnpm tauri dev

# 前端类型检查与生产构建
pnpm check && pnpm build

# 运行离线单元测试
cargo test --manifest-path src-tauri/Cargo.toml

# 运行真实 @LofiGirl 直播流端到端解码测试（需联网访问 YouTube）
cargo test --manifest-path src-tauri/Cargo.toml -- --ignored --nocapture

# 构建生产单文件 / 安装包
pnpm tauri build
```

---

## CI / CD 工作流

- **CI** ([`.github/workflows/ci.yml`](.github/workflows/ci.yml))：每次推送到 `main` 或发起 PR 时，自动在 **Windows / macOS / Ubuntu 22.04** 三平台执行前端检查打包与 Rust 编译测试。
- **Release** ([`.github/workflows/release.yml`](.github/workflows/release.yml))：推送 `v*` 标签（例如 `git tag v0.1.0 && git push origin v0.1.0`）或在 Actions 页面手动触发，自动构建并发布全平台安装包到 GitHub Releases。

## 开源协议

[MIT](LICENSE)
