export type Locale = 'en' | 'zh';

export type StageKey = 'snap' | 'annotate' | 'ocr' | 'record' | 'pin';

export type ShortcutTab = 'global' | 'overlay' | 'preview' | 'pin';

export interface Copy {
  nav: {
    workflow: string;
    features: string;
    architecture: string;
    shortcuts: string;
    docs: string;
    download: string;
    github: string;
  };
  hero: {
    pill: string;
    title: string;
    titleAccent: string;
    subtitle: string;
    downloadAppleSilicon: string;
    downloadIntel: string;
    copyBrew: string;
    copied: string;
    licenseNote: string;
    stageLabel: string;
    stageTabs: Record<
      StageKey,
      {
        label: string;
        badge: string;
        caption: string;
        image: string;
        alt: string;
      }
    >;
  };
  workflow: {
    eyebrow: string;
    title: string;
    subtitle: string;
    steps: Array<{
      num: string;
      title: string;
      desc: string;
    }>;
  };
  bento: {
    eyebrow: string;
    title: string;
    subtitle: string;
    cards: {
      recording: { title: string; tag: string; desc: string };
      snap: { title: string; tag: string; desc: string };
      annotate: { title: string; tag: string; desc: string };
      ocr: { title: string; tag: string; desc: string };
      pin: { title: string; tag: string; desc: string };
      preferences: { title: string; tag: string; desc: string };
    };
  };
  arch: {
    eyebrow: string;
    title: string;
    subtitle: string;
    memoryTitle: string;
    layers: Array<{
      metric: string;
      title: string;
      desc: string;
    }>;
    dagTitle: string;
    dagSubtitle: string;
    crates: Array<{
      name: string;
      role: string;
      details: string;
    }>;
  };
  shortcuts: {
    eyebrow: string;
    title: string;
    subtitle: string;
    tabs: Record<ShortcutTab, string>;
    items: Record<ShortcutTab, Array<{ action: string; keys: string[] }>>;
  };
  cta: {
    title: string;
    subtitle: string;
    brewLabel: string;
    dmgArm: string;
    dmgIntel: string;
    permTitle: string;
    permDesc: string;
    footerNote: string;
  };
}

export const BREW_COMMAND =
  'brew tap hengistchan/apus https://github.com/hengistchan/apus && brew trust hengistchan/apus && brew install --cask apus';

export const REPO_URL = 'https://github.com/hengistchan/apus';
export const RELEASE_ARM_URL =
  'https://github.com/hengistchan/apus/releases/download/v0.2.4/Apus-v0.2.4-macos-arm64.dmg';
export const RELEASE_INTEL_URL =
  'https://github.com/hengistchan/apus/releases/download/v0.2.4/Apus-v0.2.4-macos-x64.dmg';

export const COPY: Record<Locale, Copy> = {
  en: {
    nav: {
      workflow: 'Workflow',
      features: 'Features',
      architecture: 'Architecture',
      shortcuts: 'Shortcuts',
      docs: 'Docs',
      download: 'Download',
      github: 'GitHub',
    },
    hero: {
      pill: 'v0.2.4 · macOS 15+ · Rust & NSH v0.11.0',
      title: 'Capture at Retina speed.',
      titleAccent: 'Record at 120fps.',
      subtitle:
        'An open-source, ultra-fast macOS screenshot and screen recording app built with Rust and Native Shell. Zero Electron overhead, offline Vision OCR, and crash-resilient fMP4 recording.',
      downloadAppleSilicon: 'Download for Apple Silicon',
      downloadIntel: 'Intel DMG',
      copyBrew: 'Copy Homebrew command',
      copied: 'Copied',
      licenseNote: 'MIT OR Apache-2.0 · Universal native performance',
      stageLabel: 'Interactive macOS Capture Stage',
      stageTabs: {
        snap: {
          label: 'Smart Snap & Loupe',
          badge: '120fps hit-test',
          caption:
            'Per-display ScreenCaptureKit Retina freeze with Display P3 ICC export, 120fps window & optional AXUIElement snap, and a circular pixel loupe.',
          image: './assets/smart-snap-loupe.png',
          alt: 'Apus Smart Snap window highlight and circular pixel loupe',
        },
        annotate: {
          label: 'Annotations',
          badge: '4-way redaction',
          caption:
            'Inline frosted-glass toolbar with crisp vector arrows, shapes, Undo/Redo, and 4-way redaction (Gaussian blur or mosaic × area or brush).',
          image: './assets/annotations-toolbar.png',
          alt: 'Apus inline frosted-glass annotation toolbar',
        },
        ocr: {
          label: 'Offline OCR',
          badge: 'Isolated worker',
          caption:
            'Offline Apple Vision OCR runs in a dedicated --vision-worker subprocess that automatically exits after 25s idle to keep resident memory lean.',
          image: './assets/in-selection-ocr.png',
          alt: 'Apus in-selection offline Apple Vision OCR text layer',
        },
        record: {
          label: 'fMP4 120fps',
          badge: 'Crash-resilient',
          caption:
            'SCStream + AVAssetWriter fragmented MP4 recording with 10s periodic fragments, SCStreamDelegate error capture, drop telemetry, and inline trim handles.',
          image: './assets/recording-preview.png',
          alt: 'Apus v0.2.4 recording preview and trim window',
        },
        pin: {
          label: 'Smart Pin',
          badge: 'In-pin OCR',
          caption:
            'Borderless, cursor-anchored floating pin windows running at 120fps across Spaces with scroll-to-scale, opacity control, and direct text selection.',
          image: './assets/smart-pin.png',
          alt: 'Apus v0.2.4 floating Smart Pin window',
        },
      },
    },
    workflow: {
      eyebrow: 'How It Works',
      title: 'Three steps. Zero context switching.',
      subtitle: 'Designed to stay invisible in the menu bar until the millisecond you need it.',
      steps: [
        {
          num: '01',
          title: 'Hit Hotkey',
          desc: 'Snapshot every display at native backingScaleFactor via ScreenCaptureKit before the overlay activates.',
        },
        {
          num: '02',
          title: 'Work Inline',
          desc: 'Snap windows at 120fps, annotate with vectors, redact with blur or mosaic, extract OCR text, or start recording right inside the selection.',
        },
        {
          num: '03',
          title: 'Instant Output',
          desc: 'Copy Display P3 PNG, save crash-resilient fMP4 / HEVC / Wu+Oklab GIF, or float a Smart Pin above every Space.',
        },
      ],
    },
    bento: {
      eyebrow: 'Feature Showcase',
      title: 'Built for people who live in macOS.',
      subtitle: 'Real v0.2.4 captures — no mockups, no heavy standalone image editor window.',
      cards: {
        recording: {
          title: 'SCStream + AVAssetWriter fMP4 Recording',
          tag: '30 / 60 / 120 FPS ProMotion',
          desc: '10s periodic crash-resilient fragments, SCStreamDelegate error capture with preview warnings, drop telemetry, H.264 / HEVC, Wu + Oklab palette GIF, system audio & mic, click ripples, Keystroke HUD, and inline trim handles.',
        },
        snap: {
          title: 'Smart Snap & Pixel Loupe',
          tag: 'Display P3 ICC',
          desc: 'Per-display Retina freeze with 120fps cached CGWindowList hit-testing, opt-in AXUIElement UI snap, and exact color readout.',
        },
        annotate: {
          title: 'Inline Toolbar & 4-Way Redaction',
          tag: 'Undo / Redo',
          desc: 'Vector arrows, rectangles, Gaussian blur or mosaic applied by area or freehand brush directly beneath your selection.',
        },
        ocr: {
          title: 'Offline Apple Vision OCR',
          tag: '25s idle exit',
          desc: 'Isolated --vision-worker subprocess keeps OCR completely offline and releases Vision frameworks automatically when idle.',
        },
        pin: {
          title: '120fps Smart Pin',
          tag: 'In-pin OCR',
          desc: 'Borderless cursor-anchored floating reference cards that stay above regular apps across Spaces with built-in text extraction.',
        },
        preferences: {
          title: 'Native NSH Preferences',
          tag: 'Bilingual & Theme-aware',
          desc: 'Progressive authorization, global hotkeys, capture/recording presets, and diagnostics crafted with NSH v0.11.0.',
        },
      },
    },
    arch: {
      eyebrow: 'Lean Memory & Architecture',
      title: 'Engineered to stay quiet and reclaim every byte.',
      subtitle: 'A 4-layer reclamation strategy paired with a strict pure-Rust workspace DAG.',
      memoryTitle: '4-Layer Memory Reclamation',
      layers: [
        {
          metric: '64 MiB',
          title: 'NSH Image Cache Cap',
          desc: 'Capped down from 256 MiB with explicit budget().clear() whenever overlay, preview, or pin windows close.',
        },
        {
          metric: '0 MiB',
          title: 'Streaming Video Preview',
          desc: 'Native hardware <video> streaming playback and on-demand GIF export avoid eager RGBA frame caches on 4K/5K clips.',
        },
        {
          metric: '25s Idle',
          title: 'Isolated --vision-worker',
          desc: 'Single-upload Apple Vision OCR + barcode worker runs in a helper subprocess that exits cleanly after 25s idle.',
        },
        {
          metric: '550 ms',
          title: 'Debounced Pressure Relief',
          desc: 'Automatic malloc_zone_pressure_relief call releases unused heap pages right after heavy capture bursts.',
        },
      ],
      dagTitle: 'Strict Workspace DAG',
      dagSubtitle: 'Clean crate boundaries make community Windows & Linux backends straightforward.',
      crates: [
        {
          name: 'apus-app',
          role: 'NSH v0.11.0 UI & AppBridge',
          details: 'Overlays, inline toolbar, Smart Pin, Recording Preview, Preferences, and nsh-testing headless suites.',
        },
        {
          name: 'apus-platform',
          role: 'OS Trait Abstractions',
          details: 'ScreenCaptureKit, SCStream + AVAssetWriter fMP4, Vision subprocess, clipboard, and permission checks behind traits.',
        },
        {
          name: 'apus-core',
          role: '100% Pure Rust Domain',
          details: 'DPI & coordinate math, Z-order snap, vector annotations, bidirectional scroll stitching, Wu + Oklab GIF quantization.',
        },
      ],
    },
    shortcuts: {
      eyebrow: 'Keyboard First',
      title: 'Shortcuts that match muscle memory.',
      subtitle: 'Every interactive overlay and floating panel supports borderless keyboard focus.',
      tabs: {
        global: 'Global',
        overlay: 'Overlay',
        preview: 'Recording Preview',
        pin: 'Smart Pin',
      },
      items: {
        global: [
          { action: 'Capture Region / Smart Snap (customizable)', keys: ['⌘', '⇧', 'X'] },
          { action: 'Start Screen Recording (customizable)', keys: ['⌘', '⇧', 'R'] },
        ],
        overlay: [
          { action: 'Confirm & Copy PNG', keys: ['Enter'] },
          { action: 'Copy Hex Color under Loupe', keys: ['C'] },
          { action: 'Toggle OCR Text Selection', keys: ['O'] },
          { action: 'Pin Selection to Screen', keys: ['P'] },
          { action: 'Start Scroll Capture after Selection', keys: ['G'] },
          { action: 'Undo / Redo Annotation', keys: ['⌘', 'Z'] },
          { action: 'Cancel Overlay', keys: ['Esc'] },
        ],
        preview: [
          { action: 'Play / Pause Preview', keys: ['Space'] },
          { action: 'Set Trim In / Out', keys: ['[', ']'] },
          { action: 'Save Recording', keys: ['⌘', 'S'] },
          { action: 'Copy Recording', keys: ['⌘', 'C'] },
        ],
        pin: [
          { action: 'Scale Pin Window', keys: ['Scroll'] },
          { action: 'Toggle In-Pin OCR', keys: ['O'] },
          { action: 'Copy Pinned Image', keys: ['⌘', 'C'] },
          { action: 'Close Pin Window', keys: ['Esc'] },
        ],
      },
    },
    cta: {
      title: 'Ready for faster captures?',
      subtitle: 'Install Apus v0.2.4 with Homebrew or grab the signed macOS 15+ DMG directly.',
      brewLabel: 'Homebrew Cask',
      dmgArm: 'Apple Silicon DMG (arm64)',
      dmgIntel: 'Intel DMG (x86_64)',
      permTitle: 'Progressive Authorization',
      permDesc:
        'Screen Recording is requested only on first capture, while Accessibility and Microphone are strictly opt-in. Starting with v0.1.3, releases use a persistent signing certificate so macOS preserves permissions across future updates, with one-click reset & live status refresh in Settings.',
      footerNote: 'Apus v0.2.4 · Dual-licensed under MIT OR Apache-2.0 · Built with Rust & NSH v0.11.0',
    },
  },
  zh: {
    nav: {
      workflow: '工作流',
      features: '特性',
      architecture: '架构',
      shortcuts: '快捷键',
      docs: '文档',
      download: '下载',
      github: 'GitHub',
    },
    hero: {
      pill: 'v0.2.4 · macOS 15+ · Rust & NSH v0.11.0',
      title: 'Retina 级瞬时截图，',
      titleAccent: '120fps 流畅录屏。',
      subtitle:
        '开源、极速的 macOS 原生截图与录屏工具，基于 Rust 与 Native Shell 构建。无 Electron 开销、离线 Vision OCR 与防崩溃 fMP4 录屏。',
      downloadAppleSilicon: '下载 Apple Silicon 版',
      downloadIntel: 'Intel DMG',
      copyBrew: '复制 Homebrew 命令',
      copied: '已复制',
      licenseNote: 'MIT OR Apache-2.0 双许可 · 原生性能',
      stageLabel: '交互式 macOS 捕获舞台',
      stageTabs: {
        snap: {
          label: '智能吸附与放大镜',
          badge: '120fps 命中',
          caption:
            '逐屏 ScreenCaptureKit Retina 冻结，支持 Display P3 ICC 色彩导出、120fps 窗口与可选 AXUIElement 吸附以及圆形像素放大镜。',
          image: './assets/smart-snap-loupe.png',
          alt: 'Apus 智能吸附与圆形像素放大镜',
        },
        annotate: {
          label: '矢量标注',
          badge: '四向脱敏',
          caption:
            '选区下方内联毛玻璃工具栏，支持矢量箭头、矩形、撤销/重做与四向脱敏（高斯模糊 / 马赛克 × 区域 / 画笔）。',
          image: './assets/annotations-toolbar.png',
          alt: 'Apus 内联毛玻璃标注工具栏',
        },
        ocr: {
          label: '离线 OCR',
          badge: '独立进程',
          caption:
            '离线 Apple Vision OCR 运行在独立的 --vision-worker 子进程中，空闲 25 秒后自动退出，保持常驻内存轻盈。',
          image: './assets/in-selection-ocr.png',
          alt: 'Apus 选区内离线 Apple Vision OCR 文字层',
        },
        record: {
          label: 'fMP4 120fps',
          badge: '防崩溃分片',
          caption:
            '基于 SCStream + AVAssetWriter 的 fMP4 录制，每 10 秒定期写入防崩溃分片，支持 SCStreamDelegate 错误捕获、丢帧遥测与内联裁剪。',
          image: './assets/recording-preview.png',
          alt: 'Apus v0.2.4 录屏预览与裁剪窗口',
        },
        pin: {
          label: '智能贴图',
          badge: '图内 OCR',
          caption:
            '无边框、光标锚定的 120fps 悬浮贴图窗口，跨 Space 置顶，支持滚轮缩放、透明度调节与直接文字提取。',
          image: './assets/smart-pin.png',
          alt: 'Apus v0.2.4 悬浮智能贴图窗口',
        },
      },
    },
    workflow: {
      eyebrow: '工作流程',
      title: '三步完成，零上下文切换。',
      subtitle: '安静地驻留在菜单栏，直到你按下快捷键的那一毫秒。',
      steps: [
        {
          num: '01',
          title: '按下快捷键',
          desc: '在遮罩层激活前，通过 ScreenCaptureKit 按每个屏幕的原生 backingScaleFactor 完成无污染冻结。',
        },
        {
          num: '02',
          title: '选区内操作',
          desc: '120fps 窗口吸附、矢量标注、模糊/马赛克脱敏、离线 OCR 取字或直接开启录屏，全部在选区内完成。',
        },
        {
          num: '03',
          title: '即时输出',
          desc: '复制 Display P3 PNG、导出防崩溃 fMP4 / HEVC / Wu+Oklab 调色板 GIF，或悬浮为跨 Space 智能贴图。',
        },
      ],
    },
    bento: {
      eyebrow: '核心特性',
      title: '为重度 macOS 用户而生。',
      subtitle: '全部来自 v0.2.4 真实截图 — 没有臃肿的独立图像编辑器窗口。',
      cards: {
        recording: {
          title: 'SCStream + AVAssetWriter fMP4 录屏',
          tag: '30 / 60 / 120 FPS ProMotion',
          desc: '10 秒定期防崩溃分片、SCStreamDelegate 错误捕获与预览警告、丢帧遥测、H.264 / HEVC、Wu + Oklab 调色板 GIF、系统音频与麦克风、点击波纹、按键 HUD 与内联裁剪。',
        },
        snap: {
          title: '智能吸附与像素放大镜',
          tag: 'Display P3 ICC',
          desc: '逐屏 Retina 冻结、120fps 缓存 CGWindowList 命中测试、可选 AXUIElement 控件级吸附与精准色值读取。',
        },
        annotate: {
          title: '内联工具栏与四向脱敏',
          tag: 'Undo / Redo',
          desc: '在选区正下方提供矢量箭头、矩形、以及高斯模糊/马赛克 × 区域/画笔四向脱敏能力。',
        },
        ocr: {
          title: '离线 Apple Vision OCR',
          tag: '25s 空闲退出',
          desc: '通过独立 --vision-worker 子进程完全离线运行，空闲 25 秒自动退出并释放框架内存。',
        },
        pin: {
          title: '120fps 智能贴图',
          tag: '图内 OCR',
          desc: '无边框光标锚定悬浮窗口，跨 Space 保持在普通应用之上，支持贴图内直接选字复制。',
        },
        preferences: {
          title: '原生 NSH 偏好设置',
          tag: '双语与深浅色',
          desc: '基于 NSH v0.11.0 构建的渐进式权限管理、全局快捷键、录制预设与诊断面板。',
        },
      },
    },
    arch: {
      eyebrow: '轻盈内存与架构',
      title: '克制资源占用，主动回收每一字节。',
      subtitle: '4 层内存回收策略搭配严格的纯 Rust 工作区 DAG 依赖边界。',
      memoryTitle: '4 层内存回收机制',
      layers: [
        {
          metric: '64 MiB',
          title: 'NSH 图像缓存上限',
          desc: '从 256 MiB 下调至 64 MiB，并在遮罩、预览或贴图窗口关闭时显式调用 budget().clear()。',
        },
        {
          metric: '0 MiB',
          title: '流式视频预览与按需导出',
          desc: '原生硬件 <video> 流式播放与按需 GIF 导出，彻底省去 4K/5K 录屏的预解码帧缓冲内存。',
        },
        {
          metric: '25s 空闲',
          title: '独立 --vision-worker',
          desc: '单次上传合并执行 Apple Vision OCR 与二维码识别，25 秒无活动后子进程自动退出回收内存。',
        },
        {
          metric: '550 ms',
          title: '防抖堆内存压力释放',
          desc: '高负载捕获结束后自动触发 malloc_zone_pressure_relief，归还闲置堆内存页。',
        },
      ],
      dagTitle: '严格工作区 DAG',
      dagSubtitle: '清晰的 crate 边界，方便社区贡献 Windows 与 Linux 后端。',
      crates: [
        {
          name: 'apus-app',
          role: 'NSH v0.11.0 界面与 AppBridge',
          details: '捕获遮罩、内联工具栏、智能贴图、录屏预览、偏好设置与 nsh-testing 无头 UI 测试。',
        },
        {
          name: 'apus-platform',
          role: '操作系统 Trait 抽象层',
          details: 'ScreenCaptureKit、SCStream + AVAssetWriter fMP4、Vision 子进程、剪贴板与权限检测均封装在 trait 之后。',
        },
        {
          name: 'apus-core',
          role: '100% 纯 Rust 领域逻辑',
          details: 'DPI 与坐标转换、Z 序窗口吸附、矢量标注、双向长截图拼接、Wu + Oklab GIF 量化。',
        },
      ],
    },
    shortcuts: {
      eyebrow: '键盘优先',
      title: '符合肌肉记忆的快捷键。',
      subtitle: '所有交互式遮罩与无边框悬浮面板均支持完整的键盘焦点。',
      tabs: {
        global: '全局',
        overlay: '捕获遮罩',
        preview: '录屏预览',
        pin: '智能贴图',
      },
      items: {
        global: [
          { action: '区域截图 / 智能吸附（可自定义）', keys: ['⌘', '⇧', 'X'] },
          { action: '开始屏幕录制（可自定义）', keys: ['⌘', '⇧', 'R'] },
        ],
        overlay: [
          { action: '确认并复制 PNG', keys: ['Enter'] },
          { action: '复制放大镜处 Hex 色值', keys: ['C'] },
          { action: '切换 OCR 文字选择', keys: ['O'] },
          { action: '将选区钉在桌面上（贴图）', keys: ['P'] },
          { action: '选区完成后开始滚动长截图', keys: ['G'] },
          { action: '撤销 / 重做标注', keys: ['⌘', 'Z'] },
          { action: '取消捕获', keys: ['Esc'] },
        ],
        preview: [
          { action: '播放 / 暂停预览', keys: ['Space'] },
          { action: '设置裁剪入点 / 出点', keys: ['[', ']'] },
          { action: '保存录屏', keys: ['⌘', 'S'] },
          { action: '复制录屏', keys: ['⌘', 'C'] },
        ],
        pin: [
          { action: '缩放贴图窗口', keys: ['Scroll'] },
          { action: '切换图内 OCR', keys: ['O'] },
          { action: '复制贴图图像', keys: ['⌘', 'C'] },
          { action: '关闭贴图窗口', keys: ['Esc'] },
        ],
      },
    },
    cta: {
      title: '准备好体验更快的捕获了吗？',
      subtitle: '通过 Homebrew 一键安装 Apus v0.2.4，或直接下载已签名的 macOS 15+ DMG。',
      brewLabel: 'Homebrew Cask',
      dmgArm: 'Apple Silicon DMG (arm64)',
      dmgIntel: 'Intel DMG (x86_64)',
      permTitle: '渐进式权限策略',
      permDesc:
        '仅在首次捕获时请求屏幕录制权限，辅助功能与麦克风均按需开启。自 v0.1.3 起发布包使用固定证书签名，后续升级自动保留权限；偏好设置内也提供一键重置重注册与状态自动刷新。',
      footerNote: 'Apus v0.2.4 · MIT OR Apache-2.0 双许可 · 基于 Rust 与 NSH v0.11.0 构建',
    },
  },
};
