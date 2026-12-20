---
name: release-docs-check
description: Checklist to verify that Apus READMEs, documentation hub, version strings, and screenshots/assets are complete and up to date whenever preparing or publishing a release tag (e.g., `v*`).
---

# Release Docs & Website Check

Run this checklist **before or right after** creating/pushing a release tag (`vX.Y.Z`) for **Apus**.

## 1. Diff Changes Since Previous Tag
Inspect what shipped so docs match reality:
```bash
git describe --tags --abbrev=0 HEAD^ 2>/dev/null || git rev-list --max-parents=0 HEAD
git log --oneline <prev-tag>..HEAD
```

## 2. Version Consistency
Verify the new version `X.Y.Z` matches everywhere (note: `Casks/apus.rb` is updated automatically by `.github/workflows/release.yml` after the tag builds):
- `Cargo.toml` (`[workspace.package] version`) & `Cargo.lock`
- `.github/ISSUE_TEMPLATE/bug_report.yml` (`placeholder: e.g. vX.Y.Z`)
- `README.md` & `README.zh-CN.md` (version badge)
- `website/src/i18n.ts`, `website/src/docsData.ts`, and `website/index.html`

## 3. Stale Branding & Tech Terms Sweep
Confirm zero obsolete references remain in docs or website:
```bash
grep -rniE "GPUI|Captr|SCRecordingOutput|14 MB" README.md README.zh-CN.md website/src/ website/index.html || echo "CLEAN"
```

## 4. Docs & Website Content Parity
- **READMEs** (`README.md`, `README.zh-CN.md`): New user-facing features, shortcuts, CLI/env changes, or memory/performance improvements are summarized concisely in both languages.
- **Docs Hub** (`website/src/docsData.ts`): Relevant guides under Quick Start, Core Guides, and Reference are updated in both `en` and `zh`.
- **Shortcuts & Commands**: Match actual keybindings and `scripts/` commands.

## 5. Assets & Screenshot Freshness
- Confirm `assets/AppIcon.icns`, `docs/assets/*`, and `website/public/assets/*` are in sync and free of outdated branding/versions.
- If UI windows changed meaningfully, regenerate real macOS UI screenshots:
  ```bash
  ./scripts/capture-docs-assets.sh docs/assets
  cp docs/assets/preferences-general.png docs/assets/recording-preview.png docs/assets/smart-pin.png website/public/assets/
  ```
- Confirm embedded screenshots in `website/` use full-frame rendering (`object-contain`, no unintended cropping).

## 6. Build Verification
```bash
cd website && pnpm install --frozen-lockfile && pnpm build
```
Confirm zero TypeScript or Vite build errors before pushing the tag or `main`.
