//! Búsqueda pura en el historial: sin Win32 ni disco. Los textos se
//! guardan limpios y con una copia normalizada (`folded`) para comparar
//! sin importar mayúsculas ni tildes; `ñ` equivale a `n`.

use crate::history::Conversation;
use std::ops::Range;

/// Origen de un campo: este orden es la prioridad al elegir fragmento.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Answer,
    Image,
    Question,
}

#[derive(Clone, Debug)]
struct Field {
    source: Source,
    /// Texto ya limpio, para enseñarlo.
    text: String,
    /// Texto normalizado, para buscar.
    folded: String,
}

#[derive(Clone, Debug)]
pub struct Doc {
    pub id: String,
    pub updated: u64,
    pub title: String,
    pub has_image_text: bool,
    fields: Vec<Field>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// Términos ya normalizados, sin repetidos ni vacíos.
    terms: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    pub source: Source,
    pub text: String,
}

impl Doc {
    pub fn new(c: &Conversation) -> Doc {
        let mut fields = Vec::new();
        for m in &c.messages {
            let source = match m.role.as_str() {
                "assistant" => Source::Answer,
                "user" if !m.auto => Source::Question,
                _ => continue,
            };
            push_field(&mut fields, source, &m.text);
        }
        let has_image_text = c.ocr.as_deref().is_some_and(|ocr| push_field(&mut fields, Source::Image, ocr));
        Doc { id: c.id.clone(), updated: c.updated, title: c.title(), has_image_text, fields }
    }

    pub fn matches(&self, q: &Query) -> bool {
        q.is_empty()
            || q.terms.iter().all(|t| self.fields.iter().any(|f| f.folded.contains(t.as_str())))
    }

    pub fn snippet(&self, q: &Query) -> Option<Snippet> {
        if q.is_empty() {
            let field = self.fields.iter().find(|f| f.source == Source::Image)?;
            return Some(Snippet { source: field.source, text: window_text(&field.text, 0, 0) });
        }
        let mut best: Option<(&Field, usize)> = None;
        for field in &self.fields {
            let count = q.terms.iter().filter(|t| field.folded.contains(t.as_str())).count();
            let better = match best {
                None => count > 0,
                Some((best_field, best_count)) => {
                    count > best_count || (count == best_count && field.source < best_field.source)
                }
            };
            if better {
                best = Some((field, count));
            }
        }
        let (field, _) = best?;
        // Primera coincidencia: la posición más temprana de cualquier término.
        let mut first: Option<(usize, usize)> = None;
        for term in &q.terms {
            if let Some(pos) = field.folded.find(term.as_str()) {
                if first.is_none_or(|(best_pos, _)| pos < best_pos) {
                    first = Some((pos, term.len()));
                }
            }
        }
        let (folded_pos, term_len) = first?;
        let entries = fold_map(&field.text);
        let match_char = folded_to_char_index(&entries, folded_pos)?;
        let match_end_char = field.text[..folded_range_to_orig(&entries, folded_pos, folded_pos + term_len).end].chars().count();
        let chars: Vec<char> = field.text.chars().collect();
        let desired = match_char.saturating_sub(24);
        let start = if desired == 0 {
            0
        } else if chars[desired - 1].is_whitespace() {
            desired
        } else {
            // A principio de palabra, pero sin saltarse la coincidencia.
            match chars[desired..].iter().position(|c| c.is_whitespace()) {
                Some(offset) => {
                    let candidate = desired + offset + 1;
                    if candidate <= match_char { candidate } else { match_char }
                }
                None => match_char,
            }
        };
        Some(Snippet { source: field.source, text: window_text(&field.text, start, match_end_char) })
    }
}

impl Query {
    pub fn parse(s: &str) -> Query {
        let folded = fold(&clean(s));
        let mut terms = Vec::new();
        for term in folded.split(' ') {
            if !term.is_empty() && !terms.iter().any(|t| t == term) {
                terms.push(term.to_string());
            }
        }
        Query { terms }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }
}

/// Rangos de BYTES de `text` que coinciden con algún término, ordenados y
/// sin solaparse.
pub fn marks(text: &str, q: &Query) -> Vec<Range<usize>> {
    if q.is_empty() {
        return Vec::new();
    }
    let folded = fold(text);
    let entries = fold_map(text);
    let mut ranges = Vec::new();
    for term in &q.terms {
        if term.is_empty() {
            continue;
        }
        let mut from = 0;
        while let Some(pos) = folded[from..].find(term.as_str()) {
            let folded_start = from + pos;
            let folded_end = folded_start + term.len();
            ranges.push(folded_range_to_orig(&entries, folded_start, folded_end));
            from = folded[folded_start..].chars().next().map_or(folded_start + 1, |c| folded_start + c.len_utf8());
        }
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut() {
            if range.start <= last.end {
                last.end = last.end.max(range.end);
                continue;
            }
        }
        merged.push(range);
    }
    merged
}

/// Añade un campo si tras la limpieza queda texto; dice si lo ha añadido.
fn push_field(fields: &mut Vec<Field>, source: Source, raw: &str) -> bool {
    let text = clean(raw);
    if text.is_empty() {
        return false;
    }
    let folded = fold(&text);
    fields.push(Field { source, text, folded });
    true
}

/// Quita `*` y `` ` `` y une cualquier tirada de blancos en un espacio.
/// No quita `#`: «C#» debe poder buscarse.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars() {
        if c == '*' || c == '`' {
            continue;
        }
        if c.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_space = false;
        out.push(c);
    }
    out
}

fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        fold_one(c, &mut out);
    }
    out
}

/// Emite en `out` los caracteres normalizados de un solo carácter: en
/// minúsculas, sin marcas combinantes y con la letra base si lleva
/// diacrítico.
fn fold_one(c: char, out: &mut String) {
    for low in c.to_lowercase() {
        if ('\u{0300}'..='\u{036f}').contains(&low) {
            continue;
        }
        if let Some(base) = base_letter(low) {
            out.push_str(base);
        } else {
            out.push(low);
        }
    }
}

/// Letra base de una letra latina con diacrítico (ya en minúsculas), o
/// `None` si no lleva diacrítico. Las ligaduras y expansiones de dos
/// caracteres devuelven su forma desplegada.
fn base_letter(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => "c",
        'ð' | 'ď' | 'đ' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ĵ' => "j",
        'ķ' | 'ĸ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' | 'ŋ' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' | 'ſ' => "s",
        'ţ' | 'ť' | 'ŧ' | 'ț' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        'þ' => "th",
        'ĳ' => "ij",
        _ => return None,
    })
}

/// Correspondencia entre caracteres de `text` y sus rangos en `folded`.
struct FoldEntry {
    char_index: usize,
    orig_start: usize,
    orig_end: usize,
    folded_start: usize,
    folded_end: usize,
}

fn fold_map(text: &str) -> Vec<FoldEntry> {
    let mut entries = Vec::with_capacity(text.chars().count());
    let mut folded_pos = 0;
    for (char_index, (orig_start, c)) in text.char_indices().enumerate() {
        let folded_start = folded_pos;
        let mut folded = String::new();
        fold_one(c, &mut folded);
        folded_pos += folded.len();
        entries.push(FoldEntry { char_index, orig_start, orig_end: orig_start + c.len_utf8(), folded_start, folded_end: folded_pos });
    }
    entries
}

/// Índice de carácter de `text` que contiene la posición en `folded`.
fn folded_to_char_index(entries: &[FoldEntry], folded_pos: usize) -> Option<usize> {
    entries.iter().find(|e| e.folded_start <= folded_pos && folded_pos < e.folded_end).map(|e| e.char_index)
}

/// Rango en `text` de un rango en `folded`: un carácter que genera varios
/// (ß→ss) se marca entero y las marcas combinantes que siguen a una letra
/// marcada quedan dentro.
fn folded_range_to_orig(entries: &[FoldEntry], folded_start: usize, folded_end: usize) -> Range<usize> {
    let Some(start) = entries.iter().find(|e| e.folded_start <= folded_start && folded_start < e.folded_end) else {
        return 0..0;
    };
    let Some(end_index) = entries.iter().rposition(|e| e.folded_start < folded_end) else {
        return start.orig_start..start.orig_start;
    };
    let mut orig_end = entries[end_index].orig_end;
    let mut next = end_index + 1;
    while next < entries.len() && entries[next].folded_start == entries[next].folded_end {
        orig_end = entries[next].orig_end;
        next += 1;
    }
    start.orig_start..orig_end
}

/// Fragmento de como mucho 160 caracteres en total, desde `start`
/// (índice de carácter) y sin partir el carácter de `min_end`.
fn window_text(text: &str, start: usize, min_end: usize) -> String {
    let total = text.chars().count();
    let mut end = (start + if start > 0 { 159 } else { 160 }).min(total);
    if end < total {
        end = end.saturating_sub(1); // reservar el `…` de atrás
    }
    end = end.max(min_end.min(total));
    let offsets: Vec<usize> = text.char_indices().map(|(i, _)| i).chain([text.len()]).collect();
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.push_str(&text[offsets[start]..offsets[end]]);
    if end < total {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Message, Conversation};

    fn msg(role: &str, text: &str, auto: bool) -> Message {
        Message { role: role.into(), text: text.into(), auto, sources: Vec::new(), direct: false }
    }

    fn conv(messages: Vec<Message>, ocr: Option<&str>) -> Conversation {
        Conversation { id: "1".into(), updated: 1_700_000_000, ocr: ocr.map(str::to_string), messages }
    }

    #[test]
    fn mayusculas_y_tildes_en_ambos_sentidos_y_enye() {
        let doc = Doc::new(&conv(vec![msg("assistant", "La CAFÉ está en la factura", false)], None));
        assert!(doc.matches(&Query::parse("café")));
        assert!(doc.matches(&Query::parse("CAFE")));
        assert!(doc.matches(&Query::parse("factura")));
        let sin_tilde = Doc::new(&conv(vec![msg("assistant", "El cafe y el nino", false)], None));
        assert!(sin_tilde.matches(&Query::parse("café")));
        assert!(sin_tilde.matches(&Query::parse("niño")));
        let con_tilde = Doc::new(&conv(vec![msg("assistant", "El niño comió", false)], None));
        assert!(con_tilde.matches(&Query::parse("nino")));
        assert!(con_tilde.matches(&Query::parse("COMIÓ")));
    }

    #[test]
    fn texto_en_nfd() {
        let nfd = Doc::new(&conv(vec![msg("assistant", "cafe\u{301} y té", false)], None));
        assert!(nfd.matches(&Query::parse("café")));
        assert!(nfd.matches(&Query::parse("cafe\u{301}")));
        let nfc = Doc::new(&conv(vec![msg("assistant", "café", false)], None));
        assert!(nfc.matches(&Query::parse("cafe\u{301}")));
    }

    #[test]
    fn varias_palabras_repartidas_y_falta_una() {
        let doc = Doc::new(&conv(
            vec![msg("assistant", "respuesta sobre facturas", false), msg("user", "pregunta sobre el importe", false)],
            Some("texto de la imagen"),
        ));
        assert!(doc.matches(&Query::parse("importe facturas")));
        assert!(doc.matches(&Query::parse("facturas texto")));
        assert!(!doc.matches(&Query::parse("facturas inexistente")));
    }

    #[test]
    fn subcadena_y_limpieza() {
        let doc = Doc::new(&conv(vec![msg("assistant", "  hola\n\n   facturas **importantes** `x` ", false)], None));
        assert!(doc.matches(&Query::parse("factur")));
        assert_eq!(doc.fields[0].text, "hola facturas importantes x");
    }

    #[test]
    fn pregunta_automatica_ignorada_y_normal_encontrada() {
        let doc = Doc::new(&conv(vec![msg("user", "Describe la captura", true)], None));
        assert!(!doc.matches(&Query::parse("describe")));
        let doc = Doc::new(&conv(vec![msg("user", "mi pregunta única", false)], None));
        assert!(doc.matches(&Query::parse("única")));
        let snippet = doc.snippet(&Query::parse("unica")).unwrap();
        assert_eq!(snippet.source, Source::Question);
    }

    #[test]
    fn c_sharp_conserva_el_hash() {
        let doc = Doc::new(&conv(vec![msg("assistant", "**C#** y `Rust`", false)], None));
        assert_eq!(doc.fields[0].text, "C# y Rust");
        assert!(doc.matches(&Query::parse("c#")));
        assert!(doc.matches(&Query::parse("**C#**")));
    }

    #[test]
    fn consulta_vacia_o_solo_asteriscos() {
        let doc = Doc::new(&conv(vec![msg("assistant", "algo", false)], Some("texto de la imagen")));
        assert!(Query::parse("").is_empty());
        assert!(Query::parse("*** `").is_empty());
        assert!(doc.matches(&Query::parse("")));
        let snippet = doc.snippet(&Query::parse("")).unwrap();
        assert_eq!(snippet.source, Source::Image);
        assert!(snippet.text.starts_with("texto"));
        let sin_ocr = Doc::new(&conv(vec![msg("assistant", "algo", false)], None));
        assert!(sin_ocr.snippet(&Query::parse("")).is_none());
    }

    #[test]
    fn sin_ocr_y_ocr_en_blanco() {
        let doc = Doc::new(&conv(vec![msg("assistant", "algo", false)], None));
        assert!(!doc.has_image_text);
        assert!(doc.fields.iter().all(|f| f.source != Source::Image));
        let doc = Doc::new(&conv(vec![msg("assistant", "algo", false)], Some("   \n\t")));
        assert!(!doc.has_image_text);
        assert!(doc.fields.iter().all(|f| f.source != Source::Image));
        let doc = Doc::new(&conv(vec![msg("assistant", "algo", false)], Some("texto")));
        assert!(doc.has_image_text);
    }

    #[test]
    fn eleccion_de_campo_y_empate() {
        let doc = Doc::new(&conv(
            vec![msg("assistant", "uno", false), msg("user", "uno", false)],
            Some("uno"),
        ));
        assert_eq!(doc.snippet(&Query::parse("uno")).unwrap().source, Source::Answer);
        let doc = Doc::new(&conv(vec![msg("user", "uno", false)], Some("uno")));
        assert_eq!(doc.snippet(&Query::parse("uno")).unwrap().source, Source::Image);
        // Más términos distintos gana a la prioridad.
        let doc = Doc::new(&conv(vec![msg("assistant", "uno", false), msg("user", "uno", false)], Some("uno dos")));
        assert_eq!(doc.snippet(&Query::parse("uno dos")).unwrap().source, Source::Image);
    }

    #[test]
    fn fragmento_en_texto_largo() {
        let q = Query::parse("buscada");
        let beginning = Doc::new(&conv(vec![msg("assistant", &format!("buscada {}", "relleno ".repeat(40)), false)], None));
        let s = beginning.snippet(&q).unwrap();
        assert!(!s.text.starts_with('…'));
        assert!(s.text.ends_with('…'));
        assert!(s.text.chars().count() <= 160);
        assert!(!marks(&s.text, &q).is_empty());
        let middle = Doc::new(&conv(
            vec![msg("assistant", &format!("{} buscada {}", "relleno ".repeat(40), "relleno ".repeat(40)), false)],
            None,
        ));
        let s = middle.snippet(&q).unwrap();
        assert!(s.text.starts_with('…'));
        assert!(s.text.ends_with('…'));
        assert!(s.text.chars().count() <= 160);
        assert!(s.text.chars().take_while(|c| *c != 'b').count() <= 25);
        assert!(!marks(&s.text, &q).is_empty());
        let end = Doc::new(&conv(vec![msg("assistant", &format!("{} buscada", "relleno ".repeat(40)), false)], None));
        let s = end.snippet(&q).unwrap();
        assert!(s.text.starts_with('…'));
        assert!(!s.text.ends_with('…'));
        assert!(s.text.chars().count() <= 160);
        assert!(!marks(&s.text, &q).is_empty());
    }

    #[test]
    fn eszett_e_i_puntos_antes_de_la_coincidencia() {
        let doc = Doc::new(&conv(vec![msg("assistant", "Straße y STRASSE", false)], None));
        assert!(doc.matches(&Query::parse("strasse")));
        assert!(doc.matches(&Query::parse("straße")));
        assert_eq!(marks("Straße", &Query::parse("strasse")), vec![0..7]);
        assert_eq!(marks("İ", &Query::parse("i")), vec![0..2]);
        let doc = Doc::new(&conv(vec![msg("assistant", &format!("{} buscada {}", "ßßß ".repeat(10), "İİİ ".repeat(10)), false)], None));
        let s = doc.snippet(&Query::parse("buscada")).unwrap();
        assert!(s.text.contains("buscada"));
        assert!(!marks(&s.text, &Query::parse("buscada")).is_empty());
    }

    #[test]
    fn marcas_combinantes_y_emojis_alrededor_del_corte() {
        assert_eq!(marks("cafe\u{301}", &Query::parse("cafe")), vec![0..6]);
        let doc = Doc::new(&conv(vec![msg("assistant", &format!("{} buscada {}", "🚀 ".repeat(40), "🚀 ".repeat(40)), false)], None));
        let q = Query::parse("buscada");
        let s = doc.snippet(&q).unwrap();
        assert!(s.text.starts_with('…'));
        assert!(s.text.chars().count() <= 160);
        assert!(!marks(&s.text, &q).is_empty());
    }

    #[test]
    fn marks_fusiona_solapes_y_ordena() {
        assert_eq!(marks("facturas", &Query::parse("fact factu")), vec![0..5]);
        assert_eq!(marks("banana", &Query::parse("ana nan")), vec![1..6]);
        assert_eq!(marks("hola mundo", &Query::parse("mundo hola")), vec![0..4, 5..10]);
    }

    #[test]
    fn base_letter_rango_latin1_y_extras() {
        // Cada letra alfabética de U+00C0..=U+017F, normalizada, queda en
        // ASCII minúsculas (excluye `×` y `÷`, que no son letras).
        for cp in 0xC0u32..=0x17F {
            let c = char::from_u32(cp).unwrap();
            if !c.is_alphabetic() {
                continue;
            }
            let mut folded = String::new();
            fold_one(c, &mut folded);
            assert!(!folded.is_empty(), "U+{cp:04X} {c} sin normalización");
            assert!(
                folded.chars().all(|ch| ch.is_ascii_lowercase()),
                "U+{cp:04X} {c} -> {folded:?} no es ASCII minúscula"
            );
        }
        assert_eq!(base_letter('ș'), Some("s"));
        assert_eq!(base_letter('ț'), Some("t"));
        assert_eq!(base_letter('ł'), Some("l"));
        assert_eq!(base_letter('ø'), Some("o"));
        assert_eq!(base_letter('đ'), Some("d"));
        assert_eq!(fold("ȘȚ ŁØĐ"), "st lod");
    }

    #[test]
    fn el_titulo_se_encuentra_buscarlo() {
        let doc = Doc::new(&conv(vec![msg("assistant", "**Facturas** y pagos", false)], None));
        assert!(doc.matches(&Query::parse("facturas")));
        let long = Doc::new(&conv(
            vec![msg("assistant", "**La factura del proveedor principal de servicios y suministros varios**", false)],
            None,
        ));
        assert!(long.title.ends_with('…'));
        assert!(long.matches(&Query::parse("proveedor")));
        assert!(long.matches(&Query::parse(long.title.split_whitespace().next().unwrap_or(""))));
    }

    #[test]
    #[ignore = "medición: solo a mano con --ignored --nocapture en release"]
    fn tiempo_de_busqueda() {
        use std::time::Instant;
        let vocab = [
            "factura", "importe", "captura", "imagen", "texto", "respuesta", "pregunta", "precio", "fecha", "usuario",
            "modelo", "pantalla", "boton", "ventana", "archivo", "proyecto", "documento", "servicio", "cliente", "resumen",
        ];
        let mut convs = Vec::new();
        for i in 0..500usize {
            let mut messages = Vec::new();
            for m in 0..6 {
                let mut text = String::new();
                for k in 0..200 {
                    text.push_str(vocab[(i + m * 3 + k) % vocab.len()]);
                    text.push(' ');
                }
                if m == 0 {
                    text.push_str("frecuente ");
                }
                if i % 10 == 0 && m == 2 {
                    text.push_str("tresuna tresdos trester ");
                }
                messages.push(msg(if m % 2 == 0 { "assistant" } else { "user" }, &text, false));
            }
            convs.push(Conversation { id: i.to_string(), updated: 1_700_000_000 + i as u64, ocr: Some("texto de la imagen frecuente".into()), messages });
        }
        let start = Instant::now();
        let docs: Vec<Doc> = convs.iter().map(Doc::new).collect();
        println!("crear 500 Doc: {:?}", start.elapsed());
        for (label, query) in [
            ("sin coincidencias", Query::parse("palabrainexistente")),
            ("frecuente", Query::parse("frecuente")),
            ("tres palabras", Query::parse("tresuna tresdos trester")),
        ] {
            let mut times = Vec::new();
            let mut count = 0;
            for _ in 0..20 {
                let t = Instant::now();
                count = docs.iter().filter(|d| d.matches(&query)).count();
                times.push(t.elapsed());
            }
            times.sort();
            println!("{label}: coinciden {count}, mediana {:?}, máximo {:?}", times[times.len() / 2], times.last().unwrap());
        }
        let t = Instant::now();
        let mut found = 0;
        for doc in docs.iter().filter(|d| d.matches(&Query::parse("frecuente"))).take(10) {
            if doc.snippet(&Query::parse("frecuente")).is_some() {
                found += 1;
            }
        }
        println!("snippet de 10: {found} con fragmento en {:?}", t.elapsed());
    }
}
