//! Platform-agnostic global hotkey model, canonical ID codec, and macOS display formatting.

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

    /// Compact platform-appropriate shortcut badge (e.g. `"⌘⇧X"` on macOS,
    /// `"Win+Shift+X"` / `"Ctrl+Shift+X"` on Windows).
    #[must_use]
    pub fn display_label(self) -> String {
        #[cfg(target_os = "windows")]
        {
            self.display_label_windows()
        }
        #[cfg(not(target_os = "windows"))]
        {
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

    /// Windows-style shortcut badge (e.g. `"Win+Shift+X"`, `"Ctrl+Shift+R"`, `"F1"`).
    #[must_use]
    pub fn display_label_windows(self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if self.modifiers.cmd {
            parts.push("Win");
        }
        if self.modifiers.ctrl {
            parts.push("Ctrl");
        }
        if self.modifiers.alt {
            parts.push("Alt");
        }
        if self.modifiers.shift {
            parts.push("Shift");
        }
        parts.push(self.key.display_label());
        parts.join("+")
    }
}

#[cfg(test)]
mod platform_label_tests {
    use super::*;

    #[test]
    fn windows_display_label_formats_modifiers_with_plus() {
        assert_eq!(
            Hotkey::DEFAULT_CAPTURE.display_label_windows(),
            "Win+Shift+X"
        );
        assert_eq!(
            Hotkey::new(
                HotkeyModifiers {
                    cmd: false,
                    ctrl: true,
                    alt: false,
                    shift: true,
                },
                HotkeyKey::R,
            )
            .display_label_windows(),
            "Ctrl+Shift+R"
        );
        assert_eq!(
            Hotkey::new(HotkeyModifiers::default(), HotkeyKey::F1).display_label_windows(),
            "F1"
        );
    }
}
