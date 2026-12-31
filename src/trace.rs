//! Trazas del arnés (opción `harness_trace`, desactivada por defecto).
//!
//! Una línea JSON por turno en `harness-traces.jsonl`, dentro de la
//! carpeta de datos: modo, consultas con proveedor y número de
//! resultados, tiempos, citas válidas y eliminadas y motivo de parada.
//! Nunca claves, cabeceras ni imágenes. Las líneas con más de 7 días
//! (por su `ts`, no por la fecha del fichero) se descartan al escribir
//! o al purgar, y con «Borrar historial» se borra todo.
//! Mejor esfuerzo: un fallo al escribir no interrumpe la respuesta.

use crate::history::{fresh_lines, now};
use serde::Serialize;
use std::{
    fs,
    path::PathBuf,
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
/// Primero descarta las líneas anteriores con más de 7 días según su
/// `ts`: con uso diario el fichero se toca a diario, así que mirar la
/// fecha del fichero nunca haría caducar nada.
pub fn write(cfg: &crate::config::Config, record: &Record<'_>) {
    if !cfg.harness_trace {
        return;
    }
    let path = trace_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(line) = serde_json::to_string(record) else { return };
    let content = fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = fresh_lines(&content, now()).into_iter().map(str::to_string).collect();
    lines.push(line);
    let _ = fs::write(&path, lines.iter().map(|l| format!("{l}\n")).collect::<String>());
}

/// Descarta las líneas con más de 7 días según su `ts`; si no queda
/// ninguna, borra el fichero. Lo llama `history::purge`, junto con la
/// retención de conversaciones.
pub fn purge() {
    let path = trace_path();
    let Ok(content) = fs::read_to_string(&path) else { return };
    let fresh = fresh_lines(&content, now());
    if fresh.is_empty() {
        let _ = fs::remove_file(&path);
    } else {
        let _ = fs::write(&path, fresh.iter().map(|l| format!("{l}\n")).collect::<String>());
    }
}

/// Borra el fichero sin condición: «Borrar historial» en la bandeja.
pub fn clear() {
    let _ = fs::remove_file(trace_path());
}

#[cfg(test)]
mod tests {
    use super::*;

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
