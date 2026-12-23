# Apus 待解决问题与 NSH 交互核验

> 更新日期：2026-12-23  
> 分支：`main`（相对 `origin/main` 尚未推送）  
> 范围：对照 2026-12-23 初版审计，记录已收口项与仍需真机确认的边界

本地自动化以 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 为准。自动化通过不等于真机交互通过。

---

## 1. 已收口

- 反向拖拽模糊/马赛克预览与导出
- 剪贴板贴图、`apus://pin-clipboard`、点击穿透快捷键 `C`
- 录屏预览关闭/Discard 确认，Open/Reveal 跟随裁剪
- 无 DPI 贴图按 1×，有 `pHYs`/TIFF 点尺寸时按图像自身 scale
- 宽文档滚动误拼，滚动 seed 与 `SCStream` 首帧分开计时
- Display P3 截图、滚动、录屏、保存路径对齐
- Retina 模糊半径上限随 backing scale 放大
- 超长图 WebP 超限时回退 PNG
- 设置写盘失败通知
- 工具栏主按钮、色板、尺寸点、Pin 工具栏、滚动 HUD 改为带名称的 `button()`
- 偏好设置切页后滚回顶部；左右方向键在未编辑、未录制快捷键时仍可切页
- PR 21 的无损内存优化已合并：滚动帧 `Arc` 共享、Lanczos 流式降采样、采集后立即释放 `CGImage`、动态录制 queue depth

---

## 2. 仍需真机确认

- 多屏混合 DPI 截图、滚动长页、录屏暂停/恢复
- VoiceOver 朗读工具栏、色板、Pin 与偏好设置
- 浅色/深色外观与 Reduce Motion
- 托盘首次点击：代码仍保留 NSH 启动后延迟挂菜单的保守路径，需在当前 NSH 0.11 上确认是否还能复现偏移

---

## 3. 已知边界

- GIF Standard 仍按 1080p/1920 宽导出；需要原宽时选 Orig
- 录屏预览解码最长边约 960px，导出仍读原片
- 超长贴图显示超过 8192px 会降采样，Save/Copy 仍是全图
- 应用内更新需要真正的 `.app` bundle
- Linux CI 只测 `apus-core` 与 `apus-platform`
- 开放 PR `#22` 是独立的 Windows 脚手架，不在本次收口范围
