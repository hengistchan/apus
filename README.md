<div align="center">

<img src="./docs/assets/icon-192.png" alt="Apus App Icon" width="84" height="84" />

# Apus

**Snap, record, annotate, extract text, and pin — in a blink.**

An open-source, ultra-fast native desktop screenshot & screen recording app built with **Rust** and **Native Shell (NSH)**.<br/>
Crafted for **macOS 15+** today, architected cleanly for Windows, Linux, and future TSX extensibility.

[![Version](https://img.shields.io/badge/version-v0.2.4-0ea5e9.svg?style=flat-square)](https://github.com/hengistchan/apus/releases)
[![macOS 15+](https://img.shields.io/badge/macOS-15%2B-18181b.svg?style=flat-square&logo=apple&logoColor=white)](#quick-start)
[![Rust & NSH](https://img.shields.io/badge/Rust-NSH%200.11-f97316.svg?style=flat-square&logo=rust&logoColor=white)](#architecture)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-3b82f6.svg?style=flat-square)](./LICENSE-MIT)

**[English](./README.md)** · [简体中文](./README.zh-CN.md)

[Website](https://apus.rivus.cc/) · [Install](#-quick-start) · [Features](#-features) · [Shortcuts](#%EF%B8%8F-shortcuts) · [Memory & Performance](#-lean-by-design) · [Architecture](#%EF%B8%8F-architecture)

<br/>

<img src="./docs/assets/hero.jpg" alt="Apus — Snap, Record, Annotate & Pin at 120fps" width="860" />

</div>

---

## At a Glance

Apus lives quietly in your menu bar with **zero Dock clutter**. Hit one hotkey to freeze every monitor at native Retina sharpness or start a hardware-accelerated recording — without ever opening a heavy standalone editor window.

<table>
  <tr>
    <td width="50%" valign="top">
      <strong>🎬 Crash-Resilient 120fps Recording</strong><br/>
      <code>SCStream</code> + <code>AVAssetWriter</code> fMP4 with 10s periodic fragments, H.264/HEVC at <strong>30/60/120 FPS</strong> (ProMotion), compact GIFs, audio &amp; mic, click ripples, and Keystroke HUD.
    </td>
    <td width="50%" valign="top">
      <strong>🎯 Native Retina &amp; Smart Snap</strong><br/>
      Per-display <code>ScreenCaptureKit</code> capture with Display P3 ICC export, 120fps window &amp; optional <code>AXUIElement</code> snap, and a GPU-rendered circular pixel loupe.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <strong>✏️ Inline Toolbar &amp; 4-Way Redaction</strong><br/>
      Compact frosted-glass capsule beneath your selection with vector shapes, step markers, IME-aware text, Gaussian blur &amp; mosaic (area or brush), and full Undo/Redo.
    </td>
    <td width="50%" valign="top">
      <strong>📜 Scroll, Offline OCR &amp; Smart Pin</strong><br/>
      Bidirectional scrolling capture with live side-pane preview, offline Apple Vision OCR in an isolated worker process, and 120fps cursor-anchored floating pins.
    </td>
  </tr>
</table>

---

## ✨ Features

### 🎬 Hardware-Accelerated Screen Recording (fMP4 & GIF)
Press `⌘⇧R` (or choose **Record Screen** from the menu bar) to select any window or region with Smart Snap and configure recording inline:

- **fMP4 (H.264 / HEVC) at 30 / 60 / 120 FPS**: Powered by macOS 15+ `ScreenCaptureKit` (`SCStream` + `AVAssetWriter`) with hardware Media Engine encoding and **ProMotion 120 FPS** support.
- **Crash-Resilient Fragments & Error Telemetry**: Writes periodic 10s `moof` + `mdat` movie fragments so completed segments stay playable even after unexpected interruption. `SCStreamDelegate` captures unexpected stream errors, logs frame/audio drop counts, and surfaces non-fatal warnings directly in the preview modal alongside salvaged footage.
- **Crisp, Compact GIFs (10 / 15 FPS)**: GPU-side downscaling with cursor capture, frame-delta dirty-rectangle compression, Lanczos-3 scaling, and Wu + Oklab palette optimization.
- **System Audio, Microphone & Presentation Overlays**: Self-audio exclusion prevents feedback loops; optional click highlight ripples and an adaptive-width Keystroke HUD pill record cleanly into MP4/GIF (honoring macOS Reduce Motion).
- **Floating HUD, Inline Trim & Instant Preview**: Minimal pill outside the capture region with elapsed timer, **Pause/Resume**, live **Mic meter**, optional **Countdown**, and Stop (`■`). Stopping opens a native preview modal with streaming Frame 0 playback, **In/Out timeline Trim handles** (lossless MP4 passthrough + GIF frame trimming), **Open in Player**, **Save (`⌘S`)**, **Copy (`⌘C`)**, or **Discard** (asks to confirm before deleting the unsaved recording).

<div align="center">
  <img src="./docs/assets/recording-preview.png" alt="Apus v0.2.4 Recording Preview & Timeline Trim" width="760" />
</div>

### 🎯 Instant Multi-Monitor Capture & Smart Snap
- **Per-Display Retina Freeze**: Captures every connected display in parallel via `ScreenCaptureKit` at its native `backingScaleFactor` — crisp on mixed 1x/2x setups, with Display P3 ICC profile preservation on PNG export.
- **120fps Window & UI-Element Snap**: Window geometry is snapshotted once at trigger time for zero-latency hovering. Enable optional Accessibility (`AXUIElement`) snap in Preferences for button-level precision.
- **Circular Pixel Loupe**: Anti-aliased magnifier with high-contrast outer-black / inner-white reticle, `#HEX (x, y)` readout, 4-quadrant auto-flip, and one-key copy (`C`).

<div align="center">
  <img src="./docs/assets/smart-snap-loupe.png" alt="Apus Smart Snap and Circular Pixel Loupe" width="820" />
</div>

### ✏️ Lightweight Inline Toolbar & Annotations
No heavy standalone editor. Everything lives in a frosted-glass capsule right beneath your selection — auto-flipping near screen edges, with customizable tool order in Preferences.

- **Vector & Text Tools**: Arrow, Rectangle, Ellipse, Line, Freehand Pen, Highlighter, Numbered Steps, IME-aware Text, and Spotlight cutouts — with secondary drag/resize editing and Undo/Redo (`⌘Z` / `⌘⇧Z`).
- **4-Way Redaction**: Switch between pixelated mosaic and smooth Gaussian blur in both area-drag and freehand brush modes.
- **Multi-Format Export & QR Detection**: Save as PNG, JPEG, or WebP (with Display P3 ICC profile and safe PNG fallback for oversized WebP), plus offline QR/barcode detection pills with one-click copy or URL open.

<div align="center">
  <img src="./docs/assets/annotations-toolbar.png" alt="Apus Inline Frosted-Glass Toolbar and Annotations" width="820" />
</div>

### 📜 Bidirectional Scrolling Screenshot
Capture long web pages, chats, or code files seamlessly: `SCStream` streams frames off the main thread while `ScrollStitcher` aligns **upward and downward** scrolling automatically, with a live `O(1)` tail-window side preview pane and Lanczos-3 downsampling. Save, copy, or pin the stitched result in one click.

### 🔍 In-Selection Offline OCR
Press `O` to run Apple Vision (`VNRecognizeTextRequest`) completely offline. Text blocks highlight directly over your selection — click or drag-select across English, Simplified/Traditional Chinese, or code, and press `⌘C` to copy.

<div align="center">
  <img src="./docs/assets/in-selection-ocr.png" alt="Apus In-Selection Offline OCR" width="820" />
</div>

### 📌 Smart Pin-to-Screen
Press `P` to float any capture as a borderless, always-on-top reference window. The menu-bar item **Pin Clipboard** and `apus://pin-clipboard` pin the current clipboard image or text card:
- **Cursor-Anchored 120fps Zoom**: Two-finger pinch, scroll wheel, or drag any edge/corner with locked aspect ratio.
- **Opacity Control**: `⌘ + Scroll` (or `[` / `]`) to dial transparency.
- **In-Pin OCR**: Press `O` on any pin to select and copy text straight off it.
- **Click-through**: Press `C` to let clicks pass through the pin, then unlock from the pill.
- **Minimal Chrome**: Right-click or hover `⋯` for quick actions; double-click or `Esc` to dismiss.

<div align="center">
  <img src="./docs/assets/smart-pin.png" alt="Apus v0.2.4 Floating Smart Pin" width="460" />
</div>

### ⚙️ Native macOS Preferences
Clean bilingual (English / 简体中文) Preferences with dark & light modes, live global hotkey switching, toolbar customization, Display P3 / sRGB color profile selector, custom save directory picker, **Launch at Login**, **in-app Update Check**, and progressive privacy permission controls.

<div align="center">
  <img src="./docs/assets/preferences-general.png" alt="Apus v0.2.4 Preferences" width="520" />
</div>

### ⚡ Lean by Design
Apus uses a 4-layer memory reclamation strategy so heavy captures never leave permanent bloat in your menu bar:
1. **Bounded Caches & Zero Prebake**: Global NSH image cache capped at `64 MiB` (`256 MiB` default reduced), native hardware `<video>` streaming preview (zero eager RGBA frame-cache decoding), and on-demand GIF export.
2. **Isolated Single-Upload OCR Worker**: Apple Vision text + barcode recognition runs in a single IPC upload inside a dedicated `--vision-worker` subprocess that exits after 25s idle — keeping 50–140 MB of Espresso/BNNS weights out of the main process.
3. **Explicit Eviction on Close**: Closing Overlay, Pin, Scroll, or Recording Preview drops backing buffers immediately and clears NSH's image cache via `nsh_core::image::budget().clear()`.
4. **OS Page Reclamation**: Debounced `malloc_zone_pressure_relief(NULL, 0)` returns freed dirty pages back to macOS 550ms after teardown.

---

## ⌨️ Shortcuts

<details>
<summary><b>Click to expand shortcuts cheat sheet</b></summary>

<br/>

| Context | Action | Shortcut |
| :--- | :--- | :--- |
| **Global** | Freeze all displays & start screenshot | `⌘⇧X` *(customizable)* |
| **Global** | Select region & start screen recording | `⌘⇧R` *(customizable)* |
| **Capture Overlay** | Copy hovered pixel `#HEX` | `C` |
| **Capture Overlay** | In-selection offline OCR | `O` |
| **Capture Overlay** | Pin selection to screen | `P` |
| **Capture Overlay** | Copy image (or selected OCR text) | `⌘C` / `Enter` |
| **Capture Overlay** | Save PNG to default / custom folder | `⌘S` |
| **Capture Overlay** | Undo / Redo annotation | `⌘Z` / `⌘⇧Z` |
| **Capture Overlay** | Cancel while hovering before dragging | `Right-click` |
| **Capture Overlay** | Exit OCR / cancel capture | `Esc` |
| **Recording Preview** | Play / Pause | `Space` |
| **Recording Preview** | Step ±100ms / ±1s | `←` / `→` (`Shift` for ±1s) |
| **Recording Preview** | Set In / Out trim bound | `[` / `]` |
| **Recording Preview** | Save / Copy recording | `⌘S` / `⌘C` |
| **Recording Preview** | Discard (asks to confirm) | `Esc` / close |
| **Smart Pin** | Cursor-anchored zoom | Pinch / `Scroll` / drag edge |
| **Smart Pin** | Adjust opacity | `⌘ + Scroll` or `[` / `]` |
| **Smart Pin** | Reset 100% scale & opacity | `0` |
| **Smart Pin** | Quick actions menu | `Right-click` |
| **Smart Pin** | Toggle click-through | `C` |
| **Smart Pin** | Pin clipboard image or text | Menu bar · Pin Clipboard |

</details>

---

## 🚀 Quick Start

### Homebrew (Recommended · macOS 15+)
```bash
brew tap hengistchan/apus https://github.com/hengistchan/apus
brew trust hengistchan/apus   # required on Homebrew 7+
brew install --cask apus
```
Upgrade anytime:
```bash
brew update && brew upgrade --cask hengistchan/apus/apus
```

### Build from Source
Requires **macOS 15+** (Apple Silicon or Intel) and **Rust** (edition 2024).

```bash
git clone https://github.com/hengistchan/apus.git
cd apus

# Launch menu-bar app
cargo run -p apus-app

# Or build a standalone signed .app bundle -> target/bundle/Apus.app
./scripts/bundle-macos.sh
```

> **Progressive Permissions & Persistent Signing**: Only **Screen Recording** is requested on first capture. **Accessibility** (UI-element Smart Snap) and **Microphone** (voice recording) are strictly opt-in. Starting with `v0.1.3`, releases are signed with a persistent certificate so macOS preserves grants across future updates. Upgrading from an older ad-hoc build (`<= v0.1.2`)? Open **Preferences → Permissions**, click **Reset & Re-register**, toggle the switches on (status updates automatically), and click **Restart Apus**.

---

## 🏗️ Architecture

Apus enforces a strict DAG so core logic stays 100% pure Rust and platform backends remain isolated:

```text
nsh.json        # NSH v0.11.0 manifest (overlay/screenSaver levels, accessory mode, TSX hook)
crates/
├── core/       # Pure Rust domain logic (coords, Smart Snap, annotations, scroll stitching, GIF quantizer, fMP4 box utils)
├── platform/   # OS traits + macOS 15+ backend (ScreenCaptureKit, AVAssetWriter fMP4, CoreImage GPU filters, Vision worker v3, objc2)
└── app/        # NSH v0.11.0 Pure Rust views (overlay, pin, scroll, recording/preview, settings), AppBridge & nsh-testing suites
scripts/        # macOS bundling, signing, icon generation & E2E verification
```

<details>
<summary><b>Development & Verification Commands</b></summary>

```bash
# Formatting, strict Clippy, unit + headless UI tests, benchmark targets
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check --workspace --benches
bash -n scripts/*.sh

# Automated E2E memory profiling suite (Flows A–D)
cargo test -p apus-app --test e2e_memory -- --nocapture --test-threads=1

# Benchmarks & release hardware perf tests
cargo bench -p apus-core
cargo bench -p apus-app
cargo test -p apus-platform --release -- --ignored --nocapture
```

</details>

Want to contribute a **Windows** or **Linux** backend? All OS integrations live behind traits in [`crates/platform/src/traits.rs`](./crates/platform/src/traits.rs). See [CONTRIBUTING.md](./CONTRIBUTING.md) and [AGENTS.md](./AGENTS.md).

---

## 📄 License

Dual-licensed under either [MIT](./LICENSE-MIT) or [Apache-2.0](./LICENSE-APACHE), at your option.
