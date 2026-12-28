//! Búsqueda web con fallback entre Tavily, Firecrawl y Camofox.
//!
//! A internet solo sale el texto de la consulta (máximo 300 caracteres), nunca
//! la imagen ni el OCR. Cada clave se envía únicamente a su propio proveedor.

use crate::{config::Config, llm::request_ext};
use serde_json::{json, Value};

pub const MAX_RESULTS: usize = 5;
pub const MAX_SNIPPET: usize = 500;
/// El snapshot de Google trae cabecera y menús; un recorte de 500 casi no
/// dejaba resultados. Camofox usa un límite propio, mayor.
pub const MAX_CAMOFOX_SNIPPET: usize = 4000;
pub const MAX_QUERY: usize = 300;
const TIMEOUTS: (u32, u32, u32, u32) = (4000, 4000, 20_000, 20_000);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// Recorta por caracteres (no por bytes), para no partir un carácter multibyte.
pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut t: String = s.chars().take(max - 1).collect();
    t.push('…');
    t
}

fn limit_query(query: &str) -> String {
    truncate_chars(query.trim(), MAX_QUERY)
}

fn join(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim().trim_end_matches('/'), path.trim_start_matches('/'))
}

/// Recoge el cuerpo completo con el timeout de búsqueda.
fn collect(method: &str, url: &str, body: Option<&[u8]>, headers: &[(&str, &str)]) -> Result<(u16, Vec<u8>), String> {
    let mut data = Vec::new();
    let status = request_ext(url, method, body, headers, TIMEOUTS, &mut |_, d| {
        data.extend(d);
        data.len() < 8 << 20
    })?;
    Ok((status, data))
}

fn auth_headers(key: &str) -> Vec<(String, String)> {
    let mut h = vec![("Content-Type".to_string(), "application/json".to_string())];
    if !key.is_empty() {
        h.push(("Authorization".to_string(), format!("Bearer {key}")));
    }
    h
}

fn refs(h: &[(String, String)]) -> Vec<(&str, &str)> {
    h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

fn parse_json(status: u16, body: &[u8], provider: &str) -> Result<Value, String> {
    if !(200..300).contains(&status) {
        let text = String::from_utf8_lossy(body).trim().to_string();
        return Err(format!("{provider} ha respondido {status}{}", if text.is_empty() { String::new() } else { format!(": {text}") }));
    }
    serde_json::from_slice(body).map_err(|_| format!("{provider} ha devuelto una respuesta no reconocida"))
}

fn clean(s: &str) -> String {
    s.trim().to_string()
}

fn result_from(title: &Value, url: &Value, text: &Value) -> Option<SearchResult> {
    let url = clean(url.as_str()?);
    if url.is_empty() {
        return None;
    }
    let text = clean(text.as_str().unwrap_or_default());
    Some(SearchResult { title: clean(title.as_str().unwrap_or_default()), url, snippet: truncate_chars(&text, MAX_SNIPPET) })
}

fn finish(results: Vec<SearchResult>, provider: &str) -> Result<Vec<SearchResult>, String> {
    let results: Vec<_> = results.into_iter().filter(|r| !r.snippet.is_empty() || !r.title.is_empty()).collect();
    if results.is_empty() {
        return Err(format!("{provider} no ha devuelto resultados"));
    }
    Ok(results.into_iter().take(MAX_RESULTS).collect())
}

pub fn tavily_search(base: &str, key: &str, query: &str) -> Result<Vec<SearchResult>, String> {
    let query = limit_query(query);
    if query.is_empty() {
        return Err("Consulta de búsqueda vacía".into());
    }
    let body = serde_json::to_vec(&json!({
        "query": query,
        "max_results": MAX_RESULTS,
        "search_depth": "basic",
    }))
    .map_err(|e| e.to_string())?;
    let headers = auth_headers(key);
    let (status, data) = collect("POST", &join(base, "search"), Some(&body), &refs(&headers))?;
    let v = parse_json(status, &data, "Tavily")?;
    let results = v["results"]
        .as_array()
        .map(|a| a.iter().filter_map(|r| result_from(&r["title"], &r["url"], &r["content"])).collect())
        .unwrap_or_default();
    finish(results, "Tavily")
}

pub fn firecrawl_search(base: &str, key: &str, query: &str) -> Result<Vec<SearchResult>, String> {
    let query = limit_query(query);
    if query.is_empty() {
        return Err("Consulta de búsqueda vacía".into());
    }
    let body = serde_json::to_vec(&json!({"query": query, "limit": MAX_RESULTS})).map_err(|e| e.to_string())?;
    let headers = auth_headers(key);
    let (status, data) = collect("POST", &join(base, "v2/search"), Some(&body), &refs(&headers))?;
    let v = parse_json(status, &data, "Firecrawl")?;
    if v.get("success").and_then(Value::as_bool) == Some(false) {
        return Err("Firecrawl ha respondido con un error".into());
    }
    let results = v["data"]["web"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    // Sin scrapeOptions viene `description`; si no, `markdown`.
                    let text = if r["description"].as_str().is_some_and(|s| !s.trim().is_empty()) {
                        &r["description"]
                    } else {
                        &r["markdown"]
                    };
                    result_from(&r["title"], &r["url"], text)
                })
                .collect()
        })
        .unwrap_or_default();
    finish(results, "Firecrawl")
}

fn camofox_headers(key: &str) -> Vec<(String, String)> {
    let mut h = Vec::new();
    if !key.is_empty() {
        h.push(("Authorization".to_string(), format!("Bearer {key}")));
    }
    h.push(("Content-Type".to_string(), "application/json".to_string()));
    h
}

fn camofox_call(base: &str, key: &str, method: &str, path: &str, body: Option<&[u8]>) -> Result<(u16, Vec<u8>), String> {
    let headers = camofox_headers(key);
    collect(method, &join(base, path), body, &refs(&headers))
}

fn close_tab(base: &str, key: &str, tab_id: &str, user_id: &str) {
    let _ = camofox_call(base, key, "DELETE", &format!("tabs/{tab_id}?userId={user_id}"), None);
}

fn is_blocked_snapshot(snapshot: &str) -> bool {
    let lower = snapshot.to_lowercase();
    ["unusual traffic", "tráfico inusual", "trafico inusual", "captcha", "before you continue", "antes de ir a google"]
        .iter()
        .any(|marker| lower.contains(marker))
}

pub fn camofox_search(base: &str, key: &str, query: &str) -> Result<Vec<SearchResult>, String> {
    let query = limit_query(query);
    if query.is_empty() || base.trim().is_empty() {
        return Err("Consulta de búsqueda vacía o Camofox sin configurar".into());
    }
    let user_id = "localcompanion";
    let create = json!({"userId": user_id, "sessionKey": "localcompanion"});
    let body = serde_json::to_vec(&create).map_err(|e| e.to_string())?;
    let (status, data) = camofox_call(base, key, "POST", "tabs", Some(&body))?;
    let v = parse_json(status, &data, "Camofox")?;
    let tab_id = v["tabId"].as_str().unwrap_or_default().to_string();
    if tab_id.is_empty() {
        return Err("Camofox no ha devuelto la pestaña".into());
    }
    let result = (|| -> Result<Vec<SearchResult>, String> {
        let nav = json!({"userId": user_id, "macro": "@google_search", "query": query});
        let body = serde_json::to_vec(&nav).map_err(|e| e.to_string())?;
        let (status, data) = camofox_call(base, key, "POST", &format!("tabs/{tab_id}/navigate"), Some(&body))?;
        let v = parse_json(status, &data, "Camofox")?;
        if v.get("ok").and_then(Value::as_bool) == Some(false) {
            return Err("Camofox no ha podido navegar a la búsqueda".into());
        }
        let (status, data) = camofox_call(base, key, "GET", &format!("tabs/{tab_id}/snapshot?userId={user_id}"), None)?;
        let v = parse_json(status, &data, "Camofox")?;
        let snapshot = v["snapshot"].as_str().unwrap_or_default().trim();
        if snapshot.is_empty() {
            return Err("Camofox no ha devuelto el contenido de la búsqueda".into());
        }
        if is_blocked_snapshot(snapshot) {
            return Err("Camofox ha devuelto una página de bloqueo o de consentimiento".into());
        }
        let url = v["url"].as_str().unwrap_or_default().trim();
        Ok(vec![SearchResult {
            title: "Google".into(),
            url: if url.is_empty() { join(base, "tabs") } else { url.to_string() },
            snippet: truncate_chars(snapshot, MAX_CAMOFOX_SNIPPET),
        }])
    })();
    close_tab(base, key, &tab_id, user_id);
    result
}

type Providers = Vec<(&'static str, Box<dyn Fn(&str) -> Result<Vec<SearchResult>, String>>)>;

/// Prueba los proveedores en orden; salta los no configurados y pasa al
/// siguiente ante error de red, estado no 2xx o cero resultados.
pub(crate) fn run_providers(query: &str, providers: Providers) -> Result<Vec<SearchResult>, String> {
    let mut last = String::from("No hay ningún proveedor de búsqueda configurado");
    for (name, run) in &providers {
        match run(query) {
            Ok(r) if !r.is_empty() => return Ok(r),
            Ok(_) => last = format!("{name} no ha devuelto resultados"),
            Err(e) => last = format!("{name}: {e}"),
        }
    }
    Err(last)
}

pub fn search(cfg: &Config, query: &str) -> Result<Vec<SearchResult>, String> {
    let mut providers: Providers = Vec::new();
    if cfg.tavily_configured() {
        let (base, key) = ("https://api.tavily.com".to_string(), cfg.tavily_key());
        providers.push(("Tavily", Box::new(move |q: &str| tavily_search(&base, &key, q))));
    }
    if cfg.firecrawl_configured() {
        let (base, key) = (cfg.firecrawl_url.clone(), cfg.firecrawl_key());
        providers.push(("Firecrawl", Box::new(move |q: &str| firecrawl_search(&base, &key, q))));
    }
    if cfg.camofox_configured() {
        let (base, key) = (cfg.camofox_url.clone(), cfg.camofox_key());
        providers.push(("Camofox", Box::new(move |q: &str| camofox_search(&base, &key, q))));
    }
    run_providers(query, providers)
}

pub fn format_results(results: &[SearchResult]) -> String {
    let mut out = String::new();
    for (i, r) in results.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("{}. {} — {}\n{}", i + 1, r.title, r.url, r.snippet));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::VecDeque,
        io::{Read, Write},
        net::TcpListener,
        sync::{Arc, Mutex},
        thread,
    };

    struct Fake {
        base: String,
        requests: Arc<Mutex<Vec<String>>>,
    }

    fn fake_server(responses: Vec<(u16, String)>) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        thread::spawn(move || {
            let mut queue: VecDeque<_> = responses.into_iter().collect();
            while let Some((status, body)) = queue.pop_front() {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut raw = Vec::new();
                let mut byte = [0u8; 1];
                let mut content_len = 0usize;
                loop {
                    if stream.read(&mut byte).unwrap_or(0) == 0 {
                        break;
                    }
                    raw.push(byte[0]);
                    if raw.ends_with(b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw);
                        for line in head.lines() {
                            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        break;
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                if content_len > 0 {
                    let _ = stream.read_exact(&mut body_bytes);
                }
                raw.extend(body_bytes);
                seen.lock().unwrap().push(String::from_utf8_lossy(&raw).into_owned());
                let response = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Fake { base, requests }
    }

    #[test]
    fn truncate_is_safe_with_multibyte() {
        assert_eq!(truncate_chars("añoññññ", 4), "año…");
        assert_eq!(truncate_chars("hola", 4), "hola");
        assert_eq!(truncate_chars("ñññ", 2), "ñ…");
    }

    #[test]
    fn tavily_parses_results_and_limits_to_five() {
        let mut results = String::from("{\"results\":[");
        for i in 0..7 {
            if i > 0 {
                results.push(',');
            }
            results.push_str(&format!(r#"{{"title":"T{i}","url":"https://e/{i}","content":"c{i}"}}"#));
        }
        results.push_str("]}");
        let fake = fake_server(vec![(200, results)]);
        let out = tavily_search(&fake.base, "tv-key", "consulta").unwrap();
        assert_eq!(out.len(), 5);
        assert_eq!(out[0], SearchResult { title: "T0".into(), url: "https://e/0".into(), snippet: "c0".into() });
        let req = fake.requests.lock().unwrap()[0].clone();
        assert!(req.contains("Authorization: Bearer tv-key"));
        assert!(req.contains(r#""query":"consulta""#));
        assert!(req.contains(r#""max_results":5"#));
    }

    #[test]
    fn firecrawl_parses_web_results() {
        let fake = fake_server(vec![(200, r#"{"success":true,"data":{"web":[{"title":"A","url":"https://a","description":"desc A"},{"title":"B","url":"https://b","description":"desc B"}]}}"#.into())]);
        let out = firecrawl_search(&fake.base, "fc-key", "pregunta").unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].snippet, "desc B");
        let req = fake.requests.lock().unwrap()[0].clone();
        assert!(req.starts_with("POST /v2/search"));
        assert!(req.contains("Authorization: Bearer fc-key"));
    }

    #[test]
    fn camofox_creates_navigates_reads_and_closes() {
        let fake = fake_server(vec![
            (200, r#"{"tabId":"tab1","url":"about:blank"}"#.into()),
            (200, r#"{"ok":true,"tabId":"tab1","url":"https://www.google.com/search?q=x"}"#.into()),
            (200, r#"{"url":"https://www.google.com/search?q=x","snapshot":"Resultado 1\nResultado 2","refsCount":2}"#.into()),
            (200, r#"{"ok":true}"#.into()),
        ]);
        let out = camofox_search(&fake.base, "", "hola mundo").unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].url, "https://www.google.com/search?q=x");
        assert_eq!(out[0].snippet, "Resultado 1\nResultado 2");
        let reqs = fake.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 4);
        assert!(reqs[0].starts_with("POST /tabs "));
        assert!(reqs[1].starts_with("POST /tabs/tab1/navigate"));
        assert!(reqs[1].contains(r#""macro":"@google_search""#));
        assert!(reqs[2].starts_with("GET /tabs/tab1/snapshot?userId=localcompanion"));
        assert!(reqs[3].starts_with("DELETE /tabs/tab1?userId=localcompanion"));
    }

    #[test]
    fn camofox_uses_its_own_longer_limit() {
        let snapshot = "a".repeat(MAX_CAMOFOX_SNIPPET + 100);
        let fake = fake_server(vec![
            (200, r#"{"tabId":"tab1"}"#.into()),
            (200, r#"{"ok":true,"tabId":"tab1"}"#.into()),
            (200, format!(r#"{{"url":"https://example.test","snapshot":"{snapshot}"}}"#)),
            (200, r#"{"ok":true}"#.into()),
        ]);
        let out = camofox_search(&fake.base, "", "hola").unwrap();
        assert_eq!(out[0].snippet.chars().count(), MAX_CAMOFOX_SNIPPET);
        assert!(out[0].snippet.ends_with('…'));
    }

    #[test]
    fn camofox_blocked_snapshot_is_a_provider_failure() {
        for snapshot in ["unusual traffic detected", "Tráfico inusual", "Please verify you are human. CAPTCHA", "Before you continue to Google", "Antes de ir a Google"] {
            let fake = fake_server(vec![
                (200, r#"{"tabId":"tab1"}"#.into()),
                (200, r#"{"ok":true,"tabId":"tab1"}"#.into()),
                (200, format!(r#"{{"url":"https://example.test","snapshot":"{snapshot}"}}"#)),
                (200, r#"{"ok":true}"#.into()),
            ]);
            assert!(camofox_search(&fake.base, "", "hola").is_err(), "{snapshot}");
            assert_eq!(fake.requests.lock().unwrap().len(), 4, "debe cerrar la pestaña");
        }
    }

    #[test]
    fn fallback_moves_to_next_provider_on_error() {
        let bad = fake_server(vec![(500, r#"{"error":"boom"}"#.into())]);
        let good = fake_server(vec![(200, r#"{"success":true,"data":{"web":[{"title":"OK","url":"https://ok","description":"sí"}]}}"#.into())]);
        let bad_base = bad.base.clone();
        let good_base = good.base.clone();
        let out = run_providers(
            "q",
            vec![
                ("Tavily", Box::new(move |q: &str| tavily_search(&bad_base, "k", q))),
                ("Firecrawl", Box::new(move |q: &str| firecrawl_search(&good_base, "k", q))),
            ],
        )
        .unwrap();
        assert_eq!(out[0].title, "OK");
    }

    #[test]
    fn fallback_errors_when_all_fail() {
        let out = run_providers("q", vec![("Tavily", Box::new(|_| Err("sin red".into())))]);
        assert!(out.unwrap_err().contains("Tavily"));
        assert!(run_providers("q", vec![]).unwrap_err().contains("ningún proveedor"));
    }
}
