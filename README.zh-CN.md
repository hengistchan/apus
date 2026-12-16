<div align="center">

# Captr

**截取、录屏、标注、离线识字、悬浮贴图 —— 一气呵成。**

一款基于 **Rust** 与 **Native Shell (NSH)** 打造的开源、原生极速现代桌面截图与录屏应用。<br/>
专为 macOS 15+ 深度打磨，架构上已为跨平台（Windows / Linux）后端与未来 TSX 扩展做好准备。

[English](./README.md) · [简体中文](./README.zh-CN.md)

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](./LICENSE-MIT)
[![Platform: macOS 15+](https://img.shields.io/badge/macOS-15%2B-18181B.svg)](#快速上手)
[![Built with Rust & NSH](https://img.shields.io/badge/Rust-NSH-orange.svg)](#架构概览)

<br/>

<img src="./docs/assets/hero.jpg" alt="Captr — 120fps 截图、录屏、标注与贴图" width="860" />

</div>

---

## 为什么做 Captr？

很多截图录屏工具要么笨重卡顿（套壳 Electron、每次截完都要弹出厚重的独立编辑器），要么把高清录屏、滚动长截图、离线 OCR、悬浮贴图这些高频刚需锁在付费墙后面。

**Captr** 安静地常驻在菜单栏，不占 Dock 图标。按下快捷键的一瞬间，既可以原生 Retina 分辨率并行冻结所有屏幕，也能直接拉框开启硬件加速的 MP4 / GIF 录屏；120fps 丝滑吸附窗口、顺手画个箭头或打上微信同款模糊马赛克、流式拼接滚动长图、直接离线提取文字，或者把关键信息钉在桌面上对照参考 —— 全程不打断你的心流。

---

## 核心能力

### 🎬 硬件加速录屏（MP4 & GIF）
按下 `⌘⇧R`（或从菜单栏点击 **录屏**），通过智能吸附快速框选任意窗口或区域，在选区下方磨砂胶囊条中直接配置并开录：
- **MP4（H.264 / HEVC，30 / 60 FPS）**：基于 macOS 15+ `ScreenCaptureKit`（`SCStream` + `SCRecordingOutput`）走硬件 Media Engine 零拷贝编码。可在通用兼容的 **H.264** 与体积省近一半、更锐利的 **HEVC** 之间一键切换。
- **高画质紧凑 GIF（10 / 15 FPS）**：GPU 硬件端直接完成缩放与光标采集，配合帧间差分脏矩形裁剪（静止帧零字节合并延迟）与 Wu 最小方差 + Oklab 感知调色板优化，画面清晰且体积小巧。
- **系统音频与麦克风录制**：支持同时录制系统内录声音（自动排除应用自身音频，杜绝回环啸叫）与麦克风人声（渐进式按需授权，点击允许后自动选中）。
- **演示高亮与按键回显**：支持在录制准备栏一键开启鼠标点击波纹高亮（左键天蓝/右键珊瑚红）与底部自适应宽度悬浮按键回显（Keystroke HUD，按录制区域 80% 与 560px 上限动态排布并平滑渐隐），直接清晰录进 MP4 与 GIF，并自动遵循系统「减弱动态效果」。
- **轻量录制悬浮条、时间轴裁剪 & 录后即时预览**：录制中在选区外显示极简时长与停止（`■`）悬浮胶囊（也可随时再按 `⌘⇧R` 全局停止）。停止后自动弹出原生预览窗口，支持流式首帧秒开、**进度条左右首尾裁剪手柄**（MP4 无损秒裁 / GIF 帧区间裁剪）、**用播放器打开**、**保存到本地（`⌘S`）**、**复制到剪贴板（`⌘C`）**或**放弃（`Esc`）**。

### 🎯 瞬时多屏冻结与智能吸附
- **多屏混合 DPI 原生高清**：基于 `ScreenCaptureKit` 并行抓取每块显示器的物理像素画面，自动适配 1x / 2x 混合缩放，不残留系统光标。
- **120fps 窗口与控件级吸附**：触发瞬间缓存窗口 Z-Order 几何信息，移动鼠标零延迟吸附；在偏好设置中按需开启辅助功能权限后，还能进一步实现 `AXUIElement` 控件级精准吸附。
- **GPU 渲染圆形像素放大镜**：真正的抗锯齿圆形裁切，外黑内白双层中心准星在纯白/纯黑背景下都一目了然；下方附带等宽字体 `#HEX (x, y)` 色值胶囊、四象限防裁切自动翻转，按 `C` 一键复制色值。

<div align="center">
  <img src="./docs/assets/smart-snap-loupe.png" alt="Captr 智能吸附与圆形像素放大镜" width="820" />
</div>

### ✏️ 轻量磨砂胶囊条与全套标注工具
没有多余的重型编辑窗口。工具条以克制的磨砂玻璃胶囊形态紧贴选区下方，靠近屏幕边缘时自动向上翻转或停靠底边，**二级属性栏永远朝远离选区的方向展开，绝不遮挡画面**，且支持在偏好设置中自定义工具顺序与显隐。

<div align="center">
  <img src="./docs/assets/annotations-toolbar.png" alt="Captr 磨砂悬浮工具栏与矢量标注" width="820" />
</div>

- **丰富的矢量与文字标注**：内置箭头、矩形、椭圆、直线、自由画笔、荧光笔、序号步骤标记、支持中文输入法的文字标注以及聚光灯高亮镂空；支持多色预设、粗细切换（`S / M / L`）、已提交图形的二次拖拽与端点调整，以及完整撤销/重做（`⌘Z` / `⌘⇧Z`）。
- **四合一打码（像素马赛克 × 高斯模糊，框选 × 自由涂抹）**：既支持经典方块马赛克，也内置类似微信/飞书的平滑高斯模糊；既可以框选一片区域，也可以像画笔一样自由涂抹。

### 📜 双向流式滚动长截图
面对长网页、长聊天记录或超长代码文件，点击滚动截屏即可基于 `SCStream` 后台流式采集，由独立的 `ScrollStitcher` 在后台线程实时完成**向下与向上双向无缝拼接**，完成后一键保存、复制或贴图。

### 🔍 选区内离线原位 OCR
按下 `O`（或点击 **OCR**），直接调用 macOS 原生 Apple Vision（`VNRecognizeTextRequest`）在本地约 150ms 内完成中英混排与代码识别。无需联网、不上传图片，直接在选区上单击或拖框选字，按 `⌘C` 即可复制。

<div align="center">
  <img src="./docs/assets/in-selection-ocr.png" alt="Captr 选区内原位离线 OCR" width="820" />
</div>

### 📌 增强型桌面贴图（Smart Pin）
按 `P` 将任意截图变成无边框置顶悬浮窗：
- **光标锚定 120fps 丝滑缩放**：支持触控板**双指捏合缩放**、鼠标滚轮缩放或拖拽边角等比缩放，围绕鼠标所在位置流畅缩放不掉帧。
- **透明度调节**：`⌘ + 滚轮`（或 `[` / `]`）实时调节贴图透明度。
- **贴图内直接 OCR**：对悬浮在桌面上的参考图直接按 `O` 即可选字复制。
- **极简交互**：右键或悬停右上角 `⋯` 展开微工具栏，双击或按 `Esc` 立即关闭。

### ⚙️ macOS 原生质感偏好设置
自动跟随 macOS 系统语言（支持简体中文 / English），支持深色与浅色主题、全局快捷键热切换、工具栏自定义、自定义保存目录选择器、**登录时启动（`SMAppService`）**、**应用内检查更新**以及渐进式隐私权限引导。

<div align="center">
  <img src="./docs/assets/preferences-general.png" alt="Captr 通用偏好设置" width="405" />
  &nbsp;
  <img src="./docs/assets/preferences-permissions.png" alt="Captr 权限与吸附设置" width="405" />
</div>

---

## 快捷键速查

| 场景 | 功能 | 快捷键 / 手势 |
| :--- | :--- | :--- |
| **全局** | 冻结所有屏幕并开始截图 | `⌘⇧X` *（可在设置中热切换）* |
| **全局** | 框选区域并开始录屏 | `⌘⇧R` *（可在设置中热切换）* |
| **截图遮罩** | 复制当前像素 `#HEX` 色值 | `C` |
| **截图遮罩** | 选区内离线 OCR 识字 | `O` |
| **截图遮罩** | 将选区钉在桌面上（贴图） | `P` |
| **截图遮罩** | 复制图片（或选中的 OCR 文字） | `⌘C` / `Enter` |
| **截图遮罩** | 保存 PNG 到默认/自定义目录 | `⌘S` |
| **截图遮罩** | 撤销 / 重做标注 | `⌘Z` / `⌘⇧Z` |
| **截图遮罩** | 悬停、尚未拖选时取消截图 | 右键 |
| **截图遮罩** | 退出 OCR / 取消截图 | `Esc` |
| **录屏预览** | 播放 / 暂停预览 | `Space` |
| **录屏预览** | 保存录屏 / 复制文件到剪贴板 | `⌘S` / `⌘C` |
| **录屏预览** | 放弃并关闭 | `Esc` |
| **悬浮贴图** | 光标锚定缩放贴图 | 双指捏合 / 滚轮 / 拖拽边角 |
| **悬浮贴图** | 调节透明度 | `⌘ + 滚轮` 或 `[` / `]` |
| **悬浮贴图** | 恢复 100% 大小与不透明 | `0` |
| **悬浮贴图** | 展开快捷菜单 | 右键点击 |

---

## 快速上手

### 通过 Homebrew 安装（推荐 · macOS 15+）
```bash
brew tap hengistchan/captr https://github.com/hengistchan/captr
brew trust hengistchan/captr   # Homebrew 7+ 首次需要信任第三方 Tap
brew install --cask captr
```
后续一键升级：
```bash
brew upgrade --cask captr
```

### 从源码运行
- **macOS 15+**（Apple Silicon / Intel）
- **Rust** 工具链（Edition 2024）

```bash
git clone https://github.com/hengistchan/captr.git
cd captr

# 启动菜单栏应用
cargo run -p captr-app
```

### 一键打包独立 `.app`
```bash
# 生成 target/bundle/Captr.app（内置 LSUIElement 配置、麦克风权限描述与本地签名）
./scripts/bundle-macos.sh
```

> **关于隐私权限**：首次截图或录屏时仅需授予**屏幕录制**权限；**辅助功能**（控件级智能吸附）与**麦克风**（录屏人声采集）均为按需渐进式授权，未开启时绝不打扰。

---

## 架构概览

Captr 采用严格的单向 Crate 依赖边界，确保核心领域逻辑零 OS/UI 依赖、100% 可单测，同时方便社区贡献跨平台后端：

```text
nsh.json        # NSH v0.10.0 应用清单（包含 overlay 与 screenSaver 窗口层级策略、菜单栏 Accessory 策略与 TSX 扩展入口）
crates/
├── core/       # 纯 Rust 领域逻辑（坐标换算、智能吸附、矢量标注与模糊、滚动拼接、GIF 差分与量化、OCR/贴图状态机）
├── platform/   # 跨平台 Trait 抽象与 macOS 15+ 实现（ScreenCaptureKit / SCRecordingOutput / AVPlayer 音频预览 / objc2 / Apple Vision）
└── app/        # 基于 Native Shell (NSH v0.10.0) 的纯 Rust 视图（overlay / pin / scroll / 模块化 recording/preview / settings）、共享 icons.rs、AppBridge 与 nsh-testing 无头 UI 测试
scripts/
└── bundle-macos.sh
```

```bash
# 运行全部单元测试与 NSH 无头 UI 测试
cargo test --workspace

# 格式化、严格 Clippy、基准编译与脚本语法检查
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check --workspace --benches
bash -n scripts/*.sh

# 运行 Criterion 性能基准测试与 Release 硬件性能测试
cargo bench -p captr-core
cargo bench -p captr-app
cargo test -p captr-platform --release -- --ignored --nocapture
```

`captr-app` 当前以纯 Rust 模式运行在 **Native Shell (NSH) 0.10.0** 的 `nsh-platform-macos`（AppKit + Core Animation + CoreText）后端上，并通过 `captr_root()`（`crates/app/src/lib.rs`）、`AppBridge`（`crates/app/src/bridge.rs`）与 `nsh.json` 预留了 `#[native_module("captr/native")]` 扩展边界，未来无需重写核心与平台层即可无缝接入 TSX 视图或社区扩展。

欢迎共建 **Windows** / **Linux** 后端！所有系统能力均收敛在 `crates/platform/src/traits.rs` 中，详见 [CONTRIBUTING.md](./CONTRIBUTING.md) 与 [AGENTS.md](./AGENTS.md)。

---

## 开源协议

采用 [MIT](./LICENSE-MIT) 与 [Apache-2.0](./LICENSE-APACHE) 双许可协议，可任选其一使用。
