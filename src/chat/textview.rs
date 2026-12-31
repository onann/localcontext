use super::*;
use super::{window::*, layout::*, selection::*};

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
    if let Some(copy) = with(hwnd, |c| c.text_copy_btn) {
        let enabled = with(hwnd, |c| c.text_state.as_ref().is_some_and(|s| s.copy_all_text().is_some())).unwrap_or(false);
        unsafe {
            let _ = EnableWindow(copy, if enabled { BOOL(1) } else { BOOL(0) });
        }
    }
}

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
        let emit = |e: TextEvent| {
            post_box(HWND(target as *mut _), WM_APP_TEXT_EVENT, (window_id, gen, e));
        };
        crate::llm::transcribe_text_info(&cfg, &png, &cancel, &emit, w, h, upscaled, capture);
    });
}

pub(super) fn text_cache_key(cfg: &Config) -> String {
    format!("{}|{}", cfg.endpoint, cfg.model)
}

fn text_view_plan(use_vision: bool, knowledge: &llm::VisionKnowledge, cached_ai_terminal: bool) -> (bool, bool, bool) {
    let checking = use_vision && matches!(knowledge, llm::VisionKnowledge::Declared(false));
    let ai_requested = if cached_ai_terminal {
        true
    } else if checking {
        false
    } else {
        match knowledge {
            llm::VisionKnowledge::Checked(v) => use_vision && *v,
            llm::VisionKnowledge::Declared(true) => use_vision,
            llm::VisionKnowledge::Declared(false) => false,
            llm::VisionKnowledge::Unknown => use_vision,
        }
    };
    let off_sees = !use_vision && !cached_ai_terminal && llm::sees(knowledge).is_some();
    (checking, ai_requested, off_sees)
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
    let knowledge = llm::knowledge(&cfg);
    let (checking, ai_requested, off_sees) = text_view_plan(cfg.use_vision, &knowledge, cached_ai_terminal);
    let vision_off_model = if off_sees { Some(cfg.model.clone()) } else { None };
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
        let text_ocr_cancel = crate::ocr::submit(shot.clone(), Box::new(move |result| {
            let result = result.map_err(|e| e.message().to_string());
            post_box(HWND(target as *mut _), WM_APP_TEXT_OCR, (window_id, gen, result));
        }));
        with(hwnd, |c| c.text_ocr_cancel = Some(text_ocr_cancel));
    }
    if checking {
        let cfg = cfg.clone();
        let cancel = cancel.clone();
        let target = hwnd.0 as isize;
        std::thread::spawn(move || {
            let result = crate::llm::probe_if_declared_text(&cfg, &cancel);
            post_box(HWND(target as *mut _), WM_APP_TEXT_VISION, (window_id, gen, result));
        });
    } else if ai_requested && !cached_ai_terminal {
        launch_text_ai(hwnd, shot, cfg, gen, window_id, cancel);
    }
}

pub(super) fn close_text_view(hwnd: HWND) {
    if with(hwnd, |c| c.text_active).unwrap_or(false) {
        cancel_text_reading(hwnd);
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
            let Some((shot, gen, cancel, window_id)) = with(hwnd, |c| {
                c.text_state.as_ref().map(|_| (c.shot.clone(), c.text_gen, c.text_cancel.clone(), c.id))
            }).flatten() else { return };
            let Some(shot) = shot else { return };
            let Some(cancel) = cancel else { return };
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

#[cfg(test)]
mod tests {
    use super::text_view_plan;
    use crate::llm::VisionKnowledge as K;

    #[test]
    fn text_view_plan_tabla_interruptor_conocimiento_cache() {
        type Row = (bool, K, bool, (bool, bool, bool));
        let rows: &[Row] = &[
            (true, K::Checked(true), false, (false, true, false)),
            (true, K::Checked(false), false, (false, false, false)),
            (true, K::Declared(true), false, (false, true, false)),
            (true, K::Declared(false), false, (true, false, false)),
            (true, K::Unknown, false, (false, true, false)),
            (true, K::Checked(true), true, (false, true, false)),
            (true, K::Checked(false), true, (false, true, false)),
            (true, K::Declared(true), true, (false, true, false)),
            (true, K::Declared(false), true, (true, true, false)),
            (true, K::Unknown, true, (false, true, false)),
            (false, K::Checked(true), false, (false, false, true)),
            (false, K::Checked(false), false, (false, false, false)),
            (false, K::Declared(true), false, (false, false, true)),
            (false, K::Declared(false), false, (false, false, false)),
            (false, K::Unknown, false, (false, false, false)),
            (false, K::Checked(true), true, (false, true, false)),
            (false, K::Checked(false), true, (false, true, false)),
            (false, K::Declared(true), true, (false, true, false)),
            (false, K::Declared(false), true, (false, true, false)),
            (false, K::Unknown, true, (false, true, false)),
        ];
        for (use_vision, knowledge, cached_ai_terminal, expected) in rows {
            assert_eq!(
                text_view_plan(*use_vision, knowledge, *cached_ai_terminal),
                *expected,
                "{use_vision}/{knowledge:?}/terminal={cached_ai_terminal}"
            );
        }
    }
}
