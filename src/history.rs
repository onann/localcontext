use crate::config::{data_dir, write_atomic};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const RETENTION_SECS: u64 = 7 * 24 * 3600;

/// Fuente numerada de una respuesta: el número que el modelo cita con
/// `[n]` en la copia enviada, con su título y su URL real.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub number: usize,
    pub title: String,
    pub url: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub text: String,
    /// Pregunta lanzada sola al capturar: no se pinta en la conversación.
    #[serde(default)]
    pub auto: bool,
    /// Fuentes citadas en esta respuesta. Las conversaciones guardadas
    /// antes del arnés no traen el campo: se interpreta como vacío.
    #[serde(default)]
    pub sources: Vec<Source>,
    /// Respuesta de acción directa (traducción): sus `[n]` son texto del
    /// original, no citas, y se muestran y reenvían tal cual.
    #[serde(default)]
    pub direct: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub updated: u64,
    /// Texto OCR de la captura, si se ha calculado.
    #[serde(default)]
    pub ocr: Option<String>,
    pub messages: Vec<Message>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Marca de tiempo de una línea JSON, si se puede leer.
fn line_ts(line: &str) -> Option<u64> {
    let rest = line.split_once("\"ts\":")?.1;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Líneas de un registro JSON por línea (`trace` y `diag`) que no han
/// caducado: las de menos de 7 días según su `ts`, y las que no traen
/// marca (no se puede saber su edad). Solo comparten esto: la
/// escritura de cada registro es distinta a propósito.
pub(crate) fn fresh_lines(content: &str, now_secs: u64) -> Vec<&str> {
    content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter(|l| line_ts(l).is_none_or(|ts| ts.saturating_add(RETENTION_SECS) >= now_secs))
        .collect()
}

pub fn history_dir() -> PathBuf {
    data_dir().join("history")
}

pub fn image_path(id: &str) -> PathBuf {
    history_dir().join(format!("{id}.png"))
}

/// Original a tamaño completo cuando la captura supera `MAX_SEND`.
pub fn full_path(id: &str) -> PathBuf {
    history_dir().join(format!("{id}-full.png"))
}

/// Añade el texto OCR de la captura a una conversación ya guardada,
/// sin cambiar `updated`: no cambia su orden ni su caducidad. Si aún no
/// está en disco no crea nada: lo guardará `finish` al terminar.
pub fn store_ocr(id: &str, text: &str) -> io::Result<()> {
    store_ocr_in(&history_dir(), id, text)
}

fn store_ocr_in(dir: &Path, id: &str, text: &str) -> io::Result<()> {
    let path = dir.join(format!("{id}.json"));
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut conv: Conversation = serde_json::from_slice(&bytes)?;
    if conv.ocr.as_deref().is_some_and(|o| !o.trim().is_empty()) || text.trim().is_empty() {
        return Ok(());
    }
    conv.ocr = Some(text.to_string());
    write_atomic(&path, &serde_json::to_vec(&conv)?)
}

impl Conversation {
    pub fn new() -> Self {
        let ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
        Self { id: ms.to_string(), updated: now(), ocr: None, messages: Vec::new() }
    }

    pub fn save(&mut self) -> io::Result<()> {
        self.updated = now();
        write_atomic(&history_dir().join(format!("{}.json", self.id)), &serde_json::to_vec(self)?)
    }

    pub fn title(&self) -> String {
        let text = self
            .messages
            .iter()
            .find(|m| m.role == "assistant")
            .or_else(|| self.messages.first())
            .map(|m| m.text.as_str())
            .unwrap_or("");
        let clean: String = text.chars().filter(|c| !"*#`".contains(*c)).collect();
        let line = clean.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(crate::i18n::t_current(crate::i18n::Key::NoText));
        let mut t: String = line.chars().take(56).collect();
        if line.chars().count() > 56 {
            t.push('…');
        }
        t
    }
}

fn load_file(p: &Path) -> Option<Conversation> {
    serde_json::from_slice(&fs::read(p).ok()?).ok()
}

pub fn load(id: &str) -> Option<Conversation> {
    load_file(&history_dir().join(format!("{id}.json")))
}

/// Conversaciones vigentes, de más reciente a más antigua.
pub fn list() -> Vec<Conversation> {
    let mut v: Vec<_> = fs::read_dir(history_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| load_file(&e.path()))
        .collect();
    v.sort_by_key(|c| std::cmp::Reverse(c.updated));
    v
}

pub fn purge() {
    purge_dir(&history_dir(), now(), &crate::chat::open_conv_ids());
    // Las trazas del arnés comparten la retención de 7 días.
    crate::trace::purge();
    crate::diag::purge();
}

/// Borra lo que lleva más de 7 días sin actividad, incluidas capturas huérfanas.
/// Agrupa por id único: `<id>.json`, `<id>.png` y `<id>-full.png` se
/// borran juntos, y el sufijo `-full` no se confunde con otra conversación
/// porque los ids son marcas de tiempo sin guiones.
fn purge_dir(dir: &Path, now: u64, protected: &std::collections::HashSet<String>) {
    use std::collections::HashSet;
    // Temporales huérfanos de `write_atomic` (`.<nombre>-<pid>-<nanos>-<seq>.tmp`):
    // solo se reconocen dentro del historial y por la hora del fichero,
    // nunca por el nombre del destino. Fuera de aquí no se borra nada.
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".tmp") {
            continue;
        }
        let Some(mtime) = e
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
        else {
            continue;
        };
        if mtime.saturating_add(RETENTION_SECS) < now {
            let _ = fs::remove_file(e.path());
        }
    }
    let mut ids: HashSet<String> = HashSet::new();
    let mut stamps: HashMap<String, u64> = HashMap::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let id = if let Some(id) = name.strip_suffix("-full.png") {
            id.to_string()
        } else if let Some(id) = name.strip_suffix(".json") {
            id.to_string()
        } else if let Some(id) = name.strip_suffix(".png") {
            id.to_string()
        } else {
            continue;
        };
        if !ids.insert(id.clone()) {
            continue;
        }
        let stamp = load_file(&dir.join(format!("{id}.json"))).map(|c| c.updated).or_else(|| {
            let m = e.metadata().ok()?.modified().ok()?;
            Some(m.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs())
        });
        if let Some(s) = stamp {
            stamps.insert(id, s);
        }
    }
    for (id, s) in stamps {
        // Conversación abierta en una ventana: aunque lleve más de 7 días,
        // no se borra (resucitaría corrupta al volver a guardarla).
        if protected.contains(&id) {
            continue;
        }
        if s.saturating_add(RETENTION_SECS) < now {
            let _ = fs::remove_file(dir.join(format!("{id}-full.png")));
            let _ = fs::remove_file(dir.join(format!("{id}.png")));
            let _ = fs::remove_file(dir.join(format!("{id}.json")));
        }
    }
}

pub fn clear() {
    clear_dir(&history_dir());
}

fn clear_dir(dir: &Path) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().extension().is_some_and(|x| x == "json" || x == "png" || x == "tmp") {
            let _ = fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expired_lines_are_filtered_by_ts_not_file_date() {
        // Aunque el fichero se acabe de escribir, las líneas de más de
        // 7 días según su `ts` caducan; las recientes y sin marca quedan.
        let t = 1_700_000_000u64;
        let content = format!(
            "{{\"ts\":{}}}\n{{\"ts\":{}}}\n{{\"sin_ts\":true}}\n",
            t - RETENTION_SECS - 60,
            t - RETENTION_SECS + 60
        );
        let fresh = fresh_lines(&content, t);
        assert_eq!(fresh.len(), 2, "{fresh:?}");
        assert!(fresh[0].contains(&format!("\"ts\":{}", t - RETENTION_SECS + 60)), "{fresh:?}");
        assert_eq!(fresh[1], "{\"sin_ts\":true}");
    }

    #[test]
    fn purge_removes_only_expired() {
        let d = std::env::temp_dir().join(format!("lc-purge-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let t = now();
        for (id, age) in [("old", RETENTION_SECS + 60), ("new", RETENTION_SECS - 60)] {
            let c = Conversation { id: id.into(), updated: t - age, ocr: None, messages: vec![] };
            fs::write(d.join(format!("{id}.json")), serde_json::to_vec(&c).unwrap()).unwrap();
            fs::write(d.join(format!("{id}.png")), b"x").unwrap();
        }
        fs::write(d.join("orphan.png"), b"x").unwrap();
        purge_dir(&d, t, &std::collections::HashSet::new());
        let mut left: Vec<_> =
            fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["new.json", "new.png", "orphan.png"]);
        purge_dir(&d, t + RETENTION_SECS + 60, &std::collections::HashSet::new());
        assert_eq!(fs::read_dir(&d).unwrap().count(), 0);
        fs::remove_dir(&d).unwrap();
    }
    #[test]
    fn purge_borra_full_con_su_conversacion_y_clear_tambien() {
        let d = std::env::temp_dir().join(format!("lc-purge-full-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let t = now();
        for (id, age) in [("old", RETENTION_SECS + 60), ("new", RETENTION_SECS - 60)] {
            let c = Conversation { id: id.into(), updated: t - age, ocr: None, messages: vec![] };
            fs::write(d.join(format!("{id}.json")), serde_json::to_vec(&c).unwrap()).unwrap();
            fs::write(d.join(format!("{id}.png")), b"x").unwrap();
            fs::write(d.join(format!("{id}-full.png")), b"x").unwrap();
        }
        purge_dir(&d, t, &std::collections::HashSet::new());
        let mut left: Vec<_> =
            fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["new-full.png", "new.json", "new.png"]);
        clear_dir(&d);
        assert_eq!(fs::read_dir(&d).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn purge_borra_temporales_huerfanos_por_antiguedad() {
        let d = std::env::temp_dir().join(format!("lc-purge-tmp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let tmp = d.join(".123-full.png-42-999-0.tmp");
        fs::write(&tmp, b"a medias").unwrap();
        let mtime = fs::metadata(&tmp).unwrap().modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs();
        // Recién creado: se conserva. Pasada la retención: se borra.
        purge_dir(&d, mtime, &std::collections::HashSet::new());
        assert!(tmp.exists(), "un temporal reciente no se toca");
        purge_dir(&d, mtime + RETENTION_SECS + 60, &std::collections::HashSet::new());
        assert!(!tmp.exists(), "un temporal de más de 7 días se borra");
        // `clear` también lo borra por su extensión.
        fs::write(d.join(".otro-1-2-3.tmp"), b"x").unwrap();
        clear_dir(&d);
        assert_eq!(fs::read_dir(&d).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn store_ocr_anade_el_texto_y_conserva_updated_y_mensajes() {
        let d = std::env::temp_dir().join(format!("lc-store-ocr-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let conv = Conversation {
            id: "c1".into(),
            updated: 1_700_000_000,
            ocr: None,
            messages: vec![Message { role: "user".into(), text: "¿Qué pone?".into(), auto: false, sources: vec![], direct: false }],
        };
        fs::write(d.join("c1.json"), serde_json::to_vec(&conv).unwrap()).unwrap();
        store_ocr_in(&d, "c1", "Texto de la captura").unwrap();
        let back: Conversation = serde_json::from_slice(&fs::read(d.join("c1.json")).unwrap()).unwrap();
        assert_eq!(back.ocr.as_deref(), Some("Texto de la captura"));
        assert_eq!(back.updated, 1_700_000_000, "añadir OCR no cambia `updated`");
        assert_eq!(back.messages.len(), 1);
        assert_eq!(back.messages[0].text, "¿Qué pone?");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn store_ocr_no_crea_si_no_existe_ni_pisa_un_ocr_existente() {
        let d = std::env::temp_dir().join(format!("lc-store-ocr-absent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        assert!(store_ocr_in(&d, "ausente", "texto").is_ok());
        assert!(!d.join("ausente.json").exists(), "no se resucita una conversación borrada");
        assert!(store_ocr_in(&d.join("sin-carpeta"), "ausente", "texto").is_ok(), "sin carpeta tampoco se crea");
        let conv = Conversation { id: "c2".into(), updated: 42, ocr: Some("ya estaba".into()), messages: vec![] };
        let before = serde_json::to_vec(&conv).unwrap();
        fs::write(d.join("c2.json"), &before).unwrap();
        store_ocr_in(&d, "c2", "otro texto").unwrap();
        assert_eq!(fs::read(d.join("c2.json")).unwrap(), before, "un OCR existente no se pisa");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn store_ocr_no_toca_un_json_corrupto_ni_texto_vacio() {
        let d = std::env::temp_dir().join(format!("lc-store-ocr-corrupt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("roto.json"), b"{no es json").unwrap();
        assert!(store_ocr_in(&d, "roto", "texto").is_err());
        assert_eq!(fs::read(d.join("roto.json")).unwrap(), b"{no es json", "el JSON corrupto no se sobrescribe");
        let conv = Conversation { id: "vacio".into(), updated: 7, ocr: None, messages: vec![] };
        let before = serde_json::to_vec(&conv).unwrap();
        fs::write(d.join("vacio.json"), &before).unwrap();
        store_ocr_in(&d, "vacio", "  \n ").unwrap();
        assert_eq!(fs::read(d.join("vacio.json")).unwrap(), before, "texto vacío tras `trim` no escribe");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn old_message_without_sources_loads_empty() {
        let old = r#"{"role":"assistant","text":"hola","auto":false}"#;
        let m: Message = serde_json::from_str(old).unwrap();
        assert_eq!(m.sources, Vec::<Source>::new());
        let round: Message = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(round.text, "hola");
    }

    #[test]
    fn purge_protege_conversaciones_abiertas() {
        let d = std::env::temp_dir().join(format!("lc-purge-protected-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let t = now();
        let c = Conversation { id: "open".into(), updated: t - RETENTION_SECS - 60, ocr: None, messages: vec![] };
        fs::write(d.join("open.json"), serde_json::to_vec(&c).unwrap()).unwrap();
        fs::write(d.join("open.png"), b"x").unwrap();
        let mut protected = std::collections::HashSet::new();
        protected.insert("open".to_string());
        purge_dir(&d, t, &protected);
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2);
        purge_dir(&d, t, &std::collections::HashSet::new());
        assert_eq!(fs::read_dir(&d).unwrap().count(), 0);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn purge_keeps_future_updated() {
        let d = std::env::temp_dir().join(format!("lc-purge-future-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let c = Conversation { id: "future".into(), updated: u64::MAX, ocr: None, messages: vec![] };
        fs::write(d.join("future.json"), serde_json::to_vec(&c).unwrap()).unwrap();
        fs::write(d.join("future.png"), b"x").unwrap();
        purge_dir(&d, now(), &std::collections::HashSet::new());
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2);
        fs::remove_dir_all(&d).unwrap();
    }
}
