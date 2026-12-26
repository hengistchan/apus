//! Compile-time checked multi-language UI string catalog (`English` and
//! `简体中文`), resolved from [`LanguagePreference`] and the host OS locale.

use std::sync::OnceLock;

use apus_core::settings::{
    CaptureColorProfile, LanguagePreference, ResolvedLanguage, SaveLocation, ThemePreference,
    ToolbarToolId,
};

static SYSTEM_LOCALE: OnceLock<Option<String>> = OnceLock::new();

/// Resolves a [`LanguagePreference`] using the host machine's native preferred
/// language (`NSLocale::preferredLanguages` on macOS, falling back to `LC_ALL` / `LANG`).
#[must_use]
pub fn resolve_language(pref: LanguagePreference) -> ResolvedLanguage {
    let locale = SYSTEM_LOCALE.get_or_init(apus_platform::system_locale);
    pref.resolve_with_locale(locale.as_deref())
}

/// Complete set of user-facing strings for a single [`ResolvedLanguage`].
#[derive(Debug, Clone, Copy)]
pub struct Strings {
    // Preferences window
    pub prefs_window_title: &'static str,
    pub prefs_subtitle: &'static str,
    pub nav_general: &'static str,
    pub nav_toolbar: &'static str,
    pub nav_permissions: &'static str,
    pub nav_shortcuts: &'static str,
    pub nav_general_desc: &'static str,
    pub nav_toolbar_desc: &'static str,
    pub nav_permissions_desc: &'static str,
    pub nav_shortcuts_desc: &'static str,
    pub btn_reset_default: &'static str,
    pub capture_shortcut: &'static str,
    pub capture_shortcut_desc: &'static str,
    pub save_location: &'static str,
    pub save_location_desc: &'static str,
    pub appearance: &'static str,
    pub appearance_desc: &'static str,
    pub language: &'static str,
    pub language_desc: &'static str,
    pub version_label: &'static str,
    pub colon: &'static str,
    pub btn_choose_dir: &'static str,
    pub status_up_to_date: &'static str,
    pub lang_system: &'static str,
    pub lang_en: &'static str,
    pub lang_zh_cn: &'static str,
    pub theme_dark: &'static str,
    pub theme_light: &'static str,
    pub theme_system: &'static str,
    pub save_desktop: &'static str,
    pub save_pictures: &'static str,
    pub save_downloads: &'static str,
    pub screen_recording: &'static str,
    pub screen_recording_desc: &'static str,
    pub ui_element_snap: &'static str,
    pub ui_element_snap_desc: &'static str,
    pub badge_granted: &'static str,
    pub badge_required: &'static str,
    pub badge_opt_in: &'static str,
    pub btn_refresh: &'static str,
    pub btn_grant: &'static str,
    pub ax_needed_hint: &'static str,
    pub btn_grant_ax: &'static str,
    pub shortcuts_capture_group: &'static str,
    pub shortcuts_pin_group: &'static str,
    pub sc_ocr: &'static str,
    pub sc_pin: &'static str,
    pub sc_color: &'static str,
    pub sc_copy: &'static str,
    pub sc_save: &'static str,
    pub sc_tools: &'static str,
    pub sc_undo: &'static str,
    pub sc_exit: &'static str,
    pub sc_pin_zoom: &'static str,
    pub scroll_too_fast: &'static str,
    pub sc_pin_opacity: &'static str,
    pub sc_pin_reset: &'static str,
    pub sc_pin_menu: &'static str,
    pub note_ax_needed: &'static str,
    pub note_ui_snap_on: &'static str,
    pub note_ui_snap_off: &'static str,
    pub note_ax_prompted: &'static str,

    // Inline overlay toolbar & toasts
    pub tb_ocr: &'static str,
    pub tb_pin: &'static str,
    pub tb_save: &'static str,
    pub tb_copy: &'static str,
    pub tb_copy_text: &'static str,
    pub tb_mosaic_pixel: &'static str,
    pub tb_mosaic_blur: &'static str,
    pub tb_mosaic_area: &'static str,
    pub tb_mosaic_brush: &'static str,
    pub tip_arrow: &'static str,
    pub tip_rect: &'static str,
    pub tip_ellipse: &'static str,
    pub tip_line: &'static str,
    pub tip_pen: &'static str,
    pub tip_highlighter: &'static str,
    pub tip_mosaic: &'static str,
    pub tip_spotlight: &'static str,
    pub tip_numbered: &'static str,
    pub tip_text: &'static str,
    pub text_placeholder: &'static str,
    pub tip_undo: &'static str,
    pub tip_redo: &'static str,
    pub tip_ocr: &'static str,
    pub tip_scroll: &'static str,
    pub tip_pin: &'static str,
    pub tip_save: &'static str,
    pub tip_copy: &'static str,
    pub tip_size_small: &'static str,
    pub tip_size_medium: &'static str,
    pub tip_size_large: &'static str,
    pub tip_fill_none: &'static str,
    pub tip_fill_translucent: &'static str,
    pub tip_fill_solid: &'static str,
    pub tip_dim_light: &'static str,
    pub tip_dim_medium: &'static str,
    pub tip_dim_dark: &'static str,
    pub toast_recognizing: &'static str,
    pub toast_no_text: &'static str,
    pub toast_ocr_failed: &'static str,

    // Smart Pin toasts
    pub pin_ocr_loading: &'static str,
    pub pin_no_text: &'static str,
    pub pin_copied_image: &'static str,
    pub pin_reset_transform: &'static str,
    pub tray_fix_pins: &'static str,
    pub tray_pin_clipboard: &'static str,
    pub toast_pins_recovered: &'static str,

    // Screen Recording
    pub record_shortcut: &'static str,
    pub record_shortcut_desc: &'static str,
    pub rec_start: &'static str,
    pub rec_stop: &'static str,
    pub rec_cancel: &'static str,
    pub rec_sys_audio: &'static str,
    pub rec_mic: &'static str,
    pub rec_mic_denied: &'static str,
    pub rec_saving: &'static str,
    pub rec_preview_title: &'static str,
    pub rec_preview_loading: &'static str,
    pub rec_preview_ready: &'static str,
    pub rec_play: &'static str,
    pub rec_pause: &'static str,
    pub rec_open_player: &'static str,
    pub rec_discard: &'static str,
    pub rec_discard_confirm_title: &'static str,
    pub rec_discard_confirm_body: &'static str,
    pub rec_discard_confirm_cancel: &'static str,
    pub rec_copy_file: &'static str,
    pub rec_save_local: &'static str,
    pub rec_click_highlight: &'static str,
    pub rec_keystrokes: &'static str,
    pub rec_keystrokes_denied: &'static str,
    pub rec_trimming: &'static str,
    pub rec_trim_reset: &'static str,

    // Launch at Login & Updates
    pub launch_at_login: &'static str,
    pub launch_at_login_desc: &'static str,
    pub updates_label: &'static str,
    pub btn_check_updates: &'static str,
    pub updates_checking: &'static str,
    pub updates_up_to_date: &'static str,
    pub btn_copy_brew: &'static str,
    pub btn_open_release: &'static str,
    pub updates_brew_copied: &'static str,
    pub btn_update_now: &'static str,
    pub btn_cancel_update: &'static str,
    pub updates_downloading: &'static str,
    pub updates_verifying: &'static str,
    pub updates_installing: &'static str,
    pub updates_failed_hint: &'static str,
    pub perm_stale_hint: &'static str,
    pub btn_reset_permissions: &'static str,
    pub btn_restart_app: &'static str,
    pub perm_reset_done: &'static str,
    pub perm_reset_failed: &'static str,
    pub restart_unavailable: &'static str,
    pub diagnostics_label: &'static str,
    pub diagnostics_desc: &'static str,
    pub btn_export_logs: &'static str,
    pub logs_exported: &'static str,
    pub hotkey_press_prompt: &'static str,
    pub hotkey_click_to_record: &'static str,
    pub hotkey_need_modifier: &'static str,
    pub hotkey_unsupported_key: &'static str,
    pub hotkey_reset: &'static str,
    pub key_right_click: &'static str,
    pub tip_move_up: &'static str,
    pub tip_move_down: &'static str,
    pub rec_error_prefix: &'static str,
    pub scroll_export_failed: &'static str,
    pub preview_reveal: &'static str,
    pub preview_quality: &'static str,
    pub preview_quality_orig: &'static str,
    pub preview_save_as: &'static str,
    pub prefs_copied_dir: &'static str,
    pub color_profile_label: &'static str,
    pub color_profile_desc: &'static str,
    pub color_profile_srgb: &'static str,
    pub color_profile_p3: &'static str,
    pub save_format_label: &'static str,
    pub save_format_desc: &'static str,
    pub image_quality_label: &'static str,
    pub image_quality_lossless: &'static str,
    pub filename_template_label: &'static str,
    pub filename_template_desc: &'static str,
    pub filename_preview_label: &'static str,
    pub filename_preset_datetime: &'static str,
    pub filename_preset_compact: &'static str,
    pub filename_preset_unix: &'static str,
    pub save_notifications_label: &'static str,
    pub save_notifications_desc: &'static str,
    pub capture_delay_label: &'static str,
    pub capture_delay_desc: &'static str,
    pub rec_countdown_label: &'static str,
    pub rec_countdown_desc: &'static str,
    pub rec_countdown_off: &'static str,
    pub rec_countdown_3s: &'static str,
    pub rec_defaults_label: &'static str,
    pub rec_defaults_desc: &'static str,
    pub pin_click_through_tip: &'static str,
    pub pin_click_through_on: &'static str,
    pub pin_click_through_off: &'static str,
    pub pin_click_through_unlock: &'static str,
    pub pin_qr_copy: &'static str,
    pub pin_qr_open: &'static str,
    pub pin_qr_copied: &'static str,
    pub pin_qr_open_failed: &'static str,
    pub barcode_dismiss_tip: &'static str,

    // Notifications
    pub notify_title: &'static str,
    pub notify_pin_clipboard_image_unsupported: &'static str,
    pub notify_pin_clipboard_text_unsupported: &'static str,
    pub notify_clipboard_empty: &'static str,
    pub notify_recent_missing: &'static str,
    pub notify_capture_failed: &'static str,
    pub notify_settings_persist_failed: &'static str,
    pub notify_webp_saved_as_png: &'static str,

    // Tray menu
    pub tray_capture_area: &'static str,
    pub tray_record_screen: &'static str,
    pub tray_recent_captures: &'static str,
    pub tray_preferences: &'static str,
    pub tray_check_updates: &'static str,
    pub tray_quit: &'static str,

    // Scroll capture HUD
    pub scroll_done: &'static str,
    pub scroll_pause_tip: &'static str,
    pub scroll_resume_tip: &'static str,
    pub scroll_status_scrolling: &'static str,
    pub scroll_status_paused: &'static str,
    pub scroll_status_ready: &'static str,
    pub scroll_waiting_hint: &'static str,

    // Overlay toolbar OCR & close
    pub ocr_select_all_short: &'static str,
    pub ocr_deselect_short: &'static str,
    pub ocr_select_all_tip: &'static str,
    pub ocr_deselect_all_tip: &'static str,
    pub close_overlay_tip: &'static str,
    pub exit_ocr_tip: &'static str,
}

const EN: Strings = Strings {
    prefs_window_title: "Apus Preferences",
    prefs_subtitle: "Fast desktop screenshot & OCR",
    nav_general: "General",
    nav_toolbar: "Toolbar",
    nav_permissions: "Permissions",
    nav_shortcuts: "Shortcuts",
    nav_general_desc: "Capture shortcut, save destination, theme, and language",
    nav_toolbar_desc: "Show, hide, and reorder inline annotation tools",
    nav_permissions_desc: "Progressive macOS privacy permissions & Smart Snap",
    nav_shortcuts_desc: "Keyboard and mouse gestures for Overlay and Smart Pin",
    btn_reset_default: "Reset default",
    capture_shortcut: "Capture shortcut",
    capture_shortcut_desc: "Global hotkey to freeze all active displays",
    save_location: "Save location",
    save_location_desc: "Default folder for PNG exports",
    appearance: "Appearance",
    appearance_desc: "Theme for toolbars, preview, and Preferences",
    language: "Language",
    language_desc: "Display language (System follows macOS)",
    version_label: "Version",
    colon: ":",
    btn_choose_dir: "Choose…",
    status_up_to_date: "Up to date",
    lang_system: "System",
    lang_en: "English",
    lang_zh_cn: "简体中文",
    theme_dark: "Dark",
    theme_light: "Light",
    theme_system: "Auto",
    save_desktop: "Desktop",
    save_pictures: "Pictures",
    save_downloads: "Downloads",
    screen_recording: "Screen Recording",
    screen_recording_desc: "Required for ScreenCaptureKit & window snap (relaunch Apus after granting)",
    ui_element_snap: "UI-Element Smart Snap",
    ui_element_snap_desc: "Optional AXUIElement control snap (degrades cleanly)",
    badge_granted: "Granted",
    badge_required: "Required",
    badge_opt_in: "Opt-in",
    btn_refresh: "Refresh",
    btn_grant: "Grant",
    ax_needed_hint: "Accessibility permission is needed for UI-element snap.",
    btn_grant_ax: "Grant Accessibility",
    shortcuts_capture_group: "Capture Overlay",
    shortcuts_pin_group: "Smart Pin",
    sc_ocr: "In-selection OCR",
    sc_pin: "Pin to screen",
    sc_color: "Copy pixel HEX",
    sc_copy: "Copy image / text",
    sc_save: "Save PNG",
    sc_tools: "Switch annotation tools",
    sc_undo: "Undo annotation",
    sc_exit: "Exit mode / cancel",
    sc_pin_zoom: "Zoom pin (pinch / scroll / edge)",
    scroll_too_fast: "Scrolling too fast. Slow down and scroll back a little.",
    sc_pin_opacity: "Adjust opacity",
    sc_pin_reset: "Reset 100% scale & alpha",
    sc_pin_menu: "Open actions menu",
    note_ax_needed: "Grant Accessibility permission below to activate UI-element Smart Snap",
    note_ui_snap_on: "UI-element Smart Snap enabled",
    note_ui_snap_off: "Using fast window-level Smart Snap",
    note_ax_prompted: "Opened System Settings → Accessibility (re-toggle if rebuilt)",

    tb_ocr: "OCR",
    tb_pin: "Pin",
    tb_save: "Save",
    tb_copy: "Copy",
    tb_copy_text: "Copy text",
    tb_mosaic_pixel: "Pixel",
    tb_mosaic_blur: "Blur",
    tb_mosaic_area: "Area",
    tb_mosaic_brush: "Brush",
    tip_arrow: "Arrow (A)",
    tip_rect: "Rectangle (R)",
    tip_ellipse: "Ellipse (E)",
    tip_line: "Line (L)",
    tip_pen: "Pen (D)",
    tip_highlighter: "Highlighter (H)",
    tip_mosaic: "Mosaic / Blur (M)",
    tip_spotlight: "Spotlight (S)",
    tip_numbered: "Numbered step (N)",
    tip_text: "Text (T)",
    text_placeholder: "Type text…",
    tip_undo: "Undo (⌘Z)",
    tip_redo: "Redo (⇧⌘Z)",
    tip_ocr: "OCR text (O)",
    tip_scroll: "Scroll capture (G)",
    tip_pin: "Pin to screen (P)",
    tip_save: "Save PNG (⌘S)",
    tip_copy: "Copy (⏎ / ⌘C)",
    tip_size_small: "Small",
    tip_size_medium: "Medium",
    tip_size_large: "Large",
    tip_fill_none: "Outline",
    tip_fill_translucent: "Translucent fill",
    tip_fill_solid: "Solid fill",
    tip_dim_light: "Light dim (35%)",
    tip_dim_medium: "Medium dim (55%)",
    tip_dim_dark: "Dark dim (75%)",
    toast_recognizing: "Recognizing text…",
    toast_no_text: "No text detected in selection",
    toast_ocr_failed: "OCR failed",

    pin_ocr_loading: "OCR…",
    pin_no_text: "No text detected",
    pin_copied_image: "Copied image",
    pin_reset_transform: "Reset 100%",
    tray_fix_pins: "Fix Unresponsive Pins",
    tray_pin_clipboard: "Pin Clipboard",
    toast_pins_recovered: "Recovered unresponsive pins",

    record_shortcut: "Record shortcut",
    record_shortcut_desc: "Global hotkey to start screen recording",
    rec_start: "Record",
    rec_stop: "Stop",
    rec_cancel: "Cancel recording (Esc)",
    rec_sys_audio: "System audio",
    rec_mic: "Mic",
    rec_mic_denied: "Grant Microphone permission in System Settings",
    rec_saving: "Saving…",
    rec_preview_title: "Recording preview",
    rec_preview_loading: "Loading preview…",
    rec_preview_ready: "Recording ready",
    rec_play: "Play",
    rec_pause: "Pause",
    rec_open_player: "Open in player",
    rec_discard: "Discard",
    rec_discard_confirm_title: "Discard this recording?",
    rec_discard_confirm_body: "The unsaved recording will be deleted.",
    rec_discard_confirm_cancel: "Keep",
    rec_copy_file: "Copy to clipboard",
    rec_save_local: "Save to disk",
    rec_click_highlight: "Clicks",
    rec_keystrokes: "Keys",
    rec_keystrokes_denied: "Grant Accessibility permission in System Settings for Keystroke HUD",
    rec_trimming: "Trimming…",
    rec_trim_reset: "Reset trim",

    launch_at_login: "Launch at login",
    launch_at_login_desc: "Start Apus automatically in the menu bar when you log in",
    updates_label: "Updates",
    btn_check_updates: "Check for updates",
    updates_checking: "Checking…",
    updates_up_to_date: "You're up to date",
    btn_copy_brew: "Copy brew upgrade",
    btn_open_release: "Release page",
    updates_brew_copied: "Copied `brew update && brew upgrade --cask hengistchan/apus/apus`",
    btn_update_now: "Download & install",
    btn_cancel_update: "Cancel",
    updates_downloading: "Downloading",
    updates_verifying: "Verifying…",
    updates_installing: "Installing and restarting…",
    updates_failed_hint: "Update failed. You can install manually from the release page.",
    perm_stale_hint: "Enabled in System Settings but still not detected? Clear stale entries from older builds in one click, enable the toggle, then restart Apus.",
    btn_reset_permissions: "Reset & re-grant",
    btn_restart_app: "Restart Apus",
    perm_reset_done: "Cleared old entries & re-registered Apus. Enable the toggle(s), then click Restart Apus.",
    perm_reset_failed: "Could not reset permissions",
    restart_unavailable: "Restart is only available from the installed app. Please relaunch Apus manually.",
    diagnostics_label: "Diagnostics",
    diagnostics_desc: "Send anonymous crash & error reports (never screenshots, OCR text, or paths)",
    btn_export_logs: "Export logs",
    logs_exported: "Diagnostic log exported",
    hotkey_press_prompt: "Press shortcut… (Esc to cancel)",
    hotkey_click_to_record: "Click to record",
    hotkey_need_modifier: "Include ⌘, ⌥, or ⌃ (or use F1–F12)",
    hotkey_unsupported_key: "Unsupported key for global shortcut",
    hotkey_reset: "Reset",
    key_right_click: "Right-click",
    tip_move_up: "Move up",
    tip_move_down: "Move down",
    rec_error_prefix: "Recording failed",
    scroll_export_failed: "Export failed",
    preview_reveal: "Reveal",
    preview_quality: "Quality",
    preview_quality_orig: "Orig",
    preview_save_as: "Save As… (⇧⌘S)",
    prefs_copied_dir: "Copied",
    color_profile_label: "Color profile",
    color_profile_desc: "Display P3 preserves wide-gamut colors with an embedded ICC profile",
    color_profile_srgb: "sRGB",
    color_profile_p3: "Display P3",
    save_format_label: "Image format",
    save_format_desc: "Default format for saved screenshots and pins",
    image_quality_label: "Quality",
    image_quality_lossless: "Lossless",
    filename_template_label: "Filename",
    filename_template_desc: "Template used for auto-saved screenshots",
    filename_preview_label: "Preview",
    filename_preset_datetime: "Date & time",
    filename_preset_compact: "Underscore",
    filename_preset_unix: "Timestamp",
    save_notifications_label: "Notifications",
    save_notifications_desc: "Show a notification after saving a screenshot",
    capture_delay_label: "Capture delay",
    capture_delay_desc: "Wait time used by the menu-bar delayed screenshot item (1–30s)",
    rec_countdown_label: "Countdown",
    rec_countdown_desc: "Optional delay before screen recording begins",
    rec_countdown_off: "Off",
    rec_countdown_3s: "3s",
    rec_defaults_label: "Recording",
    rec_defaults_desc: "Default format, codec, and overlay indicators for new recordings",
    pin_click_through_tip: "Toggle click-through",
    pin_click_through_on: "Click-through on",
    pin_click_through_off: "Click-through off",
    pin_click_through_unlock: "Interactive",
    pin_qr_copy: "Copy QR",
    pin_qr_open: "Open URL",
    pin_qr_copied: "Copied barcode",
    pin_qr_open_failed: "Could not open URL",
    barcode_dismiss_tip: "Dismiss barcode",

    notify_title: "Apus",
    notify_pin_clipboard_image_unsupported: "Pinning images directly from the clipboard is not available yet.",
    notify_pin_clipboard_text_unsupported: "Pinning text directly from the clipboard is not available yet.",
    notify_clipboard_empty: "Clipboard is empty.",
    notify_recent_missing: "File no longer exists and was removed from Recent Captures.",
    notify_capture_failed: "Could not capture the screen. Try again.",
    notify_settings_persist_failed: "Could not save preferences to disk.",
    notify_webp_saved_as_png: "This image is too tall for WebP, so it was saved as PNG.",

    tray_capture_area: "Capture Area",
    tray_record_screen: "Record Screen",
    tray_recent_captures: "Recent Captures",
    tray_preferences: "Preferences…",
    tray_check_updates: "Check for Updates…",
    tray_quit: "Quit Apus",

    scroll_done: "Done",
    scroll_pause_tip: "Pause (Space)",
    scroll_resume_tip: "Resume (Space)",
    scroll_status_scrolling: "Scrolling",
    scroll_status_paused: "Paused",
    scroll_status_ready: "Ready",
    scroll_waiting_hint: "Scroll inside the blue frame…",

    ocr_select_all_short: "All",
    ocr_deselect_short: "Deselect",
    ocr_select_all_tip: "Select All (Cmd+A)",
    ocr_deselect_all_tip: "Deselect All",
    close_overlay_tip: "Close (Esc)",
    exit_ocr_tip: "Exit OCR (Esc)",
};

const ZH_CN: Strings = Strings {
    prefs_window_title: "Apus 偏好设置",
    prefs_subtitle: "极速原生截图、OCR 与悬浮贴图",
    nav_general: "通用",
    nav_toolbar: "工具栏",
    nav_permissions: "权限与吸附",
    nav_shortcuts: "快捷键",
    nav_general_desc: "全局截图快捷键、保存路径、外观主题与语言",
    nav_toolbar_desc: "自定义内联标注工具栏的显示、隐藏与排列顺序",
    nav_permissions_desc: "渐进式 macOS 隐私权限与智能吸附配置",
    nav_shortcuts_desc: "截图遮罩层与悬浮贴图的快捷操作一览",
    btn_reset_default: "恢复默认",
    capture_shortcut: "截图快捷键",
    capture_shortcut_desc: "全局触发并冻结当前所有显示器画面",
    save_location: "保存位置",
    save_location_desc: "保存 PNG 截图时的默认目录",
    appearance: "外观主题",
    appearance_desc: "工具栏、预览与偏好设置的外观风格",
    language: "界面语言",
    language_desc: "默认跟随 macOS 系统首选语言",
    version_label: "版本",
    colon: "：",
    btn_choose_dir: "选择…",
    status_up_to_date: "已更新",
    lang_system: "跟随系统",
    lang_en: "English",
    lang_zh_cn: "简体中文",
    theme_dark: "深色",
    theme_light: "浅色",
    theme_system: "自动",
    save_desktop: "桌面",
    save_pictures: "图片",
    save_downloads: "下载",
    screen_recording: "屏幕录制权限",
    screen_recording_desc: "ScreenCaptureKit 截屏与窗口吸附所需（授权后需重启 Apus 生效）",
    ui_element_snap: "控件级智能吸附",
    ui_element_snap_desc: "可选 AXUIElement 控件吸附（未授权自动降级）",
    badge_granted: "已授权",
    badge_required: "必需",
    badge_opt_in: "按需开启",
    btn_refresh: "刷新",
    btn_grant: "授权",
    ax_needed_hint: "开启控件级吸附需要授予 macOS 辅助功能权限。",
    btn_grant_ax: "前往授权",
    shortcuts_capture_group: "截图遮罩",
    shortcuts_pin_group: "悬浮贴图",
    sc_ocr: "选区内离线 OCR",
    sc_pin: "贴图置顶",
    sc_color: "复制像素 HEX 色值",
    sc_copy: "复制图片 / 选中文字",
    sc_save: "保存为 PNG",
    sc_tools: "切换标注工具",
    sc_undo: "撤销标注",
    sc_exit: "退出模式 / 取消截图",
    sc_pin_zoom: "双指捏合 / 滚轮 / 拖边角缩放",
    scroll_too_fast: "滚动过快，请放慢并回滚一点",
    sc_pin_opacity: "调节透明度",
    sc_pin_reset: "恢复 100% 大小与透明度",
    sc_pin_menu: "展开操作菜单",
    note_ax_needed: "请在下方授予「辅助功能」权限以启用控件级吸附",
    note_ui_snap_on: "已开启控件级智能吸附",
    note_ui_snap_off: "已切换为极速窗口级吸附",
    note_ax_prompted: "已打开「系统设置 → 辅助功能」（重新编译后需重新勾选并点击刷新）",

    tb_ocr: "OCR",
    tb_pin: "贴图",
    tb_save: "保存",
    tb_copy: "复制",
    tb_copy_text: "复制文字",
    tb_mosaic_pixel: "像素",
    tb_mosaic_blur: "模糊",
    tb_mosaic_area: "框选",
    tb_mosaic_brush: "涂抹",
    tip_arrow: "箭头 (A)",
    tip_rect: "矩形 (R)",
    tip_ellipse: "椭圆 (E)",
    tip_line: "直线 (L)",
    tip_pen: "画笔 (D)",
    tip_highlighter: "荧光笔 (H)",
    tip_mosaic: "马赛克 / 模糊 (M)",
    tip_spotlight: "聚光灯 (S)",
    tip_numbered: "序号标注 (N)",
    tip_text: "文字 (T)",
    text_placeholder: "输入文字…",
    tip_undo: "撤销 (⌘Z)",
    tip_redo: "重做 (⇧⌘Z)",
    tip_ocr: "识别文字 (O)",
    tip_scroll: "滚动长截图 (G)",
    tip_pin: "贴图置顶 (P)",
    tip_save: "保存 PNG (⌘S)",
    tip_copy: "复制 (⏎ / ⌘C)",
    tip_size_small: "小",
    tip_size_medium: "中",
    tip_size_large: "大",
    tip_fill_none: "仅描边",
    tip_fill_translucent: "半透明填充",
    tip_fill_solid: "实心填充",
    tip_dim_light: "轻度压暗 (35%)",
    tip_dim_medium: "中度压暗 (55%)",
    tip_dim_dark: "深度压暗 (75%)",
    toast_recognizing: "正在识别文字…",
    toast_no_text: "选区内未检测到文字",
    toast_ocr_failed: "OCR 识别失败",

    pin_ocr_loading: "识别中…",
    pin_no_text: "未检测到文字",
    pin_copied_image: "已复制图片",
    pin_reset_transform: "重置 100%",
    tray_fix_pins: "修复无响应贴图",
    tray_pin_clipboard: "贴出剪贴板",
    toast_pins_recovered: "已修复无响应贴图",

    record_shortcut: "录屏快捷键",
    record_shortcut_desc: "随时唤起区域/窗口录屏的全局快捷键",
    rec_start: "开始录制",
    rec_stop: "停止",
    rec_cancel: "取消录制 (Esc)",
    rec_sys_audio: "系统音频",
    rec_mic: "麦克风",
    rec_mic_denied: "请在系统设置中授予麦克风权限",
    rec_saving: "正在保存…",
    rec_preview_title: "录屏预览",
    rec_preview_loading: "正在加载预览…",
    rec_preview_ready: "录制已完成",
    rec_play: "播放",
    rec_pause: "暂停",
    rec_open_player: "用播放器打开",
    rec_discard: "丢弃",
    rec_discard_confirm_title: "要丢弃这段录制吗？",
    rec_discard_confirm_body: "未保存的录制将被删除。",
    rec_discard_confirm_cancel: "保留",
    rec_copy_file: "复制到剪贴板",
    rec_save_local: "保存到本地",
    rec_click_highlight: "点击高亮",
    rec_keystrokes: "按键回显",
    rec_keystrokes_denied: "请在系统设置中授予辅助功能权限以启用按键回显",
    rec_trimming: "正在裁剪…",
    rec_trim_reset: "重置裁剪",

    launch_at_login: "登录时启动",
    launch_at_login_desc: "开机登录后自动在菜单栏启动 Apus",
    updates_label: "软件更新",
    btn_check_updates: "检查更新",
    updates_checking: "正在检查…",
    updates_up_to_date: "已是最新版本",
    btn_copy_brew: "复制 brew 升级命令",
    btn_open_release: "打开发布页",
    updates_brew_copied: "已复制 `brew update && brew upgrade --cask hengistchan/apus/apus`",
    btn_update_now: "下载并安装",
    btn_cancel_update: "取消",
    updates_downloading: "正在下载",
    updates_verifying: "正在校验…",
    updates_installing: "正在安装并重启…",
    updates_failed_hint: "更新失败，可前往发布页手动安装。",
    perm_stale_hint: "系统设置里已开启却仍提示未授权？可一键清除旧版本残留记录并重新注册当前 Apus，开启开关后重启即可。",
    btn_reset_permissions: "清除旧记录并重新授权",
    btn_restart_app: "重启 Apus",
    perm_reset_done: "已清除旧记录并重新注册当前 Apus，请在系统设置开启开关后点击「重启 Apus」。",
    perm_reset_failed: "重置授权失败",
    restart_unavailable: "仅已安装的应用支持自动重启，请手动重新打开 Apus。",
    diagnostics_label: "诊断与日志",
    diagnostics_desc: "发送匿名崩溃与错误日志（绝不上报截图、OCR 文字或个人路径）",
    btn_export_logs: "导出诊断日志",
    logs_exported: "诊断日志已导出",
    hotkey_press_prompt: "请按下快捷键…（Esc 取消）",
    hotkey_click_to_record: "点击录制",
    hotkey_need_modifier: "请包含 ⌘、⌥ 或 ⌃ 修饰键（或使用 F1–F12）",
    hotkey_unsupported_key: "该按键不支持设为全局快捷键",
    hotkey_reset: "重置",
    key_right_click: "右键",
    tip_move_up: "上移",
    tip_move_down: "下移",
    rec_error_prefix: "录制失败",
    scroll_export_failed: "保存失败",
    preview_reveal: "在访达中显示",
    preview_quality: "画质",
    preview_quality_orig: "原画",
    preview_save_as: "另存为… (⇧⌘S)",
    prefs_copied_dir: "已复制",
    color_profile_label: "色彩配置",
    color_profile_desc: "Display P3 会嵌入广色域 ICC 配置文件（sRGB 跨设备兼容性最好）",
    color_profile_srgb: "sRGB",
    color_profile_p3: "Display P3",
    save_format_label: "保存格式",
    save_format_desc: "保存截图与贴图时的默认文件格式",
    image_quality_label: "画质",
    image_quality_lossless: "无损",
    filename_template_label: "文件命名",
    filename_template_desc: "自动保存截图时的文件名模板",
    filename_preview_label: "预览",
    filename_preset_datetime: "日期与时间",
    filename_preset_compact: "下划线分隔",
    filename_preset_unix: "时间戳",
    save_notifications_label: "保存通知",
    save_notifications_desc: "保存截图后显示系统通知",
    capture_delay_label: "延时截图等待",
    capture_delay_desc: "顶部菜单栏延时截取区域使用的等待秒数（1–30 秒）",
    rec_countdown_label: "录制倒计时",
    rec_countdown_desc: "开始录屏前的倒计时缓冲",
    rec_countdown_off: "关闭",
    rec_countdown_3s: "3 秒",
    rec_defaults_label: "录屏默认项",
    rec_defaults_desc: "新录屏的默认格式、编码与画面指示器",
    pin_click_through_tip: "切换鼠标穿透",
    pin_click_through_on: "已开启鼠标穿透",
    pin_click_through_off: "已关闭鼠标穿透",
    pin_click_through_unlock: "恢复交互",
    pin_qr_copy: "复制二维码",
    pin_qr_open: "打开链接",
    pin_qr_copied: "已复制码内容",
    pin_qr_open_failed: "无法打开链接",
    barcode_dismiss_tip: "关闭二维码",

    notify_title: "Apus",
    notify_pin_clipboard_image_unsupported: "暂不支持直接从剪贴板贴图。",
    notify_pin_clipboard_text_unsupported: "暂不支持直接从剪贴板贴入文字。",
    notify_clipboard_empty: "剪贴板为空。",
    notify_recent_missing: "文件已不存在，已从最近截图中移除。",
    notify_capture_failed: "无法截取屏幕，请重试。",
    notify_settings_persist_failed: "无法将偏好设置写入磁盘。",
    notify_webp_saved_as_png: "图片高度超出 WebP 上限，已改存为 PNG。",

    tray_capture_area: "截取区域",
    tray_record_screen: "录制屏幕",
    tray_recent_captures: "最近截图",
    tray_preferences: "偏好设置…",
    tray_check_updates: "检查更新…",
    tray_quit: "退出 Apus",

    scroll_done: "完成",
    scroll_pause_tip: "暂停 (空格)",
    scroll_resume_tip: "继续 (空格)",
    scroll_status_scrolling: "滚动中",
    scroll_status_paused: "已暂停",
    scroll_status_ready: "已完成",
    scroll_waiting_hint: "请在蓝色框内滚动…",

    ocr_select_all_short: "全选",
    ocr_deselect_short: "取消全选",
    ocr_select_all_tip: "全选 (Cmd+A)",
    ocr_deselect_all_tip: "取消全选",
    close_overlay_tip: "关闭 (Esc)",
    exit_ocr_tip: "退出 OCR (Esc)",
};

/// Returns the static localized [`Strings`] table for `lang`.
#[must_use]
pub const fn strings(lang: ResolvedLanguage) -> &'static Strings {
    match lang {
        ResolvedLanguage::En => &EN,
        ResolvedLanguage::ZhCn => &ZH_CN,
    }
}

impl Strings {
    /// Localized label for a [`LanguagePreference`] option.
    #[must_use]
    pub const fn language_label(&self, pref: LanguagePreference) -> &'static str {
        match pref {
            LanguagePreference::System => self.lang_system,
            LanguagePreference::English => self.lang_en,
            LanguagePreference::SimplifiedChinese => self.lang_zh_cn,
        }
    }

    /// Localized label for a [`ThemePreference`] option.
    #[must_use]
    pub const fn theme_label(&self, pref: ThemePreference) -> &'static str {
        match pref {
            ThemePreference::Dark => self.theme_dark,
            ThemePreference::Light => self.theme_light,
            ThemePreference::System => self.theme_system,
        }
    }

    /// Localized label for a [`SaveLocation`] option.
    #[must_use]
    pub const fn save_location_label(&self, loc: SaveLocation) -> &'static str {
        match loc {
            SaveLocation::Desktop => self.save_desktop,
            SaveLocation::Pictures => self.save_pictures,
            SaveLocation::Downloads => self.save_downloads,
        }
    }

    /// Localized label for a [`CaptureColorProfile`] option.
    #[must_use]
    pub const fn color_profile_label(&self, profile: CaptureColorProfile) -> &'static str {
        match profile {
            CaptureColorProfile::Srgb => self.color_profile_srgb,
            CaptureColorProfile::DisplayP3 => self.color_profile_p3,
        }
    }
}

/// Formats localized `"Copy (N)"` button text.
#[must_use]
pub fn fmt_copy_count(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::En => format!("Copy ({count})"),
        ResolvedLanguage::ZhCn => format!("复制 ({count})"),
    }
}

/// Formats localized `"N text blocks — drag to select, ⌘C to copy"`.
#[must_use]
pub fn fmt_ocr_ready(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::En => format!("{count} text blocks — drag to select, ⌘C to copy"),
        ResolvedLanguage::ZhCn => format!("识别到 {count} 处文字 — 拖拽选字，⌘C 复制"),
    }
}

/// Formats localized compact Smart Pin OCR ready toast.
#[must_use]
pub fn fmt_pin_ocr_ready(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::En => format!("{count} blocks · ⌘C"),
        ResolvedLanguage::ZhCn => format!("{count} 处文字 · ⌘C"),
    }
}

/// Formats localized `"Copied text (N blocks)"`.
#[must_use]
pub fn fmt_copied_text(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::En => format!("Copied text ({count} blocks)"),
        ResolvedLanguage::ZhCn => format!("已复制文字（{count} 处）"),
    }
}

/// Formats localized `"Copied #RRGGBB"`.
#[must_use]
pub fn fmt_copied_hex(lang: ResolvedLanguage, hex: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Copied {hex}"),
        ResolvedLanguage::ZhCn => format!("已复制 {hex}"),
    }
}

/// Formats localized whole-second duration label (e.g. `"3s"` / `"3 秒"`).
#[must_use]
pub fn fmt_duration_secs(lang: ResolvedLanguage, secs: u8) -> String {
    match lang {
        ResolvedLanguage::En => format!("{secs}s"),
        ResolvedLanguage::ZhCn => format!("{secs} 秒"),
    }
}

/// Formats the single menu-bar delayed screenshot item with the configured wait seconds.
#[must_use]
pub fn fmt_tray_capture_area_delayed(lang: ResolvedLanguage, secs: u8) -> String {
    let t = strings(lang);
    format!(
        "{} ({})",
        t.tray_capture_area,
        fmt_duration_secs(lang, secs)
    )
}

/// Formats localized Smart Pin opacity toast.
#[must_use]
pub fn fmt_pin_opacity(lang: ResolvedLanguage, pct: u32) -> String {
    match lang {
        ResolvedLanguage::En => format!("{pct}% alpha"),
        ResolvedLanguage::ZhCn => format!("透明度 {pct}%"),
    }
}

/// Formats localized Preferences status note when capture shortcut changes.
#[must_use]
pub fn fmt_hotkey_updated(lang: ResolvedLanguage, label: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Capture shortcut updated to {label}"),
        ResolvedLanguage::ZhCn => format!("截图快捷键已更新为 {label}"),
    }
}

/// Formats localized Preferences status note when record shortcut changes.
#[must_use]
pub fn fmt_record_hotkey_updated(lang: ResolvedLanguage, label: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Record shortcut updated to {label}"),
        ResolvedLanguage::ZhCn => format!("录屏快捷键已更新为 {label}"),
    }
}

/// Formats localized Preferences status note when capture and record shortcuts collide.
#[must_use]
pub fn fmt_hotkey_conflict(lang: ResolvedLanguage, label: &str) -> String {
    match lang {
        ResolvedLanguage::En => {
            format!("{label} is already assigned to the other shortcut")
        }
        ResolvedLanguage::ZhCn => format!("{label} 已被另一项快捷键占用"),
    }
}

/// Formats localized Preferences status note when shortcut registration fails.
#[must_use]
pub fn fmt_hotkey_failed(lang: ResolvedLanguage, label: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Could not register {label} (may conflict with macOS)"),
        ResolvedLanguage::ZhCn => format!("无法注册 {label}（可能与系统快捷键冲突）"),
    }
}

/// Formats localized Preferences status note when save location changes.
#[must_use]
pub fn fmt_save_updated(lang: ResolvedLanguage, display_path: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Screenshots will save to {display_path}"),
        ResolvedLanguage::ZhCn => format!("截图将保存至 {display_path}"),
    }
}

/// Formats localized footer status when a newer GitHub Release is available.
#[must_use]
pub fn fmt_update_available(lang: ResolvedLanguage, tag: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Update available ({tag})"),
        ResolvedLanguage::ZhCn => format!("有可用更新 ({tag})"),
    }
}

/// Formats localized notification body when an image save succeeds.
#[must_use]
pub fn fmt_notify_saved(lang: ResolvedLanguage, name: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Saved {name}"),
        ResolvedLanguage::ZhCn => format!("已保存 {name}"),
    }
}

/// Formats localized notification body when an image save fails.
#[must_use]
pub fn fmt_notify_save_failed(lang: ResolvedLanguage, name: &str, err: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Failed to save {name}: {err}"),
        ResolvedLanguage::ZhCn => format!("保存 {name} 失败：{err}"),
    }
}

/// Formats localized notification body when copying an image to the clipboard fails.
#[must_use]
pub fn fmt_notify_copy_failed(lang: ResolvedLanguage, err: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Failed to copy image: {err}"),
        ResolvedLanguage::ZhCn => format!("复制图片失败：{err}"),
    }
}

/// Formats localized notification body when opening a recent capture fails.
#[must_use]
pub fn fmt_notify_open_recent_failed(lang: ResolvedLanguage, name: &str) -> String {
    match lang {
        ResolvedLanguage::En => format!("Could not open {name}"),
        ResolvedLanguage::ZhCn => format!("无法打开 {name}"),
    }
}

impl Strings {
    /// Returns the localized tool name (with shortcut) for a [`ToolbarToolId`].
    #[must_use]
    pub const fn toolbar_tool_label(&self, tool: ToolbarToolId) -> &'static str {
        match tool {
            ToolbarToolId::Rectangle => self.tip_rect,
            ToolbarToolId::Ellipse => self.tip_ellipse,
            ToolbarToolId::Line => self.tip_line,
            ToolbarToolId::Arrow => self.tip_arrow,
            ToolbarToolId::Pen => self.tip_pen,
            ToolbarToolId::Highlighter => self.tip_highlighter,
            ToolbarToolId::Mosaic => self.tip_mosaic,
            ToolbarToolId::Spotlight => self.tip_spotlight,
            ToolbarToolId::Numbered => self.tip_numbered,
            ToolbarToolId::Text => self.tip_text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_entries(s: &'static Strings) -> [(&'static str, &'static str); 159] {
        [
            ("prefs_window_title", s.prefs_window_title),
            ("prefs_subtitle", s.prefs_subtitle),
            ("nav_general", s.nav_general),
            ("nav_toolbar", s.nav_toolbar),
            ("nav_permissions", s.nav_permissions),
            ("nav_shortcuts", s.nav_shortcuts),
            ("nav_general_desc", s.nav_general_desc),
            ("nav_toolbar_desc", s.nav_toolbar_desc),
            ("nav_permissions_desc", s.nav_permissions_desc),
            ("nav_shortcuts_desc", s.nav_shortcuts_desc),
            ("btn_reset_default", s.btn_reset_default),
            ("capture_shortcut", s.capture_shortcut),
            ("capture_shortcut_desc", s.capture_shortcut_desc),
            ("save_location", s.save_location),
            ("save_location_desc", s.save_location_desc),
            ("appearance", s.appearance),
            ("appearance_desc", s.appearance_desc),
            ("language", s.language),
            ("language_desc", s.language_desc),
            ("version_label", s.version_label),
            ("colon", s.colon),
            ("btn_choose_dir", s.btn_choose_dir),
            ("status_up_to_date", s.status_up_to_date),
            ("lang_system", s.lang_system),
            ("lang_en", s.lang_en),
            ("lang_zh_cn", s.lang_zh_cn),
            ("theme_dark", s.theme_dark),
            ("theme_light", s.theme_light),
            ("theme_system", s.theme_system),
            ("save_desktop", s.save_desktop),
            ("save_pictures", s.save_pictures),
            ("save_downloads", s.save_downloads),
            ("screen_recording", s.screen_recording),
            ("screen_recording_desc", s.screen_recording_desc),
            ("ui_element_snap", s.ui_element_snap),
            ("ui_element_snap_desc", s.ui_element_snap_desc),
            ("badge_granted", s.badge_granted),
            ("badge_required", s.badge_required),
            ("badge_opt_in", s.badge_opt_in),
            ("btn_refresh", s.btn_refresh),
            ("btn_grant", s.btn_grant),
            ("ax_needed_hint", s.ax_needed_hint),
            ("btn_grant_ax", s.btn_grant_ax),
            ("shortcuts_capture_group", s.shortcuts_capture_group),
            ("shortcuts_pin_group", s.shortcuts_pin_group),
            ("sc_ocr", s.sc_ocr),
            ("sc_pin", s.sc_pin),
            ("sc_color", s.sc_color),
            ("sc_copy", s.sc_copy),
            ("sc_save", s.sc_save),
            ("sc_tools", s.sc_tools),
            ("sc_undo", s.sc_undo),
            ("sc_exit", s.sc_exit),
            ("sc_pin_zoom", s.sc_pin_zoom),
            ("scroll_too_fast", s.scroll_too_fast),
            ("sc_pin_opacity", s.sc_pin_opacity),
            ("sc_pin_reset", s.sc_pin_reset),
            ("sc_pin_menu", s.sc_pin_menu),
            ("note_ax_needed", s.note_ax_needed),
            ("note_ui_snap_on", s.note_ui_snap_on),
            ("note_ui_snap_off", s.note_ui_snap_off),
            ("note_ax_prompted", s.note_ax_prompted),
            ("tb_ocr", s.tb_ocr),
            ("tb_pin", s.tb_pin),
            ("tb_save", s.tb_save),
            ("tb_copy", s.tb_copy),
            ("tb_copy_text", s.tb_copy_text),
            ("tb_mosaic_pixel", s.tb_mosaic_pixel),
            ("tb_mosaic_blur", s.tb_mosaic_blur),
            ("tb_mosaic_area", s.tb_mosaic_area),
            ("tb_mosaic_brush", s.tb_mosaic_brush),
            ("tip_arrow", s.tip_arrow),
            ("tip_rect", s.tip_rect),
            ("tip_ellipse", s.tip_ellipse),
            ("tip_line", s.tip_line),
            ("tip_pen", s.tip_pen),
            ("tip_highlighter", s.tip_highlighter),
            ("tip_mosaic", s.tip_mosaic),
            ("tip_spotlight", s.tip_spotlight),
            ("tip_numbered", s.tip_numbered),
            ("tip_text", s.tip_text),
            ("text_placeholder", s.text_placeholder),
            ("tip_undo", s.tip_undo),
            ("tip_redo", s.tip_redo),
            ("tip_ocr", s.tip_ocr),
            ("tip_scroll", s.tip_scroll),
            ("tip_pin", s.tip_pin),
            ("tip_save", s.tip_save),
            ("tip_copy", s.tip_copy),
            ("tip_size_small", s.tip_size_small),
            ("tip_size_medium", s.tip_size_medium),
            ("tip_size_large", s.tip_size_large),
            ("tip_fill_none", s.tip_fill_none),
            ("tip_fill_translucent", s.tip_fill_translucent),
            ("tip_fill_solid", s.tip_fill_solid),
            ("tip_dim_light", s.tip_dim_light),
            ("tip_dim_medium", s.tip_dim_medium),
            ("tip_dim_dark", s.tip_dim_dark),
            ("toast_recognizing", s.toast_recognizing),
            ("toast_no_text", s.toast_no_text),
            ("toast_ocr_failed", s.toast_ocr_failed),
            ("pin_ocr_loading", s.pin_ocr_loading),
            ("pin_no_text", s.pin_no_text),
            ("pin_copied_image", s.pin_copied_image),
            ("pin_reset_transform", s.pin_reset_transform),
            ("tray_fix_pins", s.tray_fix_pins),
            ("tray_pin_clipboard", s.tray_pin_clipboard),
            ("toast_pins_recovered", s.toast_pins_recovered),
            ("record_shortcut", s.record_shortcut),
            ("record_shortcut_desc", s.record_shortcut_desc),
            ("rec_start", s.rec_start),
            ("rec_stop", s.rec_stop),
            ("rec_cancel", s.rec_cancel),
            ("rec_sys_audio", s.rec_sys_audio),
            ("rec_mic", s.rec_mic),
            ("rec_mic_denied", s.rec_mic_denied),
            ("rec_saving", s.rec_saving),
            ("rec_preview_title", s.rec_preview_title),
            ("rec_preview_loading", s.rec_preview_loading),
            ("rec_preview_ready", s.rec_preview_ready),
            ("rec_play", s.rec_play),
            ("rec_pause", s.rec_pause),
            ("rec_open_player", s.rec_open_player),
            ("rec_discard", s.rec_discard),
            ("rec_discard_confirm_title", s.rec_discard_confirm_title),
            ("rec_discard_confirm_body", s.rec_discard_confirm_body),
            ("rec_discard_confirm_cancel", s.rec_discard_confirm_cancel),
            ("rec_copy_file", s.rec_copy_file),
            ("rec_save_local", s.rec_save_local),
            ("rec_click_highlight", s.rec_click_highlight),
            ("rec_keystrokes", s.rec_keystrokes),
            ("rec_keystrokes_denied", s.rec_keystrokes_denied),
            ("rec_trimming", s.rec_trimming),
            ("rec_trim_reset", s.rec_trim_reset),
            ("launch_at_login", s.launch_at_login),
            ("launch_at_login_desc", s.launch_at_login_desc),
            ("updates_label", s.updates_label),
            ("btn_check_updates", s.btn_check_updates),
            ("updates_checking", s.updates_checking),
            ("updates_up_to_date", s.updates_up_to_date),
            ("btn_copy_brew", s.btn_copy_brew),
            ("btn_open_release", s.btn_open_release),
            ("updates_brew_copied", s.updates_brew_copied),
            ("btn_update_now", s.btn_update_now),
            ("btn_cancel_update", s.btn_cancel_update),
            ("updates_downloading", s.updates_downloading),
            ("updates_verifying", s.updates_verifying),
            ("updates_installing", s.updates_installing),
            ("updates_failed_hint", s.updates_failed_hint),
            ("perm_stale_hint", s.perm_stale_hint),
            ("btn_reset_permissions", s.btn_reset_permissions),
            ("btn_restart_app", s.btn_restart_app),
            ("perm_reset_done", s.perm_reset_done),
            ("perm_reset_failed", s.perm_reset_failed),
            ("restart_unavailable", s.restart_unavailable),
            ("diagnostics_label", s.diagnostics_label),
            ("diagnostics_desc", s.diagnostics_desc),
            ("btn_export_logs", s.btn_export_logs),
            ("logs_exported", s.logs_exported),
        ]
    }

    fn contains_cjk(text: &str) -> bool {
        text.chars()
            .any(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch))
    }

    #[test]
    fn i18n_catalog_obeys_single_ellipsis_and_locale_purity() {
        for (locale, catalog) in [("EN", &EN), ("ZH_CN", &ZH_CN)] {
            let extra = [
                ("hotkey_press_prompt", catalog.hotkey_press_prompt),
                ("hotkey_click_to_record", catalog.hotkey_click_to_record),
                ("hotkey_need_modifier", catalog.hotkey_need_modifier),
                ("hotkey_unsupported_key", catalog.hotkey_unsupported_key),
                ("hotkey_reset", catalog.hotkey_reset),
                ("key_right_click", catalog.key_right_click),
                ("tip_move_up", catalog.tip_move_up),
                ("tip_move_down", catalog.tip_move_down),
                ("rec_error_prefix", catalog.rec_error_prefix),
                ("scroll_export_failed", catalog.scroll_export_failed),
                ("preview_reveal", catalog.preview_reveal),
                ("preview_quality", catalog.preview_quality),
                ("preview_quality_orig", catalog.preview_quality_orig),
                ("preview_save_as", catalog.preview_save_as),
                ("prefs_copied_dir", catalog.prefs_copied_dir),
                ("color_profile_label", catalog.color_profile_label),
                ("color_profile_desc", catalog.color_profile_desc),
                ("color_profile_srgb", catalog.color_profile_srgb),
                ("color_profile_p3", catalog.color_profile_p3),
                ("save_format_label", catalog.save_format_label),
                ("save_format_desc", catalog.save_format_desc),
                ("image_quality_label", catalog.image_quality_label),
                ("image_quality_lossless", catalog.image_quality_lossless),
                ("filename_template_label", catalog.filename_template_label),
                ("filename_template_desc", catalog.filename_template_desc),
                ("filename_preview_label", catalog.filename_preview_label),
                ("filename_preset_datetime", catalog.filename_preset_datetime),
                ("filename_preset_compact", catalog.filename_preset_compact),
                ("filename_preset_unix", catalog.filename_preset_unix),
                ("save_notifications_label", catalog.save_notifications_label),
                ("save_notifications_desc", catalog.save_notifications_desc),
                ("capture_delay_label", catalog.capture_delay_label),
                ("capture_delay_desc", catalog.capture_delay_desc),
                ("rec_countdown_label", catalog.rec_countdown_label),
                ("rec_countdown_desc", catalog.rec_countdown_desc),
                ("rec_countdown_off", catalog.rec_countdown_off),
                ("rec_countdown_3s", catalog.rec_countdown_3s),
                ("rec_defaults_label", catalog.rec_defaults_label),
                ("rec_defaults_desc", catalog.rec_defaults_desc),
                ("pin_click_through_tip", catalog.pin_click_through_tip),
                ("pin_click_through_on", catalog.pin_click_through_on),
                ("pin_click_through_off", catalog.pin_click_through_off),
                ("pin_click_through_unlock", catalog.pin_click_through_unlock),
                ("pin_qr_copy", catalog.pin_qr_copy),
                ("pin_qr_open", catalog.pin_qr_open),
                ("pin_qr_copied", catalog.pin_qr_copied),
                ("pin_qr_open_failed", catalog.pin_qr_open_failed),
                ("barcode_dismiss_tip", catalog.barcode_dismiss_tip),
                ("notify_title", catalog.notify_title),
                (
                    "notify_pin_clipboard_image_unsupported",
                    catalog.notify_pin_clipboard_image_unsupported,
                ),
                (
                    "notify_pin_clipboard_text_unsupported",
                    catalog.notify_pin_clipboard_text_unsupported,
                ),
                ("notify_clipboard_empty", catalog.notify_clipboard_empty),
                ("notify_recent_missing", catalog.notify_recent_missing),
                ("notify_capture_failed", catalog.notify_capture_failed),
                (
                    "notify_settings_persist_failed",
                    catalog.notify_settings_persist_failed,
                ),
                ("notify_webp_saved_as_png", catalog.notify_webp_saved_as_png),
                ("tray_capture_area", catalog.tray_capture_area),
                ("tray_record_screen", catalog.tray_record_screen),
                ("tray_recent_captures", catalog.tray_recent_captures),
                ("tray_preferences", catalog.tray_preferences),
                ("tray_check_updates", catalog.tray_check_updates),
                ("tray_quit", catalog.tray_quit),
                ("scroll_done", catalog.scroll_done),
                ("scroll_pause_tip", catalog.scroll_pause_tip),
                ("scroll_resume_tip", catalog.scroll_resume_tip),
                ("scroll_status_scrolling", catalog.scroll_status_scrolling),
                ("scroll_status_paused", catalog.scroll_status_paused),
                ("scroll_status_ready", catalog.scroll_status_ready),
                ("scroll_waiting_hint", catalog.scroll_waiting_hint),
                ("ocr_select_all_short", catalog.ocr_select_all_short),
                ("ocr_deselect_short", catalog.ocr_deselect_short),
                ("ocr_select_all_tip", catalog.ocr_select_all_tip),
                ("ocr_deselect_all_tip", catalog.ocr_deselect_all_tip),
                ("close_overlay_tip", catalog.close_overlay_tip),
                ("exit_ocr_tip", catalog.exit_ocr_tip),
            ];
            for (key, val) in all_entries(catalog).into_iter().chain(extra) {
                assert!(!val.is_empty(), "{locale}.{key} must not be empty");
                assert!(
                    !val.contains("..."),
                    "{locale}.{key} contains three ASCII periods (`...`); use `…` instead: {val:?}"
                );
                if locale == "EN" && key != "lang_zh_cn" {
                    assert!(
                        !contains_cjk(val),
                        "EN.{key} unexpectedly contains CJK characters: {val:?}"
                    );
                }
            }
        }
    }
}
