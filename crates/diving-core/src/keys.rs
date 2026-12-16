//! Key names and combinations: "ctrl+s", "alt+f4", "win+r", "shift+tab",
//! sequences such as "ctrl+a, delete". Parsed once here into virtual-key
//! codes; the Windows platform turns them into SendInput records.

use serde::{Deserialize, Serialize};
use std::fmt;

/// A Windows virtual-key code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Vk(pub u16);

pub mod vk {
    use super::Vk;
    pub const BACK: Vk = Vk(0x08);
    pub const TAB: Vk = Vk(0x09);
    pub const RETURN: Vk = Vk(0x0D);
    pub const SHIFT: Vk = Vk(0x10);
    pub const CONTROL: Vk = Vk(0x11);
    pub const MENU: Vk = Vk(0x12); // Alt
    pub const PAUSE: Vk = Vk(0x13);
    pub const CAPITAL: Vk = Vk(0x14);
    pub const ESCAPE: Vk = Vk(0x1B);
    pub const SPACE: Vk = Vk(0x20);
    pub const PRIOR: Vk = Vk(0x21); // Page Up
    pub const NEXT: Vk = Vk(0x22); // Page Down
    pub const END: Vk = Vk(0x23);
    pub const HOME: Vk = Vk(0x24);
    pub const LEFT: Vk = Vk(0x25);
    pub const UP: Vk = Vk(0x26);
    pub const RIGHT: Vk = Vk(0x27);
    pub const DOWN: Vk = Vk(0x28);
    pub const SNAPSHOT: Vk = Vk(0x2C); // Print Screen
    pub const INSERT: Vk = Vk(0x2D);
    pub const DELETE: Vk = Vk(0x2E);
    pub const LWIN: Vk = Vk(0x5B);
    pub const RWIN: Vk = Vk(0x5C);
    pub const APPS: Vk = Vk(0x5D);
    pub const NUMPAD0: Vk = Vk(0x60);
    pub const MULTIPLY: Vk = Vk(0x6A);
    pub const ADD: Vk = Vk(0x6B);
    pub const SUBTRACT: Vk = Vk(0x6D);
    pub const DECIMAL: Vk = Vk(0x6E);
    pub const DIVIDE: Vk = Vk(0x6F);
    pub const F1: Vk = Vk(0x70);
    pub const NUMLOCK: Vk = Vk(0x90);
    pub const SCROLL: Vk = Vk(0x91);
    pub const LSHIFT: Vk = Vk(0xA0);
    pub const RSHIFT: Vk = Vk(0xA1);
    pub const LCONTROL: Vk = Vk(0xA2);
    pub const RCONTROL: Vk = Vk(0xA3);
    pub const LMENU: Vk = Vk(0xA4);
    pub const RMENU: Vk = Vk(0xA5);
}

/// Keys that need KEYEVENTF_EXTENDEDKEY so Windows does not read them as
/// their numeric-keypad twins (Home vs. keypad 7, and so on).
pub fn is_extended(k: Vk) -> bool {
    matches!(
        k.0,
        0x21..=0x28 // page up/down, end, home, arrows
            | 0x2C | 0x2D | 0x2E // print screen, insert, delete
            | 0x5B | 0x5C | 0x5D // windows keys, apps
            | 0x6F // divide
            | 0x90 // num lock
            | 0xA3 | 0xA5 // right ctrl, right alt
            | 0xA6..=0xB7 // browser, volume, media, launch keys
    )
}

pub fn is_modifier(k: Vk) -> bool {
    matches!(k.0, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

/// One key name to its code. Names are case-insensitive; common aliases
/// are accepted. Punctuation keys use their US-layout positions.
pub fn lookup(name: &str) -> Option<Vk> {
    let n = name.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    let n = n.as_str();
    if n.chars().count() == 1 {
        let c = n.chars().next()?;
        return match c {
            'a'..='z' => Some(Vk(c.to_ascii_uppercase() as u16)),
            '0'..='9' => Some(Vk(c as u16)),
            ' ' => Some(vk::SPACE),
            '+' | '=' => Some(Vk(0xBB)),
            '-' => Some(Vk(0xBD)),
            ',' => Some(Vk(0xBC)),
            '.' => Some(Vk(0xBE)),
            '/' => Some(Vk(0xBF)),
            '`' => Some(Vk(0xC0)),
            ';' => Some(Vk(0xBA)),
            '\'' => Some(Vk(0xDE)),
            '[' => Some(Vk(0xDB)),
            '\\' => Some(Vk(0xDC)),
            ']' => Some(Vk(0xDD)),
            _ => None,
        };
    }
    if let Some(num) = n.strip_prefix('f')
        && let Ok(i) = num.parse::<u16>()
        && (1..=24).contains(&i)
    {
        return Some(Vk(vk::F1.0 + i - 1));
    }
    for prefix in ["numpad", "num", "kp"] {
        if let Some(d) = n.strip_prefix(prefix)
            && let Some(d) = d.strip_prefix('_').or(Some(d))
            && d.len() == 1
            && let Some(i) = d.chars().next().and_then(|c| c.to_digit(10))
        {
            return Some(Vk(vk::NUMPAD0.0 + i as u16));
        }
    }
    Some(match n {
        "ctrl" | "control" => vk::CONTROL,
        "lctrl" | "left_ctrl" | "lcontrol" => vk::LCONTROL,
        "rctrl" | "right_ctrl" | "rcontrol" => vk::RCONTROL,
        "shift" => vk::SHIFT,
        "lshift" | "left_shift" => vk::LSHIFT,
        "rshift" | "right_shift" => vk::RSHIFT,
        "alt" | "menu" | "option" => vk::MENU,
        "lalt" | "left_alt" => vk::LMENU,
        "ralt" | "right_alt" | "altgr" | "alt_gr" => vk::RMENU,
        "win" | "windows" | "super" | "meta" | "cmd" | "command" | "lwin" | "start" => vk::LWIN,
        "rwin" => vk::RWIN,
        "enter" | "return" => vk::RETURN,
        "esc" | "escape" => vk::ESCAPE,
        "tab" => vk::TAB,
        "space" | "spacebar" => vk::SPACE,
        "backspace" | "back" | "bksp" => vk::BACK,
        "delete" | "del" => vk::DELETE,
        "insert" | "ins" => vk::INSERT,
        "home" => vk::HOME,
        "end" => vk::END,
        "pageup" | "page_up" | "pgup" | "prior" => vk::PRIOR,
        "pagedown" | "page_down" | "pgdn" | "next" => vk::NEXT,
        "left" | "arrowleft" | "arrow_left" => vk::LEFT,
        "right" | "arrowright" | "arrow_right" => vk::RIGHT,
        "up" | "arrowup" | "arrow_up" => vk::UP,
        "down" | "arrowdown" | "arrow_down" => vk::DOWN,
        "capslock" | "caps_lock" | "caps" => vk::CAPITAL,
        "numlock" | "num_lock" => vk::NUMLOCK,
        "scrolllock" | "scroll_lock" => vk::SCROLL,
        "printscreen" | "print_screen" | "prtsc" | "prtscr" | "snapshot" => vk::SNAPSHOT,
        "pause" | "break" => vk::PAUSE,
        "apps" | "context_menu" | "contextmenu" => vk::APPS,
        "plus" | "equal" | "equals" => Vk(0xBB),
        "minus" | "hyphen" => Vk(0xBD),
        "comma" => Vk(0xBC),
        "period" | "dot" => Vk(0xBE),
        "slash" => Vk(0xBF),
        "backquote" | "backtick" | "grave" => Vk(0xC0),
        "semicolon" => Vk(0xBA),
        "quote" | "apostrophe" => Vk(0xDE),
        "bracketleft" | "left_bracket" => Vk(0xDB),
        "backslash" => Vk(0xDC),
        "bracketright" | "right_bracket" => Vk(0xDD),
        "multiply" | "numpad_multiply" => vk::MULTIPLY,
        "add" | "numpad_add" => vk::ADD,
        "subtract" | "numpad_subtract" => vk::SUBTRACT,
        "decimal" | "numpad_decimal" => vk::DECIMAL,
        "divide" | "numpad_divide" => vk::DIVIDE,
        "browser_back" => Vk(0xA6),
        "browser_forward" => Vk(0xA7),
        "browser_refresh" => Vk(0xA8),
        "browser_stop" => Vk(0xA9),
        "browser_search" => Vk(0xAA),
        "browser_favorites" => Vk(0xAB),
        "browser_home" => Vk(0xAC),
        "volume_mute" | "mute" => Vk(0xAD),
        "volume_down" => Vk(0xAE),
        "volume_up" => Vk(0xAF),
        "media_next" | "next_track" => Vk(0xB0),
        "media_prev" | "media_previous" | "prev_track" => Vk(0xB1),
        "media_stop" => Vk(0xB2),
        "media_play_pause" | "play_pause" => Vk(0xB3),
        _ => return None,
    })
}

/// The canonical display name of a key, as used in logs and policy rules.
pub fn name(k: Vk) -> String {
    match k.0 {
        0x41..=0x5A | 0x30..=0x39 => ((k.0 as u8) as char).to_string(),
        0x70..=0x87 => format!("F{}", k.0 - 0x70 + 1),
        0x60..=0x69 => format!("Numpad{}", k.0 - 0x60),
        _ => match k {
            vk::CONTROL | vk::LCONTROL => "Ctrl",
            vk::RCONTROL => "RCtrl",
            vk::SHIFT | vk::LSHIFT => "Shift",
            vk::RSHIFT => "RShift",
            vk::MENU | vk::LMENU => "Alt",
            vk::RMENU => "AltGr",
            vk::LWIN | vk::RWIN => "Win",
            vk::RETURN => "Enter",
            vk::ESCAPE => "Esc",
            vk::TAB => "Tab",
            vk::SPACE => "Space",
            vk::BACK => "Backspace",
            vk::DELETE => "Delete",
            vk::INSERT => "Insert",
            vk::HOME => "Home",
            vk::END => "End",
            vk::PRIOR => "PageUp",
            vk::NEXT => "PageDown",
            vk::LEFT => "Left",
            vk::RIGHT => "Right",
            vk::UP => "Up",
            vk::DOWN => "Down",
            vk::CAPITAL => "CapsLock",
            vk::NUMLOCK => "NumLock",
            vk::SCROLL => "ScrollLock",
            vk::SNAPSHOT => "PrintScreen",
            vk::PAUSE => "Pause",
            vk::APPS => "Apps",
            Vk(0xBB) => "Plus",
            Vk(0xBD) => "Minus",
            Vk(0xBC) => "Comma",
            Vk(0xBE) => "Period",
            Vk(0xBF) => "Slash",
            Vk(0xC0) => "Backquote",
            Vk(0xBA) => "Semicolon",
            Vk(0xDE) => "Quote",
            Vk(0xDB) => "BracketLeft",
            Vk(0xDC) => "Backslash",
            Vk(0xDD) => "BracketRight",
            _ => return format!("VK_{:#04X}", k.0),
        }
        .to_string(),
    }
}

/// Modifier keys held while `key` is pressed.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Combo {
    pub modifiers: Vec<Vk>,
    pub key: Vk,
}

impl Combo {
    /// Canonical form: modifiers in Ctrl, Shift, Alt, Win order, then the key.
    pub fn canonical(&self) -> String {
        let mut parts: Vec<String> = self.modifiers.iter().map(|m| name(*m)).collect();
        parts.push(name(self.key));
        parts.join("+")
    }

    pub fn has(&self, m: Vk) -> bool {
        self.modifiers.iter().any(|x| same_modifier(*x, m))
    }
}

impl fmt::Display for Combo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical())
    }
}

fn modifier_rank(k: Vk) -> u8 {
    match k.0 {
        0x11 | 0xA2 | 0xA3 => 0,
        0x10 | 0xA0 | 0xA1 => 1,
        0x12 | 0xA4 | 0xA5 => 2,
        _ => 3,
    }
}

/// Ctrl matches LCtrl and RCtrl, and so on.
pub fn same_modifier(a: Vk, b: Vk) -> bool {
    a == b || (is_modifier(a) && is_modifier(b) && modifier_rank(a) == modifier_rank(b))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyError(pub String);

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Parse one combination such as "ctrl+shift+s" or "Alt+F4". A literal
/// plus key is written "ctrl+plus" (or "ctrl++").
pub fn parse_combo(s: &str) -> Result<Combo, KeyError> {
    let s = s.trim();
    if s.is_empty() {
        return Err(KeyError("empty key combination".into()));
    }
    let mut parts: Vec<&str> = Vec::new();
    let mut rest = s;
    // Split on '+' but keep a trailing "+" as the plus key ("ctrl++").
    while !rest.is_empty() {
        match rest.find('+') {
            Some(0) => {
                parts.push("+");
                rest = &rest[1..];
                rest = rest.strip_prefix('+').unwrap_or(rest);
            }
            Some(i) => {
                parts.push(&rest[..i]);
                rest = &rest[i + 1..];
                if rest.is_empty() {
                    return Err(KeyError(format!(
                        "'{s}' ends with '+': name the key, e.g. ctrl+plus"
                    )));
                }
            }
            None => {
                parts.push(rest);
                rest = "";
            }
        }
    }
    let mut keys = Vec::with_capacity(parts.len());
    for p in &parts {
        let p = p.trim();
        let k = lookup(p).ok_or_else(|| KeyError(format!("unknown key '{p}' in '{s}'")))?;
        keys.push(k);
    }
    let key = keys
        .pop()
        .ok_or_else(|| KeyError(format!("no key in '{s}'")))?;
    let mut modifiers = Vec::new();
    for m in keys {
        if !is_modifier(m) {
            return Err(KeyError(format!(
                "'{}' in '{s}' is not a modifier; only Ctrl, Shift, Alt and Win can be held. \
                 Send separate keys as a sequence instead",
                name(m)
            )));
        }
        if !modifiers.iter().any(|x: &Vk| same_modifier(*x, m)) {
            modifiers.push(m);
        }
    }
    modifiers.sort_by_key(|m| modifier_rank(*m));
    Ok(Combo { modifiers, key })
}

/// Parse a sequence: "ctrl+a, delete" or "ctrl+a delete" (comma or space separated).
pub fn parse_sequence(s: &str) -> Result<Vec<Combo>, KeyError> {
    // "ctrl + c" is one combination: drop the spaces around each '+' first.
    let mut joined = String::with_capacity(s.len());
    for part in s.replace(',', " ").split('+') {
        if !joined.is_empty() {
            while joined.ends_with(' ') {
                joined.pop();
            }
            joined.push('+');
            joined.push_str(part.trim_start());
        } else {
            joined.push_str(part);
        }
    }
    let items: Vec<&str> = joined.split_whitespace().collect();
    if items.is_empty() {
        return Err(KeyError("no keys given".into()));
    }
    items.into_iter().map(parse_combo).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_digits_and_function_keys() {
        assert_eq!(lookup("a"), Some(Vk(0x41)));
        assert_eq!(lookup("Z"), Some(Vk(0x5A)));
        assert_eq!(lookup("7"), Some(Vk(0x37)));
        assert_eq!(lookup("F1"), Some(Vk(0x70)));
        assert_eq!(lookup("f24"), Some(Vk(0x87)));
        assert_eq!(lookup("f25"), None);
        assert_eq!(lookup("numpad5"), Some(Vk(0x65)));
        assert_eq!(lookup("num_0"), Some(Vk(0x60)));
        assert_eq!(lookup("Page Down"), Some(vk::NEXT));
        assert_eq!(lookup("bogus"), None);
    }

    #[test]
    fn combos_are_canonical() {
        let c = parse_combo("shift+ctrl+S").unwrap();
        assert_eq!(c.canonical(), "Ctrl+Shift+S");
        assert_eq!(parse_combo("Alt+F4").unwrap().canonical(), "Alt+F4");
        assert_eq!(parse_combo("win+r").unwrap().canonical(), "Win+R");
        assert_eq!(parse_combo("cmd+r").unwrap().canonical(), "Win+R");
        assert_eq!(parse_combo("enter").unwrap().canonical(), "Enter");
        assert_eq!(parse_combo("ctrl+plus").unwrap().key, Vk(0xBB));
        assert_eq!(parse_combo("ctrl++").unwrap().key, Vk(0xBB));
        assert_eq!(parse_combo(" ctrl + c ").unwrap().canonical(), "Ctrl+C");
        // Duplicated modifiers collapse.
        assert_eq!(parse_combo("ctrl+lctrl+a").unwrap().modifiers.len(), 1);
    }

    #[test]
    fn bad_combos_explain_themselves() {
        assert!(parse_combo("").is_err());
        assert!(
            parse_combo("ctrl+")
                .unwrap_err()
                .0
                .contains("ends with '+'")
        );
        assert!(parse_combo("a+b").unwrap_err().0.contains("not a modifier"));
        assert!(
            parse_combo("ctrl+nope")
                .unwrap_err()
                .0
                .contains("unknown key 'nope'")
        );
    }

    #[test]
    fn sequences() {
        let s = parse_sequence("ctrl+a, delete").unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[1].canonical(), "Delete");
        assert_eq!(parse_sequence("tab tab enter").unwrap().len(), 3);
        assert!(parse_sequence("  ").is_err());
        let spaced = parse_sequence("ctrl + c, ctrl + v").unwrap();
        assert_eq!(
            spaced.iter().map(|c| c.canonical()).collect::<Vec<_>>(),
            ["Ctrl+C", "Ctrl+V"]
        );
        assert_eq!(parse_sequence("ctrl++").unwrap()[0].key, Vk(0xBB));
    }

    #[test]
    fn extended_keys() {
        for k in [
            vk::LEFT,
            vk::DELETE,
            vk::HOME,
            vk::RCONTROL,
            vk::RMENU,
            vk::LWIN,
            vk::DIVIDE,
        ] {
            assert!(is_extended(k), "{}", name(k));
        }
        for k in [vk::RETURN, vk::ESCAPE, Vk(0x41), vk::LCONTROL, vk::NUMPAD0] {
            assert!(!is_extended(k), "{}", name(k));
        }
    }

    #[test]
    fn modifier_matching() {
        let c = parse_combo("lctrl+shift+x").unwrap();
        assert!(c.has(vk::CONTROL));
        assert!(c.has(vk::RSHIFT));
        assert!(!c.has(vk::MENU));
    }
}
