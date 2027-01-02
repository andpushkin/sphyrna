//! What a key sends to a machine: what an xterm would send, which both the serial port and the keyboard of sphyrna know.
use gpui_kit::Keystroke;

/// Cursor keys have two codes, and the guest says which it wants.
pub fn bytes(k: &Keystroke, application: bool) -> Option<Vec<u8>> {
    let m = k.modifiers;
    if m.platform || m.function { return None }
    let number = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.control as u8;
    let letter = |c: char| if number > 1 { format!("\x1b[1;{number}{c}") } else if application { format!("\x1bO{c}") } else { format!("\x1b[{c}") };
    let first = |c: char| if number > 1 { format!("\x1b[1;{number}{c}") } else { format!("\x1bO{c}") };
    let tilde = |n: u8| if number > 1 { format!("\x1b[{n};{number}~") } else { format!("\x1b[{n}~") };
    // Alt puts an escape before anything else.
    let plain = |s: &str| if m.alt { format!("\x1b{s}") } else { s.to_string() };
    let s = match k.key.as_str() {
        "enter" => plain("\r"),
        "tab" => if m.shift { "\x1b[Z".into() } else { plain("\t") },
        "escape" => plain("\x1b"),
        "backspace" => plain(if m.control { "\x08" } else { "\x7f" }),
        "space" => plain(if m.control { "\0" } else { " " }),
        "up" => letter('A'), "down" => letter('B'), "right" => letter('C'), "left" => letter('D'), "home" => letter('H'), "end" => letter('F'),
        "insert" => tilde(2), "delete" => tilde(3), "pageup" => tilde(5), "pagedown" => tilde(6),
        "f1" => first('P'), "f2" => first('Q'), "f3" => first('R'), "f4" => first('S'), "f5" => tilde(15),
        "f6" => tilde(17), "f7" => tilde(18), "f8" => tilde(19), "f9" => tilde(20), "f10" => tilde(21), "f11" => tilde(23), "f12" => tilde(24),
        key if m.control => plain(&(control(key)? as char).to_string()),
        key => match &k.key_char {
            Some(c) if !c.is_empty() => plain(c),
            _ if key.chars().count() == 1 => plain(&if m.shift { key.to_uppercase() } else { key.into() }),
            _ => return None,
        },
    };
    Some(s.into_bytes())
}
fn control(key: &str) -> Option<u8> {
    let &[c] = key.as_bytes() else { return None };
    Some(match c.to_ascii_lowercase() {
        c @ b'a'..=b'z' => c - b'a' + 1,
        b'@' | b'2' => 0, b'[' | b'3' => 27, b'\\' | b'4' => 28, b']' | b'5' => 29, b'^' | b'6' => 30, b'_' | b'-' | b'/' | b'7' => 31, b'?' | b'8' => 127,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn typed(s: &'static str) -> String { String::from_utf8(bytes(&Keystroke::parse(s).unwrap(), false).unwrap()).unwrap() }
    #[test]
    fn as_an_xterm() {
        for (k, want) in [
            ("a", "a"), ("shift-a", "A"), ("enter", "\r"), ("tab", "\t"), ("shift-tab", "\x1b[Z"), ("ctrl-c", "\x03"), ("ctrl-a", "\x01"), ("ctrl-alt-c", "\x1b\x03"),
            ("alt-b", "\x1bb"), ("up", "\x1b[A"), ("ctrl-left", "\x1b[1;5D"), ("f1", "\x1bOP"), ("shift-f5", "\x1b[15;2~"), ("delete", "\x1b[3~"), ("backspace", "\x7f"), ("ctrl-space", "\0"),
        ] { assert_eq!(typed(k), want, "{k}") }
        assert_eq!(bytes(&Keystroke::parse("up").unwrap(), true).unwrap(), b"\x1bOA");
        assert_eq!(bytes(&Keystroke::parse("cmd-q").unwrap(), false), None);
        assert_eq!(bytes(&Keystroke { key: "ж".into(), key_char: Some("Ж".into()), ..Keystroke::default() }, false).unwrap(), "Ж".as_bytes());
    }
}
