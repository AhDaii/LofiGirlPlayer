<h1 align="center">Lofi Girl Player</h1>

<p align="center">
  <a href="./README.md">English</a> · <strong>简体中文</strong>
</p>

<p align="center">
  基于 <strong>Rust + Tauri v2 + Svelte 5</strong> 开发的极轻量跨平台 <strong>Lofi Girl 直播电台悬浮窗播放器</strong>。<br />
  像切歌一样丝滑切换 Lofi Girl 实时直播频道 —— 高音质、极低内存占用、小巧单文件、远离浏览器标签页臃肿。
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
  <img src="./docs/assets/preview.png" alt="Lofi Girl Player 界面预览 — A3 紧凑悬浮微卡、迷你胶囊与独立设置窗" width="100%" />
</p>

---

## 为什么选择 Lofi Girl Player？

在浏览器标签页挂着 Lofi Girl 听歌，不仅要白白消耗几百 MB 内存渲染循环动画、白白拉取视频流耗电耗流量，切台也必须在网页里来回翻找。**Lofi Girl Player** 从底层用纯 Rust 重写音频管线并搭配极轻量原生悬浮窗，直击上述痛点：

| 对比维度 | **Lofi Girl Player** | 浏览器网页版 YouTube | 常见 Electron 桌面套壳 |
| :--- | :--- | :--- | :--- |
| **程序体积** | **约 6 MB** 单文件免安装 | 依赖庞大浏览器 | 120 – 200 MB |
| **后台播放内存** | **约 9 – 12 MB**（隐藏即销毁 WebView） | 单标签 300 – 600 MB | 150 – 350 MB |
| **网络流量开销** | **约 18 KB/s**（`144 kbps` 纯音频） | 1 – 4 Mbps（连带视频流） | 通常仍拉取完整视频 |
| **切台交互体验** | **桌面悬浮一键切台** + 淡入淡出过渡 | 翻找标签页 / 手动搜索 | 重载页面卡顿 |
| **外部运行依赖** | **零依赖**（内置纯 Rust 解码与播放） | 浏览器引擎 | 常需捆绑 FFmpeg / yt-dlp |
| **账号隐私安全** | **全程完全匿名**（无登录、不读 Cookie） | 绑定个人 Google 账号 | 常需导入浏览器 Cookie |

---

## 核心优势详解

### 1. 纯 Rust 高音质音频管线
- **直拉纯音频直播流**：绕过视频轨道，直接拉取高音质纯音频 fMP4 流（`144 kbps AAC-LC · 44.1 kHz`，支持切换 `64 kbps` 省流量模式），零视频流量浪费。
- **跨分片无缝持久解码**：连续直播分片复用同一个 Symphonia AAC 解码器实例，完整保持 MDCT 重叠相加状态，24/7 长时间学习挂机**无拼接爆音、无卡顿断层**。
- **高保真重采样与对数音量曲线**：内置 4 点 Catmull-Rom 三次插值重采样无缝适配系统采样率（如 `44.1 kHz → 48 kHz` 或外置 USB DAC），搭配符合人耳听感的音量曲线与无锁 `ringbuf` 实时音频回调（回调线程零锁、零分配）。
- **丝滑低延迟切台**：切台时**上一频道淡出**与**新频道流解析**并行执行，并后台预热相邻频道；新频道仅需预缓冲约 `160 ms` PCM 即刻平滑淡入出声。

### 2. 极致性能、低内存与低功耗
- **托盘极省内存模式（销毁 WebView）**：收起悬浮窗至系统托盘时自动销毁 WebView，瞬间释放 80–150 MB 渲染内存，仅保留纯 Rust 音频内核后台常驻（私有内存约 **~10 MB**）；点击托盘图标即可在原位置秒速恢复悬浮窗。
- **独立设置窗关闭即销毁**：设置窗口按需创建，关闭后立即销毁其 WebView，闲置占用为 0 MB。
- **暂停即零消耗**：暂停播放时优雅淡出并立即停止网络分片拉取、挂起系统音频输出流（`cpal::Stream::pause()`），CPU 与带宽归零。
- **持久化 HTTP/2 连接池与智能节流**：全局复用 HTTP/2 + TLS 长连接，直播边缘智能节流减少 80%+ 无效轮询；支持签名链接过期无感续期、断网波动退避自愈及电脑休眠唤醒后自动追帧。

### 3. 克制精致的悬浮窗 UI / UX
- **双形态无缝切换**：
  - **A3 超紧凑微卡（`308 × 68 px`）**：左侧全高 `52 × 52 px` 封面，右侧两行紧致控制；点击封面、标题栏或右下电台信号图标均可平滑展开频道列表。
  - **迷你胶囊（`224 × 40 px`）**：始终保持精致完整的胶囊形态不变形；点击左侧圆形封面即可在胶囊正下方平滑滑出等宽悬浮频道列表（贴近底边任务栏时自动改为**向上锚定展开**，胶囊原地不动不跑偏）。
- **随台自适应氛围光效**：根据当前电台风格动态呈现柔和的半透明氛围色（暖琥珀 Study、紫红 Synthwave、静谧深蓝 Sleep、樱花粉 Asian/Jazz、幽绿 Dark Ambient）。
- **轻松承载 20+ 直播频道**：抽屉定高并配备 `3.5 px` 极细自定义滚动条与动态上下渐隐遮罩。
- **贴心桌面操控**：卡片空白处随手拖拽、屏幕四边磁吸对齐、自动记住位置、始终置顶开关与 `45% – 100%` 实时透明度滑块。

### 4. 系统级集成与灵活网络策略
- **多媒体键全天候可用**：原生接入 **Windows SMTC**（独立隐藏 `HWND_MESSAGE` 消息线程，**销毁悬浮窗后键盘多媒体键依然有效**）、**macOS Now Playing** 与 **Linux MPRIS**。
- **音频输出设备热切换**：默认跟随系统输出，设置页支持随时切换耳机、外置 DAC 或桌面音箱。
- **实时发现 + 自由扩展**：自动拉取 `@LofiGirl/streams` 实时在线直播（支持内置预设兜底），并可在设置中自定义添加任意 YouTube 直播链接/ID 或直链 `.m3u8` / Icecast / MP3 / AAC / FLAC / OGG 网络电台。
- **原生代理与可选兜底**：支持原生系统代理（Windows 注册表 / macOS SystemConfiguration）、直连或自定义 HTTP / SOCKS5 代理（内置一键连通性测速），并预留可选 `yt-dlp` 兜底路径应对未来接口变动。
- **完全匿名零封号风险**：全部请求均为无登录态公开只读请求，不读取浏览器 Cookie，与个人 Google 账号零关联。

---

## 下载安装

前往 [GitHub Releases](https://github.com/AhDaii/LofiGirlPlayer/releases) 下载对应平台版本：

| 平台 | 提供产物 |
| :--- | :--- |
| **Windows (x64)** | `.msi` / `-setup.exe` 安装包，以及单文件绿色版 `lofi-girl-player-windows-x64-portable.exe` |
| **macOS (Apple Silicon & Intel)** | `.dmg`（同时提供 `aarch64` 与 `x86_64`） |
| **Linux (x64)** | `.AppImage` / `.deb` / `.rpm` |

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
- **Release** ([`.github/workflows/release.yml`](.github/workflows/release.yml))：推送 `v*` 标签（如 `git tag v0.1.0 && git push origin v0.1.0`）或在 Actions 页面手动触发，自动构建并发布全平台安装包到 GitHub Releases。

---

## 免责声明

本项目为个人自用与学习交流开发的非官方第三方桌面播放器，与 Lofi Girl 或 YouTube 无官方关联。所有直播音频版权归原作者所有。

## 开源协议

[MIT](LICENSE)
