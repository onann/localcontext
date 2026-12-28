//! Convierte el Markdown habitual de los modelos en RTF para el control RichEdit.

/// Índices en la tabla de colores de `document`.
pub const TEXT: u8 = 1;
pub const ACCENT: u8 = 2;
pub const CODE: u8 = 4;
pub const ERROR: u8 = 5;

pub fn document(body: &str) -> String {
    format!(
        "{{\\rtf1\\ansi\\uc1\\deff0{{\\fonttbl{{\\f0 Segoe UI;}}{{\\f1 Consolas;}}}}\
{{\\colortbl;\\red232\\green232\\blue236;\\red122\\green162\\blue255;\\red154\\green155\\blue165;\\red214\\green196\\blue140;\\red255\\green138\\blue128;}}\
{body}}}"
    )
}

fn escape(out: &mut String, c: char) {
    match c {
        '\\' | '{' | '}' => {
            out.push('\\');
            out.push(c);
        }
        '\t' => out.push_str("\\tab "),
        ' '..='~' => out.push(c),
        c if (c as u32) < 32 => {}
        c => {
            for u in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{}?", *u as i16));
            }
        }
    }
}

pub fn plain(text: &str, color: u8) -> String {
    let mut o = format!("\\pard\\plain\\f0\\fs20\\cf{color}\\sa60 ");
    for (i, l) in text.lines().enumerate() {
        if i > 0 {
            o.push_str("\\line ");
        }
        l.chars().for_each(|c| escape(&mut o, c));
    }
    o.push_str("\\par ");
    o
}

/// Etiqueta de quién habla.
pub fn label(text: &str) -> String {
    let mut o = format!("\\pard\\plain\\f0\\fs18\\b\\cf{ACCENT}\\sb120\\sa20 ");
    text.chars().for_each(|c| escape(&mut o, c));
    o.push_str("\\b0\\par ");
    o
}

fn inline(o: &mut String, s: &str) {
    let c: Vec<char> = s.chars().collect();
    let find = |from: usize, pat: &[char]| (from..c.len()).find(|&i| c[i..].starts_with(pat));
    let (mut i, mut bold) = (0, false);
    while i < c.len() {
        if c[i..].starts_with(&['*', '*']) && (bold || find(i + 2, &['*', '*']).is_some()) {
            bold = !bold;
            o.push_str(if bold { "\\b " } else { "\\b0 " });
            i += 2;
        } else if c[i] == '`' {
            match find(i + 1, &['`']) {
                Some(end) => {
                    o.push_str(&format!("{{\\f1\\cf{CODE} "));
                    c[i + 1..end].iter().for_each(|&c| escape(o, c));
                    o.push('}');
                    i = end + 1;
                }
                None => {
                    escape(o, '`');
                    i += 1;
                }
            }
        } else if c[i] == '*' && c.get(i + 1).is_some_and(|x| !x.is_whitespace() && *x != '*') {
            // Cursiva solo si se cierra pegada a texto; si no, es un asterisco normal (2 * 3).
            match find(i + 1, &['*']).filter(|&e| !c[e - 1].is_whitespace() && c.get(e + 1) != Some(&'*')) {
                Some(end) => {
                    o.push_str("{\\i ");
                    c[i + 1..end].iter().for_each(|&c| escape(o, c));
                    o.push('}');
                    i = end + 1;
                }
                None => {
                    escape(o, '*');
                    i += 1;
                }
            }
        } else {
            escape(o, c[i]);
            i += 1;
        }
    }
    if bold {
        o.push_str("\\b0 ");
    }
}

pub fn render(md: &str) -> String {
    let base = format!("\\pard\\plain\\f0\\fs20\\cf{TEXT}");
    let mut o = String::new();
    let mut code = false;
    for line in md.lines() {
        let t = line.trim_start();
        let indent = (line.len() - t.len()).min(12) * 60;
        if t.starts_with("```") {
            code = !code;
            continue;
        }
        if code || t.starts_with('|') {
            o.push_str(&format!("\\pard\\plain\\f1\\fs18\\cf{CODE}\\li160 "));
            line.chars().for_each(|c| escape(&mut o, c));
            o.push_str("\\par ");
            continue;
        }
        if t.is_empty() {
            continue;
        }
        let hashes = t.chars().take_while(|&c| c == '#').count();
        let digits = t.chars().take_while(char::is_ascii_digit).count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            o.push_str(&format!("{base}\\fs22\\b\\sb100\\sa60 "));
            inline(&mut o, &t[hashes..].trim().replace("**", ""));
            o.push_str("\\b0");
        } else if t.len() > 3 && t.chars().all(|c| c == '-') || t == "---" {
            continue;
        } else if let Some(r) = t.strip_prefix("- ").or(t.strip_prefix("* ")).or(t.strip_prefix("• ")) {
            o.push_str(&format!("{base}\\li{}\\fi-200\\tx{}\\sa40 \\u8226?\\tab ", 260 + indent, 260 + indent));
            inline(&mut o, r);
        } else if (1..=3).contains(&digits) && t[digits..].starts_with(". ") {
            o.push_str(&format!("{base}\\li{}\\fi-320\\tx{}\\sa40 {}.\\tab ", 380 + indent, 380 + indent, &t[..digits]));
            inline(&mut o, &t[digits + 2..]);
        } else {
            o.push_str(&format!("{base}\\sa100 "));
            inline(&mut o, t);
        }
        o.push_str("\\par ");
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_styles() {
        let r = render("Un **coche** `x{}` y 2 * 3 * 4, *sí*");
        assert!(r.contains("\\b coche\\b0 "), "{r}");
        assert!(r.contains("x\\{\\}"));
        assert!(r.contains("2 * 3 * 4"));
        assert!(r.contains("{\\i s\\u237?}"));
    }
    #[test]
    fn partial_stream_and_unicode_never_panic() {
        let s = "# Título **a\n- ítem *b\n1. `c 🚗\n```rust\nlet a = {1};\n```\n****\n**";
        for (i, _) in s.char_indices() {
            render(&s[..i]);
        }
        let r = render(s);
        assert_eq!(r.replace("\\{", "").replace("\\}", "").matches('{').count(), r.replace("\\{", "").replace("\\}", "").matches('}').count());
        assert!(r.contains("\\u-10179?\\u-8553?"));
    }
}
