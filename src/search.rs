//! Búsqueda web con fallback entre los proveedores activados y
//! configurados, en el orden elegido en `Config::search_providers`.
//!
//! A internet solo sale el texto de la consulta (máximo 300 caracteres), nunca
//! la imagen ni el OCR. Cada clave se envía únicamente a su propio proveedor.

use crate::{config::Config, links::is_safe_http_url, llm::{request_ext, Stop}};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

pub const MAX_RESULTS: usize = 5;
pub const MAX_SNIPPET: usize = 500;
pub const MAX_QUERY: usize = 300;
const TIMEOUTS: (u32, u32, u32, u32) = (4000, 4000, 20_000, 20_000);
/// Plazo global de una búsqueda en Camofox: las cuatro llamadas
/// (`tabs`, `navigate`, `links` y `snapshot`) comparten estos 45 s, no
/// 60 s cada una.
const CAMOFOX_DEADLINE_SECS: u64 = 45;
/// Cerrar la pestaña no debe retrasar apreciablemente: si no responde,
/// se abandona sin esperar.
const CAMOFOX_CLOSE_TIMEOUTS: (u32, u32, u32, u32) = (2000, 2000, 2000, 5000);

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

/// Recoge el cuerpo completo con los timeouts indicados.
fn collect_with_timeouts(
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    headers: &[(&str, &str)],
    timeouts: (u32, u32, u32, u32),
    stop: &Stop,
) -> Result<(u16, Vec<u8>), String> {
    let mut data = Vec::new();
    let status = request_ext(url, method, body, headers, timeouts, stop, &mut |_, d| {
        data.extend(d);
        data.len() < 8 << 20
    })?;
    Ok((status, data))
}

/// Recoge el cuerpo completo con el timeout de búsqueda.
fn collect(method: &str, url: &str, body: Option<&[u8]>, headers: &[(&str, &str)], stop: &Stop) -> Result<(u16, Vec<u8>), String> {
    collect_with_timeouts(method, url, body, headers, TIMEOUTS, stop)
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
        let mut e = crate::i18n::t_current(crate::i18n::Key::ProviderStatus).replacen("{}", provider, 1).replacen("{}", &status.to_string(), 1); if !text.is_empty() { e.push_str(&format!(": {text}")); } return Err(e);
    }
    serde_json::from_slice(body).map_err(|_| crate::i18n::t_current(crate::i18n::Key::ProviderUnrecognized).replace("{}", provider))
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
        return Err(crate::i18n::t_current(crate::i18n::Key::ProviderNoResults).replace("{}", provider));
    }
    Ok(results.into_iter().take(MAX_RESULTS).collect())
}

/// Envoltorio sin parada para llamantes externos; el flujo principal usa
/// la variante `*_stop` con el `Stop` de la petición.
#[allow(dead_code)]
pub fn tavily_search(base: &str, key: &str, query: &str) -> Result<Vec<SearchResult>, String> {
    let stop = Stop::new();
    tavily_search_stop(base, key, query, &stop)
}

fn tavily_search_stop(base: &str, key: &str, query: &str, stop: &Stop) -> Result<Vec<SearchResult>, String> {
    let query = limit_query(query);
    if query.is_empty() {
        return Err(crate::i18n::t_current(crate::i18n::Key::SearchEmptyQuery).into());
    }
    let body = serde_json::to_vec(&json!({
        "query": query,
        "max_results": MAX_RESULTS,
        "search_depth": "basic",
    }))
    .map_err(|e| e.to_string())?;
    let headers = auth_headers(key);
    let (status, data) = collect("POST", &join(base, "search"), Some(&body), &refs(&headers), stop)?;
    let v = parse_json(status, &data, "Tavily")?;
    let results = v["results"]
        .as_array()
        .map(|a| a.iter().filter_map(|r| result_from(&r["title"], &r["url"], &r["content"])).collect())
        .unwrap_or_default();
    finish(results, "Tavily")
}

/// Envoltorio sin parada para llamantes externos; el flujo principal usa
/// la variante `*_stop` con el `Stop` de la petición.
#[allow(dead_code)]
pub fn firecrawl_search(base: &str, key: &str, query: &str) -> Result<Vec<SearchResult>, String> {
    let stop = Stop::new();
    firecrawl_search_stop(base, key, query, &stop)
}

fn firecrawl_search_stop(base: &str, key: &str, query: &str, stop: &Stop) -> Result<Vec<SearchResult>, String> {
    let query = limit_query(query);
    if query.is_empty() {
        return Err(crate::i18n::t_current(crate::i18n::Key::SearchEmptyQuery).into());
    }
    let body = serde_json::to_vec(&json!({"query": query, "limit": MAX_RESULTS})).map_err(|e| e.to_string())?;
    let headers = auth_headers(key);
    let (status, data) = collect("POST", &join(base, "v2/search"), Some(&body), &refs(&headers), stop)?;
    let v = parse_json(status, &data, "Firecrawl")?;
    if v.get("success").and_then(Value::as_bool) == Some(false) {
        return Err(crate::i18n::t_current(crate::i18n::Key::FirecrawlError).into());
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

fn camofox_call(
    base: &str,
    key: &str,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    timeouts: (u32, u32, u32, u32),
    stop: &Stop,
) -> Result<(u16, Vec<u8>), String> {
    let headers = camofox_headers(key);
    collect_with_timeouts(method, &join(base, path), body, &refs(&headers), timeouts, stop)
}

/// Timeouts de una llamada Camofox repartiendo el tiempo restante del
/// plazo global: cada fase se limita a lo que queda, con el tope
/// histórico de 60 s en recepción.
fn camofox_timeouts(remaining: Duration) -> (u32, u32, u32, u32) {
    let ms = remaining.as_millis().min(60_000) as u32;
    (ms.min(2000), ms.min(2000), ms.min(10_000), ms)
}

/// Como `camofox_call`, pero un 401/403 se explica como falta de clave
/// de acceso (`CAMOFOX_ACCESS_KEY`): el servidor la exige en `Bearer`.
/// Si el plazo global se ha agotado, no se intenta la llamada.
fn camofox_json(
    base: &str,
    key: &str,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    deadline: Instant,
    stop: &Stop,
) -> Result<Value, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(crate::i18n::t_current(crate::i18n::Key::CamofoxDeadline).replace("{}", &CAMOFOX_DEADLINE_SECS.to_string()));
    }
    if stop.requested() {
        return Err("cancelled".into());
    }
    let (status, data) = camofox_call(base, key, method, path, body, camofox_timeouts(remaining), stop)?;
    if matches!(status, 401 | 403) {
        return Err(crate::i18n::t_current(crate::i18n::Key::CamofoxNeedsKey).into());
    }
    parse_json(status, &data, "Camofox")
}

fn close_tab(base: &str, key: &str, tab_id: &str, user_id: &str) {
    // `userId` en query y en cuerpo: un fork exige uno y otro el otro.
    // El cierre va en un hilo aparte: no debe retrasar la respuesta
    // hasta varios segundos si el servidor se queda colgado.
    let (base, key, tab_id, user_id) = (base.to_owned(), key.to_owned(), tab_id.to_owned(), user_id.to_owned());
    std::thread::spawn(move || {
        // Cierre best-effort sin parada: no debe esperar a «Parar».
        let stop = Stop::new();
        let body = serde_json::to_vec(&json!({"userId": user_id})).unwrap_or_default();
        let _ = camofox_call(
            &base,
            &key,
            "DELETE",
            &format!("tabs/{tab_id}?userId={user_id}"),
            Some(&body),
            CAMOFOX_CLOSE_TIMEOUTS,
            &stop,
        );
    });
}

fn is_blocked_snapshot(snapshot: &str) -> bool {
    let lower = snapshot.to_lowercase();
    ["unusual traffic", "tráfico inusual", "trafico inusual", "captcha", "before you continue", "antes de ir a google"]
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Normaliza la dirección de Camofox: admite `localhost:9377`,
/// `192.168.1.20:9377` sin esquema (se asume `http://`), barra final y
/// espacios. No impone localhost: un despliegue propio con `https`
/// también vale. `None` si no es una URL http/https con host.
pub fn normalize_camofox_base(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.chars().any(|c| c.is_control() || c == ' ') || (t.contains("://") && !t.starts_with("http://") && !t.starts_with("https://")) {
        return None;
    }
    let with_scheme = if t.starts_with("http://") || t.starts_with("https://") {
        t.to_string()
    } else if let Some(rest) = t.strip_prefix("//") {
        format!("http://{rest}")
    } else {
        format!("http://{t}")
    };
    is_safe_http_url(&with_scheme).then(|| with_scheme.trim_end_matches('/').to_string())
}

/// Decodifica una vez las secuencias `%XX` válidas; el resto se deja
/// intacto. Los `%` ya codificados en el destino no se vuelven a tocar.
fn percent_decode_once(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// (host, ruta, query) de una URL http/https, o `None` si no lo es.
fn url_parts(url: &str) -> Option<(&str, &str, Option<&str>)> {
    let rest = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://"))?;
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..host_end];
    if host.is_empty() {
        return None;
    }
    let after_host = &rest[host_end..];
    let path_end = after_host.find(['?', '#']).unwrap_or(after_host.len());
    let path = &after_host[..path_end];
    let query = after_host
        .get(path_end..)
        .and_then(|tail| tail.strip_prefix('?'))
        .map(|q| q.split('#').next().unwrap_or(""));
    Some((host, path, query))
}

fn is_google_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    let labels: Vec<&str> = lower.split('.').collect();
    labels.len() >= 2 && (labels[0] == "google" || (labels.len() >= 3 && labels[1] == "google"))
}

/// Desenvuelve un redirector de Google (`/url?q=…` o `/url?url=…`)
/// descodificando el destino una sola vez. Si no es un redirector o el
/// destino no es seguro, se devuelve la URL tal cual.
fn unwrap_redirector(raw: &str) -> String {
    let Some((host, path, query)) = url_parts(raw) else { return raw.to_string() };
    if !is_google_host(host) || !(path == "/url" || path == "/goto") {
        return raw.to_string();
    }
    let Some(query) = query else { return raw.to_string() };
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        if k == "q" || k == "url" {
            let decoded = percent_decode_once(v);
            if is_safe_http_url(&decoded) {
                return decoded;
            }
        }
    }
    raw.to_string()
}

/// Resultados de `GET /tabs/:id/links` (`{links: [{url, text}]}`): se
/// desenvuelven redirectores, se descartan enlaces propios de Google,
/// duplicados y no http/https, y se empareja el fragmento del snapshot
/// solo cuando la URL coincide exactamente.
fn results_from_links(v: &Value, snippets: &HashMap<String, String>) -> Vec<SearchResult> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    let Some(links) = v["links"].as_array() else { return out };
    for item in links {
        let Some(raw) = item["url"].as_str().map(str::trim).filter(|u| !u.is_empty()) else { continue };
        let url = unwrap_redirector(raw);
        if !is_safe_http_url(&url) {
            continue;
        }
        let Some((host, _, _)) = url_parts(&url) else { continue };
        if is_google_host(host) || !seen.insert(url.clone()) {
            continue;
        }
        // El texto del enlace suele traer varias líneas: el título es la
        // primera no vacía, recortada a 120 caracteres.
        let title = item["text"]
            .as_str()
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| truncate_chars(line, 120))
            .unwrap_or_else(|| host.to_string());
        let snippet = snippets
            .get(&url)
            .or_else(|| snippets.get(raw))
            .cloned()
            .unwrap_or_default();
        out.push(SearchResult { title, url, snippet: truncate_chars(&snippet, MAX_SNIPPET) });
        if out.len() >= MAX_RESULTS {
            break;
        }
    }
    out
}

/// Fragmentos del fast-path Google SERP del snapshot: un `- link` seguido
/// de `  - /url: <href>` y `  - text: <fragmento>`. El fragmento se
/// guarda bajo la URL exacta; sin `/url` previo no se empareja con nada.
fn parse_snapshot_snippets(snapshot: &str) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    let mut current: Option<String> = None;
    for line in snapshot.lines() {
        if let Some(rest) = line.strip_prefix("  - /url:") {
            current = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("  - text:") {
            if let Some(url) = &current {
                // Bajo la URL tal cual y descodificada una vez: los
                // enlaces del snapshot y los de `links` no siempre
                // traen la misma codificación.
                out.entry(url.clone()).or_insert_with(|| rest.trim().to_string());
                let decoded = percent_decode_once(url);
                if decoded != *url {
                    out.entry(decoded).or_insert_with(|| rest.trim().to_string());
                }
            }
        } else if line.starts_with("- link ") {
            current = None;
        }
    }
    out
}

/// Envoltorio sin parada para llamantes externos; el flujo principal usa
/// la variante `*_stop` con el `Stop` de la petición.
#[allow(dead_code)]
pub fn camofox_search(base: &str, key: &str, query: &str) -> Result<Vec<SearchResult>, String> {
    let stop = Stop::new();
    camofox_search_with_deadline(base, key, query, Duration::from_secs(CAMOFOX_DEADLINE_SECS), &stop)
}

fn camofox_search_with_deadline(
    base: &str,
    key: &str,
    query: &str,
    budget: Duration,
    stop: &Stop,
) -> Result<Vec<SearchResult>, String> {
    let query = limit_query(query);
    let Some(base) = normalize_camofox_base(base) else {
        return Err(crate::i18n::t_current(crate::i18n::Key::CamofoxUnconfigured).into());
    };
    if query.is_empty() {
        return Err(crate::i18n::t_current(crate::i18n::Key::CamofoxUnconfigured).into());
    }
    let deadline = Instant::now() + budget;
    let user_id = "localcompanion";
    let body = serde_json::to_vec(&json!({"userId": user_id, "sessionKey": "localcompanion"})).map_err(|e| e.to_string())?;
    let v = camofox_json(&base, key, "POST", "tabs", Some(&body), deadline, stop)?;
    let tab_id = v["tabId"].as_str().unwrap_or_default().to_string();
    if tab_id.is_empty() {
        return Err(crate::i18n::t_current(crate::i18n::Key::CamofoxNoTab).into());
    }
    let result = (|| -> Result<Vec<SearchResult>, String> {
        let nav = json!({"userId": user_id, "macro": "@google_search", "query": query});
        let body = serde_json::to_vec(&nav).map_err(|e| e.to_string())?;
        let v = camofox_json(&base, key, "POST", &format!("tabs/{tab_id}/navigate"), Some(&body), deadline, stop)?;
        if v.get("ok").and_then(Value::as_bool) == Some(false) {
            return Err(crate::i18n::t_current(crate::i18n::Key::CamofoxNavFailed).into());
        }
        let v = camofox_json(&base, key, "GET", &format!("tabs/{tab_id}/links?userId={user_id}&limit=50"), None, deadline, stop)?;
        // El snapshot solo aporta fragmentos emparejados por URL; si
        // falla, los enlaces bastan. Pero una página de bloqueo o de
        // consentimiento sí es un fallo del proveedor.
        let mut snippets = HashMap::new();
        if let Ok(v) = camofox_json(&base, key, "GET", &format!("tabs/{tab_id}/snapshot?userId={user_id}"), None, deadline, stop) {
            if let Some(snapshot) = v["snapshot"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if is_blocked_snapshot(snapshot) {
                    return Err(crate::i18n::t_current(crate::i18n::Key::CamofoxBlockedPage).into());
                }
                snippets = parse_snapshot_snippets(snapshot);
            }
        }
        let results = results_from_links(&v, &snippets);
        if results.is_empty() {
            return Err(crate::i18n::t_current(crate::i18n::Key::CamofoxNoResults).into());
        }
        Ok(results)
    })();
    close_tab(&base, key, &tab_id, user_id);
    result
}

type Providers<'a> = Vec<(&'static str, Box<dyn Fn(&str) -> Result<Vec<SearchResult>, String> + 'a>)>;

/// Prueba los proveedores en orden; salta los no configurados y pasa al
/// siguiente ante error de red, estado no 2xx o cero resultados.
pub(crate) fn run_providers<'a>(
    query: &str,
    providers: Providers<'a>,
) -> Result<(Vec<SearchResult>, &'static str), String> {
    let mut last = crate::i18n::t_current(crate::i18n::Key::NoSearchProvider).to_string();
    for (name, run) in &providers {
        match run(query) {
            Ok(r) if !r.is_empty() => return Ok((r, name)),
            Ok(_) => last = format!("{name} no ha devuelto resultados"),
            Err(e) => last = format!("{name}: {e}"),
        }
    }
    Err(last)
}

/// Recorre solo los proveedores activados Y configurados, en el orden
/// elegido en `search_providers`, pasando al siguiente ante un fallo.
/// Igual que `search`, pero también dice qué proveedor ha respondido
/// (para las trazas del arnés; sin claves ni cabeceras).
pub fn search_traced(cfg: &Config, query: &str, stop: &Stop) -> Result<(Vec<SearchResult>, &'static str), String> {
    if stop.requested() {
        return Err("cancelled".into());
    }
    let mut providers: Providers = Vec::new();
    for p in cfg.usable_search_providers() {
        match p.id.as_str() {
            "tavily" => {
                let (base, key) = ("https://api.tavily.com".to_string(), cfg.tavily_key());
                providers.push(("Tavily", Box::new(move |q: &str| tavily_search_stop(&base, &key, q, stop))));
            }
            "firecrawl" => {
                let (base, key) = (cfg.firecrawl_url.clone(), cfg.firecrawl_key());
                providers.push(("Firecrawl", Box::new(move |q: &str| firecrawl_search_stop(&base, &key, q, stop))));
            }
            "camofox" => {
                let (base, key) = (cfg.camofox_url.clone(), cfg.camofox_key());
                providers.push(("Camofox", Box::new(move |q: &str| camofox_search_with_deadline(&base, &key, q, Duration::from_secs(CAMOFOX_DEADLINE_SECS), stop))));
            }
            _ => {}
        }
    }
    run_providers(query, providers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SearchProvider;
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

    /// El cierre va en un hilo aparte: espera a que el servidor lo vea.
    fn wait_for_requests(fake: &Fake, n: usize) -> bool {
        for _ in 0..200 {
            if fake.requests.lock().unwrap().len() >= n {
                return true;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    fn camofox_fake(links: &str, snapshot: &str) -> Fake {
        fake_server(vec![
            (200, r#"{"tabId":"tab1","url":"about:blank"}"#.into()),
            (200, r#"{"ok":true,"tabId":"tab1","url":"https://www.google.com/search?q=x"}"#.into()),
            (200, links.into()),
            (200, snapshot.into()),
            (200, r#"{"ok":true}"#.into()),
        ])
    }

    #[test]
    fn camofox_creates_navigates_reads_links_and_closes() {
        let fake = camofox_fake(
            r#"{"links":[{"url":"https://ejemplo.es/uno","text":"Uno"},{"url":"https://ejemplo.es/dos","text":"Dos"}],"pagination":{"total":2,"offset":0,"limit":50,"hasMore":false}}"#,
            r#"{"url":"https://www.google.com/search?q=x","snapshot":"- link \"Uno\" [e1]:\n  - /url: https://ejemplo.es/uno\n  - text: Fragmento de uno\n- link \"Dos\" [e2]:\n  - /url: https://ejemplo.es/dos\n  - text: Fragmento de dos","refsCount":2}"#,
        );
        let out = camofox_search(&fake.base, "", "hola mundo").unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].title, "Uno");
        assert_eq!(out[0].url, "https://ejemplo.es/uno");
        assert_eq!(out[0].snippet, "Fragmento de uno");
        assert_eq!(out[1].snippet, "Fragmento de dos", "el fragmento no se mezcla");
        assert!(wait_for_requests(&fake, 5), "el cierre en hilo aparte debe llegar");
        let reqs = fake.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 5);
        assert!(reqs[0].starts_with("POST /tabs "));
        assert!(reqs[1].starts_with("POST /tabs/tab1/navigate"));
        assert!(reqs[1].contains(r#""macro":"@google_search""#));
        assert!(reqs[2].starts_with("GET /tabs/tab1/links?userId=localcompanion&limit=50"));
        assert!(reqs[3].starts_with("GET /tabs/tab1/snapshot?userId=localcompanion"));
        assert!(reqs[4].starts_with("DELETE /tabs/tab1?userId=localcompanion"));
        assert!(reqs[4].contains(r#""userId":"localcompanion""#), "DELETE también con body");
        assert!(!reqs[0].contains("Authorization"), "sin clave, sin cabecera");
    }

    #[test]
    fn camofox_unwraps_redirectors_and_filters_google_and_duplicates() {
        let fake = camofox_fake(
            r#"{"links":[
                {"url":"https://www.google.com/url?q=https%3A%2F%2Freal.es%2Fp%C3%A1g%3Fx%3D1%26y%3D2&sa=U","text":"Real"},
                {"url":"https://www.google.com/url?url=https%3A%2F%2Fsegunda.es%2F","text":"Segunda"},
                {"url":"https://www.google.com/search?q=hola","text":"Google"},
                {"url":"https://mail.google.com/mail/u/0/","text":"Cuenta"},
                {"url":"https://www.google.com/images?q=x","text":"Imágenes"},
                {"url":"https://www.google.com/maps/place/X","text":"Mapas"},
                {"url":"https://www.google.com/aclk?adurl=https%3A%2F%2Freal.es%2F","text":"Anuncio"},
                {"url":"https://www.google.com/url?q=https%3A%2F%2Freal.es%2Fp%C3%A1g%3Fx%3D1%26y%3D2&sa=U","text":"Duplicado"},
                {"url":"javascript:alert(1)","text":"Peligroso"},
                {"url":"https://sin-fragmento.es/","text":"Sin fragmento"}
            ]}"#,
            r#"{"url":"https://www.google.com/search?q=x","snapshot":"- link \"Real\" [e1]:\n  - /url: https://real.es/p%C3%A1g%3Fx%3D1%26y%3D2\n  - text: Fragmento real"}"#,
        );
        let out = camofox_search(&fake.base, "", "hola").unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].url, "https://real.es/pág?x=1&y=2", "redirector descodificado una vez");
        assert_eq!(out[0].snippet, "Fragmento real");
        assert_eq!(out[1].url, "https://segunda.es/");
        assert_eq!(out[2].snippet, "", "sin emparejamiento fiable: fragmento vacío");
    }

    #[test]
    fn camofox_blocked_snapshot_is_a_provider_failure_and_closes() {
        for snapshot in ["unusual traffic detected", "Tráfico inusual", "Please verify you are human. CAPTCHA", "Before you continue to Google", "Antes de ir a Google"] {
            let fake = camofox_fake(
                r#"{"links":[{"url":"https://ejemplo.es/","text":"Ejemplo"}]}"#,
                &format!(r#"{{"url":"https://example.test","snapshot":"{snapshot}"}}"#),
            );
            assert!(camofox_search(&fake.base, "", "hola").is_err(), "{snapshot}");
            assert!(wait_for_requests(&fake, 5), "debe cerrar la pestaña: {snapshot}");
        }
    }

    #[test]
    fn camofox_no_links_is_a_provider_failure_and_closes() {
        let fake = camofox_fake(r#"{"links":[]}"#, r#"{"url":"https://example.test","snapshot":"sin enlaces"}"#);
        assert!(camofox_search(&fake.base, "", "hola").is_err());
        assert!(wait_for_requests(&fake, 5), "debe cerrar la pestaña");
    }

    #[test]
    fn camofox_timeouts_share_the_remaining_budget() {
        // Con el plazo completo manda el tope histórico; al agotarse, cada
        // fase se limita a lo que queda.
        assert_eq!(camofox_timeouts(Duration::from_secs(45)), (2000, 2000, 10_000, 45_000));
        assert_eq!(camofox_timeouts(Duration::from_secs(120)), (2000, 2000, 10_000, 60_000));
        assert_eq!(camofox_timeouts(Duration::from_millis(1500)), (1500, 1500, 1500, 1500));
        assert_eq!(camofox_timeouts(Duration::ZERO), (0, 0, 0, 0));
    }

    #[test]
    fn camofox_expired_deadline_makes_no_request() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_from_config_value("es");
        let fake = camofox_fake(r#"{"links":[]}"#, r#"{"url":"https://example.test","snapshot":""}"#);
        let err = camofox_search_with_deadline(&fake.base, "", "hola", Duration::ZERO, &Stop::new()).unwrap_err();
        assert!(err.contains("plazo"), "{err}");
        assert!(fake.requests.lock().unwrap().is_empty(), "sin plazo no se consulta");
    }

    #[test]
    fn camofox_link_title_is_first_nonempty_line_up_to_120() {
        let long = "T".repeat(150);
        let fake = camofox_fake(
            &format!(r#"{{"links":[{{"url":"https://ejemplo.es/","text":"\n  \n{long}\nSegunda línea"}}]}}"#),
            r#"{"url":"https://example.test","snapshot":""}"#,
        );
        let out = camofox_search(&fake.base, "", "hola").unwrap();
        assert_eq!(out[0].title.chars().count(), 120, "máximo 120 caracteres: {:?}", out[0].title);
        assert!(out[0].title.ends_with('…'));
        assert!(!out[0].title.contains("Segunda"), "solo la primera línea no vacía");
        // Sin texto usable, el título sigue siendo el host.
        let fake = camofox_fake(
            r#"{"links":[{"url":"https://ejemplo.es/","text":"  \n  "}]}"#,
            r#"{"url":"https://example.test","snapshot":""}"#,
        );
        assert_eq!(camofox_search(&fake.base, "", "hola").unwrap()[0].title, "ejemplo.es");
    }

    #[test]
    fn camofox_401_without_key_explains_access_key() {
        let fake = fake_server(vec![(401, r#"{"error":"Unauthorized"}"#.into())]);
        let err = camofox_search(&fake.base, "", "hola").unwrap_err();
        assert!(err.contains("CAMOFOX_ACCESS_KEY"), "{err}");
        assert_eq!(fake.requests.lock().unwrap().len(), 1);
    }

    #[test]
    fn camofox_401_with_key_sends_bearer() {
        let fake = fake_server(vec![(401, r#"{"error":"Unauthorized"}"#.into())]);
        let err = camofox_search(&fake.base, "cx-1", "hola").unwrap_err();
        assert!(err.contains("CAMOFOX_ACCESS_KEY"), "{err}");
        let req = fake.requests.lock().unwrap()[0].clone();
        assert!(req.contains("Authorization: Bearer cx-1"), "{req}");
    }

    #[test]
    fn camofox_403_is_an_access_key_error() {
        let fake = fake_server(vec![(403, r#"{"error":"Forbidden"}"#.into())]);
        assert!(camofox_search(&fake.base, "", "hola").unwrap_err().contains("CAMOFOX_ACCESS_KEY"));
    }

    #[test]
    fn camofox_base_normalization() {
        assert_eq!(normalize_camofox_base("localhost:9377").as_deref(), Some("http://localhost:9377"));
        assert_eq!(normalize_camofox_base(" 192.168.1.20:9377/ ").as_deref(), Some("http://192.168.1.20:9377"));
        assert_eq!(normalize_camofox_base("http://127.0.0.1:9377/").as_deref(), Some("http://127.0.0.1:9377"));
        assert_eq!(normalize_camofox_base("https://camofox.ejemplo.es/").as_deref(), Some("https://camofox.ejemplo.es"));
        assert_eq!(normalize_camofox_base("//localhost:9377").as_deref(), Some("http://localhost:9377"));
        assert_eq!(normalize_camofox_base(""), None);
        assert_eq!(normalize_camofox_base("con espacios"), None);
        assert_eq!(normalize_camofox_base("ftp://localhost"), None);
    }

    #[test]
    fn search_respects_custom_order_and_skips_disabled_and_unconfigured() {
        let good = fake_server(vec![
            (200, r#"{"success":true,"data":{"web":[{"title":"FC","url":"https://fc","description":"d"}]}}"#.into()),
            (200, r#"{"success":true,"data":{"web":[{"title":"FC","url":"https://fc","description":"d"}]}}"#.into()),
        ]);
        // Firecrawl primero, Tavily segundo, Camofox desactivado y sin configurar.
        let mut cfg = Config {
            search_providers: vec![
                SearchProvider { id: "firecrawl".into(), enabled: true },
                SearchProvider { id: "tavily".into(), enabled: true },
                SearchProvider { id: "camofox".into(), enabled: false },
            ],
            firecrawl_url: good.base.clone(),
            ..Default::default()
        };
        assert!(cfg.set_firecrawl_key("fc-test"));
        let stop = Stop::new();
        let out = search_traced(&cfg, "q", &stop).unwrap();
        assert_eq!(out.0[0].title, "FC");
        assert_eq!(out.1, "Firecrawl");
        assert_eq!(good.requests.lock().unwrap().len(), 1);
        // Tavily activado pero sin clave: se salta sin consultar (no hay servidor Tavily).
        let mut cfg2 = Config {
            search_providers: vec![
                SearchProvider { id: "tavily".into(), enabled: true },
                SearchProvider { id: "firecrawl".into(), enabled: true },
            ],
            firecrawl_url: good.base.clone(),
            ..Default::default()
        };
        assert!(cfg2.set_firecrawl_key("fc-test"));
        assert_eq!(search_traced(&cfg2, "q", &stop).unwrap().0[0].title, "FC");
    }

    #[test]
    fn search_disabled_providers_are_never_consulted() {
        let good = fake_server(vec![(200, r#"{"success":true,"data":{"web":[{"title":"FC","url":"https://fc","description":"d"}]}}"#.into())]);
        let mut cfg = Config {
            search_providers: vec![
                SearchProvider { id: "firecrawl".into(), enabled: false },
                SearchProvider { id: "tavily".into(), enabled: false },
                SearchProvider { id: "camofox".into(), enabled: false },
            ],
            firecrawl_url: good.base.clone(),
            ..Default::default()
        };
        assert!(cfg.set_firecrawl_key("fc-test"));
        assert!(!cfg.any_search_provider());
        let stop = Stop::new();
        assert!(search_traced(&cfg, "q", &stop).is_err());
        assert!(good.requests.lock().unwrap().is_empty(), "desactivado nunca se consulta");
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
        assert_eq!(out.0[0].title, "OK");
        assert_eq!(out.1, "Firecrawl");
    }

    #[test]
    fn fallback_errors_when_all_fail() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_from_config_value("es");
        let out = run_providers("q", vec![("Tavily", Box::new(|_| Err("sin red".into())))]);
        assert!(out.unwrap_err().contains("Tavily"));
        assert!(run_providers("q", vec![]).unwrap_err().contains("ningún proveedor"));
    }
}
