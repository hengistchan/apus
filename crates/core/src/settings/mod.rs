//! Pure-Rust application settings model, customizable global hotkeys, and
//! resilient config serialization.

use crate::annotation::{
    AnnotationStyle, AnnotationTool, MosaicDrawMode, MosaicStyle, ShapeFillMode,
};
use crate::image::RgbaColor;

mod hotkey;

pub use hotkey::{Hotkey, HotkeyKey, HotkeyModifiers};

/// Color profile used when capturing and exporting PNG screenshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureColorProfile {
    /// Standard sRGB IEC61966-2.1 (best cross-device compatibility).
    #[default]
    Srgb,
    /// Wide-gamut Display P3 with embedded ICC profile.
    DisplayP3,
}

impl CaptureColorProfile {
    /// Returns all color profiles in display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[Self::Srgb, Self::DisplayP3]
    }

    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Srgb => "srgb",
            Self::DisplayP3 => "display-p3",
        }
    }

    /// Parses a color profile from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "srgb" => Some(Self::Srgb),
            "display-p3" | "display_p3" | "p3" => Some(Self::DisplayP3),
            _ => None,
        }
    }
}

/// Appearance theme preference for Apus's outer chrome (Preferences window).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePreference {
    /// Follow the operating system appearance.
    System,
    /// Always use dark appearance.
    #[default]
    Dark,
    /// Always use light appearance.
    Light,
}

impl ThemePreference {
    /// Returns all theme preferences in display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[Self::Dark, Self::Light, Self::System]
    }

    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    /// Parses a theme preference from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }

    /// Human-readable label shown in Preferences.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }
}

/// Default destination folder when saving screenshots via `Save` / `Cmd+S`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SaveLocation {
    /// `~/Desktop`
    #[default]
    Desktop,
    /// `~/Pictures`
    Pictures,
    /// `~/Downloads`
    Downloads,
}

impl SaveLocation {
    /// Returns all save locations in display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[Self::Desktop, Self::Pictures, Self::Downloads]
    }

    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Pictures => "pictures",
            Self::Downloads => "downloads",
        }
    }

    /// Parses a save location from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "desktop" => Some(Self::Desktop),
            "pictures" => Some(Self::Pictures),
            "downloads" => Some(Self::Downloads),
            _ => None,
        }
    }

    /// Directory name relative to the user's home directory.
    #[must_use]
    pub const fn home_subdir(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Pictures => "Pictures",
            Self::Downloads => "Downloads",
        }
    }

    /// Human-readable label shown in Preferences.
    #[must_use]
    pub const fn label(self) -> &'static str {
        self.home_subdir()
    }
}

/// UI language preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LanguagePreference {
    /// Follow the operating system locale (`LANG` / `LC_ALL`).
    #[default]
    System,
    /// English.
    English,
    /// Simplified Chinese (`简体中文`).
    SimplifiedChinese,
}

/// Concrete resolved UI language used for string lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResolvedLanguage {
    /// English.
    #[default]
    En,
    /// Simplified Chinese.
    ZhCn,
}

impl LanguagePreference {
    /// Returns all language preferences in display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[Self::System, Self::English, Self::SimplifiedChinese]
    }

    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::English => "en",
            Self::SimplifiedChinese => "zh-cn",
        }
    }

    /// Parses a language preference from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "en" | "en-us" | "english" => Some(Self::English),
            "zh" | "zh-cn" | "zh_cn" | "zh-hans" => Some(Self::SimplifiedChinese),
            _ => None,
        }
    }

    /// Resolves this preference into a concrete [`ResolvedLanguage`] using an
    /// optional OS locale string (e.g. `"zh_CN.UTF-8"` or `"en_US.UTF-8"`).
    #[must_use]
    pub fn resolve_with_locale(self, locale: Option<&str>) -> ResolvedLanguage {
        match self {
            Self::English => ResolvedLanguage::En,
            Self::SimplifiedChinese => ResolvedLanguage::ZhCn,
            Self::System => {
                if locale.is_some_and(|loc| loc.trim().to_ascii_lowercase().starts_with("zh")) {
                    ResolvedLanguage::ZhCn
                } else {
                    ResolvedLanguage::En
                }
            }
        }
    }
}

/// Persisted Apus user preferences.
#[derive(Debug, Clone, PartialEq)]
pub struct AppSettings {
    /// Global shortcut used to trigger capture.
    pub capture_hotkey: Hotkey,
    /// Global shortcut used to trigger screen recording.
    pub record_hotkey: Hotkey,
    /// Default preset directory when saving PNG screenshots.
    pub save_location: SaveLocation,
    /// Optional user-chosen custom directory path overriding [`Self::save_location`].
    pub custom_save_dir: Option<String>,
    /// Appearance theme for Preferences chrome.
    pub theme: ThemePreference,
    /// UI display language.
    pub language: LanguagePreference,
    /// Color profile used when capturing and exporting PNG screenshots.
    pub color_profile: CaptureColorProfile,
    /// Progressive opt-in for `AXUIElement` UI-element Smart Snap.
    pub ui_element_snap: bool,
    /// Opt-in/out switch for anonymous crash & error diagnostics (Sentry).
    /// Zero screenshots, OCR text, window titles, or personal paths are ever sent.
    pub diagnostics_enabled: bool,
    /// Persisted annotation style (color, stroke width, mosaic mode/size).
    pub annotation_style: AnnotationStyle,
    /// Ordered list of visible annotation tools in the inline capture toolbar.
    pub toolbar: ToolbarConfig,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            capture_hotkey: Hotkey::DEFAULT_CAPTURE,
            record_hotkey: Hotkey::DEFAULT_RECORD,
            save_location: SaveLocation::default(),
            custom_save_dir: None,
            theme: ThemePreference::default(),
            language: LanguagePreference::default(),
            color_profile: CaptureColorProfile::default(),
            ui_element_snap: false,
            diagnostics_enabled: true,
            annotation_style: AnnotationStyle::default(),
            toolbar: ToolbarConfig::default(),
        }
    }
}

/// Customizable annotation tool slot in the inline capture toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolbarToolId {
    Rectangle,
    Ellipse,
    Line,
    Arrow,
    Pen,
    Highlighter,
    Mosaic,
    Spotlight,
    Numbered,
    Text,
}

impl ToolbarToolId {
    /// Returns all customizable annotation tools in default toolbar order.
    #[must_use]
    pub const fn all() -> [Self; 10] {
        [
            Self::Rectangle,
            Self::Ellipse,
            Self::Line,
            Self::Arrow,
            Self::Pen,
            Self::Highlighter,
            Self::Mosaic,
            Self::Spotlight,
            Self::Numbered,
            Self::Text,
        ]
    }

    /// Returns the stable config identifier for this tool.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Rectangle => "rect",
            Self::Ellipse => "ellipse",
            Self::Line => "line",
            Self::Arrow => "arrow",
            Self::Pen => "pen",
            Self::Highlighter => "highlighter",
            Self::Mosaic => "mosaic",
            Self::Spotlight => "spotlight",
            Self::Numbered => "numbered",
            Self::Text => "text",
        }
    }

    /// Parses a tool identifier from persisted configuration.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "rect" | "rectangle" => Some(Self::Rectangle),
            "ellipse" => Some(Self::Ellipse),
            "line" => Some(Self::Line),
            "arrow" => Some(Self::Arrow),
            "pen" => Some(Self::Pen),
            "highlighter" => Some(Self::Highlighter),
            "mosaic" => Some(Self::Mosaic),
            "spotlight" => Some(Self::Spotlight),
            "numbered" => Some(Self::Numbered),
            "text" => Some(Self::Text),
            _ => None,
        }
    }

    /// Maps this toolbar slot to its [`AnnotationTool`].
    #[must_use]
    pub const fn to_annotation_tool(self) -> AnnotationTool {
        match self {
            Self::Rectangle => AnnotationTool::Rectangle,
            Self::Ellipse => AnnotationTool::Ellipse,
            Self::Line => AnnotationTool::Line,
            Self::Arrow => AnnotationTool::Arrow,
            Self::Pen => AnnotationTool::Pen,
            Self::Highlighter => AnnotationTool::Highlighter,
            Self::Mosaic => AnnotationTool::Mosaic,
            Self::Spotlight => AnnotationTool::Spotlight,
            Self::Numbered => AnnotationTool::Numbered,
            Self::Text => AnnotationTool::Text,
        }
    }
}

/// Ordered visibility configuration for the inline capture toolbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolbarConfig {
    /// Ordered list of visible annotation tools.
    pub visible_tools: Vec<ToolbarToolId>,
}

impl Default for ToolbarConfig {
    fn default() -> Self {
        Self {
            visible_tools: ToolbarToolId::all().to_vec(),
        }
    }
}

impl ToolbarConfig {
    /// Returns `true` if `tool` is currently shown in the inline toolbar.
    #[must_use]
    pub fn is_visible(&self, tool: ToolbarToolId) -> bool {
        self.visible_tools.contains(&tool)
    }

    /// Toggles visibility of `tool` (appends to the end when re-enabled).
    pub fn toggle(&mut self, tool: ToolbarToolId) {
        if let Some(pos) = self.visible_tools.iter().position(|&t| t == tool) {
            self.visible_tools.remove(pos);
        } else {
            self.visible_tools.push(tool);
        }
    }

    /// Moves a visible `tool` one slot earlier in the toolbar.
    pub fn move_up(&mut self, tool: ToolbarToolId) -> bool {
        let Some(pos) = self.visible_tools.iter().position(|&t| t == tool) else {
            return false;
        };
        if pos == 0 {
            return false;
        }
        self.visible_tools.swap(pos - 1, pos);
        true
    }

    /// Moves a visible `tool` one slot later in the toolbar.
    pub fn move_down(&mut self, tool: ToolbarToolId) -> bool {
        let Some(pos) = self.visible_tools.iter().position(|&t| t == tool) else {
            return false;
        };
        if pos + 1 >= self.visible_tools.len() {
            return false;
        }
        self.visible_tools.swap(pos, pos + 1);
        true
    }

    /// Restores all default tools in their canonical order.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Serializes `visible_tools` as a comma-separated string (`"none"` if empty).
    #[must_use]
    pub fn to_config_value(&self) -> String {
        if self.visible_tools.is_empty() {
            return "none".to_string();
        }
        self.visible_tools
            .iter()
            .map(|t| t.id())
            .collect::<Vec<_>>()
            .join(",")
    }

    /// Parses `visible_tools` from a comma-separated config string, deduplicating entries.
    #[must_use]
    pub fn from_config_value(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("none") {
            return Self {
                visible_tools: Vec::new(),
            };
        }
        let mut visible = Vec::new();
        for part in trimmed.split(',') {
            if let Some(id) = ToolbarToolId::from_id(part)
                && !visible.contains(&id)
            {
                visible.push(id);
            }
        }
        if visible.is_empty() {
            Self::default()
        } else {
            Self {
                visible_tools: visible,
            }
        }
    }
}

impl AppSettings {
    /// Serializes settings into a human-readable `key=value` config string.
    #[must_use]
    pub fn to_config_string(&self) -> String {
        let mut out = format!(
            "# Apus user settings\ncapture_hotkey={}\nrecord_hotkey={}\nsave_location={}\ntheme={}\nlanguage={}\ncolor_profile={}\nui_element_snap={}\ndiagnostics_enabled={}\nannotation_color={}\nannotation_stroke_width={}\nannotation_fill_mode={}\nhighlighter_width={}\nannotation_font_size={}\nmosaic_style={}\nmosaic_draw_mode={}\nmosaic_block_size={}\nmosaic_brush_radius={}\nspotlight_dim={}\ntoolbar_tools={}\n",
            self.capture_hotkey.id(),
            self.record_hotkey.id(),
            self.save_location.id(),
            self.theme.id(),
            self.language.id(),
            self.color_profile.id(),
            self.ui_element_snap,
            self.diagnostics_enabled,
            self.annotation_style.color.to_hex(),
            self.annotation_style.stroke_width,
            self.annotation_style.fill_mode.id(),
            self.annotation_style.highlighter_width,
            self.annotation_style.font_size,
            self.annotation_style.mosaic_style.id(),
            self.annotation_style.mosaic_draw_mode.id(),
            self.annotation_style.mosaic_block_size,
            self.annotation_style.brush_radius,
            self.annotation_style.spotlight_dim,
            self.toolbar.to_config_value(),
        );
        if let Some(dir) = &self.custom_save_dir
            && !dir.trim().is_empty()
        {
            out.push_str("custom_save_dir=");
            out.push_str(dir.trim());
            out.push('\n');
        }
        out
    }

    /// Parses settings from a `key=value` config string, falling back to
    /// defaults for missing or unrecognized entries.
    #[must_use]
    pub fn from_config_string(input: &str) -> Self {
        let mut settings = Self::default();
        for raw_line in input.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            match key {
                "capture_hotkey" => {
                    if let Some(hotkey) = Hotkey::from_id(value) {
                        settings.capture_hotkey = hotkey;
                    }
                }
                "record_hotkey" => {
                    if let Some(hotkey) = Hotkey::from_id(value) {
                        settings.record_hotkey = hotkey;
                    }
                }
                "save_location" => {
                    if let Some(loc) = SaveLocation::from_id(value) {
                        settings.save_location = loc;
                    }
                }
                "custom_save_dir" => {
                    if !value.is_empty() {
                        settings.custom_save_dir = Some(value.to_string());
                    }
                }
                "theme" => {
                    if let Some(theme) = ThemePreference::from_id(value) {
                        settings.theme = theme;
                    }
                }
                "language" => {
                    if let Some(lang) = LanguagePreference::from_id(value) {
                        settings.language = lang;
                    }
                }
                "color_profile" => {
                    if let Some(profile) = CaptureColorProfile::from_id(value) {
                        settings.color_profile = profile;
                    }
                }
                "ui_element_snap" => {
                    if let Ok(flag) = value.parse::<bool>() {
                        settings.ui_element_snap = flag;
                    }
                }
                "diagnostics_enabled" => {
                    if let Ok(flag) = value.parse::<bool>() {
                        settings.diagnostics_enabled = flag;
                    }
                }
                "annotation_color" => {
                    if let Some(color) = RgbaColor::from_hex(value) {
                        settings.annotation_style.color = color;
                    }
                }
                "annotation_stroke_width" => {
                    if let Ok(width) = value.parse::<f64>()
                        && width.is_finite()
                        && (1.0..=20.0).contains(&width)
                    {
                        settings.annotation_style.stroke_width = width;
                    }
                }
                "annotation_fill_mode" => {
                    if let Some(mode) = ShapeFillMode::from_id(value) {
                        settings.annotation_style.fill_mode = mode;
                    }
                }
                "highlighter_width" => {
                    if let Ok(width) = value.parse::<f64>()
                        && width.is_finite()
                        && (4.0..=48.0).contains(&width)
                    {
                        settings.annotation_style.highlighter_width = width;
                    }
                }
                "annotation_font_size" => {
                    if let Ok(size) = value.parse::<f64>()
                        && size.is_finite()
                        && (8.0..=96.0).contains(&size)
                    {
                        settings.annotation_style.font_size = size;
                    }
                }
                "mosaic_style" => {
                    if let Some(style) = MosaicStyle::from_id(value) {
                        settings.annotation_style.mosaic_style = style;
                    }
                }
                "mosaic_draw_mode" => {
                    if let Some(mode) = MosaicDrawMode::from_id(value) {
                        settings.annotation_style.mosaic_draw_mode = mode;
                    }
                }
                "mosaic_block_size" => {
                    if let Ok(size) = value.parse::<u32>()
                        && (4..=64).contains(&size)
                    {
                        settings.annotation_style.mosaic_block_size = size;
                    }
                }
                "mosaic_brush_radius" => {
                    if let Ok(radius) = value.parse::<f64>()
                        && radius.is_finite()
                        && (4.0..=64.0).contains(&radius)
                    {
                        settings.annotation_style.brush_radius = radius;
                    }
                }
                "spotlight_dim" => {
                    if let Ok(dim) = value.parse::<f64>()
                        && dim.is_finite()
                        && (0.15..=0.85).contains(&dim)
                    {
                        settings.annotation_style.spotlight_dim = dim;
                    }
                }
                "toolbar_tools" => {
                    settings.toolbar = ToolbarConfig::from_config_value(value);
                }
                _ => {}
            }
        }
        settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_parsing_validation_and_labels() {
        assert_eq!(Hotkey::DEFAULT_CAPTURE.id(), "cmd+shift+x");
        assert_eq!(Hotkey::DEFAULT_CAPTURE.display_label(), "⌘⇧X");
        assert_eq!(Hotkey::DEFAULT_RECORD.id(), "cmd+shift+r");
        assert_eq!(Hotkey::DEFAULT_RECORD.display_label(), "⌘⇧R");

        // Legacy preset IDs round-trip identically.
        for legacy in [
            "cmd+shift+x",
            "cmd+shift+4",
            "cmd+shift+a",
            "alt+shift+x",
            "ctrl+shift+x",
            "cmd+shift+r",
            "cmd+shift+5",
            "alt+shift+r",
            "ctrl+shift+r",
        ] {
            let parsed = Hotkey::from_id(legacy).expect("legacy preset should parse");
            assert_eq!(parsed.id(), legacy);
        }

        // Function keys are valid bare or with modifiers.
        let f1 = Hotkey::from_id("f1").expect("bare F1 should be valid");
        assert_eq!(f1.display_label(), "F1");
        assert_eq!(f1.id(), "f1");

        let custom = Hotkey::from_id("Option+Control+Shift+S").expect("custom combo");
        assert_eq!(custom.id(), "ctrl+alt+shift+s");
        assert_eq!(custom.display_label(), "⌃⌥⇧S");

        // Shifted digit token normalizes to Digit4.
        assert_eq!(HotkeyKey::from_token("$"), Some(HotkeyKey::Digit4));

        // Bare non-function keys or Shift-only non-function keys are rejected.
        assert!(Hotkey::from_id("x").is_none());
        assert!(Hotkey::from_id("shift+x").is_none());
        assert!(Hotkey::from_id("cmd+").is_none());
        assert!(Hotkey::from_id("cmd+escape").is_none());
    }

    #[test]
    fn settings_round_trip_and_tolerant_parsing() {
        let original = AppSettings {
            capture_hotkey: Hotkey::from_id("cmd+shift+a").unwrap(),
            record_hotkey: Hotkey::from_id("alt+shift+r").unwrap(),
            save_location: SaveLocation::Pictures,
            custom_save_dir: Some("/Users/test/Screenshots".to_string()),
            theme: ThemePreference::Light,
            language: LanguagePreference::SimplifiedChinese,
            color_profile: CaptureColorProfile::DisplayP3,
            ui_element_snap: true,
            diagnostics_enabled: false,
            annotation_style: AnnotationStyle {
                color: RgbaColor::new(56, 189, 248, 255),
                stroke_width: 5.0,
                fill_mode: ShapeFillMode::Translucent,
                highlighter_width: 24.0,
                font_size: 26.0,
                mosaic_style: MosaicStyle::GaussianBlur,
                mosaic_draw_mode: MosaicDrawMode::Brush,
                mosaic_block_size: 20,
                brush_radius: 24.0,
                spotlight_dim: 0.70,
            },
            toolbar: ToolbarConfig {
                visible_tools: vec![
                    ToolbarToolId::Arrow,
                    ToolbarToolId::Rectangle,
                    ToolbarToolId::Text,
                ],
            },
        };
        let encoded = original.to_config_string();
        let decoded = AppSettings::from_config_string(&encoded);
        assert_eq!(decoded, original);

        assert_eq!(
            LanguagePreference::System.resolve_with_locale(Some("zh_CN.UTF-8")),
            ResolvedLanguage::ZhCn
        );
        assert_eq!(
            LanguagePreference::System.resolve_with_locale(Some("en_US.UTF-8")),
            ResolvedLanguage::En
        );

        // Corrupt / partial input gracefully falls back to defaults.
        let partial = AppSettings::from_config_string(
            "# comment\ncapture_hotkey=invalid\nui_element_snap=true\nannotation_color=not-a-color\nannotation_stroke_width=999\nunknown=123\n",
        );
        assert_eq!(partial.capture_hotkey, Hotkey::DEFAULT_CAPTURE);
        assert_eq!(partial.save_location, SaveLocation::Desktop);
        assert!(partial.ui_element_snap);
        assert_eq!(partial.annotation_style, AnnotationStyle::default());
    }

    #[test]
    fn toolbar_config_toggle_reorder_and_reset() {
        let mut cfg = ToolbarConfig::default();
        assert_eq!(cfg.visible_tools.len(), 10);
        assert!(cfg.move_up(ToolbarToolId::Ellipse));
        assert_eq!(cfg.visible_tools[0], ToolbarToolId::Ellipse);
        assert!(cfg.move_down(ToolbarToolId::Ellipse));
        assert_eq!(cfg.visible_tools[1], ToolbarToolId::Ellipse);

        cfg.toggle(ToolbarToolId::Line);
        assert!(!cfg.is_visible(ToolbarToolId::Line));
        cfg.toggle(ToolbarToolId::Line);
        assert!(cfg.is_visible(ToolbarToolId::Line));
        assert_eq!(cfg.visible_tools.last(), Some(&ToolbarToolId::Line));

        cfg.reset();
        assert_eq!(cfg, ToolbarConfig::default());
    }

    #[test]
    fn custom_save_dir_trims_and_ignores_blank_values() {
        let mut s = AppSettings {
            custom_save_dir: Some("   ".to_string()),
            ..AppSettings::default()
        };
        assert!(!s.to_config_string().contains("custom_save_dir="));

        s.custom_save_dir = Some("  /tmp/apus-shots  ".to_string());
        let encoded = s.to_config_string();
        let decoded = AppSettings::from_config_string(&encoded);
        assert_eq!(decoded.custom_save_dir.as_deref(), Some("/tmp/apus-shots"));
    }

    #[test]
    fn toolbar_config_deduplicates_and_ignores_unknown_ids() {
        let decoded = AppSettings::from_config_string(
            "toolbar_tools=arrow,unknown_tool,arrow,text,  rectangle  \n",
        );
        assert_eq!(
            decoded.toolbar.visible_tools,
            vec![
                ToolbarToolId::Arrow,
                ToolbarToolId::Text,
                ToolbarToolId::Rectangle,
            ]
        );
    }

    #[test]
    fn hotkey_rejects_unmodified_non_function_keys_and_parses_function_keys() {
        assert!(Hotkey::from_id("a").is_none());
        assert!(Hotkey::from_id("shift+a").is_none());
        assert!(Hotkey::from_id("cmd+a").is_some());
        let f12 = Hotkey::from_id("f12").expect("F12 without modifiers is valid");
        assert_eq!(f12.key, HotkeyKey::F12);
        assert_eq!(f12.display_label(), "F12");
    }
}
