//! Persistent user settings store and native macOS-style Preferences window
//! (centered icon toolbar tabs + right-aligned two-column form grid + minimal footer).

mod general;
mod registry;
mod store;
mod tabs;
mod widgets;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use captr_core::settings::{
    AppSettings, Hotkey, HotkeyKey, HotkeyModifiers, LanguagePreference, SaveLocation,
    ThemePreference, ToolbarToolId,
};
use captr_platform::{
    PermissionStatus, PlatformServices, ReleaseUpdateInfo, UpdateProgress, check_for_update,
    download_update, install_update, open_file_in_default_app, relaunch_app,
};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::{
    App, Context, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, PathPromptOptions, Render, Styled, Subscription, Window, div, svg,
};

use crate::i18n::{
    fmt_hotkey_conflict, fmt_hotkey_failed, fmt_hotkey_updated, fmt_record_hotkey_updated,
    fmt_save_updated, fmt_update_available, resolve_language, strings,
};

pub use registry::PreferencesWindowRegistry;
pub use store::{SharedSettings, apply_theme_preference};

use widgets::{TabButtonSpec, shorten_home_path, toolbar_tab};

/// Active top-toolbar tab in [`PreferencesView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreferencesTab {
    /// Capture shortcut, save location, appearance, and language.
    #[default]
    General,
    /// Inline capture toolbar tool visibility and order.
    Toolbar,
    /// Progressive macOS Screen Recording and Accessibility permissions.
    Permissions,
    /// Visual keycap reference for Overlay and Smart Pin shortcuts.
    Shortcuts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyTarget {
    Capture,
    Record,
}

#[derive(Debug, Clone, Default)]
enum UpdateCheckState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseUpdateInfo),
    Failed(String),
    /// Downloading and authenticating the signed update package.
    Downloading(ReleaseUpdateInfo),
    /// Handing the verified bundle to the install helper before quitting.
    Installing(ReleaseUpdateInfo),
    /// In-app install failed; the release page stays available as a fallback.
    InstallFailed(ReleaseUpdateInfo, String),
}

/// Native macOS-style Preferences view (centered icon toolbar + two-column form + footer).
pub struct PreferencesView {
    settings: SharedSettings,
    services: PlatformServices,
    registry: PreferencesWindowRegistry,
    active_tab: PreferencesTab,
    recording_target: Option<HotkeyTarget>,
    focus_handle: FocusHandle,
    tab_focus_handles: [FocusHandle; 4],
    hotkey_focus_handles: [FocusHandle; 2],
    status_note: Option<String>,
    update_state: UpdateCheckState,
    update_cancel: Arc<AtomicBool>,
    update_progress: Arc<Mutex<Option<UpdateProgress>>>,
    launch_at_login_enabled: bool,
    cached_settings: AppSettings,
    cached_settings_rev: u64,
    screen_recording_granted: bool,
    accessibility_granted: bool,
    _appearance_sub: Subscription,
}

impl Drop for PreferencesView {
    fn drop(&mut self) {
        if self.recording_target.is_some() {
            let _ = self.services.overlay.set_hotkeys_suspended(false);
        }
        self.registry.clear();
    }
}

impl PreferencesView {
    /// Creates a new [`PreferencesView`].
    pub fn new(
        settings: SharedSettings,
        services: PlatformServices,
        registry: PreferencesWindowRegistry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let weak_self = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak_self.update(cx, |prefs, _| {
                if prefs.recording_target.take().is_some() {
                    let _ = prefs.services.overlay.set_hotkeys_suspended(false);
                }
                prefs.registry.clear();
            });
            true
        });
        let weak_appearance = cx.weak_entity();
        let settings_for_appearance = settings.clone();
        let appearance_sub = window.observe_window_appearance(move |win, cx| {
            if settings_for_appearance.get().theme == ThemePreference::System {
                apply_theme_preference(ThemePreference::System, Some(win), cx);
                let _ = weak_appearance.update(cx, |_, cx| cx.notify());
            }
        });
        let tab_focus_handles = [
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
        ];
        let hotkey_focus_handles = [
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
        ];
        let cached_settings = settings.get();
        let cached_settings_rev = settings.revision();
        let initial_note = if captr_platform::startup_hotkey_failed() {
            let lang = resolve_language(cached_settings.language);
            let label = cached_settings.capture_hotkey.display_label();
            Some(fmt_hotkey_failed(lang, &label))
        } else {
            None
        };
        let launch_at_login_enabled = services.launch_at_login.is_enabled();
        let screen_recording_granted =
            services.permissions.screen_recording_status() == PermissionStatus::Granted;
        let accessibility_granted =
            services.permissions.accessibility_status() == PermissionStatus::Granted;
        Self {
            settings,
            services,
            registry,
            active_tab: PreferencesTab::General,
            recording_target: None,
            focus_handle,
            tab_focus_handles,
            hotkey_focus_handles,
            status_note: initial_note,
            update_state: UpdateCheckState::Idle,
            update_cancel: Arc::new(AtomicBool::new(false)),
            update_progress: Arc::new(Mutex::new(None)),
            launch_at_login_enabled,
            cached_settings,
            cached_settings_rev,
            screen_recording_granted,
            accessibility_granted,
            _appearance_sub: appearance_sub,
        }
    }

    fn refresh_permission_statuses(&mut self) {
        self.screen_recording_granted =
            self.services.permissions.screen_recording_status() == PermissionStatus::Granted;
        self.accessibility_granted =
            self.services.permissions.accessibility_status() == PermissionStatus::Granted;
    }

    fn toggle_launch_at_login(&mut self, checked: bool, cx: &mut Context<Self>) {
        if let Err(err) = self.services.launch_at_login.set_enabled(checked) {
            self.status_note = Some(err.to_string());
        } else {
            self.status_note = None;
        }
        self.launch_at_login_enabled = self.services.launch_at_login.is_enabled();
        cx.notify();
    }

    fn toggle_diagnostics(&mut self, checked: bool, cx: &mut Context<Self>) {
        self.settings.update(|s| s.diagnostics_enabled = checked);
        crate::diagnostics::set_diagnostics_enabled(checked);
        cx.notify();
    }

    fn export_diagnostic_logs(&mut self, cx: &mut Context<Self>) {
        let save_dir = self.settings.save_directory();
        let lang = resolve_language(self.settings.get().language);
        match crate::diagnostics::export_diagnostic_logs(&save_dir) {
            Ok(path) => {
                let _ = open_file_in_default_app(&path);
                self.status_note = Some(format!(
                    "{}: {}",
                    strings(lang).logs_exported,
                    path.file_name().map_or_else(
                        || path.display().to_string(),
                        |n| n.to_string_lossy().to_string()
                    )
                ));
            }
            Err(err) => {
                self.status_note = Some(err);
            }
        }
        cx.notify();
    }

    fn trigger_update_check(&mut self, cx: &mut Context<Self>) {
        if matches!(self.update_state, UpdateCheckState::Checking) {
            return;
        }
        self.update_state = UpdateCheckState::Checking;
        cx.notify();
        let current_ver = env!("CARGO_PKG_VERSION").to_string();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { check_for_update("hengistchan/captr", &current_ver) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.update_state = match result {
                    Ok(Some(info)) => UpdateCheckState::Available(info),
                    Ok(None) => UpdateCheckState::UpToDate,
                    Err(err) => UpdateCheckState::Failed(err.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Downloads, authenticates and installs `info`, then quits so the detached
    /// helper can swap the bundle and relaunch. Any failure keeps the running
    /// version untouched and exposes the release page as a manual fallback.
    fn start_update_install(&mut self, info: ReleaseUpdateInfo, cx: &mut Context<Self>) {
        if matches!(
            self.update_state,
            UpdateCheckState::Downloading(_) | UpdateCheckState::Installing(_)
        ) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.update_cancel = Arc::clone(&cancel);
        if let Ok(mut guard) = self.update_progress.lock() {
            *guard = None;
        }
        self.update_state = UpdateCheckState::Downloading(info.clone());
        cx.notify();

        let progress = Arc::clone(&self.update_progress);
        let progress_for_task = Arc::clone(&progress);
        let tag = info.tag_name.clone();
        let info_for_task = info.clone();

        // Lightweight UI poller: repaints the progress readout while downloading.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        let active = matches!(view.update_state, UpdateCheckState::Downloading(_));
                        if active {
                            cx.notify();
                        }
                        active
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    download_update(
                        "hengistchan/captr",
                        &tag,
                        &mut |p| {
                            if let Ok(mut guard) = progress_for_task.lock() {
                                *guard = Some(p);
                            }
                        },
                        &cancel,
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(staged) => {
                    view.update_state = UpdateCheckState::Installing(info_for_task.clone());
                    cx.notify();
                    match install_update(&staged) {
                        Ok(()) => cx.quit(),
                        Err(err) => {
                            view.update_state =
                                UpdateCheckState::InstallFailed(info_for_task, err.to_string());
                            cx.notify();
                        }
                    }
                }
                Err(err) => {
                    view.update_state =
                        UpdateCheckState::InstallFailed(info_for_task, err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn cancel_update_install(&mut self, cx: &mut Context<Self>) {
        self.update_cancel.store(true, Ordering::Relaxed);
        if let UpdateCheckState::Downloading(info) = &self.update_state {
            self.update_state = UpdateCheckState::Available(info.clone());
        }
        cx.notify();
    }

    fn reset_permission_records(&mut self, cx: &mut Context<Self>) {
        let lang = resolve_language(self.settings.get().language);
        let t = strings(lang);
        match self.services.permissions.reset_permission_records() {
            Ok(()) => self.status_note = Some(t.perm_reset_done.to_string()),
            Err(err) => self.status_note = Some(format!("{}: {err}", t.perm_reset_failed)),
        }
        self.refresh_permission_statuses();
        cx.notify();
    }

    fn restart_app(&mut self, cx: &mut Context<Self>) {
        match relaunch_app() {
            Ok(()) => cx.quit(),
            Err(_) => {
                let lang = resolve_language(self.settings.get().language);
                self.status_note = Some(strings(lang).restart_unavailable.to_string());
                cx.notify();
            }
        }
    }

    /// Moves keyboard focus and selection across the top Preferences tab bar
    /// (`Left` / `Right` / `Home` / `End` composite navigation).
    fn navigate_tab_by_key(
        &mut self,
        current_ix: usize,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        const TABS: [PreferencesTab; 4] = [
            PreferencesTab::General,
            PreferencesTab::Toolbar,
            PreferencesTab::Permissions,
            PreferencesTab::Shortcuts,
        ];
        let next_ix = match key {
            "left" => (current_ix + TABS.len() - 1) % TABS.len(),
            "right" => (current_ix + 1) % TABS.len(),
            "home" => 0,
            "end" => TABS.len() - 1,
            "enter" | "space" => current_ix,
            _ => return false,
        };
        self.tab_focus_handles[next_ix].focus(window, cx);
        self.select_tab(TABS[next_ix], cx);
        true
    }
    /// Returns the currently active [`PreferencesTab`].
    #[must_use]
    pub const fn active_tab(&self) -> PreferencesTab {
        self.active_tab
    }

    /// Switches the active toolbar tab.
    pub fn select_tab(&mut self, tab: PreferencesTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            if self.recording_target.take().is_some() {
                let _ = self.services.overlay.set_hotkeys_suspended(false);
            }
            self.active_tab = tab;
            self.status_note = None;
            if tab == PreferencesTab::Permissions {
                self.refresh_permission_statuses();
            }
            cx.notify();
        }
    }

    fn start_recording_hotkey(
        &mut self,
        target: HotkeyTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording_target == Some(target) {
            self.cancel_recording_hotkey(cx);
            return;
        }
        self.recording_target = Some(target);
        self.status_note = None;
        let _ = self.services.overlay.set_hotkeys_suspended(true);
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn cancel_recording_hotkey(&mut self, cx: &mut Context<Self>) {
        if self.recording_target.take().is_some() {
            let _ = self.services.overlay.set_hotkeys_suspended(false);
            cx.notify();
        }
    }

    fn apply_hotkey(&mut self, target: HotkeyTarget, hotkey: Hotkey, cx: &mut Context<Self>) {
        let current = self.settings.get();
        let lang = resolve_language(current.language);
        let label = hotkey.display_label();
        let other = match target {
            HotkeyTarget::Capture => current.record_hotkey,
            HotkeyTarget::Record => current.capture_hotkey,
        };
        if hotkey == other {
            self.status_note = Some(fmt_hotkey_conflict(lang, &label));
            cx.notify();
            return;
        }

        let result = match target {
            HotkeyTarget::Capture => self.services.overlay.set_capture_hotkey(hotkey),
            HotkeyTarget::Record => self.services.overlay.set_record_hotkey(hotkey),
        };
        self.recording_target = None;
        let _ = self.services.overlay.set_hotkeys_suspended(false);

        match result {
            Ok(()) => {
                self.settings.update(|s| match target {
                    HotkeyTarget::Capture => s.capture_hotkey = hotkey,
                    HotkeyTarget::Record => s.record_hotkey = hotkey,
                });
                self.status_note = Some(match target {
                    HotkeyTarget::Capture => fmt_hotkey_updated(lang, &label),
                    HotkeyTarget::Record => fmt_record_hotkey_updated(lang, &label),
                });
            }
            Err(err) => {
                tracing::warn!(error = %err, hotkey = %label, "failed to register custom hotkey");
                self.status_note = Some(fmt_hotkey_failed(lang, &label));
            }
        }
        cx.notify();
    }

    fn reset_hotkey(&mut self, target: HotkeyTarget, cx: &mut Context<Self>) {
        let default = match target {
            HotkeyTarget::Capture => Hotkey::DEFAULT_CAPTURE,
            HotkeyTarget::Record => Hotkey::DEFAULT_RECORD,
        };
        self.apply_hotkey(target, default, cx);
    }

    fn select_save_location(&mut self, loc: SaveLocation, cx: &mut Context<Self>) {
        let lang = resolve_language(self.settings.get().language);
        self.settings.update(|s| {
            s.save_location = loc;
            s.custom_save_dir = None;
        });
        let display = format!("~/{}", loc.home_subdir());
        self.status_note = Some(fmt_save_updated(lang, &display));
        cx.notify();
    }

    fn choose_custom_save_dir(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let raw = chosen.to_string_lossy().to_string();
            let _ = this.update(cx, |view, cx| {
                let lang = resolve_language(view.settings.get().language);
                view.settings.update(|s| {
                    s.custom_save_dir = Some(raw.clone());
                });
                let display = shorten_home_path(&raw);
                view.status_note = Some(fmt_save_updated(lang, &display));
                cx.notify();
            });
        })
        .detach();
    }

    fn select_theme(&mut self, pref: ThemePreference, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.update(|s| s.theme = pref);
        apply_theme_preference(pref, Some(window), cx);
        cx.notify();
    }

    fn select_language(
        &mut self,
        pref: LanguagePreference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.update(|s| s.language = pref);
        let resolved = resolve_language(pref);
        let _ = self.services.overlay.set_shell_language(resolved);
        window.set_window_title(strings(resolved).prefs_window_title);
        self.status_note = None;
        cx.notify();
    }

    fn toggle_ui_element_snap(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let t = strings(resolve_language(self.settings.get().language));
        self.settings.update(|s| s.ui_element_snap = enabled);
        if enabled && self.services.permissions.accessibility_status() != PermissionStatus::Granted
        {
            self.status_note = Some(t.note_ax_needed.to_string());
        } else {
            self.status_note = Some(
                if enabled {
                    t.note_ui_snap_on
                } else {
                    t.note_ui_snap_off
                }
                .to_string(),
            );
        }
        cx.notify();
    }

    fn toggle_toolbar_tool(&mut self, tool: ToolbarToolId, cx: &mut Context<Self>) {
        self.settings.update(|s| s.toolbar.toggle(tool));
        cx.notify();
    }

    fn move_toolbar_tool_up(&mut self, tool: ToolbarToolId, cx: &mut Context<Self>) {
        self.settings.update(|s| {
            s.toolbar.move_up(tool);
        });
        cx.notify();
    }

    fn move_toolbar_tool_down(&mut self, tool: ToolbarToolId, cx: &mut Context<Self>) {
        self.settings.update(|s| {
            s.toolbar.move_down(tool);
        });
        cx.notify();
    }

    fn reset_toolbar_tools(&mut self, cx: &mut Context<Self>) {
        self.settings.update(|s| s.toolbar.reset());
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.recording_target {
            let key = event.keystroke.key.as_str();
            let mods = HotkeyModifiers {
                cmd: event.keystroke.modifiers.platform,
                ctrl: event.keystroke.modifiers.control,
                alt: event.keystroke.modifiers.alt,
                shift: event.keystroke.modifiers.shift,
            };
            if key == "escape" && mods.is_empty() {
                self.cancel_recording_hotkey(cx);
                cx.stop_propagation();
                return;
            }
            if matches!(
                key,
                "shift"
                    | "control"
                    | "alt"
                    | "platform"
                    | "meta"
                    | "command"
                    | "option"
                    | "capslock"
                    | "fn"
            ) {
                cx.stop_propagation();
                return;
            }
            let lang = resolve_language(self.settings.get().language);
            let t = strings(lang);
            let Some(parsed_key) = HotkeyKey::from_token(key) else {
                self.status_note = Some(t.hotkey_unsupported_key.to_string());
                cx.stop_propagation();
                cx.notify();
                return;
            };
            let hotkey = Hotkey::new(mods, parsed_key);
            if !hotkey.is_valid() {
                self.status_note = Some(t.hotkey_need_modifier.to_string());
                cx.stop_propagation();
                cx.notify();
                return;
            }
            cx.stop_propagation();
            self.apply_hotkey(target, hotkey, cx);
            return;
        }

        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;
        if key == "escape" || (cmd && key == "w") {
            window.remove_window();
            return;
        }
        if cmd {
            match key {
                "1" => self.select_tab(PreferencesTab::General, cx),
                "2" => self.select_tab(PreferencesTab::Toolbar, cx),
                "3" => self.select_tab(PreferencesTab::Permissions, cx),
                "4" => self.select_tab(PreferencesTab::Shortcuts, cx),
                _ => {}
            }
        }
    }
}

impl Focusable for PreferencesView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PreferencesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rev = self.settings.revision();
        if rev != self.cached_settings_rev {
            self.cached_settings = self.settings.get();
            self.cached_settings_rev = rev;
        }
        let lang = resolve_language(self.cached_settings.language);
        let t = strings(lang);
        let theme = cx.theme();

        // Top macOS toolbar: centered window title + centered icon-above-label tabs.
        let toolbar = div()
            .flex_shrink_0()
            .w_full()
            .bg(theme.title_bar)
            .py_2p5()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme.title_bar_border)
            .child(
                div()
                    .text_sm()
                    .text_color(theme.foreground)
                    .child(t.prefs_window_title),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(toolbar_tab(
                        TabButtonSpec {
                            id: "tab-general",
                            icon_path: "icons/sliders-horizontal.svg",
                            label: t.nav_general,
                            active: self.active_tab == PreferencesTab::General,
                            focus_handle: &self.tab_focus_handles[0],
                        },
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::General, cx);
                        }),
                        cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if this.navigate_tab_by_key(0, event.keystroke.key.as_str(), window, cx)
                            {
                                cx.stop_propagation();
                            }
                        }),
                    ))
                    .child(toolbar_tab(
                        TabButtonSpec {
                            id: "tab-toolbar",
                            icon_path: "icons/paintbrush.svg",
                            label: t.nav_toolbar,
                            active: self.active_tab == PreferencesTab::Toolbar,
                            focus_handle: &self.tab_focus_handles[1],
                        },
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::Toolbar, cx);
                        }),
                        cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if this.navigate_tab_by_key(1, event.keystroke.key.as_str(), window, cx)
                            {
                                cx.stop_propagation();
                            }
                        }),
                    ))
                    .child(toolbar_tab(
                        TabButtonSpec {
                            id: "tab-permissions",
                            icon_path: "icons/shield-check.svg",
                            label: t.nav_permissions,
                            active: self.active_tab == PreferencesTab::Permissions,
                            focus_handle: &self.tab_focus_handles[2],
                        },
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::Permissions, cx);
                        }),
                        cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if this.navigate_tab_by_key(2, event.keystroke.key.as_str(), window, cx)
                            {
                                cx.stop_propagation();
                            }
                        }),
                    ))
                    .child(toolbar_tab(
                        TabButtonSpec {
                            id: "tab-shortcuts",
                            icon_path: "icons/keyboard.svg",
                            label: t.nav_shortcuts,
                            active: self.active_tab == PreferencesTab::Shortcuts,
                            focus_handle: &self.tab_focus_handles[3],
                        },
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::Shortcuts, cx);
                        }),
                        cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if this.navigate_tab_by_key(3, event.keystroke.key.as_str(), window, cx)
                            {
                                cx.stop_propagation();
                            }
                        }),
                    )),
            );

        let tab_content = match self.active_tab {
            PreferencesTab::General => {
                div().child(self.render_general_tab(&self.cached_settings, lang, t, cx))
            }
            PreferencesTab::Toolbar => {
                div().child(self.render_toolbar_tab(&self.cached_settings, t, cx))
            }
            PreferencesTab::Permissions => {
                div().child(self.render_permissions_tab(&self.cached_settings, t, cx))
            }
            PreferencesTab::Shortcuts => div().child(self.render_shortcuts_tab(t, cx)),
        };

        let body = div()
            .id(("prefs-body-scroll", self.active_tab as usize))
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .child(
                div()
                    .w_full()
                    .px_6()
                    .py_4()
                    .flex()
                    .flex_col()
                    .child(tab_content),
            );

        // Minimal macOS-native footer status bar: optional left note + bottom-right version & truth-reflective update status.
        let mut version_status = div()
            .flex()
            .items_center()
            .gap_1p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!("v{}", env!("CARGO_PKG_VERSION")));
        match &self.update_state {
            UpdateCheckState::Idle
            | UpdateCheckState::Failed(_)
            | UpdateCheckState::InstallFailed(..) => {}
            UpdateCheckState::Downloading(_) => {
                version_status = version_status.child("·").child(t.updates_downloading);
            }
            UpdateCheckState::Installing(_) => {
                version_status = version_status.child("·").child(t.updates_installing);
            }
            UpdateCheckState::Checking => {
                version_status = version_status.child("·").child(t.updates_checking);
            }
            UpdateCheckState::UpToDate => {
                version_status = version_status
                    .child(
                        svg()
                            .path("icons/circle-check.svg")
                            .size_3()
                            .text_color(theme.success),
                    )
                    .child(t.status_up_to_date);
            }
            UpdateCheckState::Available(info) => {
                version_status = version_status.child(
                    div()
                        .text_color(theme.info)
                        .child(fmt_update_available(lang, &info.tag_name)),
                );
            }
        }

        let footer = div()
            .flex_shrink_0()
            .w_full()
            .px_4()
            .py_2()
            .border_t_1()
            .border_color(theme.title_bar_border)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.status_note.clone().unwrap_or_default()),
            )
            .child(version_status);

        div()
            .id("captr-preferences-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(toolbar)
            .child(body)
            .child(footer)
    }
}
