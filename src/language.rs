//! Detección local del idioma de la captura, sin red ni dependencias.
//!
//! El idioma de la captura se decide por una heurística de palabras
//! frecuentes y diacríticos: solo se afirma con una ventaja clara y
//! texto suficiente; lo corto o dudoso devuelve `None` (sin botón
//! «Traducir»). El idioma de la interfaz es `i18n::current`.
const STOP: &[(&str, &[&str])] = &[
    ("en", &["the", "is", "and", "of", "to", "in", "you", "that", "it", "for", "on", "are", "as", "with", "at", "by", "they", "this", "have", "from", "or", "not", "but", "we", "he", "she"]),
    ("es", &["el", "la", "los", "las", "un", "una", "de", "del", "que", "es", "con", "por", "para", "en", "y", "lo", "su", "al", "este", "esto", "como", "más", "pero", "los", "del"]),
    // Gallego: las palabras compartidas con el español puntúan igual
    // en ambos, así que hace falta un distintivo (unha, non, xa…)
    // para ganar por dos: en duda, `None` (sin botón «Traducir»).
    ("gl", &["unha", "non", "xa", "moi", "sen", "tamén", "agora", "outro", "outra", "iso", "isto", "de", "que", "en", "e", "con", "por", "para", "do", "da", "os", "as", "un", "este", "como", "máis", "pero", "se", "a", "o"]),
    ("fr", &["le", "la", "les", "des", "une", "de", "à", "et", "est", "que", "qui", "il", "elle", "au", "du", "dans", "par", "pour", "sur", "avec", "je", "nous"]),
    ("de", &["der", "die", "das", "und", "ist", "ein", "eine", "mit", "für", "auf", "zu", "im", "den", "ich", "wir", "von", "die", "nicht", "das"]),
    ("it", &["il", "di", "che", "è", "la", "un", "una", "per", "con", "non", "in", "del", "da", "non", "questo", "gli", "le", "sono"]),
    ("pt", &["o", "a", "os", "as", "um", "uma", "de", "que", "é", "em", "do", "da", "para", "com", "não", "os", "as", "isto", "este"]),
];

/// Idioma probable de `text`, o `None` si es corto o dudoso.
pub fn detect_language(text: &str) -> Option<&'static str> {
    let words: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != 'ñ' && c != 'á' && c != 'é' && c != 'í' && c != 'ó' && c != 'ú' && c != 'ü' && c != 'ã' && c != 'õ' && c != 'ç')
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    if words.len() < 4 {
        return None;
    }
    let mut scores: Vec<(&str, i32)> = STOP.iter().map(|(lang, _)| (*lang, 0)).collect();
    for w in &words {
        for (i, (_, stop)) in STOP.iter().enumerate() {
            if stop.contains(&w.as_str()) {
                scores[i].1 += 1;
            }
        }
    }
    // Diacríticos muy propios de un idioma dan un punto extra.
    if text.contains('ñ') {
        if let Some(s) = scores.iter_mut().find(|(l, _)| *l == "es") { s.1 += 1; }
    }
    if text.contains('ß') {
        if let Some(s) = scores.iter_mut().find(|(l, _)| *l == "de") { s.1 += 1; }
    }
    if text.contains('ã') || text.contains('õ') {
        if let Some(s) = scores.iter_mut().find(|(l, _)| *l == "pt") { s.1 += 1; }
    }
    scores.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    let (best, top) = scores[0];
    let second = scores.get(1).map(|(_, s)| *s).unwrap_or(0);
    if top >= 2 && top - second >= 2 {
        Some(best)
    } else {
        None
    }
}

pub fn should_translate(text: &str, user_lang: &str) -> bool {
    detect_language(text).is_some_and(|lang| lang != user_lang)
}

/// Nombre del idioma de destino para la instrucción de traducción.
/// Solo lo ejercita su test: la app usa `i18n::LanguageCode::own_name()`.
#[cfg(test)]
pub fn language_name(code: &str) -> &'static str {
    match code {
        "en" => "inglés",
        "fr" => "francés",
        "de" => "alemán",
        "it" => "italiano",
        "pt" => "portugués",
        "gl" => "gallego",
        _ => "español",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_clear_languages() {
        assert_eq!(detect_language("The price is not the same and you have to pay for it"), Some("en"));
        assert_eq!(detect_language("El precio es el mismo y no tienes que pagar por eso"), Some("es"));
        assert_eq!(detect_language("Le prix n'est pas le même et vous devez payer pour cela"), Some("fr"));
        assert_eq!(detect_language("Der Preis ist nicht der gleiche und Sie müssen dafür zahlen"), Some("de"));
        assert_eq!(detect_language("O prezo non é o mesmo e non tes que pagar por iso xa"), Some("gl"));
        // Español y gallego se parecen: sin distintivos claros, duda.
        assert_eq!(detect_language("O prezo é o mesmo e non hai que pagar"), None);
    }

    #[test]
    fn short_or_doubtful_text_is_none() {
        assert_eq!(detect_language("Hola mundo"), None);
        assert_eq!(detect_language(""), None);
        assert_eq!(detect_language("123 456 789 012"), None);
    }

    #[test]
    fn should_translate_only_other_language() {
        let en = "The price is not the same and you have to pay for it";
        assert!(should_translate(en, "es"));
        assert!(!should_translate(en, "en"));
        assert!(!should_translate("Hola", "es"));
    }

    #[test]
    fn language_names_cover_user_languages() {
        assert_eq!(language_name("en"), "inglés");
        assert_eq!(language_name("gl"), "gallego");
        assert_eq!(language_name("xx"), "español");
    }
}
