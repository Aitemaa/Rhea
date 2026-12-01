//! Customizable global hotkey definitions, parsing, validation, and OS keycode mapping.

use std::fmt;

/// Rebindable global hotkey slots exposed in Karec's Shortcuts & Hotkeys overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeySlot {
    ToggleArm,
    SaveReplay,
    ToggleRecord,
    ToggleMic,
}

impl HotkeySlot {
    pub const ALL: [Self; 4] = [
        Self::ToggleArm,
        Self::SaveReplay,
        Self::ToggleRecord,
        Self::ToggleMic,
    ];

    pub const fn default_binding(self) -> HotkeyBinding {
        match self {
            Self::ToggleArm => HotkeyBinding::new(HotkeyModifiers::ALT, HotkeyKey::F8),
            Self::SaveReplay => HotkeyBinding::new(HotkeyModifiers::ALT, HotkeyKey::F10),
            Self::ToggleRecord => HotkeyBinding::new(HotkeyModifiers::ALT, HotkeyKey::F9),
            Self::ToggleMic => HotkeyBinding::new(HotkeyModifiers::ALT, HotkeyKey::Letter('M')),
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::ToggleArm => "Start or stop instant replay buffer",
            Self::SaveReplay => "Save replay buffer to faststart .mp4",
            Self::ToggleRecord => "Start or stop manual recording",
            Self::ToggleMic => "Toggle microphone mute",
        }
    }

    pub const fn local_key_label(self) -> &'static str {
        match self {
            Self::ToggleArm => "Space",
            Self::SaveReplay => "S",
            Self::ToggleRecord => "R",
            Self::ToggleMic => "M",
        }
    }
}

/// Modifier flags for a [`HotkeyBinding`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct HotkeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

impl HotkeyModifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        win: false,
    };
    pub const ALT: Self = Self {
        ctrl: false,
        alt: true,
        shift: false,
        win: false,
    };

    pub const fn has_primary(self) -> bool {
        self.ctrl || self.alt || self.win
    }

    pub const fn is_empty(self) -> bool {
        !(self.ctrl || self.alt || self.shift || self.win)
    }

    /// Win32 `MOD_*` bitflags (without `MOD_NOREPEAT`).
    pub const fn to_win32_bits(self) -> u32 {
        let mut bits = 0u32;
        if self.alt {
            bits |= 0x0001; // MOD_ALT
        }
        if self.ctrl {
            bits |= 0x0002; // MOD_CONTROL
        }
        if self.shift {
            bits |= 0x0004; // MOD_SHIFT
        }
        if self.win {
            bits |= 0x0008; // MOD_WIN
        }
        bits
    }
}

/// Non-modifier key component of a [`HotkeyBinding`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyKey {
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    Letter(char),
    Digit(char),
    Numpad(u8),
    Space,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Pause,
    PrintScreen,
    Minus,
    Equal,
    BracketLeft,
    BracketRight,
    Backslash,
    Semicolon,
    Quote,
    Comma,
    Period,
    Slash,
    Grave,
}

impl HotkeyKey {
    /// Whether this key is safe to bind globally without a `Ctrl`/`Alt`/`Win` modifier.
    pub const fn allowed_unmodified(self) -> bool {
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
                | Self::Numpad(_)
                | Self::Insert
                | Self::Home
                | Self::End
                | Self::PageUp
                | Self::PageDown
                | Self::Pause
                | Self::PrintScreen
        )
    }

    pub fn label(self) -> String {
        match self {
            Self::F1 => "F1".into(),
            Self::F2 => "F2".into(),
            Self::F3 => "F3".into(),
            Self::F4 => "F4".into(),
            Self::F5 => "F5".into(),
            Self::F6 => "F6".into(),
            Self::F7 => "F7".into(),
            Self::F8 => "F8".into(),
            Self::F9 => "F9".into(),
            Self::F10 => "F10".into(),
            Self::F11 => "F11".into(),
            Self::F12 => "F12".into(),
            Self::Letter(c) => c.to_ascii_uppercase().to_string(),
            Self::Digit(c) => c.to_string(),
            Self::Numpad(n) => format!("Num{n}"),
            Self::Space => "Space".into(),
            Self::Insert => "Ins".into(),
            Self::Home => "Home".into(),
            Self::End => "End".into(),
            Self::PageUp => "PgUp".into(),
            Self::PageDown => "PgDn".into(),
            Self::Pause => "Pause".into(),
            Self::PrintScreen => "PrtSc".into(),
            Self::Minus => "-".into(),
            Self::Equal => "=".into(),
            Self::BracketLeft => "[".into(),
            Self::BracketRight => "]".into(),
            Self::Backslash => "\\".into(),
            Self::Semicolon => ";".into(),
            Self::Quote => "'".into(),
            Self::Comma => ",".into(),
            Self::Period => ".".into(),
            Self::Slash => "/".into(),
            Self::Grave => "`".into(),
        }
    }

    pub fn parse(token: &str) -> Option<Self> {
        let t = token.trim();
        if t.len() == 1 {
            let c = t.chars().next()?;
            return match c.to_ascii_uppercase() {
                'A'..='Z' => Some(Self::Letter(c.to_ascii_uppercase())),
                '0'..='9' => Some(Self::Digit(c)),
                '-' => Some(Self::Minus),
                '=' => Some(Self::Equal),
                '[' => Some(Self::BracketLeft),
                ']' => Some(Self::BracketRight),
                '\\' => Some(Self::Backslash),
                ';' => Some(Self::Semicolon),
                '\'' => Some(Self::Quote),
                ',' => Some(Self::Comma),
                '.' => Some(Self::Period),
                '/' => Some(Self::Slash),
                '`' => Some(Self::Grave),
                _ => None,
            };
        }

        match t.to_ascii_lowercase().as_str() {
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
            "space" => Some(Self::Space),
            "ins" | "insert" => Some(Self::Insert),
            "home" => Some(Self::Home),
            "end" => Some(Self::End),
            "pgup" | "pageup" => Some(Self::PageUp),
            "pgdn" | "pagedown" => Some(Self::PageDown),
            "pause" => Some(Self::Pause),
            "prtsc" | "printscreen" => Some(Self::PrintScreen),
            "num0" | "numpad0" => Some(Self::Numpad(0)),
            "num1" | "numpad1" => Some(Self::Numpad(1)),
            "num2" | "numpad2" => Some(Self::Numpad(2)),
            "num3" | "numpad3" => Some(Self::Numpad(3)),
            "num4" | "numpad4" => Some(Self::Numpad(4)),
            "num5" | "numpad5" => Some(Self::Numpad(5)),
            "num6" | "numpad6" => Some(Self::Numpad(6)),
            "num7" | "numpad7" => Some(Self::Numpad(7)),
            "num8" | "numpad8" => Some(Self::Numpad(8)),
            "num9" | "numpad9" => Some(Self::Numpad(9)),
            _ => None,
        }
    }

    /// Win32 Virtual-Key code (`VK_*`) for `RegisterHotKey`.
    pub const fn to_win32_vk(self) -> u32 {
        match self {
            Self::F1 => 0x70,
            Self::F2 => 0x71,
            Self::F3 => 0x72,
            Self::F4 => 0x73,
            Self::F5 => 0x74,
            Self::F6 => 0x75,
            Self::F7 => 0x76,
            Self::F8 => 0x77,
            Self::F9 => 0x78,
            Self::F10 => 0x79,
            Self::F11 => 0x7A,
            Self::F12 => 0x7B,
            Self::Letter(c) => (c.to_ascii_uppercase()) as u32,
            Self::Digit(c) => c as u32,
            Self::Numpad(n) => 0x60 + (n as u32),
            Self::Space => 0x20,
            Self::Insert => 0x2D,
            Self::Home => 0x24,
            Self::End => 0x23,
            Self::PageUp => 0x21,
            Self::PageDown => 0x22,
            Self::Pause => 0x13,
            Self::PrintScreen => 0x2C,
            Self::Minus => 0xBD,
            Self::Equal => 0xBB,
            Self::BracketLeft => 0xDB,
            Self::BracketRight => 0xDD,
            Self::Backslash => 0xDC,
            Self::Semicolon => 0xBA,
            Self::Quote => 0xDE,
            Self::Comma => 0xBC,
            Self::Period => 0xBE,
            Self::Slash => 0xBF,
            Self::Grave => 0xC0,
        }
    }

    /// Converts a Win32 Virtual-Key code (`WM_KEYDOWN` / `WM_SYSKEYDOWN`) into a [`HotkeyKey`].
    pub const fn from_win32_vk(vk: u16) -> Option<Self> {
        match vk {
            0x70 => Some(Self::F1),
            0x71 => Some(Self::F2),
            0x72 => Some(Self::F3),
            0x73 => Some(Self::F4),
            0x74 => Some(Self::F5),
            0x75 => Some(Self::F6),
            0x76 => Some(Self::F7),
            0x77 => Some(Self::F8),
            0x78 => Some(Self::F9),
            0x79 => Some(Self::F10),
            0x7A => Some(Self::F11),
            0x7B => Some(Self::F12),
            0x41..=0x5A => Some(Self::Letter((vk as u8) as char)),
            0x30..=0x39 => Some(Self::Digit((vk as u8) as char)),
            0x60..=0x69 => Some(Self::Numpad((vk - 0x60) as u8)),
            0x20 => Some(Self::Space),
            0x2D => Some(Self::Insert),
            0x24 => Some(Self::Home),
            0x23 => Some(Self::End),
            0x21 => Some(Self::PageUp),
            0x22 => Some(Self::PageDown),
            0x13 => Some(Self::Pause),
            0x2C => Some(Self::PrintScreen),
            0xBD => Some(Self::Minus),
            0xBB => Some(Self::Equal),
            0xDB => Some(Self::BracketLeft),
            0xDD => Some(Self::BracketRight),
            0xDC => Some(Self::Backslash),
            0xBA => Some(Self::Semicolon),
            0xDE => Some(Self::Quote),
            0xBC => Some(Self::Comma),
            0xBE => Some(Self::Period),
            0xBF => Some(Self::Slash),
            0xC0 => Some(Self::Grave),
            _ => None,
        }
    }

    /// Converts a Linux evdev keycode (Wayland `wl_keyboard::Event::Key`) into a [`HotkeyKey`].
    pub const fn from_linux_evdev(code: u32) -> Option<Self> {
        match code {
            59 => Some(Self::F1),
            60 => Some(Self::F2),
            61 => Some(Self::F3),
            62 => Some(Self::F4),
            63 => Some(Self::F5),
            64 => Some(Self::F6),
            65 => Some(Self::F7),
            66 => Some(Self::F8),
            67 => Some(Self::F9),
            68 => Some(Self::F10),
            87 => Some(Self::F11),
            88 => Some(Self::F12),
            30 => Some(Self::Letter('A')),
            48 => Some(Self::Letter('B')),
            46 => Some(Self::Letter('C')),
            32 => Some(Self::Letter('D')),
            18 => Some(Self::Letter('E')),
            33 => Some(Self::Letter('F')),
            34 => Some(Self::Letter('G')),
            35 => Some(Self::Letter('H')),
            23 => Some(Self::Letter('I')),
            36 => Some(Self::Letter('J')),
            37 => Some(Self::Letter('K')),
            38 => Some(Self::Letter('L')),
            50 => Some(Self::Letter('M')),
            49 => Some(Self::Letter('N')),
            24 => Some(Self::Letter('O')),
            25 => Some(Self::Letter('P')),
            16 => Some(Self::Letter('Q')),
            19 => Some(Self::Letter('R')),
            31 => Some(Self::Letter('S')),
            20 => Some(Self::Letter('T')),
            22 => Some(Self::Letter('U')),
            47 => Some(Self::Letter('V')),
            17 => Some(Self::Letter('W')),
            45 => Some(Self::Letter('X')),
            21 => Some(Self::Letter('Y')),
            44 => Some(Self::Letter('Z')),
            11 => Some(Self::Digit('0')),
            2 => Some(Self::Digit('1')),
            3 => Some(Self::Digit('2')),
            4 => Some(Self::Digit('3')),
            5 => Some(Self::Digit('4')),
            6 => Some(Self::Digit('5')),
            7 => Some(Self::Digit('6')),
            8 => Some(Self::Digit('7')),
            9 => Some(Self::Digit('8')),
            10 => Some(Self::Digit('9')),
            82 => Some(Self::Numpad(0)),
            79 => Some(Self::Numpad(1)),
            80 => Some(Self::Numpad(2)),
            81 => Some(Self::Numpad(3)),
            75 => Some(Self::Numpad(4)),
            76 => Some(Self::Numpad(5)),
            77 => Some(Self::Numpad(6)),
            71 => Some(Self::Numpad(7)),
            72 => Some(Self::Numpad(8)),
            73 => Some(Self::Numpad(9)),
            57 => Some(Self::Space),
            110 => Some(Self::Insert),
            102 => Some(Self::Home),
            107 => Some(Self::End),
            104 => Some(Self::PageUp),
            109 => Some(Self::PageDown),
            119 => Some(Self::Pause),
            99 => Some(Self::PrintScreen),
            12 => Some(Self::Minus),
            13 => Some(Self::Equal),
            26 => Some(Self::BracketLeft),
            27 => Some(Self::BracketRight),
            43 => Some(Self::Backslash),
            39 => Some(Self::Semicolon),
            40 => Some(Self::Quote),
            51 => Some(Self::Comma),
            52 => Some(Self::Period),
            53 => Some(Self::Slash),
            41 => Some(Self::Grave),
            _ => None,
        }
    }
}

/// A modifier + key combination suitable for global hotkey registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HotkeyBinding {
    pub modifiers: HotkeyModifiers,
    pub key: HotkeyKey,
}

impl HotkeyBinding {
    pub const fn new(modifiers: HotkeyModifiers, key: HotkeyKey) -> Self {
        Self { modifiers, key }
    }

    /// Prevents binding bare typing keys (like `S` or `Shift+A`) globally while allowing bare
    /// function/navigation/numpad keys (like `F10`, `PrtSc`, `Num0`).
    pub const fn is_valid_global(self) -> bool {
        self.key.allowed_unmodified() || self.modifiers.has_primary()
    }

    pub fn format_label(self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if self.modifiers.ctrl {
            parts.push("Ctrl".into());
        }
        if self.modifiers.alt {
            parts.push("Alt".into());
        }
        if self.modifiers.shift {
            parts.push("Shift".into());
        }
        if self.modifiers.win {
            parts.push("Win".into());
        }
        parts.push(self.key.label());
        parts.join("+")
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return None;
        }
        let mut mods = HotkeyModifiers::NONE;
        let mut key: Option<HotkeyKey> = None;
        for part in trimmed.split('+') {
            let tok = part.trim();
            if tok.is_empty() {
                return None;
            }
            match tok.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods.ctrl = true,
                "alt" => mods.alt = true,
                "shift" => mods.shift = true,
                "win" | "super" | "meta" => mods.win = true,
                _ => {
                    if key.is_some() {
                        return None;
                    }
                    key = Some(HotkeyKey::parse(tok)?);
                }
            }
        }
        let binding = Self::new(mods, key?);
        binding.is_valid_global().then_some(binding)
    }

    pub const fn to_win32_mods(self) -> u32 {
        self.modifiers.to_win32_bits()
    }

    pub const fn to_win32_vk(self) -> u32 {
        self.key.to_win32_vk()
    }
}

impl fmt::Display for HotkeyBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_label())
    }
}

/// User-customizable global hotkey bindings persisted in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyConfig {
    pub toggle_arm: Option<HotkeyBinding>,
    pub save_replay: Option<HotkeyBinding>,
    pub toggle_record: Option<HotkeyBinding>,
    pub toggle_mic: Option<HotkeyBinding>,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            toggle_arm: Some(HotkeySlot::ToggleArm.default_binding()),
            save_replay: Some(HotkeySlot::SaveReplay.default_binding()),
            toggle_record: Some(HotkeySlot::ToggleRecord.default_binding()),
            toggle_mic: Some(HotkeySlot::ToggleMic.default_binding()),
        }
    }
}

impl HotkeyConfig {
    pub fn get(&self, slot: HotkeySlot) -> Option<HotkeyBinding> {
        match slot {
            HotkeySlot::ToggleArm => self.toggle_arm,
            HotkeySlot::SaveReplay => self.save_replay,
            HotkeySlot::ToggleRecord => self.toggle_record,
            HotkeySlot::ToggleMic => self.toggle_mic,
        }
    }

    /// Assigns `binding` to `slot`, automatically clearing any other slot that already held the
    /// exact same combination so global hotkey registration never conflicts with itself.
    pub fn set(&mut self, slot: HotkeySlot, binding: Option<HotkeyBinding>) {
        if let Some(b) = binding {
            for other in HotkeySlot::ALL {
                if other != slot && self.get(other) == Some(b) {
                    self.set_raw(other, None);
                }
            }
        }
        self.set_raw(slot, binding);
    }

    fn set_raw(&mut self, slot: HotkeySlot, binding: Option<HotkeyBinding>) {
        match slot {
            HotkeySlot::ToggleArm => self.toggle_arm = binding,
            HotkeySlot::SaveReplay => self.save_replay = binding,
            HotkeySlot::ToggleRecord => self.toggle_record = binding,
            HotkeySlot::ToggleMic => self.toggle_mic = binding,
        }
    }

    pub fn label(&self, slot: HotkeySlot) -> String {
        self.get(slot)
            .map(HotkeyBinding::format_label)
            .unwrap_or_else(|| "Unbound".into())
    }

    pub fn toml_value(&self, slot: HotkeySlot) -> String {
        self.get(slot)
            .map(HotkeyBinding::format_label)
            .unwrap_or_else(|| "none".into())
    }

    pub fn matching_slot(&self, key: HotkeyKey, modifiers: HotkeyModifiers) -> Option<HotkeySlot> {
        let probe = HotkeyBinding::new(modifiers, key);
        HotkeySlot::ALL
            .into_iter()
            .find(|&slot| self.get(slot) == Some(probe))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_round_trip() {
        for raw in ["Alt+F10", "Ctrl+Shift+S", "F9", "Win+Num0", "Alt+M"] {
            let parsed = HotkeyBinding::parse(raw).expect("valid hotkey");
            assert_eq!(parsed.format_label(), raw);
        }
        assert_eq!(HotkeyBinding::parse("none"), None);
        assert_eq!(HotkeyBinding::parse(""), None);
    }

    #[test]
    fn rejects_unmodified_typing_keys_for_global_hotkeys() {
        assert_eq!(HotkeyBinding::parse("S"), None);
        assert_eq!(HotkeyBinding::parse("Shift+A"), None);
        assert_eq!(HotkeyBinding::parse("Space"), None);
        assert!(HotkeyBinding::parse("F10").is_some());
        assert!(HotkeyBinding::parse("PrtSc").is_some());
        assert!(HotkeyBinding::parse("Ctrl+Space").is_some());
    }

    #[test]
    fn setting_duplicate_hotkey_clears_previous_slot() {
        let mut cfg = HotkeyConfig::default();
        let f10 = HotkeyBinding::parse("Alt+F10").unwrap();
        cfg.set(HotkeySlot::ToggleRecord, Some(f10));
        assert_eq!(cfg.toggle_record, Some(f10));
        assert_eq!(cfg.save_replay, None);
    }

    #[test]
    fn win32_vk_round_trips_for_common_keys() {
        for key in [
            HotkeyKey::F8,
            HotkeyKey::F10,
            HotkeyKey::Letter('M'),
            HotkeyKey::Digit('5'),
            HotkeyKey::Numpad(3),
            HotkeyKey::Space,
            HotkeyKey::PrintScreen,
        ] {
            let vk = key.to_win32_vk() as u16;
            assert_eq!(HotkeyKey::from_win32_vk(vk), Some(key));
        }
    }
}
