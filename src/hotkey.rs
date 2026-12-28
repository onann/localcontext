use windows::Win32::UI::Input::KeyboardAndMouse::*;

/// Interpreta "Ctrl+Shift+Space". Exige al menos un modificador.
pub fn parse(s: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let (mut mods, mut key) = (MOD_NOREPEAT, None);
    for p in s.split('+') {
        let p = p.trim().to_lowercase();
        match p.as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "shift" | "mayús" | "mayus" => mods |= MOD_SHIFT,
            "alt" => mods |= MOD_ALT,
            "win" | "windows" => mods |= MOD_WIN,
            _ if key.is_some() => return None,
            "space" | "espacio" => key = Some(VK_SPACE.0 as u32),
            "impr" | "printscreen" => key = Some(VK_SNAPSHOT.0 as u32),
            _ => {
                let b = p.as_bytes();
                key = Some(match b {
                    [c] if c.is_ascii_alphanumeric() => c.to_ascii_uppercase() as u32,
                    [b'f', ..] => VK_F1.0 as u32 + p[1..].parse::<u32>().ok().filter(|n| (1..=24).contains(n))? - 1,
                    _ => return None,
                });
            }
        }
    }
    (mods != MOD_NOREPEAT).then_some((mods, key?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses() {
        assert_eq!(parse("Ctrl+Shift+Space"), Some((MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT, 0x20)));
        assert_eq!(parse("win + f12"), Some((MOD_NOREPEAT | MOD_WIN, 0x7B)));
        for bad in ["a", "Ctrl", "Ctrl+a+b", "Ctrl+ñ", "Ctrl+f99", ""] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
