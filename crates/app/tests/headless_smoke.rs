//! Headless NSH UI smoke tests for `captr-app` using `nsh-testing`.
//!
//! Verifies that Captr's NSH components, reactive [`AppBridge`] signals, and
//! localized strings mount and render cleanly under `cargo test --workspace`
//! with zero GPU or display server required.

use captr_core::settings::{AppSettings, LanguagePreference};
use nsh_core::prelude::{Component, IntoElement, NoEvent, Scope};
use nsh_engine::EngineConfig;

use captr_app::bridge::AppBridge;
use captr_app::settings::preferences_content;

struct HeadlessPreferencesFixture;

impl Component for HeadlessPreferencesFixture {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let settings = AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        };
        let bridge = AppBridge::headless(settings);
        preferences_content(bridge)
    }
}

#[test]
fn headless_preferences_renders_localized_title() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        HeadlessPreferencesFixture,
    >()))?;

    app.wait_for("Captr Preferences")?;
    Ok(())
}
