# Contributing to Captr

Thank you for your interest in contributing to **Captr**! Before opening a pull request, please read [AGENTS.md](./AGENTS.md) for the workspace architecture rules and macOS platform guidelines.

## Architecture Overview

- `crates/core` (`captr-core`): Pure Rust domain logic (coordinate math, Retina/DPI scaling, Z-order window hit-testing, vector annotations, OCR layout, pin transforms). **Zero GPUI or OS dependencies.**
- `crates/platform` (`captr-platform`): Cross-platform traits (`ScreenCapturer`, `WindowDetector`, `UiElementDetector`, `OcrEngine`, `ClipboardProvider`, `GlobalHotkeyManager`, `TrayManager`, `WindowOverlayExt`, `PermissionChecker`) and OS backends (`src/macos/`, with extension points for `windows` and `linux`).
- `crates/app` (`captr-app`): GPUI application built on `gpui-kit`.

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
cargo tree -p captr-core
```

## Release signing (maintainers)

Releases use a **stable self-signed code signing certificate** so the app's
designated requirement is identical across versions; macOS Screen Recording and
Accessibility grants therefore survive updates. In-app updates are additionally
authenticated with an Ed25519 signature (`Captr-<tag>-macos-<arch>.zip.sig`)
verified against `crates/platform/update_public_key.hex`.

One-time setup (requires the `gh` CLI with access to the repository):

```bash
scripts/setup-release-signing.sh          # creates ~/.captr-signing and uploads CI secrets
```

Back up `~/.captr-signing`. Losing the certificate resets users' macOS
permissions once; losing the update key stops existing installs from
auto-updating. CI falls back to ad-hoc signing (with a warning) when the
secrets are missing.
