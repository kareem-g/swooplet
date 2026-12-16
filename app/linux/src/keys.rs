//! Names of keys -> the numbers that X11 and Wayland share for them.
pub const CTRL: u32 = 0xffe3;
pub const SHIFT: u32 = 0xffe1;
pub const ALT: u32 = 0xffe9;
pub const SUPER: u32 = 0xffeb;
pub const ENTER: u32 = 0xff0d;

pub fn of_char(c: char) -> u32 {
    match c {
        '\n' | '\r' => ENTER,
        '\t' => 0xff09,
        ' '..='~' | '\u{a0}'..='\u{ff}' => c as u32,
        c => 0x0100_0000 | c as u32,
    }
}
fn of_name(k: &str) -> Option<u32> {
    Some(match k {
        "enter" => ENTER,
        "tab" => 0xff09,
        "escape" => 0xff1b,
        "backspace" => 0xff08,
        "delete" | "del" | "forwarddelete" => 0xffff,
        "space" => 0x20,
        "home" => 0xff50,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "pageup" => 0xff55,
        "pagedown" => 0xff56,
        "end" => 0xff57,
        "insert" => 0xff63,
        "print" => 0xff61,
        "menu" => 0xff67,
        "plus" => '+' as u32,
        "minus" => '-' as u32,
        _ => {
            if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=12).contains(n)) {
                return Some(0xffbd + n);
            }
            let mut c = k.chars();
            return c.next().filter(|_| c.next().is_none()).map(of_char);
        }
    })
}
/// "ctrl+shift+t" -> the keys to hold and the key to press.
pub fn combination(keys: &str) -> Option<(Vec<u32>, u32)> {
    let (mut hold, mut main) = (vec![], None);
    for k in keys.split('+') {
        match k {
            "ctrl" => hold.push(CTRL),
            "shift" => hold.push(SHIFT),
            "alt" => hold.push(ALT),
            "win" | "cmd" => hold.push(SUPER),
            k => main = Some(of_name(k)?),
        }
    }
    if main.is_none() && hold == [SUPER] {
        return Some((vec![], SUPER)); // the key alone opens the overview
    }
    Some((hold, main?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        assert_eq!(combination("ctrl+shift+t"), Some((vec![CTRL, SHIFT], 't' as u32)));
        assert_eq!(combination("f5"), Some((vec![], 0xffc2)));
        assert_eq!(combination("win"), Some((vec![], SUPER)));
        assert_eq!((combination("ctrl"), combination("ctrl+banana")), (None, None));
        assert_eq!((of_char('é'), of_char('م')), (0xe9, 0x0100_0645));
    }
}
