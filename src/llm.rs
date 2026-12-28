//! Cliente mínimo de la API compatible con OpenAI sobre WinHTTP (sin runtime asíncrono ni TLS propio).
use crate::{
    config::Config,
    history::{image_path, Conversation},
    image::Shot,
    ocr,
};
use base64::Engine;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
use windows::{
    core::{w, HSTRING, PCWSTR, PWSTR},
    Win32::Networking::WinHttp::*,
};

pub enum Event {
    Status(&'static str),
    /// El texto OCR ya calculado, para guardarlo con la conversación.
    Ocr(String),
    Delta(String),
    Done,
    Error(String),
}

/// Modelos que ya sabemos que no aceptan imágenes (`endpoint|modelo`).
static VISION: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);

fn vision_known(key: &str) -> Option<bool> {
    VISION.lock().unwrap().as_ref()?.get(key).copied()
}
fn vision_set(key: &str, v: bool) {
    VISION.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.into(), v);
}

struct Handle(*mut c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}
fn handle(h: *mut c_void) -> Result<Handle, String> {
    if h.is_null() {
        Err(windows::core::Error::from_win32().message())
    } else {
        Ok(Handle(h))
    }
}

/// Petición síncrona. `on_data` recibe el cuerpo a medida que llega; si devuelve `false` se corta.
fn request(url: &str, key: &str, body: Option<&[u8]>, on_data: &mut dyn FnMut(u16, &[u8]) -> bool) -> Result<u16, String> {
    let e = |e: windows::core::Error| e.message().trim().to_string();
    unsafe {
        let wurl: Vec<u16> = url.encode_utf16().collect();
        let mut c = URL_COMPONENTS {
            dwStructSize: size_of::<URL_COMPONENTS>() as u32,
            dwHostNameLength: u32::MAX,
            dwUrlPathLength: u32::MAX,
            ..Default::default()
        };
        WinHttpCrackUrl(&wurl, 0, &mut c).map_err(|_| "La URL del endpoint no es válida".to_string())?;
        let part = |p: PWSTR, n: u32| HSTRING::from_wide(std::slice::from_raw_parts(p.0, n as usize)).unwrap_or_default();
        let host = part(c.lpszHostName, c.dwHostNameLength);
        let path = part(c.lpszUrlPath, c.dwUrlPathLength);

        let session = handle(WinHttpOpen(w!("LocalCompanion"), WINHTTP_ACCESS_TYPE_NO_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        // 5 minutos de espera: llama-swap puede tener que cargar el modelo antes de responder.
        WinHttpSetTimeouts(session.0, 4000, 4000, 30_000, 300_000).map_err(e)?;
        let conn = handle(WinHttpConnect(session.0, &host, c.nPort, 0))?;
        let flags = if c.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let verb = if body.is_some() { w!("POST") } else { w!("GET") };
        let req = handle(WinHttpOpenRequest(conn.0, verb, &path, PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags))?;

        let mut headers = String::from("Content-Type: application/json\r\n");
        if !key.is_empty() {
            headers += &format!("Authorization: Bearer {key}\r\n");
        }
        let headers: Vec<u16> = headers.encode_utf16().collect();
        let n = body.map_or(0, <[u8]>::len) as u32;
        WinHttpSendRequest(req.0, Some(&headers), body.map(|b| b.as_ptr() as *const c_void), n, n, 0).map_err(e)?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(e)?;

        let (mut status, mut len) = (0u32, 4u32);
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut _ as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        )
        .map_err(e)?;

        let mut buf = vec![0u8; 16 * 1024];
        loop {
            // Con QueryDataAvailable cada token llega en cuanto lo manda el servidor.
            let (mut avail, mut read) = (0u32, 0u32);
            WinHttpQueryDataAvailable(req.0, &mut avail).map_err(e)?;
            if avail == 0 {
                return Ok(status as u16);
            }
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, avail.min(buf.len() as u32), &mut read).map_err(e)?;
            if read == 0 || !on_data(status as u16, &buf[..read as usize]) {
                return Ok(status as u16);
            }
        }
    }
}

fn join(endpoint: &str, path: &str) -> String {
    format!("{}/{path}", endpoint.trim().trim_end_matches('/'))
}

fn models_json(cfg: &Config) -> Result<Value, String> {
    let mut body = Vec::new();
    let status = request(&join(&cfg.endpoint, "models"), &cfg.api_key(), None, &mut |_, d| {
        body.extend(d);
        body.len() < 4 << 20
    })?;
    if status != 200 {
        return Err(http_error(status, &body));
    }
    serde_json::from_slice(&body).map_err(|_| "Respuesta no reconocida".into())
}

pub fn list_models(cfg: &Config) -> Result<Vec<String>, String> {
    let v = models_json(cfg)?;
    Ok(v["data"].as_array().into_iter().flatten().filter_map(|m| Some(m["id"].as_str()?.to_string())).collect())
}

/// `Some(false)` si el servidor declara que el modelo no admite imágenes; `None` si no lo dice.
fn declared_vision(models: &Value, model: &str) -> Option<bool> {
    let m = models["data"].as_array()?.iter().find(|m| {
        m["id"] == model
            || m["meta"]["llamaswap"]["aliases"].as_array().is_some_and(|a| a.iter().any(|x| x == model))
    })?;
    let mods = m["architecture"]["input_modalities"].as_array()?;
    Some(mods.iter().any(|x| x == "image"))
}

fn http_error(status: u16, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    let msg = v["error"]["message"].as_str().or(v["error"].as_str()).or(v["message"].as_str()).unwrap_or(text.trim());
    let msg: String = msg.chars().take(400).collect();
    match status {
        401 | 403 => format!("El servidor pide una API key válida ({status}). Ponla en Ajustes, desde el icono de la bandeja."),
        _ => format!("El servidor ha respondido {status}: {msg}"),
    }
}

fn rejects_images(status: u16, body: &[u8]) -> bool {
    let t = String::from_utf8_lossy(body).to_lowercase();
    status >= 400
        && !matches!(status, 401 | 403 | 404)
        && ["image", "multimodal", "mmproj", "vision"].iter().any(|k| t.contains(k))
}

/// Separa el flujo SSE en líneas `data:`, aunque lleguen partidas entre lecturas.
#[derive(Default)]
struct Sse(Vec<u8>);
impl Sse {
    fn push(&mut self, data: &[u8], mut f: impl FnMut(&str)) {
        self.0.extend(data);
        while let Some(i) = self.0.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.0.drain(..=i).collect();
            if let Some(d) = String::from_utf8_lossy(&line).trim().strip_prefix("data:") {
                f(d.trim());
            }
        }
    }
}

fn build(cfg: &Config, conv: &Conversation, image: Option<&str>) -> Value {
    let mut msgs = vec![json!({"role": "system", "content": cfg.system_prompt})];
    for (i, m) in conv.messages.iter().enumerate() {
        let content = match (i, image) {
            (0, Some(url)) => json!([
                {"type": "image_url", "image_url": {"url": url}},
                {"type": "text", "text": m.text},
            ]),
            (0, None) => json!(format!(
                "{}\n\nNo puedes ver la imagen; este es el texto que el OCR ha extraído de la captura (puede tener errores):\n<captura>\n{}\n</captura>",
                m.text,
                conv.ocr.as_deref().unwrap_or("")
            )),
            _ => json!(m.text),
        };
        msgs.push(json!({"role": m.role, "content": content}));
    }
    json!({
        "model": cfg.model,
        "messages": msgs,
        "stream": true,
        // Sin razonamiento previo: aquí prima la latencia. Los servidores que no lo conocen lo ignoran.
        "chat_template_kwargs": {"enable_thinking": false},
    })
}

/// Responde al último mensaje de `conv`. Se ejecuta en un hilo propio.
pub fn answer(cfg: &Config, mut conv: Conversation, shot: &Shot, cancel: &AtomicBool, emit: &dyn Fn(Event)) {
    if cfg.model.trim().is_empty() {
        return emit(Event::Error("No hay ningún modelo elegido. Selecciónalo en Ajustes, desde el icono de la bandeja.".into()));
    }
    let path = image_path(&conv.id);
    if !path.exists() {
        let _ = crate::config::write_atomic(&path, shot.png());
    }

    let vkey = format!("{}|{}", cfg.endpoint, cfg.model);
    let mut vision = cfg.use_vision
        && vision_known(&vkey).unwrap_or_else(|| {
            let v = models_json(cfg).ok().and_then(|m| declared_vision(&m, &cfg.model));
            if let Some(v) = v {
                vision_set(&vkey, v);
            }
            v.unwrap_or(true)
        });

    loop {
        if !vision && conv.ocr.is_none() {
            emit(Event::Status("Leyendo el texto de la captura…"));
            match ocr::recognize_shot(shot) {
                Ok(t) => {
                    emit(Event::Ocr(t.clone()));
                    conv.ocr = Some(t);
                }
                Err(e) => return emit(Event::Error(format!("El OCR de Windows ha fallado: {}", e.message()))),
            }
        }
        if !vision && conv.ocr.as_deref() == Some("") {
            return emit(Event::Error(format!(
                "«{}» no admite imágenes y en la captura no hay texto legible. Para identificar objetos hace falta un modelo con visión; elígelo en Ajustes.",
                cfg.model
            )));
        }
        // El PNG ya existe y el OCR, si hizo falta, se hizo a tamaño
        // completo: la captura sin comprimir ya no se necesita.
        shot.release_img();
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        emit(Event::Status(if vision { "Mirando la captura…" } else { "Pensando (solo texto OCR)…" }));

        let url = vision.then(|| {
            format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(shot.png()))
        });
        let body = build(cfg, &conv, url.as_deref()).to_string();
        let (mut sse, mut err, mut stream_err, mut got) = (Sse::default(), Vec::new(), None, false);
        let res = request(&join(&cfg.endpoint, "chat/completions"), &cfg.api_key(), Some(body.as_bytes()), &mut |status, data| {
            if status != 200 {
                err.extend(data);
                return err.len() < 64 * 1024;
            }
            sse.push(data, |d| {
                let v: Value = serde_json::from_str(d).unwrap_or_default();
                if !v["error"].is_null() {
                    stream_err = Some(d.as_bytes().to_vec());
                }
                if let Some(t) = v["choices"][0]["delta"]["content"].as_str().filter(|t| !t.is_empty()) {
                    got = true;
                    emit(Event::Delta(t.into()));
                }
            });
            !cancel.load(Ordering::Relaxed)
        });
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let (status, err) = match (res, stream_err) {
            (Err(e), _) => return emit(Event::Error(format!("No he podido completar la petición a {}: {e}", cfg.endpoint))),
            (Ok(_), Some(b)) => (500, b),
            (Ok(s), None) => (s, err),
        };
        if status == 200 {
            return emit(if got { Event::Done } else { Event::Error("El modelo no ha devuelto ningún texto.".into()) });
        }
        if vision && !got && rejects_images(status, &err) {
            vision_set(&vkey, false);
            vision = false;
            continue;
        }
        return emit(Event::Error(http_error(status, &err)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sse_survives_split_chunks() {
        let (mut s, mut out) = (Sse::default(), Vec::new());
        let raw = "data: {\"a\":\"ñ\"}\r\n\r\ndata: [DONE]\n".as_bytes();
        for b in raw.chunks(3) {
            s.push(b, |l| out.push(l.to_string()));
        }
        assert_eq!(out, ["{\"a\":\"ñ\"}", "[DONE]"]);
    }
    #[test]
    fn vision_detection() {
        let v = json!({"data":[
            {"id":"a","architecture":{"input_modalities":["text"]},"meta":{"llamaswap":{"aliases":["b"]}}},
            {"id":"c","architecture":{"input_modalities":["text","image"]}},{"id":"d"}]});
        assert_eq!(declared_vision(&v, "a"), Some(false));
        assert_eq!(declared_vision(&v, "b"), Some(false));
        assert_eq!(declared_vision(&v, "c"), Some(true));
        assert_eq!(declared_vision(&v, "d"), None);
        assert!(rejects_images(500, b"image input is not supported - hint: provide the mmproj"));
        assert!(!rejects_images(401, b"image"));
    }
    #[test]
    fn endpoint_join() {
        assert_eq!(join("http://h:1/v1/ ", "models"), "http://h:1/v1/models");
    }
    /// Al parar, el servidor debe notar el corte enseguida; si no, seguiría generando.
    #[test]
    fn stopping_closes_the_connection() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1/x", l.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let _ = s.read(&mut [0; 4096]);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
            while s.write_all(b"5\r\nhola\n\r\n").is_ok() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let _ = tx.send(());
        });
        assert_eq!(request(&url, "", Some(b"{}"), &mut |_, _| false), Ok(200));
        assert!(rx.recv_timeout(std::time::Duration::from_secs(3)).is_ok(), "la conexión sigue abierta");
    }
}
