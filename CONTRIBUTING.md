# Contributing to Apus

Thank you for your interest in contributing to **Apus**! Before opening a pull request, please read [AGENTS.md](./AGENTS.md) for the workspace architecture rules and macOS platform guidelines.

## Architecture Overview

- `crates/core` (`apus-core`): Pure Rust domain logic (coordinate math, Retina/DPI scaling, Z-order window hit-testing, vector annotations, OCR layout, pin transforms). **Zero NSH or OS dependencies.**
- `crates/platform` (`apus-platform`): Cross-platform traits (`ScreenCapturer`, `ScreenRecorder`, `WindowDetector`, `UiElementDetector`, `OcrEngine`, `ClipboardProvider`, `InputMonitor`, `PermissionChecker`) and OS backends (`src/macos/`, with extension points for `windows` and `linux`).
- `crates/app` (`apus-app`): Native Shell (NSH v0.11.0) Pure Rust application. Menu-bar tray, global shortcuts, and file dialogs (`nsh` `FileDialog`) are provided by `nsh-core`.

## Standards

- **Language**: All code, comments, rustdoc, commit messages, and PR descriptions must be in **English**.
- **Commits**: Follow [Conventional Commits](https://www.conventionalcommits.org/) with crate scopes (e.g., `feat(core): ...`, `fix(platform/macos): ...`).
- **Safety**: Avoid `.unwrap()` / `.expect()` in production code. Every `unsafe` block must include a `// SAFETY: ...` comment.
- **License**: All contributions are dual-licensed under `MIT OR Apache-2.0`.

## Local Verification

Run these checks before submitting a PR:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo tree -p apus-core
```

## Release signing (maintainers)

Releases use a **stable self-signed code signing certificate** so the app's
designated requirement is identical across versions; macOS Screen Recording and
Accessibility grants therefore survive updates. In-app updates are additionally
authenticated with an Ed25519 signature (`Apus-<tag>-macos-<arch>.zip.sig`)
verified against `crates/platform/update_public_key.hex`.

One-time setup (requires the `gh` CLI with access to the repository):

```bash
scripts/setup-release-signing.sh          # creates ~/.apus-signing and uploads CI secrets
```

Back up `~/.apus-signing`. Losing the certificate resets users' macOS
permissions once; losing the update key stops existing installs from
auto-updating. CI falls back to ad-hoc signing (with a warning) when the
secrets are missing.
