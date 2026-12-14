//! Permissions, Toolbar, and Shortcuts tabs for [`PreferencesView`].

use captr_core::settings::{AppSettings, ToolbarToolId};
use captr_platform::PermissionStatus;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::component::{Disableable, Icon, Sizable};
use gpui_kit::{Context, InteractiveElement, IntoElement, ParentElement, Styled, div};

use crate::i18n::{Strings, resolve_language, strings};

use super::PreferencesView;
use super::widgets::{caption_text, form_row, shortcut_item, status_dot_row};

impl PreferencesView {
    pub(super) fn render_permissions_tab(
        &self,
        current: &AppSettings,
        t: &'static Strings,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let screen_ok = self.screen_recording_granted;
        let ax_ok = self.accessibility_granted;

        let mut col = div()
            .flex()
            .flex_col()
            .gap_5()
            .child(form_row(
                t.screen_recording,
                t.colon,
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(status_dot_row(
                                if screen_ok {
                                    t.badge_granted
                                } else {
                                    t.badge_required
                                },
                                screen_ok,
                                cx,
                            ))
                            .child(
                                Button::new("req-screen-recording")
                                    .small()
                                    .outline()
                                    .label(if screen_ok {
                                        t.btn_refresh
                                    } else {
                                        t.btn_grant
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.services.permissions.screen_recording_status()
                                            != PermissionStatus::Granted
                                        {
                                            let _ = this
                                                .services
                                                .permissions
                                                .request_screen_recording();
                                        }
                                        this.refresh_permission_statuses();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(caption_text(t.screen_recording_desc, cx)),
                cx,
            ))
            .child(form_row(
                t.ui_element_snap,
                t.colon,
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .child(
                                        Switch::new("toggle-ui-snap")
                                            .checked(current.ui_element_snap)
                                            .on_click(cx.listener(
                                                |this, checked: &bool, _, cx| {
                                                    this.toggle_ui_element_snap(*checked, cx);
                                                },
                                            )),
                                    )
                                    .child(status_dot_row(
                                        if ax_ok {
                                            t.badge_granted
                                        } else {
                                            t.badge_opt_in
                                        },
                                        ax_ok,
                                        cx,
                                    )),
                            )
                            .child(if current.ui_element_snap && !ax_ok {
                                div().child(
                                    Button::new("grant-ax")
                                        .small()
                                        .primary()
                                        .label(t.btn_grant_ax)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let t = strings(resolve_language(
                                                this.settings.get().language,
                                            ));
                                            let _ =
                                                this.services.permissions.request_accessibility();
                                            this.refresh_permission_statuses();
                                            this.status_note = Some(t.note_ax_prompted.to_string());
                                            cx.notify();
                                        })),
                                )
                            } else {
                                div()
                            }),
                    )
                    .child(caption_text(t.ui_element_snap_desc, cx)),
                cx,
            ));

        if current.ui_element_snap && !ax_ok {
            col = col.child(form_row(
                "",
                "",
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(t.ax_needed_hint),
                cx,
            ));
        }

        let needs_help = !screen_ok || (current.ui_element_snap && !ax_ok);
        if needs_help {
            col = col.child(form_row(
                "",
                "",
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t.perm_stale_hint),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("reset-permissions")
                                    .small()
                                    .outline()
                                    .label(t.btn_reset_permissions)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reset_permission_records(cx);
                                    })),
                            )
                            .child(
                                Button::new("restart-app")
                                    .small()
                                    .outline()
                                    .label(t.btn_restart_app)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.restart_app(cx);
                                    })),
                            ),
                    ),
                cx,
            ));
        }

        col
    }

    pub(super) fn render_toolbar_tab(
        &self,
        current: &AppSettings,
        t: &'static Strings,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let visible = &current.toolbar.visible_tools;
        let hidden: Vec<ToolbarToolId> = ToolbarToolId::all()
            .into_iter()
            .filter(|id| !visible.contains(id))
            .collect();

        let mut list = div().flex().flex_col().gap_1p5();
        for (idx, &tool) in visible.iter().enumerate() {
            let can_up = idx > 0;
            let can_down = idx + 1 < visible.len();
            let tool_key = tool as usize;
            list = list.child(
                div()
                    .id(("tb-row-vis", tool_key))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .bg(theme.muted)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                Switch::new(("tb-switch-vis", tool_key))
                                    .checked(true)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_toolbar_tool(tool, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.foreground)
                                    .child(t.toolbar_tool_label(tool)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new(("tb-up", tool_key))
                                    .xsmall()
                                    .ghost()
                                    .disabled(!can_up)
                                    .icon(Icon::empty().path("icons/chevron-up.svg"))
                                    .tooltip(t.tip_move_up)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.move_toolbar_tool_up(tool, cx);
                                    })),
                            )
                            .child(
                                Button::new(("tb-down", tool_key))
                                    .xsmall()
                                    .ghost()
                                    .disabled(!can_down)
                                    .icon(Icon::empty().path("icons/chevron-down.svg"))
                                    .tooltip(t.tip_move_down)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.move_toolbar_tool_down(tool, cx);
                                    })),
                            ),
                    ),
            );
        }

        for tool in hidden {
            let tool_key = tool as usize;
            list = list.child(
                div()
                    .id(("tb-row-hid", tool_key))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .bg(theme.muted)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                Switch::new(("tb-switch-hid", tool_key))
                                    .checked(false)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_toolbar_tool(tool, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(t.toolbar_tool_label(tool)),
                            ),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(caption_text(t.nav_toolbar_desc, cx))
                    .child(
                        Button::new("tb-reset-default")
                            .small()
                            .outline()
                            .label(t.btn_reset_default)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.reset_toolbar_tools(cx);
                            })),
                    ),
            )
            .child(list)
    }

    pub(super) fn render_shortcuts_tab(
        &self,
        t: &'static Strings,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .gap_6()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .pb_0p5()
                            .child(t.shortcuts_capture_group),
                    )
                    .child(shortcut_item(t.sc_ocr, &["O"], cx))
                    .child(shortcut_item(t.sc_pin, &["P"], cx))
                    .child(shortcut_item(t.tip_scroll, &["G"], cx))
                    .child(shortcut_item(t.sc_color, &["C"], cx))
                    .child(shortcut_item(t.sc_copy, &["⌘", "C"], cx))
                    .child(shortcut_item(t.sc_save, &["⌘", "S"], cx))
                    .child(shortcut_item(t.sc_tools, &["V/R/E/L/A", "D/H/M/S/N/T"], cx))
                    .child(shortcut_item(t.sc_undo, &["⌘", "Z / ⇧⌘Z"], cx))
                    .child(shortcut_item(t.sc_exit, &["Esc"], cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .pb_0p5()
                            .child(t.shortcuts_pin_group),
                    )
                    .child(shortcut_item(t.sc_pin_zoom, &["Scroll / - +"], cx))
                    .child(shortcut_item(t.sc_pin_opacity, &["⌘Scroll / [ ]"], cx))
                    .child(shortcut_item(t.sc_pin_reset, &["0"], cx))
                    .child(shortcut_item(t.sc_save, &["⌘", "S"], cx))
                    .child(shortcut_item(t.sc_pin_menu, &[t.key_right_click], cx))
                    .child(shortcut_item(t.sc_exit, &["Esc"], cx)),
            )
    }
}
