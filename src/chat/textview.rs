use super::*;
use super::{window::*, layout::*, selection::*};

/// Cancela la lectura en curso (si la hay) y descarta su estado: los
/// resultados con la generación anterior no se aplican.
pub(super) fn cancel_text_reading(hwnd: HWND) {
    cancel_text_ocr(hwnd);
    with(hwnd, |c| {
        if let Some(f) = &c.text_cancel {
            f.request();
        }
        c.text_cancel = None;
        c.text_state = None;
        c.text_gen += 1;
    });
}

/// «Parar» de la vista de texto: corta la lectura de la IA y conserva
/// el OCR y lo ya escrito, marcándolo como detenido. Los eventos de
/// la generación anterior se descartan al subir `text_gen`.
pub(super) fn stop_text_reading(hwnd: HWND) {
    cancel_text_ocr(hwnd);
    with(hwnd, |c| {
        if let Some(f) = &c.text_cancel {
            f.request();
        }
        c.text_cancel = None;
        c.text_gen += 1;
        if let Some(s) = &mut c.text_state {
            s.stop_ai();
        }
    });
    render_text_view(hwnd);
    layout(hwnd);
}

pub(super) fn store_text_cache_ocr(hwnd: HWND, text: String) {
    with(hwnd, |c| {
        let key = text_cache_key(&Config::load());
        let entry = c.text_cache.get_or_insert_with(|| TextCache { conv_id: c.conv.id.clone(), key: key.clone(), ocr: None, ai: None });
        if entry.conv_id != c.conv.id || entry.key != key {
            *entry = TextCache { conv_id: c.conv.id.clone(), key, ocr: None, ai: None };
        }
        entry.ocr = Some(text);
    });
}

pub(super) fn store_text_cache_ai(hwnd: HWND, ai: text_view::AiState) {
    with(hwnd, |c| {
        let key = text_cache_key(&Config::load());
        let entry = c.text_cache.get_or_insert_with(|| TextCache { conv_id: c.conv.id.clone(), key: key.clone(), ocr: None, ai: None });
        if entry.conv_id != c.conv.id || entry.key != key {
            *entry = TextCache { conv_id: c.conv.id.clone(), key, ocr: None, ai: None };
        }
        entry.ai = Some(ai);
    });
}

pub(super) fn render_text_view(hwnd: HWND) {
    let Some((view, segments)) = with(hwnd, |c| {
        c.text_state.as_ref().map(|s| (c.text_view, s.render_segments()))
    }).flatten() else { return };
    text_view::set_segments_preserving(view, &segments);
    // El botón «Copiar todo» se desactiva si no hay nada que copiar.
    if let Some(copy) = with(hwnd, |c| c.text_copy_btn) {
        let enabled = with(hwnd, |c| c.text_state.as_ref().is_some_and(|s| s.copy_all_text().is_some())).unwrap_or(false);
        unsafe {
            let _ = EnableWindow(copy, if enabled { BOOL(1) } else { BOOL(0) });
        }
    }
}

/// Solo cambia el texto del botón «Copiar todo» («Copiado» o su texto
/// normal): el layout mide siempre el texto normal, así que el ancho
/// no varía, y el RichEdit no se toca.
pub(super) fn refresh_text_copy_button(hwnd: HWND) {
    let Some((btn, copied)) = with(hwnd, |c| (c.text_copy_btn, c.text_copied)) else { return };
    let key = if copied { crate::i18n::Key::TextCopied } else { crate::i18n::Key::TextCopyAll };
    set_text(btn, crate::i18n::t_current(key));
    unsafe {
        let _ = InvalidateRect(btn, None, true);
    }
}

pub(super) fn launch_text_ai(hwnd: HWND, shot: Arc<Shot>, cfg: Config, gen: usize, window_id: WindowId, cancel: Arc<llm::Stop>) {
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let capture = shot.capture();
        let (png, w, h, upscaled) = shot.text_png_info();
        let emit = |e: TextEvent| unsafe {
            let p = Box::into_raw(Box::new((window_id, gen, e)));
            if PostMessageW(HWND(target as *mut _), WM_APP_TEXT_EVENT, WPARAM(0), LPARAM(p as isize)).is_err() {
                drop(Box::from_raw(p));
            }
        };
        crate::llm::transcribe_text_info(&cfg, &png, &cancel, &emit, w, h, upscaled, capture);
    });
}

pub(super) fn text_cache_key(cfg: &Config) -> String {
    format!("{}|{}", cfg.endpoint, cfg.model)
}

pub(super) fn open_text_view(hwnd: HWND) {
    if with(hwnd, |c| c.text_active).unwrap_or(false) {
        return;
    }
    let Some((hwnd, shot, id, cached_ocr_conv)) = with(hwnd, |c| c.shot.as_ref().map(|shot| (c.hwnd, shot.clone(), c.conv.id.clone(), c.conv.ocr.clone()))).flatten() else { return };
    let cfg = Config::load();
    let key = text_cache_key(&cfg);
    let cached_entry = with(hwnd, |c| c.text_cache.clone().filter(|e| e.conv_id == id && e.key == key)).flatten();
    let cached_ocr = cached_entry.as_ref().and_then(|e| e.ocr.clone())
        .or_else(|| cached_ocr_conv.filter(|t| !t.trim().is_empty()));
    let cached_ai = cached_entry.as_ref().and_then(|e| e.ai.clone());
    let cached_ai_terminal = cached_ai.as_ref().is_some_and(|a| matches!(a, text_view::AiState::Done(_) | text_view::AiState::DoneIncomplete(_) | text_view::AiState::NoText));
    // Visión ya comprobada (disco o sesión): decide sin red. Solo si
    // lo declarado es solo texto se comprueba en hilo; si no se sabe,
    // se intenta la IA como en `answer_mode_search`.
    let checked = cfg.vision_checked.get(&key).copied().or_else(|| crate::llm::vision_cached(&cfg.endpoint, &cfg.model));
    let checking = cfg.use_vision && checked.is_none() && crate::llm::vision_declared_cached(&cfg.endpoint, &cfg.model) == Some(false);
    let ai_requested = if cached_ai_terminal {
        true
    } else if checking {
        false
    } else if let Some(v) = checked {
        cfg.use_vision && v
    } else {
        cfg.use_vision && crate::llm::vision_initial(&cfg, false)
    };
    let vision_off_model = if !cfg.use_vision && !cached_ai_terminal {
        crate::llm::vision_off_sees(&cfg, &key).and_then(|sees| sees.then(|| cfg.model.clone()))
    } else {
        None
    };
    let gen = with(hwnd, |c| {
        c.text_gen = next_gen();
        c.text_gen
    }).unwrap_or(0);
    let window_id = with(hwnd, |c| c.id).unwrap_or(WindowId::UNASSIGNED);
    let cancel = Arc::new(llm::Stop::new());
    let initial = if let Some(ai) = cached_ai.filter(|_| cached_ai_terminal) {
        text_view::State::new_with_ai(gen, ai, None, false)
    } else if checking {
        text_view::State::new_with_ai(gen, text_view::AiState::Checking, None, false)
    } else if ai_requested {
        text_view::State::new(gen, true, None, false)
    } else {
        text_view::State::new(gen, false, vision_off_model, true)
    };
    with(hwnd, |c| {
        c.text_state = Some(initial);
        c.text_cancel = Some(cancel.clone());
        c.text_active = true;
    });
    if let Some(t) = cached_ocr.as_ref().filter(|t| !t.trim().is_empty()) {
        with(hwnd, |c| {
            if let Some(s) = &mut c.text_state {
                s.apply_ocr(gen, Ok(t.clone()));
            }
        });
    }
    hide_selection_button(hwnd);
    layout(hwnd);
    render_text_view(hwnd);
    unsafe {
        let _ = SetFocus(with(hwnd, |c| c.text_view).unwrap_or_default());
    }
    if cached_ocr.is_none() {
        let target = hwnd.0 as isize;
        // Por la cola única de OCR: el resultado se aplica solo si la
        // generación sigue vigente, así que esperar en cola es seguro.
        let text_ocr_cancel = crate::ocr::submit(shot.clone(), Box::new(move |result| {
            let result = result.map_err(|e| e.message().to_string());
            let p = Box::into_raw(Box::new((window_id, gen, result)));
            unsafe {
                if PostMessageW(HWND(target as *mut _), WM_APP_TEXT_OCR, WPARAM(0), LPARAM(p as isize)).is_err() {
                    drop(Box::from_raw(p));
                }
            }
        }));
        with(hwnd, |c| c.text_ocr_cancel = Some(text_ocr_cancel));
    }
    if checking {
        let cfg = cfg.clone();
        let cancel = cancel.clone();
        let target = hwnd.0 as isize;
        std::thread::spawn(move || {
            let result = crate::llm::probe_vision_if_declared_text(&cfg, &cancel);
            let p = Box::into_raw(Box::new((window_id, gen, result)));
            unsafe {
                if PostMessageW(HWND(target as *mut _), WM_APP_TEXT_VISION, WPARAM(0), LPARAM(p as isize)).is_err() {
                    drop(Box::from_raw(p));
                }
            }
        });
    } else if ai_requested && !cached_ai_terminal {
        launch_text_ai(hwnd, shot, cfg, gen, window_id, cancel);
    }
}

pub(super) fn close_text_view(hwnd: HWND) {
    if with(hwnd, |c| c.text_active).unwrap_or(false) {
        cancel_text_reading(hwnd);
        // La caché se conserva: volver a abrir no repite OCR ni IA.
        with(hwnd, |c| {
            c.text_active = false;
            c.text_copied = false;
            c.text_error = None;
        });
        layout(hwnd);
        if let Some(input) = with(hwnd, |c| c.input) {
            unsafe {
                let _ = SetFocus(input);
            }
        }
    }
}

pub(super) fn on_text_copy_all_click(hwnd: HWND) {
    let Some(text) = with(hwnd, |c| c.text_state.as_ref().and_then(|s| s.copy_all_text())).flatten() else { return };
    match text_view::set_clipboard_text(&text) {
        Ok(()) => { with(hwnd, |c| c.text_copied = true); }
        Err(e) => { with(hwnd, |c| c.text_error = Some(crate::i18n::t_current(crate::i18n::Key::TextCopyFailed).replace("{}", &e))); }
    }
    if let Some(hwnd) = with(hwnd, |c| c.hwnd) {
        unsafe {
            let _ = SetTimer(hwnd, TIMER_TEXT_COPY, 2_000, None);
        }
    }
    // Éxito: solo el botón. Error: línea fuera del texto, con hueco.
    if with(hwnd, |c| c.text_error.is_some()).unwrap_or(false) {
        layout(hwnd);
        if let Some(hwnd) = with(hwnd, |c| c.hwnd) {
            unsafe {
                let _ = InvalidateRect(hwnd, None, true);
            }
        }
    } else {
        refresh_text_copy_button(hwnd);
    }
}

pub(super) fn on_text_activate_click(hwnd: HWND) {
    if with(hwnd, |c| c.text_state.as_ref().is_some_and(|s| !s.show_activate())).unwrap_or(true) {
        return;
    }
    match crate::llm::enable_vision() {
        Ok(()) => {
            crate::settings::vision_enabled_from_chat();
            // Sin salir de la vista: se relanza la IA con el envío on.
            let Some((shot, gen, cancel, window_id)) = with(hwnd, |c| {
                c.text_state.as_ref().map(|_| (c.shot.clone(), c.text_gen, c.text_cancel.clone(), c.id))
            }).flatten() else { return };
            let Some(shot) = shot else { return };
            let Some(cancel) = cancel else { return };
            // Marcar Pending sin tocar el OCR ya aplicado: la sonda
            // `Some(true)` hace exactamente eso si la generación cuadra.
            with(hwnd, |c| {
                if let Some(s) = &mut c.text_state {
                    s.apply_vision_probe(gen, Some(true));
                }
            });
            layout(hwnd);
            render_text_view(hwnd);
            let cfg = Config::load();
            launch_text_ai(hwnd, shot, cfg, gen, window_id, cancel);
        }
        Err(e) => {
            // Sin fingir que se activó: error en una línea fuera del
            // texto, durante 2 s, como en «Copiar todo».
            with(hwnd, |c| c.text_error = Some(e));
            if let Some(hwnd) = with(hwnd, |c| c.hwnd) {
                unsafe {
                    let _ = SetTimer(hwnd, TIMER_TEXT_COPY, 2_000, None);
                }
            }
            layout(hwnd);
            unsafe {
                if let Some(h) = with(hwnd, |c| c.hwnd) {
                    let _ = InvalidateRect(h, None, true);
                }
            }
        }
    }
}
