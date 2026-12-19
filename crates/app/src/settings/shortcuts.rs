//! Visual keycap reference tab for Capture Overlay and Smart Pin shortcuts.

use apus_core::settings::ThemePreference;
use nsh_core::prelude::{
    AnyElement, IntoElement, ParentElement, ReadSignal, Styled, dynamic, px, text, view,
};

use crate::i18n::{resolve_language, strings};

use super::state::PrefsState;
use super::ui::{PrefsPalette, keycap};

/// Renders the two-column Shortcuts reference tab reactively.
pub(crate) fn render_shortcuts_tab(state: PrefsState) -> AnyElement {
    let settings_sig = state.bridge.settings_signal();
    let theme_sig = state.bridge.theme_pref_signal();

    dynamic(move || {
        let lang = resolve_language(settings_sig.get().language);
        let t = strings(lang);

        view()
            .w_full()
            .flex_row()
            .gap(px(24.0))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        text(t.shortcuts_capture_group)
                            .text_xs()
                            .pb(px(2.0))
                            .text_color(move || {
                                PrefsPalette::resolve(theme_sig.get()).muted_foreground
                            }),
                    )
                    .child(shortcut_item(t.sc_ocr, &["O"], theme_sig))
                    .child(shortcut_item(t.sc_pin, &["P"], theme_sig))
                    .child(shortcut_item(t.tip_scroll, &["G"], theme_sig))
                    .child(shortcut_item(t.sc_color, &["C"], theme_sig))
                    .child(shortcut_item(t.sc_copy, &["⌘", "C"], theme_sig))
                    .child(shortcut_item(t.sc_save, &["⌘", "S"], theme_sig))
                    .child(shortcut_item(
                        t.sc_tools,
                        &["V/R/E/L/A", "D/H/M/S/N/T"],
                        theme_sig,
                    ))
                    .child(shortcut_item(t.sc_undo, &["⌘", "Z / ⇧⌘Z"], theme_sig))
                    .child(shortcut_item(t.sc_exit, &["Esc"], theme_sig)),
            )
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        text(t.shortcuts_pin_group)
                            .text_xs()
                            .pb(px(2.0))
                            .text_color(move || {
                                PrefsPalette::resolve(theme_sig.get()).muted_foreground
                            }),
                    )
                    .child(shortcut_item(t.sc_pin_zoom, &["Scroll / - +"], theme_sig))
                    .child(shortcut_item(
                        t.sc_pin_opacity,
                        &["⌘Scroll / [ ]"],
                        theme_sig,
                    ))
                    .child(shortcut_item(t.sc_pin_reset, &["0"], theme_sig))
                    .child(shortcut_item(t.sc_save, &["⌘", "S"], theme_sig))
                    .child(shortcut_item(
                        t.sc_pin_menu,
                        &[t.key_right_click],
                        theme_sig,
                    ))
                    .child(shortcut_item(t.sc_exit, &["Esc"], theme_sig)),
            )
            .into_element()
    })
}

fn shortcut_item(
    label: &'static str,
    keys: &[&'static str],
    theme_sig: ReadSignal<ThemePreference>,
) -> AnyElement {
    let mut keycaps = view().flex_row().items_center().gap(px(4.0));
    for &key in keys {
        keycaps = keycaps.child(keycap(key, theme_sig));
    }

    view()
        .w_full()
        .py(px(2.0))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            text(label)
                .text_xs()
                .text_color(move || PrefsPalette::resolve(theme_sig.get()).foreground),
        )
        .child(keycaps)
        .into_element()
}
