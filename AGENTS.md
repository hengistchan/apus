# AGENTS.md — Apus Engineering Constitution

This document defines the architecture boundaries, open-source standards, macOS platform pitfalls, and verification commands for **Apus** — an open-source, ultra-fast modern desktop screenshot & screen recording application built with Rust and **Native Shell (NSH)** (macOS 15+ first, designed for community Windows/Linux backends).

All contributors (human and AI agents) must follow these rules before proposing or writing code.

---

## 1. Product Scope & Confirmed Decisions

- **Project Name & Namespace**: `Apus` (Cargo crates: `apus-core`, `apus-platform`, `apus-app`).
- **License**: Dual-licensed under `MIT OR Apache-2.0` (`LICENSE-MIT` + `LICENSE-APACHE`).
- **UI Stack**: **Native Shell (`nsh` v0.11.0)** in Pure Rust mode, powered by `nsh-platform-macos` (AppKit + Core Animation + CoreText) on macOS 15+ (`nsh-core`, `nsh-base`, `nsh-engine`, `nsh-macros`, `nsh-platform-macos`, and `nsh-testing` v0.11.0).
  - Core capture experience (dimmed overlay, Smart Snap highlight, pixel loupe & color picker, dimension ruler, inline frosted-glass toolbar, vector annotations, in-selection OCR text layer, borderless Smart Pin, scroll capture guide, and active recording HUD/effects) is built with `nsh-core` elements, reactive `Signal`s, and `canvas` inside `WindowKind::Overlay` and `WindowKind::Panel` windows.
  - Outer chrome (Preferences, Hotkeys, Permissions, Appearance/Language, Diagnostics/Updater, modular Recording Preview under `crates/app/src/recording/preview/`) uses `nsh-base` controls with semantic monochrome surface tokens (`crates/app/src/theme.rs`), shared Lucide SVG helpers (`crates/app/src/icons.rs`), and bilingual localization (`crates/app/src/i18n.rs`).
  - **TSX Extension Points Reserved**: Root `nsh.json` and `crates/app/src/bridge.rs` (`AppBridge`) centralize all domain commands and reactive state so future TSX views or community plugins can bind directly via `#[native_module("apus/native")]` without rewriting core or platform logic.
  - **Headless UI Testing**: Interactive views and reactive state flows are verified via `nsh-testing` (`nsh_testing::Headless`) without requiring a live display server.
- **Multi-Monitor & Mixed-DPI**: **Per-Display Overlay** — triggering capture spawns one borderless `WindowKind::Overlay` window per active display, each freezing its own frame at its native `backingScaleFactor`. A single selection is confined to its originating display.
- **Permission Strategy**: **Progressive authorization** — Screen Recording permission is requested on first use (enabling window-level Smart Snap via `CGWindowList` with zero extra permissions). Accessibility permission (`AXUIElement` for UI-element Smart Snap) is opt-in via Settings and silently degrades to window-level snap when unavailable.
- **Explicit Non-Goals (Do Not Build)**:
  - No automatic privacy redaction (Auto-redact / PII scrubbing).
  - No heavy standalone image editor window — all capture actions live in the inline frosted-glass toolbar beneath the selection.

---

## 2. Cargo Workspace Architecture & Hard Boundaries

```text
Apus/
├── Cargo.toml                  # Workspace manifest & shared dependency versions
├── nsh.json                    # NSH app manifest (capabilities, macOS policy, TSX extension hook)
├── AGENTS.md                   # This file
├── LICENSE-MIT
├── LICENSE-APACHE
├── CONTRIBUTING.md
├── README.md                   # English documentation
├── README.zh-CN.md             # Simplified Chinese documentation
├── .github/workflows/ci.yml    # fmt + clippy + test + boundary CI pipeline
├── scripts/                    # macOS .app bundling & packaging scripts
└── crates/
    ├── core/                   # apus-core: pure Rust domain logic + Criterion benches (benches/)
    │   └── src/
    │       └── scroll/         # bands.rs, align.rs, overlay.rs, mod.rs, tests.rs
    ├── platform/               # apus-platform: OS trait abstractions & backends
    │   └── src/
    │       ├── lib.rs          # Trait definitions & platform-agnostic DTOs
    │       └── macos/          # macOS 15+ implementation (ScreenCaptureKit, objc2, Vision, AVPlayer)
    └── app/                    # apus-app: NSH v0.11.0 binary, AppBridge, shared icons.rs, overlay/pin/scroll/recording/preview/settings views, benches/ & nsh-testing tests
```

### Dependency Direction (Strict DAG)

```text
apus-app  ──►  apus-platform  ──►  apus-core
     └──────────────────────────────►┘
```

### Architectural Red Lines (MUST NOT Violate)

1. **`apus-core` is 100% Pure Rust**:
   - Owns: coordinate math (`LogicalPoint`, `PhysicalPoint`, `DisplayRect`), Retina/DPI conversion, Z-order window hit-testing, selection clamping & resize handles, vector annotation models (Arrow, Rectangle, Blur/Mosaic), undo/redo command stack, scroll stitching, GIF delta encoding, OCR text-box hit-testing & selection merging, recording trim models, and Smart Pin transform/opacity state.
   - **FORBIDDEN**: Any dependency on `nsh-*` (`nsh-core`, `nsh-base`, `nsh-engine`, `nsh-macros`, `nsh-platform-*`, `nsh-testing`), `gpui`, `objc2`, `core-graphics`, `raw-window-handle`, or OS-specific crates.
   - Must pass `cargo test -p apus-core` on any OS without a display server.

2. **`apus-platform` Owns All OS APIs Behind Traits**:
   - Defines cross-platform traits: `ScreenCapturer`, `ScreenRecorder`, `WindowDetector`, `UiElementDetector`, `OcrEngine`, `ClipboardProvider`, `InputMonitor`, `PermissionChecker`, and updater/system helpers.
   - macOS implementations live strictly under `crates/platform/src/macos/` gated with `#[cfg(target_os = "macos")]`.
   - Future Windows/Linux contributors must be able to add `src/windows/` or `src/linux/` without touching `apus-core` or NSH views.
   - **FORBIDDEN**: Any dependency on `nsh-*`, `gpui`, or UI framework types/rendering logic inside `apus-platform`. Window customization receives a `raw_window_handle::RawWindowHandle` (or `HasWindowHandle`).

3. **`apus-app` Owns NSH Rendering & State Orchestration**:
   - Wires `apus-core` state machines and `apus-platform` trait objects through `AppBridge` (`crates/app/src/bridge.rs`) to NSH views.
   - **FORBIDDEN**: Direct `objc2`, AppKit, CoreGraphics, ScreenCaptureKit, or Win32/X11/Wayland calls inside `apus-app`. Always expose a clean capability through `apus-platform` (or use `nsh-core` / `nsh-platform-macos` abstractions).

---

## 3. Open-Source & Code Quality Standards

- **Language Policy**:
  - All Rust code, module/symbol names, inline comments, `///` rustdoc comments, error messages, commit messages, and PR descriptions **MUST be in English**.
  - User-facing README documentation is maintained in both `README.md` (English) and `README.zh-CN.md` (Simplified Chinese).
- **Commit Convention**: Use [Conventional Commits](https://www.conventionalcommits.org/) with crate scopes, e.g.:
  - `feat(core): add Z-order window hit-testing`
  - `fix(platform/macos): convert AppKit Y-axis using primary display height`
  - `chore(ci): enforce clippy -D warnings`
- **Error Handling**:
  - Use `thiserror` for structured error enums in `apus-core` and `apus-platform`.
  - Use `anyhow` only in `apus-app` top-level orchestration.
  - **No `.unwrap()` or `.expect()` in production paths** (allowed only in `#[cfg(test)]`).
- **`unsafe` Discipline**:
  - Keep `unsafe` confined to `crates/platform/src/<os>/` FFI boundaries (`objc2`, CoreFoundation, `raw-window-handle`).
  - Every `unsafe` block **MUST** have a `// SAFETY: ...` comment explaining why invariants hold.
- **Formatting & Lints**:
  - Zero `cargo clippy --workspace --all-targets -- -D warnings` warnings.
  - Do not silence lints with `#[allow(...)]` unless tightly scoped and justified with a comment.
  - Export public APIs with concise `///` doc comments in `apus-core` and `apus-platform`.

---

## 4. macOS 15+ `NSWindow` & System Integration Pitfalls

macOS overlay and screenshot apps fail in subtle ways if these invariants are ignored. Always verify against this checklist when touching `crates/platform/src/macos/` or NSH window hosts in `crates/app/`:

1. **Menu-Bar-Only (No Dock Icon)**:
   - Production `.app` bundle sets `LSUIElement = true` in `Info.plist`, mirrored in `nsh.json` (`"activationPolicy": "accessory"`).
   - At startup, `crates/app/src/main.rs` passes `ActivationPolicy::Accessory` and `keep_alive_on_close: true` to `nsh_platform_macos::AppOptions` alongside `set_quit_mode(QuitMode::Explicit)` so `cargo run` behaves identically during local development.

2. **Snapshot BEFORE Activating Overlay**:
   - When the global hotkey fires, **capture the display frames (`ScreenCaptureKit`) and snapshot window geometry (`CGWindowListCopyWindowInfo`) BEFORE showing or activating Apus's overlay windows**.
   - Otherwise, Apus's own overlay window will pollute the window list or cause the active app's focus/menus to dismiss before capture.

3. **Coordinate System Inversion (AppKit vs. CoreGraphics / NSH)**:
   - AppKit (`NSScreen.frame`, `NSWindow.frame`) uses a **bottom-left origin** (Y increases upward, logical points).
   - CoreGraphics (`CGWindowListCopyWindowInfo`, `CGDisplayBounds`) and NSH layout coordinates use a **top-left origin** (Y increases downward, logical points).
   - **Critical multi-monitor rule**: Convert global Y using the **primary display's height** (`screens[0].frame.size.height`), **never** the secondary monitor's height:
     ```text
     cg_y = primary_height - (appkit_y + rect_height)
     ```
   - Keep all coordinate conversions isolated in `apus-core` (pure functions with unit tests covering negative-origin secondary monitors, top/bottom arrangements, and mixed 1x/2x scale factors).

4. **Overlay Window Level, Spaces & Full-Screen Apps**:
   - Interactive capture overlays and click-through region/effects guides use NSH `WindowKind::Overlay` with `transparent(true)` and `WindowPointerEvents::None` for passive HUDs.
   - **Explicit `WindowLevel::ScreenSaver` Capability Policy**: Both `nsh.json` (`capabilities.windows.overlay = true`, `capabilities.windows.levels = ["normal", "floating", "aboveDock", "screenSaver"]`) and `apus_root()` (`crates/app/src/lib.rs`, configuring `Capabilities::all()` with `windows.overlay = true` and `WindowLevel::{Normal, Floating, AboveDock, ScreenSaver}`) explicitly declare and grant `WindowLevel::ScreenSaver`. `crates/app/src/window_presets.rs::interactive_overlay` sets `WindowLevel::ScreenSaver` so capture overlays appear above open macOS popup menus, the Dock, and the menu bar.
   - Underneath, macOS overlays must appear instantaneously over full-screen apps and the menu bar without triggering a macOS Space switch:
     - `styleMask`: `NSWindowStyleMask::Borderless`
     - `level`: `NSScreenSaverWindowLevel` (above Dock and menu bar; avoid `CGMaximumWindowLevel` which can interfere with system alerts).
     - `collectionBehavior`: `CanJoinAllSpaces | FullScreenAuxiliary | Stationary | IgnoresCycle`.
     - `isOpaque = false`, `hasShadow = false`, `backgroundColor = NSColor::clearColor()`.

5. **Borderless Window Keyboard Focus**:
   - A standard borderless `NSWindow` returns `false` from `canBecomeKeyWindow`, causing `Esc`, `Cmd+C`, and `Cmd+Z` to be dropped.
   - Ensure interactive NSH `WindowKind::Overlay` and `WindowKind::Panel` windows can become key without forcing a Space switch.

6. **Per-Display Mixed-DPI Rendering**:
   - Never cache a single global `scale_factor`. Query each `NSScreen`'s `backingScaleFactor` independently.
   - Request `ScreenCaptureKit` frames at exact physical pixel dimensions (`logical_width * scale`, `logical_height * scale`) with `showsCursor = false` so the frozen backdrop is pixel-sharp on Retina displays and does not bake in a stale cursor.

7. **Modern macOS 15+ Capture API**:
   - Use `ScreenCaptureKit` (`SCShareableContent` + `SCScreenshotManager`) instead of the deprecated `CGWindowListCreateImage` (which is unavailable/restricted on macOS 15+ SDKs).
   - Cache `CGWindowListCopyWindowInfo` geometry in memory at trigger time so mouse-move Smart Snap hit-testing runs at 120fps with zero IPC per frame.

8. **Smart Pin & Floating HUD Windows**:
   - Smart Pin windows and floating recording/scroll capsules use NSH `WindowKind::Panel` (`WindowLevel::Floating`, `WindowFrameStyle::None`, `.window_drag(true)`) so they stay above regular app windows across Spaces with clean rounded clipping.

9. **NSH Desktop Integrations, Permissions & Thread Safety**:
   - Menu-bar Tray (`set_tray` / `tray`), Global Shortcuts (`register_global_shortcut`), Text Clipboard (`set_clipboard_text`), File Dialogs (`file_dialog()` / `FileDialog`), and Launch at Login (`nsh_core::desktop::launch_at_login`) are powered natively by `nsh-core`. Screen capture/recording (`ScreenCaptureKit` / `AVFoundation`), Vision OCR, image clipboard, and permission checks live behind `apus-platform` traits.
   - Check Screen Recording via `CGPreflightScreenCaptureAccess()`. If denied, guide the user cleanly to System Settings instead of silently capturing a blank wallpaper.
   - Check Accessibility via `AXIsProcessTrustedWithOptions` with `kAXTrustedCheckOptionPrompt = false` on startup/capture. Only prompt when the user explicitly enables UI-element Smart Snap in Settings.
   - **Main Thread Rule**: All `NSWindow` / AppKit calls must run on the macOS main thread (`MainThreadMarker` in `objc2`). Run `ScreenCaptureKit` capture, `AVAssetReader` preview decoding, and Apple Vision `VNRecognizeTextRequest` off the main thread (`nsh_core::prelude::blocking` / `spawn`), then publish results back into NSH reactive `Signal`s on `AppBridge`.

---

## 5. CI-Equivalent Local Verification Commands

Run these commands locally before every commit or PR. They mirror `.github/workflows/ci.yml`:

```bash
# 1. Formatting check (must pass with zero diffs)
cargo fmt --all -- --check

# 2. Strict Clippy lints across all workspace members & test targets
cargo clippy --workspace --all-targets -- -D warnings

# 3. Full workspace unit, integration & nsh-testing headless UI tests
cargo test --workspace

# 4. Compile all Criterion benchmark targets without running
cargo check --workspace --benches

# 5. Fast pure-domain feedback loop (no GUI/OS dependencies)
cargo test -p apus-core

# 6. Shell syntax validation for bundling & signing scripts
bash -n scripts/*.sh
```

### Benchmark & Hardware Perf Verification

Run Criterion micro-benchmarks and release hardware performance tests locally when optimizing hot paths:

```bash
# Pure-domain 5K swizzle, Smart Snap, scroll stitching & 2-pass GIF quantizer benchmarks
cargo bench -p apus-core

# App UI & headless render/buffer hot-path benchmarks
cargo bench -p apus-app

# macOS release hardware capture, Vision OCR & MP4-to-GIF export perf tests
cargo test -p apus-platform --release -- --ignored
```

### Architecture Boundary Check

Verify `apus-core` never pulls in NSH, GPUI, or macOS/OS crates, and `apus-platform` never pulls in UI framework crates:

```bash
cargo tree -p apus-core
# Must NOT contain: nsh-, gpui, objc2, core-graphics, raw-window-handle

cargo tree -p apus-platform
# Must NOT contain: nsh-, gpui
```

---

## 6. Module Size, Reuse & Anti-Bloat Discipline

Keep modules readable, cohesive, and free of duplicated hot paths or speculative layering:

1. **Production-vs-Test Separation**:
   - Keep inline `#[cfg(test)]` modules compact so production code stays easy to scan.
   - When an inline test module exceeds roughly **300 lines**, move it to a sibling `tests.rs` wired with `#[cfg(test)] mod tests;`.

2. **Cohesive File Splitting**:
   - Split production files along real responsibility boundaries — not arbitrary LOC quotas — when a file grows past roughly **900–1,000 production lines** and mixes distinct concerns (e.g., recording `session` vs. `guide` vs. `hud`, recorder writer `pause` vs. `audio_meter` vs. `writer`, or `ocr_subprocess` vs. the Vision engine).
   - Preserve public exports, visibility, and runtime behavior during splits; keep `mod.rs` files thin (module declarations, re-exports, and top-level wiring).

3. **Rule of Three & Zero Duplicate Hot Paths**:
   - Share reusable and performance-critical logic in a single owner module and **delete all old copies in the same PR** — e.g., image kernels (separable Lanczos-3), window-scoped async helpers (`spawn_if_live`), and URL/save-format helpers.
   - Do **not** introduce speculative trait layers, dependency-injection frameworks, or single-caller abstractions.

4. **Heuristic Threshold Discipline**:
   - In statistical and perceptual engines (scroll alignment, GIF quantization, Smart Snap window filtering), avoid piling coupled magic constants across call sites.
   - Derive related thresholds from documented base constants, and pair any threshold change with structured telemetry/diagnostics plus a parameterized scenario quality matrix (e.g., GIF Oklab ΔE / PSNR / neutral-gray parity; scroll dark/light, short-viewport, and AA-jitter cases).

5. **Single-Goal PRs**:
   - Keep pure deduplication, cohesive module splits, and behavior/algorithm changes in separate focused commits or PRs so diffs remain easy to review and bisect.
