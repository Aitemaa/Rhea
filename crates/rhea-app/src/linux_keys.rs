//! Turns Wayland key codes into keys and characters using the compositor's keyboard layout.

use std::collections::HashMap;

use rhea_ui::Key;

/// The characters each key types: plain, Shift, AltGr and AltGr+Shift, for each layout.
#[derive(Debug, Default)]
pub struct Keymap {
    keys: HashMap<u32, Vec<[Option<char>; 4]>>,
    named: HashMap<u32, Key>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Level {
    pub shift: bool,
    pub caps: bool,
    pub alt_gr: bool,
    pub num_lock: bool,
    pub layout: usize,
}

impl Keymap {
    /// Reads the parts of an XKB text keymap that decide which character a key types.
    pub fn parse(text: &str) -> Self {
        let mut codes: HashMap<&str, u32> = HashMap::new();
        let mut keys = HashMap::new();
        let mut named = HashMap::new();
        let mut rest = text;
        while let Some(start) = rest.find('<') {
            let before = rest[..start].trim_end();
            let after = &rest[start + 1..];
            let Some(end) = after.find('>') else { break };
            let (name, tail) = (&after[..end], &after[end + 1..]);
            rest = tail;
            if before.ends_with("key") {
                let body = tail.split(';').next().unwrap_or("");
                let body = body.split("actions").next().unwrap_or("");
                if let Some(code) = codes.get(name).and_then(|c| c.checked_sub(8)) {
                    keys.insert(code, layouts(body));
                    if let Some(key) = first_symbol(body).and_then(named_key) {
                        named.insert(code, key);
                    }
                }
            } else if let Some(value) = tail.trim_start().strip_prefix('=') {
                let value = value.split(';').next().unwrap_or("").trim();
                if let Ok(code) = value.parse() {
                    codes.insert(name, code);
                }
            }
        }
        Self { keys, named }
    }

    pub fn char_for(&self, code: u32, level: Level) -> Option<char> {
        if (71..=83).contains(&code) {
            return us_char(code, false).filter(|c| level.num_lock || "-+".contains(*c));
        }
        let Some(layouts) = self.keys.get(&code) else {
            return us_char(code, level.shift);
        };
        let levels = layouts.get(level.layout).or_else(|| layouts.first())?;
        let base = usize::from(level.alt_gr) * 2;
        let plain = levels[base].or(levels[0])?;
        let shift = level.shift != (level.caps && plain.is_alphabetic());
        if shift {
            levels[base + 1].or(levels[1]).or(Some(plain))
        } else {
            Some(plain)
        }
    }

    /// The key's meaning for shortcuts and text editing.
    pub fn key(&self, code: u32, level: Level) -> Option<Key> {
        if (71..=83).contains(&code) && level.num_lock {
            return None;
        }
        let named = if self.keys.is_empty() {
            us_key(code)
        } else {
            self.named.get(&code).copied()
        };
        named.or_else(|| self.letter(code, level.layout).map(Key::Letter))
    }

    /// The Latin letter on this key, for shortcuts that must also work on other alphabets.
    fn letter(&self, code: u32, layout: usize) -> Option<char> {
        let level = Level {
            layout,
            ..Level::default()
        };
        self.char_for(code, level)
            .filter(char::is_ascii_alphabetic)
            .or_else(|| us_char(code, false).filter(char::is_ascii_alphabetic))
            .map(|c| c.to_ascii_lowercase())
    }
}

/// The symbol the key produces on its own in the first layout.
fn first_symbol(body: &str) -> Option<&str> {
    let list = match body.find('=') {
        Some(_) => body.split("symbols").nth(1)?.split('=').nth(1)?,
        None => body,
    };
    let list = list.split('[').nth(1)?;
    list.split([',', ']']).next().map(str::trim)
}

/// On-screen keyboards and typing tools write symbols as numbers.
fn hex_keysym(name: &str) -> Option<u32> {
    u32::from_str_radix(name.strip_prefix("0x")?, 16).ok()
}

fn named_key(symbol: &str) -> Option<Key> {
    if let Some(sym) = hex_keysym(symbol) {
        return Some(match sym {
            0x20 => Key::Space,
            0xff08 => Key::Backspace,
            0xff09 => Key::Tab,
            0xff0d => Key::Enter,
            0xff1b => Key::Escape,
            0xff50 => Key::Home,
            0xff51 => Key::Left,
            0xff52 => Key::Up,
            0xff53 => Key::Right,
            0xff54 => Key::Down,
            0xff55 => Key::PageUp,
            0xff56 => Key::PageDown,
            0xff57 => Key::End,
            0xffbe => Key::F1,
            0xffff => Key::Delete,
            _ => return None,
        });
    }
    Some(match symbol.strip_prefix("KP_").unwrap_or(symbol) {
        "Escape" => Key::Escape,
        "BackSpace" => Key::Backspace,
        "Tab" => Key::Tab,
        "Return" | "Enter" => Key::Enter,
        "space" => Key::Space,
        "F1" => Key::F1,
        "Home" => Key::Home,
        "Up" => Key::Up,
        "Prior" | "Page_Up" => Key::PageUp,
        "Left" => Key::Left,
        "Right" => Key::Right,
        "End" => Key::End,
        "Down" => Key::Down,
        "Next" | "Page_Down" => Key::PageDown,
        "Delete" => Key::Delete,
        _ => return None,
    })
}

/// Named keys by position, for compositors that send no keymap.
fn us_key(code: u32) -> Option<Key> {
    Some(match code {
        1 => Key::Escape,
        14 => Key::Backspace,
        15 => Key::Tab,
        28 | 96 => Key::Enter,
        57 => Key::Space,
        59 => Key::F1,
        71 | 102 => Key::Home,
        72 | 103 => Key::Up,
        73 | 104 => Key::PageUp,
        75 | 105 => Key::Left,
        77 | 106 => Key::Right,
        79 | 107 => Key::End,
        80 | 108 => Key::Down,
        81 | 109 => Key::PageDown,
        83 | 111 => Key::Delete,
        _ => return None,
    })
}

/// Every `[ a, b, ... ]` list of key symbols, one per layout.
fn layouts(body: &str) -> Vec<[Option<char>; 4]> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find('[') {
        let Some(len) = rest[open..].find(']') else {
            break;
        };
        let list = &rest[open + 1..open + len];
        let names: Vec<&str> = list.split(',').map(str::trim).collect();
        let before = rest[..open].trim_end();
        let is_index = before.ends_with("symbols") || before.ends_with("type");
        if !is_index {
            let mut levels = [None; 4];
            for (level, name) in levels.iter_mut().zip(names) {
                *level = keysym_char(name);
            }
            out.push(levels);
        }
        rest = &rest[open + len + 1..];
    }
    out
}

fn keysym_char(name: &str) -> Option<char> {
    let mut chars = name.chars();
    if let (Some(only), None) = (chars.next(), chars.next()) {
        return Some(only);
    }
    if let Some(sym) = hex_keysym(name) {
        return match sym {
            0x20..=0x7e | 0xa0..=0xff => char::from_u32(sym),
            0x0100_0100..=0x0110_ffff => char::from_u32(sym - 0x0100_0000),
            _ => None,
        };
    }
    let unicode = name
        .strip_prefix('U')
        .and_then(|hex| u32::from_str_radix(hex, 16).ok());
    if let Some(ch) = unicode.and_then(char::from_u32) {
        return Some(ch);
    }
    const NAMES: &[(&str, char)] = &[
        ("space", ' '),
        ("exclam", '!'),
        ("quotedbl", '"'),
        ("numbersign", '#'),
        ("dollar", '$'),
        ("percent", '%'),
        ("ampersand", '&'),
        ("apostrophe", '\''),
        ("parenleft", '('),
        ("parenright", ')'),
        ("asterisk", '*'),
        ("plus", '+'),
        ("comma", ','),
        ("minus", '-'),
        ("period", '.'),
        ("slash", '/'),
        ("colon", ':'),
        ("semicolon", ';'),
        ("less", '<'),
        ("equal", '='),
        ("greater", '>'),
        ("question", '?'),
        ("at", '@'),
        ("bracketleft", '['),
        ("backslash", '\\'),
        ("bracketright", ']'),
        ("asciicircum", '^'),
        ("underscore", '_'),
        ("grave", '`'),
        ("braceleft", '{'),
        ("bar", '|'),
        ("braceright", '}'),
        ("asciitilde", '~'),
        ("sterling", '£'),
        ("section", '§'),
        ("degree", '°'),
        ("EuroSign", '€'),
        ("ssharp", 'ß'),
        ("agrave", 'à'),
        ("aacute", 'á'),
        ("acircumflex", 'â'),
        ("atilde", 'ã'),
        ("adiaeresis", 'ä'),
        ("aring", 'å'),
        ("ae", 'æ'),
        ("ccedilla", 'ç'),
        ("egrave", 'è'),
        ("eacute", 'é'),
        ("ecircumflex", 'ê'),
        ("ediaeresis", 'ë'),
        ("igrave", 'ì'),
        ("iacute", 'í'),
        ("icircumflex", 'î'),
        ("idiaeresis", 'ï'),
        ("ntilde", 'ñ'),
        ("ograve", 'ò'),
        ("oacute", 'ó'),
        ("ocircumflex", 'ô'),
        ("otilde", 'õ'),
        ("odiaeresis", 'ö'),
        ("oslash", 'ø'),
        ("ugrave", 'ù'),
        ("uacute", 'ú'),
        ("ucircumflex", 'û'),
        ("udiaeresis", 'ü'),
        ("yacute", 'ý'),
    ];
    if let Some((_, ch)) = NAMES.iter().find(|(n, _)| *n == name) {
        return Some(*ch);
    }
    let lower = name.to_ascii_lowercase();
    let accented = name.starts_with(|c: char| c.is_ascii_uppercase());
    NAMES
        .iter()
        .find(|(n, ch)| accented && *n == lower && !ch.is_ascii())
        .and_then(|(_, ch)| ch.to_uppercase().next())
}

/// A US layout, for compositors that send no keymap.
fn us_char(code: u32, shift: bool) -> Option<char> {
    const ROWS: &[(u32, &str, &str)] = &[
        (2, "1234567890-=", "!@#$%^&*()_+"),
        (16, "qwertyuiop[]", "QWERTYUIOP{}"),
        (30, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
        (43, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
        (57, " ", " "),
        (71, "789-456+1230.", "789-456+1230."),
    ];
    ROWS.iter().find_map(|(first, plain, shifted)| {
        let row = if shift { shifted } else { plain };
        row.chars().nth(code.checked_sub(*first)? as usize)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GERMAN_AND_RUSSIAN: &str = r#"xkb_keymap {
xkb_keycodes "(unnamed)" {
	minimum = 8;
	<AE07>               = 16;
	<AD06>               = 29;
	<AC10>               = 47;
	<AC01>               = 38;
	<AE11>               = 20;
	<CAPS>               = 66;
	<LEFT>               = 113;
	<RTRN>               = 36;
	alias <AC12>         = <BKSL>;
};
xkb_symbols "(unnamed)" {
	key <AE07>               {
		symbols[1]= [               7,           slash,       braceleft,       seveneighths ],
		symbols[2]= [               7,        question ]
	};
	key <AD06>               {
		type[1]= "ALPHABETIC",
		symbols[1]= [               z,               Z ],
		symbols[2]= [     Cyrillic_en,     Cyrillic_EN ]
	};
	key <AC10>               {	[      odiaeresis,      Odiaeresis ] };
	key <AC01>               {	[               a,               A ],	[           U0444,           U0424 ] };
	key <CAPS>               {	[          Escape,       Caps_Lock ] };
	key <LEFT>               {	[            Left ] };
	key <RTRN>               {
		type= "ONE_LEVEL",
		symbols[1]= [          Return ]
	};
	key <AE11>               {	[          ssharp,        question,       backslash ] };
};
};"#;

    fn typed(map: &Keymap, code: u32, shift: bool, layout: usize) -> Option<char> {
        let level = Level {
            shift,
            layout,
            ..Level::default()
        };
        map.char_for(code, level)
    }

    #[test]
    fn keys_type_what_the_layout_says() {
        let map = Keymap::parse(GERMAN_AND_RUSSIAN);
        assert_eq!(typed(&map, 8, false, 0), Some('7'));
        assert_eq!(typed(&map, 8, true, 0), Some('/'));
        assert_eq!(typed(&map, 8, true, 1), Some('?'));
        assert_eq!(typed(&map, 21, false, 0), Some('z'));
        assert_eq!(typed(&map, 39, true, 0), Some('Ö'));
        assert_eq!(typed(&map, 30, false, 1), Some('ф'));
        assert_eq!(typed(&map, 12, false, 0), Some('ß'));
        let alt_gr = Level {
            alt_gr: true,
            ..Level::default()
        };
        assert_eq!(map.char_for(12, alt_gr), Some('\\'));
        let caps = Level {
            caps: true,
            ..Level::default()
        };
        assert_eq!(map.char_for(30, caps), Some('A'));
        assert_eq!(map.char_for(8, caps), Some('7'));
    }

    #[test]
    fn keys_mean_what_the_layout_says() {
        let map = Keymap::parse(GERMAN_AND_RUSSIAN);
        let level = Level::default();
        assert_eq!(map.key(58, level), Some(Key::Escape));
        assert_eq!(map.key(105, level), Some(Key::Left));
        assert_eq!(map.key(28, level), Some(Key::Enter));
        assert_eq!(map.key(21, level), Some(Key::Letter('z')));
        assert_eq!(map.key(8, level), None);
        let russian = Level { layout: 1, ..level };
        assert_eq!(map.key(30, russian), Some(Key::Letter('a')));
    }

    #[test]
    fn numeric_symbols_from_typing_tools_work() {
        let map = Keymap::parse(
            "<K1> = 9; <K2> = 10; <K3> = 11; key <K1> { [ 0x32 ] }; \
             key <K2> { [ 0xff0d ] }; key <K3> { [ 0x1000444 ] };",
        );
        assert_eq!(typed(&map, 1, false, 0), Some('2'));
        assert_eq!(map.key(1, Level::default()), None);
        assert_eq!(map.key(2, Level::default()), Some(Key::Enter));
        assert_eq!(typed(&map, 2, false, 0), None);
        assert_eq!(typed(&map, 3, false, 0), Some('ф'));
    }

    #[test]
    fn missing_keymaps_fall_back_to_us() {
        let map = Keymap::default();
        assert_eq!(typed(&map, 4, false, 0), Some('3'));
        assert_eq!(typed(&map, 53, true, 0), Some('?'));
        assert_eq!(typed(&map, 52, false, 0), Some('.'));
        assert_eq!(typed(&map, 82, false, 0), None);
        let num_lock = Level {
            num_lock: true,
            ..Level::default()
        };
        assert_eq!(map.char_for(82, num_lock), Some('0'));
        assert_eq!(typed(&map, 1, false, 0), None);
        assert_eq!(map.key(1, Level::default()), Some(Key::Escape));
        assert_eq!(map.key(31, Level::default()), Some(Key::Letter('s')));
        assert_eq!(map.key(80, Level::default()), Some(Key::Down));
        assert_eq!(map.key(80, num_lock), None);
    }
}
