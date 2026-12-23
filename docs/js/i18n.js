// Apus Website Bilingual Dictionary (Simplified Chinese & English)

export const TRANSLATIONS = {
  'zh-CN': {
    meta: {
      title: 'Apus — 开源原生 macOS 15+ 截屏与录屏工具',
      description:
        '用 Rust 与 Native Shell (NSH) 打造的开源、GPU 加速 macOS 15+ 截屏与录屏工具。14 MB 闲置内存、74 ms 双屏抓取、120fps 智能吸附、硬件加速 MP4/GIF 录屏、离线 OCR 与原生贴图。',
    },
    nav: {
      features: '功能',
      benchmarks: '性能',
      install: '安装',
      shortcuts: '快捷键',
      architecture: '架构',
      github: 'GitHub',
      langToggleAria: '切换语言为英文',
      themeToggleAria: '切换浅色或深色主题',
      menuAria: '打开导航菜单',
    },
    hero: {
      eyebrowFallback: 'macOS 15+ · 开源原生',
      eyebrowWithVersion: '{version} · macOS 15+ · MIT / Apache-2.0',
      title: '截取、录屏、标注、识字、贴图 —— 一气呵成。',
      subtitle:
        '用 Rust 与 Native Shell (NSH) 打造的开源原生 macOS 15+ 截屏录屏工具。常驻菜单栏无 Dock 图标，14 MB 闲置内存，120fps 丝滑响应，全程不打断你的心流。',
      downloadArm64: '下载 Apple Silicon 版',
      downloadX64: '下载 Intel Mac 版',
      downloadFallback: '前往 GitHub Releases 下载',
      recommendedTag: '推荐本机',
      detectedArm64: '已识别本机：macOS (Apple Silicon)',
      detectedX64: '已识别本机：macOS (Intel)',
      detectedMacUnknown: '已识别本机：macOS（默认推荐 Apple Silicon）',
      otherArchArm64: 'Intel Mac (.dmg)',
      otherArchX64: 'Apple Silicon (.dmg)',
      checksumsLink: 'SHA256 校验',
      allReleasesLink: '全部版本',
      nonMacNoticeTitle: '当前原生版本面向 macOS 15+',
      nonMacNoticeBody:
        '检测到你正在使用非 macOS 设备（{os}）。你仍可直接下载 macOS 安装包，或浏览下方跨平台架构路线图参与 Windows / Linux 后端共建。',
      nonMacRoadmapCta: '查看跨平台架构 →',
      brewLabel: 'Homebrew 一键安装',
      brewCopyHint: '复制后粘贴到 macOS 终端即可完成安装（含 Homebrew 7+ 信任命令）',
      copyBtn: '复制',
      copiedBtn: '已复制',
      heroCaption: 'Apus 120fps 选区、圆形像素放大镜、毛玻璃标注栏与桌面贴图',
    },
    benchmarks: {
      eyebrow: 'Release 构建实测',
      title: '原生性能，克制到每一毫秒与每一兆内存',
      subtitle:
        '基于 Rust、Native Shell (NSH) 与 Apple 原生框架（ScreenCaptureKit、Core Image、NSPanel + CALayer），告别 Electron 内存膨胀与卡顿。',
      m1Value: '14.0 MB',
      m1Label: '闲置脏内存',
      m1Detail: 'vmmap TOTAL DIRTY，常驻菜单栏无 Dock 图标',
      m2Value: '74 ms',
      m2Label: '双屏 Retina 热截屏',
      m2Detail: 'ScreenCaptureKit 按原生 backingScaleFactor 并行抓取',
      m3Value: '0.10 ms',
      m3Label: '原生贴图缩放延迟',
      m3Detail: 'NSPanel + CALayer 架构，单张贴图仅占 4–6 MB 内存',
      m4Value: '120 fps',
      m4Label: '智能吸附与放大镜',
      m4Detail: 'Core Image 模糊 2.32 ms · 滚动拼接 1.57 ms/帧',
      footnote:
        '以上数据均在 macOS 15+ Release 构建下实测验证。无后台 Electron 进程，无需常驻厚重编辑器窗口。',
    },
    features: {
      eyebrow: '核心能力',
      title: '每一个高频场景，都在同一块屏幕上完成',
      subtitle:
        '无需切换独立编辑器，也无需为录屏、长截图、离线 OCR 或悬浮贴图支付订阅费。',
      zoomHint: '点击查看大图',
      recBadge: '硬件加速录屏',
      recTitle: 'MP4 & 高清 GIF 录屏，录完即裁',
      recDesc:
        '按下 ⌘⇧R 框选窗口或区域，在磨砂准备栏中直接选择参数开录。停止后弹出原生 AVPlayerLayer 60fps 预览窗，拖动时间轴手柄无损裁剪并一键保存或复制。',
      recPoint1: 'MP4（H.264 / HEVC · 30/60fps）：ScreenCaptureKit 零拷贝硬件 Media Engine 编码。',
      recPoint2: '2-Pass Oklab / Wu 调色板高清小体积 GIF：支持后台预烘焙与 MP4/GIF 无缝切换。',
      recPoint3: '系统音频（自动排除自身回声）+ 麦克风 + 鼠标点击波纹与按键回显浮层。',
      recStat1Label: '预览帧率',
      recStat1Val: '60 fps 原生',
      recStat2Label: '裁剪方式',
      recStat2Val: 'MP4 无损直切',
      recStat3Label: '回声消除',
      recStat3Val: '自动排除自身',

      snapBadge: '多屏瞬时冻结',
      snapTitle: '120fps 智能吸附 & 圆形像素放大镜',
      snapDesc:
        '并行抓取每块显示器的物理像素画面，完美适配 1x / 2x 混合缩放。触发瞬间缓存窗口层级实现零延迟吸附，可选开启辅助功能实现控件级精准吸附；GPU 渲染抗锯齿圆形放大镜实时显示 #HEX 与坐标，按 C 一键复制色值。',

      annoBadge: '内联标注栏',
      annoTitle: '轻量毛玻璃胶囊条，绝不遮挡画面',
      annoDesc:
        '选区下方直接浮现克制的毛玻璃工具栏，靠近屏幕边缘自动翻转，二级属性栏永远朝远离选区方向展开。内置箭头、矩形、椭圆、画笔、荧光笔、序号、中文输入法文字、聚光灯高亮，以及马赛克/高斯模糊 × 框选/涂抹四合一打码。',

      ocrBadge: '离线原位 OCR',
      ocrTitle: '按 O 本地识字，直接划词复制',
      ocrDesc:
        '调用 macOS 原生 Apple Vision（VNRecognizeTextRequest），约 150 ms 完成中英文及代码识别。完全离线、不上传云端，在冻结选区或悬浮贴图上直接单击或拖框复制。',

      scrollBadge: '双向滚动长截图',
      scrollTitle: '流式无缝拼接长网页与代码',
      scrollDesc:
        '截图选区完成后按 G 或点击工具栏即可开始滚动长截图。基于 SCStream 后台采集与独立线程 ScrollStitcher（ZNCC + 动态遮罩 + 视口追踪），约 1.57 ms/帧自动完成向上与向下双向拼接，完成后直接保存、复制或贴图。',

      pinBadge: '纯原生浮窗贴图',
      pinTitle: '按 P 钉在桌面，0.10 ms 丝滑缩放',
      pinDesc:
        '采用纯原生 NSPanel + CALayer 无边框置顶浮窗，单张仅占 ~4–6 MB 内存。支持双指捏合与滚轮锚定光标 120fps 缩放、⌘+滚轮调透明度，以及贴图内直接按 O 识字。菜单栏「贴图剪贴板」和 apus://pin-clipboard 会贴上当前剪贴板图片或文本卡片。',

      prefsBadge: 'macOS 原生偏好设置',
      prefsTitle: '双语自适应、登录自启与渐进式权限',
      prefsDesc:
        '自动跟随系统语言与深浅色主题，支持全局快捷键热切换、工具栏自定义、自定义保存目录、SMAppService 登录时启动、应用内检查更新与清晰的隐私权限状态引导。',
    },
    install: {
      eyebrow: '安装与上手',
      title: '几秒钟完成安装，开箱即用',
      subtitle: '支持 macOS 15 Sequoia 及以上版本，提供 Apple Silicon 与 Intel 双架构原生构建。',
      tabBrew: 'Homebrew（推荐）',
      tabDmg: '直接下载 DMG',
      tabSource: '源码编译',
      brewInstallTitle: '首次安装',
      brewInstallNote: 'Homebrew 7+ 首次添加第三方 Tap 需执行 brew trust，粘贴以下 3 行到终端即可：',
      brewUpgradeTitle: '后续一键升级',
      dmgLoading: '正在同步 GitHub 最新 Release 信息…',
      dmgFallbackNotice:
        '当前无法直连 GitHub API（可能受网络或匿名限流影响），已为你切换至 GitHub Releases 安全直达链接。',
      dmgReleaseMeta: '最新版本 {version} · 发布于 {date}',
      dmgArm64Title: 'Apple Silicon (M1 / M2 / M3 / M4)',
      dmgArm64Sub: '原生 arm64 架构 · 推荐绝大多数现代 Mac',
      dmgX64Title: 'Intel Mac (x86_64)',
      dmgX64Sub: '原生 x64 架构 · 适用于 Intel 处理器 Mac',
      dmgDownloadBtn: '下载 DMG',
      dmgVerifyLabel: '校验文件完整性：',
      sourceReqTitle: '环境要求：macOS 15+ 与 Rust 工具链（Edition 2024）',
      sourceRunTitle: '克隆并运行菜单栏应用',
      sourceBundleTitle: '打包独立 Apus.app',
      permTitle: '渐进式隐私权限，按需开启',
      permBody:
        '首次截屏或录屏时仅请求「屏幕录制」权限；「辅助功能」与「麦克风」按需开启。自 v0.1.3 起发布包使用固定证书签名，授权后升级自动保留权限；偏好设置亦支持一键重置重注册与状态实时刷新。',
      updateTitle: '应用内检查更新 ↔ 浏览器闭环',
      updateBody:
        '安装后可随时在 Apus 菜单栏点击「检查更新」（内置 macOS 系统代理识别与 Ed25519 签名校验），支持应用内一键下载安装升级，也可通过 brew update && brew upgrade --cask hengistchan/apus/apus 更新。',
    },
    shortcuts: {
      eyebrow: '键盘优先',
      title: '快捷键速查表',
      subtitle: '常用操作均支持单手直达，全局快捷键可在偏好设置中随时热切换。',
      filterAll: '全部',
      filterGlobal: '全局',
      filterCapture: '截屏选区',
      filterRecording: '录屏预览',
      filterPin: '悬浮贴图',
      colContext: '场景',
      colAction: '功能',
      colKeys: '快捷键 / 手势',
      items: [
        { cat: 'global', ctx: '全局', action: '冻结所有屏幕并开始截图', keys: ['⌘', '⇧', 'X'], note: '可在设置中热切换' },
        { cat: 'global', ctx: '全局', action: '框选区域并开始 / 停止录屏', keys: ['⌘', '⇧', 'R'], note: '可在设置中热切换' },
        { cat: 'capture', ctx: '截屏选区', action: '复制当前像素 #HEX 色值', keys: ['C'] },
        { cat: 'capture', ctx: '截屏选区', action: '选区内离线 OCR 识字', keys: ['O'] },
        { cat: 'capture', ctx: '截屏选区', action: '将选区钉在桌面上（贴图）', keys: ['P'] },
        { cat: 'capture', ctx: '截屏选区', action: '选区完成后开始滚动长截图', keys: ['G'] },
        { cat: 'capture', ctx: '截屏选区', action: '复制图片（或选中的 OCR 文字）', keys: ['⌘', 'C'], altKeys: ['Enter'] },
        { cat: 'capture', ctx: '截屏选区', action: '保存 PNG 到默认 / 自定义目录', keys: ['⌘', 'S'] },
        { cat: 'capture', ctx: '截屏选区', action: '撤销 / 重做标注', keys: ['⌘', 'Z'], altKeys: ['⌘', '⇧', 'Z'] },
        { cat: 'capture', ctx: '截屏选区', action: '退出 OCR / 取消截图', keys: ['Esc'] },
        { cat: 'recording', ctx: '录屏预览', action: '播放 / 暂停预览', keys: ['Space'] },
        { cat: 'recording', ctx: '录屏预览', action: '保存录屏 / 复制文件到剪贴板', keys: ['⌘', 'S'], altKeys: ['⌘', 'C'] },
        { cat: 'recording', ctx: '录屏预览', action: '放弃并关闭预览', keys: ['Esc'] },
        { cat: 'pin', ctx: '悬浮贴图', action: '光标锚定 120fps 缩放', keys: ['双指捏合'], altKeys: ['滚轮'] },
        { cat: 'pin', ctx: '悬浮贴图', action: '调节贴图透明度', keys: ['⌘', '滚轮'], altKeys: ['[' , ']'] },
        { cat: 'pin', ctx: '悬浮贴图', action: '恢复 100% 大小与不透明', keys: ['0'] },
        { cat: 'pin', ctx: '悬浮贴图', action: '贴图内直接离线 OCR 识字', keys: ['O'] },
        { cat: 'pin', ctx: '悬浮贴图', action: '展开快捷操作菜单', keys: ['右键点击'] },
      ],
    },
    architecture: {
      eyebrow: '架构与开源共建',
      title: '严格单向分层，为跨平台而生',
      subtitle:
        '采用清晰的 Rust Workspace 分层架构，所有系统能力收敛在统一 Trait 边界之后，核心逻辑 100% 脱离显示服务可单测。欢迎社区一起共建 Windows 与 Linux 后端。',
      layer1Name: 'apus-app',
      layer1Role: 'NSH 视图与编排层',
      layer1Desc: '基于 Native Shell (NSH v0.11.0) 构建毛玻璃标注栏、选区交互、录屏预览与双语原生偏好设置。',
      layer2Name: 'apus-platform',
      layer2Role: '跨平台 OS Trait 与系统适配层',
      layer2Desc: '所有系统调用收敛在 traits.rs；当前内置 macOS 15+ 实现（ScreenCaptureKit / SCRecordingOutput / objc2 / Vision），预留 Windows & Linux 扩展位。',
      layer3Name: 'apus-core',
      layer3Role: '纯 Rust 领域层（零 OS/UI 依赖）',
      layer3Desc: '坐标换算、智能吸附、矢量标注与打码算法、双向滚动拼接 ScrollStitcher、GIF 差分编码与 OCR/贴图状态机。',
      licenseBadge: 'MIT OR Apache-2.0 双许可开源',
      ctaContribute: '阅读贡献指南',
      ctaTraits: '查看 Platform Traits',
      ctaRepo: '前往 GitHub 仓库',
    },
    footer: {
      tagline: '开源、原生、GPU 加速的 macOS 15+ 截屏与录屏工具。',
      license: '采用 MIT OR Apache-2.0 双许可开源',
      linksRepo: 'GitHub 仓库',
      linksReleases: '发行版本',
      linksIssues: '问题反馈',
      linksReadmeEn: 'English README',
      linksReadmeZh: '中文 README',
    },
    lightbox: {
      closeAria: '关闭大图预览',
    },
  },

  en: {
    meta: {
      title: 'Apus — Open-Source Native macOS 15+ Screenshot & Screen Recording',
      description:
        'An open-source, GPU-accelerated macOS 15+ screenshot and screen recording app built with Rust and Native Shell (NSH). 14 MB idle RAM, 74 ms dual-display capture, 120fps Smart Snap, hardware MP4/GIF recording, offline OCR, and native pins.',
    },
    nav: {
      features: 'Features',
      benchmarks: 'Benchmarks',
      install: 'Install',
      shortcuts: 'Shortcuts',
      architecture: 'Architecture',
      github: 'GitHub',
      langToggleAria: 'Switch language to Simplified Chinese',
      themeToggleAria: 'Toggle light or dark theme',
      menuAria: 'Toggle navigation menu',
    },
    hero: {
      eyebrowFallback: 'macOS 15+ · Open Source',
      eyebrowWithVersion: '{version} · macOS 15+ · MIT / Apache-2.0',
      title: 'Snap, record, annotate, extract text, and pin — in a blink.',
      subtitle:
        'An open-source, GPU-accelerated screenshot & screen recording app built with Rust and Native Shell (NSH) for macOS 15+. Menu-bar native with 14 MB idle RAM and 120fps responsiveness — never breaking your flow.',
      downloadArm64: 'Download for Apple Silicon',
      downloadX64: 'Download for Intel Mac',
      downloadFallback: 'Download on GitHub Releases',
      recommendedTag: 'Recommended',
      detectedArm64: 'Detected: macOS (Apple Silicon)',
      detectedX64: 'Detected: macOS (Intel)',
      detectedMacUnknown: 'Detected: macOS (Apple Silicon recommended)',
      otherArchArm64: 'Intel Mac (.dmg)',
      otherArchX64: 'Apple Silicon (.dmg)',
      checksumsLink: 'SHA256 Checksums',
      allReleasesLink: 'All Releases',
      nonMacNoticeTitle: 'Native builds currently target macOS 15+',
      nonMacNoticeBody:
        'You appear to be on {os}. All macOS DMG downloads remain available below, and you can explore our cross-platform trait architecture to help bring Apus to Windows and Linux.',
      nonMacRoadmapCta: 'Explore Architecture →',
      brewLabel: 'Install via Homebrew',
      brewCopyHint: 'Paste into your macOS Terminal to install (includes Homebrew 7+ tap trust)',
      copyBtn: 'Copy',
      copiedBtn: 'Copied',
      heroCaption: 'Apus 120fps selection, circular pixel loupe, frosted-glass toolbar, and Smart Pin',
    },
    benchmarks: {
      eyebrow: 'Verified on Release Builds',
      title: 'Native speed measured in milliseconds and megabytes',
      subtitle:
        'Engineered directly on Rust, Native Shell (NSH), and native Apple frameworks (ScreenCaptureKit, Core Image, NSPanel + CALayer) — zero Electron bloat.',
      m1Value: '14.0 MB',
      m1Label: 'Idle Dirty Memory',
      m1Detail: 'vmmap TOTAL DIRTY — menu-bar resident, zero Dock clutter',
      m2Value: '74 ms',
      m2Label: 'Dual-Retina Warm Capture',
      m2Detail: 'Parallel ScreenCaptureKit freeze at native backingScaleFactor',
      m3Value: '0.10 ms',
      m3Label: 'Pin Zoom Latency',
      m3Detail: 'Native NSPanel + CALayer pins using ~4–6 MB each',
      m4Value: '120 fps',
      m4Label: 'Smart Snap & Loupe',
      m4Detail: '2.32 ms Core Image blur · 1.57 ms/frame scroll stitching',
      footnote:
        'All metrics measured on macOS 15+ Release builds. No background browser runtime, no heavy standalone editor window.',
    },
    features: {
      eyebrow: 'Core Capabilities',
      title: 'Every capture workflow, right on the screen you work on',
      subtitle:
        'No sluggish editor popups and no paywalls for screen recording, scrolling capture, offline OCR, or floating reference pins.',
      zoomHint: 'Click to enlarge',
      recBadge: 'Hardware Screen Recording',
      recTitle: 'MP4 & crisp GIF recording with instant Trim',
      recDesc:
        'Press ⌘⇧R to snap any window or region and configure recording inline. Stopping opens a native 60fps AVPlayerLayer preview with lossless In/Out timeline Trim handles, save, or clipboard copy.',
      recPoint1: 'MP4 (H.264 / HEVC · 30/60fps): Zero-copy ScreenCaptureKit hardware Media Engine encoding.',
      recPoint2: '2-Pass Oklab / Wu palette compact GIFs with background pre-bake and seamless MP4/GIF switching.',
      recPoint3: 'System audio (auto self-echo exclusion), microphone input, click ripples & Keystroke HUD overlay.',
      recStat1Label: 'Preview Playback',
      recStat1Val: '60 fps Native',
      recStat2Label: 'Timeline Trim',
      recStat2Val: 'Lossless MP4',
      recStat3Label: 'System Audio',
      recStat3Val: 'Echo-Free',

      snapBadge: 'Multi-Monitor Freeze',
      snapTitle: '120fps Smart Snap & Circular Pixel Loupe',
      snapDesc:
        'Captures every display in parallel at its native backingScaleFactor — crisp on mixed 1x/2x monitors. Window geometry is cached at trigger for zero-latency snap (with optional AXUIElement UI-control snap), paired with an anti-aliased GPU circular loupe showing #HEX coordinates (press C to copy).',

      annoBadge: 'Inline Toolbar',
      annoTitle: 'Frosted-glass capsule that stays out of your way',
      annoDesc:
        'Floats right beneath your selection and auto-flips near screen edges, with secondary controls always expanding away from your capture. Includes arrows, shapes, pen, highlighter, step numbers, IME-aware text, spotlight, and 4-way redaction (pixelate / Gaussian blur × region / brush).',

      ocrBadge: 'Offline In-Selection OCR',
      ocrTitle: 'Press O to extract text locally in ~150 ms',
      ocrDesc:
        'Powered by Apple Vision (VNRecognizeTextRequest) completely offline — zero cloud uploads. Recognizes English, Chinese, and code right on top of your frozen selection or pinned window for instant drag-select and copy.',

      scrollBadge: 'Bidirectional Scrolling',
      scrollTitle: 'Stitch long pages, chats, and code seamlessly',
      scrollDesc:
        'After a capture selection, press G or use the toolbar to start scroll capture. Streams live frames via SCStream while a background ScrollStitcher (ZNCC + dynamic masking + viewport tracking) aligns upward and downward scrolling at ~1.57 ms/frame.',

      pinBadge: 'Native Smart Pin',
      pinTitle: 'Press P to float borderless reference pins',
      pinDesc:
        'Pure native NSPanel + CALayer windows (~4–6 MB each) with 0.10 ms cursor-anchored 120fps pinch/scroll zoom, ⌘+Scroll opacity control, and direct in-pin OCR with O. Pin Clipboard and apus://pin-clipboard pin the current clipboard image or text card.',

      prefsBadge: 'Native macOS Preferences',
      prefsTitle: 'Bilingual, Launch at Login & progressive privacy',
      prefsDesc:
        'Follows your macOS language and appearance automatically, with live global hotkey switching, toolbar customization, custom save folder, SMAppService Launch at Login, in-app Update Check, and clear permission controls.',
    },
    install: {
      eyebrow: 'Installation',
      title: 'Up and running in seconds',
      subtitle: 'Built for macOS 15 Sequoia and newer, with native Apple Silicon and Intel builds.',
      tabBrew: 'Homebrew (Recommended)',
      tabDmg: 'Direct DMG',
      tabSource: 'Build from Source',
      brewInstallTitle: 'First-time install',
      brewInstallNote: 'Homebrew 7+ requires trusting third-party taps once. Paste these 3 lines into Terminal:',
      brewUpgradeTitle: 'Upgrade later',
      dmgLoading: 'Syncing latest release from GitHub…',
      dmgFallbackNotice:
        'Live GitHub API lookup is currently unavailable (offline or rate-limited). Safe direct links to GitHub Releases are active below.',
      dmgReleaseMeta: 'Latest {version} · Released {date}',
      dmgArm64Title: 'Apple Silicon (M1 / M2 / M3 / M4)',
      dmgArm64Sub: 'Native arm64 build · Recommended for modern Macs',
      dmgX64Title: 'Intel Mac (x86_64)',
      dmgX64Sub: 'Native x64 build · For Intel-based Macs',
      dmgDownloadBtn: 'Download DMG',
      dmgVerifyLabel: 'Verify download integrity:',
      sourceReqTitle: 'Requirements: macOS 15+ and Rust toolchain (Edition 2024)',
      sourceRunTitle: 'Clone and launch the menu-bar app',
      sourceBundleTitle: 'Build a standalone Apus.app bundle',
      permTitle: 'Progressive privacy permissions',
      permBody:
        'Apus only asks for Screen Recording on your first capture; Accessibility and Microphone stay strictly opt-in. Starting with v0.1.3, releases use a persistent signing certificate so macOS preserves permissions across future updates, with one-click reset & live status refresh in Preferences.',
      updateTitle: 'In-app Update Check ↔ Browser loop',
      updateBody:
        'Use "Check for Updates" from the Apus menu bar anytime (with built-in macOS proxy awareness and Ed25519 signature verification) for one-click in-app updates, or upgrade via brew update && brew upgrade --cask hengistchan/apus/apus.',
    },
    shortcuts: {
      eyebrow: 'Keyboard-First',
      title: 'Shortcuts Cheat Sheet',
      subtitle: 'Designed for one-handed speed. Global hotkeys can be rebound live in Preferences.',
      filterAll: 'All',
      filterGlobal: 'Global',
      filterCapture: 'Capture Overlay',
      filterRecording: 'Recording Preview',
      filterPin: 'Smart Pin',
      colContext: 'Context',
      colAction: 'Action',
      colKeys: 'Shortcut / Gesture',
      items: [
        { cat: 'global', ctx: 'Global', action: 'Freeze all displays & start screenshot', keys: ['⌘', '⇧', 'X'], note: 'Customizable' },
        { cat: 'global', ctx: 'Global', action: 'Select region & start / stop recording', keys: ['⌘', '⇧', 'R'], note: 'Customizable' },
        { cat: 'capture', ctx: 'Capture Overlay', action: 'Copy hovered pixel #HEX color', keys: ['C'] },
        { cat: 'capture', ctx: 'Capture Overlay', action: 'In-selection offline OCR', keys: ['O'] },
        { cat: 'capture', ctx: 'Capture Overlay', action: 'Pin selection to screen', keys: ['P'] },
        { cat: 'capture', ctx: 'Capture Overlay', action: 'Start scroll capture after a selection', keys: ['G'] },
        { cat: 'capture', ctx: 'Capture Overlay', action: 'Copy image (or selected OCR text)', keys: ['⌘', 'C'], altKeys: ['Enter'] },
        { cat: 'capture', ctx: 'Capture Overlay', action: 'Save PNG to default / custom folder', keys: ['⌘', 'S'] },
        { cat: 'capture', ctx: 'Capture Overlay', action: 'Undo / Redo annotation', keys: ['⌘', 'Z'], altKeys: ['⌘', '⇧', 'Z'] },
        { cat: 'capture', ctx: 'Capture Overlay', action: 'Exit OCR / cancel capture', keys: ['Esc'] },
        { cat: 'recording', ctx: 'Recording Preview', action: 'Play / Pause preview', keys: ['Space'] },
        { cat: 'recording', ctx: 'Recording Preview', action: 'Save recording / Copy file to clipboard', keys: ['⌘', 'S'], altKeys: ['⌘', 'C'] },
        { cat: 'recording', ctx: 'Recording Preview', action: 'Discard & close preview', keys: ['Esc'] },
        { cat: 'pin', ctx: 'Smart Pin', action: 'Cursor-anchored 120fps zoom', keys: ['Pinch'], altKeys: ['Scroll'] },
        { cat: 'pin', ctx: 'Smart Pin', action: 'Adjust pin opacity', keys: ['⌘', 'Scroll'], altKeys: ['[', ']'] },
        { cat: 'pin', ctx: 'Smart Pin', action: 'Reset 100% scale & opacity', keys: ['0'] },
        { cat: 'pin', ctx: 'Smart Pin', action: 'Run offline OCR directly on pin', keys: ['O'] },
        { cat: 'pin', ctx: 'Smart Pin', action: 'Open quick actions menu', keys: ['Right-Click'] },
      ],
    },
    architecture: {
      eyebrow: 'Architecture & Open Source',
      title: 'Strict layered crate DAG, ready for cross-platform',
      subtitle:
        'Clean unidirectional dependencies keep domain logic 100% pure Rust and testable without a display server. Contributors are warmly invited to build Windows and Linux backends.',
      layer1Name: 'apus-app',
      layer1Role: 'NSH Views & Orchestration',
      layer1Desc: 'Frosted-glass inline toolbar, selection interactions, recording preview modal, and bilingual native preferences built with Native Shell (NSH v0.11.0).',
      layer2Name: 'apus-platform',
      layer2Role: 'Cross-Platform OS Traits & Backends',
      layer2Desc: 'Clean trait boundary in traits.rs; ships with macOS 15+ backend (ScreenCaptureKit, SCRecordingOutput, objc2, Vision) and room for Windows & Linux.',
      layer3Name: 'apus-core',
      layer3Role: 'Pure Rust Domain (Zero OS/UI Deps)',
      layer3Desc: 'Coordinate math, Smart Snap geometry, vector annotations & redaction, ScrollStitcher, GIF delta compression, and OCR/Pin state machines.',
      licenseBadge: 'Dual-licensed under MIT OR Apache-2.0',
      ctaContribute: 'Contributing Guide',
      ctaTraits: 'Inspect Platform Traits',
      ctaRepo: 'View on GitHub',
    },
    footer: {
      tagline: 'Open-source, GPU-accelerated native screenshot & screen recording for macOS 15+.',
      license: 'Dual-licensed under MIT OR Apache-2.0',
      linksRepo: 'GitHub Repository',
      linksReleases: 'Releases',
      linksIssues: 'Issues',
      linksReadmeEn: 'English README',
      linksReadmeZh: '简体中文 README',
    },
    lightbox: {
      closeAria: 'Close image preview',
    },
  },
};

export function detectInitialLang() {
  try {
    const saved = localStorage.getItem('apus-lang');
    if (saved === 'zh-CN' || saved === 'en') return saved;
  } catch (_) {
    // Ignore storage access errors in restricted browsing contexts.
  }
  const navLang = (navigator.language || navigator.userLanguage || 'en').toLowerCase();
  return navLang.startsWith('zh') ? 'zh-CN' : 'en';
}

export function getNested(obj, path) {
  return path.split('.').reduce((acc, part) => (acc && acc[part] !== undefined ? acc[part] : undefined), obj);
}

export function formatTemplate(str, vars = {}) {
  if (typeof str !== 'string') return '';
  return str.replace(/\{(\w+)\}/g, (_, key) => (vars[key] !== undefined ? vars[key] : `{${key}}`));
}
