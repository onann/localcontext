//! Trazas del arnés (opción `harness_trace`, desactivada por defecto).
//!
//! Una línea JSON por turno en `harness-traces.jsonl`, dentro de la
//! carpeta de datos: modo, consultas con proveedor y número de
//! resultados, tiempos, citas válidas y eliminadas y motivo de parada.
//! Nunca claves, cabeceras ni imágenes. Las líneas con más de 7 días
//! (por su `ts`, no por la fecha del fichero) se descartan al escribir
//! o al purgar, y con «Borrar historial» se borra todo.
//! Mejor esfuerzo: un fallo al escribir no interrumpe la respuesta.

use crate::history::{now, RETENTION_SECS};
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

/// Marca de tiempo de una línea JSON, si se puede leer.
fn line_ts(line: &str) -> Option<u64> {
    let rest = line.split_once("\"ts\":")?.1;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Líneas que no han caducado: las de menos de 7 días según su `ts`,
/// y las que no traen marca (no se puede saber su edad).
fn fresh_lines<'a>(content: &'a str, now_secs: u64) -> Vec<&'a str> {
    content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter(|l| line_ts(l).is_none_or(|ts| ts.saturating_add(RETENTION_SECS) >= now_secs))
        .collect()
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
    fn record_serializes_without_secrets() {
        let a = Attempt { query: "capital de Francia".into(), provider: Some("Firecrawl".into()), results: 3, elapsed_ms: 120 };
        let r = Record { ts: 1, mode: "Contrastado", queries: &[a], elapsed_ms: 900, citations_valid: 2, citations_removed: 1, stop: "done" };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains("\"mode\":\"Contrastado\""), "{s}");
        assert!(s.contains("\"provider\":\"Firecrawl\""), "{s}");
        assert!(s.contains("\"stop\":\"done\""), "{s}");
    }
}
