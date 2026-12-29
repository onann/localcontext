//! Convierte el Markdown habitual de los modelos en RTF para el control RichEdit.
//!
//! Solo las respuestas del asistente llevan enlaces: la negrita y el código
//! en línea son enlaces de búsqueda, las URL sueltas y los enlaces Markdown
//! abren su destino. Todo va como campo `HYPERLINK` del propio RTF, para
//! que el repintado durante el streaming no parpadee ni recalcule nada.

use crate::{history::Source, links};

/// Índices en la tabla de colores de `document`.
pub const TEXT: u8 = 1;
pub const ACCENT: u8 = 2;
pub const CODE: u8 = 4;
pub const ERROR: u8 = 5;
/// Gris para «Sin verificar».
pub const MUTED: u8 = 6;

pub fn document(body: &str) -> String {
    format!(
        "{{\\rtf1\\ansi\\uc1\\deff0{{\\fonttbl{{\\f0 Segoe UI;}}{{\\f1 Consolas;}}}}\
{{\\colortbl;\\red232\\green232\\blue236;\\red122\\green162\\blue255;\\red154\\green155\\blue165;\\red214\\green196\\blue140;\\red255\\green138\\blue128;\\red128\\green128\\blue128;}}\
{body}}}"
    )
}

/// Cita `[n]`, `[n, m]` o `[n,m]` en `c` a partir de `start` (un `'['`).
/// Devuelve los números y la posición tras el `']'`; `None` si no es una cita.
fn parse_citation(c: &[char], start: usize) -> Option<(Vec<usize>, usize)> {
    let mut i = start + 1;
    let mut nums = Vec::new();
    loop {
        while i < c.len() && c[i] == ' ' {
            i += 1;
        }
        let first = i;
        while i < c.len() && c[i].is_ascii_digit() {
            i += 1;
        }
        if i == first {
            return None;
        }
        nums.push(c[first..i].iter().collect::<String>().parse().ok()?);
        while i < c.len() && c[i] == ' ' {
            i += 1;
        }
        match c.get(i) {
            Some(',') => i += 1,
            Some(']') => return Some((nums, i + 1)),
            _ => return None,
        }
    }
}

fn is_unverified(c: &[char], start: usize) -> bool {
    c.get(start + 1) == Some(&'?') && c.get(start + 2) == Some(&']')
}

/// Sufijo que aún puede ser una cita cerrada: `[`, `[1`, `[1,`, `[?`…
/// En streaming se retiene para no parpadear; en texto final se pinta tal cual.
fn is_incomplete_citation(rest: &[char]) -> bool {
    !rest.is_empty()
        && rest[0] == '['
        && rest[1..].iter().all(|c| c.is_ascii_digit() || matches!(c, ' ' | ',' | '?'))
}

fn is_sources_header(line: &str) -> bool {
    let lower = line.trim_start().to_lowercase();
    lower.starts_with("fuentes:") || lower.starts_with("referencias:")
}

/// Línea aceptada tras un encabezado «Fuentes:»/«Referencias:» para que
/// la cola sea una lista de fuentes y pueda eliminarse: vacía, elemento
/// de lista, URL sola o cita sola.
fn is_sources_tail_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("• ") {
        return true;
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && t[digits..].starts_with(". ") {
        return true;
    }
    if links::is_safe_http_url(t.trim_end_matches(['.', ',', ';', ')'])) {
        return true;
    }
    let c: Vec<char> = t.chars().collect();
    if let Some((_, next)) = parse_citation(&c, 0) {
        return next == c.len();
    }
    is_unverified(&c, 0) && c.len() == 3
}

/// Índice de la línea «Fuentes:»/«Referencias:» inicial de la cola de
/// fuentes, solo si el turno tiene fuentes y todo lo que sigue son
/// líneas de cola. La usan por igual render, strip y count.
fn sources_tail_start(lines: &[&str], has_sources: bool) -> Option<usize> {
    if !has_sources {
        return None;
    }
    let mut in_fence = false;
    for (idx, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if is_sources_header(line) && lines[idx + 1..].iter().all(|l| is_sources_tail_line(l)) {
            return Some(idx);
        }
    }
    None
}

/// Sin fuentes, una cita pegada a una palabra (`arr[1]`) o `[0]` es
/// texto del original, no una referencia a eliminar.
fn preserve_no_source(c: &[char], start: usize, nums: &[usize]) -> bool {
    nums.contains(&0)
        || start.checked_sub(1).and_then(|i| c.get(i)).is_some_and(|ch| ch.is_alphanumeric() || *ch == '_')
}

/// ¿Hay alguna cita `[n]` válida (fuente con URL segura) en `text`?
/// Fuera de código y fences, sin contar la cola de fuentes.
fn has_valid_citation(text: &str, sources: &[Source]) -> bool {
    let lines: Vec<&str> = text.lines().collect();
    let cutoff = sources_tail_start(&lines, !sources.is_empty());
    let mut in_fence = false;
    let mut in_code = false;
    for (idx, line) in lines.iter().enumerate() {
        if cutoff.is_some_and(|k| idx >= k) {
            break;
        }
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let c: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < c.len() {
            if c[i] == '`' {
                in_code = !in_code;
                i += 1;
                continue;
            }
            if !in_code && c[i] == '[' {
                if let Some((nums, next)) = parse_citation(&c, i) {
                    if nums.iter().any(|&n| sources.iter().any(|s| s.number == n && links::is_safe_http_url(&s.url))) {
                        return true;
                    }
                    i = next;
                    continue;
                }
            }
            i += 1;
        }
    }
    false
}

/// Quita las citas `[n]`, `[n, m]` y `[?]` (fuera de código) y la cola
/// final de «Fuentes:»/«Referencias:» cuando es una lista de fuentes:
/// así es como se reenvían las respuestas anteriores al modelo, que no
/// debe ver números de fuente de un turno pasado ni URLs escritas a
/// mano. En acción directa (`literal`) y sin fuentes con cita pegada
/// a una palabra o `[0]`, el texto se reenvía tal cual.
pub fn strip_citations(text: &str, sources: &[Source], literal: bool) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let cutoff = sources_tail_start(&lines, !sources.is_empty());
    let mut out = String::new();
    let mut in_code = false;
    let mut in_fence = false;
    for (idx, line) in lines.iter().enumerate() {
        if cutoff.is_some_and(|k| idx >= k) {
            break;
        }
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if in_fence {
            out.push_str(line);
            out.push('\n');
            continue;
        }
        let c: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < c.len() {
            if c[i] == '`' {
                in_code = !in_code;
                out.push('`');
                i += 1;
                continue;
            }
            if !in_code && c[i] == '[' {
                if let Some((nums, next)) = parse_citation(&c, i) {
                    if !literal && !(sources.is_empty() && preserve_no_source(&c, i, &nums)) {
                        i = next;
                        continue;
                    }
                } else if !literal && is_unverified(&c, i) {
                    i += 3;
                    continue;
                }
            }
            out.push(c[i]);
            i += 1;
        }
        out.push('\n');
    }
    let out = out.trim_end_matches('\n').to_string();
    if text.ends_with('\n') && !out.ends_with('\n') {
        out + "\n"
    } else {
        out
    }
}

/// Cuenta las citas `[n]` válidas y las eliminadas al pintar, con las
/// mismas reglas que `render_with`: fuera de código y fences, sin contar
/// la cola de fuentes, con `in_code` conservado entre líneas. Un `[?]`
/// solo se elimina si hay al menos una cita válida. En acción directa
/// (`literal`) todo es texto del original: no se cuenta nada. Para las
/// trazas del arnés.
pub fn count_citations(text: &str, sources: &[Source], literal: bool) -> (usize, usize) {
    if literal {
        return (0, 0);
    }
    let (mut valid, mut removed) = (0usize, 0usize);
    let any_valid = has_valid_citation(text, sources);
    let lines: Vec<&str> = text.lines().collect();
    let cutoff = sources_tail_start(&lines, !sources.is_empty());
    let mut in_fence = false;
    let mut in_code = false;
    for (idx, line) in lines.iter().enumerate() {
        if cutoff.is_some_and(|k| idx >= k) {
            break;
        }
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let c: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < c.len() {
            if c[i] == '`' {
                in_code = !in_code;
                i += 1;
                continue;
            }
            if !in_code && c[i] == '[' {
                if let Some((nums, next)) = parse_citation(&c, i) {
                    for n in nums {
                        if sources.iter().any(|s| s.number == n && links::is_safe_http_url(&s.url)) {
                            valid += 1;
                        } else {
                            removed += 1;
                        }
                    }
                    i = next;
                    continue;
                }
                if is_unverified(&c, i) {
                    if any_valid {
                        removed += 1;
                    }
                    i += 3;
                    continue;
                }
            }
            i += 1;
        }
    }
    (valid, removed)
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

fn escaped(s: &str) -> String {
    let mut o = String::new();
    s.chars().for_each(|c| escape(&mut o, c));
    o
}

fn escaped_chars(chars: &[char]) -> String {
    let mut o = String::new();
    chars.iter().for_each(|&c| escape(&mut o, c));
    o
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

/// Campo `HYPERLINK` de RichEdit: el destino va codificado con
/// [`links::url_for_field`], para que ni comillas ni llaves del texto
/// puedan romper el campo ni inyectar otro.
fn hyperlink(out: &mut String, dest: &str, result: &str) {
    out.push_str("{\\field{\\*\\fldinst{HYPERLINK \"");
    out.push_str(&links::url_for_field(dest));
    out.push_str("\"}}{\\fldrslt{");
    out.push_str(result);
    out.push_str("}}}");
}

struct Ctx<'a> {
    template: &'a str,
    /// Solo con el texto completo se enlaza una URL que llega hasta el
    /// final de la línea: en streaming aún puede crecer.
    final_text: bool,
    /// `false` en títulos: allí no hay enlaces de palabras clave.
    enabled: bool,
    /// Fuentes del turno, numeradas por URL: solo un número pulsable.
    sources: &'a [Source],
    /// Acción directa: el texto es literal, sin citas ni «Sin verificar».
    literal: bool,
    /// Si el texto tiene alguna cita válida: «Sin verificar» solo se
    /// muestra cuando no la hay.
    any_valid: bool,
}

fn citation(out: &mut String, nums: &[usize], sources: &[Source]) {
    for &n in nums {
        let Some(src) = sources.iter().find(|s| s.number == n) else { continue };
        if !links::is_safe_http_url(&src.url) {
            continue;
        }
        // Azul explícito (`\cf2`, el mismo color de los enlaces) y tamaño
        // fijado: `\super` solo reduce el tamaño por defecto y RichEdit
        // lo dejaba pequeño y gris. El grupo del campo restaura el
        // formato tras el número, así que no altera la altura de línea.
        let result = format!("\\super\\fs18\\cf2 {n}\\super0");
        hyperlink(out, &src.url, &result);
    }
}

/// Texto limpio de un término con marcado anidado: quita `**`, `*` y
/// backticks, y sustituye `[visible](destino)` por su texto visible.
fn clean_term(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '[' {
            if let Some(close) = (i + 1..c.len()).find(|&j| c[j] == ']') {
                if c.get(close + 1) == Some(&'(') {
                    if let Some(end) = (close + 2..c.len()).find(|&j| c[j] == ')') {
                        let visible: String = c[i + 1..close].iter().collect();
                        out.push_str(&clean_term(&visible));
                        i = end + 1;
                        continue;
                    }
                }
            }
            out.push(c[i]);
            i += 1;
        } else if c[i] == '`' {
            match (i + 1..c.len()).find(|&j| c[j] == '`') {
                Some(end) => {
                    out.extend(&c[i + 1..end]);
                    i = end + 1;
                }
                None => {
                    i += 1;
                }
            }
        } else if c[i] == '*' {
            // Marcadores de negrita/cursiva: se descartan.
            i += 1;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

fn inline(out: &mut String, s: &str, ctx: &Ctx) {
    let c: Vec<char> = s.chars().collect();
    let find = |from: usize, pat: &[char]| (from..c.len()).find(|&i| c[i..].starts_with(pat));
    let mut i = 0;
    while i < c.len() {
        if ctx.enabled && c[i..].starts_with(&['*', '*']) {
            // Sin cierre (streaming) se deja literal, sin enlace a medias.
            match find(i + 2, &['*', '*']) {
                Some(end) => {
                    // `**un *término***`: la cursiva y la negrita se cierran
                    // juntas con `***`; la primera `*` del cierre es de la cursiva.
                    let (inner_end, next) = if c.get(end + 2) == Some(&'*')
                        && c[i + 2..end].iter().filter(|&&ch| ch == '*').count() == 1
                    {
                        (end + 1, end + 3)
                    } else {
                        (end, end + 2)
                    };
                    let inner: String = c[i + 2..inner_end].iter().collect();
                    let trimmed = inner.trim();
                    let whole_code = trimmed.starts_with('`') && trimmed.ends_with('`') && trimmed.len() >= 2;
                    let whole_link = trimmed.starts_with('[')
                        && markdown_link(&trimmed.chars().collect::<Vec<_>>(), 0).is_some_and(|(_, _, n)| n == trimmed.chars().count());
                    if whole_code || whole_link || links::is_safe_http_url(trimmed) {
                        // Marcado único dentro: se rinde tal cual, sin símbolos.
                        inline(out, trimmed, ctx);
                    } else {
                        let clean = clean_term(&inner);
                        if links::is_safe_http_url(&clean) {
                            let mut result = format!("\\cf{ACCENT}\\b\\ul ");
                            result += &escaped(&clean);
                            result += "\\b0\\ul0";
                            hyperlink(out, &clean, &result);
                        } else if links::is_keyword_linkable(&clean) {
                            let mut result = format!("\\cf{ACCENT}\\b\\ul ");
                            result += &escaped(&clean);
                            result += "\\b0\\ul0";
                            hyperlink(out, &links::search_destination(ctx.template, &clean), &result);
                        } else {
                            out.push_str("\\b ");
                            out.push_str(&escaped(&clean));
                            out.push_str("\\b0 ");
                        }
                    }
                    i = next;
                }
                None => {
                    out.push_str("**");
                    i += 2;
                }
            }
        } else if c[i] == '`' {
            match find(i + 1, &['`']) {
                Some(end) => {
                    let term: String = c[i + 1..end].iter().collect();
                    if ctx.enabled && links::is_safe_http_url(&term) {
                        // `\u8203?` (U+200B invisible): si el resultado es
                        // idéntico al destino, RichEdit descarta el campo.
                        let mut result = format!("\\f1\\cf{ACCENT}\\ul ");
                        result += &escaped(&term);
                        result += "\\u8203?\\ul0";
                        hyperlink(out, &term, &result);
                    } else if ctx.enabled && links::is_keyword_linkable(&term) {
                        let mut result = format!("\\f1\\cf{ACCENT}\\ul ");
                        result += &escaped(&term);
                        result += "\\ul0";
                        hyperlink(out, &links::search_destination(ctx.template, &term), &result);
                    } else {
                        out.push_str(&format!("{{\\f1\\cf{CODE} "));
                        out.push_str(&escaped(&term));
                        out.push('}');
                    }
                    i = end + 1;
                }
                None => {
                    out.push('`');
                    i += 1;
                }
            }
        } else if c[i] == '[' {
            if let Some((nums, next)) = parse_citation(&c, i) {
                if ctx.literal || (ctx.sources.is_empty() && preserve_no_source(&c, i, &nums)) {
                    out.push_str(&escaped_chars(&c[i..next]));
                } else {
                    citation(out, &nums, ctx.sources);
                }
                i = next;
            } else if is_unverified(&c, i) {
                if ctx.literal {
                    out.push_str(&escaped_chars(&c[i..i + 3]));
                } else if !ctx.any_valid {
                    // Pegado a una palabra («estoSin verificar») si el
                    // carácter anterior no es un espacio: separarlo.
                    if i > 0 && !c[i - 1].is_whitespace() {
                        out.push(' ');
                    }
                    out.push_str(&format!("{{\\fs16\\cf{MUTED} {}}}", crate::i18n::t_current(crate::i18n::Key::Unverified)));
                }
                i += 3;
            } else if !ctx.final_text && is_incomplete_citation(&c[i..]) {
                // `[1` a medias: se retiene hasta que llegue el cierre.
                break;
            } else if !ctx.enabled {
                out.push('[');
                i += 1;
            } else {
            match markdown_link(&c, i) {
                Some((visible, dest, next)) => {
                    if links::is_safe_http_url(&dest) {
                        // Texto con aspecto de URL o dominio distinto del
                        // destino (p. ej. `google.com` o `HTTPS://…`): se
                        // muestra el destino real entre paréntesis.
                        let shown = if visible != dest
                            && (links::is_safe_http_url(&visible) || links::looks_like_domain_or_url(&visible))
                        {
                            format!("{visible} ({dest})")
                        } else {
                            visible.to_string()
                        };
                        let mut result = format!("\\cf{ACCENT}\\ul ");
                        result += &escaped(&shown);
                        result += if shown == dest { "\\u8203?\\ul0" } else { "\\ul0" };
                        hyperlink(out, &dest, &result);
                    } else {
                        // Esquema no seguro: el texto visible, sin enlace.
                        out.push_str(&escaped(&visible));
                    }
                    i = next;
                }
                None => {
                    out.push('[');
                    i += 1;
                }
            }
            }
        } else if ctx.enabled && (c[i..].starts_with(&['h', 't', 't', 'p', ':', '/']) || c[i..].starts_with(&['h', 't', 't', 'p', 's', ':', '/'])) {
            let mut j = i;
            while j < c.len() && !c[j].is_whitespace() && !matches!(c[j], '<' | '>' | '"' | '\'' | '`' | '*' | '{' | '}') {
                j += 1;
            }
            let mut end = j;
            while end > i && matches!(c[end - 1], '.' | ',' | ';' | ':' | '!' | '?') {
                end -= 1;
            }
            while end > i && c[end - 1] == ')' && c[i..end].iter().filter(|&&ch| ch == '(').count() <= c[i..end].iter().filter(|&&ch| ch == ')').count() {
                end -= 1;
            }
            let url: String = c[i..end].iter().collect();
            // Al final de un parcial sin `final_text` aún puede crecer.
            if links::is_safe_http_url(&url) && (ctx.final_text || j < c.len() || end < j) {
                let mut result = format!("\\cf{ACCENT}\\ul ");
                result += &escaped(&url);
                result += "\\u8203?\\ul0";
                hyperlink(out, &url, &result);
            } else {
                out.push_str(&escaped_chars(&c[i..j]));
            }
            i = j;
        } else if c[i] == '*' && c.get(i + 1).is_some_and(|x| !x.is_whitespace() && *x != '*') {
            // Cursiva solo si se cierra pegada a texto; si no, es un asterisco normal (2 * 3).
            match find(i + 1, &['*']).filter(|&e| !c[e - 1].is_whitespace() && c.get(e + 1) != Some(&'*')) {
                Some(end) => {
                    out.push_str("{\\i ");
                    out.push_str(&escaped_chars(&c[i + 1..end]));
                    out.push('}');
                    i = end + 1;
                }
                None => {
                    out.push('*');
                    i += 1;
                }
            }
        } else {
            escape(out, c[i]);
            i += 1;
        }
    }
}

/// `[visible](destino)` completo, sin validar el esquema.
fn markdown_link(c: &[char], start: usize) -> Option<(String, String, usize)> {
    let close = (start + 1..c.len()).find(|&i| c[i] == ']')?;
    if c.get(close + 1) != Some(&'(') {
        return None;
    }
    let end = (close + 2..c.len()).find(|&i| c[i] == ')')?;
    let visible: String = c[start + 1..close].iter().collect::<String>().trim().to_string();
    let dest: String = c[close + 2..end].iter().collect::<String>().trim().to_string();
    if visible.is_empty() || dest.is_empty() {
        return None;
    }
    Some((visible, dest, end + 1))
}

pub fn render_with(md: &str, template: &str, final_text: bool, sources: &[Source]) -> String {
    render_inner(md, template, final_text, sources, false)
}

/// Como `render_with`, pero el texto es literal (acción directa): las
/// citas del original se muestran tal cual, sin superíndices.
pub fn render_with_literal(md: &str, template: &str, final_text: bool, sources: &[Source]) -> String {
    render_inner(md, template, final_text, sources, true)
}

fn render_inner(md: &str, template: &str, final_text: bool, sources: &[Source], literal: bool) -> String {
    let lines: Vec<&str> = md.lines().collect();
    let cutoff = sources_tail_start(&lines, !sources.is_empty());
    let any_valid = has_valid_citation(md, sources);
    let base = format!("\\pard\\plain\\f0\\fs20\\cf{TEXT}");
    let mut o = String::new();
    let mut code = false;
    for (idx, line) in lines.iter().enumerate() {
        if cutoff.is_some_and(|k| idx >= k) {
            break;
        }
        let line = *line;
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
            inline(&mut o, &t[hashes..].trim().replace("**", ""), &Ctx { template, final_text, enabled: false, sources, literal, any_valid });
            o.push_str("\\b0");
        } else if t.len() > 3 && t.chars().all(|c| c == '-') || t == "---" {
            continue;
        } else if let Some(r) = t.strip_prefix("- ").or(t.strip_prefix("* ")).or(t.strip_prefix("• ")) {
            o.push_str(&format!("{base}\\li{}\\fi-200\\tx{}\\sa40 \\u8226?\\tab ", 260 + indent, 260 + indent));
            inline(&mut o, r, &Ctx { template, final_text, enabled: true, sources, literal, any_valid });
        } else if (1..=3).contains(&digits) && t[digits..].starts_with(". ") {
            o.push_str(&format!("{base}\\li{}\\fi-320\\tx{}\\sa40 {}.\\tab ", 380 + indent, 380 + indent, &t[..digits]));
            inline(&mut o, &t[digits + 2..], &Ctx { template, final_text, enabled: true, sources, literal, any_valid });
        } else {
            o.push_str(&format!("{base}\\sa100 "));
            inline(&mut o, t, &Ctx { template, final_text, enabled: true, sources, literal, any_valid });
        }
        o.push_str("\\par ");
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "https://b.es/?q={q}";

    #[test]
    fn inline_styles() {
        let r = render_with("Un **coche** `x{}` y 2 * 3 * 4, *sí*", T, true, &[]);
        assert!(r.contains("HYPERLINK"), "{r}");
        assert!(r.contains("x\\{\\}"), "{r}");
        assert!(r.contains("2 * 3 * 4"));
        assert!(r.contains("{\\i s\\u237?}"));
    }

    #[test]
    fn bold_and_code_are_search_links() {
        let r = render_with("Un **coche** y `Rust`", T, true, &[]);
        assert!(r.contains(r#"HYPERLINK "https://b.es/?q=coche""#), "{r}");
        assert!(r.contains(r#"HYPERLINK "https://b.es/?q=Rust""#), "{r}");
        assert!(r.contains(r"\cf2\b\ul coche"), "{r}");
    }

    #[test]
    fn bold_exceptions_stay_plain() {
        // Título, etiqueta terminada en «:» y fragmento de más de 80.
        let long = "# Título **a**\n**Nota:** texto\n**".to_string() + &"a".repeat(81) + "**";
        let r = render_with(&long, T, true, &[]);
        assert!(!r.contains("HYPERLINK"), "{r}");
        assert!(r.contains("\\fs22\\b\\sb100"), "{r}");
        assert!(r.contains("T\\u237?tulo"), "{r}");
        assert!(r.contains("\\b Nota:\\b0"), "{r}");
    }

    #[test]
    fn code_block_and_table_have_no_links() {
        let r = render_with("```\n**dentro** `x`\n```\n| **col** | `y` |", T, true, &[]);
        assert!(!r.contains("HYPERLINK"), "{r}");
    }

    #[test]
    fn code_with_url_opens_it_not_a_search() {
        let r = render_with("Ver `https://ejemplo.es/x`", T, true, &[]);
        assert!(r.contains(r#"HYPERLINK "https://ejemplo.es/x""#), "{r}");
        assert!(!r.contains("q=https"), "{r}");
    }

    #[test]
    fn bare_url_and_markdown_link_open_directly() {
        let r = render_with("Mira https://ejemplo.es/a?x=1&y=2. Y [el sitio](https://ejemplo.es/b)", T, true, &[]);
        assert!(r.contains(r#"HYPERLINK "https://ejemplo.es/a?x=1&y=2""#), "{r}");
        // Resultado idéntico al destino: U+200B invisible para que el campo
        // no se descarte al importarlo.
        assert!(r.contains("https://ejemplo.es/a?x=1&y=2\\u8203?"), "{r}");
        assert!(r.contains(r#"HYPERLINK "https://ejemplo.es/b""#), "{r}");
        assert!(r.contains("el sitio"), "{r}");
    }

    #[test]
    fn visible_url_different_from_dest_shows_dest_in_parentheses() {
        let r = render_with("[https://visible.es/](https://destino.es/x)", T, true, &[]);
        assert!(r.contains("https://visible.es/ (https://destino.es/x)"), "{r}");
        assert!(r.contains(r#"HYPERLINK "https://destino.es/x""#), "{r}");
    }

    #[test]
    fn dangerous_schemes_have_no_hyperlink() {
        for md in [
            "[x](javascript:alert(1))",
            "[x](file:///etc/passwd)",
            "[x](ftp://ejemplo.es/x)",
            "javascript:alert(1)",
            "file:///etc/passwd",
        ] {
            let r = render_with(md, T, true, &[]);
            assert!(!r.contains("HYPERLINK"), "{md}: {r}");
        }
        // Código con esquema peligroso: se busca como texto, nunca se abre.
        let r = render_with("`javascript:alert(1)`", T, true, &[]);
        assert!(r.contains("q=javascript%3Aalert%281%29"), "{r}");
        assert!(!r.contains(r#"HYPERLINK "javascript:""#), "{r}");
        // El texto visible se conserva aunque el destino sea peligroso.
        let r = render_with("[visible](javascript:alert(1))", T, true, &[]);
        assert!(r.contains("visible"), "{r}");
    }

    #[test]
    fn rtf_injection_in_term_is_escaped() {
        let r = render_with("**a{\\\\}b**", T, true, &[]);
        assert!(r.contains("a\\{"), "{r}");
        assert!(r.contains("\\}b"), "{r}");
        assert!(r.contains("q=a%7B%5C%5C%7Db"), "{r}");
    }

    #[test]
    fn nested_bold_with_code_link_url_and_italic() {
        let r = render_with("**`código`**", T, true, &[]);
        assert!(r.contains(r#"HYPERLINK "https://b.es/?q=c%C3%B3digo""#), "{r}");
        assert!(!r.contains("`"), "{r}");
        let r = render_with("**[texto](https://ejemplo.es/x)**", T, true, &[]);
        assert!(r.contains(r#"HYPERLINK "https://ejemplo.es/x""#), "{r}");
        assert!(r.contains("texto"), "{r}");
        assert!(!r.contains("**"), "{r}");
        let r = render_with("**https://ejemplo.es/x**", T, true, &[]);
        assert!(r.contains(r#"HYPERLINK "https://ejemplo.es/x""#), "{r}");
        assert!(!r.contains("q=https"), "{r}");
        let r = render_with("**un *término***", T, true, &[]);
        assert!(r.contains(r#"HYPERLINK "https://b.es/?q=un%20t%C3%A9rmino""#), "{r}");
        assert!(!r.contains("*t"), "{r}");
        assert!(r.contains("un t"), "{r}");
    }

    #[test]
    fn visible_domain_or_uppercase_url_shows_real_dest() {
        let r = render_with("[google.com](https://otro.es)", T, true, &[]);
        assert!(r.contains("google.com (https://otro.es)"), "{r}");
        let r = render_with("[HTTPS://google.com](https://otro.es)", T, true, &[]);
        assert!(r.contains("HTTPS://google.com (https://otro.es)"), "{r}");
    }

    #[test]
    fn partial_stream_never_links_half_open_markup() {
        for s in ["**coche", "`Rust"] {
            for (i, _) in s.char_indices() {
                let r = render_with(&s[..i], T, false, &[]);
                assert!(!r.contains("HYPERLINK"), "prefijo {i} de {s:?}: {r}");
                assert_eq!(
                    r.replace("\\{", "").replace("\\}", "").matches('{').count(),
                    r.replace("\\{", "").replace("\\}", "").matches('}').count(),
                    "llaves desbalanceadas en {i}: {r}"
                );
            }
        }
        // Con el cierre ya llegado, enlaza aunque no sea el texto final.
        let r = render_with("**coche**", T, false, &[]);
        assert!(r.contains("HYPERLINK"), "{r}");
        // carácter a carácter sobre un texto completo: nunca se rompe.
        let s = "**coche** y `Rust` https://ejemplo.es/x";
        for (i, _) in s.char_indices() {
            let r = render_with(&s[..i], T, false, &[]);
            assert_eq!(
                r.replace("\\{", "").replace("\\}", "").matches('{').count(),
                r.replace("\\{", "").replace("\\}", "").matches('}').count(),
                "llaves desbalanceadas en {i}: {r}"
            );
        }
    }

    #[test]
    fn bare_url_at_end_of_partial_does_not_link_until_final() {
        let partial = render_with("Mira https://ejemplo.es/x", T, false, &[]);
        assert!(!partial.contains("HYPERLINK"), "{partial}");
        let final_text = render_with("Mira https://ejemplo.es/x", T, true, &[]);
        assert!(final_text.contains("HYPERLINK"), "{final_text}");
        let with_delimiter = render_with("Mira https://ejemplo.es/x ", T, false, &[]);
        assert!(with_delimiter.contains("HYPERLINK"), "{with_delimiter}");
    }

    fn fuentes() -> Vec<Source> {
        vec![
            Source { number: 1, title: "Uno".into(), url: "https://uno.es".into() },
            Source { number: 2, title: "Dos".into(), url: "https://dos.es".into() },
        ]
    }

    #[test]
    fn citations_are_superscript_hyperlinks() {
        let r = render_with("La capital es París[1] y también[2].", T, true, &fuentes());
        assert!(r.contains(r#"HYPERLINK "https://uno.es""#), "{r}");
        assert!(r.contains(r#"HYPERLINK "https://dos.es""#), "{r}");
        assert!(r.contains("\\super"), "{r}");
        // Azul explícito y tamaño fijado dentro del resultado del campo,
        // con el destino conservado y solo el número pulsable.
        assert!(r.contains(r"{\fldrslt{\super\fs18\cf2 1\super0}}"), "{r}");
        assert!(r.contains(r#"HYPERLINK "https://uno.es""#), "{r}");
        assert!(!r.contains("[1]") && !r.contains("[2]"), "{r}");
        // Varias en una cita y adyacentes: mismo tratamiento.
        let r = render_with("Dato[1, 2] y otro[1][2].", T, true, &fuentes());
        assert_eq!(r.matches("HYPERLINK").count(), 4, "{r}");
        // Inexistente: se elimina, no se pinta.
        let r = render_with("Dato[9].", T, true, &fuentes());
        assert!(!r.contains("HYPERLINK") && !r.contains("[9]"), "{r}");
    }

    #[test]
    fn unverified_only_without_sources() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_from_config_value("es");
        let r = render_with("Probablemente sí[?].", T, true, &[]);
        assert!(r.contains("Sin verificar"), "{r}");
        assert!(r.contains(&format!("\\cf{MUTED}")), "{r}");
        // Con fuentes pero sin ninguna cita válida, «Sin verificar» sigue
        // viéndose: solo se oculta cuando hay al menos una cita válida.
        let r = render_with("Probablemente sí[?].", T, true, &fuentes());
        assert!(r.contains("Sin verificar") && !r.contains("[?]"), "{r}");
        // Pegado a una palabra se separa con un espacio; con espacio
        // previo no se duplica. `strip` y `count` no cambian.
        let r = render_with("Probablemente es esto[?].", T, true, &[]);
        assert!(r.contains(r"esto {\fs16\cf6 Sin verificar}") && !r.contains(r"esto{\fs16"), "{r}");
        let r = render_with("Probablemente si [?].", T, true, &[]);
        assert!(r.contains(r"si {\fs16\cf6 Sin verificar}") && !r.contains(r"si  {"), "{r}");
        assert_eq!(strip_citations("Probablemente es esto[?].", &[], false), "Probablemente es esto.");
        assert_eq!(count_citations("Probablemente es esto[?].", &[], false), (0, 0));
    }

    #[test]
    fn citations_inside_code_are_untouched() {
        // `a[1]` en código no es una cita: no hay superíndice ni salto
        // a la fuente numerada (el enlace de búsqueda de código es otra cosa).
        let r = render_with("Arr `a[1]` y bloque\n```\na[1]\n```", T, true, &fuentes());
        assert!(!r.contains("\\super"), "{r}");
        assert!(!r.contains(r#"HYPERLINK "https://uno.es""#), "{r}");
        assert!(r.contains("a[1]"), "{r}");
    }

    #[test]
    fn partial_citation_is_held_in_streaming() {
        for s in ["Dato[", "Dato[1", "Dato[1,", "Dato[?"] {
            let r = render_with(s, T, false, &fuentes());
            assert!(!r.contains('['), "{s}: {r}");
            assert!(!r.contains("HYPERLINK"), "{s}: {r}");
        }
        let r = render_with("Dato[1]", T, false, &fuentes());
        assert!(r.contains(r#"HYPERLINK "https://uno.es""#), "{r}");
    }

    #[test]
    fn final_sources_list_is_dropped() {
        let r = render_with("Texto[1].\n\nFuentes:\n- https://uno.es\n- https://dos.es", T, true, &fuentes());
        assert!(!r.contains("Fuentes"), "{r}");
        assert!(!r.contains("https://dos.es"), "{r}");
        assert!(r.contains(r#"HYPERLINK "https://uno.es""#), "{r}");
    }

    #[test]
    fn count_citations_mirrors_render_rules() {
        let srcs = vec![
            Source { number: 1, title: "Uno".into(), url: "https://uno.es".into() },
            Source { number: 2, title: "Dos".into(), url: "https://dos.es".into() },
        ];
        assert_eq!(count_citations("Texto[1] y[2, 3].", &srcs, false), (2, 1));
        assert_eq!(count_citations("Código `a[1]` y bloque\n```\na[9]\n```", &srcs, false), (0, 0));
        // `[?]` solo cuenta como eliminada con una cita válida: con
        // fuentes pero sin citar ninguna, se ve «Sin verificar».
        assert_eq!(count_citations("Dudoso[?].", &srcs, false), (0, 0));
        assert_eq!(count_citations("Dudoso[1]?[?].", &srcs, false), (1, 1));
        assert_eq!(count_citations("Dudoso[?].", &[], false), (0, 0));
        assert_eq!(count_citations("Fuentes:\n- https://x.es[1]", &srcs, false), (0, 0));
        assert_eq!(count_citations("Texto[1]", &srcs, true), (0, 0));
    }

    #[test]
    fn strip_citations_removes_all_but_keeps_code() {
        let srcs = fuentes();
        let s = strip_citations("Texto[1] y[2, 3] y[?]. Código `a[1]`.\n\nFuentes:\n- https://x.es", &srcs, false);
        assert_eq!(s, "Texto y y. Código `a[1]`.");
        assert_eq!(strip_citations("```\na[1]\n```", &[], false), "```\na[1]\n```");
    }

    #[test]
    fn sources_header_only_dropped_when_tail_is_a_list_and_there_are_sources() {
        // «Fuentes: Arial y Calibri» seguido de explicación: no es una
        // lista de fuentes, se conserva.
        let r = render_with("Fuentes: Arial y Calibri\n\nY más explicación.", T, true, &fuentes());
        assert!(r.contains("Fuentes"), "{r}");
        assert!(r.contains("explicaci"), "{r}");
        // Cola de lista con fuentes: se elimina desde el encabezado.
        let r = render_with("Texto[1].\n\nFuentes:\n- https://uno.es", T, true, &fuentes());
        assert!(!r.contains("Fuentes"), "{r}");
        // Sin fuentes no se toca el encabezado aunque la cola sea lista.
        let r = render_with("Fuentes:\n- https://uno.es", T, true, &[]);
        assert!(r.contains("Fuentes"), "{r}");
        // strip y count aplican la misma regla.
        assert_eq!(
            strip_citations("Fuentes: Arial y Calibri\n\nY más explicación.", &fuentes(), false),
            "Fuentes: Arial y Calibri\n\nY más explicación."
        );
        assert_eq!(count_citations("Fuentes: Arial\n\nMás[1].", &fuentes(), false), (1, 0));
    }

    #[test]
    fn unverified_hidden_only_with_a_valid_citation() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_from_config_value("es");
        // Hay fuentes pero la respuesta no cita ninguna: se ve.
        let r = render_with("Probablemente sí[?].", T, true, &fuentes());
        assert!(r.contains("Sin verificar"), "{r}");
        // Con una cita válida, el `[?]` sobra.
        let r = render_with("París[1] probablemente sí[?].", T, true, &fuentes());
        assert!(!r.contains("Sin verificar") && !r.contains("[?]"), "{r}");
    }

    #[test]
    fn citations_preserved_without_sources_when_glued_or_zero() {
        let r = render_with("El texto arr[1] y otro[0] y [1] suelto.", T, true, &[]);
        assert!(r.contains("arr[1]") && r.contains("otro[0]"), "{r}");
        assert!(!r.contains("[1] suelto"), "{r}");
        assert_eq!(
            strip_citations("El texto arr[1] y otro[0] y [1] suelto.", &[], false),
            "El texto arr[1] y otro[0] y  suelto."
        );
    }

    #[test]
    fn citation_at_line_start_without_sources_does_not_panic() {
        // `start == 0`: no hay carácter anterior que mirar; la cita
        // suelta se elimina (no es texto pegado a una palabra).
        let r = render_with("[1] texto", T, true, &[]);
        assert!(!r.contains("[1]") && !r.contains("HYPERLINK"), "{r}");
        assert_eq!(strip_citations("[1] texto", &[], false), " texto");
        assert_eq!(count_citations("[1] texto", &[], false), (0, 1));
    }

    #[test]
    fn direct_action_keeps_citations_literal() {
        let r = render_with_literal("El Quijote[1] fue publicado[2].", T, true, &[]);
        assert!(r.contains("El Quijote[1]") && r.contains("publicado[2]"), "{r}");
        assert!(!r.contains("HYPERLINK"), "{r}");
        assert_eq!(
            strip_citations("El Quijote[1] fue publicado[2].", &[], true),
            "El Quijote[1] fue publicado[2]."
        );
    }

    #[test]
    fn in_code_persists_across_lines_in_count() {
        // La comilla sin cerrar de una línea protege la cita de la
        // siguiente, igual que en strip y en render.
        let srcs = fuentes();
        assert_eq!(count_citations("Texto `abierto\nsigue[1] y `cierra", &srcs, false), (0, 0));
    }

    #[test]
    fn partial_stream_and_unicode_never_panic() {
        let s = "# Título **a\n- ítem *b\n1. `c 🚗\n```rust\nlet a = {1};\n```\n****\n**";
        for (i, _) in s.char_indices() {
            render_with(&s[..i], T, false, &[]);
        }
        let r = render_with(s, T, true, &[]);
        assert_eq!(r.replace("\\{", "").replace("\\}", "").matches('{').count(), r.replace("\\{", "").replace("\\}", "").matches('}').count());
        assert!(r.contains("\\u-10179?\\u-8553?"));
    }
}
