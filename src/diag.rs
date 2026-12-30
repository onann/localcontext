//! Registro de diagnóstico opcional (opción `diagnostics_log`, apagada por
//! defecto), aparte de las trazas del arnés (`harness_trace`).
//!
//! Una línea JSON por suceso en `diagnostico.log`, dentro de la carpeta
//! de datos: hora, versión, modelo, `use_vision`, visión comprobada y
//! declarada, si se envió la imagen y su tamaño en píxeles, si se amplió,
//! método de captura y motivo de recurrir al normal, número de caracteres
//! del OCR (solo el número), código HTTP, tiempos hasta el primer texto y
//! total, motivo de fin y categoría propia de error.
//! Nunca capturas, texto reconocido, preguntas, respuestas, consultas
//! web, títulos de ventanas, claves ni cabeceras. Del servidor solo
//! esquema, host y puerto. Las líneas con más de 7 días (por su `ts`) se
//! descartan solo al arrancar y al purgar (en [`purge`]), nunca al
//! escribir, y el fichero gira a `diagnostico.log.1` al superar 1 MB.
//! Mejor esfuerzo: un fallo al escribir no interrumpe la respuesta.

use crate::history::{now, RETENTION_SECS};
use serde::Serialize;
use std::{
    fs::{self, OpenOptions},
    io::Write as _,
    path::PathBuf,
    sync::Mutex,
};

pub const MAX_BYTES: u64 = 1_048_576;

/// Un suceso de diagnóstico, en el orden en que se escribe en el fichero.
#[derive(Serialize)]
pub struct Record<'a> {
    pub ts: u64,
    pub version: &'a str,
    pub kind: &'a str,
    pub model: &'a str,
    pub origin: &'a str,
    pub use_vision: bool,
    pub vision_checked: Option<bool>,
    pub vision_declared: Option<bool>,
    pub image_sent: bool,
    pub image_w: Option<u32>,
    pub image_h: Option<u32>,
    pub upscaled: bool,
    pub capture_method: &'a str,
    pub capture_fallback_reason: Option<&'a str>,
    pub ocr_chars: Option<usize>,
    pub http_status: Option<u16>,
    pub first_text_ms: Option<u64>,
    pub total_ms: u64,
    pub end: &'a str,
    pub error: Option<&'a str>,
}

static WRITE_LOCK: Mutex<()> = Mutex::new(());

pub fn path() -> PathBuf {
    crate::config::data_dir().join("diagnostico.log")
}

fn previous_path() -> PathBuf {
    crate::config::data_dir().join("diagnostico.log.1")
}

/// Escribe `record` como una línea JSON al final del fichero si
/// `diagnostics_log` está activo, con `OpenOptions::append`. Apagado:
/// ni crea el fichero ni hace nada. Si el fichero actual más la nueva
/// línea supera 1 MB, gira a `diagnostico.log.1` (sobrescribiendo la
/// copia anterior) antes de añadir la nueva. No relee ni reescribe el
/// fichero ni descarta líneas caducadas: la caducidad es solo de
/// [`purge`], al arrancar.
pub fn record(cfg: &crate::config::Config, r: &Record<'_>) {
    if !cfg.diagnostics_log {
        return;
    }
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(line) = serde_json::to_string(r) else { return };
    let path = path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let current_len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if current_len > 0 && current_len + line.len() as u64 + 1 > MAX_BYTES {
        let prev = previous_path();
        let _ = fs::remove_file(&prev);
        let _ = fs::rename(&path, &prev);
    }
    if let Ok(mut file) = OpenOptions::new().append(true).create(true).open(&path) {
        let _ = writeln!(file, "{line}");
    }
}

/// Descarta las líneas con más de 7 días según su `ts` en ambos ficheros;
/// si uno no queda nada, lo borra. Lo llama `history::purge` al arrancar.
pub fn purge() {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for path in [path(), previous_path()] {
        let Ok(content) = fs::read_to_string(&path) else { continue };
        let fresh = fresh_lines(&content, now());
        if fresh.is_empty() {
            let _ = fs::remove_file(&path);
        } else {
            let _ = fs::write(&path, fresh.iter().map(|l| format!("{l}\n")).collect::<String>());
        }
    }
}

/// Borra ambos ficheros sin condición: «Borrar historial» en la bandeja.
pub fn clear() {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = fs::remove_file(path());
    let _ = fs::remove_file(previous_path());
}

/// Solo esquema, host y puerto de una URL: sin usuario, contraseña, ruta
/// ni parámetros. `"unknown"` si no se puede reconocer.
pub fn origin_of(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return "unknown".into() };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = match authority.rsplit_once('@') {
        Some((_, host)) => host,
        None => authority,
    };
    if authority.is_empty() {
        return "unknown".into();
    }
    if let Some(rest) = authority.strip_prefix('[') {
        if let Some((host, after)) = rest.split_once(']') {
            return if let Some(port) = after.strip_prefix(':') {
                if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
                    format!("{scheme}://[{host}]:{port}")
                } else {
                    format!("{scheme}://[{host}]")
                }
            } else {
                format!("{scheme}://[{host}]")
            };
        }
        return "unknown".into();
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            format!("{scheme}://{host}:{port}")
        }
        _ => format!("{scheme}://{authority}"),
    }
}

/// Marca de tiempo de una línea JSON, si se puede leer.
fn line_ts(line: &str) -> Option<u64> {
    let rest = line.split_once("\"ts\":")?.1;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Líneas que no han caducado: las de menos de 7 días según su `ts`, y
/// las que no traen marca (no se puede saber su edad).
fn fresh_lines(content: &str, now_secs: u64) -> Vec<&str> {
    content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter(|l| line_ts(l).is_none_or(|ts| ts.saturating_add(RETENTION_SECS) >= now_secs))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record_with(ts: u64) -> Record<'static> {
        Record {
            ts,
            version: "0.1.0",
            kind: "answer",
            model: "m",
            origin: "http://127.0.0.1:9931",
            use_vision: true,
            vision_checked: Some(true),
            vision_declared: None,
            image_sent: true,
            image_w: Some(100),
            image_h: Some(50),
            upscaled: false,
            capture_method: "normal",
            capture_fallback_reason: Some("unknown"),
            ocr_chars: Some(42),
            http_status: Some(200),
            first_text_ms: Some(12),
            total_ms: 34,
            end: "done",
            error: None,
        }
    }

    #[test]
    fn origin_keeps_only_scheme_host_and_port() {
        assert_eq!(origin_of("http://user:pass@127.0.0.1:9931/v1/chat?x=1"), "http://127.0.0.1:9931");
        assert_eq!(origin_of("https://api.example.dev/v1"), "https://api.example.dev");
        assert_eq!(origin_of("http://[::1]:8080/v1"), "http://[::1]:8080");
        assert_eq!(origin_of("http://[::1]/v1"), "http://[::1]");
        assert_eq!(origin_of("sin-esquema"), "unknown");
    }

    #[test]
    fn disabled_writes_nothing() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("localcompanion-diag-off-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        std::env::set_var("LOCALCOMPANION_DATA", &dir);
        let cfg = crate::config::Config { diagnostics_log: false, ..Default::default() };
        record(&cfg, &record_with(1));
        assert!(!path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enabled_writes_one_json_line() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("localcompanion-diag-on-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        std::env::set_var("LOCALCOMPANION_DATA", &dir);
        let cfg = crate::config::Config { diagnostics_log: true, ..Default::default() };
        record(&cfg, &record_with(1_700_000_000));
        let content = fs::read_to_string(path()).unwrap();
        assert_eq!(content.lines().count(), 1, "{content}");
        let v: serde_json::Value = serde_json::from_str(content.trim()).unwrap();
        assert_eq!(v["kind"], "answer");
        assert_eq!(v["capture_method"], "normal");
        assert_eq!(v["ocr_chars"], 42);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_filters_by_ts_and_clear_removes_both() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("localcompanion-diag-purge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        std::env::set_var("LOCALCOMPANION_DATA", &dir);
        let t = now();
        let _ = fs::create_dir_all(&dir);
        fs::write(path(), format!("{{\"ts\":{}}}\n{{\"ts\":{}}}\n", t - RETENTION_SECS - 60, t)).unwrap();
        fs::write(previous_path(), format!("{{\"ts\":{}}}\n", t - RETENTION_SECS - 60)).unwrap();
        purge();
        let content = fs::read_to_string(path()).unwrap();
        assert_eq!(content.lines().count(), 1, "{content}");
        assert!(!previous_path().exists());
        clear();
        assert!(!path().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_preserves_existing_and_expired_lines() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("localcompanion-diag-append-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        std::env::set_var("LOCALCOMPANION_DATA", &dir);
        let cfg = crate::config::Config { diagnostics_log: true, ..Default::default() };
        let _ = fs::create_dir_all(&dir);
        // Línea caducada a mano: `record` debe añadir sin filtrarla.
        fs::write(path(), format!("{{\"ts\":{}}}\n", now() - RETENTION_SECS - 60)).unwrap();
        record(&cfg, &record_with(now()));
        let content = fs::read_to_string(path()).unwrap();
        assert_eq!(content.lines().count(), 2, "{content}");
        // La caducidad llega solo con `purge`.
        purge();
        assert_eq!(fs::read_to_string(path()).unwrap().lines().count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_rotates_over_one_megabyte() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("localcompanion-diag-rot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        std::env::set_var("LOCALCOMPANION_DATA", &dir);
        let cfg = crate::config::Config { diagnostics_log: true, ..Default::default() };
        let _ = fs::create_dir_all(&dir);
        // Una línea válida y reciente que ocupa casi el límite: la
        // siguiente escritura debe girar el fichero y dejar solo la nueva.
        let big = format!("{{\"ts\":{},\"pad\":\"{}\"}}\n", now(), "x".repeat((MAX_BYTES - 64) as usize));
        fs::write(path(), &big).unwrap();
        record(&cfg, &record_with(now()));
        assert!(previous_path().exists());
        assert_eq!(fs::read_to_string(path()).unwrap().lines().count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
