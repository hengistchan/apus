<div align="center">

# Captr

**Snap, record, annotate, extract text, and pin — in a blink.**

An open-source, ultra-fast native desktop screenshot & screen recording app built with **Rust** and **Native Shell (NSH)**.<br/>
Crafted for macOS 15+ today, architected cleanly for Windows, Linux, and future TSX extensibility.

[English](./README.md) · [简体中文](./README.zh-CN.md)

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](./LICENSE-MIT)
[![Platform: macOS 15+](https://img.shields.io/badge/macOS-15%2B-18181B.svg)](#quick-start)
[![Built with Rust & NSH](https://img.shields.io/badge/Rust-NSH-orange.svg)](#architecture)

<br/>

<img src="./docs/assets/hero.jpg" alt="Captr — Snap, Record, Annotate & Pin at 120fps" width="860" />

</div>

---

## Why Captr?

Most capture tools either feel sluggish (Electron wrappers, heavy standalone editor windows) or lock everyday essentials like screen recording, scrolling capture, offline OCR, and floating pins behind paywalls.

**Captr** lives quietly in your menu bar with zero Dock clutter. Hit one hotkey to freeze every monitor at native Retina sharpness or start a hardware-accelerated MP4 / GIF screen recording. Snap to any window at 120fps, annotate with vector shapes or smooth Gaussian blur, stitch long scrolling pages, extract text with offline Apple Vision OCR, or pin a capture right on top of your workspace — all without ever leaving the screen you're working on.

---

## What It Does

### 🎬 Hardware-Accelerated Screen Recording (MP4 & GIF)
Press `⌘⇧R` (or pick **Record Screen** from the menu bar) to select any window or region with Smart Snap and configure recording inline:
- **MP4 (H.264 / HEVC) at 30 / 60 FPS**: Uses macOS 15+ `ScreenCaptureKit` (`SCStream` + `SCRecordingOutput`) for zero-copy hardware Media Engine encoding. Switch between universal **H.264** and compact high-clarity **HEVC** right in the setup bar.
- **Crisp, Compact GIFs at 10 / 15 FPS**: GPU-side hardware downscaling with cursor capture, frame-delta dirty-rectangle compression, and Wu's Minimum-Variance + Oklab palette optimization keep GIFs sharp and lightweight.
- **System Audio & Microphone**: Capture system audio (with automatic self-audio exclusion to prevent feedback loops) and toggle microphone input with progressive permission prompting.
- **Presentation Overlays (Clicks & Keystrokes)**: Optional live animated click highlight ripples and an adaptive-width floating Keystroke HUD pill (capped at 80% of the recording region / 560px with smooth fade-out) recorded right into your MP4/GIF (honoring macOS Reduce Motion).
- **Floating Recording HUD, Timeline Trim & Instant Preview**: A minimal floating pill shows live elapsed time and Stop (`■`) outside your capture region (press `⌘⇧R` again anytime to stop globally). Stopping opens a native preview modal with instant streaming Frame 0 playback, interactive **In/Out timeline Trim handles** (lossless MP4 Passthrough + GIF frame trimming), **Open in Player**, **Save to Disk (`⌘S`)**, **Copy to Clipboard (`⌘C`)**, or **Discard (`Esc`)**.

### 🎯 Instant Multi-Monitor Capture & Smart Snap
- **Per-Display Retina Freeze**: Captures all connected displays in parallel via `ScreenCaptureKit` at each screen's native `backingScaleFactor` — no blurry scaling on mixed 1x/2x setups, no stale cursor baked in.
- **120fps Window & UI-Element Snap**: Window geometry is snapshotted once at trigger time for zero-latency hovering. Enable optional Accessibility (`AXUIElement`) snap in Preferences for button-level precision — Captr degrades gracefully when it's off.
- **GPU-Rendered Circular Pixel Loupe**: Anti-aliased circular magnifier with a high-contrast outer-black / inner-white reticle, monospace `#HEX (x, y)` readout, automatic 4-quadrant edge flipping, and one-key color copying (`C`).

<div align="center">
  <img src="./docs/assets/smart-snap-loupe.png" alt="Captr Smart Snap and Circular Pixel Loupe" width="820" />
</div>

### ✏️ Lightweight Inline Toolbar & Full Annotation Suite
No heavy standalone editor window. Everything sits in a compact frosted-glass capsule right beneath your selection — automatically flipping above or docking inside near screen edges, with customizable tool order in Preferences.

<div align="center">
  <img src="./docs/assets/annotations-toolbar.png" alt="Captr Inline Frosted-Glass Toolbar and Annotations" width="820" />
</div>

- **Rich Vector & Text Annotations**: Arrow, Rectangle, Ellipse, Line, Freehand Pen, Highlighter, Numbered Step markers, IME-aware Text, and Spotlight cutouts — with preset colors, stroke widths (`S / M / L`), secondary drag/resize editing on committed shapes, and full Undo / Redo (`⌘Z` / `⌘⇧Z`).
- **4-Way Redaction (Pixelate × Gaussian Blur, Area × Brush)**: Switch effortlessly between classic pixelated mosaic and smooth WeChat/Feishu-style Gaussian blur — either by dragging a region or painting freehand with a brush.

### 📜 Bidirectional Scrolling Screenshot
Capture long web pages, chats, or code files seamlessly: `SCStream` streams live frames off the main thread while Captr's background `ScrollStitcher` aligns upward and downward scrolling automatically, then lets you save, copy, or pin the stitched result.

### 🔍 In-Selection Offline OCR
Press `O` (or click **OCR**) to run Apple Vision (`VNRecognizeTextRequest`) completely offline in ~150ms. Text blocks light up directly on top of your frozen selection — click or drag-select across English, Simplified/Traditional Chinese, or code, and hit `⌘C` to copy.

<div align="center">
  <img src="./docs/assets/in-selection-ocr.png" alt="Captr In-Selection Offline OCR" width="820" />
</div>

### 📌 Smart Pin-to-Screen
Press `P` to float any capture as a borderless, always-on-top reference window:
- **Cursor-Anchored 120fps Zoom**: Trackpad **two-finger pinch**, mouse scroll wheel, or drag any edge/corner with locked aspect ratio — smoothly anchored under your cursor without stutter.
- **Opacity**: Hold `⌘ + Scroll` (or `[` / `]`) to dial transparency.
- **Direct In-Pin OCR**: Press `O` on any floating pin to select and copy text straight off it.
- **Clean Chrome**: Right-click or hover the minimal `⋯` pill for quick actions; double-click or press `Esc` to dismiss.

### ⚙️ Native macOS Preferences
A clean, bilingual (English / 简体中文, auto-following macOS locale) Preferences window with dark & light modes, live global hotkey switching, toolbar customization, custom save directory picker, **Launch at Login (`SMAppService`)**, **in-app Update Check**, and progressive privacy permission controls.

<div align="center">
  <img src="./docs/assets/preferences-general.png" alt="Captr General Preferences" width="405" />
  &nbsp;
  <img src="./docs/assets/preferences-permissions.png" alt="Captr Permissions Preferences" width="405" />
</div>

---

## Shortcuts Cheat Sheet

| Context | Action | Shortcut |
| :--- | :--- | :--- |
| **Global** | Freeze all displays & start screenshot | `⌘⇧X` *(customizable in Preferences)* |
| **Global** | Select region & start screen recording | `⌘⇧R` *(customizable in Preferences)* |
| **Capture Overlay** | Copy hovered pixel `#HEX` | `C` |
| **Capture Overlay** | In-selection offline OCR | `O` |
| **Capture Overlay** | Pin selection to screen | `P` |
| **Capture Overlay** | Copy image (or selected OCR text) | `⌘C` / `Enter` |
| **Capture Overlay** | Save PNG to default / custom folder | `⌘S` |
| **Capture Overlay** | Undo / Redo annotation | `⌘Z` / `⌘⇧Z` |
| **Capture Overlay** | Cancel while hovering, before the drag starts | `Right-click` |
| **Capture Overlay** | Exit OCR / cancel capture | `Esc` |
| **Recording Preview** | Play / Pause preview | `Space` |
| **Recording Preview** | Save recording / Copy file to clipboard | `⌘S` / `⌘C` |
| **Recording Preview** | Discard & close | `Esc` |
| **Smart Pin** | Cursor-anchored zoom | Two-finger pinch / `Scroll` / drag edge |
| **Smart Pin** | Adjust opacity | `⌘ + Scroll` or `[` / `]` |
| **Smart Pin** | Reset 100% scale & opacity | `0` |
| **Smart Pin** | Open quick actions menu | `Right-click` |

---

## Quick Start

### Install via Homebrew (Recommended · macOS 15+)
```bash
brew tap hengistchan/captr https://github.com/hengistchan/captr
brew trust hengistchan/captr   # required on Homebrew 7+
brew install --cask captr
```
To upgrade later:
```bash
brew upgrade --cask captr
```

### Build from Source
- **macOS 15+** (Apple Silicon or Intel)
- **Rust** toolchain (edition 2024)

```bash
git clone https://github.com/hengistchan/captr.git
cd captr

# Launch the menu-bar app
cargo run -p captr-app
```

### Build a Standalone `.app` Bundle
```bash
# Produces target/bundle/Captr.app (LSUIElement menu-bar app + ad-hoc signing)
./scripts/bundle-macos.sh
```

> **Tip on Permissions**: Captr only asks for **Screen Recording** on first capture. **Accessibility** (for UI-element Smart Snap) and **Microphone** (for voice recording) are completely opt-in and only requested when you turn them on.

---

## Architecture

Captr enforces a strict, clean crate DAG so platform backends stay isolated and domain logic stays 100% testable without a display server:

```text
nsh.json        # NSH v0.10.0 app manifest (overlay & screenSaver window level policy, accessory mode, TSX extension hook)
crates/
├── core/       # Pure Rust domain logic (coords, Smart Snap, annotations, scroll stitching, GIF delta/quantizer, OCR/Pin state)
├── platform/   # Cross-platform OS traits + macOS 15+ backend (ScreenCaptureKit, SCRecordingOutput, AVPlayer audio preview, objc2, Vision)
└── app/        # Native Shell (NSH v0.10.0) Pure Rust views (overlay, pin, scroll, modular recording/preview, settings), shared icons.rs, AppBridge & nsh-testing UI tests
scripts/
└── bundle-macos.sh
```

```bash
# Run all unit tests + NSH headless UI tests
cargo test --workspace

# Check formatting, strict Clippy lints, benchmark targets & shell scripts
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check --workspace --benches
bash -n scripts/*.sh

# Run Criterion benchmarks & release macOS hardware perf tests
cargo bench -p captr-core
cargo bench -p captr-app
cargo test -p captr-platform --release -- --ignored --nocapture
```

`captr-app` runs in Pure Rust mode on **Native Shell (NSH) 0.10.0** via `nsh-platform-macos` (AppKit + Core Animation + CoreText), with `captr_root()` (`crates/app/src/lib.rs`), `AppBridge` (`crates/app/src/bridge.rs`), and `nsh.json` structured so future TSX views or community extensions can bind cleanly via `#[native_module("captr/native")]` without rewriting core or platform code.

Want to contribute a **Windows** or **Linux** backend? All OS integrations sit behind clean traits in `crates/platform/src/traits.rs` — see [CONTRIBUTING.md](./CONTRIBUTING.md) and [AGENTS.md](./AGENTS.md).

---

## License

Dual-licensed under either [MIT](./LICENSE-MIT) or [Apache-2.0](./LICENSE-APACHE), at your option.
