import type { Locale } from './i18n';

export type DocSlug =
  | 'install'
  | 'five-minutes'
  | 'smart-snap'
  | 'annotations'
  | 'recording'
  | 'scroll-capture'
  | 'ocr'
  | 'smart-pin'
  | 'shortcuts'
  | 'preferences'
  | 'memory-architecture'
  | 'faq';

export type DocGroupId = 'quick-start' | 'core-guides' | 'reference';

export interface DocGroup {
  id: DocGroupId;
  title: Record<Locale, string>;
  items: DocSlug[];
}

export type DocBlock =
  | { type: 'p'; text: string }
  | { type: 'callout'; variant: 'info' | 'tip' | 'warning'; title: string; body: string }
  | { type: 'code'; lang?: string; filename?: string; code: string }
  | { type: 'list'; ordered?: boolean; items: string[] }
  | { type: 'table'; headers: string[]; rows: string[][] }
  | { type: 'shortcuts'; items: Array<{ action: string; keys: string[]; note?: string }> }
  | { type: 'image'; src: string; alt: string; caption?: string };

export interface DocSection {
  id: string;
  heading: string;
  blocks: DocBlock[];
}

export interface DocPage {
  slug: DocSlug;
  group: DocGroupId;
  title: string;
  summary: string;
  badge?: string;
  sections: DocSection[];
}

export const DOC_GROUPS: DocGroup[] = [
  {
    id: 'quick-start',
    title: { en: 'Quick Start', zh: '快速上手' },
    items: ['install', 'five-minutes'],
  },
  {
    id: 'core-guides',
    title: { en: 'Core Guides', zh: '核心指南' },
    items: ['smart-snap', 'annotations', 'recording', 'scroll-capture', 'ocr', 'smart-pin'],
  },
  {
    id: 'reference',
    title: { en: 'Reference', zh: '参考手册' },
    items: ['shortcuts', 'preferences', 'memory-architecture', 'faq'],
  },
];

export const DOC_ORDER: DocSlug[] = DOC_GROUPS.flatMap((g) => g.items);

export const DOCS_UI: Record<
  Locale,
  {
    backToHome: string;
    docsLabel: string;
    onThisPage: string;
    searchButton: string;
    searchPlaceholder: string;
    searchEmpty: string;
    searchHint: string;
    editOnGithub: string;
    previous: string;
    next: string;
    copy: string;
    copied: string;
    menu: string;
    close: string;
    zoomHint: string;
  }
> = {
  en: {
    backToHome: 'Back to Home',
    docsLabel: 'Documentation',
    onThisPage: 'On this page',
    searchButton: 'Search docs...',
    searchPlaceholder: 'Search guides, shortcuts, architecture...',
    searchEmpty: 'No matching documentation found.',
    searchHint: 'Use ↑ ↓ to navigate, Enter to open, Esc to close',
    editOnGithub: 'Edit on GitHub',
    previous: 'Previous',
    next: 'Next',
    copy: 'Copy',
    copied: 'Copied',
    menu: 'Docs menu',
    close: 'Close',
    zoomHint: 'Click to view full size',
  },
  zh: {
    backToHome: '返回首页',
    docsLabel: '文档中心',
    onThisPage: '本页目录',
    searchButton: '搜索文档...',
    searchPlaceholder: '搜索指南、快捷键、内存架构...',
    searchEmpty: '未找到匹配的文档。',
    searchHint: '使用 ↑ ↓ 移动，Enter 打开，Esc 关闭',
    editOnGithub: '在 GitHub 上编辑',
    previous: '上一篇',
    next: '下一篇',
    copy: '复制',
    copied: '已复制',
    menu: '文档目录',
    close: '关闭',
    zoomHint: '点击查看大图',
  },
};

const DOCS_EN: Record<DocSlug, DocPage> = {
  install: {
    slug: 'install',
    group: 'quick-start',
    title: 'Install & Permissions',
    summary:
      'Install Apus v0.2.4 on macOS 15+ via Homebrew Cask or signed DMG, and configure progressive Screen Recording and Accessibility permissions.',
    badge: 'v0.2.4',
    sections: [
      {
        id: 'requirements',
        heading: 'System Requirements',
        blocks: [
          {
            type: 'p',
            text: 'Apus is a native macOS 15+ (Sequoia and later) menu-bar-only utility built with Rust and Native Shell (nsh v0.11.0). It ships without Electron or a webview runtime and runs as an accessory app with no Dock icon.',
          },
          {
            type: 'table',
            headers: ['Requirement', 'Details'],
            rows: [
              ['Operating System', 'macOS 15.0+ (Apple Silicon arm64 & Intel x86_64)'],
              ['UI Runtime', 'Native Shell (nsh v0.11.0) — AppKit + Core Animation + CoreText'],
              ['Capture Backend', 'ScreenCaptureKit (SCShareableContent & SCScreenshotManager)'],
              ['License', 'Dual-licensed under MIT OR Apache-2.0'],
            ],
          },
        ],
      },
      {
        id: 'homebrew',
        heading: 'Install via Homebrew Cask',
        blocks: [
          {
            type: 'p',
            text: 'The fastest way to install and keep Apus up to date is through the official Homebrew tap:',
          },
          {
            type: 'code',
            lang: 'bash',
            code: 'brew tap hengistchan/apus https://github.com/hengistchan/apus\nbrew trust hengistchan/apus\nbrew install --cask apus\n\n# Upgrade later via Homebrew (or use Ed25519-verified in-app auto-update):\nbrew update && brew upgrade --cask hengistchan/apus/apus',
          },
          {
            type: 'callout',
            variant: 'tip',
            title: 'Direct DMG Downloads',
            body: 'Prefer a standalone installer? Download Apus-v0.2.4-macos-arm64.dmg (Apple Silicon) or Apus-v0.2.4-macos-x64.dmg (Intel) directly from GitHub Releases and drag Apus.app into /Applications.',
          },
        ],
      },
      {
        id: 'permissions',
        heading: 'Progressive Permissions',
        blocks: [
          {
            type: 'p',
            text: 'Apus follows a strict progressive authorization model so you are never hit with a wall of system dialogs on first launch.',
          },
          {
            type: 'table',
            headers: ['Permission', 'When Requested', 'What It Unlocks'],
            rows: [
              [
                'Screen Recording',
                'First capture or recording',
                'Pixel-accurate Retina frames via ScreenCaptureKit, SCStream recording, and window-level Smart Snap via CGWindowList.',
              ],
              [
                'Accessibility',
                'Opt-in via Preferences',
                'Fine-grained UI-element Smart Snap via AXUIElement. Silently falls back to window-level snap when disabled.',
              ],
              [
                'Microphone (Optional)',
                'Only when enabling mic track',
                'Records voiceover audio alongside system audio into the fMP4 container.',
              ],
            ],
          },
          {
            type: 'callout',
            variant: 'info',
            title: 'Build from Source',
            body: 'Contributors can verify the workspace locally with cargo test --workspace and launch on macOS via cargo run -p apus-app.',
          },
        ],
      },
    ],
  },
  'five-minutes': {
    slug: 'five-minutes',
    group: 'quick-start',
    title: '5-Minute Quick Start',
    summary:
      'Learn the core Apus workflow from your first Smart Snap capture to annotations, offline Vision OCR, 120fps recording, and Smart Pin.',
    sections: [
      {
        id: 'first-capture',
        heading: '1. Trigger Your First Capture',
        blocks: [
          {
            type: 'p',
            text: 'Press ⌘⇧X (customizable) from any app or full-screen Space. Apus snapshots every connected display at its native backingScaleFactor BEFORE activating the borderless overlay windows, ensuring popup menus and active focus stay intact.',
          },
          {
            type: 'shortcuts',
            items: [
              { action: 'Region / Smart Snap Capture', keys: ['⌘', '⇧', 'X'] },
              { action: 'Confirm & Copy PNG', keys: ['Enter'] },
              { action: 'Cancel Overlay', keys: ['Esc'] },
            ],
          },
        ],
      },
      {
        id: 'snap-and-loupe',
        heading: '2. Snap, Measure, or Pick a Color',
        blocks: [
          {
            type: 'p',
            text: 'Move the cursor over any window to highlight it with Smart Snap. Hold right-click or drag to adjust the selection manually, use the live pixel loupe to inspect coordinates, and press C to copy the exact Hex color under the crosshair.',
          },
          {
            type: 'image',
            src: './assets/smart-snap-loupe.png',
            alt: 'Smart Snap overlay with pixel loupe and dimension ruler',
            caption: 'Smart Snap highlights window bounds with a pixel-accurate loupe and live dimension ruler.',
          },
        ],
      },
      {
        id: 'annotate-and-copy',
        heading: '3. Annotate Inline, Extract Text, or Pin',
        blocks: [
          {
            type: 'p',
            text: 'Every capture action lives in the inline frosted-glass toolbar right beneath the selection — there is no heavy standalone image editor window.',
          },
          {
            type: 'list',
            ordered: true,
            items: [
              'Draw vector arrows, rectangles, highlights, numbered steps, or apply 4-way redaction.',
              'Press O to run offline Apple Vision OCR directly over your selection and copy recognized text.',
              'Press P or click Pin to float the capture as a borderless Smart Pin card across all Spaces.',
              'Press G or click Scroll Capture to start stitching a long page from the current selection.',
              'Press Enter to copy the composited PNG to the clipboard and immediately reclaim overlay memory.',
            ],
          },
        ],
      },
    ],
  },
  'smart-snap': {
    slug: 'smart-snap',
    group: 'core-guides',
    title: 'Multi-Display & Smart Snap',
    summary:
      'How Apus handles mixed-DPI multi-monitor setups, AppKit-to-CoreGraphics coordinate inversion, and 120fps cached Z-order window hit-testing.',
    sections: [
      {
        id: 'per-display-overlay',
        heading: 'Per-Display Overlay Architecture',
        blocks: [
          {
            type: 'p',
            text: 'When you press ⌘⇧X, Apus spawns one borderless WindowKind::Overlay window per active display at WindowLevel::ScreenSaver. Each overlay freezes its own frame independently at the display’s native backingScaleFactor so mixed 1x/2x monitors stay razor-sharp.',
          },
          {
            type: 'list',
            items: [
              'Snapshots ScreenCaptureKit frames and CGWindowListCopyWindowInfo BEFORE showing any overlay.',
              'Confines each selection cleanly to its originating display.',
              'Supports full-screen apps and popup menus with CanJoinAllSpaces | FullScreenAuxiliary | Stationary.',
            ],
          },
        ],
      },
      {
        id: 'coordinate-math',
        heading: 'Coordinate Inversion (AppKit vs. CoreGraphics)',
        blocks: [
          {
            type: 'p',
            text: 'AppKit uses a bottom-left origin while CoreGraphics and NSH layout coordinates use a top-left origin. All conversions are isolated as pure functions in apus-core and always use the primary display height:',
          },
          {
            type: 'code',
            lang: 'text',
            code: 'cg_y = primary_height - (appkit_y + rect_height)',
          },
          {
            type: 'callout',
            variant: 'info',
            title: 'Zero IPC Per Frame',
            body: 'Window geometry is cached in memory at trigger time. Mouse-move Smart Snap hit-testing runs purely in apus-core at 120fps with zero IPC overhead.',
          },
        ],
      },
    ],
  },
  annotations: {
    slug: 'annotations',
    group: 'core-guides',
    title: 'Annotations & 4-Way Redaction',
    summary:
      'Inline vector drawing tools, undo/redo command stack, and four privacy redaction modes inside the frosted-glass selection toolbar.',
    sections: [
      {
        id: 'vector-tools',
        heading: 'Inline Vector Annotations',
        blocks: [
          {
            type: 'p',
            text: 'Annotations are modeled as immutable vector commands in apus-core with full undo/redo (⌘Z / ⌘⇧Z) support before export.',
          },
          {
            type: 'image',
            src: './assets/annotations-toolbar.png',
            alt: 'Inline frosted-glass annotation toolbar',
            caption: 'All vector drawing, styling, and redaction tools stay anchored right below the selection.',
          },
          {
            type: 'table',
            headers: ['Tool', 'Purpose'],
            rows: [
              ['Arrow / Line', 'Point to UI details with crisp anti-aliased arrowheads'],
              ['Rectangle / Ellipse', 'Frame regions with configurable stroke width and color'],
              ['Highlighter / Freehand', 'Soft translucent emphasis or quick sketches'],
              ['Numbered Step', 'Auto-incrementing badges for tutorials and bug reports'],
              ['Text', 'Crisp inline callout labels with Retina scaling'],
            ],
          },
        ],
      },
      {
        id: 'redaction',
        heading: '4-Way Manual Redaction',
        blocks: [
          {
            type: 'p',
            text: 'Apus intentionally avoids automatic PII scrubbing so you stay in full control of what is masked. Choose from four manual redaction modes inside the toolbar:',
          },
          {
            type: 'list',
            items: [
              'Pixelate / Mosaic — classic block-level obscuration for tokens and avatars.',
              'Gaussian Blur — smooth privacy blur for dense backgrounds.',
              'Solid Blackout — irreversible opaque fill for API keys and passwords.',
              'Frosted / Soft Fill — clean minimal masking for public documentation screenshots.',
            ],
          },
        ],
      },
    ],
  },
  recording: {
    slug: 'recording',
    group: 'core-guides',
    title: 'fMP4 / GIF / 120fps Recording',
    summary:
      'Crash-safe fragmented MP4 recording via SCStream + AVAssetWriter, bounded 40 MiB preview scrubbing, and perceptual Wu + Oklab GIF export.',
    sections: [
      {
        id: 'pipeline',
        heading: 'Crash-Safe fMP4 Pipeline',
        blocks: [
          {
            type: 'p',
            text: 'Screen recording runs on ScreenCaptureKit SCStream piped directly into AVAssetWriter configured for fragmented MP4 (fMP4) output. Even if a session is interrupted, already-written fragments remain playable.',
          },
          {
            type: 'callout',
            variant: 'tip',
            title: 'Up to 120fps & System Audio',
            body: 'Record full displays, specific windows, or arbitrary regions with smooth ProMotion frame pacing, optional microphone track, and system audio capture.',
          },
        ],
      },
      {
        id: 'preview-and-export',
        heading: 'Recording Preview & Wu + Oklab GIF',
        blocks: [
          {
            type: 'p',
            text: 'When you stop recording, the modular Recording Preview window opens with bounded AVAssetReader frame decoding capped at 40 MiB so scrubbing stays responsive on 4K/5K clips without runaway RAM spikes.',
          },
          {
            type: 'image',
            src: './assets/recording-preview.png',
            alt: 'Apus Recording Preview with trim timeline and export controls',
            caption: 'Trim in/out points with [ and ] and export either fMP4/HEVC or a perceptually quantized GIF.',
          },
          {
            type: 'table',
            headers: ['Format', 'Shortcut', 'Notes'],
            rows: [
              ['fMP4 / HEVC', '⌘ S', 'Hardware-accelerated export preserving native sharpness and frame rate'],
              ['Animated GIF', 'Preview export', 'Pure-Rust Wu + Oklab 2-pass color quantization with delta frame encoding'],
            ],
          },
        ],
      },
    ],
  },
  'scroll-capture': {
    slug: 'scroll-capture',
    group: 'core-guides',
    title: 'Bidirectional Scroll Capture',
    summary:
      'Stitch long web pages, documentation, chat logs, and code files vertically or horizontally with pure-Rust overlap alignment.',
    sections: [
      {
        id: 'how-it-works',
        heading: 'How Bidirectional Stitching Works',
        blocks: [
          {
            type: 'p',
            text: 'After a capture selection, press G or use the toolbar to start Scroll Capture, then scroll naturally in either direction. apus-core continuously matches overlapping bands to assemble a seamless long image while skipping sticky headers and duplicate frames.',
          },
          {
            type: 'list',
            ordered: true,
            items: [
              'Press ⌘⇧X, then select the scrollable area (avoid fixed sidebars when possible).',
              'Press G or click Scroll Capture on the toolbar.',
              'Scroll steadily downward (or sideways for wide tables/timelines).',
              'Watch the live floating guide capsule and press Enter to finish stitching and copy.',
            ],
          },
        ],
      },
    ],
  },
  ocr: {
    slug: 'ocr',
    group: 'core-guides',
    title: 'Offline Vision OCR Worker',
    summary:
      '100% on-device Apple Vision text recognition running inside an isolated --vision-worker subprocess that automatically exits after 25 seconds of idle time.',
    sections: [
      {
        id: 'in-selection',
        heading: 'In-Selection Text Extraction',
        blocks: [
          {
            type: 'p',
            text: 'Press O inside any capture overlay or Smart Pin card to invoke Apple Vision VNRecognizeTextRequest locally. Recognized text boxes are interactive — drag-select a single line, copy a paragraph, or extract everything in one click.',
          },
          {
            type: 'image',
            src: './assets/in-selection-ocr.png',
            alt: 'In-selection offline Apple Vision OCR text layer',
            caption: 'Select and copy recognized text directly inside your screenshot with zero network uploads.',
          },
        ],
      },
      {
        id: 'worker-isolation',
        heading: 'Isolated --vision-worker Subprocess',
        blocks: [
          {
            type: 'p',
            text: 'Apple Vision ML models consume tens of megabytes of resident memory once loaded inside a process. To keep the main Apus app lean, OCR runs inside an isolated helper subprocess invoked with --vision-worker.',
          },
          {
            type: 'callout',
            variant: 'info',
            title: '25s Idle Auto-Exit',
            body: 'After 25 seconds without an OCR request, --vision-worker terminates cleanly so the OS immediately reclaims 100% of Vision’s neural network memory.',
          },
        ],
      },
    ],
  },
  'smart-pin': {
    slug: 'smart-pin',
    group: 'core-guides',
    title: 'Smart Pin-to-Screen',
    summary:
      'Float screenshots as borderless 120fps reference cards across Spaces with scroll-to-scale, opacity control, and built-in OCR.',
    sections: [
      {
        id: 'floating-cards',
        heading: 'Floating Reference Cards',
        blocks: [
          {
            type: 'p',
            text: 'Smart Pin creates a borderless WindowKind::Panel floating window at WindowLevel::Floating so references stay above regular apps across Spaces. After a capture selection, press P or use the Pin toolbar action to float that selection. The menu-bar item Pin Clipboard and apus://pin-clipboard pin the current clipboard image or text card. Press C to click through a pin, then unlock from the pill.',
          },
          {
            type: 'image',
            src: './assets/smart-pin.png',
            alt: 'Borderless Smart Pin floating card on macOS desktop',
            caption: 'Scroll to resize, drag anywhere to reposition, and press O for instant in-pin OCR.',
          },
          {
            type: 'shortcuts',
            items: [
              { action: 'Pin Capture Selection', keys: ['P'] },
              { action: 'Scale Pin Window', keys: ['Scroll'] },
              { action: 'Toggle In-Pin OCR', keys: ['O'] },
              { action: 'Copy Pinned Image', keys: ['⌘', 'C'] },
              { action: 'Toggle click-through', keys: ['C'] },
              { action: 'Close Pin Window', keys: ['Esc'] },
            ],
          },
        ],
      },
    ],
  },
  shortcuts: {
    slug: 'shortcuts',
    group: 'reference',
    title: 'Shortcuts & Gestures',
    summary:
      'Complete keyboard shortcut reference for global triggers, capture overlays, recording preview, and Smart Pin floating windows.',
    sections: [
      {
        id: 'global',
        heading: 'Global Shortcuts',
        blocks: [
          {
            type: 'shortcuts',
            items: [
              { action: 'Capture Region / Smart Snap', keys: ['⌘', '⇧', 'X'], note: 'Customizable' },
              { action: 'Start Screen Recording', keys: ['⌘', '⇧', 'R'], note: 'Customizable' },
            ],
          },
        ],
      },
      {
        id: 'overlay',
        heading: 'Capture Overlay',
        blocks: [
          {
            type: 'shortcuts',
            items: [
              { action: 'Confirm & Copy PNG', keys: ['Enter'] },
              { action: 'Copy Hex Color under Loupe', keys: ['C'] },
              { action: 'Toggle OCR Text Selection', keys: ['O'] },
              { action: 'Pin Selection to Screen', keys: ['P'] },
              { action: 'Start Scroll Capture after Selection', keys: ['G'] },
              { action: 'Undo Annotation', keys: ['⌘', 'Z'] },
              { action: 'Redo Annotation', keys: ['⌘', '⇧', 'Z'] },
              { action: 'Cancel Overlay', keys: ['Esc'] },
            ],
          },
        ],
      },
      {
        id: 'preview-and-pin',
        heading: 'Recording Preview & Smart Pin',
        blocks: [
          {
            type: 'shortcuts',
            items: [
              { action: 'Play / Pause Recording Preview', keys: ['Space'] },
              { action: 'Set Trim In / Out', keys: ['[', ']'] },
              { action: 'Save Recording', keys: ['⌘', 'S'] },
              { action: 'Copy Recording', keys: ['⌘', 'C'] },
              { action: 'Discard recording (asks to confirm)', keys: ['Esc'] },
              { action: 'Scale Smart Pin Window', keys: ['Scroll'] },
              { action: 'Toggle Smart Pin click-through', keys: ['C'] },
              { action: 'Close Active Panel / Pin', keys: ['Esc'] },
            ],
          },
        ],
      },
    ],
  },
  preferences: {
    slug: 'preferences',
    group: 'reference',
    title: 'Preferences & Display P3 Color',
    summary:
      'Configure launch at login, global hotkeys, bilingual UI, progressive permissions, and faithful Retina/Display P3 color output.',
    sections: [
      {
        id: 'overview',
        heading: 'Native NSH Preferences',
        blocks: [
          {
            type: 'p',
            text: 'Apus Preferences is built with nsh-base semantic monochrome surface tokens, supporting instant English / Simplified Chinese switching and automatic light/dark mode matching.',
          },
          {
            type: 'image',
            src: './assets/preferences-general.png',
            alt: 'Apus Preferences window showing general settings',
            caption: 'Manage launch at login, language, output paths, global hotkeys, and progressive permissions in one place.',
          },
        ],
      },
      {
        id: 'color-management',
        heading: 'Display P3 & Retina Fidelity',
        blocks: [
          {
            type: 'p',
            text: 'Every capture is grabbed at the display’s exact physical pixel dimensions (logical_width × scale, logical_height × scale) with showsCursor = false so no stale pointer is baked into the frozen frame. Wide-gamut Display P3 screenshots preserve accurate contrast and saturation when shared on macOS and modern browsers.',
          },
        ],
      },
    ],
  },
  'memory-architecture': {
    slug: 'memory-architecture',
    group: 'reference',
    title: '4-Layer Memory Reclamation & DAG',
    summary:
      'How Apus keeps memory bounded after heavy 4K/5K captures and enforces a strict pure-Rust workspace DAG for future Windows and Linux backends.',
    sections: [
      {
        id: 'four-layers',
        heading: '4-Layer Memory Reclamation',
        blocks: [
          {
            type: 'p',
            text: 'Desktop capture apps routinely spike into hundreds of megabytes after a few Retina screenshots. Apus combines four explicit reclamation layers to stay quiet between captures:',
          },
          {
            type: 'table',
            headers: ['Layer', 'Cap / Timing', 'Mechanism'],
            rows: [
              [
                '1. NSH Image Cache Cap',
                '64 MiB',
                'Capped down from 256 MiB with explicit budget().clear() whenever overlay, preview, or pin windows close.',
              ],
              [
                '2. Streaming Video Preview',
                '0 MiB Prebake',
                'Native hardware <video> streaming playback and on-demand GIF export avoid eager RGBA frame caches on 4K/5K clips.',
              ],
              [
                '3. Isolated OCR Worker',
                '25s Idle',
                'Single-upload Apple Vision OCR + barcode worker runs inside --vision-worker and exits cleanly after 25s idle.',
              ],
              [
                '4. Pressure Relief',
                '550 ms',
                'Debounced malloc_zone_pressure_relief releases unused heap pages right after heavy capture bursts.',
              ],
            ],
          },
        ],
      },
      {
        id: 'workspace-dag',
        heading: 'Strict Workspace DAG',
        blocks: [
          {
            type: 'p',
            text: 'Apus enforces a strict one-way dependency graph verified in CI with cargo tree:',
          },
          {
            type: 'code',
            lang: 'text',
            code: 'apus-app  ──►  apus-platform  ──►  apus-core\n     └──────────────────────────────►┘',
          },
          {
            type: 'table',
            headers: ['Crate', 'Responsibility', 'Hard Boundary'],
            rows: [
              [
                'apus-core',
                'Coordinate math, Z-order snap, vector annotations, scroll stitching, Wu + Oklab GIF quantization',
                '100% pure Rust — no nsh-*, objc2, or OS crates',
              ],
              [
                'apus-platform',
                'Cross-platform traits (ScreenCapturer, ScreenRecorder, OcrEngine, etc.) + macOS 15+ implementation',
                'No nsh-* or UI framework types',
              ],
              [
                'apus-app',
                'NSH v0.11.0 UI, AppBridge, overlays, Smart Pin, Recording Preview, Preferences, nsh-testing suites',
                'No direct objc2 / AppKit / CoreGraphics calls',
              ],
            ],
          },
        ],
      },
    ],
  },
  faq: {
    slug: 'faq',
    group: 'reference',
    title: 'Troubleshooting & Logs',
    summary:
      'Solutions for common macOS permission issues, blank captures, hotkey conflicts, and running CI verification checks locally.',
    sections: [
      {
        id: 'blank-capture',
        heading: 'Capture Shows Only Desktop Wallpaper',
        blocks: [
          {
            type: 'p',
            text: 'macOS returns only the wallpaper when Screen Recording permission is missing or stale after an app update.',
          },
          {
            type: 'list',
            ordered: true,
            items: [
              'Open Apus Preferences → Permissions and click “Reset & Re-register” (clears stale TCC records and automatically registers the current Apus.app — no manual remove/add needed).',
              'Toggle Apus ON in System Settings → Privacy & Security (badges in Preferences refresh automatically).',
              'Click Restart Apus to apply the updated grant. Starting with v0.1.3, releases use a persistent signing certificate so future updates preserve permissions automatically.',
            ],
          },
        ],
      },
      {
        id: 'ax-snap',
        heading: 'UI-Element Smart Snap Isn’t Highlighting Buttons',
        blocks: [
          {
            type: 'p',
            text: 'Window-level Smart Snap works immediately with Screen Recording permission alone. Element-level snap (individual buttons, inputs, tabs) requires Accessibility permission, which is strictly opt-in via Preferences.',
          },
        ],
      },
      {
        id: 'ci-checks',
        heading: 'Local Verification Commands',
        blocks: [
          {
            type: 'code',
            lang: 'bash',
            code: 'cargo fmt --all -- --check\ncargo clippy --workspace --all-targets -- -D warnings\ncargo test --workspace\ncargo tree -p apus-core',
          },
        ],
      },
    ],
  },
};

const DOCS_ZH: Record<DocSlug, DocPage> = {
  install: {
    slug: 'install',
    group: 'quick-start',
    title: '安装与权限',
    summary:
      '在 macOS 15+ 上通过 Homebrew Cask 或签名 DMG 安装 Apus v0.2.4，并了解渐进式屏幕录制与辅助功能权限策略。',
    badge: 'v0.2.4',
    sections: [
      {
        id: 'requirements',
        heading: '系统要求',
        blocks: [
          {
            type: 'p',
            text: 'Apus 是一款基于 Rust 与 Native Shell (nsh v0.11.0) 构建的原生 macOS 15+ 菜单栏工具。无 Electron 或 WebView 运行时，默认以 Accessory 模式运行，不占用 Dock 图标。',
          },
          {
            type: 'table',
            headers: ['项目', '说明'],
            rows: [
              ['操作系统', 'macOS 15.0+（Apple Silicon arm64 与 Intel x86_64）'],
              ['UI 运行时', 'Native Shell (nsh v0.11.0) — AppKit + Core Animation + CoreText'],
              ['采集后端', 'ScreenCaptureKit (SCShareableContent & SCScreenshotManager)'],
              ['开源协议', 'MIT OR Apache-2.0 双许可'],
            ],
          },
        ],
      },
      {
        id: 'homebrew',
        heading: '通过 Homebrew Cask 安装',
        blocks: [
          {
            type: 'p',
            text: '推荐使用官方 Homebrew Tap 进行安装与后续更新：',
          },
          {
            type: 'code',
            lang: 'bash',
            code: 'brew tap hengistchan/apus https://github.com/hengistchan/apus\nbrew trust hengistchan/apus\nbrew install --cask apus\n\n# 后续升级（也支持在菜单栏「检查更新」中一键完成 Ed25519 验签自动升级）：\nbrew update && brew upgrade --cask hengistchan/apus/apus',
          },
          {
            type: 'callout',
            variant: 'tip',
            title: '直接下载 DMG 安装包',
            body: '也可以前往 GitHub Releases 直接下载 Apus-v0.2.4-macos-arm64.dmg（Apple Silicon）或 Apus-v0.2.4-macos-x64.dmg（Intel），拖入 /Applications 即可使用。',
          },
        ],
      },
      {
        id: 'permissions',
        heading: '渐进式权限授权',
        blocks: [
          {
            type: 'p',
            text: 'Apus 采用严格的渐进式授权策略，首次启动不会弹出满屏权限对话框。',
          },
          {
            type: 'table',
            headers: ['权限', '申请时机', '解锁能力'],
            rows: [
              [
                '屏幕录制',
                '首次截图或录屏时',
                '基于 ScreenCaptureKit 的 Retina 截图、SCStream 录屏与 CGWindowList 窗口级智能吸附。',
              ],
              [
                '辅助功能（可选）',
                '在偏好设置中主动开启',
                '基于 AXUIElement 的 UI 控件级智能吸附；未授权时静默降级为窗口级吸附。',
              ],
              [
                '麦克风（可选）',
                '仅在开启麦克风音轨时',
                '与系统音频一同录制到 fMP4 容器中。',
              ],
            ],
          },
        ],
      },
    ],
  },
  'five-minutes': {
    slug: 'five-minutes',
    group: 'quick-start',
    title: '5 分钟上手',
    summary:
      '快速掌握 Apus 核心工作流：智能吸附截图、内联标注、离线 Vision OCR、120fps 录屏与智能贴图。',
    sections: [
      {
        id: 'first-capture',
        heading: '1. 触发首次截图',
        blocks: [
          {
            type: 'p',
            text: '在任意应用或全屏空间按下 ⌘⇧X（可自定义）。Apus 会在激活无边框遮罩窗口之前，先按各显示器原生 backingScaleFactor 冻结画面并快照窗口层级，确保弹出菜单与当前焦点不会丢失。',
          },
          {
            type: 'shortcuts',
            items: [
              { action: '区域 / 智能吸附截图', keys: ['⌘', '⇧', 'X'] },
              { action: '确认并复制 PNG', keys: ['Enter'] },
              { action: '取消遮罩', keys: ['Esc'] },
            ],
          },
        ],
      },
      {
        id: 'snap-and-loupe',
        heading: '2. 吸附窗口、测量尺寸与取色',
        blocks: [
          {
            type: 'p',
            text: '移动鼠标即可通过智能吸附高亮窗口边界，拖拽可微调选区；实时像素放大镜显示坐标与颜色，按 C 复制当前十字准星下的 Hex 色值。',
          },
          {
            type: 'image',
            src: './assets/smart-snap-loupe.png',
            alt: '智能吸附与像素放大镜界面',
            caption: '智能吸附高亮窗口边界，配合像素级放大镜与实时尺寸标尺。',
          },
        ],
      },
      {
        id: 'annotate-and-copy',
        heading: '3. 内联标注、OCR 与贴图',
        blocks: [
          {
            type: 'p',
            text: '所有操作都集成在选区下方的磨砂玻璃工具栏中，无需打开笨重的独立图像编辑器。',
          },
          {
            type: 'list',
            ordered: true,
            items: [
              '使用箭头、矩形、高亮、序号标记或 4 种脱敏工具进行矢量标注。',
              '按 O 直接在选区内运行离线 Apple Vision OCR 并复制文本。',
              '按 P 或点击贴图按钮，将选区固定为跨空间悬浮的智能贴图卡片。',
              '按 G 或点击滚动长截图，从当前选区开始拼接长页面。',
              '按 Enter 复制合成后的 PNG 到剪贴板，并立即回收遮罩缓存。',
            ],
          },
        ],
      },
    ],
  },
  'smart-snap': {
    slug: 'smart-snap',
    group: 'core-guides',
    title: '多屏与智能吸附',
    summary:
      '了解 Apus 如何处理混合 DPI 多显示器、AppKit 到 CoreGraphics 坐标翻转，以及 120fps 缓存式窗口命中测试。',
    sections: [
      {
        id: 'per-display-overlay',
        heading: 'Per-Display Overlay 架构',
        blocks: [
          {
            type: 'p',
            text: '按下 ⌘⇧X 时，Apus 为每块活跃显示器独立创建一个 WindowLevel::ScreenSaver 的无边框 WindowKind::Overlay 窗口，并按各自原生 backingScaleFactor 冻结画面，混合 1x/2x 显示器均保持锐利。',
          },
        ],
      },
      {
        id: 'coordinate-math',
        heading: '坐标翻转（AppKit vs. CoreGraphics）',
        blocks: [
          {
            type: 'p',
            text: 'AppKit 使用左下角原点，而 CoreGraphics 与 NSH 布局使用左上角原点。所有坐标转换都封装在 apus-core 的纯函数中，并始终使用主显示器高度进行换算：',
          },
          {
            type: 'code',
            lang: 'text',
            code: 'cg_y = primary_height - (appkit_y + rect_height)',
          },
        ],
      },
    ],
  },
  annotations: {
    slug: 'annotations',
    group: 'core-guides',
    title: '标注与 4 种脱敏',
    summary:
      '磨砂玻璃内联工具栏提供完整的矢量标注、撤销/重做命令栈以及 4 种手动隐私脱敏模式。',
    sections: [
      {
        id: 'vector-tools',
        heading: '内联矢量标注',
        blocks: [
          {
            type: 'image',
            src: './assets/annotations-toolbar.png',
            alt: '内联磨砂玻璃标注工具栏',
            caption: '所有矢量标注与脱敏工具均锚定在选区下方，支持 ⌘Z / ⌘⇧Z 撤销重做。',
          },
        ],
      },
      {
        id: 'redaction',
        heading: '4 种手动脱敏模式',
        blocks: [
          {
            type: 'list',
            items: [
              '马赛克 / 像素化 — 适合隐藏头像与局部信息。',
              '高斯模糊 — 平滑模糊密集背景。',
              '纯色遮盖 — 彻底屏蔽 API Key 与密码。',
              '柔和填充 — 适用于公开文档截图的简洁遮挡。',
            ],
          },
        ],
      },
    ],
  },
  recording: {
    slug: 'recording',
    group: 'core-guides',
    title: 'fMP4 / GIF / 120fps 录屏',
    summary:
      '基于 SCStream + AVAssetWriter 的防崩溃 fMP4 录屏、40 MiB 有界预览解码，以及 Wu + Oklab 感知量化 GIF 导出。',
    sections: [
      {
        id: 'pipeline',
        heading: '防崩溃 fMP4 录制管线',
        blocks: [
          {
            type: 'p',
            text: '录屏使用 ScreenCaptureKit SCStream 直连 AVAssetWriter 输出分片 MP4（fMP4），即使录制意外中断，已写入的分片仍然可以正常播放。',
          },
        ],
      },
      {
        id: 'preview-and-export',
        heading: '录屏预览与 Wu + Oklab GIF 导出',
        blocks: [
          {
            type: 'image',
            src: './assets/recording-preview.png',
            alt: 'Apus 录屏预览窗口',
            caption: 'AVAssetReader 预览解码严格限制在 40 MiB 以内，4K/5K 片段拖动同样流畅。',
          },
          {
            type: 'table',
            headers: ['格式', '快捷键', '说明'],
            rows: [
              ['fMP4 / HEVC', '⌘ S', '硬件加速导出，保留原生锐度与帧率'],
              ['动态 GIF', '预览窗导出', '纯 Rust 实现 Wu + Oklab 双遍色彩量化与帧间差分编码'],
            ],
          },
        ],
      },
    ],
  },
  'scroll-capture': {
    slug: 'scroll-capture',
    group: 'core-guides',
    title: '双向滚动长截图',
    summary:
      '使用纯 Rust 重叠区域对齐算法，支持纵向与横向双向滚动拼接长网页、文档与聊天记录。',
    sections: [
      {
        id: 'how-it-works',
        heading: '工作原理',
        blocks: [
          {
            type: 'p',
            text: '截图选区完成后按 G 或点击工具栏开始滚动截图，再自由滚动。apus-core 实时匹配重叠像素带，自动跳过重复帧并合成无缝长图。',
          },
        ],
      },
    ],
  },
  ocr: {
    slug: 'ocr',
    group: 'core-guides',
    title: '离线 Vision OCR 进程',
    summary:
      '100% 本地运行的 Apple Vision 文字识别，通过独立 --vision-worker 子进程隔离并在空闲 25 秒后自动退出。',
    sections: [
      {
        id: 'in-selection',
        heading: '选区内文字提取',
        blocks: [
          {
            type: 'image',
            src: './assets/in-selection-ocr.png',
            alt: '选区内离线 Apple Vision OCR 文本层',
            caption: '在截图选区或贴图内按 O 即可离线识别并自由划选复制文本。',
          },
        ],
      },
      {
        id: 'worker-isolation',
        heading: '--vision-worker 子进程隔离',
        blocks: [
          {
            type: 'p',
            text: 'Apple Vision ML 模型加载后会在进程内驻留较多内存。Apus 将其隔离在独立的 --vision-worker 子进程中，空闲 25 秒自动退出以彻底释放内存。',
          },
        ],
      },
    ],
  },
  'smart-pin': {
    slug: 'smart-pin',
    group: 'core-guides',
    title: '120fps 智能贴图',
    summary:
      '将截图选区固定为无边框跨空间悬浮参考卡片，支持滚轮缩放与内置 OCR。',
    sections: [
      {
        id: 'floating-cards',
        heading: '无边框悬浮参考卡',
        blocks: [
          {
            type: 'image',
            src: './assets/smart-pin.png',
            alt: '无边框智能贴图悬浮窗口',
            caption: '截图选区完成后按 P 即可贴图，支持滚轮缩放与按 O 触发贴图内 OCR。菜单栏「贴图剪贴板」和 apus://pin-clipboard 会贴上当前剪贴板图片或文本卡片。',
          },
        ],
      },
    ],
  },
  shortcuts: {
    slug: 'shortcuts',
    group: 'reference',
    title: '快捷键与手势',
    summary: '全局热键、截图遮罩、录屏预览与智能贴图完整快捷键速查表。',
    sections: [
      {
        id: 'global',
        heading: '全局快捷键',
        blocks: [
          {
            type: 'shortcuts',
            items: [
              { action: '区域 / 智能吸附截图', keys: ['⌘', '⇧', 'X'], note: '可自定义' },
              { action: '开始屏幕录制', keys: ['⌘', '⇧', 'R'], note: '可自定义' },
            ],
          },
        ],
      },
      {
        id: 'overlay',
        heading: '截图遮罩',
        blocks: [
          {
            type: 'shortcuts',
            items: [
              { action: '确认并复制 PNG', keys: ['Enter'] },
              { action: '复制放大镜 Hex 色值', keys: ['C'] },
              { action: '切换 OCR 文本选择', keys: ['O'] },
              { action: '将选区钉在桌面上（贴图）', keys: ['P'] },
              { action: '选区完成后开始滚动长截图', keys: ['G'] },
              { action: '撤销标注', keys: ['⌘', 'Z'] },
              { action: '取消遮罩', keys: ['Esc'] },
            ],
          },
        ],
      },
    ],
  },
  preferences: {
    slug: 'preferences',
    group: 'reference',
    title: '偏好设置与色彩管理',
    summary: '配置开机自启、全局热键、中英双语界面、渐进式权限与 Display P3 色彩保真。',
    sections: [
      {
        id: 'overview',
        heading: '原生 NSH 偏好设置',
        blocks: [
          {
            type: 'image',
            src: './assets/preferences-general.png',
            alt: 'Apus 偏好设置窗口',
            caption: '基于 nsh-base 语义化单色令牌构建，支持中英双语与深浅色自适应。截图、滚动截屏与录屏可跟随 Display P3 或 sRGB 配置。',
          },
        ],
      },
    ],
  },
  'memory-architecture': {
    slug: 'memory-architecture',
    group: 'reference',
    title: '四层内存回收与架构 DAG',
    summary: '深入了解 Apus 的四层主动内存回收策略与严格单向的 Rust Workspace DAG。',
    sections: [
      {
        id: 'four-layers',
        heading: '四层内存回收机制',
        blocks: [
          {
            type: 'table',
            headers: ['层级', '上限 / 触发', '机制说明'],
            rows: [
              ['1. NSH 图像缓存上限', '64 MiB', '从 256 MiB 下调至 64 MiB，窗口关闭时显式调用 budget().clear()。'],
              ['2. 流式录屏预览', '0 MiB 预解码', '原生硬件 <video> 流式播放与按需 GIF 导出，避免 4K/5K 视频预解码帧缓冲占用。'],
              ['3. 隔离 OCR 子进程', '25s Idle', '单次上传合并执行 Apple Vision OCR 与二维码识别，子进程空闲 25s 自动退出。'],
              ['4. 堆内存压力释放', '550 ms', '重负载截图后防抖调用 malloc_zone_pressure_relief 归还未使用页。'],
            ],
          },
        ],
      },
      {
        id: 'workspace-dag',
        heading: '严格单向 Workspace DAG',
        blocks: [
          {
            type: 'code',
            lang: 'text',
            code: 'apus-app  ──►  apus-platform  ──►  apus-core\n     └──────────────────────────────►┘',
          },
        ],
      },
    ],
  },
  faq: {
    slug: 'faq',
    group: 'reference',
    title: '故障排查与日志',
    summary: '常见 macOS 权限问题、空白截图排查以及本地 CI 验证命令。',
    sections: [
      {
        id: 'blank-capture',
        heading: '截图只显示桌面壁纸',
        blocks: [
          {
            type: 'p',
            text: '当屏幕录制权限未开启，或从旧版（<= v0.1.2）升级导致 TCC 授权失效时，macOS 只会返回桌面壁纸。打开「Apus 偏好设置 → 权限」点击「重置并重新注册权限」（会自动清理旧记录并注册当前 Apus.app，无需手动删旧添新），在系统设置中打开开关待状态自动变绿后点击「重启 Apus」即可。自 v0.1.3 起已启用固定证书签名，后续升级将自动保留权限。',
          },
        ],
      },
      {
        id: 'ci-checks',
        heading: '本地 CI 验证命令',
        blocks: [
          {
            type: 'code',
            lang: 'bash',
            code: 'cargo fmt --all -- --check\ncargo clippy --workspace --all-targets -- -D warnings\ncargo test --workspace\ncargo tree -p apus-core',
          },
        ],
      },
    ],
  },
};

export const DOCS: Record<Locale, Record<DocSlug, DocPage>> = {
  en: DOCS_EN,
  zh: DOCS_ZH,
};
