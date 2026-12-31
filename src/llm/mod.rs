//! Cliente mínimo de la API compatible con OpenAI sobre WinHTTP (sin runtime asíncrono ni TLS propio).
//!
//! El transporte WinHTTP está en `transport`, la construcción y el
//! desmontaje del protocolo en `protocol` y la caché y sonda de visión
//! en `vision`. Aquí quedan la transcripción y la conversación.

use crate::{
    config::Config, harness,
    history::{image_path, Conversation, Source},
    image::Shot,
    ocr, search,
};
use base64::Engine;
use serde_json::{json, Value};
use std::{collections::{BTreeMap, HashMap}, sync::Arc, time::Instant};

mod protocol;
mod transport;
mod vision;

pub use transport::{Stop, Waiter};
pub(crate) use vision::{cache_declared, enable_vision, initial, key, knowledge, knowledge_for, probe_if_declared_text, probe_vision, save_checked, sees, VisionKnowledge};
pub use vision::{list_models_with_vision, ModelInfo, VisionCheck};

use protocol::{accumulate_tool_calls, build_messages_for, chat_body, finalize_tool_calls, is_sin_texto_prefix, last_user, numbered_results, rejects_tools, search_active, strip_search_instruction, transcribe_body, Sse};
use transport::{join, request};
use vision::{checked_vision, declared_known, http_error, is_declared_text_only, probe_under_lock, rejects_images, LockedProbe};
#[cfg(test)]
use protocol::build_messages;
pub(crate) use transport::request_ext;
#[cfg(test)]
use transport::winhttp_error_text;
#[cfg(test)]
use vision::{checked_known, declared_vision};
#[cfg(test)]
pub(crate) use vision::vision_set;

pub enum Event {
    Status(String),
    /// El texto OCR ya calculado, para guardarlo con la conversación.
    Ocr(String),
    Delta(String),
    /// Fuentes acumuladas del turno (número, título, URL), en orden.
    Sources(Vec<Source>),
    Done,
    Error(String),
    /// Sin texto legible y con el envío de la imagen desactivado:
    /// `sees` es `Some(true)` solo si está comprobado o declarado que
    /// el modelo ve imágenes; en otro caso, `None` (no se afirma nada).
    VisionOffNoText { model: String, sees: Option<bool> },
    /// Con texto legible y envío desactivado: sugerencia discreta,
    /// sin bloquear la respuesta con el texto.
    VisionOffWithText { model: String, sees: Option<bool> },
}

/// Eventos de la lectura de texto de la vista «Seleccionar texto»:
/// texto plano, sin herramientas ni búsqueda, y sin tocar el historial.
pub enum TextEvent {
    /// Fragmento de la lectura, a medida que llega.
    Delta(String),
    /// Lectura completa.
    Done(String),
    /// `SIN_TEXTO`: la IA no vio texto legible.
    NoText,
    /// Lectura completa pero cortada por `finish_reason == "length"`.
    Truncated(String),
    // El mensaje se conserva para diagnóstico y pruebas; la vista muestra
    // un aviso genérico sin borrar el OCR.
    #[allow(dead_code)]
    Error(String),
}

/// Lee el texto de la imagen (PNG ya ampliada por el llamador) y lo emite
/// como texto plano. Sin `tools`, sin búsqueda y sin tocar `conv`.
#[cfg(test)]
pub fn transcribe_text(cfg: &Config, png: &[u8], stop: &Stop, emit: &dyn Fn(TextEvent)) {
    let (w, h) = crate::image::Image::from_png(png).map(|i| (i.w, i.h)).unwrap_or((0, 0));
    transcribe_text_info(cfg, png, stop, emit, w, h, false, crate::image::CaptureInfo::unknown())
}

#[allow(clippy::too_many_arguments)]
pub fn transcribe_text_info(
    cfg: &Config,
    png: &[u8],
    stop: &Stop,
    emit: &dyn Fn(TextEvent),
    image_w: u32,
    image_h: u32,
    upscaled: bool,
    capture: crate::image::CaptureInfo,
) {
    let started = Instant::now();
    let vkey = key(&cfg.endpoint, &cfg.model);
    let mut diag_first_text_ms: Option<u64> = None;
    let mut diag_http_status: Option<u16> = None;
    let diag = |end: &'static str, error: Option<&'static str>, first_text_ms: Option<u64>, http_status: Option<u16>| {
        if !cfg.diagnostics_log {
            return;
        }
        crate::diag::record(cfg, &crate::diag::Record {
            ts: crate::history::now(),
            version: env!("CARGO_PKG_VERSION"),
            kind: "transcription",
            model: &cfg.model,
            origin: &crate::diag::origin_of(&cfg.endpoint),
            use_vision: cfg.use_vision,
            vision_checked: checked_vision(cfg, &vkey),
            vision_declared: declared_known(&vkey),
            image_sent: true,
            image_w: Some(image_w),
            image_h: Some(image_h),
            upscaled,
            capture_method: capture.method,
            capture_fallback_reason: capture.fallback_reason,
            ocr_chars: None,
            http_status,
            first_text_ms,
            total_ms: started.elapsed().as_millis() as u64,
            end,
            error,
        });
    };
    if cfg.model.trim().is_empty() {
        diag("error", Some("no_model"), None, None);
        return emit(TextEvent::Error(crate::i18n::t_current(crate::i18n::Key::NoModelChosen).into()));
    }
    let url = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png));
    let body = transcribe_body(cfg, &url).to_string();
    let mut sse = Sse::default();
    let mut text = String::new();
    // Fragmento retenido mientras lo acumulado sea un prefijo de
    // `SIN_TEXTO`: se emite entero solo al dejar de serlo.
    let mut pending = String::new();
    let mut truncated = false;
    let mut stream_err: Option<Vec<u8>> = None;
    let mut err = Vec::new();
    let res = request(&join(&cfg.endpoint, "chat/completions"), &cfg.api_key(), Some(body.as_bytes()), stop, &mut |status, data| {
        if status != 200 {
            err.extend(data);
            return err.len() < 64 * 1024;
        }
        sse.push(data, |d| {
            let v: Value = serde_json::from_str(d).unwrap_or_default();
            if !v["error"].is_null() {
                stream_err = Some(d.as_bytes().to_vec());
            }
            if v["choices"][0]["finish_reason"].as_str() == Some("length") {
                truncated = true;
            }
            if let Some(t) = v["choices"][0]["delta"]["content"].as_str().filter(|t| !t.is_empty()) {
                if cfg.diagnostics_log && diag_first_text_ms.is_none() {
                    diag_first_text_ms = Some(started.elapsed().as_millis() as u64);
                }
                text.push_str(t);
                pending.push_str(t);
                let acc = text.trim();
                if !acc.is_empty() && !is_sin_texto_prefix(acc) && !pending.is_empty() {
                    let held = std::mem::take(&mut pending);
                    emit(TextEvent::Delta(held));
                }
            }
        });
        !stop.requested()
    });
    if stop.requested() {
        diag("stopped", None, diag_first_text_ms, diag_http_status);
        return;
    }
    if let Ok(s) = res {
        diag_http_status = Some(s);
    }
    let status = match (res, stream_err) {
        (Err(e), _) => {
            diag("error", Some("request"), diag_first_text_ms, diag_http_status);
            return emit(TextEvent::Error(crate::i18n::t_current(crate::i18n::Key::RequestFailed).replacen("{}", &cfg.endpoint, 1).replacen("{}", &e.to_string(), 1)));
        }
        (Ok(_), Some(b)) => {
            diag("error", Some("stream_error"), diag_first_text_ms, diag_http_status);
            return emit(TextEvent::Error(http_error(500, &b)));
        }
        (Ok(s), None) => s,
    };
    if status != 200 {
        diag("error", Some("http_status"), diag_first_text_ms, diag_http_status);
        return emit(TextEvent::Error(http_error(status, &err)));
    }
    if text.trim() == "SIN_TEXTO" {
        diag("error", Some("no_text"), diag_first_text_ms, diag_http_status);
        return emit(TextEvent::NoText);
    }
    if !pending.is_empty() {
        let held = std::mem::take(&mut pending);
        emit(TextEvent::Delta(held));
    }
    if text.trim().is_empty() {
        diag("error", Some("no_text"), diag_first_text_ms, diag_http_status);
        return emit(TextEvent::Error(crate::i18n::t_current(crate::i18n::Key::NoTextReturned).into()));
    }
    diag("done", None, diag_first_text_ms, diag_http_status);
    if truncated {
        emit(TextEvent::Truncated(text));
    } else {
        emit(TextEvent::Done(text));
    }
}

/// Escribe la traza del turno si `harness_trace` está activo. Sin claves
/// ni cabeceras: solo modo, consultas, proveedor, resultados, tiempos,
/// citas y motivo de parada.
fn write_turn_trace(
    cfg: &Config,
    started: Instant,
    mode: harness::Mode,
    attempts: &[crate::trace::Attempt],
    text: &str,
    sources: &[Source],
    stop: &str,
) {
    if !cfg.harness_trace {
        return;
    }
    let (citations_valid, citations_removed) = crate::markdown::count_citations(text, sources, mode == harness::Mode::AccionDirecta);
    crate::trace::write(cfg, &crate::trace::Record {
        ts: crate::history::now(),
        mode: harness::label(mode),
        queries: attempts,
        elapsed_ms: started.elapsed().as_millis() as u64,
        citations_valid,
        citations_removed,
        stop,
    });
}

/// Escribe el registro de diagnóstico del turno si `diagnostics_log`
/// está activo. Solo metadatos: nunca el texto, la pregunta ni el
/// cuerpo de error del servidor (solo código y categoría propia).
#[allow(clippy::too_many_arguments)]
fn write_turn_diag(
    cfg: &Config,
    started: Instant,
    shot: &Shot,
    vkey: &str,
    image_sent: bool,
    ocr_chars: Option<usize>,
    http_status: Option<u16>,
    first_text_ms: Option<u64>,
    end: &'static str,
    error: Option<&'static str>,
) {
    if !cfg.diagnostics_log {
        return;
    }
    let capture = shot.capture();
    let (image_w, image_h) = if image_sent {
        crate::image::Image::from_png(shot.png()).map(|i| (Some(i.w), Some(i.h))).unwrap_or((None, None))
    } else {
        (None, None)
    };
    crate::diag::record(cfg, &crate::diag::Record {
        ts: crate::history::now(),
        version: env!("CARGO_PKG_VERSION"),
        kind: "answer",
        model: &cfg.model,
        origin: &crate::diag::origin_of(&cfg.endpoint),
        use_vision: cfg.use_vision,
        vision_checked: checked_vision(cfg, vkey),
        vision_declared: declared_known(vkey),
        image_sent,
        image_w,
        image_h,
        upscaled: false,
        capture_method: capture.method,
        capture_fallback_reason: capture.fallback_reason,
        ocr_chars,
        http_status,
        first_text_ms,
        total_ms: started.elapsed().as_millis() as u64,
        end,
        error,
    });
}

/// Une el guardado asíncrono de `preserve_full_async` al salir de
/// `answer_mode_search`, por cualquier retorno. No libera el BGRA: eso
/// lo hace el propio hilo de guardado al escribir el `-full.png`, o
/// `release_img` de inmediato para las capturas que no lo necesitan.
struct PreserveGuard<'a> {
    shot: &'a Shot,
}

impl Drop for PreserveGuard<'_> {
    fn drop(&mut self) {
        self.shot.wait_preserve();
    }
}

/// Responde al último mensaje de `conv`. Se ejecuta en un hilo propio.
pub fn answer_mode(
    cfg: &Config,
    conv: Conversation,
    shot: &Arc<Shot>,
    stop: &Stop,
    emit: &dyn Fn(Event),
    forced: Option<harness::Mode>,
) {
    answer_mode_search(cfg, conv, shot, stop, emit, forced, None)
}

/// Búsqueda inyectable: devuelve resultados y el nombre del proveedor.
pub(crate) type SearchFn<'a> =
    dyn Fn(&str) -> Result<(Vec<search::SearchResult>, &'static str), String> + 'a;

/// Como `answer_mode`, pero con búsqueda inyectada: si `search` es `Some`,
/// esa función responde a `buscar_web` y no se toca la red. Solo lo usa
/// la evaluación (`evals/casos.json`) con resultados simulados.
pub(crate) fn answer_mode_search<'a>(
    cfg: &Config,
    mut conv: Conversation,
    shot: &Arc<Shot>,
    stop: &Stop,
    emit: &dyn Fn(Event),
    forced: Option<harness::Mode>,
    search: Option<&'a SearchFn<'a>>,
) {
    // El modo se decide una vez, a partir del último mensaje del usuario
    // (o el forzado por el botón «Traducir»); la fecha también es la de
    // este turno, no de cada reintento de visión.
    let (text, auto) = last_user(&conv);
    let mode = forced.unwrap_or_else(|| harness::classify(text, auto));
    let spec = harness::spec(mode);
    let today = harness::today_local();
    let trace_started = Instant::now();
    let mut diag_first_text_ms: Option<u64> = None;
    let mut diag_http_status: Option<u16> = None;
    let mut diag_ocr_chars: Option<usize> = None;
    let mut diag_image_sent = false;
    if cfg.model.trim().is_empty() {
        let _ = shot.preserve_full(&crate::history::full_path(&conv.id));
        write_turn_trace(cfg, trace_started, mode, &[], "", &[], "no_model");
        write_turn_diag(cfg, trace_started, shot, "", false, None, None, None, "error", Some("no_model"));
        return emit(Event::Error(crate::i18n::t_current(crate::i18n::Key::NoModelChosen).into()));
    }
    let path = image_path(&conv.id);
    if !path.exists() {
        let _ = crate::config::write_atomic(&path, shot.png());
    }

    let vkey = key(&cfg.endpoint, &cfg.model);
    // Lo comprobado manda sobre lo declarado. Declarado solo texto no
    // se toma como definitivo (llama-swap puede mentir): se comprueba
    // una vez, en la primera captura; lo demás usa imagen como antes.
    let mut vision = if !cfg.use_vision {
        false
    } else if let VisionKnowledge::Checked(v) = knowledge(cfg) {
        v
    } else if is_declared_text_only(cfg, stop) {
        if stop.requested() {
            let _ = shot.preserve_full(&crate::history::full_path(&conv.id));
            write_turn_trace(cfg, trace_started, mode, &[], "", &[], "cancelled");
            write_turn_diag(cfg, trace_started, shot, &vkey, false, None, None, None, "stopped", None);
            return;
        }
        match probe_under_lock(cfg, stop, || emit(Event::Status(crate::i18n::t_current(crate::i18n::Key::CheckingVision).into()))) {
            LockedProbe::AlreadyChecked(v) => v,
            LockedProbe::Probed(VisionCheck::Yes) => {
                save_checked(&cfg.endpoint, &cfg.model, true);
                true
            }
            LockedProbe::Probed(VisionCheck::No) => {
                save_checked(&cfg.endpoint, &cfg.model, false);
                false
            }
            // Error (401, 5xx pasajero, red…): no se guarda nada; se
            // intenta con imagen este turno para que el error real
            // del servidor se vea, no un «no admite imágenes».
            LockedProbe::Probed(VisionCheck::Error(_)) => true,
            LockedProbe::Probed(VisionCheck::Cancelled) | LockedProbe::Cancelled => {
                let _ = shot.preserve_full(&crate::history::full_path(&conv.id));
                write_turn_trace(cfg, trace_started, mode, &[], "", &[], "cancelled");
                write_turn_diag(cfg, trace_started, shot, &vkey, false, None, None, None, "stopped", None);
                return;
            }
        }
    } else {
        true
    };
    let mut vision_off_announced = false;

    loop {
        if !vision && conv.ocr.is_none() {
            emit(Event::Status(crate::i18n::t_current(crate::i18n::Key::ReadingCaptureText).into()));
            // Por la cola única: este hilo de respuesta espera su turno
            // en vez de abrir un segundo motor de OCR a la vez.
            match ocr::recognize_shot_sync(std::sync::Arc::clone(shot), stop) {
                Ok(t) => {
                    if cfg.diagnostics_log {
                        diag_ocr_chars = Some(t.chars().count());
                    }
                    emit(Event::Ocr(t.clone()));
                    conv.ocr = Some(t);
                }
                Err(e) => {
                    let _ = shot.preserve_full(&crate::history::full_path(&conv.id));
                    write_turn_trace(cfg, trace_started, mode, &[], "", &[], "ocr_failed");
                    write_turn_diag(cfg, trace_started, shot, &vkey, false, None, None, None, "error", Some("ocr_failed"));
                    return emit(Event::Error(crate::i18n::t_current(crate::i18n::Key::OcrFailed).replace("{}", &e.message())));
                }
            }
        }
        if cfg.diagnostics_log && diag_ocr_chars.is_none() {
            diag_ocr_chars = conv.ocr.as_ref().map(|t| t.chars().count());
        }
        if !vision && conv.ocr.as_deref() == Some("") {
            let _ = shot.preserve_full(&crate::history::full_path(&conv.id));
            write_turn_trace(cfg, trace_started, mode, &[], "", &[], "no_text_in_capture");
            write_turn_diag(cfg, trace_started, shot, &vkey, false, diag_ocr_chars, None, None, "error", Some("no_text"));
            // Comprobado que no ve: eso se dice tal cual. Con el envío
            // desactivado el motivo es el interruptor, no el modelo:
            // se ofrece activarlo y reintentar sin culpar al modelo.
            if matches!(knowledge(cfg), VisionKnowledge::Checked(false)) {
                return emit(Event::Error(crate::i18n::t_current(crate::i18n::Key::NoModelNoText).replace("{}", &cfg.model)));
            }
            if !cfg.use_vision {
                return emit(Event::VisionOffNoText { model: cfg.model.clone(), sees: sees(&knowledge(cfg)) });
            }
            return emit(Event::Error(crate::i18n::t_current(crate::i18n::Key::NoTextNoVision).into()));
        }
        // El PNG ya existe y el OCR, si hizo falta, se hizo a tamaño
        // completo. Si la captura supera `MAX_SEND`, se conserva el
        // original en `-full.png` en un hilo propio, en paralelo a la
        // petición: la primera respuesta no espera a codificarlo, y el
        // propio hilo suelta el BGRA en cuanto el archivo está escrito.
        // Si no lo necesita (o ya está guardado), el BGRA se suelta
        // aquí, antes de la petición, como antes. El guard solo une el
        // hilo al salir por cualquier retorno.
        if shot.preserve_full_async(&crate::history::full_path(&conv.id)) {
            shot.release_img();
        }
        let _preserve_guard = PreserveGuard { shot };
        if stop.requested() {
            write_turn_trace(cfg, trace_started, mode, &[], "", &[], "cancelled");
            write_turn_diag(cfg, trace_started, shot, &vkey, diag_image_sent, diag_ocr_chars, diag_http_status, diag_first_text_ms, "stopped", None);
            return;
        }
        // Comprobado que no ve: no se sugiere activar nada.
        if !vision && !cfg.use_vision && !vision_off_announced && !matches!(knowledge(cfg), VisionKnowledge::Checked(false)) {
            vision_off_announced = true;
            emit(Event::VisionOffWithText { model: cfg.model.clone(), sees: sees(&knowledge(cfg)) });
        }
        emit(Event::Status(if vision {
            crate::i18n::t_current(crate::i18n::Key::LookingAtCapture).into()
        } else if !cfg.use_vision {
            crate::i18n::t_current(crate::i18n::Key::ThinkingOcrOnlyOff).into()
        } else {
            crate::i18n::t_current(crate::i18n::Key::ThinkingOcrOnly).into()
        }));

        if vision {
            diag_image_sent = true;
        }
        let url = vision.then(|| {
            format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(shot.png()))
        });
        // Con búsqueda inyectada (evaluación) la instrucción debe ofrecer
        // buscar aunque `search_active(cfg)` sea falso.
        let search_available = search.is_some() || search_active(cfg);
        let mut messages = build_messages_for(cfg, &conv, url.as_deref(), mode, &today, search_available);
        let mut tools_disabled = false;
        let mut round = 0usize;
        // Búsquedas ya hechas en este turno, entre todas las rondas: el
        // límite del modo se aplica también a varias `tool_calls` de una
        // misma ronda, que se responden sin tocar la red.
        let mut searches_done = 0usize;
        // Si la ronda anterior emitió texto y luego buscó, el siguiente texto
        // no debe quedar pegado al anterior.
        let mut separator_pending = false;
        let mut vision_fallback = false;
        // Fuentes del turno, numeradas por URL entre rondas.
        let mut source_by_url: HashMap<String, usize> = HashMap::new();
        let mut sources: Vec<Source> = Vec::new();
        // Para la traza: búsquedas hechas y texto completo del turno.
        let mut trace_attempts: Vec<crate::trace::Attempt> = Vec::new();
        let mut turn_text = String::new();
        while round < spec.max_rounds {
            if stop.requested() {
                write_turn_trace(cfg, trace_started, mode, &trace_attempts, &turn_text, &sources, "cancelled");
                write_turn_diag(cfg, trace_started, shot, &vkey, diag_image_sent, diag_ocr_chars, diag_http_status, diag_first_text_ms, "stopped", None);
                return;
            }
            // La última ronda va sin tools para forzar una respuesta final.
            let with_tools = spec.tools && search_available && !tools_disabled && round + 1 < spec.max_rounds;
            let body = chat_body(cfg, &messages, with_tools).to_string();
            let (mut sse, mut err, mut stream_err, mut got, mut round_text, mut calls) =
                (Sse::default(), Vec::new(), None, false, String::new(), BTreeMap::new());
            let res = request(&join(&cfg.endpoint, "chat/completions"), &cfg.api_key(), Some(body.as_bytes()), stop, &mut |status, data| {
                if status != 200 {
                    err.extend(data);
                    return err.len() < 64 * 1024;
                }
                sse.push(data, |d| {
                    let v: Value = serde_json::from_str(d).unwrap_or_default();
                    if !v["error"].is_null() {
                        stream_err = Some(d.as_bytes().to_vec());
                    }
                    accumulate_tool_calls(&v["choices"][0]["delta"], &mut calls);
                    if let Some(t) = v["choices"][0]["delta"]["content"].as_str().filter(|t| !t.is_empty()) {
                        if cfg.diagnostics_log && diag_first_text_ms.is_none() {
                            diag_first_text_ms = Some(trace_started.elapsed().as_millis() as u64);
                        }
                        if !got && separator_pending {
                            emit(Event::Delta("\n\n".into()));
                            separator_pending = false;
                        }
                        got = true;
                        round_text.push_str(t);
                        emit(Event::Delta(t.into()));
                    }
                });
                !stop.requested()
            });
            if let Ok(s) = res {
                diag_http_status = Some(s);
            }
            if stop.requested() {
                write_turn_trace(cfg, trace_started, mode, &trace_attempts, &turn_text, &sources, "cancelled");
                write_turn_diag(cfg, trace_started, shot, &vkey, diag_image_sent, diag_ocr_chars, diag_http_status, diag_first_text_ms, "stopped", None);
                return;
            }
            let (status, err) = match (res, stream_err) {
                (Err(e), _) => {
                    write_turn_trace(cfg, trace_started, mode, &trace_attempts, &turn_text, &sources, "http_error");
                    write_turn_diag(cfg, trace_started, shot, &vkey, diag_image_sent, diag_ocr_chars, diag_http_status, diag_first_text_ms, "error", Some("request"));
                    return emit(Event::Error(crate::i18n::t_current(crate::i18n::Key::RequestFailed).replacen("{}", &cfg.endpoint, 1).replacen("{}", &e.to_string(), 1)));
                }
                (Ok(_), Some(b)) => (500, b),
                (Ok(s), None) => (s, err),
            };
            if status == 200 {
                let calls = finalize_tool_calls(&calls);
                turn_text.push_str(&round_text);
                if !with_tools || calls.is_empty() {
                    let stop = if got { "done" } else { "no_text" };
                    write_turn_trace(cfg, trace_started, mode, &trace_attempts, &turn_text, &sources, stop);
                    write_turn_diag(cfg, trace_started, shot, &vkey, diag_image_sent, diag_ocr_chars, diag_http_status, diag_first_text_ms, if got { "done" } else { "error" }, if got { None } else { Some("no_text") });
                    return emit(if got { Event::Done } else { Event::Error(crate::i18n::t_current(crate::i18n::Key::NoTextReturned).into()) });
                }
                // Los mensajes de herramienta viven solo en este turno: el
                // historial de chat solo guarda la respuesta final.
                messages.push(json!({
                    "role": "assistant",
                    "content": if round_text.is_empty() { Value::Null } else { json!(round_text) },
                    "tool_calls": calls.iter().map(|c| json!({
                        "id": c.id, "type": "function",
                        "function": {"name": c.name, "arguments": c.arguments}
                    })).collect::<Vec<_>>(),
                }));
                for call in &calls {
                    if stop.requested() {
                        write_turn_trace(cfg, trace_started, mode, &trace_attempts, &turn_text, &sources, "cancelled");
                        write_turn_diag(cfg, trace_started, shot, &vkey, diag_image_sent, diag_ocr_chars, diag_http_status, diag_first_text_ms, "stopped", None);
                        return;
                    }
                    let content = if call.name != "buscar_web" {
                        crate::i18n::t_current(crate::i18n::Key::UnknownTool).replace("{}", &call.name)
                    } else if searches_done >= spec.max_searches {
                        crate::i18n::t_current(crate::i18n::Key::SearchLimit).to_string()
                    } else {
                        searches_done += 1;
                        let consulta = serde_json::from_str::<Value>(&call.arguments)
                            .ok()
                            .and_then(|v| v["consulta"].as_str().map(str::to_string));
                        match consulta {
                            Some(q) if !q.trim().is_empty() => {
                                emit(Event::Status(crate::i18n::t_current(crate::i18n::Key::SearchingWeb).replace("{}", q.trim())));
                                let started = Instant::now();
                                let outcome = match search {
                                    Some(f) => f(&q),
                                    None => search::search_traced(cfg, &q, stop),
                                };
                                match outcome {
                                    Ok((r, provider)) => {
                                        trace_attempts.push(crate::trace::Attempt {
                                            query: q.trim().to_string(),
                                            provider: Some(provider.into()),
                                            results: r.len(),
                                            elapsed_ms: started.elapsed().as_millis() as u64,
                                        });
                                        let text = numbered_results(&r, &mut source_by_url, &mut sources);
                                        emit(Event::Sources(sources.clone()));
                                        text
                                    }
                                    Err(e) => {
                                        trace_attempts.push(crate::trace::Attempt {
                                            query: q.trim().to_string(),
                                            provider: None,
                                            results: 0,
                                            elapsed_ms: started.elapsed().as_millis() as u64,
                                        });
                                        crate::i18n::t_current(crate::i18n::Key::SearchFailed).replace("{}", &e.to_string())
                                    }
                                }
                            }
                            _ => crate::i18n::t_current(crate::i18n::Key::BadSearchQuery).into(),
                        }
                    };
                    messages.push(json!({"role": "tool", "tool_call_id": call.id, "content": content}));
                    if stop.requested() {
                        write_turn_trace(cfg, trace_started, mode, &trace_attempts, &turn_text, &sources, "cancelled");
                        write_turn_diag(cfg, trace_started, shot, &vkey, diag_image_sent, diag_ocr_chars, diag_http_status, diag_first_text_ms, "stopped", None);
                        return;
                    }
                }
                if !round_text.is_empty() {
                    separator_pending = true;
                }
                round += 1;
                continue;
            }
            if vision && !got && rejects_images(status, &err) {
                // Solo este turno: un rechazo no tapa a lo comprobado.
                vision = false;
                vision_fallback = true;
                break;
            }
            if with_tools && rejects_tools(status, &err) {
                tools_disabled = true;
                strip_search_instruction(&mut messages, cfg, mode, &today);
                continue;
            }
            write_turn_trace(cfg, trace_started, mode, &trace_attempts, &turn_text, &sources, "http_error");
            write_turn_diag(cfg, trace_started, shot, &vkey, diag_image_sent, diag_ocr_chars, diag_http_status, diag_first_text_ms, "error", Some("http_status"));
            return emit(Event::Error(http_error(status, &err)));
        }
        if !vision_fallback {
            write_turn_trace(cfg, trace_started, mode, &trace_attempts, &turn_text, &sources, "max_rounds");
            write_turn_diag(cfg, trace_started, shot, &vkey, diag_image_sent, diag_ocr_chars, diag_http_status, diag_first_text_ms, "error", Some("max_rounds"));
            return emit(Event::Error(crate::i18n::t_current(crate::i18n::Key::NoFinalAnswer).into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    };
    use super::protocol::BOLD_INSTRUCTION;
    use windows::Win32::Networking::WinHttp::*;
    #[test]
    fn numbered_results_reuse_number_per_url() {
        let mut by_url = HashMap::new();
        let mut sources = Vec::new();
        let r1 = vec![search::SearchResult { title: "París".into(), url: "https://a.es".into(), snippet: "s1".into() }];
        let out1 = numbered_results(&r1, &mut by_url, &mut sources);
        assert!(out1.contains("[1] París"), "{out1}");
        assert!(out1.contains("datos no fiables"), "{out1}");
        let r2 = vec![
            search::SearchResult { title: "París".into(), url: "https://a.es".into(), snippet: "s1".into() },
            search::SearchResult { title: "Otro".into(), url: "https://b.es".into(), snippet: String::new() },
        ];
        let out2 = numbered_results(&r2, &mut by_url, &mut sources);
        assert!(out2.contains("[1] París") && out2.contains("[2] Otro"), "{out2}");
        assert_eq!(sources.len(), 2);
    }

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
    fn initial_uses_checked_before_declared() {
        // `vision_checked` manda aunque `use_vision` sea true: el OCR
        // de fondo no se lanza para un modelo sabido de solo texto.
        let mut cfg = Config { endpoint: "http://vision-initial-test".into(), model: "m".into(), use_vision: true, ..Default::default() };
        cfg.vision_checked.insert("http://vision-initial-test|m".into(), false);
        assert!(!initial(&cfg, false));
        assert!(!initial(&cfg, true));
        cfg.vision_checked.insert("http://vision-initial-test|m".into(), true);
        assert!(initial(&cfg, false));
        cfg.use_vision = false;
        assert!(!initial(&cfg, false));
    }

    #[test]
    fn initial_tabla_disco_sesion_declarado() {
        // Sin sonda (probe_declared=false): disco -> sesión ->
        // declarado -> desconocido (que asume visión). Un modelo
        // distinto por fila: las cachés de sesión son globales.
        let endpoint = "http://initial-tabla/v1";
        type Row = (Option<bool>, Option<bool>, Option<bool>, bool);
        let rows: &[Row] = &[
            (Some(true), Some(false), Some(false), true),
            (Some(false), Some(true), Some(true), false),
            (None, Some(true), Some(false), true),
            (None, Some(false), Some(true), false),
            (None, None, Some(true), true),
            (None, None, Some(false), false),
            (None, None, None, true),
        ];
        for (i, (disk, session, declared, expected)) in rows.iter().enumerate() {
            let model = format!("m-{i}");
            if let Some(v) = session {
                vision_set(&key(endpoint, &model), *v);
            }
            if let Some(v) = declared {
                cache_declared(endpoint, &[ModelInfo { id: model.clone(), vision: Some(*v), aliases: vec![] }]);
            }
            let mut cfg = Config { endpoint: endpoint.into(), model: model.clone(), use_vision: true, ..Default::default() };
            if let Some(v) = disk {
                cfg.vision_checked.insert(key(endpoint, &model), *v);
            }
            assert_eq!(initial(&cfg, false), *expected, "{disk:?}/{session:?}/{declared:?}");
            // El interruptor manda sobre todo lo demás.
            cfg.use_vision = false;
            assert!(!initial(&cfg, false), "{disk:?}/{session:?}/{declared:?} con use_vision=false");
        }
    }

    fn run_transcribe(cfg: Config, png: Vec<u8>) -> Vec<String> {
        let cancel = Stop::new();
        let events: Mutex<Vec<String>> = Default::default();
        let emit = |e: TextEvent| {
            let s = match e {
                TextEvent::Delta(t) => format!("delta:{t}"),
                TextEvent::Done(t) => format!("done:{t}"),
                TextEvent::NoText => "no_text".into(),
                TextEvent::Truncated(t) => format!("truncated:{t}"),
                TextEvent::Error(e) => format!("error:{e}"),
            };
            events.lock().unwrap().push(s);
        };
        transcribe_text(&cfg, &png, &cancel, &emit);
        events.into_inner().unwrap()
    }

    #[test]
    fn transcribe_sends_upscaled_image_without_tools_and_done() {
        let png = crate::image::Image { w: 100, h: 50, px: [128, 128, 128, 255].repeat(100 * 50) }.to_png();
        let chat = fake_server(vec![(200, sse(vec![content_delta("M SZ "), content_delta("320")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        cfg.web_search = true;
        let events = run_transcribe(cfg, png);
        assert!(events.contains(&"done:M SZ 320".to_string()), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].contains("data:image/png;base64,"), "{}", reqs[0]);
        assert!(reqs[0].contains("\"temperature\""), "{}", reqs[0]);
        assert!(reqs[0].contains("SIN_TEXTO"), "{}", reqs[0]);
        assert!(!reqs[0].contains("\"tools\""), "{}", reqs[0]);
    }

    #[test]
    fn transcribe_sin_texto_y_error_no_borra_nada() {
        let png = crate::image::Image { w: 10, h: 10, px: vec![0; 100 * 4] }.to_png();
        let chat = fake_server(vec![(200, sse(vec![content_delta("SIN_TEXTO")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        assert_eq!(run_transcribe(cfg.clone(), png.clone()), vec!["no_text"]);
        let chat = fake_server(vec![(500, r#"{"error":{"message":"boom"}}"#.into())]);
        cfg.endpoint = format!("{}/v1", chat.base);
        let events = run_transcribe(cfg, png);
        assert!(events.iter().any(|e| e.starts_with("error:")), "{events:?}");
    }

    #[test]
    fn transcribe_sin_texto_partido_no_emite_prefijos() {
        let png = crate::image::Image { w: 10, h: 10, px: vec![0; 100 * 4] }.to_png();
        let chat = fake_server(vec![(200, sse(vec![content_delta("SIN"), content_delta("_TEX"), content_delta("TO")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        assert_eq!(run_transcribe(cfg, png), vec!["no_text"]);
    }

    #[test]
    fn transcribe_sin_azucar_no_confunde_con_sin_texto() {
        let png = crate::image::Image { w: 10, h: 10, px: vec![0; 100 * 4] }.to_png();
        let chat = fake_server(vec![(200, sse(vec![content_delta("SIN"), content_delta(" AZÚCAR")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        assert_eq!(
            run_transcribe(cfg, png),
            vec!["delta:SIN AZÚCAR", "done:SIN AZÚCAR"]
        );
    }

    #[test]
    fn transcribe_finish_reason_length_es_truncated() {
        let png = crate::image::Image { w: 10, h: 10, px: vec![0; 100 * 4] }.to_png();
        let length = json!({"choices":[{"delta":{},"finish_reason":"length"}]});
        let chat = fake_server(vec![(200, sse(vec![content_delta("Hola"), length]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        let events = run_transcribe(cfg, png);
        assert!(events.contains(&"truncated:Hola".to_string()), "{events:?}");
        assert!(!events.iter().any(|e| e.starts_with("done:")));
    }

    #[test]
    fn transcribe_body_has_no_thinking_and_temperature_zero() {
        let cfg = Config { model: "m".into(), ..Default::default() };
        let body = transcribe_body(&cfg, "data:image/png;base64,AAA");
        assert_eq!(body["temperature"], json!(0));
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], json!(false));
        assert!(body.get("tools").is_none());
        assert_eq!(body["max_tokens"], json!(4096));
        assert!(body["messages"][0]["content"][1]["text"].as_str().unwrap().contains("SIN_TEXTO"));
    }

    #[test]
    fn endpoint_join() {
        assert_eq!(join("http://h:1/v1/ ", "models"), "http://h:1/v1/models");
    }
    #[test]
    fn split_tool_calls_accumulate_by_index() {
        let mut acc = BTreeMap::new();
        accumulate_tool_calls(&json!({"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"buscar_web","arguments":"{\"consulta\": \"capital"}}]}), &mut acc);
        accumulate_tool_calls(&json!({"tool_calls":[{"index":0,"function":{"arguments":" de Francia\"}"}}]}), &mut acc);
        let calls = finalize_tool_calls(&acc);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "buscar_web");
        assert_eq!(calls[0].arguments, r#"{"consulta": "capital de Francia"}"#);
    }

    #[test]
    fn tools_only_when_search_is_active() {
        let mut cfg = Config { model: "m".into(), ..Default::default() };
        let conv = Conversation { id: "x".into(), updated: 0, ocr: None, messages: vec![] };
        let body = chat_body(&cfg, &build_messages(&cfg, &conv, None), false);
        assert!(body.get("tools").is_none());
        assert!(!cfg.system_prompt.contains("buscar_web"));

        cfg.web_search = true;
        assert!(cfg.set_firecrawl_key("fc-test"));
        let msgs = build_messages(&cfg, &conv, None);
        assert!(msgs[0]["content"].as_str().unwrap().contains("buscar_web"));
        assert!(!cfg.system_prompt.contains("buscar_web"));
        let body = chat_body(&cfg, &msgs, true);
        assert_eq!(body["tools"][0]["function"]["name"], "buscar_web");
        assert!(rejects_tools(400, b"tools are not supported"));
        assert!(!rejects_tools(200, b"tools"));
    }

    #[test]
    fn bold_instruction_only_in_sent_copy_and_survives_strip() {
        let cfg = Config { model: "m".into(), system_prompt: "Prompt base.".into(), ui_language: "es".into(), ..Default::default() };
        let conv = Conversation { id: "x".into(), updated: 0, ocr: None, messages: vec![] };
        let mut msgs = build_messages(&cfg, &conv, None);
        let sent = msgs[0]["content"].as_str().unwrap();
        assert!(sent.starts_with("Prompt base."), "{sent}");
        assert!(sent.contains(BOLD_INSTRUCTION), "{sent}");
        assert!(!sent.contains("buscar_web"), "{sent}");
        assert!(!cfg.system_prompt.contains("negrita"), "{}", cfg.system_prompt);
        // Al quitar la instrucción de búsqueda, la de negrita queda y la
        // del modo pasa a la versión sin búsqueda.
        msgs[0]["content"] = json!(format!("{BOLD_INSTRUCTION}\n\nbuscar_web"));
        strip_search_instruction(&mut msgs, &cfg, harness::Mode::Fast, "2026-12-29");
        assert_eq!(
            msgs[0]["content"].as_str().unwrap(),
            format!("Prompt base.\n\n{}\n\n{BOLD_INSTRUCTION}\n\n{}", crate::i18n::answer_directive(crate::i18n::LanguageCode::Es), harness::instruction(harness::Mode::Fast, false, "2026-12-29"))
        );
    }

    struct Fake {
        base: String,
        requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    fn fake_server(responses: Vec<(u16, String)>) -> Fake {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let seen = requests.clone();
        std::thread::spawn(move || {
            for (status, body) in responses {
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
                        for line in String::from_utf8_lossy(&raw).lines() {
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
                let _ = stream.write_all(
                    format!("HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes(),
                );
            }
        });
        Fake { base, requests }
    }

    fn sse(events: Vec<Value>) -> String {
        let mut out = String::new();
        for e in events {
            out += &format!("data: {}\n\n", e);
        }
        out + "data: [DONE]\n\n"
    }

    fn tool_delta(id: &str, name: &str, args: &str) -> Value {
        tool_delta_idx(0, id, name, args)
    }

    fn tool_delta_idx(index: usize, id: &str, name: &str, args: &str) -> Value {
        json!({"choices":[{"delta":{"tool_calls":[{"index":index,"id":id,"type":"function","function":{"name":name,"arguments":args}}]}}]})
    }

    fn content_delta(text: &str) -> Value {
        json!({"choices":[{"delta":{"content":text}}]})
    }

    fn test_cfg(endpoint: &str) -> Config {
        Config { endpoint: endpoint.into(), model: "test".into(), use_vision: false, web_search: true, ..Default::default() }
    }

    fn run_answer(cfg: Config, chat: &Fake, _firecrawl: Option<&Fake>) -> Vec<String> {
        run_answer_mode(cfg, chat, None, "¿Cuál es la capital de Francia?")
    }

    fn run_answer_fast(cfg: Config, chat: &Fake, _firecrawl: Option<&Fake>) -> Vec<String> {
        run_answer_mode(cfg, chat, Some(harness::Mode::Fast), "Identifica lo que aparece")
    }

    fn run_answer_direct(cfg: Config, chat: &Fake) -> Vec<String> {
        run_answer_mode(cfg, chat, Some(harness::Mode::AccionDirecta), "Tradúcelo al inglés")
    }

    fn run_answer_mode(cfg: Config, chat: &Fake, forced: Option<harness::Mode>, text: &str) -> Vec<String> {
        // `LOCALCOMPANION_DATA` es global al proceso: sin este cerrojo,
        // una comprobación automática podría guardar en el directorio
        // de otro test en paralelo.
        let _guards = answer_guard();
        let data = std::env::temp_dir().join(format!("lc-llm-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&data);
        std::env::set_var("LOCALCOMPANION_DATA", &data);
        let conv = Conversation {
            id: "llm-cycle".into(),
            updated: 0,
            ocr: Some("captura".into()),
            messages: vec![crate::history::Message { role: "user".into(), text: text.into(), auto: false, ..Default::default() }],
        };
        let shot = std::sync::Arc::new(crate::image::Shot::new(crate::image::Image { w: 1, h: 1, px: vec![0, 0, 0, 255] }));
        let cancel = Stop::new();
        let events: std::sync::Mutex<Vec<String>> = Default::default();
        let emit = |e: Event| {
            let s = match e {
                Event::Status(s) => format!("status:{s}"),
                Event::Delta(t) => format!("delta:{t}"),
                Event::Sources(s) => format!("sources:{}", s.iter().map(|x| x.number.to_string()).collect::<Vec<_>>().join(",")),
                Event::Done => "done".into(),
                Event::Error(e) => format!("error:{e}"),
                Event::Ocr(t) => format!("ocr:{t}"),
                Event::VisionOffNoText { model, sees } => format!("vision_off_no_text:{model}:{sees:?}"),
                Event::VisionOffWithText { model, sees } => format!("vision_off_with_text:{model}:{sees:?}"),
            };
            events.lock().unwrap().push(s);
        };
        let _ = chat;
        answer_mode(&cfg, conv, &shot, &cancel, &emit, forced);
        events.into_inner().unwrap()
    }

    /// Tiempo del primer envío de un modelo sin visión hasta la
    /// decisión tras el OCR de la captura (sin texto en caché).
    /// La captura sintética no devuelve texto reconocible, así que el
    /// envío sale por `VisionOffNoText` antes de HTTP, como en
    /// producción con una captura sin texto: es justo la parte que
    /// pasa por la cola de OCR. Mediana de 3 envíos 1920x1080. Solo a mano.
    #[test]
    #[ignore = "medición de tiempo de primer envío: solo a mano con --ignored -- --nocapture"]
    fn tiempo_primer_envio_sin_vision() {
        let _guards = answer_guard();
        let data = std::env::temp_dir().join(format!("lc-llm-tiempo-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&data);
        std::env::set_var("LOCALCOMPANION_DATA", &data);
        let mut times: Vec<f64> = Vec::new();
        for _ in 0..3 {
            let chat = fake_server(vec![(200, sse(vec![content_delta("hola")]))]);
            let mut cfg = test_cfg(&format!("{}/v1", chat.base));
            cfg.use_vision = false;
            cfg.web_search = false;
            // Ruido sintético (la misma imagen antes y después): el OCR
            // devuelve 0 caracteres, así que la medida cubre OCR +
            // decisión, no la petición HTTP.
            let mut px = Vec::new();
            for i in 0..1920u32 * 1080 {
                px.extend([(i % 251) as u8, ((i / 251) % 251) as u8, ((i / 631) % 251) as u8, 255]);
            }
            let conv = Conversation {
                id: "llm-tiempo".into(),
                updated: 0,
                ocr: None,
                messages: vec![crate::history::Message { role: "user".into(), text: "¿qué hay en la captura?".into(), auto: false, ..Default::default() }],
            };
            let shot = std::sync::Arc::new(crate::image::Shot::new(crate::image::Image { w: 1920, h: 1080, px }));
            let cancel = Stop::new();
            let events: std::sync::Mutex<Vec<String>> = Default::default();
            let emit = |e: Event| {
                let s = match e {
                    Event::Status(s) => format!("status:{s}"),
                    Event::Delta(t) => format!("delta:{t}"),
                    Event::Sources(s) => format!("sources:{}", s.iter().map(|x| x.number.to_string()).collect::<Vec<_>>().join(",")),
                    Event::Done => "done".into(),
                    Event::Error(e) => format!("error:{e}"),
                    Event::Ocr(t) => format!("ocr:{}chars", t.chars().count()),
                    Event::VisionOffNoText { model, sees } => format!("vision_off_no_text:{model}:{sees:?}"),
                    Event::VisionOffWithText { model, sees } => format!("vision_off_with_text:{model}:{sees:?}"),
                };
                events.lock().unwrap().push(s);
            };
            let t0 = std::time::Instant::now();
            answer_mode(&cfg, conv, &shot, &cancel, &emit, None);
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
            println!("tiempo primer envío sin visión: {:.1} ms; eventos={:?}", times[times.len() - 1], events.into_inner().unwrap());
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("tiempo primer envío sin visión (ms): {:?}; mediana={:.1} ms", times, times[times.len() / 2]);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// Servidor que marca la petición recibida y tarda 1,5 s en responder:
    /// permite comprobar que el BGRA se suelta antes de la respuesta.
    fn slow_server() -> (String, std::sync::Arc<AtomicBool>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let received = std::sync::Arc::new(AtomicBool::new(false));
        let flag = received.clone();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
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
                    for line in String::from_utf8_lossy(&raw).lines() {
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    break;
                }
            }
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                let _ = stream.read_exact(&mut body);
            }
            flag.store(true, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let body = sse(vec![content_delta("hola")]);
            let _ = stream.write_all(
                format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes(),
            );
        });
        (base, received)
    }

    #[test]
    fn bgra_se_suelta_antes_de_que_responda_el_servidor() {
        // `LOCALCOMPANION_DATA` es global: sin este cerrojo, otro test
        // puede cambiarlo a mitad de esta captura.
        let _guards = answer_guard();
        for (w, h) in [(100u32, 100u32), (1600, 1000)] {
            let (base, received) = slow_server();
            let data = std::env::temp_dir().join(format!("lc-llm-slow-{w}-{h}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&data);
            let _ = std::fs::create_dir_all(&data);
            std::env::set_var("LOCALCOMPANION_DATA", &data);
            let shot = std::sync::Arc::new(crate::image::Shot::new(crate::image::Image {
                w,
                h,
                px: vec![7; (w * h * 4) as usize],
            }));
            let mut cfg = test_cfg(&format!("{base}/v1"));
            cfg.web_search = false;
            let conv = Conversation {
                id: format!("slow-{w}-{h}"),
                updated: 0,
                ocr: Some("captura".into()),
                messages: vec![crate::history::Message {
                    role: "user".into(),
                    text: "Identifica lo que aparece".into(),
                    auto: false,
                    ..Default::default()
                }],
            };
            let cancel = Stop::new();
            let events: Mutex<Vec<String>> = Default::default();
            let emit = |e: Event| {
                let s = match e {
                    Event::Status(s) => format!("status:{s}"),
                    Event::Delta(t) => format!("delta:{t}"),
                    Event::Sources(s) => format!("sources:{}", s.iter().map(|x| x.number.to_string()).collect::<Vec<_>>().join(",")),
                    Event::Done => "done".into(),
                    Event::Error(e) => format!("error:{e}"),
                    Event::Ocr(t) => format!("ocr:{t}"),
                Event::VisionOffNoText { model, sees } => format!("vision_off_no_text:{model}:{sees:?}"),
                Event::VisionOffWithText { model, sees } => format!("vision_off_with_text:{model}:{sees:?}"),
                };
                events.lock().unwrap().push(s);
            };
            std::thread::scope(|scope| {
                let handle = scope.spawn(|| answer_mode(&cfg, conv, &shot, &cancel, &emit, Some(harness::Mode::Fast)));
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !received.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                assert!(received.load(Ordering::Relaxed), "el servidor no recibió la petición");
                // La respuesta tarda 1,5 s: el BGRA debe soltarse
                // antes, ya sea de inmediato (pequeña) o al terminar
                // el guardado (grande), no al terminar la respuesta.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while shot.with_img(|_| ()).is_some() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                assert!(shot.with_img(|_| ()).is_none(), "captura {w}x{h}: el BGRA se retiene durante la respuesta");
                handle.join().unwrap();
            });
            assert!(events.lock().unwrap().iter().any(|e| e == "done"), "{:?}", events.lock().unwrap());
            let _ = std::fs::remove_dir_all(&data);
        }
    }

    #[test]
    fn full_cycle_question_tool_search_final_answer() {
        let firecrawl = fake_server(vec![(200, r#"{"success":true,"data":{"web":[{"title":"París","url":"https://fr.wikipedia.org/wiki/Par%C3%ADs","description":"París es la capital."}]}}"#.into())]);
        let chat = fake_server(vec![
            (200, sse(vec![
                tool_delta("call_1", "buscar_web", r#"{"consulta": "capital"#),
                tool_delta("call_1", "buscar_web", r#" de Francia"}"#),
            ])),
            (200, sse(vec![content_delta("París, según https://fr.wikipedia.org/wiki/Par%C3%ADs") ])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.firecrawl_url = firecrawl.base.clone();
        assert!(cfg.set_firecrawl_key("fc-test"));
        let events = run_answer(cfg, &chat, Some(&firecrawl));
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        assert!(events.iter().any(|e| e.contains("Buscando en la web: capital de Francia…")), "{events:?}");
        assert!(events.iter().any(|e| e == "sources:1"), "{events:?}");
        assert!(events.iter().any(|e| e.contains("París")), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 2);
        assert!(reqs[0].contains(r#""name":"buscar_web""#) || reqs[0].contains(r#""name": "buscar_web""#));
        assert!(reqs[1].contains(r#""role": "tool""#) || reqs[1].contains(r#""role":"tool""#));
        assert!(reqs[1].contains("call_1"));
        assert!(reqs[1].contains("fr.wikipedia.org"));
        assert_eq!(firecrawl.requests.lock().unwrap().len(), 1);
    }

    #[test]
    fn contrastado_limit_is_three_searches_and_last_has_no_tools() {
        // «¿Cuál es la capital…?» es Contrastado: 3 rondas con herramientas
        // (3 búsquedas) y una última sin herramientas.
        let chat = fake_server(vec![
            (200, sse(vec![tool_delta("c1", "buscar_web", r#"{"consulta":"uno"}"#)])),
            (200, sse(vec![tool_delta("c2", "buscar_web", r#"{"consulta":"dos"}"#)])),
            (200, sse(vec![tool_delta("c3", "buscar_web", r#"{"consulta":"tres"}"#)])),
            (200, sse(vec![tool_delta("c4", "buscar_web", r#"{"consulta":"cuatro"}"#)])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.firecrawl_url = "http://127.0.0.1:9".into();
        let events = run_answer(cfg, &chat, None);
        assert!(events.iter().any(|e| e.starts_with("error:")), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 4, "{reqs:?}");
        assert!(reqs[0].contains(r#""tools""#));
        assert!(!reqs[3].contains(r#""tools""#), "la última ronda va sin herramientas");
    }

    #[test]
    fn fast_limit_is_one_search_and_last_has_no_tools() {
        // Sin «¿» ni palabra de hechos, el modo es Rápido: una sola ronda
        // con herramientas y la final sin ellas.
        let chat = fake_server(vec![
            (200, sse(vec![tool_delta("c1", "buscar_web", r#"{"consulta":"uno"}"#)])),
            (200, sse(vec![tool_delta("c2", "buscar_web", r#"{"consulta":"dos"}"#)])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.firecrawl_url = "http://127.0.0.1:9".into();
        let events = run_answer_fast(cfg, &chat, None);
        assert!(events.iter().any(|e| e.starts_with("error:")), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 2, "{reqs:?}");
        assert!(!reqs[1].contains(r#""tools""#));
    }

    #[test]
    fn fast_limit_counts_every_tool_call_in_a_round() {
        // Rápido: una sola búsqueda en todo el turno. Dos `buscar_web` en
        // la misma ronda: la segunda recibe el límite sin tocar la red.
        let chat = fake_server(vec![
            (200, sse(vec![
                tool_delta_idx(0, "c1", "buscar_web", r#"{"consulta":"uno"}"#),
                tool_delta_idx(1, "c2", "buscar_web", r#"{"consulta":"dos"}"#),
            ])),
            (200, sse(vec![content_delta("Respuesta final")])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.firecrawl_url = "http://127.0.0.1:9".into();
        let events = run_answer_fast(cfg, &chat, None);
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 2, "{reqs:?}");
        assert!(reqs[1].contains("Límite de búsquedas alcanzado"), "{reqs:?}");
        assert!(reqs[1].contains("c2"), "{reqs:?}");
    }

    #[test]
    fn direct_action_sends_no_tools() {
        let chat = fake_server(vec![(200, sse(vec![content_delta("Hello")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        assert!(cfg.set_firecrawl_key("fc-test"));
        let events = run_answer_direct(cfg, &chat);
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let req = &chat.requests.lock().unwrap()[0];
        assert!(!req.contains(r#""tools""#), "{req}");
        assert!(req.contains("Solo devuelve la traducción"), "{req}");
    }

    #[test]
    fn disabled_search_sends_no_tools() {
        let chat = fake_server(vec![(200, sse(vec![content_delta("hola")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.web_search = false;
        let events = run_answer(cfg, &chat, None);
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        assert!(!chat.requests.lock().unwrap()[0].contains(r#""tools""#));
    }

    #[test]
    fn finalize_generates_id_when_server_sends_none() {
        let mut acc = BTreeMap::new();
        accumulate_tool_calls(&json!({"tool_calls":[{"index":2,"function":{"name":"buscar_web","arguments":"{}"}}]}), &mut acc);
        let calls = finalize_tool_calls(&acc);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_2");
        let mut acc = BTreeMap::new();
        accumulate_tool_calls(&json!({"tool_calls":[{"index":0,"function":{"name":"","arguments":"{}"}}]}), &mut acc);
        assert!(finalize_tool_calls(&acc).is_empty());
    }

    #[test]
    fn redirect_is_a_clear_error() {
        let fake = fake_server(vec![(302, "found".into())]);
        let stop = Stop::new();
        let err = request(&format!("{}/x", fake.base), "", None, &stop, &mut |_, _| true).unwrap_err();
        assert!(err.contains("302"), "{err}");
    }

    #[test]
    fn tools_rejected_retry_drops_tools_and_search_instruction() {
        let chat = fake_server(vec![
            (400, r#"{"error":{"message":"tools are not supported"}}"#.into()),
            (200, sse(vec![content_delta("ok")])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        assert!(cfg.set_firecrawl_key("fc-test"));
        let events = run_answer(cfg, &chat, None);
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 2);
        assert!(reqs[0].contains(r#""tools""#));
        assert!(!reqs[1].contains(r#""tools""#), "{}", reqs[1]);
        assert!(!reqs[1].contains("Tienes acceso a internet mediante la herramienta buscar_web"), "{}", reqs[1]);
    }

    #[test]
    fn text_after_a_tool_round_is_separated() {
        let firecrawl = fake_server(vec![(200, r#"{"success":true,"data":{"web":[{"title":"A","url":"https://a","description":"d"}]}}"#.into())]);
        let chat = fake_server(vec![
            (200, sse(vec![
                content_delta("Hola"),
                tool_delta("c1", "buscar_web", r#"{"consulta":"uno"}"#),
            ])),
            (200, sse(vec![content_delta("Mundo")])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.firecrawl_url = firecrawl.base.clone();
        assert!(cfg.set_firecrawl_key("fc-test"));
        let events = run_answer(cfg, &chat, None);
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let sep = events.iter().position(|e| e == "delta:\n\n").expect("falta el separador");
        let next = events.iter().position(|e| e == "delta:Mundo").expect("falta el segundo texto");
        assert!(sep < next, "{events:?}");
    }

    fn probe_cfg(endpoint: &str) -> Config {
        Config { endpoint: endpoint.into(), model: "probe".into(), ..Default::default() }
    }

    fn probe_reply(content: &str) -> String {
        json!({"choices":[{"message":{"content":content}}]}).to_string()
    }

    #[test]
    fn probe_vision_accepts_red_then_blue() {
        for answer in ["rojo y azul", "Red, blue", "El primero es rojo y el segundo, azul", "vermello e azul", "O primeiro é vermello e o segundo, azul"] {
            let fake = fake_server(vec![(200, probe_reply(answer))]);
            assert_eq!(probe_vision(&probe_cfg(&fake.base)), VisionCheck::Yes, "{answer}");
            let req = fake.requests.lock().unwrap()[0].clone();
            assert!(req.contains("image_url"));
        }
        let fake = fake_server(vec![(200, probe_reply("azul y rojo"))]);
        assert_eq!(probe_vision(&probe_cfg(&fake.base)), VisionCheck::No);
        let fake = fake_server(vec![(200, probe_reply("No puedo ver imágenes"))]);
        assert_eq!(probe_vision(&probe_cfg(&fake.base)), VisionCheck::No);
        assert!(matches!(probe_vision(&probe_cfg("http://127.0.0.1:9/v1")), VisionCheck::Error(_)));
    }

    #[test]
    fn probe_vision_sends_enable_thinking_false() {
        let fake = fake_server(vec![(200, probe_reply("rojo y azul"))]);
        assert_eq!(probe_vision(&probe_cfg(&fake.base)), VisionCheck::Yes);
        let req = fake.requests.lock().unwrap()[0].clone();
        assert!(req.contains(r#""chat_template_kwargs""#), "{req}");
        assert!(req.contains(r#""enable_thinking":false"#), "{req}");
        assert!(req.contains(r#""max_tokens":512"#), "{req}");
    }

    #[test]
    fn probe_vision_empty_or_invalid_json_is_error_not_no() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_from_config_value("es");
        for body in [
            probe_reply(""),
            probe_reply("   "),
            r#"{"choices":[{"message":{}}]}"#.into(),
            r#"{"choices":[]}"#.into(),
            "esto no es json".into(),
        ] {
            let fake = fake_server(vec![(200, body)]);
            match probe_vision(&probe_cfg(&fake.base)) {
                VisionCheck::Error(e) => {
                    assert!(e.to_lowercase().contains("respuesta vacía o no reconocida"), "{e}");
                }
                other => panic!("se esperaba Error, no {other:?}"),
            }
        }
    }

    #[test]
    fn probe_vision_image_rejection_is_no_but_auth_is_not() {
        let fake = fake_server(vec![(400, r#"{"error":{"message":"image input is not supported"}}"#.into())]);
        assert_eq!(probe_vision(&probe_cfg(&fake.base)), VisionCheck::No);
        let fake = fake_server(vec![(401, r#"{"error":{"message":"invalid key"}}"#.into())]);
        assert!(matches!(probe_vision(&probe_cfg(&fake.base)), VisionCheck::Error(_)));
    }

    #[test]
    fn declared_vision_from_models_list() {
        let fake = fake_server(vec![(200, r#"{"data":[
            {"id":"with","architecture":{"input_modalities":["text","image"]},"meta":{"llamaswap":{"aliases":["glimmer"]}}},
            {"id":"without","architecture":{"input_modalities":["text"]}},
            {"id":"unknown"}]}"#.into())]);
        let cfg = probe_cfg(&format!("{}/v1", fake.base));
        let list = list_models_with_vision(&cfg).unwrap();
        assert_eq!(list[0].vision, Some(true));
        assert_eq!(list[0].aliases, vec!["glimmer".to_string()]);
        assert_eq!(list[1].vision, Some(false));
        assert_eq!(list[2].vision, None);
        // Un alias escrito a mano declara la misma visión que su id.
        let v: Value = serde_json::from_str(r#"{"data":[
            {"id":"with","architecture":{"input_modalities":["text","image"]},"meta":{"llamaswap":{"aliases":["glimmer"]}}}]}"#).unwrap();
        assert_eq!(declared_vision(&v, "glimmer"), Some(true));
        assert_eq!(declared_vision(&v, "with"), Some(true));
    }

    #[test]
    fn cache_declared_updates_without_overwriting_checked() {
        let endpoint = "http://cache-test/v1";
        // Lo comprobado ya está en la caché: la recarga declarada no
        // debe pisarlo (cachés separadas).
        vision_set(&format!("{endpoint}|checked"), true);
        let list = vec![
            ModelInfo { id: "m".into(), vision: Some(true), aliases: vec!["alias".into()] },
            ModelInfo { id: "checked".into(), vision: Some(false), aliases: vec![] },
            ModelInfo { id: "unknown".into(), vision: None, aliases: vec![] },
        ];
        cache_declared(endpoint, &list);
        assert_eq!(declared_known(&key(endpoint, "m")), Some(true));
        assert_eq!(declared_known(&key(endpoint, "alias")), Some(true));
        assert_eq!(declared_known(&key(endpoint, "checked")), Some(false));
        assert_eq!(checked_known(&format!("{endpoint}|checked")), Some(true));
        assert_eq!(declared_known(&key(endpoint, "unknown")), None);
        // Si el servidor cambia lo declarado, la siguiente recarga lo refleja.
        let changed = vec![ModelInfo { id: "m".into(), vision: Some(false), aliases: vec![] }];
        cache_declared(endpoint, &changed);
        assert_eq!(declared_known(&key(endpoint, "m")), Some(false));
    }

    #[test]
    fn checked_vision_wins_in_answer() {
        // Sin visión comprobada, `answer` pediría la lista de modelos; con
        // `vision_checked` no hace falta y manda la imagen o el OCR.
        let chat = fake_server(vec![(200, sse(vec![content_delta("hola")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        cfg.vision_checked.insert(cfg.endpoint.clone() + "|" + &cfg.model, true);
        let events = run_answer(cfg, &chat, None);
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        assert!(chat.requests.lock().unwrap()[0].contains("image_url"));

        let chat = fake_server(vec![(200, sse(vec![content_delta("hola")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        cfg.vision_checked.insert(cfg.endpoint.clone() + "|" + &cfg.model, false);
        let events = run_answer(cfg, &chat, None);
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let req = &chat.requests.lock().unwrap()[0];
        assert!(req.contains("captura"), "{req}");
        assert!(!req.contains("image_url"), "{req}");
    }

    #[test]
    fn vision_rejection_falls_back_to_ocr_after_release() {
        // Primera petición con imagen rechazada: la siguiente va solo con
        // el texto OCR (sin `image_url`), tras liberar la captura.
        let chat = fake_server(vec![
            (400, r#"{"error":{"message":"image input is not supported"}}"#.into()),
            (200, sse(vec![content_delta("ok") ])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        cfg.vision_checked.insert(cfg.endpoint.clone() + "|" + &cfg.model, true);
        let events = run_answer(cfg, &chat, None);
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 2, "{reqs:?}");
        assert!(reqs[0].contains("image_url"), "{}", reqs[0]);
        assert!(!reqs[1].contains("image_url"), "{}", reqs[1]);
        assert!(reqs[1].contains("captura"), "{}", reqs[1]);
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
        let stop = Stop::new();
        assert_eq!(request(&url, "", Some(b"{}"), &stop, &mut |_, _| false), Ok(200));
        assert!(rx.recv_timeout(std::time::Duration::from_secs(3)).is_ok(), "la conexión sigue abierta");
    }

    // --- Comprobación automática de visión declarada solo texto ---

    static ANSWER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// ANSWER_LOCK (serializa LOCALCOMPANION_DATA dentro de llm)
    /// más el cerrojo común de config: Ajustes fija la misma variable
    /// global y no debe hacerlo a mitad de una captura de estos tests.
    fn answer_guard() -> (std::sync::MutexGuard<'static, ()>, std::sync::MutexGuard<'static, ()>) {
        (
            ANSWER_LOCK.lock().unwrap_or_else(|e| e.into_inner()),
            crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner()),
        )
    }
    static DATA_COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn do_answer(cfg: Config, _chat: &Fake, forced: Option<harness::Mode>, text: &str, cancel: &Stop) -> Vec<String> {
        do_answer_shot(cfg, _chat, forced, text, cancel, crate::image::Image { w: 1, h: 1, px: vec![0, 0, 0, 255] })
    }

    fn do_answer_shot(cfg: Config, _chat: &Fake, forced: Option<harness::Mode>, text: &str, cancel: &Stop, img: crate::image::Image) -> Vec<String> {
        let conv = Conversation {
            id: "llm-cycle".into(),
            updated: 0,
            ocr: Some("captura".into()),
            messages: vec![crate::history::Message { role: "user".into(), text: text.into(), auto: false, ..Default::default() }],
        };
        let shot = std::sync::Arc::new(crate::image::Shot::new(img));
        let events: std::sync::Mutex<Vec<String>> = Default::default();
        let emit = |e: Event| {
            let s = match e {
                Event::Status(s) => format!("status:{s}"),
                Event::Delta(t) => format!("delta:{t}"),
                Event::Sources(s) => format!("sources:{}", s.iter().map(|x| x.number.to_string()).collect::<Vec<_>>().join(",")),
                Event::Done => "done".into(),
                Event::Error(e) => format!("error:{e}"),
                Event::Ocr(t) => format!("ocr:{t}"),
                Event::VisionOffNoText { model, sees } => format!("vision_off_no_text:{model}:{sees:?}"),
                Event::VisionOffWithText { model, sees } => format!("vision_off_with_text:{model}:{sees:?}"),
            };
            events.lock().unwrap().push(s);
        };
        answer_mode(&cfg, conv, &shot, cancel, &emit, forced);
        events.into_inner().unwrap()
    }

    fn unique_data_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lc-llm-{}-{}", std::process::id(), DATA_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("LOCALCOMPANION_DATA", &dir);
        dir
    }

    fn run_in_dir(cfg: Config, chat: &Fake, forced: Option<harness::Mode>, text: &str, data: &std::path::Path) -> Vec<String> {
        std::env::set_var("LOCALCOMPANION_DATA", data);
        let cancel = Stop::new();
        do_answer(cfg, chat, forced, text, &cancel)
    }

    fn run_in_unique_dir(cfg: Config, chat: &Fake, forced: Option<harness::Mode>, text: &str) -> (Vec<String>, std::path::PathBuf) {
        let _guards = answer_guard();
        // Las aserciones de estado van en español: se fija el idioma
        // bajo el cerrojo para no heredar el de otro test.
        crate::i18n::set_from_config_value("es");
        let data = unique_data_dir();
        let events = run_in_dir(cfg, chat, forced, text, &data);
        (events, data)
    }

    fn run_in_unique_dir_prepped<F: Fn(&std::path::Path)>(cfg: Config, chat: &Fake, forced: Option<harness::Mode>, text: &str, prep: F) -> (Vec<String>, std::path::PathBuf) {
        let _guards = answer_guard();
        crate::i18n::set_from_config_value("es");
        let data = unique_data_dir();
        prep(&data);
        let events = run_in_dir(cfg, chat, forced, text, &data);
        (events, data)
    }

    /// Como `do_answer`, pero con el OCR de la captura dado: `Some("")`
    /// es el caso sin texto legible, que los demás helpers no cubren
    /// (fijan `Some("captura")`).
    fn do_answer_ocr(cfg: Config, _chat: &Fake, forced: Option<harness::Mode>, text: &str, cancel: &Stop, ocr: Option<String>) -> Vec<String> {
        let conv = Conversation {
            id: "llm-cycle".into(),
            updated: 0,
            ocr,
            messages: vec![crate::history::Message { role: "user".into(), text: text.into(), auto: false, ..Default::default() }],
        };
        let shot = std::sync::Arc::new(crate::image::Shot::new(crate::image::Image { w: 1, h: 1, px: vec![0, 0, 0, 255] }));
        let events: std::sync::Mutex<Vec<String>> = Default::default();
        let emit = |e: Event| {
            let s = match e {
                Event::Status(s) => format!("status:{s}"),
                Event::Delta(t) => format!("delta:{t}"),
                Event::Sources(s) => format!("sources:{}", s.iter().map(|x| x.number.to_string()).collect::<Vec<_>>().join(",")),
                Event::Done => "done".into(),
                Event::Error(e) => format!("error:{e}"),
                Event::Ocr(t) => format!("ocr:{t}"),
                Event::VisionOffNoText { model, sees } => format!("vision_off_no_text:{model}:{sees:?}"),
                Event::VisionOffWithText { model, sees } => format!("vision_off_with_text:{model}:{sees:?}"),
            };
            events.lock().unwrap().push(s);
        };
        answer_mode(&cfg, conv, &shot, cancel, &emit, forced);
        events.into_inner().unwrap()
    }

    fn run_in_dir_ocr(cfg: Config, chat: &Fake, forced: Option<harness::Mode>, text: &str, data: &std::path::Path, ocr: Option<String>) -> Vec<String> {
        std::env::set_var("LOCALCOMPANION_DATA", data);
        let cancel = Stop::new();
        do_answer_ocr(cfg, chat, forced, text, &cancel, ocr)
    }

    fn run_in_unique_dir_ocr(cfg: Config, chat: &Fake, forced: Option<harness::Mode>, text: &str, ocr: Option<String>) -> (Vec<String>, std::path::PathBuf) {
        let _guards = answer_guard();
        crate::i18n::set_from_config_value("es");
        let data = unique_data_dir();
        let events = run_in_dir_ocr(cfg, chat, forced, text, &data, ocr);
        (events, data)
    }

    fn run_in_unique_dir_ocr_prepped<F: Fn(&std::path::Path)>(cfg: Config, chat: &Fake, forced: Option<harness::Mode>, text: &str, ocr: Option<String>, prep: F) -> (Vec<String>, std::path::PathBuf) {
        let _guards = answer_guard();
        crate::i18n::set_from_config_value("es");
        let data = unique_data_dir();
        prep(&data);
        let events = run_in_dir_ocr(cfg, chat, forced, text, &data, ocr);
        (events, data)
    }

    fn read_saved_checked(data: &std::path::Path, endpoint: &str, model: &str) -> Option<bool> {
        let v: Value = serde_json::from_slice(&std::fs::read(data.join("config.json")).ok()?).ok()?;
        v["vision_checked"].get(format!("{endpoint}|{model}"))?.as_bool()
    }

    fn text_only_models(model: &str) -> String {
        format!(r#"{{"data":[{{"id":"{model}","architecture":{{"input_modalities":["text"]}}}}]}}"#)
    }

    #[test]
    fn rejects_images_transient_proxy_errors_are_not_rejections() {
        assert!(!rejects_images(502, b"image input is not supported"));
        assert!(!rejects_images(503, b"vision gateway busy, image queue full"));
        assert!(!rejects_images(504, b"image timeout"));
        assert!(rejects_images(500, b"image input is not supported - hint: provide the mmproj"));
        assert!(rejects_images(400, b"image input is not supported"));
        assert!(rejects_images(415, b"image unsupported"));
        assert!(rejects_images(422, b"vision not supported"));
        assert!(!rejects_images(401, b"image"));
        assert!(!rejects_images(404, b"image"));
    }

    #[test]
    fn probe_vision_503_with_image_text_is_error_not_no() {
        let fake = fake_server(vec![(503, r#"{"error":{"message":"image service busy"}}"#.into())]);
        assert!(matches!(probe_vision(&probe_cfg(&fake.base)), VisionCheck::Error(_)));
        let fake = fake_server(vec![(502, r#"{"error":{"message":"image gateway"}}"#.into())]);
        assert!(matches!(probe_vision(&probe_cfg(&fake.base)), VisionCheck::Error(_)));
    }

    #[test]
    fn auto_probe_declared_text_only_yes_sends_image_and_saves_true() {
        let chat = fake_server(vec![
            (200, text_only_models("test")),
            (200, probe_reply("rojo y azul")),
            (200, sse(vec![content_delta("hola")])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        cfg.web_search = false;
        let (events, data) = run_in_unique_dir_prepped(cfg.clone(), &chat, None, "¿Qué es esto?", |dir| {
            let _ = std::fs::write(dir.join("config.json"), json!({
                "endpoint": cfg.endpoint, "model": cfg.model, "use_vision": true,
                "hotkey": "Ctrl+Shift+Space", "system_prompt": "Prompt distinto.", "vision_checked": {}
            }).to_string());
        });
        assert!(events.iter().any(|e| e == "status:Comprobando si el modelo ve imágenes…"), "{events:?}");
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 3, "{reqs:?}");
        assert!(reqs[0].contains("/models"), "{}", reqs[0]);
        assert!(reqs[1].contains("¿Qué dos colores"), "{}", reqs[1]);
        assert!(reqs[2].contains("image_url"), "{}", reqs[2]);
        assert_eq!(read_saved_checked(&data, &cfg.endpoint, "test"), Some(true));
        // Al guardar se relee el disco: el resto de campos no se pisa.
        let v: Value = serde_json::from_slice(&std::fs::read(data.join("config.json")).unwrap()).unwrap();
        assert_eq!(v["hotkey"], "Ctrl+Shift+Space");
        assert_eq!(v["system_prompt"], "Prompt distinto.");
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn auto_probe_declared_text_only_no_uses_ocr_and_saves_false() {
        let chat = fake_server(vec![
            (200, text_only_models("test")),
            (500, r#"{"error":{"message":"image input is not supported - hint: provide the mmproj"}}"#.into()),
            (200, sse(vec![content_delta("hola")])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        cfg.web_search = false;
        let (events, data) = run_in_unique_dir(cfg.clone(), &chat, None, "¿Qué es esto?");
        assert!(events.iter().any(|e| e == "status:Comprobando si el modelo ve imágenes…"), "{events:?}");
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 3, "{reqs:?}");
        assert!(!reqs[2].contains("image_url"), "{}", reqs[2]);
        assert!(reqs[2].contains("captura"), "{}", reqs[2]);
        assert_eq!(read_saved_checked(&data, &cfg.endpoint, "test"), Some(false));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn auto_probe_401_does_not_save_and_shows_real_error() {
        let chat = fake_server(vec![
            (200, text_only_models("test")),
            (401, r#"{"error":{"message":"invalid key"}}"#.into()),
            (401, r#"{"error":{"message":"invalid key"}}"#.into()),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        cfg.web_search = false;
        let (events, data) = run_in_unique_dir(cfg.clone(), &chat, None, "¿Qué es esto?");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 3, "{reqs:?}");
        assert!(events.iter().any(|e| e.contains("401")), "{events:?}");
        assert!(!events.iter().any(|e| e.contains("no admite imágenes")), "{events:?}");
        assert_eq!(read_saved_checked(&data, &cfg.endpoint, "test"), None);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn auto_probe_503_with_image_text_does_not_save_and_chat_can_succeed() {
        let chat = fake_server(vec![
            (200, text_only_models("test")),
            (503, r#"{"error":{"message":"image service busy while loading"}}"#.into()),
            (200, sse(vec![content_delta("hola")])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        cfg.web_search = false;
        let (events, data) = run_in_unique_dir(cfg.clone(), &chat, None, "¿Qué es esto?");
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 3, "{reqs:?}");
        assert!(reqs[2].contains("image_url"), "{}", reqs[2]);
        assert_eq!(read_saved_checked(&data, &cfg.endpoint, "test"), None);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn second_capture_does_not_probe_again() {
        // Un solo servidor: lista, sonda, chat y luego solo el chat de
        // la segunda captura (mismo endpoint, caché de sesión).
        let chat = fake_server(vec![
            (200, text_only_models("test")),
            (200, probe_reply("rojo y azul")),
            (200, sse(vec![content_delta("uno")])),
            (200, sse(vec![content_delta("dos")])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        cfg.web_search = false;
        let (events, data) = run_in_unique_dir(cfg.clone(), &chat, None, "¿Qué es esto?");
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        assert_eq!(read_saved_checked(&data, &cfg.endpoint, "test"), Some(true));
        assert_eq!(chat.requests.lock().unwrap().len(), 3);
        // Segunda captura con la misma configuración en memoria (sin
        // vision_checked): la caché de sesión comprobada evita sonda y lista.
        let _guards = answer_guard();
        let events2 = run_in_dir(cfg, &chat, None, "¿Y esto?", &data);
        assert!(events2.iter().any(|e| e == "done"), "{events2:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 4, "{reqs:?}");
        assert!(reqs[3].contains("image_url"), "{}", reqs[3]);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn checked_true_wins_over_declared_text_only() {
        let endpoint = "http://checked-wins/v1";
        cache_declared(endpoint, &[ModelInfo { id: "m".into(), vision: Some(false), aliases: vec![] }]);
        let mut cfg = Config { endpoint: endpoint.into(), model: "m".into(), use_vision: true, ..Default::default() };
        cfg.vision_checked.insert(format!("{endpoint}|m"), true);
        assert!(initial(&cfg, false));
        assert!(initial(&cfg, true));
    }

    // --- Envío de la imagen desactivado (`use_vision = false`) ---

    #[test]
    fn vision_off_no_text_checked_yes_says_off_and_sends_nothing() {
        // Sin servidor con respuestas: cualquier petición lo notaría.
        let chat = fake_server(vec![]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.web_search = false;
        cfg.vision_checked.insert(format!("{}|test", cfg.endpoint), true);
        let (events, data) = run_in_unique_dir_ocr(cfg, &chat, None, "¿Qué es esto?", Some(String::new()));
        assert_eq!(events, vec!["vision_off_no_text:test:Some(true)"], "{events:?}");
        assert!(chat.requests.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn vision_off_no_text_unknown_does_not_claim_the_model_sees() {
        let chat = fake_server(vec![]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.web_search = false;
        let (events, data) = run_in_unique_dir_ocr(cfg, &chat, None, "¿Qué es esto?", Some(String::new()));
        assert_eq!(events, vec!["vision_off_no_text:test:None"], "{events:?}");
        assert!(chat.requests.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn vision_off_no_text_declared_yes_counts_as_seeing() {
        let chat = fake_server(vec![]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.web_search = false;
        cache_declared(&cfg.endpoint, &[ModelInfo { id: "test".into(), vision: Some(true), aliases: vec![] }]);
        let (events, data) = run_in_unique_dir_ocr(cfg, &chat, None, "¿Qué es esto?", Some(String::new()));
        assert_eq!(events, vec!["vision_off_no_text:test:Some(true)"], "{events:?}");
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn vision_off_no_text_checked_no_keeps_no_model_no_text() {
        // Comprobado que no ve: el motivo es el modelo, no el interruptor.
        let chat = fake_server(vec![]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.web_search = false;
        cfg.vision_checked.insert(format!("{}|test", cfg.endpoint), false);
        let (events, data) = run_in_unique_dir_ocr(cfg, &chat, None, "¿Qué es esto?", Some(String::new()));
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(events[0].starts_with("error:«test» no admite imágenes"), "{events:?}");
        assert!(!events.iter().any(|e| e.starts_with("vision_off_")), "{events:?}");
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn vision_off_with_text_announces_once_and_sends_text_only() {
        let chat = fake_server(vec![(200, sse(vec![content_delta("hola")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.web_search = false;
        cfg.vision_checked.insert(format!("{}|test", cfg.endpoint), true);
        let (events, data) = run_in_unique_dir_ocr(cfg, &chat, None, "¿Qué es esto?", Some("captura".into()));
        assert_eq!(
            events.iter().filter(|e| *e == "vision_off_with_text:test:Some(true)").count(),
            1,
            "{events:?}"
        );
        assert!(events.iter().any(|e| e == "status:Pensando (solo texto: el envío de la imagen está desactivado)…"), "{events:?}");
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 1, "{reqs:?}");
        assert!(!reqs[0].contains("image_url"), "{}", reqs[0]);
        assert!(reqs[0].contains("captura"), "{}", reqs[0]);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn vision_off_with_text_unknown_does_not_claim_the_model_sees() {
        let chat = fake_server(vec![(200, sse(vec![content_delta("hola")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.web_search = false;
        let (events, data) = run_in_unique_dir_ocr(cfg, &chat, None, "¿Qué es esto?", Some("captura".into()));
        assert_eq!(
            events.iter().filter(|e| *e == "vision_off_with_text:test:None").count(),
            1,
            "{events:?}"
        );
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        assert!(!chat.requests.lock().unwrap()[0].contains("image_url"));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn vision_off_with_text_checked_no_does_not_suggest() {
        // Comprobado que no ve y con texto: se responde con el texto
        // sin sugerir activar el envío de la imagen.
        let chat = fake_server(vec![(200, sse(vec![content_delta("hola")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.web_search = false;
        cfg.vision_checked.insert(format!("{}|test", cfg.endpoint), false);
        let (events, data) = run_in_unique_dir_ocr(cfg, &chat, None, "¿Qué es esto?", Some("captura".into()));
        assert!(!events.iter().any(|e| e.starts_with("vision_off_with_text")), "{events:?}");
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        assert!(!chat.requests.lock().unwrap()[0].contains("image_url"));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn sees_checked_no_beats_declared_yes() {
        let mut cfg = test_cfg("http://127.0.0.1:9999/v1");
        cfg.vision_checked.insert("http://127.0.0.1:9999/v1|test".into(), false);
        cache_declared(&cfg.endpoint, &[ModelInfo { id: "test".into(), vision: Some(true), aliases: vec![] }]);
        assert_eq!(sees(&knowledge(&cfg)), None);
    }

    #[test]
    fn enable_vision_conserves_the_other_fields() {
        let _guards = answer_guard();
        let data = unique_data_dir();
        std::env::set_var("LOCALCOMPANION_DATA", &data);
        std::fs::write(
            data.join("config.json"),
            json!({
                "endpoint": "http://127.0.0.1:9931/v1", "model": "m", "use_vision": false,
                "hotkey": "Alt+F2", "system_prompt": "Prompt distinto.",
                "vision_checked": { "http://127.0.0.1:9931/v1|m": true },
            })
            .to_string(),
        )
        .unwrap();
        enable_vision().unwrap();
        let reloaded = Config::load();
        assert!(reloaded.use_vision);
        assert_eq!(reloaded.endpoint, "http://127.0.0.1:9931/v1");
        assert_eq!(reloaded.model, "m");
        assert_eq!(reloaded.hotkey, "Alt+F2");
        assert_eq!(reloaded.system_prompt, "Prompt distinto.");
        assert_eq!(reloaded.vision_checked.get("http://127.0.0.1:9931/v1|m"), Some(&true));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn retry_after_enabling_vision_sends_the_image() {
        let chat = fake_server(vec![(200, sse(vec![content_delta("hola")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.web_search = false;
        cfg.vision_checked.insert(format!("{}|test", cfg.endpoint), true);
        let (events, data) = run_in_unique_dir_ocr_prepped(
            cfg.clone(),
            &chat,
            None,
            "¿Qué es esto?",
            Some(String::new()),
            |_dir| {
                // La configuración en disco, igual que la de memoria
                // salvo el interruptor apagado.
                let mut disk = cfg.clone();
                disk.use_vision = false;
                disk.save().unwrap();
            },
        );
        assert_eq!(events, vec!["vision_off_no_text:test:Some(true)"], "{events:?}");
        assert!(chat.requests.lock().unwrap().is_empty());
        // El botón del chat: activar y repetir la misma pregunta.
        let _guards = answer_guard();
        enable_vision().unwrap();
        let mut reloaded = Config::load();
        assert!(reloaded.use_vision);
        assert_eq!(reloaded.hotkey, "Ctrl+Shift+Space");
        reloaded.web_search = false;
        let events2 = run_in_dir_ocr(reloaded, &chat, None, "¿Qué es esto?", &data, Some(String::new()));
        assert!(events2.iter().any(|e| e == "done"), "{events2:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 1, "{reqs:?}");
        assert!(reqs[0].contains("image_url"), "{}", reqs[0]);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn auto_probe_alias_of_llama_swap() {
        let chat = fake_server(vec![
            (200, r#"{"data":[{"id":"real","architecture":{"input_modalities":["text"]},"meta":{"llamaswap":{"aliases":["alias"]}}}]}"#.into()),
            (200, probe_reply("rojo y azul")),
            (200, sse(vec![content_delta("hola")])),
        ]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.use_vision = true;
        cfg.web_search = false;
        cfg.model = "alias".into();
        let (events, data) = run_in_unique_dir(cfg.clone(), &chat, None, "¿Qué es esto?");
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let reqs = chat.requests.lock().unwrap().clone();
        assert_eq!(reqs.len(), 3, "{reqs:?}");
        assert!(reqs[2].contains("image_url"), "{}", reqs[2]);
        assert_eq!(read_saved_checked(&data, &cfg.endpoint, "alias"), Some(true));
        let _ = std::fs::remove_dir_all(&data);
    }

    /// Servidor que no responde (o responde a medias) y registra el
    /// instante en que la conexión del cliente se cierra de verdad.
    fn close_detect_server(phase: &'static str) -> (String, std::sync::Arc<std::sync::Mutex<Option<std::time::Instant>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let closed_at: std::sync::Arc<std::sync::Mutex<Option<std::time::Instant>>> = Default::default();
        let seen = closed_at.clone();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut raw = Vec::new();
            let mut byte = [0u8; 1];
            let mut content_len = 0usize;
            loop {
                if stream.read(&mut byte).unwrap_or(0) == 0 { return; }
                raw.push(byte[0]);
                if raw.ends_with(b"\r\n\r\n") {
                    for line in String::from_utf8_lossy(&raw).lines() {
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    break;
                }
            }
            let mut body_bytes = vec![0u8; content_len];
            if content_len > 0 && stream.read_exact(&mut body_bytes).is_err() { return; }
            match phase {
                "after_headers" => {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n");
                }
                "mid_text" => {
                    let chunk = format!("data: {}\n\n", content_delta("parcial"));
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n", chunk.len(), chunk).as_bytes());
                }
                _ => {}
            }
            // Sin cabeceras (o a medias): esperar el cierre del cliente.
            let mut b = [0u8; 1];
            loop {
                match stream.read(&mut b) {
                    Ok(0) | Err(_) => {
                        *seen.lock().unwrap() = Some(std::time::Instant::now());
                        return;
                    }
                    Ok(_) => continue,
                }
            }
        });
        (base, closed_at)
    }

    fn request_closes_on_stop(phase: &'static str) {
        let (base, closed_at) = close_detect_server(phase);
        let url = format!("{base}/v1/chat/completions");
        let stop = Stop::new();
        let (res, elapsed) = std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                let started = std::time::Instant::now();
                let r = request(&url, "", Some(b"{}"), &stop, &mut |_, _| true);
                (r, started.elapsed())
            });
            std::thread::sleep(std::time::Duration::from_millis(200));
            stop.request();
            handle.join().unwrap()
        });
        assert!(res.is_err(), "{phase}: {res:?}");
        assert!(elapsed < std::time::Duration::from_secs(1), "{phase}: {elapsed:?}");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while closed_at.lock().unwrap().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(closed_at.lock().unwrap().is_some(), "{phase}: el servidor no vio el cierre");
    }

    #[test]
    fn transcribe_stop_closes_and_returns_promptly() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut raw = Vec::new();
            let mut byte = [0u8; 1];
            let mut content_len = 0usize;
            loop {
                if stream.read(&mut byte).unwrap_or(0) == 0 { return; }
                raw.push(byte[0]);
                if raw.ends_with(b"\r\n\r\n") {
                    for line in String::from_utf8_lossy(&raw).lines() {
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    break;
                }
            }
            let mut body_bytes = vec![0u8; content_len];
            if content_len > 0 { let _ = stream.read_exact(&mut body_bytes); }
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let body = sse(vec![content_delta("hola")]);
            let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
        });
        let png = crate::image::Image { w: 10, h: 10, px: vec![0; 100 * 4] }.to_png();
        let mut cfg = test_cfg(&format!("{base}/v1"));
        cfg.use_vision = true;
        let stop = Stop::new();
        let (events, elapsed) = std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                let started = std::time::Instant::now();
                let events: std::sync::Mutex<Vec<String>> = Default::default();
                let emit = |e: TextEvent| {
                    if let TextEvent::Done(t) = e {
                        events.lock().unwrap().push(t);
                    }
                };
                transcribe_text(&cfg, &png, &stop, &emit);
                (events.into_inner().unwrap(), started.elapsed())
            });
            std::thread::sleep(std::time::Duration::from_millis(200));
            stop.request();
            handle.join().unwrap()
        });
        assert!(elapsed < std::time::Duration::from_secs(1), "{elapsed:?}");
        assert!(events.is_empty(), "{events:?}");
    }

    #[test]
    fn stop_before_headers_closes_connection() {
        request_closes_on_stop("before_headers");
    }

    #[test]
    fn stop_after_headers_without_data_closes_connection() {
        request_closes_on_stop("after_headers");
    }

    #[test]
    fn stop_mid_text_closes_connection() {
        request_closes_on_stop("mid_text");
    }

    #[test]
    fn stop_twice_is_safe_and_request_stays_cancelled() {
        let (base, _closed) = close_detect_server("before_headers");
        let url = format!("{base}/v1/chat/completions");
        let stop = Stop::new();
        stop.request();
        stop.request();
        let res = request(&url, "", Some(b"{}"), &stop, &mut |_, _| true);
        assert!(res.is_err());
    }

    /// Texto esperado de un código de error en cualquiera de los tres
    /// idiomas (el idioma actual lo fija el arranque; los tests no lo
    /// cambian, pero no se asume aquí).
    fn any_language_text(key: crate::i18n::Key) -> Vec<String> {
        use crate::i18n::{t, LanguageCode};
        [LanguageCode::En, LanguageCode::Es, LanguageCode::Gl]
            .iter()
            .map(|&l| t(l, key).to_string())
            .collect()
    }

    #[test]
    fn winhttp_error_text_maps_codes_to_clear_messages() {
        use crate::i18n::Key;
        assert_eq!(winhttp_error_text(ERROR_WINHTTP_OPERATION_CANCELLED), "cancelled");
        for (code, key) in [
            (ERROR_WINHTTP_CANNOT_CONNECT, Key::ConnectFailed),
            (ERROR_WINHTTP_NAME_NOT_RESOLVED, Key::NameNotResolved),
            (ERROR_WINHTTP_TIMEOUT, Key::RequestTimeout),
            (ERROR_WINHTTP_CONNECTION_ERROR, Key::ConnectionDropped),
            (ERROR_WINHTTP_SECURE_FAILURE, Key::CertificateFailed),
            (ERROR_WINHTTP_SECURE_INVALID_CA, Key::CertificateFailed),
        ] {
            let text = winhttp_error_text(code);
            assert!(any_language_text(key).contains(&text), "código {code}: {text}");
        }
        assert_eq!(winhttp_error_text(9999), "WinHTTP error 9999");
    }

    #[test]
    fn stop_before_start_makes_no_connection() {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = accepted.clone();
        let _server = std::thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            for _ in 0..50 {
                if let Ok((mut _stream, _)) = listener.accept() {
                    seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let _ = _stream.set_nonblocking(false);
                    let mut b = [0u8; 1];
                    let _ = _stream.read(&mut b);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        });
        let stop = Stop::new();
        stop.request();
        let res = request(&format!("http://127.0.0.1:{port}/v1"), "", Some(b"{}"), &stop, &mut |_, _| true);
        assert_eq!(res, Err("cancelled".to_string()));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(accepted.load(std::sync::atomic::Ordering::Relaxed), 0, "no debe abrir conexión");
    }

    #[test]
    fn closed_port_reports_connect_failed() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let stop = Stop::new();
        let started = std::time::Instant::now();
        let res = request(&format!("http://127.0.0.1:{port}/v1"), "", Some(b"{}"), &stop, &mut |_, _| true);
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
        let err = res.unwrap_err();
        assert!(any_language_text(crate::i18n::Key::ConnectFailed).contains(&err), "{err}");
    }

    #[test]
    fn connect_timeout_reports_timeout() {
        // IP de documentación que no responde: el timeout de conexión
        // de WinHTTP debe agotarse y el código `ERROR_WINHTTP_TIMEOUT`
        // de `WINHTTP_ASYNC_RESULT.dwError` traducirse al texto claro.
        // (El timeout de recepción no dispara en modo asíncrono con
        // este WinHTTP; el de conexión sí, con reintentos.)
        let stop = Stop::new();
        let started = std::time::Instant::now();
        let res = request_ext("http://10.255.255.1:81/v1", "POST", Some(b"{}"), &[], (500, 500, 500, 500), &stop, &mut |_, _| true);
        let elapsed = started.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
        let err = res.unwrap_err();
        assert!(any_language_text(crate::i18n::Key::RequestTimeout).contains(&err), "{err}");
    }

    fn process_handle_count() -> u32 {
        // `Win32_System_Diagnostics` no está activado en el crate
        // `windows` de este proyecto: FFI directa a kernel32.
        use windows::Win32::{Foundation::{BOOL, HANDLE}, System::Threading::GetCurrentProcess};
        extern "system" {
            fn GetProcessHandleCount(hprocess: HANDLE, pdwhandlecount: *mut u32) -> BOOL;
        }
        let mut n = 0u32;
        unsafe { let _ = GetProcessHandleCount(GetCurrentProcess(), &mut n); }
        n
    }

    fn working_set_bytes() -> usize {
        use windows::Win32::System::{ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS}, Threading::GetCurrentProcess};
        let mut counters = PROCESS_MEMORY_COUNTERS { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
        unsafe { let _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb); }
        counters.WorkingSetSize
    }

    /// En la batería, otros tests en paralelo abren y cierran handles
    /// del mismo proceso y contaminan el conteo. Por eso el test se
    /// relanza como proceso hijo con solo este test: ahí el conteo es
    /// de la petición. Devuelve `true` si ya se ejecutó en el hijo (y
    /// este test puede volver); en el hijo, marcado por la variable,
    /// devuelve `false` y corre el cuerpo sin relanzar. Un fallo del
    /// hijo es un fallo aquí, con su salida, y no se sube el tope ni
    /// se quitan iteraciones.
    fn relaunch_alone(test_name: &str) -> bool {
        if std::env::var_os("LC_HANDLE_TEST_CHILD").is_some() {
            return false;
        }
        let out = std::process::Command::new(std::env::current_exe().expect("binario de tests"))
            .arg("--exact")
            .arg(test_name)
            .arg("--nocapture")
            .env("LC_HANDLE_TEST_CHILD", "1")
            .output()
            .expect("relanzar el test de handles en un proceso hijo");
        if !out.status.success() {
            panic!(
                "el test de handles falló en el proceso aislado ({}):\n--- stdout ---\n{}\n--- stderr ---\n{}",
                out.status,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        eprintln!("{}", String::from_utf8_lossy(&out.stderr));
        true
    }

    #[test]
    fn two_hundred_stops_at_random_moments_leak_nothing() {
        if relaunch_alone("llm::tests::two_hundred_stops_at_random_moments_leak_nothing") {
            return;
        }
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let closed = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let seen_closed = closed.clone();
        let accepted = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let seen_accepted = accepted.clone();
        let server = std::thread::spawn(move || {
            for i in 0..200usize {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut raw = Vec::new();
                let mut byte = [0u8; 1];
                let mut content_len = 0usize;
                while !raw.ends_with(b"\r\n\r\n") {
                    if stream.read(&mut byte).unwrap_or(0) == 0 { break; }
                    raw.push(byte[0]);
                    for line in String::from_utf8_lossy(&raw).lines() {
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                if content_len > 0 { let _ = stream.read_exact(&mut body_bytes); }
                *seen_accepted.lock().unwrap() += 1;
                match i % 4 {
                    0 => {
                        // Conectando: retardo antes de cabeceras; la
                        // parada cae a mitad de este retardo.
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                    2 => {
                        let chunk = format!("data: {}\n\n", content_delta("parcial"));
                        let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n", chunk.len(), chunk).as_bytes());
                    }
                    3 => {
                        // Justo al acabar: respuesta completa.
                        let body = "ok";
                        let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).as_bytes());
                        continue;
                    }
                    _ => {}
                }
                // Sin cabeceras, a medias o con retardo: esperar el cierre
                // del cliente y contar que se vio.
                let mut b = [0u8; 1];
                loop {
                    match stream.read(&mut b) {
                        Ok(0) | Err(_) => {
                            *seen_closed.lock().unwrap() += 1;
                            break;
                        }
                        Ok(_) => continue,
                    }
                }
            }
        });
        let mut rng: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next_delay = move || {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (rng >> 33) % 121
        };
        let run_one = |delay_ms: u64| -> (Result<u16, String>, std::time::Duration) {
            let stop = Stop::new();
            let before = *accepted.lock().unwrap();
            std::thread::scope(|scope| {
                let handle = scope.spawn(|| {
                    let started = std::time::Instant::now();
                    let r = request(&format!("{base}/v1/chat/completions"), "", Some(b"{}"), &stop, &mut |_, _| true);
                    (r, started.elapsed())
                });
                // Esperar a que el servidor lea la petición: así la
                // parada cae siempre en una petición en curso y las
                // fases del servidor no se desincronizan.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while *accepted.lock().unwrap() <= before && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                assert!(*accepted.lock().unwrap() > before, "el servidor no recibió la petición");
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                stop.request();
                handle.join().unwrap()
            })
        };
        // Calentamiento: 100 paradas antes de la línea base. WinHTTP
        // reserva handles internos la primera vez (y solo la primera),
        // así que la base debe medirse ya saturada para no confundir
        // esa reserva con una fuga.
        for _ in 0..100 {
            let (_res, elapsed) = run_one(next_delay());
            assert!(elapsed < std::time::Duration::from_secs(1), "calentamiento: {elapsed:?}");
        }
        let handles_before = process_handle_count();
        let memory_before = working_set_bytes();
        let mut worst: std::time::Duration = Default::default();
        for i in 100..200 {
            let (res, elapsed) = run_one(next_delay());
            worst = worst.max(elapsed);
            assert!(elapsed < std::time::Duration::from_secs(1), "parada {i}: {elapsed:?}");
            if i % 4 == 3 {
                assert!(res.is_ok() || res.as_ref().unwrap_err() == "cancelled", "parada {i}: {res:?}");
            } else {
                assert!(res.is_err(), "parada {i}: {res:?}");
            }
        }
        let _ = server.join();
        let handles_after = process_handle_count();
        let memory_after = working_set_bytes();
        eprintln!("200 paradas: handles {handles_before} -> {handles_after} (delta {:+}) | working set {} -> {} MiB (delta {:+.1} MiB) | cierre más lento {worst:?} | cierres vistos por el servidor {}", handles_after as i64 - handles_before as i64, memory_before / (1024 * 1024), memory_after / (1024 * 1024), (memory_after as i64 - memory_before as i64) as f64 / (1024.0 * 1024.0), closed.lock().unwrap());
        assert_eq!(*closed.lock().unwrap(), 150, "el servidor debe ver el cierre en las 150 paradas sin respuesta completa (50 del calentamiento + 100 medidas)");
        assert!(handles_after as i64 - handles_before as i64 <= 10, "handles {handles_before} -> {handles_after}");
        assert!(memory_after as i64 - memory_before as i64 <= 16 * 1024 * 1024, "memoria {memory_before} -> {memory_after}");
    }

    #[test]
    fn cancel_during_auto_probe_stops_without_saving_or_chat() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let seen = requests.clone();
        std::thread::spawn(move || {
            for i in 0..3usize {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut raw = Vec::new();
                let mut byte = [0u8; 1];
                let mut content_len = 0usize;
                loop {
                    if stream.read(&mut byte).unwrap_or(0) == 0 { break; }
                    raw.push(byte[0]);
                    if raw.ends_with(b"\r\n\r\n") {
                        for line in String::from_utf8_lossy(&raw).lines() {
                            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        break;
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                if content_len > 0 { let _ = stream.read_exact(&mut body_bytes); }
                raw.extend(body_bytes);
                seen.lock().unwrap().push(String::from_utf8_lossy(&raw).into_owned());
                let body = if i == 0 {
                    text_only_models("test")
                } else if i == 1 {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    probe_reply("rojo y azul")
                } else {
                    sse(vec![content_delta("hola")])
                };
                let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            }
        });
        let _guards = answer_guard();
        let data = unique_data_dir();
        std::env::set_var("LOCALCOMPANION_DATA", &data);
        let mut cfg = test_cfg(&format!("{base}/v1"));
        cfg.use_vision = true;
        cfg.web_search = false;
        let cancel = Stop::new();
        let (events, elapsed) = std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                let started = std::time::Instant::now();
                let ev = do_answer(cfg.clone(), &Fake { base: base.clone(), requests: requests.clone() }, None, "¿Qué es esto?", &cancel);
                (ev, started.elapsed())
            });
            std::thread::sleep(std::time::Duration::from_millis(250));
            cancel.request();
            handle.join().unwrap()
        });
        assert!(elapsed < std::time::Duration::from_millis(1000), "la cancelación tardó {elapsed:?}");
        assert!(!events.iter().any(|e| e == "done" || e.starts_with("error:")), "{events:?}");
        assert!(requests.lock().unwrap().len() <= 2, "{:?}", requests.lock().unwrap());
        assert_eq!(read_saved_checked(&data, &cfg.endpoint, "test"), None);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn wide_capture_cancelled_during_probe_preserves_full_original() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let seen = requests.clone();
        std::thread::spawn(move || {
            for i in 0..3usize {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut raw = Vec::new();
                let mut byte = [0u8; 1];
                let mut content_len = 0usize;
                loop {
                    if stream.read(&mut byte).unwrap_or(0) == 0 { break; }
                    raw.push(byte[0]);
                    if raw.ends_with(b"\r\n\r\n") {
                        for line in String::from_utf8_lossy(&raw).lines() {
                            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        break;
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                if content_len > 0 { let _ = stream.read_exact(&mut body_bytes); }
                raw.extend(body_bytes);
                seen.lock().unwrap().push(String::from_utf8_lossy(&raw).into_owned());
                let body = if i == 0 {
                    text_only_models("test")
                } else if i == 1 {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    probe_reply("rojo y azul")
                } else {
                    sse(vec![content_delta("hola")])
                };
                let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
            }
        });
        let _guards = answer_guard();
        let data = unique_data_dir();
        std::env::set_var("LOCALCOMPANION_DATA", &data);
        let mut cfg = test_cfg(&format!("{base}/v1"));
        cfg.use_vision = true;
        cfg.web_search = false;
        let cancel = Stop::new();
        let (events, elapsed) = std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                let started = std::time::Instant::now();
                let ev = do_answer_shot(
                    cfg.clone(),
                    &Fake { base: base.clone(), requests: requests.clone() },
                    None,
                    "¿Qué es esto?",
                    &cancel,
                    crate::image::Image { w: 2000, h: 100, px: vec![0u8; 2000 * 100 * 4] },
                );
                (ev, started.elapsed())
            });
            std::thread::sleep(std::time::Duration::from_millis(250));
            cancel.request();
            handle.join().unwrap()
        });
        assert!(elapsed < std::time::Duration::from_millis(1000), "la cancelación tardó {elapsed:?}");
        assert!(!events.iter().any(|e| e == "done" || e.starts_with("error:")), "{events:?}");
        assert!(requests.lock().unwrap().len() <= 2, "{:?}", requests.lock().unwrap());
        assert_eq!(read_saved_checked(&data, &cfg.endpoint, "test"), None);
        // Cancelada durante la sonda, el original >1568 px debe quedar
        // en el historial a su ancho original, no solo reducido.
        let full = data.join("history").join("llm-cycle-full.png");
        let img = crate::image::Image::from_png(&std::fs::read(&full).unwrap_or_else(|e| panic!("falta {full:?}: {e}"))).unwrap();
        assert_eq!(img.w, 2000);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn wide_capture_cancelled_before_lock_preserves_full_original() {
        let fake = fake_server(vec![(200, text_only_models("test"))]);
        let mut cfg = test_cfg(&format!("{}/v1", fake.base));
        cfg.use_vision = true;
        cfg.web_search = false;
        let _guards = answer_guard();
        let data = unique_data_dir();
        std::env::set_var("LOCALCOMPANION_DATA", &data);
        let cancel = Stop::new();
        cancel.request();
        let events = do_answer_shot(
            cfg.clone(),
            &fake,
            None,
            "¿Qué es esto?",
            &cancel,
            crate::image::Image { w: 2000, h: 100, px: vec![0u8; 2000 * 100 * 4] },
        );
        assert!(!events.iter().any(|e| e == "done" || e.starts_with("error:")), "{events:?}");
        let full = data.join("history").join("llm-cycle-full.png");
        let img = crate::image::Image::from_png(&std::fs::read(&full).unwrap_or_else(|e| panic!("falta {full:?}: {e}"))).unwrap();
        assert_eq!(img.w, 2000);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn second_capture_waiting_for_probe_lock_answers_cancel_promptly() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let seen = requests.clone();
        let probe_started: std::sync::Arc<AtomicBool> = Default::default();
        let probe_started_seen = probe_started.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let seen = seen.clone();
                let probe_started = probe_started_seen.clone();
                std::thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                    let mut raw = Vec::new();
                    let mut byte = [0u8; 1];
                    let mut content_len = 0usize;
                    loop {
                        if stream.read(&mut byte).unwrap_or(0) == 0 { return; }
                        raw.push(byte[0]);
                        if raw.ends_with(b"\r\n\r\n") {
                            for line in String::from_utf8_lossy(&raw).lines() {
                                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                            break;
                        }
                    }
                    let mut body_bytes = vec![0u8; content_len];
                    if content_len > 0 && stream.read_exact(&mut body_bytes).is_err() { return; }
                    raw.extend(body_bytes);
                    let text = String::from_utf8_lossy(&raw).into_owned();
                    seen.lock().unwrap().push(text.clone());
                    let body = if text.contains("/models") {
                        text_only_models("test")
                    } else if text.contains("¿Qué dos colores") {
                        probe_started.store(true, Ordering::Relaxed);
                        std::thread::sleep(std::time::Duration::from_millis(1500));
                        probe_reply("rojo y azul")
                    } else {
                        sse(vec![content_delta("hola")])
                    };
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
                });
            }
        });
        let _guards = answer_guard();
        let data = unique_data_dir();
        std::env::set_var("LOCALCOMPANION_DATA", &data);
        let mut cfg = test_cfg(&format!("{base}/v1"));
        cfg.use_vision = true;
        cfg.web_search = false;
        let first_cancel = Stop::new();
        let second_cancel = Stop::new();
        let dummy = Fake { base: base.clone(), requests: requests.clone() };
        let (first_events, second_events, second_elapsed) = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                do_answer(cfg.clone(), &dummy, None, "¿Qué es esto?", &first_cancel)
            });
            // Esperar a que la primera captura esté dentro de la sonda
            // lenta (ya tiene el cerrojo de la sonda).
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !probe_started.load(Ordering::Relaxed) {
                assert!(std::time::Instant::now() < deadline, "la primera captura no llegó a la sonda");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let second = scope.spawn(|| {
                let started = std::time::Instant::now();
                let ev = do_answer(cfg.clone(), &dummy, None, "¿Y esto?", &second_cancel);
                (ev, started.elapsed())
            });
            // La segunda debe estar ya esperando el cerrojo cuando se
            // pulsa «Parar»: no debe esperar a que acabe la sonda.
            std::thread::sleep(std::time::Duration::from_millis(250));
            second_cancel.request();
            let (second_events, second_elapsed) = second.join().unwrap();
            (first.join().unwrap(), second_events, second_elapsed)
        });
        assert!(second_elapsed < std::time::Duration::from_millis(1000), "la segunda captura tardó en responder a «Parar»: {second_elapsed:?}");
        assert!(!second_events.iter().any(|e| e == "done" || e.starts_with("error:")), "{second_events:?}");
        assert!(first_events.iter().any(|e| e == "done"), "{first_events:?}");
        let reqs = requests.lock().unwrap().clone();
        let probes = reqs.iter().filter(|r| r.contains("¿Qué dos colores")).count();
        let chats = reqs.iter().filter(|r| r.contains("chat/completions") && !r.contains("¿Qué dos colores")).count();
        assert_eq!(probes, 1, "{reqs:?}");
        assert_eq!(chats, 1, "{reqs:?}");
        assert_eq!(read_saved_checked(&data, &cfg.endpoint, "test"), Some(true));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn diagnostics_log_records_metadata_only_no_decoy_content() {
        let chat = fake_server(vec![(200, sse(vec![content_delta("Respuesta SECRETA del modelo")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.web_search = false;
        cfg.diagnostics_log = true;
        let (events, data) = run_in_unique_dir(cfg, &chat, None, "Pregunta SECRETA de prueba");
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        let content = std::fs::read_to_string(data.join("diagnostico.log")).unwrap();
        assert_eq!(content.lines().count(), 1, "{content}");
        let v: serde_json::Value = serde_json::from_str(content.trim()).unwrap();
        assert_eq!(v["kind"], "answer");
        assert_eq!(v["end"], "done");
        assert_eq!(v["http_status"], 200);
        assert_eq!(v["model"], "test");
        assert_eq!(v["image_sent"], false);
        assert_eq!(v["ocr_chars"], 7); // «captura» de `do_answer`
        assert!(v["origin"].as_str().unwrap().starts_with("http://127.0.0.1:"), "{v}");
        assert!(!v["origin"].as_str().unwrap().contains("/v1"), "{v}");
        for decoy in ["SECRETA", "Pregunta", "Respuesta", "captura", "diagnostico"] {
            assert!(!content.contains(decoy), "el registro no debe contener «{decoy}»: {content}");
        }
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn diagnostics_off_creates_no_log_file() {
        let chat = fake_server(vec![(200, sse(vec![content_delta("hola")]))]);
        let mut cfg = test_cfg(&format!("{}/v1", chat.base));
        cfg.web_search = false;
        cfg.diagnostics_log = false;
        let (events, data) = run_in_unique_dir(cfg, &chat, None, "¿Hola?");
        assert!(events.iter().any(|e| e == "done"), "{events:?}");
        assert!(!data.join("diagnostico.log").exists());
        let _ = std::fs::remove_dir_all(&data);
    }

    fn atribucion_privada(label: &str) -> usize {
        use windows::Win32::System::{
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX},
            Threading::GetCurrentProcess,
        };
        let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
        unsafe {
            let _ = GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut counters as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            );
        }
        println!("atribución llm [{label}]: privada={} MiB", counters.PrivateUsage / (1024 * 1024));
        counters.PrivateUsage / (1024 * 1024)
    }

    /// Atribución de petición: PNG reducido, su base64, el cuerpo JSON y
    /// una petición WinHTTP de ida y vuelta contra el servidor simulado.
    /// Solo a mano con `-- --ignored`.
    #[test]
    #[ignore = "atribución de memoria: solo a mano con --ignored -- --nocapture"]
    fn atribucion_base64_json_y_winhttp() {
        use base64::Engine as _;
        crate::util::trim_working_set();
        let _ = atribucion_privada("reposo");
        let mut px = Vec::new();
        for i in 0..1920u32 * 1080 {
            px.extend([(i % 251) as u8, ((i / 251) % 251) as u8, ((i / 631) % 251) as u8, 255]);
        }
        let shot = crate::image::Shot::new(crate::image::Image { w: 1920, h: 1080, px });
        let png = shot.png().to_vec();
        let _ = atribucion_privada(&format!("PNG reducido de ruido ({} bytes)", png.len()));
        let url = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&png));
        let _ = atribucion_privada(&format!("base64 ({} bytes)", url.len()));
        let cfg = test_cfg("http://127.0.0.1:1/v1");
        let conv = Conversation {
            id: "atribucion".into(),
            updated: 0,
            ocr: Some("captura".into()),
            messages: vec![crate::history::Message { role: "user".into(), text: "¿qué hay en la captura?".into(), auto: false, ..Default::default() }],
        };
        let msgs = build_messages(&cfg, &conv, Some(&url));
        let body = chat_body(&cfg, &msgs, false).to_string();
        let _ = atribucion_privada(&format!("cuerpo JSON ({} bytes)", body.len()));
        let chat = fake_server(vec![(200, sse(vec![content_delta("hola")]))]);
        let stop = Stop::new();
        let mut seen: Vec<u8> = Vec::new();
        let res = request(&format!("{}/v1/chat/completions", chat.base), "", Some(body.as_bytes()), &stop, &mut |_, data| {
            seen.extend_from_slice(data);
            true
        });
        assert!(res.is_ok(), "{res:?}");
        let _ = atribucion_privada(&format!("tras WinHTTP ({} bytes recibidos)", seen.len()));
        crate::util::trim_working_set();
        let _ = atribucion_privada("tras trim");
    }
}

