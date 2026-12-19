//! Pure-Rust application settings model, customizable global hotkeys, and
//! resilient config serialization.

use crate::annotation::{
    AnnotationStyle, AnnotationTool, MosaicDrawMode, MosaicStyle, ShapeFillMode,
};
use crate::image::RgbaColor;

/// Modifier flags for a global [`Hotkey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct HotkeyModifiers {
    /// Command (`⌘`) on macOS / Super on Linux / Win on Windows.
    pub cmd: bool,
    /// Control (`⌃`).
    pub ctrl: bool,
    /// Option (`⌥`) on macOS / Alt on Windows & Linux.
    pub alt: bool,
    /// Shift (`⇧`).
    pub shift: bool,
}

impl HotkeyModifiers {
    /// No modifiers pressed.
    pub const NONE: Self = Self {
        cmd: false,
        ctrl: false,
        alt: false,
        shift: false,
    };

    /// `Cmd + Shift`.
    pub const CMD_SHIFT: Self = Self {
        cmd: true,
        ctrl: false,
        alt: false,
        shift: true,
    };

    /// Returns `true` when at least one non-Shift modifier (`Cmd`, `Ctrl`, or `Alt`) is set.
    #[must_use]
    pub const fn has_primary_modifier(self) -> bool {
        self.cmd || self.ctrl || self.alt
    }

    /// Returns `true` if no modifiers are set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        !(self.cmd || self.ctrl || self.alt || self.shift)
    }
}

/// Physical key supported by global [`Hotkey`] bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyKey {
    /// Letter `A`.
    A,
    /// Letter `B`.
    B,
    /// Letter `C`.
    C,
    /// Letter `D`.
    D,
    /// Letter `E`.
    E,
    /// Letter `F`.
    F,
    /// Letter `G`.
    G,
    /// Letter `H`.
    H,
    /// Letter `I`.
    I,
    /// Letter `J`.
    J,
    /// Letter `K`.
    K,
    /// Letter `L`.
    L,
    /// Letter `M`.
    M,
    /// Letter `N`.
    N,
    /// Letter `O`.
    O,
    /// Letter `P`.
    P,
    /// Letter `Q`.
    Q,
    /// Letter `R`.
    R,
    /// Letter `S`.
    S,
    /// Letter `T`.
    T,
    /// Letter `U`.
    U,
    /// Letter `V`.
    V,
    /// Letter `W`.
    W,
    /// Letter `X`.
    X,
    /// Letter `Y`.
    Y,
    /// Letter `Z`.
    Z,
    /// Digit `0`.
    Digit0,
    /// Digit `1`.
    Digit1,
    /// Digit `2`.
    Digit2,
    /// Digit `3`.
    Digit3,
    /// Digit `4`.
    Digit4,
    /// Digit `5`.
    Digit5,
    /// Digit `6`.
    Digit6,
    /// Digit `7`.
    Digit7,
    /// Digit `8`.
    Digit8,
    /// Digit `9`.
    Digit9,
    /// Function key `F1`.
    F1,
    /// Function key `F2`.
    F2,
    /// Function key `F3`.
    F3,
    /// Function key `F4`.
    F4,
    /// Function key `F5`.
    F5,
    /// Function key `F6`.
    F6,
    /// Function key `F7`.
    F7,
    /// Function key `F8`.
    F8,
    /// Function key `F9`.
    F9,
    /// Function key `F10`.
    F10,
    /// Function key `F11`.
    F11,
    /// Function key `F12`.
    F12,
    /// Space bar.
    Space,
    /// Tab key.
    Tab,
    /// Return / Enter key.
    Enter,
    /// Backspace key.
    Backspace,
    /// Forward Delete key.
    Delete,
    /// Minus (`-`).
    Minus,
    /// Equal (`=`).
    Equal,
    /// Left bracket (`[`).
    BracketLeft,
    /// Right bracket (`]`).
    BracketRight,
    /// Backslash (`\`).
    Backslash,
    /// Semicolon (`;`).
    Semicolon,
    /// Single quote (`'`).
    Quote,
    /// Comma (`,`).
    Comma,
    /// Period (`.`).
    Period,
    /// Forward slash (`/`).
    Slash,
    /// Backtick / grave accent (`` ` ``).
    Backquote,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
}

impl HotkeyKey {
    /// Returns `true` for `F1`–`F12`, which are valid global shortcuts even
    /// without modifier keys.
    #[must_use]
    pub const fn is_function_key(self) -> bool {
        matches!(
            self,
            Self::F1
                | Self::F2
                | Self::F3
                | Self::F4
                | Self::F5
                | Self::F6
                | Self::F7
                | Self::F8
                | Self::F9
                | Self::F10
                | Self::F11
                | Self::F12
        )
    }

    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::A => "a",
            Self::B => "b",
            Self::C => "c",
            Self::D => "d",
            Self::E => "e",
            Self::F => "f",
            Self::G => "g",
            Self::H => "h",
            Self::I => "i",
            Self::J => "j",
            Self::K => "k",
            Self::L => "l",
            Self::M => "m",
            Self::N => "n",
            Self::O => "o",
            Self::P => "p",
            Self::Q => "q",
            Self::R => "r",
            Self::S => "s",
            Self::T => "t",
            Self::U => "u",
            Self::V => "v",
            Self::W => "w",
            Self::X => "x",
            Self::Y => "y",
            Self::Z => "z",
            Self::Digit0 => "0",
            Self::Digit1 => "1",
            Self::Digit2 => "2",
            Self::Digit3 => "3",
            Self::Digit4 => "4",
            Self::Digit5 => "5",
            Self::Digit6 => "6",
            Self::Digit7 => "7",
            Self::Digit8 => "8",
            Self::Digit9 => "9",
            Self::F1 => "f1",
            Self::F2 => "f2",
            Self::F3 => "f3",
            Self::F4 => "f4",
            Self::F5 => "f5",
            Self::F6 => "f6",
            Self::F7 => "f7",
            Self::F8 => "f8",
            Self::F9 => "f9",
            Self::F10 => "f10",
            Self::F11 => "f11",
            Self::F12 => "f12",
            Self::Space => "space",
            Self::Tab => "tab",
            Self::Enter => "enter",
            Self::Backspace => "backspace",
            Self::Delete => "delete",
            Self::Minus => "minus",
            Self::Equal => "equal",
            Self::BracketLeft => "bracketleft",
            Self::BracketRight => "bracketright",
            Self::Backslash => "backslash",
            Self::Semicolon => "semicolon",
            Self::Quote => "quote",
            Self::Comma => "comma",
            Self::Period => "period",
            Self::Slash => "slash",
            Self::Backquote => "backquote",
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    /// Compact display label for macOS shortcut badges.
    #[must_use]
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
            Self::D => "D",
            Self::E => "E",
            Self::F => "F",
            Self::G => "G",
            Self::H => "H",
            Self::I => "I",
            Self::J => "J",
            Self::K => "K",
            Self::L => "L",
            Self::M => "M",
            Self::N => "N",
            Self::O => "O",
            Self::P => "P",
            Self::Q => "Q",
            Self::R => "R",
            Self::S => "S",
            Self::T => "T",
            Self::U => "U",
            Self::V => "V",
            Self::W => "W",
            Self::X => "X",
            Self::Y => "Y",
            Self::Z => "Z",
            Self::Digit0 => "0",
            Self::Digit1 => "1",
            Self::Digit2 => "2",
            Self::Digit3 => "3",
            Self::Digit4 => "4",
            Self::Digit5 => "5",
            Self::Digit6 => "6",
            Self::Digit7 => "7",
            Self::Digit8 => "8",
            Self::Digit9 => "9",
            Self::F1 => "F1",
            Self::F2 => "F2",
            Self::F3 => "F3",
            Self::F4 => "F4",
            Self::F5 => "F5",
            Self::F6 => "F6",
            Self::F7 => "F7",
            Self::F8 => "F8",
            Self::F9 => "F9",
            Self::F10 => "F10",
            Self::F11 => "F11",
            Self::F12 => "F12",
            Self::Space => "Space",
            Self::Tab => "⇥",
            Self::Enter => "↩",
            Self::Backspace => "⌫",
            Self::Delete => "⌦",
            Self::Minus => "-",
            Self::Equal => "=",
            Self::BracketLeft => "[",
            Self::BracketRight => "]",
            Self::Backslash => "\\",
            Self::Semicolon => ";",
            Self::Quote => "'",
            Self::Comma => ",",
            Self::Period => ".",
            Self::Slash => "/",
            Self::Backquote => "`",
            Self::Up => "↑",
            Self::Down => "↓",
            Self::Left => "←",
            Self::Right => "→",
        }
    }

    /// Parses a key token from persisted config or UI key-down events.
    ///
    /// Also normalizes shifted US-layout symbols (e.g. `"$"` -> `Digit4`) so
    /// shortcuts like `Cmd+Shift+4` record identically across keyboard handlers.
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "a" => Some(Self::A),
            "b" => Some(Self::B),
            "c" => Some(Self::C),
            "d" => Some(Self::D),
            "e" => Some(Self::E),
            "f" => Some(Self::F),
            "g" => Some(Self::G),
            "h" => Some(Self::H),
            "i" => Some(Self::I),
            "j" => Some(Self::J),
            "k" => Some(Self::K),
            "l" => Some(Self::L),
            "m" => Some(Self::M),
            "n" => Some(Self::N),
            "o" => Some(Self::O),
            "p" => Some(Self::P),
            "q" => Some(Self::Q),
            "r" => Some(Self::R),
            "s" => Some(Self::S),
            "t" => Some(Self::T),
            "u" => Some(Self::U),
            "v" => Some(Self::V),
            "w" => Some(Self::W),
            "x" => Some(Self::X),
            "y" => Some(Self::Y),
            "z" => Some(Self::Z),
            "0" | ")" => Some(Self::Digit0),
            "1" | "!" => Some(Self::Digit1),
            "2" | "@" => Some(Self::Digit2),
            "3" | "#" => Some(Self::Digit3),
            "4" | "$" => Some(Self::Digit4),
            "5" | "%" => Some(Self::Digit5),
            "6" | "^" => Some(Self::Digit6),
            "7" | "&" => Some(Self::Digit7),
            "8" | "*" => Some(Self::Digit8),
            "9" | "(" => Some(Self::Digit9),
            "f1" => Some(Self::F1),
            "f2" => Some(Self::F2),
            "f3" => Some(Self::F3),
            "f4" => Some(Self::F4),
            "f5" => Some(Self::F5),
            "f6" => Some(Self::F6),
            "f7" => Some(Self::F7),
            "f8" => Some(Self::F8),
            "f9" => Some(Self::F9),
            "f10" => Some(Self::F10),
            "f11" => Some(Self::F11),
            "f12" => Some(Self::F12),
            "space" | " " => Some(Self::Space),
            "tab" => Some(Self::Tab),
            "enter" | "return" => Some(Self::Enter),
            "backspace" => Some(Self::Backspace),
            "delete" => Some(Self::Delete),
            "minus" | "-" | "_" => Some(Self::Minus),
            "equal" | "=" | "+" => Some(Self::Equal),
            "bracketleft" | "[" | "{" => Some(Self::BracketLeft),
            "bracketright" | "]" | "}" => Some(Self::BracketRight),
            "backslash" | "\\" | "|" => Some(Self::Backslash),
            "semicolon" | ";" | ":" => Some(Self::Semicolon),
            "quote" | "'" | "\"" => Some(Self::Quote),
            "comma" | "," | "<" => Some(Self::Comma),
            "period" | "." | ">" => Some(Self::Period),
            "slash" | "/" | "?" => Some(Self::Slash),
            "backquote" | "`" | "~" => Some(Self::Backquote),
            "up" | "arrowup" => Some(Self::Up),
            "down" | "arrowdown" => Some(Self::Down),
            "left" | "arrowleft" => Some(Self::Left),
            "right" | "arrowright" => Some(Self::Right),
            _ => None,
        }
    }
}

/// Customizable global keyboard shortcut (`modifiers + key`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Hotkey {
    /// Active modifier keys.
    pub modifiers: HotkeyModifiers,
    /// Primary key.
    pub key: HotkeyKey,
}

impl Hotkey {
    /// Default capture shortcut: `⌘⇧X`.
    pub const DEFAULT_CAPTURE: Self = Self {
        modifiers: HotkeyModifiers::CMD_SHIFT,
        key: HotkeyKey::X,
    };

    /// Default screen-recording shortcut: `⌘⇧R`.
    pub const DEFAULT_RECORD: Self = Self {
        modifiers: HotkeyModifiers::CMD_SHIFT,
        key: HotkeyKey::R,
    };

    /// Creates a new [`Hotkey`].
    #[must_use]
    pub const fn new(modifiers: HotkeyModifiers, key: HotkeyKey) -> Self {
        Self { modifiers, key }
    }

    /// Returns `true` if this combination is safe to register as a global hotkey.
    ///
    /// Function keys (`F1`–`F12`) may be bound bare or with any modifiers; all
    /// other keys require at least one primary modifier (`Cmd`, `Ctrl`, or `Alt`)
    /// so normal typing is never intercepted.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.key.is_function_key() || self.modifiers.has_primary_modifier()
    }

    /// Stable canonical machine identifier persisted in config files
    /// (e.g. `"cmd+shift+x"`, `"alt+shift+r"`, `"f1"`).
    #[must_use]
    pub fn id(self) -> String {
        let mut parts: Vec<&'static str> = Vec::with_capacity(5);
        if self.modifiers.cmd {
            parts.push("cmd");
        }
        if self.modifiers.ctrl {
            parts.push("ctrl");
        }
        if self.modifiers.alt {
            parts.push("alt");
        }
        if self.modifiers.shift {
            parts.push("shift");
        }
        parts.push(self.key.id());
        parts.join("+")
    }

    /// Parses a persisted hotkey identifier (including legacy preset strings).
    #[must_use]
    pub fn from_id(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut modifiers = HotkeyModifiers::NONE;
        let mut key: Option<HotkeyKey> = None;

        for raw_part in trimmed.split('+') {
            let part = raw_part.trim().to_ascii_lowercase();
            if part.is_empty() {
                return None;
            }
            match part.as_str() {
                "cmd" | "command" | "meta" | "super" => modifiers.cmd = true,
                "ctrl" | "control" => modifiers.ctrl = true,
                "alt" | "option" | "opt" => modifiers.alt = true,
                "shift" => modifiers.shift = true,
                _ => {
                    if key.is_some() {
                        return None;
                    }
                    key = Some(HotkeyKey::from_token(&part)?);
                }
            }
        }

        let hotkey = Self::new(modifiers, key?);
        hotkey.is_valid().then_some(hotkey)
    }

    /// Compact macOS-style shortcut badge (e.g. `"⌘⇧X"`, `"⌥⇧R"`, `"F1"`).
    #[must_use]
    pub fn display_label(self) -> String {
        let mut out = String::with_capacity(10);
        if self.modifiers.cmd {
            out.push('⌘');
        }
        if self.modifiers.ctrl {
            out.push('⌃');
        }
        if self.modifiers.alt {
            out.push('⌥');
        }
        if self.modifiers.shift {
            out.push('⇧');
        }
        out.push_str(self.key.display_label());
        out
    }
}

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
}
