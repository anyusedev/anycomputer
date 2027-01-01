//! Parse xdotool-style key strings ("ctrl+s", "Return", "cmd+shift+t",
//! "ctrl+a Delete") into enigo key presses.

use enigo::Key;

use crate::Error;

/// One chord: modifiers held while the final key is pressed.
#[derive(Debug, Clone, PartialEq)]
pub struct Chord {
    pub keys: Vec<Key>,
}

/// Parse a space-separated sequence of `+`-joined chords.
pub fn parse_sequence(s: &str) -> Result<Vec<Chord>, Error> {
    let chords: Vec<Chord> = s.split_whitespace().map(parse_chord).collect::<Result<_, _>>()?;
    if chords.is_empty() {
        return Err(Error::InvalidArgument("empty key string".into()));
    }
    Ok(chords)
}

pub fn parse_chord(s: &str) -> Result<Chord, Error> {
    // A literal "+" key is written "plus"; split on '+' otherwise.
    let parts: Vec<&str> = s.split('+').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(Error::InvalidArgument(format!("bad key chord {s:?} (write the + key as \"plus\")")));
    }
    let has_modifier = parts.len() > 1;
    let keys = parts.iter().map(|p| parse_key(p, has_modifier)).collect::<Result<_, _>>()?;
    Ok(Chord { keys })
}

fn parse_key(name: &str, in_chord: bool) -> Result<Key, Error> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        // With modifiers, "ctrl+C" means the C key, not shift+c.
        return Ok(Key::Unicode(if in_chord { c.to_ascii_lowercase() } else { c }));
    }
    let norm: String = name.chars().filter(|c| !matches!(c, '_' | '-' | ' ')).collect::<String>().to_ascii_lowercase();
    let key = match norm.as_str() {
        "ctrl" | "control" | "lctrl" | "controll" | "rctrl" | "controlr" => Key::Control,
        "shift" | "lshift" | "shiftl" | "rshift" | "shiftr" => Key::Shift,
        "alt" | "option" | "opt" | "altl" | "altr" | "lalt" | "ralt" => Key::Alt,
        // Command on macOS, the Windows key on Windows, Super on Linux.
        "cmd" | "command" | "super" | "superl" | "superr" | "meta" | "win" | "windows" => Key::Meta,
        "return" | "enter" | "kpenter" => Key::Return,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "space" => Key::Space,
        "up" | "uparrow" => Key::UpArrow,
        "down" | "downarrow" => Key::DownArrow,
        "left" | "leftarrow" => Key::LeftArrow,
        "right" | "rightarrow" => Key::RightArrow,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" | "prior" => Key::PageUp,
        "pagedown" | "next" => Key::PageDown,
        "capslock" => Key::CapsLock,
        #[cfg(not(target_os = "macos"))]
        "insert" => Key::Insert,
        "plus" => Key::Unicode('+'),
        "minus" => Key::Unicode('-'),
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        _ => return Err(Error::InvalidArgument(format!("unknown key {name:?}"))),
    };
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chords_and_sequences() {
        assert_eq!(parse_chord("ctrl+s").unwrap().keys, vec![Key::Control, Key::Unicode('s')]);
        assert_eq!(parse_chord("cmd+Shift+T").unwrap().keys, vec![Key::Meta, Key::Shift, Key::Unicode('t')]);
        assert_eq!(parse_chord("Return").unwrap().keys, vec![Key::Return]);
        assert_eq!(parse_chord("Page_Down").unwrap().keys, vec![Key::PageDown]);
        assert_eq!(parse_chord("A").unwrap().keys, vec![Key::Unicode('A')]);
        assert_eq!(parse_chord("ctrl+plus").unwrap().keys, vec![Key::Control, Key::Unicode('+')]);
        let seq = parse_sequence("ctrl+a BackSpace").unwrap();
        assert_eq!(seq.len(), 2);
        assert_eq!(seq[1].keys, vec![Key::Backspace]);
    }

    /// The keys that `computer.proto` promises.
    #[test]
    fn knows_the_keys_of_the_protocol() {
        let names = "ctrl shift alt cmd Return Tab Escape BackSpace Delete space Caps_Lock Up Down Left Right \
            Home End Page_Up Page_Down F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 F11 F12 a A é plus";
        parse_sequence(names).unwrap();
        #[cfg(not(target_os = "macos"))]
        parse_sequence("Insert").unwrap();
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse_sequence("   ").is_err());
        assert!(parse_chord("ctrl++").is_err());
        assert!(parse_chord("hyper").is_err());
    }
}
