# Apus 架构与代码健康度审计

> 更新日期：2026-12-26  
> 基线：`refactor/scroll-stitcher-v2-and-pin-display`（PR `#34`，基于 `v0.2.0` / `5be78c8`）  
> 规模：全仓 Rust 代码约 **65,566 行**；依赖 DAG 干净（`apus-core` 仅依赖 `thiserror`）  
> 目的：识别真正存在**巨石风险、代码重复、启发式耦合**的区域，指导后续小步收敛，同时明确“**哪些不要动**”，避免盲目抽象和无效增码。

---

## 1. 总体判断

- **架构边界健康**：`apus-app -> apus-platform -> apus-core` 单向 DAG 保持完好，`#[allow(...)]` 极少（全仓仅 11 处，主要集中在 `av_compat.rs` 兼容性封装）。
- **主要风险不在边界，而在两处**：
  1. 少数文件**生产代码已突破 1,000–1,500 行**，职责混杂（如录屏 HUD、MP4 写入、预览导出、Vision IPC 客户端）。
  2. 存在若干**零收益复制粘贴**（尤其是 3 份相同的 Lanczos-3 实现与 5 份 `spawn_in_window`）。
- **已验证但需长期监控的启发式簇**：`gif_quant.rs` + `recorder/gif.rs`（除长截图外最典型的多常量耦合区）。

---

## 2. 文件体量分布（生产代码 vs 内联测试）

> 注：把内联 `#[cfg(test)]` 单拆统计，避免误把“测试多”当成“架构臃肿”。

### A. 真正的生产代码大文件（优先关注拆分边界）

| 生产 LOC | 测试 LOC | 总 LOC | 文件 | 职责现状 / 建议拆分方向 |
|---:|---:|---:|---|---|
| 1,499 | 465 | 1,964 | `crates/app/src/recording/mod.rs` | 混合倒计时/计时状态机、麦克风采样、采集启动上下文、引导框窗口与悬浮 HUD；建议拆为 `hud.rs`、`guide.rs`、`session.rs` |
| 1,466 | 346 | 1,812 | `crates/platform/src/macos/recorder/writer.rs` | 混合 `PauseTracker`、CMTime 工具、PCM RMS 电平计算、码率策略与 `AVAssetWriter` 回调；建议拆出 `pause.rs`、`audio_meter.rs` |
| 1,275 | *(独立 `tests.rs`)* | 1,275 | `crates/core/src/scroll/mod.rs` | **含两份重复的流式 Lanczos-3 实现**（约 200+ 行）；提取共享 helper 后可立刻瘦身至 ~1,000 行以内 |
| 1,234 | 176 | 1,410 | `crates/core/src/annotation/raster.rs` | 标注光栅化引擎（算子密集但内聚，可按需拆出 blur/mosaic 核） |
| 1,176 | 176 | 1,352 | `crates/app/src/recording/preview/mod.rs` | 预览弹窗状态与 UI；后续可把状态 controller 独立为 `state.rs`（对齐 `pin/` 与 `scroll/` 模式） |
| 1,064 | 177 | 1,241 | `crates/core/src/gif_quant.rs` | 2-Pass GIF 量化（Wu + Oklab + Bayer）；算法内聚，重点在于**补参数矩阵测试**而非强拆 |
| 1,048 | 310 | 1,358 | `crates/app/src/recording/preview/export.rs` | 导出流程编排（MP4 裁剪 / GIF / 保存路径）；注意与 `bridge/export.rs` 对齐公共路径逻辑 |
| 1,013 | 519 | 1,532 | `crates/platform/src/macos/ocr.rs` | 混合子进程客户端生命周期、POSIX fd/poll deadline I/O 与 Vision 调用；建议拆出 `ocr_subprocess.rs` |
| 974 | 74 | 1,048 | `crates/app/src/settings/general.rs` | 设置页表单渲染；表单项多但逻辑浅，暂不急拆 |
| 958 | 67 | 1,025 | `crates/app/src/pin/state.rs` | Smart Pin controller；可顺手把保存格式/URL 校验等公共 helper 上移复用 |
| 940 | 0 | 940 | `crates/app/src/settings/state.rs` | 设置状态管理；注意补充单元测试覆盖复杂状态联动 |
| 938 | 241 | 1,179 | `crates/app/src/overlay/blur_preview.rs` | 模糊/马赛克实时预览层；内聚度尚可，后续留意与 `settled_preview` 双缓冲复用 |
| 900 | 581 | 1,481 | `crates/app/src/scroll/mod.rs` | 可将内联测试迁至独立 `tests.rs` |

### B. 测试偏重的文件（只迁测试即可大幅降低阅读噪音）

| 生产 LOC | 测试 LOC | 总 LOC | 文件 | 建议 |
|---:|---:|---:|---|---|
| 473 | **1,209** | 1,682 | `crates/app/src/overlay/mod.rs` | 生产代码其实很精简，仅将测试迁到 `overlay/tests.rs` 即可 |
| 563 | 558 | 1,121 | `crates/app/src/bridge/mod.rs` | 按需将测试迁到 `bridge/tests.rs` |
| 646 | 541 | 1,187 | `crates/app/src/pin/mod.rs` | 按需将测试迁到 `pin/tests.rs` |
| 633 | 420 | 1,053 | `crates/platform/src/ocr_worker.rs` | 编解码与测试都很健康，保持现状 |

---

## 3. 可立即提取的真实重复（零新增复杂度，纯减法）

1. **三份流式 Lanczos-3 缩放实现（最高 ROI）**
   - 位置：
     - `crates/core/src/image.rs:614`
     - `crates/core/src/scroll/mod.rs:398`（`preview_with_filter_window`）
     - `crates/core/src/scroll/mod.rs:594`（`preview_with_filter`）
   - 方案：在 `crates/core/src/image.rs` 提取一个接受行读取闭包 `Fn(u32, &mut [u8])`（或 `row_at`）的共享可分离 Lanczos-3 函数，`scroll/mod.rs` 两处直接复用。预计净删 **~180–220 行**重复代码，且修一处全处生效。

2. **五份完全一致的 `spawn_in_window`**
   - 位置：
     - `crates/app/src/settings/state.rs:145`
     - `crates/app/src/pin/state.rs:143`
     - `crates/app/src/scroll/state.rs:61`
     - `crates/app/src/recording/preview/mod.rs:278`
     - `crates/app/src/overlay/state.rs:239`
   - 方案：在 `crates/app/src/ui.rs` 提供 `pub(crate) fn spawn_if_live(owner: Owner, future: impl Future<Output = ()> + 'static)`（以及可选 `set_timeout_if_live`），消除 5 处样板代码。

3. **保存格式 / URL 校验重复**
   - `openable_barcode_url`：出现在 `crates/app/src/pin/state.rs:27` 与 `crates/app/src/overlay/barcode_pill.rs`
   - `resolve_save_format_for_path` vs `format_for_save_path`：出现在 `crates/app/src/pin/state.rs:40` 与 `crates/app/src/overlay/actions.rs:79`
   - 方案：各收敛到一个共享函数（如 `crates/app/src/bridge/export.rs` 或 `apus_core::settings`），确保 Pin 和 Overlay 行为永不漂移。

4. **双缓冲预览层模式 + 现有 debug warning**
   - `settled_preview` 模式同时出现在 `crates/app/src/scroll/mod.rs:251` 与 `crates/app/src/overlay/mod.rs:375`；
   - 其中 `crates/app/src/overlay/mod.rs:379` 每次打开截图都会打印 NSH debug warning：*`a signal was written in an effect`*。后续可顺手把 `settled_preview` 的清空逻辑移到事件回调或 `computed`，并视情况抽成小型双缓冲组件 helper（仅在两处及以上复用）。

---

## 4. 互相制约的启发式阈值簇

| 风险 | 位置 | 耦合常量 / 说明 | 治理策略 |
|---|---|---|---|
| **高** | `crates/core/src/gif_quant.rs` + `crates/platform/src/macos/recorder/gif.rs` | `MAX_LOCKED_UI_COLORS (48)`、`LOCK_DEDUP_OKLAB_SQ (0.00015)`、`EXACT_UI_OKLAB_SQ (0.00048)`、`GIF_PALETTE_DRIFT_OKLAB_THRESHOLD (0.009)`、`GIF_DELTA_THRESHOLD (2)` | 下一个最值得做“单基础感知容差 `ΔE_ok` 推导 + 场景测试矩阵”的模块 |
| **中** | `crates/core/src/scroll/align.rs` + `overlay.rs` | PR `#34` 已理顺架构并接上 `ScrollDiagnostics`；仍有约 20 个数值常量 | **不要盲目调参**，仅基于真实 `scroll_worker_summary` 日志里出现的 `ScrollRejectReason` 迭代 |
| **中** | `crates/platform/src/macos/windows.rs` | `MAX_SNAP_WINDOW_LAYER (25)`、`SYSTEM_CHROME_LAYER_THRESHOLD (20)`、`MAX_MENU_BAR_STRIP_HEIGHT (44.0)`、`MIN_VISIBLE_WINDOW_ALPHA (0.01)`、`MIN_SNAP_WINDOW_EXTENT (16.0)` | 遇到新 macOS 版本的窗口误吸/漏吸时，先补被过滤窗口的 debug 特征日志 |
| **低** | `crates/app/src/pin/toolbar.rs` | 工具栏宽度断点与 toast 偏移（15 个布局常量） | 已有 headless layout 测试兜底；改文案或图标尺寸时同步检查 |
| **低** | `crates/app/src/recording/effects.rs` | 按键胶囊宽/时长常量与内联 `chars * 9.0 + 4.0` 宽度估算 | 按需改为实测/保守余量，暂不急动 |
| **低** | `crates/core/src/pin.rs` | 缩放上下界、边贴合容差、卡死检测次数 | 彼此基本独立，保持现状 |

---

## 5. 反膨胀准则（明确“不要做什么”）

1. **不要动健康的“假多常量”文件**：`crates/platform/src/ocr_worker.rs`（17 个）与 `crates/platform/src/macos/ocr.rs`（17 个）大多是协议 magic、POSIX flag、OOM 安全上限；`crates/app/src/icons.rs`（45 个）是纯 SVG 路径。这些不构成启发式耦合。
2. **不要引入多余的抽象层 / DI 框架**：现有 `AppBridge` + 三 crate DAG 非常清晰，不需要为“看起来更架构化”而加无用的 trait 或泛化容器。
3. **坚持“三次法则”再抽 helper**：只有 `>= 2–3` 个真实调用点才抽公共函数，并且在**同一个 PR 里删除旧副本**。
4. **不要为了凑行数指标强拆文件**：只在**职责真正独立**的边界拆（例如 `PauseTracker`、`audio_meter`、`ocr_subprocess`），保持单文件既内聚又不臃肿。
5. **保持 PR 聚焦**：一次 PR 只做一件事（纯减法去重、单个文件拆分、或单个算法治理），不要把重构、UI 调整、跨模块 bugfix 混在一个 PR 里。

---

## 6. 推荐迭代顺序（低风险、纯渐进）

- **P0（纯减法、零行为变更）**
  - [x] 合并 3 份 Lanczos-3 实现到 `apus_core::image`（`b7dbb62`，净删 176 行）
  - [x] 提取 `spawn_if_live` 替换全部 5 处 `spawn_in_window`（`b99aea3` + `recording/preview/mod.rs` 收尾）
  - [x] 统一 `openable_barcode_url`、`save_dialog_filter` 与 `resolve_save_format_for_path` 至 `crates/app/src/ui.rs`（`b99aea3`）
  - [x] 消除 `crates/app/src/overlay/mod.rs:379` 的 effect 写 signal debug warning（`b99aea3`）
- **P1（缓解最大生产文件压力）**
  - [x] 拆分 `crates/platform/src/macos/recorder/writer.rs` -> `pause.rs` / `audio_meter.rs` / `writer.rs`（`e53406b`）
  - [x] 拆分 `crates/app/src/recording/mod.rs` -> `session.rs` / `guide.rs` / `hud.rs` / `tests.rs` / `mod.rs`（`0104ae0`）
  - [x] 拆分 `crates/platform/src/macos/ocr.rs` -> `ocr_subprocess.rs` / `ocr.rs`（`e53406b`）
  - [x] 将 `crates/app/src/overlay/mod.rs` 内联测试迁至 `crates/app/src/overlay/tests.rs`（`b99aea3`）
- **P2（算法债务与观测性）**
  - [x] 为 `gif_quant.rs` + `recorder/gif.rs` 收敛基础 `ΔE_ok` 阈值常量并建立前后逐位一致的质量对拍矩阵（`c1e477f`）
  - [ ] 基于真实使用收集到的 `scroll_worker_summary` 日志持续校准长截图边界
  - [x] 为 `crates/app/src/settings/state.rs` 补基础单测（`b99aea3`，新增 4 组测试）
- **工程宪法**
  - [x] 在 `AGENTS.md` 新增 Section 6（模块体量、三次法则复用、启发式质量矩阵与单目标 PR 规范，`af084b8`）
- **P3（按需）**
  - [ ] 抽出双缓冲预览 helper（复用 `scroll` 与 `overlay/blur_preview`）
  - [ ] 为 `macos/windows.rs` 补充 Smart Snap 过滤窗口的按需 debug 日志
  - [ ] 视需求将 `bridge/mod.rs`、`pin/mod.rs`、`scroll/mod.rs` 的大块测试迁至 `tests.rs`
