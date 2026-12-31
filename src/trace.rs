use crate::history::{fresh_lines, now};
use serde::Serialize;
use std::{
    fs,
    path::PathBuf,
};

#[derive(Clone, Serialize)]
pub struct Attempt {
    pub query: String,
    pub provider: Option<String>,
    pub results: usize,
    pub elapsed_ms: u64,
}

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
