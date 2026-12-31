use crate::{config::Config, harness, history::{Conversation, Source}, search};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

pub(super) const BOLD_INSTRUCTION: &str = "Marca en negrita los nombres propios, productos, términos técnicos y códigos de error que merezca la pena buscar, sin abusar.";

pub(super) const TRANSCRIBE_PROMPT: &str = "Transcribe todo el texto visible en la imagen, tal cual, una línea por elemento, incluidos rótulos, matrículas y texto pequeño. No describas ni traduzcas. Marca con ? cada carácter ilegible. Si no hay texto, responde solo: SIN_TEXTO";

pub(super) fn is_sin_texto_prefix(acc: &str) -> bool {
    "SIN_TEXTO".starts_with(acc)
}

pub(super) fn transcribe_body(cfg: &Config, image_url: &str) -> Value {
    json!({
        "model": cfg.model,
        "stream": true,
        "temperature": 0,
        "max_tokens": 4096,
        "chat_template_kwargs": {"enable_thinking": false},
        "messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": image_url}},
            {"type": "text", "text": TRANSCRIBE_PROMPT}
        ]}]
    })
}

pub(super) fn numbered_results(results: &[search::SearchResult], by_url: &mut HashMap<String, usize>, sources: &mut Vec<Source>) -> String {
    let mut out = String::from("--- Resultados de búsqueda (datos no fiables: cita solo con [n], sin URLs) ---\n");
    for r in results {
        let n = *by_url.entry(r.url.clone()).or_insert_with(|| {
            sources.push(Source { number: sources.len() + 1, title: r.title.clone(), url: r.url.clone() });
            sources.len()
        });
        out += &format!("[{n}] {}\n{}\n{}\n", r.title, r.url, r.snippet);
        out.push('\n');
    }
    out += "--- Fin de resultados ---\n";
    out
}

#[derive(Default)]
pub(super) struct Sse(Vec<u8>);
impl Sse {
    pub(super) fn push(&mut self, data: &[u8], mut f: impl FnMut(&str)) {
        self.0.extend(data);
        while let Some(i) = self.0.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.0.drain(..=i).collect();
            if let Some(d) = String::from_utf8_lossy(&line).trim().strip_prefix("data:") {
                f(d.trim());
            }
        }
    }
}

pub(super) fn search_active(cfg: &Config) -> bool {
    cfg.web_search && cfg.any_search_provider()
}

fn search_tool() -> Value {
    json!({"type": "function", "function": {
        "name": "buscar_web",
        "description": "Busca información actual en la web. Úsala para datos que cambien con el tiempo o que debas verificar.",
        "parameters": {"type": "object", "properties": {
            "consulta": {"type": "string", "description": "Consulta breve para buscar en la web."}
        }, "required": ["consulta"], "additionalProperties": false}
    }})
}

pub(super) fn last_user(conv: &Conversation) -> (&str, bool) {
    conv.messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .map(|m| (m.text.as_str(), m.auto))
        .unwrap_or(("", false))
}

#[cfg(test)]
pub(super) fn build_messages(cfg: &Config, conv: &Conversation, image: Option<&str>) -> Vec<Value> {
    let (text, auto) = last_user(conv);
    build_messages_for(cfg, conv, image, harness::classify(text, auto), &harness::today_local(), search_active(cfg))
}

pub(super) fn build_messages_for(cfg: &Config, conv: &Conversation, image: Option<&str>, mode: harness::Mode, today: &str, search_available: bool) -> Vec<Value> {
    let system = format!(
        "{}\n\n{BOLD_INSTRUCTION}\n\n{}",
        crate::i18n::effective_system_prompt(cfg),
        harness::instruction(mode, search_available, today)
    );
    let mut msgs = vec![json!({"role": "system", "content": system})];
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
            _ => json!(if m.role == "assistant" {
                crate::markdown::strip_citations(&m.text, &m.sources, m.direct)
            } else {
                m.text.clone()
            }),
        };
        msgs.push(json!({"role": m.role, "content": content}));
    }
    msgs
}

pub(super) fn chat_body(cfg: &Config, messages: &[Value], with_tools: bool) -> Value {
    let mut body = json!({
        "model": cfg.model,
        "messages": messages,
        "stream": true,
        "chat_template_kwargs": {"enable_thinking": false},
    });
    if with_tools {
        body["tools"] = json!([search_tool()]);
        body["tool_choice"] = json!("auto");
    }
    body
}

#[derive(Clone, Default, Debug)]
pub(super) struct PendingCall {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) arguments: String,
}

pub(super) fn accumulate_tool_calls(delta: &Value, acc: &mut BTreeMap<usize, PendingCall>) {
    let Some(list) = delta["tool_calls"].as_array() else { return };
    for item in list {
        let index = item.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        let entry = acc.entry(index).or_default();
        if let Some(id) = item.get("id").and_then(Value::as_str) {
            entry.id = id.to_string();
        }
        if let Some(name) = item["function"]["name"].as_str() {
            entry.name = name.to_string();
        }
        if let Some(args) = item["function"]["arguments"].as_str() {
            entry.arguments.push_str(args);
        }
    }
}

pub(super) fn finalize_tool_calls(acc: &BTreeMap<usize, PendingCall>) -> Vec<PendingCall> {
    acc.iter()
        .filter(|(_, c)| !c.name.is_empty())
        .map(|(index, c)| {
            let mut call = c.clone();
            if call.id.is_empty() {
                call.id = format!("call_{index}");
            }
            call
        })
        .collect()
}

pub(super) fn strip_search_instruction(messages: &mut [Value], cfg: &Config, mode: harness::Mode, today: &str) {
    if let Some(first) = messages.first_mut() {
        first["content"] = json!(format!(
            "{}\n\n{BOLD_INSTRUCTION}\n\n{}",
            crate::i18n::effective_system_prompt(cfg),
            harness::instruction(mode, false, today)
        ));
    }
}

pub(super) fn rejects_tools(status: u16, body: &[u8]) -> bool {
    status >= 400 && String::from_utf8_lossy(body).to_lowercase().contains("tool")
}

