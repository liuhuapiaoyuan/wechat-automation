//! Keyboard input: port of uiautomation SendKeys / SendUnicodeChar.

use crate::util::sleep;
use crate::win;

pub const KEYDOWN_EXT: u32 = 0x0001;
pub const KEYUP_EXT: u32 = 0x0003;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Unicode(char),
    Vk { vk: u16, flags: u32 },
}

impl Event {
    pub fn is_unicode(&self) -> bool {
        matches!(self, Event::Unicode(_))
    }

    pub fn flags(&self) -> u32 {
        match self {
            Event::Unicode(_) => 0,
            Event::Vk { flags, .. } => *flags,
        }
    }

    pub fn is_key_up(&self) -> bool {
        match self {
            Event::Unicode(_) => false,
            Event::Vk { flags, .. } => flags & 0x0002 != 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum LastValue {
    Char(char),
    Vk(u16),
}

/// Hold keys: pressing one of these keeps the key down for the following characters.
pub fn is_hold_key(name: &str) -> bool {
    matches!(
        name,
        "WIN" | "LWIN" | "RWIN" | "SHIFT" | "LSHIFT" | "RSHIFT" | "CTRL" | "CONTROL" | "LCTRL"
            | "RCTRL" | "LCONTROL" | "ALT" | "LALT" | "RALT"
    )
}

/// Virtual key code for a special key name (already upper cased), if known.
pub fn special_key(name: &str) -> Option<u16> {
    let vk: u16 = match name {
        "LBUTTON" => 1,
        "RBUTTON" => 2,
        "CANCEL" => 3,
        "MBUTTON" => 4,
        "XBUTTON1" => 5,
        "XBUTTON2" => 6,
        "BACK" => 8,
        "TAB" => 9,
        "CLEAR" => 12,
        "RETURN" => 13,
        "ENTER" => 13,
        "SHIFT" => 16,
        "CTRL" => 17,
        "CONTROL" => 17,
        "ALT" => 18,
        "PAUSE" => 19,
        "CAPITAL" => 20,
        "KANA" => 21,
        "HANGUEL" => 21,
        "HANGUL" => 21,
        "JUNJA" => 23,
        "FINAL" => 24,
        "HANJA" => 25,
        "KANJI" => 25,
        "ESC" => 27,
        "ESCAPE" => 27,
        "CONVERT" => 28,
        "NONCONVERT" => 29,
        "ACCEPT" => 30,
        "MODECHANGE" => 31,
        "SPACE" => 32,
        "PRIOR" => 33,
        "PAGEUP" => 33,
        "NEXT" => 34,
        "PAGEDOWN" => 34,
        "END" => 35,
        "HOME" => 36,
        "LEFT" => 37,
        "UP" => 38,
        "RIGHT" => 39,
        "DOWN" => 40,
        "SELECT" => 41,
        "PRINT" => 42,
        "EXECUTE" => 43,
        "SNAPSHOT" => 44,
        "PRINTSCREEN" => 44,
        "INSERT" => 45,
        "INS" => 45,
        "DELETE" => 46,
        "DEL" => 46,
        "HELP" => 47,
        "WIN" => 91,
        "LWIN" => 91,
        "RWIN" => 92,
        "APPS" => 93,
        "SLEEP" => 95,
        "NUMPAD0" => 96,
        "NUMPAD1" => 97,
        "NUMPAD2" => 98,
        "NUMPAD3" => 99,
        "NUMPAD4" => 100,
        "NUMPAD5" => 101,
        "NUMPAD6" => 102,
        "NUMPAD7" => 103,
        "NUMPAD8" => 104,
        "NUMPAD9" => 105,
        "MULTIPLY" => 106,
        "ADD" => 107,
        "SEPARATOR" => 108,
        "SUBTRACT" => 109,
        "DECIMAL" => 110,
        "DIVIDE" => 111,
        "F1" => 112,
        "F2" => 113,
        "F3" => 114,
        "F4" => 115,
        "F5" => 116,
        "F6" => 117,
        "F7" => 118,
        "F8" => 119,
        "F9" => 120,
        "F10" => 121,
        "F11" => 122,
        "F12" => 123,
        "F13" => 124,
        "F14" => 125,
        "F15" => 126,
        "F16" => 127,
        "F17" => 128,
        "F18" => 129,
        "F19" => 130,
        "F20" => 131,
        "F21" => 132,
        "F22" => 133,
        "F23" => 134,
        "F24" => 135,
        "NUMLOCK" => 144,
        "SCROLL" => 145,
        "LSHIFT" => 160,
        "RSHIFT" => 161,
        "LCONTROL" => 162,
        "LCTRL" => 162,
        "RCONTROL" => 163,
        "RCTRL" => 163,
        "LALT" => 164,
        "RALT" => 165,
        "BROWSER_BACK" => 166,
        "BROWSER_FORWARD" => 167,
        "BROWSER_REFRESH" => 168,
        "BROWSER_STOP" => 169,
        "BROWSER_SEARCH" => 170,
        "BROWSER_FAVORITES" => 171,
        "BROWSER_HOME" => 172,
        "VOLUME_MUTE" => 173,
        "VOLUME_DOWN" => 174,
        "VOLUME_UP" => 175,
        "MEDIA_NEXT_TRACK" => 176,
        "MEDIA_PREV_TRACK" => 177,
        "MEDIA_STOP" => 178,
        "MEDIA_PLAY_PAUSE" => 179,
        "LAUNCH_MAIL" => 180,
        "LAUNCH_MEDIA_SELECT" => 181,
        "LAUNCH_APP1" => 182,
        "LAUNCH_APP2" => 183,
        "OEM_1" => 186,
        "OEM_PLUS" => 187,
        "OEM_COMMA" => 188,
        "OEM_MINUS" => 189,
        "OEM_PERIOD" => 190,
        "OEM_2" => 191,
        "OEM_3" => 192,
        "OEM_4" => 219,
        "OEM_5" => 220,
        "OEM_6" => 221,
        "OEM_7" => 222,
        "OEM_8" => 223,
        "OEM_102" => 226,
        "PROCESSKEY" => 229,
        "PACKET" => 231,
        "ATTN" => 246,
        "CRSEL" => 247,
        "EXSEL" => 248,
        "EREOF" => 249,
        "PLAY" => 250,
        "ZOOM" => 251,
        "NONAME" => 252,
        "PA1" => 253,
        "OEM_CLEAR" => 254,
        _ => return None,
    };
    Some(vk)
}

/// Virtual key code for a printable character (unshifted layout), if known.
pub fn character_code(c: char) -> Option<u16> {
    let vk: u16 = match c {
        '0' => 48,
        '1' => 49,
        '2' => 50,
        '3' => 51,
        '4' => 52,
        '5' => 53,
        '6' => 54,
        '7' => 55,
        '8' => 56,
        '9' => 57,
        'a' => 65,
        'A' => 65,
        'b' => 66,
        'B' => 66,
        'c' => 67,
        'C' => 67,
        'd' => 68,
        'D' => 68,
        'e' => 69,
        'E' => 69,
        'f' => 70,
        'F' => 70,
        'g' => 71,
        'G' => 71,
        'h' => 72,
        'H' => 72,
        'i' => 73,
        'I' => 73,
        'j' => 74,
        'J' => 74,
        'k' => 75,
        'K' => 75,
        'l' => 76,
        'L' => 76,
        'm' => 77,
        'M' => 77,
        'n' => 78,
        'N' => 78,
        'o' => 79,
        'O' => 79,
        'p' => 80,
        'P' => 80,
        'q' => 81,
        'Q' => 81,
        'r' => 82,
        'R' => 82,
        's' => 83,
        'S' => 83,
        't' => 84,
        'T' => 84,
        'u' => 85,
        'U' => 85,
        'v' => 86,
        'V' => 86,
        'w' => 87,
        'W' => 87,
        'x' => 88,
        'X' => 88,
        'y' => 89,
        'Y' => 89,
        'z' => 90,
        'Z' => 90,
        ' ' => 32,
        '`' => 192,
        '-' => 189,
        '=' => 187,
        '[' => 219,
        ']' => 221,
        '\\' => 220,
        ';' => 186,
        '\'' => 222,
        ',' => 188,
        '.' => 190,
        '/' => 191,
        _ => return None,
    };
    Some(vk)
}

fn find_char(chars: &[char], from: usize, target: char) -> Option<usize> {
    if from >= chars.len() {
        return None;
    }
    let mut i = from;
    while i < chars.len() {
        if chars[i] == target {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn collect_chars(chars: &[char]) -> String {
    chars.iter().collect()
}

/// Parses a SendKeys expression into the exact key event list Python would produce.
pub fn build_events(text: &str) -> Result<Vec<Event>, String> {
    let chars: Vec<char> = text.chars().collect();
    let length = chars.len();
    let mut events: Vec<Event> = Vec::new();
    let mut i = 0usize;
    let mut insert_index = 0usize;
    let mut hold = false;
    let mut include = false;
    let mut last: Option<LastValue> = None;

    while i < length {
        let ch = chars[i];
        if ch == '{' {
            let mut rindex = find_char(&chars, i, '}');
            if rindex == Some(i + 1) {
                rindex = find_char(&chars, i + 2, '}');
            }
            let rindex = match rindex {
                Some(r) => r,
                None => {
                    // Python reference (uiautomation.py SendKeys):
                    //   raise ValueError('"{" or "{}" is not valid, use "{{}" for "{", use "{}}" for "}"')
                    return Err(
                        "\"{\" or \"{}\" is not valid, use \"{{}\" for \"{\", use \"{}}\" for \"}\""
                            .to_string(),
                    )
                }
            };
            let key_str = collect_chars(&chars[i + 1..rindex]);
            let key: Vec<&str> = key_str.split(' ').filter(|s| !s.is_empty()).collect();
            if key.is_empty() {
                return Err(format!(
                    "\"{}\" is not valid, use \"{{Space}}\" or \" \" for \" \"",
                    collect_chars(&chars[i..=rindex])
                ));
            }
            let second_is_digits =
                key.len() == 2 && !key[1].is_empty() && key[1].chars().all(|c| c.is_ascii_digit());
            if (key.len() == 2 && !second_is_digits) || key.len() > 2 {
                return Err(format!(
                    "\"{}\" is not valid",
                    collect_chars(&chars[i..=rindex])
                ));
            }
            let upper = key[0].to_uppercase();
            let count: usize = if key.len() > 1 {
                key[1]
                    .parse::<usize>()
                    .map_err(|_| format!("\"{}\" is not valid", collect_chars(&chars[i..=rindex])))?
            } else {
                1
            };
            let mut key_chars = key[0].chars();
            let first_key_char: char = key_chars.next().unwrap_or(' ');
            // Python only accepts a special key name or a single character in a
            // brace token. A longer token such as "{abc}" is appended as one
            // UnicodeChar and SendUnicodeChar's ord(char) then raises TypeError
            // ("ord() expected a character, but string of length 3 found").
            // Fail up front with the parser's own '"{}" is not valid' convention
            // instead of silently typing just the first character.
            if special_key(&upper).is_none() && key_chars.next().is_some() {
                return Err(format!(
                    "\"{}\" is not valid",
                    collect_chars(&chars[i..=rindex])
                ));
            }

            for _ in 0..count {
                if hold {
                    if let Some(vk) = special_key(&upper) {
                        if last == Some(LastValue::Vk(vk)) {
                            insert_index += 1;
                        }
                        events.insert(insert_index, Event::Vk { vk, flags: KEYDOWN_EXT });
                        events.insert(insert_index + 1, Event::Vk { vk, flags: KEYUP_EXT });
                        last = Some(LastValue::Vk(vk));
                    } else if let Some(vk) = character_code(first_key_char) {
                        if last == Some(LastValue::Vk(vk)) {
                            insert_index += 1;
                        }
                        events.insert(insert_index, Event::Vk { vk, flags: KEYDOWN_EXT });
                        events.insert(insert_index + 1, Event::Vk { vk, flags: KEYUP_EXT });
                        last = Some(LastValue::Vk(vk));
                    } else {
                        events.insert(insert_index, Event::Unicode(first_key_char));
                        last = Some(LastValue::Char(first_key_char));
                    }
                    if include {
                        insert_index += 1;
                    } else if is_hold_key(&upper) {
                        insert_index += 1;
                    } else {
                        hold = false;
                    }
                } else if let Some(vk) = special_key(&upper) {
                    events.push(Event::Vk { vk, flags: KEYDOWN_EXT });
                    events.push(Event::Vk { vk, flags: KEYUP_EXT });
                    last = Some(LastValue::Vk(vk));
                    if is_hold_key(&upper) {
                        hold = true;
                        insert_index = events.len() - 1;
                    } else {
                        hold = false;
                    }
                } else {
                    events.push(Event::Unicode(first_key_char));
                    last = Some(LastValue::Char(first_key_char));
                }
            }
            i = rindex + 1;
        } else if ch == '(' {
            if hold {
                include = true;
            } else {
                events.push(Event::Unicode(ch));
                last = Some(LastValue::Char(ch));
            }
            i += 1;
        } else if ch == ')' {
            if hold {
                include = false;
                hold = false;
            } else {
                events.push(Event::Unicode(ch));
                last = Some(LastValue::Char(ch));
            }
            i += 1;
        } else if hold {
            if let Some(vk) = character_code(ch) {
                if include && last == Some(LastValue::Vk(vk)) {
                    insert_index += 1;
                }
                events.insert(insert_index, Event::Vk { vk, flags: KEYDOWN_EXT });
                events.insert(insert_index + 1, Event::Vk { vk, flags: KEYUP_EXT });
                last = Some(LastValue::Vk(vk));
            } else {
                events.push(Event::Unicode(ch));
                last = Some(LastValue::Char(ch));
            }
            if include {
                insert_index += 1;
            } else {
                hold = false;
            }
            i += 1;
        } else {
            events.push(Event::Unicode(ch));
            last = Some(LastValue::Char(ch));
            i += 1;
        }
    }
    Ok(events)
}

/// Scan code for a virtual key, mirroring uiautomation _VKtoSC.
pub fn vk_to_sc(key: u16) -> u8 {
    let fixed: Option<u32> = match key {
        0xA0 => Some(0x02A),
        0xA1 => Some(0x136),
        0xA2 => Some(0x01D),
        0xA3 => Some(0x11D),
        0xA4 => Some(0x038),
        0xA5 => Some(0x138),
        0x5B => Some(0x15B),
        0x5C => Some(0x15C),
        0x60 => Some(0x52),
        0x61 => Some(0x4F),
        0x62 => Some(0x50),
        0x63 => Some(0x51),
        0x64 => Some(0x4B),
        0x65 => Some(0x4C),
        0x66 => Some(0x4D),
        0x67 => Some(0x47),
        0x68 => Some(0x48),
        0x69 => Some(0x49),
        0x6E => Some(0x53),
        0x90 => Some(0x145),
        0x6F => Some(0x135),
        0x6A => Some(0x037),
        0x6D => Some(0x04A),
        0x6B => Some(0x04E),
        _ => None,
    };
    if let Some(sc) = fixed {
        return sc as u8;
    }
    let mut scan = win::map_virtual_key(key as u32);
    if scan == 0 {
        return 0;
    }
    if matches!(key, 0x5D | 0x03 | 0x2C | 0x6F | 0x90) {
        scan |= 0x0100;
    }
    scan as u8
}

/// Sends a SendKeys expression through the OS exactly like Python does.
pub fn send_keys(text: &str, interval: f64) -> Result<(), String> {
    let events = build_events(text)?;
    send_events(&events, interval);
    Ok(())
}

pub fn send_events(events: &[Event], interval: f64) {
    let hotkey_interval = 0.01;
    let len = events.len();
    for (i, event) in events.iter().enumerate() {
        match event {
            Event::Unicode(c) => {
                win::send_unicode_char(*c);
                sleep(interval);
            }
            Event::Vk { vk, flags } => {
                let scan = vk_to_sc(*vk);
                win::keybd_event_vk(*vk as u8, scan, *flags);
                if i + 1 == len {
                    sleep(interval);
                } else if *flags & 0x0002 != 0 {
                    let next = &events[i + 1];
                    if next.is_unicode() || !next.is_key_up() {
                        sleep(interval);
                    } else {
                        sleep(hotkey_interval);
                    }
                } else {
                    sleep(hotkey_interval);
                }
            }
        }
    }
}

/// SendKeys with the default interval used by the Python client.
pub fn send_keys_default(text: &str) -> Result<(), String> {
    send_keys(text, 0.01)
}

/// Escapes literal text so SendKeys types it instead of interpreting braces.
pub fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '{' => out.push_str("{{}"),
            '}' => out.push_str("{}}"),
            '\n' => out.push_str("{Shift}{Enter}"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn describe(events: &[Event]) -> Vec<String> {
        events
            .iter()
            .map(|e| match e {
                Event::Unicode(c) => format!("U:{}", c),
                Event::Vk { vk, flags } => {
                    if flags & 0x0002 != 0 {
                        format!("Up@{}", vk)
                    } else {
                        format!("Dn@{}", vk)
                    }
                }
            })
            .collect()
    }

    #[test]
    fn ctrl_f() {
        let e = build_events("{Ctrl}f").unwrap();
        assert_eq!(describe(&e), vec!["Dn@17", "Dn@70", "Up@70", "Up@17"]);
    }

    #[test]
    fn ctrl_alt_w() {
        let e = build_events("{Ctrl}{Alt}w").unwrap();
        assert_eq!(
            describe(&e),
            vec!["Dn@17", "Dn@18", "Dn@87", "Up@87", "Up@18", "Up@17"]
        );
    }

    #[test]
    fn shift_enter() {
        let e = build_events("{Shift}{Enter}").unwrap();
        assert_eq!(describe(&e), vec!["Dn@16", "Dn@13", "Up@13", "Up@16"]);
    }

    #[test]
    fn ctrl_a_back() {
        let e = build_events("{Ctrl}a{Back}").unwrap();
        assert_eq!(
            describe(&e),
            vec!["Dn@17", "Dn@65", "Up@65", "Up@17", "Dn@8", "Up@8"]
        );
    }

    #[test]
    fn plain_text_is_unicode() {
        let e = build_events("ab1").unwrap();
        assert_eq!(describe(&e), vec!["U:a", "U:b", "U:1"]);
    }

    #[test]
    fn braces_escape() {
        let e = build_events("{{}").unwrap();
        assert_eq!(describe(&e), vec!["U:{"]);
        let e = build_events("{}}").unwrap();
        assert_eq!(describe(&e), vec!["U:}"]);
    }

    #[test]
    fn repeats() {
        let e = build_events("{a 3}").unwrap();
        assert_eq!(describe(&e), vec!["U:a", "U:a", "U:a"]);
    }

    #[test]
    fn escape_text_braces() {
        assert_eq!(escape_text("a{b}c"), "a{{}b{}}c");
    }

    #[test]
    fn invalid_expression() {
        assert!(build_events("{Ctrl").is_err());
    }

    #[test]
    fn multi_char_token_is_rejected() {
        // Python forwards the token as one UnicodeChar and ord() raises;
        // we reject it up front instead of typing only 'a'.
        let err = build_events("{abc}").unwrap_err();
        assert_eq!(err, "\"{abc}\" is not valid");
        assert!(build_events("{ab 3}").is_err());
    }

    #[test]
    fn unclosed_brace_message_matches_python() {
        let err = build_events("{Ctrl").unwrap_err();
        assert_eq!(
            err,
            "\"{\" or \"{}\" is not valid, use \"{{}\" for \"{\", use \"{}}\" for \"}\""
        );
    }
}
