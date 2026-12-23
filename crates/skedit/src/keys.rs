//! What terminals send for keys, as xterm does it.

use eframe::egui::{Key, Modifiers};

/// The bytes for a key that is not plain text. `app`: the program asked for the
/// other kind of arrow keys.
pub fn encode(key: Key, m: Modifiers, app: bool) -> Option<Vec<u8>> {
    let n = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    let esc = |rest: String| Some(format!("\x1b{rest}").into_bytes());
    let arrow = |c: char| match (n, app) {
        (1, true) => esc(format!("O{c}")),
        (1, false) => esc(format!("[{c}")),
        _ => esc(format!("[1;{n}{c}")),
    };
    let tilde = |code: u8| match n {
        1 => esc(format!("[{code}~")),
        _ => esc(format!("[{code};{n}~")),
    };
    let alt = |b: &[u8]| {
        let mut out = if m.alt { vec![0x1b] } else { vec![] };
        out.extend(b);
        Some(out)
    };
    match key {
        Key::ArrowUp => arrow('A'),
        Key::ArrowDown => arrow('B'),
        Key::ArrowRight => arrow('C'),
        Key::ArrowLeft => arrow('D'),
        Key::Home => arrow('H'),
        Key::End => arrow('F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F1 | Key::F2 | Key::F3 | Key::F4 => {
            let c = (b'P' + (key as u8 - Key::F1 as u8)) as char;
            if n == 1 { esc(format!("O{c}")) } else { esc(format!("[1;{n}{c}")) }
        }
        Key::F5 => tilde(15),
        Key::F6 => tilde(17),
        Key::F7 => tilde(18),
        Key::F8 => tilde(19),
        Key::F9 => tilde(20),
        Key::F10 => tilde(21),
        Key::F11 => tilde(23),
        Key::F12 => tilde(24),
        Key::Enter => alt(b"\r"),
        Key::Escape => alt(b"\x1b"),
        Key::Tab if m.shift => esc("[Z".into()),
        Key::Tab => alt(b"\t"),
        // A whole word, as it does everywhere else.
        Key::Backspace if m.ctrl => alt(b"\x17"),
        Key::Backspace => alt(b"\x7f"),
        Key::Space if m.ctrl => alt(b"\0"),
        _ if m.ctrl => {
            let c = match key {
                Key::OpenBracket => 0x1b,
                Key::Backslash => 0x1c,
                Key::CloseBracket => 0x1d,
                Key::Num6 => 0x1e,
                Key::Slash | Key::Minus => 0x1f,
                k => match k.name().as_bytes() {
                    [c @ b'A'..=b'Z'] => c & 0x1f,
                    _ => return None,
                },
            };
            alt(&[c])
        }
        // Everything else comes as text.
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_what_programs_expect() {
        const N: Modifiers = Modifiers::NONE;
        const C: Modifiers = Modifiers::CTRL;
        let e = |k, m, app| encode(k, m, app).map(|b| String::from_utf8(b).unwrap());
        let s = |t: &str| Some(t.to_string());
        assert_eq!(e(Key::ArrowUp, N, false), s("\x1b[A"));
        assert_eq!(e(Key::ArrowUp, N, true), s("\x1bOA"));
        assert_eq!(e(Key::ArrowLeft, C, true), s("\x1b[1;5D"));
        assert_eq!(e(Key::F1, N, false), s("\x1bOP"));
        assert_eq!(e(Key::F4, Modifiers::SHIFT, false), s("\x1b[1;2S"));
        assert_eq!(e(Key::F5, N, false), s("\x1b[15~"));
        assert_eq!(e(Key::C, C, false), s("\x03"));
        assert_eq!(e(Key::R, C.plus(Modifiers::ALT), false), s("\x1b\x12"));
        assert_eq!(e(Key::Tab, Modifiers::SHIFT, false), s("\x1b[Z"));
        assert_eq!(e(Key::A, N, false), None);
    }
}
