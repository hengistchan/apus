<div align="center">

<img src="./docs/assets/icon-192.png" alt="Apus 应用图标" width="84" height="84" />

# Apus

**截取、录屏、标注、离线识字、悬浮贴图 —— 一气呵成。**

基于 **Rust** 与 **Native Shell (NSH)** 打造的开源、原生极速桌面截图与录屏应用。<br/>
为 **macOS 15+** 深度打磨，架构上已为 Windows / Linux 跨平台后端与未来 TSX 扩展做好准备。

[![Version](https://img.shields.io/badge/version-v0.2.4-0ea5e9.svg?style=flat-square)](https://github.com/hengistchan/apus/releases)
[![macOS 15+](https://img.shields.io/badge/macOS-15%2B-18181b.svg?style=flat-square&logo=apple&logoColor=white)](#快速上手)
[![Rust & NSH](https://img.shields.io/badge/Rust-NSH%200.11-f97316.svg?style=flat-square&logo=rust&logoColor=white)](#架构概览)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-3b82f6.svg?style=flat-square)](./LICENSE-MIT)

[English](./README.md) · **[简体中文](./README.zh-CN.md)**

[官网](https://apus.rivus.cc/) · [安装](#-快速上手) · [核心能力](#-核心能力) · [快捷键](#%EF%B8%8F-快捷键速查) · [内存与性能](#-轻量克制的内存设计) · [架构](#%EF%B8%8F-架构概览)

<br/>

<img src="./docs/assets/hero.jpg" alt="Apus — 120fps 截图、录屏、标注与贴图" width="860" />

</div>

---

## 一眼看懂

Apus 安静常驻在菜单栏，**不占 Dock 图标**。按下快捷键即可原生 Retina 分辨率冻结所有屏幕，或直接拉框开启硬件加速录屏 —— 全程无需弹出厚重的独立编辑器。

<table>
  <tr>
    <td width="50%" valign="top">
      <strong>🎬 防崩溃 120fps 录屏</strong><br/>
      <code>SCStream</code> + <code>AVAssetWriter</code> 分段 fMP4（每 10s 落盘片段），支持 H.264/HEVC <strong>30/60/120 FPS</strong>（ProMotion）、高画质紧凑 GIF、音频/麦克风、点击波纹与按键回显。
    </td>
    <td width="50%" valign="top">
      <strong>🎯 原生 Retina 与智能吸附</strong><br/>
      按屏并行 <code>ScreenCaptureKit</code> 抓取并保留 Display P3 ICC 色彩配置，120fps 窗口/可选 <code>AXUIElement</code> 控件吸附，GPU 抗锯齿圆形放大镜。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <strong>✏️ 轻量胶囊栏与四合一打码</strong><br/>
      紧贴选区下方的磨砂工具条，内置矢量标注、序号步骤、中文输入法友好文字、像素马赛克/高斯模糊（框选 × 自由涂抹）以及完整撤销/重做。
    </td>
    <td width="50%" valign="top">
      <strong>📜 滚动长图、离线 OCR 与贴图</strong><br/>
      双向流式长截图与 <code>O(1)</code> 实时侧边预览、独立子进程离线 Apple Vision OCR，以及 120fps 光标锚定置顶贴图。
    </td>
  </tr>
</table>

---

## ✨ 核心能力

### 🎬 硬件加速录屏（fMP4 & GIF）
按下 `⌘⇧R`（或从菜单栏点击 **录屏**），通过智能吸附框选任意窗口或区域，在选区下方磨砂栏直接配置并开录：

- **fMP4（H.264 / HEVC，30 / 60 / 120 FPS）**：基于 macOS 15+ `ScreenCaptureKit`（`SCStream` + `AVAssetWriter`）走硬件 Media Engine 编码，支持 Apple Silicon **ProMotion 120 FPS**。
- **分段防崩溃与异常告警**：每 10 秒定期刷新 `moof` + `mdat` 片段，意外中断时已完成片段依然可播放；`SCStreamDelegate` 捕获异常停止事件、记录音视频丢帧遥测，并在预览弹窗 `status_note` 中提示中断原因，同时保留已抢救的视频文件。
- **高画质紧凑 GIF（10 / 15 FPS）**：GPU 缩放与光标采集，配合帧间差分脏矩形裁剪、Lanczos-3 重采样与 Wu + Oklab 调色板量化。
- **系统音频、麦克风与演示高亮**：自动排除应用自身音频杜绝啸叫；可选点击波纹高亮与自适应宽度按键回显（Keystroke HUD），自动遵循「减弱动态效果」。
- **极简悬浮条、时间轴裁剪 & 录后即时预览**：录制中在选区外显示时长、**暂停/继续**、实时**麦克风电平**、可选**倒计时**与停止（`■`）胶囊；停止后弹出原生预览窗，支持流式首帧秒开、**首尾裁剪手柄**（MP4 无损秒裁 / GIF 帧区间裁剪）、**用播放器打开**、**保存（`⌘S`）**、**复制（`⌘C`）**或**放弃**（删除未保存录制前会先确认）。

<div align="center">
  <img src="./docs/assets/recording-preview.png" alt="Apus v0.2.4 录屏预览与时间轴裁剪" width="760" />
</div>

### 🎯 瞬时多屏冻结与智能吸附
- **多屏混合 DPI 原生高清**：并行抓取每块显示器的物理像素画面，自动适配 1x / 2x 混合缩放，导出 PNG 时保留 Display P3 ICC 色彩配置。
- **120fps 窗口与控件级吸附**：触发瞬间缓存 Z-Order 几何信息，移动鼠标零延迟吸附；按需开启辅助功能权限后解锁 `AXUIElement` 控件级精准吸附。
- **圆形像素放大镜**：抗锯齿圆形裁切、外黑内白双层准星、`#HEX (x, y)` 胶囊、四象限自动翻转，按 `C` 一键复制色值。

<div align="center">
  <img src="./docs/assets/smart-snap-loupe.png" alt="Apus 智能吸附与圆形像素放大镜" width="820" />
</div>

### ✏️ 轻量磨砂胶囊条与标注
工具条以磨砂胶囊紧贴选区下方，靠近屏幕边缘自动翻转，支持在偏好设置中自定义工具顺序与显隐。

- **矢量与文字标注**：箭头、矩形、椭圆、直线、自由画笔、荧光笔、序号步骤、支持中文输入法的文字标注、聚光灯镂空；支持二次拖拽编辑与撤销/重做（`⌘Z` / `⌘⇧Z`）。
- **四合一打码**：经典像素马赛克 × 平滑高斯模糊，均支持框选与画笔涂抹。
- **多格式导出与二维码识别**：支持保存 PNG / JPEG / WebP（保留 Display P3 ICC 配置，超大 WebP 自动安全回退为 PNG），并内置离线二维码/条码识别胶囊，一键复制或打开链接。

<div align="center">
  <img src="./docs/assets/annotations-toolbar.png" alt="Apus 磨砂悬浮工具栏与矢量标注" width="820" />
</div>

### 📜 双向流式滚动长截图
后台 `SCStream` 流式采集 + `ScrollStitcher` 自动完成**向下与向上双向无缝拼接**，配备 `O(1)` 尾窗实时侧边预览与 Lanczos-3 缩放，完成后一键保存、复制或贴图。

### 🔍 选区内离线原位 OCR
按下 `O` 调用本地 Apple Vision（`VNRecognizeTextRequest`），无需联网、不上传图片，直接识别中英混排与代码，单击或拖框选字后按 `⌘C` 复制。

<div align="center">
  <img src="./docs/assets/in-selection-ocr.png" alt="Apus 选区内原位离线 OCR" width="820" />
</div>

### 📌 增强型桌面贴图（Smart Pin）
按 `P` 将任意截图变成无边框置顶悬浮窗。菜单栏 **贴出剪贴板** 与 `apus://pin-clipboard` 可将当前剪贴板图片或文字卡片贴出：
- **光标锚定 120fps 缩放**：触控板双指捏合、滚轮或拖拽边角等比缩放。
- **透明度调节**：`⌘ + 滚轮`（或 `[` / `]`）实时调整透明度。
- **贴图内直接 OCR**：对桌面悬浮贴图按 `O` 即可选字复制。
- **点击穿透**：按 `C` 让点击穿过贴图，再通过解锁胶囊恢复交互。
- **极简交互**：右键或悬停 `⋯` 展开微工具栏，双击或 `Esc` 关闭。

<div align="center">
  <img src="./docs/assets/smart-pin.png" alt="Apus v0.2.4 悬浮贴图" width="460" />
</div>

### ⚙️ macOS 原生偏好设置
双语（简体中文 / English）原生偏好设置窗口，支持深浅色主题、全局快捷键热切换、工具栏自定义、sRGB / Display P3 色彩配置、保存目录选择、**登录时启动**、**应用内检查更新**与渐进式权限管理。

<div align="center">
  <img src="./docs/assets/preferences-general.png" alt="Apus v0.2.4 偏好设置" width="520" />
</div>

### ⚡ 轻量克制的内存设计
Apus 内置 4 层内存回收闭环，避免重操作后常驻内存虚高：
1. **缓存预算上限与零预解码**：全局 NSH 图片缓存上限收紧至 `64 MiB`（默认 `256 MiB`），录屏预览采用原生硬件 `<video>` 流式回放（零全帧 RGBA 预解码缓存），GIF 导出按需触发。
2. **独立单次上传 OCR 子进程**：Apple Vision 文本与二维码合并为单次 IPC 上传，在 `--vision-worker` 子进程中执行，空闲 25 秒自动退出，避免 50–140 MB 模型权重常驻主进程。
3. **关闭即清缓冲与框架缓存**：关闭 Overlay / Pin / Scroll / 录屏预览时立即释放像素缓冲，并显式调用 `nsh_core::image::budget().clear()`。
4. **macOS 系统页归还**：防抖 550ms 后调用 `malloc_zone_pressure_relief(NULL, 0)` 将已释放脏页归还给系统。

---

## ⌨️ 快捷键速查

<details>
<summary><b>点击展开完整快捷键列表</b></summary>

<br/>

| 场景 | 功能 | 快捷键 / 手势 |
| :--- | :--- | :--- |
| **全局** | 冻结所有屏幕并开始截图 | `⌘⇧X` *（可自定义）* |
| **全局** | 框选区域并开始录屏 | `⌘⇧R` *（可自定义）* |
| **截图遮罩** | 复制当前像素 `#HEX` 色值 | `C` |
| **截图遮罩** | 选区内离线 OCR 识字 | `O` |
| **截图遮罩** | 将选区钉在桌面上（贴图） | `P` |
| **截图遮罩** | 复制图片（或选中的 OCR 文字） | `⌘C` / `Enter` |
| **截图遮罩** | 保存 PNG 到默认/自定义目录 | `⌘S` |
| **截图遮罩** | 撤销 / 重做标注 | `⌘Z` / `⌘⇧Z` |
| **截图遮罩** | 悬停未拖选时取消截图 | 右键 |
| **截图遮罩** | 退出 OCR / 取消截图 | `Esc` |
| **录屏预览** | 播放 / 暂停 | `Space` |
| **录屏预览** | 步进 ±100ms / ±1s | `←` / `→`（按住 `Shift` 为 ±1s） |
| **录屏预览** | 设置裁剪起 / 止点 | `[` / `]` |
| **录屏预览** | 保存 / 复制录屏 | `⌘S` / `⌘C` |
| **录屏预览** | 放弃录制（需确认） | `Esc` / 关闭窗口 |
| **悬浮贴图** | 光标锚定缩放 | 双指捏合 / 滚轮 / 拖拽边角 |
| **悬浮贴图** | 调节透明度 | `⌘ + 滚轮` 或 `[` / `]` |
| **悬浮贴图** | 恢复 100% 大小与不透明 | `0` |
| **悬浮贴图** | 展开快捷菜单 | 右键点击 |
| **悬浮贴图** | 切换点击穿透 | `C` |
| **悬浮贴图** | 贴出剪贴板图片或文字 | 菜单栏 · 贴出剪贴板 |

</details>

---

## 🚀 快速上手

### Homebrew 安装（推荐 · macOS 15+）
```bash
brew tap hengistchan/apus https://github.com/hengistchan/apus
brew trust hengistchan/apus   # Homebrew 7+ 首次需要信任第三方 Tap
brew install --cask apus
```
后续升级：
```bash
brew update && brew upgrade --cask hengistchan/apus/apus
```

### 从源码构建
需要 **macOS 15+**（Apple Silicon / Intel）与 **Rust** 工具链（Edition 2024）。

```bash
git clone https://github.com/hengistchan/apus.git
cd apus

# 启动菜单栏应用
cargo run -p apus-app

# 一键打包独立签名 .app -> target/bundle/Apus.app
./scripts/bundle-macos.sh
```

> **渐进式权限与持久化签名**：首次截图或录屏仅请求**屏幕录制**权限；**辅助功能**（控件级智能吸附）与**麦克风**（录屏人声采集）均为按需开启。自 `v0.1.3` 起发布包统一使用固定证书签名，授权一次后后续升级不再丢失权限；若从旧版（`<= v0.1.2`）升级遇到权限失效，只需在「偏好设置 → 权限」点击一键重置并重新注册，打开开关后重启 Apus 即可，无需手动删旧添新。

---

## 🏗️ 架构概览

Apus 保持严格的单向 Crate 依赖边界，确保核心领域逻辑零 OS/UI 依赖：

```text
nsh.json        # NSH v0.11.0 应用清单（overlay/screenSaver 窗口层级、菜单栏 Accessory 策略与 TSX 扩展入口）
crates/
├── core/       # 纯 Rust 领域逻辑（坐标换算、智能吸附、标注与模糊、滚动拼接、GIF 量化、fMP4 box 工具）
├── platform/   # 跨平台 Trait 与 macOS 15+ 后端（ScreenCaptureKit、AVAssetWriter fMP4、CoreImage GPU 滤镜、Vision v3 子进程、objc2）
└── app/        # NSH v0.11.0 纯 Rust 视图（overlay / pin / scroll / recording/preview / settings）、AppBridge 与 nsh-testing 测试
scripts/        # macOS 打包、签名、图标生成与 E2E 验证脚本
```

<details>
<summary><b>开发与验证命令</b></summary>

```bash
# 格式化、严格 Clippy、全量单元 + 无头 UI 测试、基准编译与脚本检查
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check --workspace --benches
bash -n scripts/*.sh

# 自动化端到端内存压测套件（Flows A–D）
cargo test -p apus-app --test e2e_memory -- --nocapture --test-threads=1

# 性能基准与 Release 硬件测试
cargo bench -p apus-core
cargo bench -p apus-app
cargo test -p apus-platform --release -- --ignored --nocapture
```

</details>

欢迎共建 **Windows** / **Linux** 后端！所有系统能力均收敛在 [`crates/platform/src/traits.rs`](./crates/platform/src/traits.rs)，详见 [CONTRIBUTING.md](./CONTRIBUTING.md) 与 [AGENTS.md](./AGENTS.md)。

---

## 📄 开源协议

采用 [MIT](./LICENSE-MIT) 与 [Apache-2.0](./LICENSE-APACHE) 双许可协议，可任选其一使用。
