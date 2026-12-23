# Apus 待解决问题与 NSH 交互核验

> 状态更新：2026-12-23 后续修复已覆盖反向拖拽模糊预览、剪贴板贴图、`apus://pin-clipboard`、录屏预览关闭确认、Open/Reveal 裁剪导出、无 DPI 贴图尺寸、滚动宽文档误拼、Display P3 滚动/录屏色彩空间、Retina 模糊半径上限、超长图 WebP 回退 PNG，以及设置写盘失败通知。下文保留原始审计记录，不再代表当前未修清单。

> 审计日期：2026-12-23  
> 分支：`main`（`a82a925`，相对 `origin/main` 超前 17 个提交）  
> 工作区：12 个未提交文件（模糊预览、滚动拼接、Pin 注册、滚动流错误处理）  
> 范围：功能缺陷、未完成能力、文档偏差，以及按 NSH 官方实践核验的交互与可优化项  
> 依据：代码阅读、`cargo fmt` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo test --workspace`，以及 NSH skill、Design Guides、Coding Guides  
> 未做：启动 GUI 真机点击、浅色/深色截图、VoiceOver

本地自动化检查当时为绿：274 passed，4 ignored。问题主要在真实交互路径、未完成功能和文档承诺，而不是测试失败。GitHub 上当时没有 issue 跟踪这些项。将这 17 个分支连 17 个提交，连带创建一个新的分支，每做完一个就提交。你可以使用 sub agent 来解决这些问题

### 2.1 反向拖拽模糊/马赛克时，实时预览基本是空的

从右下往左上拖模糊或马赛克框时，草稿矩形的 `width` / `height` 为负数。松手后 `finalize_draft_shape()` 会归一化，所以导出结果通常正确；拖拽过程中则不然。

已提交的 `HEAD` 里，`AnnotationShape::bounding_box()` 直接返回带符号矩形。工作区已改为 `normalize_logical_rect()`，脏区可以算出来。但合成路径仍使用带符号矩形：

- CPU：`crates/core/src/annotation/raster.rs` 的 `apply_blur_rect` / `apply_mosaic` 在 `x2 <= x1` 时直接返回
- GPU：`crates/platform/src/macos/filter.rs` 的 `top_left_rect_to_ci_rect` 同样跳过

因此即便工作区补了 bounding box，反向拖拽时预览层仍可能只是一块未模糊的截图。现有测试 `reverse_drag_negative_blur_rect_produces_valid_preview_bounds` 只断言了 bounds，没有断言像素真的被模糊。

建议：预览合成前归一化草稿矩形，并补一条反向拖拽的像素断言。

相关位置：

- `crates/core/src/annotation/model.rs`（`bounding_box`、`hit_test`）
- `crates/app/src/overlay/blur_preview.rs`
- `crates/core/src/annotation/raster.rs`
- `crates/platform/src/macos/filter.rs`
- `crates/app/src/overlay/pointer.rs`（`finalize_draft_shape`）

草稿阶段的 `hit_test` 对 `Mosaic` / `BlurRect` / `Spotlight` 仍使用带符号矩形；已提交形状会在松手时归一化，影响主要在拖拽中。

### 2.2 模糊预览拖拽时闪一下、清晰度跳变

`HEAD` 用 `dynamic` 挂载预览图，NSH 换图时会先清空，拖拽时容易闪出未模糊底图。跨过 640 / 1280 阈值时，预览分辨率也会来回跳。

工作区正在用双缓冲、尾随刷新和拖拽期间单调降采样来修，尚未提交，也未做真机确认。降采样路径会把脏区向下对齐到 `div` 的整数倍，拖拽中预览最多可能比导出少 `div - 1` 个物理像素；松手 `force = true` 时回到全分辨率。

相关位置：`crates/app/src/overlay/mod.rs`、`crates/app/src/overlay/blur_preview.rs`

### 2.3 截图失败时界面完全没反应

`start_capture` 在权限拒绝时会打开偏好设置；其他失败只打日志，不通知用户。

```210:215:crates/app/src/bridge/capture.rs
                Ok(Err(err)) => {
                    tracing::error!(error = %err, "failed to snapshot displays before overlay");
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "capture background task failed");
                }
```

热键按下后如果 ScreenCaptureKit 失败，会表现为“按了没反应”。

### 2.4 未聚焦时 Esc 会直接关掉整次截图

窗口内 Esc 走分层退出：先取消文字编辑，再退出 OCR，再退出当前工具，最后才关遮罩。App 级兜底直接 `close_overlay()`：

```61:68:crates/app/src/overlay/mod.rs
                on_key_with(
                    "escape",
                    KeyOptions {
                        scope: KeyScope::App,
                        when: When::NotEditing,
                        ..KeyOptions::default()
                    },
                    move |_| b.close_overlay(),
                );
```

菜单栏应用容易丢焦点，这时 Esc 会跳过中间步骤。`close_overlay()` 也不会调用 `cancel_ocr()` 或让 blur preview 的 seq 失效。

相关位置：`crates/app/src/overlay/pointer.rs` 的 `handle_escape`，`crates/app/src/bridge/capture.rs` 的 `close_overlay`

### 2.5 多显示器上，关掉一块 overlay 会结束整次截图

每块显示器的 overlay 在 `on_open_change(open == false)` 时都调用 `bridge.close_overlay()`，会清掉全局 `overlay_session`。需要确认这是产品意图，还是应只结束当前显示器。

相关位置：`crates/app/src/overlay/mod.rs`

### 2.6 滚动截图：流挂了会卡住；快速滚动和粘性顶栏仍在修

`HEAD` 的滚动 `SCStream` 创建时 delegate 是 `None`，流异常停止后既不打错误，也不切回轮询。工作区补了 `SCStreamDelegate`，但 `run_scroll_worker` 仍是：只要 `stream` 还在，就只 `recv_timeout`；流死后会空转，不会 fallback 到 `capture_display_region`。

工作区还在改对齐：粘性顶栏只出现一次、向上滚动预览跟到顶部、放宽 `max_dy`。这些测试当时能过，但未提交，也未在真实网页/终端上滚过。

相关位置：

- `crates/platform/src/macos/stream.rs`
- `crates/app/src/scroll/pipeline.rs`
- `crates/core/src/scroll/align.rs`
- `crates/core/src/scroll/mod.rs`

### 2.7 录屏预览里“在播放器中打开”会忽略裁剪

预览窗口会按 In/Out 循环，但 `open_in_player()` / `reveal_in_finder()` 走 `current_preview_file()`。MP4 仍打开完整临时文件。保存/复制会按裁剪导出，外部打开不会。

相关位置：`crates/app/src/recording/preview/export.rs`

### 2.8 设置写盘失败只打日志

`write_atomic` 失败时只 `tracing::warn`。界面看起来改成功了，重启后会丢。

相关位置：`crates/app/src/bridge/settings_store.rs`

### 2.9 保存失败发生在遮罩关闭之后

`Cmd+S` 会立刻关遮罩；写盘失败靠稍后的系统通知。通知链路正常时不是静默失败，但用户已经离开截图上下文。

相关位置：`crates/app/src/overlay/actions.rs`、`crates/app/src/bridge/export.rs`

### 2.10 进行中的异步任务缺少 owner 存活检查（疑似）

模糊预览完成时 `preview_sig.set(Some(tex))` 只核对 seq，没有 `owner.is_live()`。OCR 完成路径同样主要靠 seq。快速关掉遮罩时，可能对已分离的 controller 写状态。需要真机或针对性测试确认。

---

## 3. 未完成能力与文档偏差

| 问题 | 现状 |
| --- | --- |
| 剪贴板贴图 | `pin_from_clipboard()` 只通知“暂不支持”。官网写了 `⌘⇧P` 贴剪贴板图。 |
| `apus://` 深链 | `handle_url_command()` 和测试都有，但没有接到启动流程，`Info.plist` 也没有 URL scheme。`nsh.json` 已声明 `openUrl: true`。 |
| 官网快捷键 | 官网写截图 `⌘⇧A`、滚动 `⌘⇧S`、贴图 `⌘⇧P`。应用默认是 `⌘⇧X` / `⌘⇧R`，滚动是选区后按 `G`。 |
| 旧文档仍写 GPUI | `docs/`、`CONTRIBUTING.md`、`docs/toolbar-and-ux-roadmap.md` 还在说 GPUI；应用已经是 NSH。 |
| README 与官网不一致 | README 快捷键表更接近实际行为；`website/src/docsData.ts` 超前或过时。 |

相关位置：

- `crates/app/src/bridge/pin.rs`
- `crates/app/src/bridge/mod.rs`
- `scripts/bundle-macos.sh`
- `website/src/docsData.ts`
- `website/src/i18n.ts`
- `docs/js/i18n.js`
- `docs/index.html`
- `CONTRIBUTING.md`

---

## 4. NSH 交互核验

核验对照：

- NSH skill：组件只跑一次、语义控件、键盘与无障碍必须项
- Design Guides：交互状态、命令面、Overlay、Motion、Liquid Glass、macOS 设置窗口、Accessibility checklist
- Coding Guides：事件与焦点、异步反馈、常见失败模式

偏好设置和录屏预览大体走了 `nsh-base`（`button`、`switch`、`tabs`）。截图遮罩和 Smart Pin 大量使用手写 `view().on_press`。后者能点，但键盘、焦点和读屏会掉队。`AGENTS.md` 允许截图核心体验使用 `nsh-core` 元素；NSH 官方实践仍要求命令具备角色、名称和键盘路径。

### 4.1 已经对齐的部分

- 截图遮罩有完整单键工具：`R/E/L/A/D/H/M/N/T/S`，以及 `Esc` 分层退出、`⌘Z`、方向键微调标注
- 工具栏 tooltip 带了快捷键，例如 `Rectangle (R)`、`Undo (⌘Z)`
- 文字标注使用真正的 `input()`，IME、Enter 提交、Shift+Enter 换行有测试
- 偏好设置的开关、分段按钮、快捷键录制器有 `accessibility_label` 和部分 `focus_visible`
- Pin 的复制、保存、OCR、透明度、关闭有快捷键；右键也能打开工具条
- 主题已区分浅色/深色，并处理 Reduce Transparency
- 截图失败以外的保存/复制失败会走通知

### 4.2 截图工具栏对键盘和读屏基本不可达

`icon_button`、色板、尺寸点都是 `view().on_press`，没有 `button()`，也没有 `accessibility_label`：

```91:117:crates/app/src/overlay/toolbar/components.rs
    let mut btn = view()
        .test_id(test_id)
        ...
        .tooltip(tooltip_pill(tooltip, theme))
        .child(image(icon_src).w(px(icon_size)).h(px(icon_size)));
    ...
            .on_press(move |_: &PressEvent| on_press());
```

现状：

- 工具本身还能靠字母键切换
- 颜色、线宽、填充、马赛克/模糊、OCR 子栏、滚动、贴图、保存没有对应键盘路径
- VoiceOver 多半读不到这些按钮
- 没有 `focus-visible` 焦点环
- 色板连 tooltip 都没有，选中只靠一圈描边

Pin 工具栏、滚动 HUD 暂停按钮同样是 `view().on_press`。

相关位置：

- `crates/app/src/overlay/toolbar/components.rs`
- `crates/app/src/overlay/toolbar/subbars.rs`
- `crates/app/src/pin/toolbar.rs`
- `crates/app/src/scroll/mod.rs`

### 4.3 选区本身几乎不能用键盘完成

选好区域后，方向键只移动已选中的标注，不能移动或缩放选区。框选、拖边、改大小都依赖鼠标。截图工具可以保留指针优先，但至少应能微调选区。

相关位置：`crates/app/src/overlay/mod.rs`（方向键绑定到 `nudge_selected_annotation`）

### 4.4 Pin 的主操作藏在悬停里

未悬停时，Pin 上看不到工具条。要先悬停出现 `⋯`，或右键钉住菜单。复制/保存/OCR 有快捷键，但点击穿透、关闭按钮、更多操作对纯键盘用户不直观。NSH 规定：悬停出现的操作必须还能从菜单、工具栏或快捷键到达。点击穿透目前只能从这条悬停工具条打开。

Pin 双击会直接关闭，拖动或缩放时容易误触。

相关位置：`crates/app/src/pin/mod.rs`、`crates/app/src/pin/toolbar.rs`、`crates/app/src/pin/state.rs`

### 4.5 偏好设置的左右方向键会抢焦点

窗口级绑定了 Left/Right 切页：

```143:155:crates/app/src/settings/mod.rs
        on_key("left", move |_| {
            if s.recording_target.get_untracked().is_none() {
                s.select_prev_tab();
            }
        });
```

`tabs()` 自己也会处理方向键。焦点在开关、分段按钮或快捷键按钮上时，左右键可能直接切走整页。

切页后，共用的 `Scroll` 也不会回到顶部。NSH 设置页规范要求换页时滚回顶部。

相关位置：`crates/app/src/settings/mod.rs`

### 4.6 录屏预览 Esc / Discard 会直接丢掉成片

`Esc` 和 Discard 都调用 `discard_and_close()`，没有确认。这段录像删了就回不来。NSH 对不可逆操作要求 `AlertDialog`，并写明对象和后果。

相关位置：`crates/app/src/recording/preview/mod.rs`、`crates/app/src/recording/preview/export.rs`

### 4.7 选区完成后右键没有上下文菜单

右键只在还没框选时取消截图。选区锁定后，复制、保存、贴图、OCR 都挤在底部工具栏。NSH 建议对象上的命令同时提供 `ContextMenu`，并且不能只靠右键。

相关位置：`crates/app/src/overlay/pointer.rs` 的 `on_right_click`

### 4.8 文字编辑器不跟随浅色主题

输入框背景写死了深色 `0x18181BCC`，描边写死了系统蓝。浅色截图上会突然冒出一块深色输入框。

相关位置：`crates/app/src/overlay/text_edit.rs`

### 4.9 控件层不统一

`crates/app/src/ui.rs` 目前只有 tooltip 和 toast。截图工具栏、Pin 工具栏、滚动 HUD 各自手写 hover/press。偏好设置已经有一套 `settings/ui.rs`。按 NSH，功能页应复用同一套 `Button` / `IconButton`。

### 4.10 指针和状态反馈

- 工具栏按钮使用 `Cursor::Pointer`。NSH 桌面规范里，按钮、开关、菜单项应保持默认箭头，手型只留给链接。
- 偏好设置顶部 tab 的 hover 背景和选中背景都是 `accent`，悬停看起来像已经选中。
- `styled_switch` 的 thumb 位置是创建时写死的 `ml`，没有用 `checked:` 状态样式。页会重建，所以现在多半能工作，但不符合 NSH 对 switch 部件的写法，也没有过渡。

相关位置：

- `crates/app/src/overlay/toolbar/components.rs`
- `crates/app/src/settings/mod.rs`（`nav_tab_item`）
- `crates/app/src/settings/ui.rs`（`styled_switch`）

### 4.11 动效几乎是瞬间切换

仓库没有 `DESIGN.md`，也没有 motion inventory。工具栏出现、Pin 菜单展开、录屏播放/暂停图标切换、预览窗口打开，都是瞬间替换。`theme.rs` 写了 120–150ms 的浮层入场，界面代码几乎没用 NSH 的 transition / motion。Reduce Motion 开关已经接好，缺的是真正的状态过渡。

高频操作（框选、滚动、十字线）保持 0ms 是对的；该动的是工具栏入场、菜单开合、播放/暂停图标。

### 4.12 设置窗口还不是 macOS 设置形态

现在是隐藏标题栏 + 顶部图标 tab。NSH 的 macOS 设置规范是侧栏 + 分组表单。这不是功能 bug，但和系统设置以及 NSH Settings 范例差一截。标题栏 `controls_offset` 是 `(14, 12)`，还没按交通灯与顶栏高度光学对齐核过。

`preferences_content` 在组件体里调用 `window_ref.focus()`。Coding Guides 要求不要在渲染期间无条件抢焦点。

相关位置：`crates/app/src/settings/mod.rs`

### 4.13 菜单栏应用的命令发现

托盘菜单有截图、录屏、偏好设置、更新、退出，这对 Accessory 应用是主入口。标准 Application Menu（Settings…、Help、快捷键一览）没有设。用户激活 Apus 后，系统菜单栏帮不上忙。

相关位置：`crates/app/src/bridge/tray.rs`

### 4.14 材质

工具栏使用 `HudWindow` + `WithinWindow` 模糊。在 macOS 15 上，这只糊窗口内内容；浮在冻结截图上通常够用。若以后做真正的桌面透视玻璃，需要按系统版本走 behind-window backdrop。

相关位置：`crates/app/src/overlay/toolbar/components.rs`

---

## 5. 工程与体验风险

- 托盘第一次点击仍有 NSH 0.10.0 的偏移 workaround（`crates/app/src/bridge/tray.rs`）
- 应用内更新安装要求真正的 `.app` bundle；`cargo run` 会失败
- ad-hoc 签名构建在更新后可能丢失 TCC 授权
- Linux CI 只测 `apus-core` 和 `apus-platform`，不编译 `apus-app`
- ScreenCaptureKit 冒烟测试在无权限环境会提前返回，CI 可能假绿
- 开放 PR `#21` 与当前滚动/内存路径重叠，且 CI 失败

---

## 6. 建议处理顺序

1. 把反向拖拽模糊/马赛克预览修完整：合成前归一化矩形，并加像素测试。
2. 收口并提交这 12 个未提交文件；滚动流失败后应 fallback，避免卡住。
3. 截图失败要给用户通知；App 级 Esc 改成分层退出。
4. 把截图 / Pin / 滚动的图标按钮改成带名字的 `button()`，补上焦点环；给色板、线宽、填充加上键盘。
5. 选区支持方向键移动/缩放。
6. 偏好设置的左右键只在 tab 获得焦点时切页；换页滚回顶部。
7. 录屏 Discard 加确认；“打开播放器”跟随裁剪。
8. Pin 增加点击穿透快捷键，并避免双击误关。
9. 文字编辑器改用主题色。
10. 要么做完剪贴板贴图和 `apus://`，要么改官网，避免继续承诺不存在的快捷键。
11. 补工具栏入场和菜单开合的短过渡。
12. 推送这 17 个提交，让 macOS CI 真正跑起来。

---

## 7. 核验边界

- 本文记录的是 2026-12-23 的代码与文档状态，工作区未提交改动可能继续变化。
- 自动化测试通过，不等于真机交互通过。
- 模糊闪烁、多屏、滚动长页、录屏暂停、VoiceOver、浅色/深色外观，仍需本地走查。
- 标为“疑似”的项只有代码路径不对称，没有复现记录。
