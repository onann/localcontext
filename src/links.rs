//! Cálculo de los destinos de los enlaces del chat (palabras clave, URL y
//! texto seleccionado), sin abrir nada: abrir el navegador es otra función
//! que solo se llama tras un clic o una orden expresa.
//!
//! Todo lo que sale a `ShellExecuteW` pasa por [`is_safe_http_url`]: solo
//! direcciones `http://` o `https://` bien formadas. El resto (esquemas
//! raros, rutas, `\\servidor`, caracteres de control o espacios) se trata
//! como texto de búsqueda o se descarta.

/// Plantilla por defecto del buscador: `{q}` es la consulta codificada.
pub const DEFAULT_BROWSER_SEARCH_URL: &str = "https://www.google.com/search?q={q}";

/// Plantilla a usar: la configurada si trae `{q}` y empieza por
/// `http://` o `https://` sin caracteres de control; si no, la por defecto.
pub fn effective_template(template: &str) -> &str {
    if template.contains("{q}")
        && (template.starts_with("http://") || template.starts_with("https://"))
        && !template.chars().any(|c| c.is_control() || c == ' ')
    {
        template
    } else {
        DEFAULT_BROWSER_SEARCH_URL
    }
}

/// Solo `http://` o `https://` con host no vacío, sin espacios, caracteres
/// de control, barras invertidas ni comillas: única puerta a
/// `ShellExecuteW`. El texto viene de un modelo o de capturas, no es de
/// confianza.
pub fn is_safe_http_url(s: &str) -> bool {
    let rest = s.strip_prefix("http://").or_else(|| s.strip_prefix("https://"));
    let Some(rest) = rest else { return false };
    if rest.is_empty() || rest.starts_with(['/', '\\', '?', '#']) {
        return false;
    }
    // El host va hasta la primera `/`, `?` o `#`.
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
        && !s.chars().any(|c| c.is_control() || c == ' ' || c == '\\' || c == '"' || c == '\'')
}

/// Codifica en porcentaje los bytes UTF-8, dejando intactos los
/// no reservados (`A-Z a-z 0-9 - _ . ~`).
pub fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Consulta limpia para buscar: los saltos de línea y los espacios
/// seguidos se unen en un solo espacio y se recorta a 300 caracteres sin
/// partir un carácter.
pub fn normalize_query(text: &str) -> String {
    let joined: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    joined.chars().take(300).collect()
}

/// Destino de búsqueda de un término o de una selección: la plantilla
/// efectiva con `{q}` sustituido por la consulta codificada.
pub fn search_destination(template: &str, text: &str) -> String {
    effective_template(template)
        .replace("{q}", &percent_encode(&normalize_query(text)))
}

/// Destino de una selección del usuario: si es exactamente una URL
/// http/https segura, esa URL; si no, una búsqueda de ese texto.
pub fn selection_destination(template: &str, text: &str) -> String {
    let t = text.trim();
    if is_safe_http_url(t) {
        t.to_string()
    } else {
        search_destination(template, text)
    }
}

/// Si el texto, recortado, es exactamente una URL http/https segura (sin
/// espacios): la opción del menú es «Abrir enlace», no buscar.
pub fn is_single_url(text: &str) -> bool {
    let t = text.trim();
    !t.contains(char::is_whitespace) && is_safe_http_url(t)
}

/// Si un término de negrita o de código en línea debe verse como enlace de
/// búsqueda: no vacío, de como mucho 80 caracteres y sin terminar en `:`.
pub fn is_keyword_linkable(term: &str) -> bool {
    let t = term.trim();
    !t.is_empty() && t.chars().count() <= 80 && !t.ends_with(':') && !t.chars().any(|c| c.is_control())
}

/// Para el campo `HYPERLINK` de un RTF: deja solo los caracteres que van
/// bien en un grupo ANSI, codificando en porcentaje el resto (tildes,
/// emoji, comillas, controles…).
pub fn url_for_field(url: &str) -> String {
    let mut out = String::new();
    for &b in url.as_bytes() {
        match b {
            b'\\' | b'"' | b'{' | b'}' | 0x00..=0x20 | 0x7f..=0xff => out.push_str(&format!("%{b:02X}")),
            _ => out.push(b as char),
        }
    }
    out
}

/// Si un texto visible tiene aspecto de dominio o de URL (sin distinguir
/// mayúsculas): `google.com`, `HTTPS://…`, `www.ejemplo.es/x`… Se usa para
/// no suplantar el destino real de un enlace Markdown.
pub fn looks_like_domain_or_url(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() || t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return true;
    }
    let host = lower.split('/').next().unwrap_or("");
    host.contains('.')
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-'])
        && host.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_urls_only() {
        for ok in [
            "https://example.com/",
            "http://127.0.0.1:9931/v1",
            "https://sub.ejemplo.es/ruta?x=1&y=2#frag",
            "https://ejemplo.es/a(b)",
        ] {
            assert!(is_safe_http_url(ok), "{ok}");
        }
        for bad in [
            "",
            "http://",
            "https://",
            "http:///sin-host",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://ejemplo.es/x",
            "//ejemplo.es/x",
            "\\\\servidor\\compartido",
            "C:\\ruta",
            "https://ejemplo.es/a b",
            "https://ejemplo.es/a\tb",
            "https://ejemplo.es/a\nb",
            "HTTPS://ejemplo.es/",
            " https://ejemplo.es/",
            "https://ejemplo.es/\"",
        ] {
            assert!(!is_safe_http_url(bad), "{bad}");
        }
    }

    #[test]
    fn search_encoding_accents_and_symbols() {
        assert_eq!(
            search_destination(DEFAULT_BROWSER_SEARCH_URL, "café & té + 100% 🚗"),
            "https://www.google.com/search?q=caf%C3%A9%20%26%20t%C3%A9%20%2B%20100%25%20%F0%9F%9A%97"
        );
        // Los saltos de línea y los espacios seguidos se unen en uno.
        assert_eq!(
            search_destination("https://buscador.es/?q={q}", "uno\n\n dos\t\ttres "),
            "https://buscador.es/?q=uno%20dos%20tres"
        );
    }

    #[test]
    fn search_truncates_at_300_chars_without_splitting() {
        let q = "á".repeat(301);
        let d = search_destination(DEFAULT_BROWSER_SEARCH_URL, &q);
        let encoded = d.trim_start_matches("https://www.google.com/search?q=");
        assert_eq!(encoded.chars().count(), 1800); // 300 × `%C3%A1` (6 caracteres)
        assert_eq!(normalize_query(&q).chars().count(), 300);
    }

    #[test]
    fn template_without_placeholder_or_scheme_falls_back() {
        assert_eq!(effective_template("https://www.google.com/search?q={q}"), "https://www.google.com/search?q={q}");
        for bad in ["", "https://www.google.com/search", "buscador.es/?q={q}", "file:///x?q={q}", "https://ejemplo.es/?q={q}\n"] {
            assert_eq!(effective_template(bad), DEFAULT_BROWSER_SEARCH_URL, "{bad}");
        }
    }

    #[test]
    fn selection_is_url_or_search() {
        assert_eq!(selection_destination("https://b.es/?q={q}", " https://ejemplo.es/x "), "https://ejemplo.es/x");
        assert_eq!(selection_destination("https://b.es/?q={q}", "dos palabras"), "https://b.es/?q=dos%20palabras");
        // Una URL peligrosa nunca se abre: se busca como texto.
        assert_eq!(selection_destination("https://b.es/?q={q}", "javascript:alert(1)"), "https://b.es/?q=javascript%3Aalert%281%29");
        assert!(is_single_url("https://ejemplo.es/x"));
        assert!(!is_single_url("https://ejemplo.es/x y https://otra.es"));
        assert!(!is_single_url("file:///etc/passwd"));
    }

    #[test]
    fn keyword_linkable_limits() {
        assert!(is_keyword_linkable("Rust"));
        assert!(is_keyword_linkable("  error EPIPE  "));
        assert!(!is_keyword_linkable(""));
        assert!(!is_keyword_linkable("   "));
        assert!(!is_keyword_linkable("Nota:"));
        assert!(!is_keyword_linkable("a".repeat(81).as_str()));
        assert!(is_keyword_linkable("a".repeat(80).as_str()));
    }

    #[test]
    fn url_for_field_encodes_non_ascii_and_quotes() {
        assert_eq!(url_for_field("https://ejemplo.es/café"), "https://ejemplo.es/caf%C3%A9");
        assert_eq!(url_for_field("https://ejemplo.es/a\"b"), "https://ejemplo.es/a%22b");
        assert_eq!(url_for_field(r"https://ejemplo.es/a\b"), "https://ejemplo.es/a%5Cb");
        // Los `%` ya codificados no se vuelven a codificar: `%20` queda `%20`.
        assert_eq!(url_for_field("https://b.es/?q=Visual%20Studio"), "https://b.es/?q=Visual%20Studio");
        assert_eq!(url_for_field("https://ejemplo.es/a%20b"), "https://ejemplo.es/a%20b");
    }

    #[test]
    fn domain_or_url_look_is_case_insensitive() {
        for ok in ["google.com", "HTTPS://google.com", "www.ejemplo.es/x", "http://a.es"] {
            assert!(looks_like_domain_or_url(ok), "{ok}");
        }
        for bad in ["el sitio", "hola", ".ejemplo.es", "ejemplo.", "dos palabras.com"] {
            assert!(!looks_like_domain_or_url(bad), "{bad}");
        }
    }
}
