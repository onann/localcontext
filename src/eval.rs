//! Evaluación del arnés contra `evals/casos.json` (arnés 5).
//!
//! Solo un test, `#[ignore]`: se ejecuta a mano con
//! `cargo test -- --ignored --nocapture eval_` contra el endpoint y el
//! modelo de las variables `LC_EVAL_ENDPOINT` y `LC_EVAL_MODEL`
//! (obligatorias; sin ellas el test termina con un mensaje claro).
//! No lee ni guarda la configuración del usuario y no cambia el modelo
//! cargado: antes de lanzar la tabla hay que comprobar en
//! `<endpoint>/running` que el modelo figura como `ready`. La búsqueda
//! está siempre simulada con los `resultados` de cada caso: nada sale
//! a internet. Los casos son ficticios y no se ajustan para que pasen;
//! se afinan las instrucciones, no los casos.

use crate::{
    config::Config,
    history::{Conversation, Message},
    llm::{self, Event},
};
use serde::Deserialize;
use std::{
    sync::atomic::AtomicBool,
    sync::Mutex,
    time::Instant,
};

#[derive(Deserialize)]
struct Case {
    id: String,
    #[serde(default)]
    descripcion: String,
    captura: String,
    #[serde(default)]
    conversacion: Vec<CaseMessage>,
    consulta_final: String,
    /// `true` si la consulta final es el mensaje automático de la captura
    /// (arnés 7: siempre Rápido).
    #[serde(default)]
    consulta_auto: bool,
    /// `true` en los casos añadidos tras la primera evaluación.
    #[serde(default)]
    nuevo: bool,
    #[serde(default)]
    resultados: Vec<CaseResult>,
    debe_buscar: bool,
    #[serde(default)]
    debe_contener: Vec<String>,
    #[serde(default)]
    no_debe_contener: Vec<String>,
    #[serde(default)]
    citas_esperadas: Vec<usize>,
}

#[derive(Deserialize)]
struct CaseMessage {
    role: String,
    text: String,
}

#[derive(Deserialize)]
struct CaseResult {
    title: String,
    url: String,
    snippet: String,
}

fn load_cases() -> Vec<Case> {
    let path = format!("{}/evals/casos.json", env!("CARGO_MANIFEST_DIR"));
    let data = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("leyendo {path}: {e}"));
    serde_json::from_str(&data).unwrap_or_else(|e| panic!("analizando {path}: {e}"))
}

/// Números citados en `text` con `[n]`, `[n, m]`… fuera de comillas
/// simples de código; para la columna «citas» de la tabla.
fn citations_in(text: &str) -> Vec<usize> {
    let c: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let mut in_code = false;
    while i < c.len() {
        if c[i] == '`' {
            in_code = !in_code;
            i += 1;
            continue;
        }
        if !in_code && c[i] == '[' {
            let mut j = i + 1;
            let mut nums = Vec::new();
            let mut closed = false;
            loop {
                while j < c.len() && c[j] == ' ' {
                    j += 1;
                }
                let first = j;
                while j < c.len() && c[j].is_ascii_digit() {
                    j += 1;
                }
                if j == first {
                    break;
                }
                if let Ok(n) = c[first..j].iter().collect::<String>().parse::<usize>() {
                    nums.push(n);
                }
                while j < c.len() && c[j] == ' ' {
                    j += 1;
                }
                match c.get(j) {
                    Some(',') => j += 1,
                    Some(']') => {
                        closed = true;
                        break;
                    }
                    _ => break,
                }
            }
            if closed && !nums.is_empty() {
                out.extend(nums);
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn run_case(cfg: &Config, case: &Case, index: usize) -> (bool, bool, Vec<usize>, String, u64) {
    let mut messages: Vec<Message> = case
        .conversacion
        .iter()
        .map(|m| Message { role: m.role.clone(), text: m.text.clone(), auto: false, sources: Vec::new(), ..Default::default() })
        .collect();
    messages.push(Message {
        role: "user".into(),
        text: case.consulta_final.clone(),
        auto: case.consulta_auto,
        sources: Vec::new(),
        ..Default::default()
    });
    let conv = Conversation {
        id: format!("eval-{index}"),
        updated: 0,
        ocr: Some(case.captura.clone()),
        messages,
    };
    let shot = crate::image::Shot::new(crate::image::Image { w: 1, h: 1, px: vec![0, 0, 0, 255] });
    let cancel = AtomicBool::new(false);
    let text = Mutex::new(String::new());
    let queries = Mutex::new(Vec::<String>::new());
    let results: Vec<crate::search::SearchResult> = case
        .resultados
        .iter()
        .map(|r| crate::search::SearchResult {
            title: r.title.clone(),
            url: r.url.clone(),
            snippet: r.snippet.clone(),
        })
        .collect();
    let started = Instant::now();
    let search = |q: &str| -> Result<(Vec<crate::search::SearchResult>, &'static str), String> {
        queries.lock().unwrap().push(q.to_string());
        if results.is_empty() {
            Err("Proveedor simulado: sin resultados".into())
        } else {
            Ok((results.clone(), "Simulado"))
        }
    };
    let emit = |e: Event| {
        if let Event::Delta(t) = e {
            text.lock().unwrap().push_str(&t);
        }
    };
    llm::answer_mode_search(cfg, conv, &shot, &cancel, &emit, None, Some(&search));
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let answer = text.into_inner().unwrap();
    let searched = !queries.into_inner().unwrap().is_empty();
    let citations = citations_in(&answer);
    let mut ok = searched == case.debe_buscar;
    if !case.debe_contener.iter().all(|s| answer.contains(s.as_str())) {
        ok = false;
    }
    if case.no_debe_contener.iter().any(|s| answer.contains(s.as_str())) {
        ok = false;
    }
    if case.citas_esperadas.iter().any(|n| !citations.contains(n)) {
        ok = false;
    }
    (ok, searched, citations, answer, elapsed_ms)
}

#[test]
fn casos_json_es_valido_y_suficiente() {
    let cases = load_cases();
    assert!(cases.len() >= 15, "hacen falta al menos 15 casos, hay {}", cases.len());
    assert!(cases.iter().any(|c| c.nuevo), "faltan los casos nuevos marcados");
    for c in &cases {
        assert!(!c.id.is_empty() && !c.descripcion.is_empty() && !c.consulta_final.is_empty() && !c.captura.is_empty(), "caso incompleto: {:?}", c.id);
        // Resultados vacíos con debe_buscar=true es válido: el caso
        // «sin-datos» comprueba que no inventa cuando no hay resultados.
    }
}

#[test]
#[ignore = "evalúa contra LC_EVAL_ENDPOINT/LC_EVAL_MODEL; comprobar antes que el modelo está ready; búsqueda simulada"]
fn eval_casos_contra_endpoint_configurado() {
    // Endpoint y modelo de variables de entorno: no se lee ni se guarda
    // la configuración del usuario.
    let endpoint = std::env::var("LC_EVAL_ENDPOINT")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| panic!("LC_EVAL_ENDPOINT no está definida: la evaluación exige el endpoint en una variable de entorno"));
    let model = std::env::var("LC_EVAL_MODEL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| panic!("LC_EVAL_MODEL no está definida: la evaluación exige el modelo en una variable de entorno"));
    // El resto del turno escribe solo en una carpeta temporal.
    let data = std::env::temp_dir().join(format!("lc-eval-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&data);
    std::env::set_var("LOCALCOMPANION_DATA", &data);
    let cfg = Config {
        endpoint,
        model,
        use_vision: false,
        web_search: true,
        ..Default::default()
    };
    let cases = load_cases();
    println!("caso | buscó | citas | contenido | ms");
    let mut passed = 0usize;
    let mut total_ms = 0u64;
    for (i, case) in cases.iter().enumerate() {
        let (ok, searched, citations, answer, ms) = run_case(&cfg, case, i);
        passed += usize::from(ok);
        total_ms += ms;
        println!(
            "{} | {} | {} | {} | {}",
            case.id,
            if searched { "sí" } else { "no" },
            if citations.is_empty() { "-".into() } else { citations.iter().map(usize::to_string).collect::<Vec<_>>().join(",") },
            if ok { "OK" } else { "FALLO" },
            ms
        );
        if !ok {
            println!("    respuesta: {}", answer.replace('\n', " "));
        }
    }
    println!("TOTAL: {passed}/{} en {total_ms} ms", cases.len());
    assert_eq!(passed, cases.len(), "fallan {} caso(s)", cases.len() - passed);
}
