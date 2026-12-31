use crate::config::Config;
use base64::Engine;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::Mutex,
};

use super::transport::{join, request, Stop};

static VISION_CHECKED: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
static VISION_DECLARED: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
static PROBE_LOCKS: std::sync::LazyLock<Mutex<HashMap<String, std::sync::Arc<Mutex<()>>>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum VisionKnowledge {
    Checked(bool),
    Declared(bool),
    Unknown,
}

pub(crate) fn key(endpoint: &str, model: &str) -> String {
    format!("{}|{}", endpoint.trim(), model.trim())
}

pub(super) fn checked_known(key: &str) -> Option<bool> {
    VISION_CHECKED.lock().unwrap().as_ref()?.get(key).copied()
}

pub(super) fn declared_known(key: &str) -> Option<bool> {
    VISION_DECLARED.lock().unwrap().as_ref()?.get(key).copied()
}

pub(crate) fn knowledge_from(disk: Option<bool>, session: Option<bool>, declared: Option<bool>) -> VisionKnowledge {
    match (disk, session, declared) {
        (Some(v), _, _) => VisionKnowledge::Checked(v),
        (None, Some(v), _) => VisionKnowledge::Checked(v),
        (None, None, Some(v)) => VisionKnowledge::Declared(v),
        (None, None, None) => VisionKnowledge::Unknown,
    }
}

pub(crate) fn knowledge(cfg: &Config) -> VisionKnowledge {
    let k = key(&cfg.endpoint, &cfg.model);
    knowledge_from(cfg.vision_checked.get(&k).copied(), checked_known(&k), declared_known(&k))
}

pub(crate) fn knowledge_for(endpoint: &str, model: &str) -> VisionKnowledge {
    let k = key(endpoint, model);
    knowledge_from(Config::load().vision_checked.get(&k).copied(), checked_known(&k), declared_known(&k))
}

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

pub(crate) fn sees(knowledge: &VisionKnowledge) -> Option<bool> {
    match knowledge {
        VisionKnowledge::Checked(true) | VisionKnowledge::Declared(true) => Some(true),
        _ => None,
    }
}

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

pub(super) fn is_declared_text_only(cfg: &Config, stop: &Stop) -> bool {
    declared_vision_for(cfg, true, Some(stop)) == Some(false)
}

pub(crate) fn initial(cfg: &crate::config::Config, probe_declared: bool) -> bool {
    if !cfg.use_vision {
        return false;
    }
    if let VisionKnowledge::Checked(v) = knowledge(cfg) {
        return v;
    }
    declared_vision_for(cfg, probe_declared, None).unwrap_or(true)
}

pub(crate) fn enable_vision() -> Result<(), String> {
    Config::update(|cfg| cfg.use_vision = true).map_err(|e| e.to_string())
}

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
    pub vision: Option<bool>,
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

pub(super) fn declared_vision(models: &Value, model: &str) -> Option<bool> {
    let m = models["data"].as_array()?.iter().find(|m| {
        m["id"] == model
            || model_aliases(m).iter().any(|a| a == model)
    })?;
    entry_vision(m)
}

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
    status >= 400
        && !matches!(status, 401 | 403 | 404 | 502 | 503 | 504)
        && ["image", "multimodal", "mmproj", "vision"].iter().any(|k| t.contains(k))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VisionCheck {
    Yes,
    No,
    Error(String),
    Cancelled,
}

pub fn probe_vision(cfg: &Config) -> VisionCheck {
    let stop = Stop::new();
    probe_vision_with_cancel(cfg, &stop)
}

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

pub(super) enum LockedProbe {
    AlreadyChecked(bool),
    Probed(VisionCheck),
    Cancelled,
}

pub(super) fn probe_under_lock(cfg: &Config, stop: &Stop, before_probe: impl FnOnce()) -> LockedProbe {
    let k = key(&cfg.endpoint, &cfg.model);
    let lock = probe_lock(&k);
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
    if let Some(v) = checked_vision(cfg, &k) {
        return LockedProbe::AlreadyChecked(v);
    }
    before_probe();
    LockedProbe::Probed(probe_vision_with_cancel(cfg, stop))
}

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
