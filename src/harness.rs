//! Arnés de modos: decide el código, no el modelo, cuánto puede buscar y
//! cómo debe responder. Puro: sin red ni ventanas; la única lectura del
//! sistema es la fecha local de hoy, para la copia enviada al modelo.
//!
//! Las instrucciones de modo solo se añaden a la copia de mensajes que
//! sale (`llm::build_messages`); nunca se escriben en `cfg.system_prompt`.
//! Si la búsqueda no está activa o no hay ningún proveedor utilizable, la
//! instrucción no la menciona ni la ofrece.

/// Modo de respuesta de un turno.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// 2-3 frases y, como mucho, una búsqueda si el dato puede haber
    /// cambiado o no se sabe con seguridad.
    Fast,
    /// Hasta tres búsquedas; los hechos se contrastan con al menos dos
    /// fuentes independientes de dominios distintos.
    Contrastado,
    /// Traducción: sin herramientas y sin nada más que la traducción.
    AccionDirecta,
}

/// Límites de un modo, como tabla de datos: instrucción, herramientas y
/// máximos. `max_rounds` incluye la ronda final sin herramientas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
    pub mode: Mode,
    /// Rondas con `buscar_web` permitidas como máximo.
    pub max_searches: usize,
    /// Rondas totales, incluida la última, siempre sin herramientas.
    pub max_rounds: usize,
    /// Si el modo puede usar herramientas en absoluto.
    pub tools: bool,
}

pub fn spec(mode: Mode) -> Spec {
    match mode {
        Mode::Fast => Spec { mode, max_searches: 1, max_rounds: 2, tools: true },
        Mode::Contrastado => Spec { mode, max_searches: 3, max_rounds: 4, tools: true },
        Mode::AccionDirecta => Spec { mode, max_searches: 0, max_rounds: 1, tools: false },
    }
}

pub fn label(mode: Mode) -> &'static str {
    match mode {
        Mode::Fast => "Rápido",
        Mode::Contrastado => "Contrastado",
        Mode::AccionDirecta => "Acción directa",
    }
}

/// Elige el modo a partir del último mensaje del usuario. Traducir va
/// siempre a Acción directa; una pregunta de hechos o de actualidad, a
/// Contrastado; todo lo demás, a Rápido.
pub fn classify(last_user: &str) -> Mode {
    let t = last_user.to_lowercase();
    if t.contains("traduc") || t.contains("tradú") || t.contains("tradu") || t.contains("translate") {
        return Mode::AccionDirecta;
    }
    const FACTUAL: &[&str] = &[
        "¿", "cuánto", "cuál", "cuáles", "cuándo", "dónde", "quién", "precio",
        "verifica", "compara", "fuente", "actualidad", "última", "novedades",
        "resultado", "capital",
    ];
    if FACTUAL.iter().any(|k| t.contains(k)) {
        Mode::Contrastado
    } else {
        Mode::Fast
    }
}

/// Fecha local de hoy como `AAAA-MM-DD`, vía `FILETIME`/`SYSTEMTIME` de
/// Windows (sin dependencias ni lectura de la configuración).
pub fn today_local() -> String {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    use windows::Win32::{Foundation::*, System::Time::*};
    let t = (unix + 11_644_473_600) * 10_000_000;
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&ft, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
    }
    format!("{:04}-{:02}-{:02}", local.wYear, local.wMonth, local.wDay)
}

/// Instrucción del modo para la copia enviada. `search_available` es
/// `web_search` y al menos un proveedor utilizable: si es `false`, la
/// búsqueda no aparece por ningún lado.
pub fn instruction(mode: Mode, search_available: bool, today: &str) -> String {
    match mode {
        Mode::AccionDirecta => format!(
            "Modo: {}. Solo devuelve la traducción, sin números, sin avisos, sin explicaciones y sin texto antes o después. Hoy es {today}.",
            label(mode)
        ),
        Mode::Fast if search_available => format!(
            "Modo: {}. Responde en 2 o 3 frases. Máximo 1 búsqueda con buscar_web, y solo si el dato puede haber cambiado o no lo sabes con seguridad. Si solo pide acortar o reformular lo anterior, no busques. Cita solo con [n], el número de la página en los resultados; nunca escribas URLs. Si no has buscado y el dato puede haber cambiado, termina con [?]. Hoy es {today}.",
            label(mode)
        ),
        Mode::Fast => format!(
            "Modo: {}. Responde en 2 o 3 frases. No tienes búsqueda web disponible; no la menciones. Si el dato puede haber cambiado y no has buscado, termina con [?]. Hoy es {today}.",
            label(mode)
        ),
        Mode::Contrastado if search_available => format!(
            "Modo: {}. Para hechos, precios, noticias, versiones y cualquier dato que pueda haber cambiado: busca primero con buscar_web (hasta 3 búsquedas) antes de responder; no respondas desde la memoria. Si la pregunta pide explicar o arreglar algo que ya aparece en la captura (error, código o texto), no busques. Usa al menos 2 fuentes independientes de dominios distintos y, si se contradicen, dilo brevemente. Si el usuario pide «más corto» o «tradúcelo», contesta sin buscar. Cita solo con [n], el número de la página en los resultados; nunca escribas URLs. Si no has buscado y el dato puede haber cambiado, termina con [?]. Hoy es {today}.",
            label(mode)
        ),
        Mode::Contrastado => format!(
            "Modo: {}. Sin búsqueda web disponible: no la menciones y respóndete solo con lo que sabes, diciendo si no estás seguro. Si el dato puede haber cambiado y no has buscado, termina con [?]. Hoy es {today}.",
            label(mode)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_table_limits() {
        assert_eq!(spec(Mode::Fast), Spec { mode: Mode::Fast, max_searches: 1, max_rounds: 2, tools: true });
        assert_eq!(spec(Mode::Contrastado), Spec { mode: Mode::Contrastado, max_searches: 3, max_rounds: 4, tools: true });
        assert_eq!(spec(Mode::AccionDirecta), Spec { mode: Mode::AccionDirecta, max_searches: 0, max_rounds: 1, tools: false });
        for m in [Mode::Fast, Mode::Contrastado, Mode::AccionDirecta] {
            assert_eq!(spec(m).max_rounds, spec(m).max_searches + 1, "la última ronda va sin herramientas");
        }
    }

    #[test]
    fn classify_translation_is_direct_action() {
        assert_eq!(classify("Tradúcelo al inglés"), Mode::AccionDirecta);
        assert_eq!(classify("translate this please"), Mode::AccionDirecta);
        assert_eq!(classify("Traducción: hola"), Mode::AccionDirecta);
    }

    #[test]
    fn classify_factual_is_contrastado_and_rest_is_fast() {
        assert_eq!(classify("¿Cuál es la capital de Francia?"), Mode::Contrastado);
        assert_eq!(classify("¿Cuánto cuesta hoy?"), Mode::Contrastado);
        assert_eq!(classify("Compara las dos fuentes"), Mode::Contrastado);
        assert_eq!(classify("Identifica lo que aparece en la captura"), Mode::Fast);
        assert_eq!(classify("Más corto, por favor"), Mode::Fast);
        assert_eq!(classify(""), Mode::Fast);
    }

    #[test]
    fn instructions_carry_date_and_limits() {
        let fast = instruction(Mode::Fast, true, "2026-12-29");
        assert!(fast.contains("2 o 3 frases") && fast.contains("Máximo 1 búsqueda") && fast.contains("2026-12-29"), "{fast}");
        let checked = instruction(Mode::Contrastado, true, "2026-12-29");
        assert!(checked.contains("hasta 3 búsquedas") && checked.contains("busca primero") && checked.contains("dominios distintos") && checked.contains("contradicen"), "{checked}");
        assert!(checked.contains("«más corto»") && checked.contains("sin buscar"), "{checked}");
        assert!(fast.contains("[n]") && fast.contains("nunca escribas URLs") && fast.contains("[?]"), "{fast}");
        assert!(checked.contains("termina con [?]"), "{checked}");
        let direct = instruction(Mode::AccionDirecta, true, "2026-12-29");
        assert!(direct.contains("Solo devuelve la traducción") && direct.contains("sin números"), "{direct}");
        assert!(!direct.contains("buscar_web"), "{direct}");
    }

    #[test]
    fn instructions_without_search_never_offer_it() {
        for m in [Mode::Fast, Mode::Contrastado, Mode::AccionDirecta] {
            let s = instruction(m, false, "2026-12-29");
            assert!(!s.contains("buscar_web"), "{m:?}: {s}");
            assert!(s.contains("2026-12-29"), "{s}");
        }
        assert!(instruction(Mode::Fast, false, "2026-12-29").contains("No tienes búsqueda web"));
    }

    #[test]
    fn today_local_is_a_date() {
        let d = today_local();
        let parts: Vec<&str> = d.split('-').collect();
        assert_eq!(parts.len(), 3, "{d}");
        assert_eq!((parts[0].len(), parts[1].len(), parts[2].len()), (4, 2, 2), "{d}");
    }
}
