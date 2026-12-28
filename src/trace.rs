//! Trazas del arnés (opción `harness_trace`, desactivada por defecto).
//!
//! Una línea JSON por turno en `harness-traces.jsonl`, dentro de la
//! carpeta de datos: modo, consultas con proveedor y número de
//! resultados, tiempos, citas válidas y eliminadas y motivo de parada.
//! Nunca claves, cabeceras ni imágenes. El fichero se borra solo si
//! lleva más de 7 días sin escribirse, y con «Borrar historial».
//! Mejor esfuerzo: un fallo al escribir no interrumpe la respuesta.

use crate::history::{now, RETENTION_SECS};
use serde::Serialize;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

/// Una búsqueda realizada durante el turno.
#[derive(Clone, Serialize)]
pub struct Attempt {
    pub query: String,
    /// Proveedor que ha respondido; `null` si todos han fallado.
    pub provider: Option<String>,
    /// Resultados devueltos por el proveedor que respondió (0 si falló).
    pub results: usize,
    pub elapsed_ms: u64,
}

/// Registro de un turno, en el orden en que se escribe en el fichero.
#[derive(Serialize)]
pub struct Record<'a> {
    pub ts: u64,
    pub mode: &'a str,
    pub queries: &'a [Attempt],
    pub elapsed_ms: u64,
    pub citations_valid: usize,
    pub citations_removed: usize,
    pub stop: &'a str,
}

fn trace_path() -> PathBuf {
    crate::config::data_dir().join("harness-traces.jsonl")
}

/// Escribe `record` como una línea JSON si `harness_trace` está activo.
/// Si el fichero anterior lleva más de 7 días sin tocarse, se descarta
/// antes de añadir la nueva línea.
pub fn write(cfg: &crate::config::Config, record: &Record<'_>) {
    if !cfg.harness_trace {
        return;
    }
    let path = trace_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if is_expired(&path, now()) {
        let _ = fs::remove_file(&path);
    }
    let Ok(line) = serde_json::to_string(record) else { return };
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
    }
}

/// Borra el fichero si su última modificación es anterior a 7 días.
/// Lo llama `history::purge`, junto con la retención de conversaciones.
pub fn purge() {
    let path = trace_path();
    if is_expired(&path, now()) {
        let _ = fs::remove_file(&path);
    }
}

/// Borra el fichero sin condición: «Borrar historial» en la bandeja.
pub fn clear() {
    let _ = fs::remove_file(trace_path());
}

fn is_expired(path: &Path, now_secs: u64) -> bool {
    let Ok(meta) = fs::metadata(path) else { return false };
    let Ok(modified) = meta.modified() else { return false };
    let secs = modified.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs();
    secs.saturating_add(RETENTION_SECS) < now_secs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lc-trace-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn expired_only_after_seven_days() {
        let p = dir("expired").join("harness-traces.jsonl");
        fs::write(&p, "{}\n").unwrap();
        assert!(!is_expired(&p, now()));
        assert!(is_expired(&p, now() + RETENTION_SECS + 60));
        assert!(!is_expired(&dir("missing").join("x.jsonl"), now()));
    }

    #[test]
    fn record_serializes_without_secrets() {
        let a = Attempt { query: "capital de Francia".into(), provider: Some("Firecrawl".into()), results: 3, elapsed_ms: 120 };
        let r = Record { ts: 1, mode: "Contrastado", queries: &[a], elapsed_ms: 900, citations_valid: 2, citations_removed: 1, stop: "done" };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains("\"mode\":\"Contrastado\""), "{s}");
        assert!(s.contains("\"provider\":\"Firecrawl\""), "{s}");
        assert!(s.contains("\"stop\":\"done\""), "{s}");
    }
}
