//! Visión: cachés comprobado/declarado, lista de modelos y sonda real
//! (imagen roja/azul) contra el servidor.
//!
//! Módulo profundo dueño del estado: la clave `endpoint|modelo`, lo
//! comprobado (disco y luego sesión), lo declarado, el cerrojo de la
//! sonda y el guardado. La precedencia es única: interruptor
//! `use_vision` (lo aplican los llamadores) -> comprobado en disco ->
//! comprobado en sesión -> declarado -> desconocido. Consultar el
//! estado nunca hace red; la sonda corre en el hilo de la petición.

use crate::config::Config;
use base64::Engine;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::Mutex,
};

use super::transport::{join, request, Stop};

/// Resultados comprobados en esta sesión (`endpoint|modelo`): solo
/// `probe_vision`, nunca lo declarado ni un rechazo de un turno.
static VISION_CHECKED: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
/// Lo declarado por `/v1/models` al recargar la lista o al consultarlo:
/// puede ser falso aunque el motor vea imágenes (p. ej. llama-swap),
/// así que no tapa a lo comprobado.
static VISION_DECLARED: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
/// Un cerrojo por `endpoint|modelo` para que dos capturas no lancen
/// dos comprobaciones automáticas a la vez.
static PROBE_LOCKS: std::sync::LazyLock<Mutex<HashMap<String, std::sync::Arc<Mutex<()>>>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Lo que se sabe del modelo, sin mirar el interruptor `use_vision`:
/// cada consumidor lo aplica y mapea a su propia interfaz.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum VisionKnowledge {
    Checked(bool),
    Declared(bool),
    Unknown,
}

/// Clave canónica de un modelo: endpoint y modelo recortados.
pub(crate) fn key(endpoint: &str, model: &str) -> String {
    format!("{}|{}", endpoint.trim(), model.trim())
}

pub(super) fn checked_known(key: &str) -> Option<bool> {
    VISION_CHECKED.lock().unwrap().as_ref()?.get(key).copied()
}

pub(super) fn declared_known(key: &str) -> Option<bool> {
    VISION_DECLARED.lock().unwrap().as_ref()?.get(key).copied()
}

/// Precedencia única entre las tres fuentes ya resueltas.
pub(crate) fn knowledge_from(disk: Option<bool>, session: Option<bool>, declared: Option<bool>) -> VisionKnowledge {
    match (disk, session, declared) {
        (Some(v), _, _) => VisionKnowledge::Checked(v),
        (None, Some(v), _) => VisionKnowledge::Checked(v),
        (None, None, Some(v)) => VisionKnowledge::Declared(v),
        (None, None, None) => VisionKnowledge::Unknown,
    }
}

/// Conocimiento de la configuración dada, sin red.
pub(crate) fn knowledge(cfg: &Config) -> VisionKnowledge {
    let k = key(&cfg.endpoint, &cfg.model);
    knowledge_from(cfg.vision_checked.get(&k).copied(), checked_known(&k), declared_known(&k))
}

/// Conocimiento para un endpoint y un modelo explícitos (los controles
/// de Ajustes), leyendo lo comprobado del disco y las cachés de
/// sesión. Sin red.
pub(crate) fn knowledge_for(endpoint: &str, model: &str) -> VisionKnowledge {
    let k = key(endpoint, model);
    knowledge_from(Config::load().vision_checked.get(&k).copied(), checked_known(&k), declared_known(&k))
}

/// Comprobado guardado (`vision_checked`) y luego comprobado en
/// sesión. Lo comprobado manda sobre lo declarado.
pub(super) fn checked_vision(cfg: &crate::config::Config, vkey: &str) -> Option<bool> {
    cfg.vision_checked.get(vkey).copied().or_else(|| checked_known(vkey))
}

pub(crate) fn vision_set(key: &str, v: bool) {
    VISION_CHECKED.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.into(), v);
}

fn vision_declared_set(key: &str, v: bool) {
    VISION_DECLARED.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.into(), v);
}

fn probe_lock(key: &str) -> std::sync::Arc<Mutex<()>> {
    PROBE_LOCKS
        .lock()
        .unwrap()
        .entry(key.to_string())
        .or_insert_with(|| std::sync::Arc::new(Mutex::new(())))
        .clone()
}

/// Si el conocimiento dice que el modelo ve imágenes (comprobado o
/// declarado, solo en caché: no hace red), `Some(true)`; en cualquier
/// otro caso, incluido comprobado que no ve, `None`.
pub(crate) fn sees(knowledge: &VisionKnowledge) -> Option<bool> {
    match knowledge {
        VisionKnowledge::Checked(true) | VisionKnowledge::Declared(true) => Some(true),
        _ => None,
    }
}

/// Lo declarado por `/v1/models` para el modelo, desde la caché de
/// sesión o, con `probe_declared`, consultándolo y guardándolo en
/// esa caché. `None` si el servidor no lo dice o falla la consulta.
pub(super) fn declared_vision_for(cfg: &crate::config::Config, probe_declared: bool, stop: Option<&Stop>) -> Option<bool> {
    let vkey = key(&cfg.endpoint, &cfg.model);
    if let Some(v) = declared_known(&vkey) {
        return Some(v);
    }
    if !probe_declared {
        return None;
    }
    let local;
    let stop = match stop {
        Some(s) => s,
        None => {
            local = Stop::new();
            &local
        }
    };
    let v = models_json(cfg, stop).ok().and_then(|m| declared_vision(&m, &cfg.model));
    if let Some(v) = v {
        vision_declared_set(&vkey, v);
    }
    v
}

/// ¿Lo declarado es solo texto? Es la puerta de la comprobación
/// automática: con `true` se sonda una vez; con `false` no se
/// consulta el servidor más allá de lo ya cacheado.
pub(super) fn is_declared_text_only(cfg: &Config, stop: &Stop) -> bool {
    declared_vision_for(cfg, true, Some(stop)) == Some(false)
}

/// Visión inicial del turno: lo comprobado (guardado y luego sesión)
/// manda sobre lo declarado; si no se sabe, con `probe_declared` se
/// consulta `/v1/models` y sin él se asume visión (el llamador de
/// interfaz no debe hacer red). `chat::open` usa esta misma función
/// sin sonda para no lanzar el OCR de fondo cuando ya se sabe que el
/// modelo es de solo texto; el OCR de la petición queda como único
/// OCR salvo el caso raro de rechazo a mitad de sesión. Declarado
/// solo texto no se toma como definitivo aquí: lo comprueba
/// `answer_mode_search` antes de la primera petición.
pub(crate) fn initial(cfg: &crate::config::Config, probe_declared: bool) -> bool {
    if !cfg.use_vision {
        return false;
    }
    if let VisionKnowledge::Checked(v) = knowledge(cfg) {
        return v;
    }
    declared_vision_for(cfg, probe_declared, None).unwrap_or(true)
}

/// Activa el envío de la imagen con la operación única de guardado
/// parcial de `Config` (sin pisar los demás campos, igual que
/// `save_checked`). Devuelve el error de guardado si no se ha podido.
pub(crate) fn enable_vision() -> Result<(), String> {
    Config::update(|cfg| cfg.use_vision = true).map_err(|e| e.to_string())
}

/// Guarda un resultado comprobado con la operación única de guardado
/// parcial de `Config` (sin pisar los demás campos, igual que Ajustes)
/// y lo deja también en la caché de sesión. Es el único camino para
/// guardar lo comprobado. `false` si no se ha podido guardar.
pub(crate) fn save_checked(endpoint: &str, model: &str, yes: bool) -> bool {
    let key = key(endpoint, model);
    if Config::update(|cfg| {
        cfg.vision_checked.insert(key.clone(), yes);
    })
    .is_ok()
    {
        vision_set(&key, yes);
        true
    } else {
        false
    }
}

fn models_json(cfg: &Config, stop: &Stop) -> Result<Value, String> {
    let mut body = Vec::new();
    let status = request(&join(&cfg.endpoint, "models"), &cfg.api_key(), None, stop, &mut |_, d| {
        body.extend(d);
        body.len() < 4 << 20
    })?;
    if status != 200 {
        return Err(http_error(status, &body));
    }
    serde_json::from_slice(&body).map_err(|_| "Respuesta no reconocida".into())
}

pub struct ModelInfo {
    pub id: String,
    /// Visión declarada por el servidor (`architecture.input_modalities`);
    /// `None` si el servidor no lo dice.
    pub vision: Option<bool>,
    /// Alias declarados (`meta.llamaswap.aliases`): comparten la visión del `id`.
    pub aliases: Vec<String>,
}

fn entry_vision(m: &Value) -> Option<bool> {
    let mods = m["architecture"]["input_modalities"].as_array()?;
    Some(mods.iter().any(|x| x == "image"))
}

fn model_aliases(m: &Value) -> Vec<String> {
    m["meta"]["llamaswap"]["aliases"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some(a.as_str()?.to_string()))
        .collect()
}

pub fn list_models_with_vision(cfg: &Config) -> Result<Vec<ModelInfo>, String> {
    let stop = Stop::new();
    let v = models_json(cfg, &stop)?;
    Ok(v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some(ModelInfo {
                id: m["id"].as_str()?.to_string(),
                vision: entry_vision(m),
                aliases: model_aliases(m),
            })
        })
        .collect())
}

/// `Some(false)` si el servidor declara que el modelo no admite imágenes; `None` si no lo dice.
pub(super) fn declared_vision(models: &Value, model: &str) -> Option<bool> {
    let m = models["data"].as_array()?.iter().find(|m| {
        m["id"] == model
            || model_aliases(m).iter().any(|a| a == model)
    })?;
    entry_vision(m)
}

/// Actualiza la caché de lo declarado con la lista recargada, para
/// que un cambio en el servidor se note sin reiniciar. Va en su
/// propia caché: no pisa lo comprobado (`vision_checked` o sesión),
/// que manda sobre lo declarado.
pub(crate) fn cache_declared(endpoint: &str, list: &[ModelInfo]) {
    for m in list {
        let Some(vision) = m.vision else { continue };
        for name in std::iter::once(&m.id).chain(&m.aliases) {
            vision_declared_set(&key(endpoint, name), vision);
        }
    }
}

pub(super) fn http_error(status: u16, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    let msg = v["error"]["message"].as_str().or(v["error"].as_str()).or(v["message"].as_str()).unwrap_or(text.trim());
    let msg: String = msg.chars().take(400).collect();
    match status {
        401 | 403 => crate::i18n::t_current(crate::i18n::Key::ServerNeedsApiKey).replace("{}", &status.to_string()),
        _ => crate::i18n::t_current(crate::i18n::Key::ServerResponded).replacen("{}", &status.to_string(), 1).replacen("{}", &msg, 1),
    }
}

pub(super) fn rejects_images(status: u16, body: &[u8]) -> bool {
    let t = String::from_utf8_lossy(body).to_lowercase();
    // 502/503/504 de un proxy mientras carga el modelo no son un
    // rechazo: el texto puede mencionar la imagen y aun así es
    // pasajero. Los rechazos reales son 400/415/422/500 y compañía.
    status >= 400
        && !matches!(status, 401 | 403 | 404 | 502 | 503 | 504)
        && ["image", "multimodal", "mmproj", "vision"].iter().any(|k| t.contains(k))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VisionCheck {
    Yes,
    No,
    /// Error (401, red, 3xx, respuesta rara…): no es un «no» y no cambia el estado.
    Error(String),
    /// Cancelada por el usuario durante la comprobación automática.
    Cancelled,
}

/// Comprobación real de visión: envía una imagen 128x128, mitad izquierda
/// roja y mitad derecha azul, y pide los dos colores. Es «sí» solo si los
/// nombra en ese orden: hay servidores que ignoran la imagen sin dar error.
/// La llama «Comprobar» en Ajustes y, si el servidor declara solo texto,
/// la primera captura de `answer_mode_search`.
pub fn probe_vision(cfg: &Config) -> VisionCheck {
    let stop = Stop::new();
    probe_vision_with_cancel(cfg, &stop)
}

/// Como `probe_vision`, pero con `stop` mientras el modelo puede estar
/// cargándose (~1 min): la petición corre en el propio hilo con la
/// WinHTTP asíncrona, así que «Parar» cierra la conexión de verdad
/// sin hilo desacoplado que la abandonase.
pub(crate) fn probe_vision_with_cancel(cfg: &Config, stop: &Stop) -> VisionCheck {
    if stop.requested() {
        return VisionCheck::Cancelled;
    }
    probe_vision_inner(cfg, stop)
}

fn probe_vision_inner(cfg: &Config, stop: &Stop) -> VisionCheck {
    let mut px = Vec::with_capacity(128 * 128 * 4);
    for _row in 0..128 {
        for x in 0..128u32 {
            // BGRA: rojo a la izquierda, azul a la derecha.
            px.extend(if x < 64 { [0, 0, 255, 255] } else { [255, 0, 0, 255] });
        }
    }
    let png = crate::image::Image { w: 128, h: 128, px }.to_png();
    let url = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png));
    let body = json!({
        "model": cfg.model,
        "stream": false,
        "max_tokens": 512,
        "chat_template_kwargs": {"enable_thinking": false},
        "messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": url}},
            {"type": "text", "text": "¿Qué dos colores ves en esta imagen, de izquierda a derecha? Responde solo los dos colores."}
        ]}]
    })
    .to_string();
    let mut data = Vec::new();
    let status = match request(&join(&cfg.endpoint, "chat/completions"), &cfg.api_key(), Some(body.as_bytes()), stop, &mut |_, d| {
        data.extend(d);
        data.len() < 4 << 20
    }) {
        Ok(s) => s,
        Err(e) => {
            if stop.requested() {
                return VisionCheck::Cancelled;
            }
            return VisionCheck::Error(crate::i18n::t_current(crate::i18n::Key::VisionCheckFailed).replace("{}", &e.to_string()));
        }
    };
    if status != 200 {
        return if rejects_images(status, &data) {
            VisionCheck::No
        } else {
            VisionCheck::Error(http_error(status, &data))
        };
    }
    let text = match serde_json::from_slice::<Value>(&data).ok().and_then(|v| {
        v["choices"][0]["message"]["content"].as_str().map(str::to_string)
    }) {
        Some(text) if !text.trim().is_empty() => text,
        // Sin texto no hay forma de saber si el modelo vio la imagen: un
        // modelo que razona puede agotar `max_tokens` pensando. No es un
        // «no»; se deja el estado como estaba.
        _ => {
            return VisionCheck::Error(crate::i18n::t_current(crate::i18n::Key::VisionCheckEmpty).into());
        }
    };
    if answer_is_red_then_blue(&text) {
        VisionCheck::Yes
    } else {
        VisionCheck::No
    }
}

/// Resultado de la sonda bajo cerrojo: lo ya comprobado, la sonda
/// recién hecha, o la cancelación al esperar el cerrojo.
pub(super) enum LockedProbe {
    AlreadyChecked(bool),
    Probed(VisionCheck),
    Cancelled,
}

/// Bucle de sonda compartido: espera el cerrojo por `endpoint|modelo`
/// atendiendo a `stop`, rechequea lo comprobado y, solo si aún no se
/// sabe, corre `before_probe` (p. ej. el aviso «Comprobando…») y la
/// sonda. El guardado y el resto del tratamiento de `Yes`/`No` lo
/// decide el llamador con `save_checked`; aquí no se guarda nada.
/// Compartir solo esto: la petición añade guardar el original y
/// trazas al cancelar, y eso no se puede perder.
pub(super) fn probe_under_lock(cfg: &Config, stop: &Stop, before_probe: impl FnOnce()) -> LockedProbe {
    let k = key(&cfg.endpoint, &cfg.model);
    let lock = probe_lock(&k);
    // Con `try_lock`: una segunda captura que espera a la sonda de la
    // primera debe atender a «Parar» sin esperar a que acabe (hasta
    // ~1 min si el modelo está frío).
    let _guard = loop {
        match lock.try_lock() {
            Ok(guard) => break guard,
            Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                if stop.requested() {
                    return LockedProbe::Cancelled;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    };
    // Otra captura pudo comprobarlo mientras esperábamos el cerrojo.
    if let Some(v) = checked_vision(cfg, &k) {
        return LockedProbe::AlreadyChecked(v);
    }
    before_probe();
    LockedProbe::Probed(probe_vision_with_cancel(cfg, stop))
}

/// Sonda de visión para la vista de texto, como la primera captura de
/// `answer_mode_search`: si ya está comprobado se devuelve eso; si el
/// servidor declara solo texto se comprueba una vez, con cerrojo por
/// `endpoint|modelo` y cancelación, y se guarda con `save_checked`.
/// `Some(true)`/`Some(false)` solo si está comprobado o se acaba de
/// comprobar; `None` si es error o cancelada, o si lo declarado no
/// es solo texto (el llamador intenta la IA).
pub(crate) fn probe_if_declared_text(cfg: &Config, stop: &Stop) -> Option<bool> {
    if let VisionKnowledge::Checked(v) = knowledge(cfg) {
        return Some(v);
    }
    if !is_declared_text_only(cfg, stop) {
        return None;
    }
    match probe_under_lock(cfg, stop, || {}) {
        LockedProbe::AlreadyChecked(v) => Some(v),
        LockedProbe::Probed(VisionCheck::Yes) => {
            save_checked(&cfg.endpoint, &cfg.model, true);
            Some(true)
        }
        LockedProbe::Probed(VisionCheck::No) => {
            save_checked(&cfg.endpoint, &cfg.model, false);
            Some(false)
        }
        LockedProbe::Probed(VisionCheck::Error(_) | VisionCheck::Cancelled) | LockedProbe::Cancelled => None,
    }
}

/// Solo «sí» si el primer color nombrado es el rojo y el segundo el azul
/// (español o inglés), por tokens completos y no por subcadenas.
fn answer_is_red_then_blue(text: &str) -> bool {
    let tokens: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect();
    let first = |set: &[&str]| tokens.iter().position(|t| set.contains(&t.as_str()));
    matches!((first(&["rojo", "red", "vermello"]), first(&["azul", "blue"])), (Some(r), Some(b)) if r < b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clave_recorta_endpoint_y_modelo() {
        assert_eq!(key(" http://h/v1 ", " m "), "http://h/v1|m");
    }

    #[test]
    fn knowledge_from_tabla_de_precedencia() {
        // (disco, sesión, declarado) -> conocimiento. Disco y sesión
        // son «comprobado» (el disco manda sobre la sesión); lo
        // declarado solo habla si no hay nada comprobado.
        type Row = (Option<bool>, Option<bool>, Option<bool>, VisionKnowledge);
        let rows: &[Row] = &[
            (Some(true), Some(false), Some(false), VisionKnowledge::Checked(true)),
            (Some(true), Some(true), Some(true), VisionKnowledge::Checked(true)),
            (Some(false), Some(true), Some(true), VisionKnowledge::Checked(false)),
            (Some(false), None, None, VisionKnowledge::Checked(false)),
            (None, Some(true), Some(false), VisionKnowledge::Checked(true)),
            (None, Some(false), Some(true), VisionKnowledge::Checked(false)),
            (None, Some(true), None, VisionKnowledge::Checked(true)),
            (None, None, Some(true), VisionKnowledge::Declared(true)),
            (None, None, Some(false), VisionKnowledge::Declared(false)),
            (None, None, None, VisionKnowledge::Unknown),
        ];
        for (disk, session, declared, expected) in rows {
            assert_eq!(knowledge_from(*disk, *session, *declared), *expected, "{disk:?}/{session:?}/{declared:?}");
        }
    }

    #[test]
    fn sees_solo_afirma_si_ve() {
        assert_eq!(sees(&VisionKnowledge::Checked(true)), Some(true));
        assert_eq!(sees(&VisionKnowledge::Checked(false)), None);
        assert_eq!(sees(&VisionKnowledge::Declared(true)), Some(true));
        assert_eq!(sees(&VisionKnowledge::Declared(false)), None);
        assert_eq!(sees(&VisionKnowledge::Unknown), None);
    }
}
