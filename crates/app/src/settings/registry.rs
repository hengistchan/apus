//! Single-instance window registry for the Preferences window.

use std::sync::{Arc, Mutex};

use captr_platform::PlatformServices;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, TitlebarOptions, WeakEntity, WindowBounds,
    WindowOptions, point, px, size,
};

use crate::i18n::{resolve_language, strings};

use super::{PreferencesTab, PreferencesView, SharedSettings, apply_theme_preference};

type PreferencesWindowSlot = Option<(AnyWindowHandle, WeakEntity<PreferencesView>)>;

/// Ensures at most one Preferences window is open at a time.
#[derive(Clone, Default)]
pub struct PreferencesWindowRegistry {
    handle: Arc<Mutex<PreferencesWindowSlot>>,
}

impl PreferencesWindowRegistry {
    /// Opens the Preferences window or focuses the existing one.
    pub fn open_or_focus(
        &self,
        settings: SharedSettings,
        services: PlatformServices,
        cx: &mut App,
    ) {
        self.open_inner(settings, services, false, cx);
    }

    /// Opens or focuses the Preferences window and immediately checks GitHub
    /// Releases for a newer version.
    pub fn open_and_check_updates(
        &self,
        settings: SharedSettings,
        services: PlatformServices,
        cx: &mut App,
    ) {
        self.open_inner(settings, services, true, cx);
    }

    fn open_inner(
        &self,
        settings: SharedSettings,
        services: PlatformServices,
        trigger_update_check: bool,
        cx: &mut App,
    ) {
        let existing = self.handle.lock().ok().and_then(|g| g.clone());
        if let Some((window_handle, weak_view)) = existing {
            if let Some(view) = weak_view.upgrade()
                && window_handle
                    .update(cx, |_, window, cx| {
                        // Menu-bar (Accessory) apps stay behind the frontmost app
                        // unless the process is activated. `makeKeyAndOrderFront`
                        // alone does not raise an already-open Preferences window.
                        cx.activate(true);
                        window.activate_window();
                        if trigger_update_check {
                            view.update(cx, |prefs, cx| {
                                prefs.active_tab = PreferencesTab::General;
                                prefs.trigger_update_check(cx);
                            });
                        }
                    })
                    .is_ok()
            {
                return;
            }
            self.clear();
        }

        let lang = resolve_language(settings.get().language);
        let t = strings(lang);
        let reg = self.clone();
        // Window dimensions and traffic-light coordinates are platform window boundaries.
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(640.0), px(576.0)),
                cx,
            ))),
            window_min_size: Some(size(px(580.0), px(480.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(t.prefs_window_title.into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.0), px(12.0))),
            }),
            focus: true,
            show: true,
            is_resizable: true,
            is_minimizable: true,
            ..WindowOptions::default()
        };

        match gpui_kit::open_window(options, cx, |window, cx| {
            apply_theme_preference(settings.get().theme, Some(window), cx);
            cx.new(|cx| {
                let mut view = PreferencesView::new(settings, services, reg.clone(), window, cx);
                if trigger_update_check {
                    view.trigger_update_check(cx);
                }
                view
            })
        }) {
            Ok((handle, view)) => {
                if let Ok(mut guard) = self.handle.lock() {
                    *guard = Some((handle, view.downgrade()));
                }
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to open Preferences window");
            }
        }
    }

    pub(super) fn clear(&self) {
        if let Ok(mut guard) = self.handle.lock() {
            *guard = None;
        }
    }
}
