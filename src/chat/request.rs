use super::*;
use super::{window::*, render::*};

pub(super) fn ask(hwnd: HWND, text: String, auto: bool) {
    ask_mode(hwnd, text, auto, None);
}

pub(super) fn ask_mode(hwnd: HWND, text: String, auto: bool, forced: Option<crate::harness::Mode>) {
    ask_mode_inner(hwnd, text, auto, forced, false);
}

/// Con `replace`, la pregunta ya está en la vista y en el historial:
/// solo se repite la petición (con la imagen) y la respuesta anterior,
/// solo con texto, se aparta para no arrastrarla como contexto.
pub(super) fn ask_mode_inner(hwnd: HWND, text: String, auto: bool, forced: Option<crate::harness::Mode>, replace: bool) {
    // El modo se decide una sola vez aquí (forzado o `classify`): así
    // `pending_direct` y la petición usan el mismo, también cuando el
    // usuario escribe «tradúcelo» sin pulsar el botón.
    let mode = forced.unwrap_or_else(|| crate::harness::classify(&text, auto));
    // Mientras se responde no se ofrece «Traducir»: `finish` lo reevalúa.
    hide_translate_button(hwnd);
    hide_enable_vision_button(hwnd);
    with(hwnd, |c| {
        c.pending_vision_off = None;
        c.pending_vision_off_suggestion = None;
        c.last_forced = forced;
        c.stashed_prev = None;
    });
    let Some((hwnd, view, template)) = with(hwnd, |c| (c.hwnd, c.view, c.search_template.clone())) else { return };
    if !replace && !auto {
        let msg = Message { role: "user".into(), text: text.clone(), auto, ..Default::default() };
        append(hwnd, view, &message_rtf(&msg, &template, true), true);
    }
    let start = if replace {
        with(hwnd, |c| c.start).unwrap_or(0)
    } else {
        text_end(view)
    };
    let Some((conv, shot, gen, cancel)) = with(hwnd, |c| {
        let shot = c.shot.clone()?;
        if replace {
            // La respuesta anterior solo con texto sale del contexto;
            // `finish` la restaura si el reintento no da texto.
            if c.conv.messages.last().is_some_and(|m| m.role == "assistant") {
                c.stashed_prev = c.conv.messages.pop();
            }
        } else {
            c.conv.messages.push(Message { role: "user".into(), text, auto, ..Default::default() });
        }
        c.gen = next_gen();
        let cancel = Arc::new(llm::Stop::new());
        c.cancel = Some(cancel.clone());
        c.partial.clear();
        c.pending_sources.clear();
        c.pending_direct = mode == crate::harness::Mode::AccionDirecta;
        c.start = start;
        Some((c.conv.clone(), shot, c.gen, cancel))
    })
    .flatten() else {
        return append(hwnd, view, &md::plain(crate::i18n::t_current(crate::i18n::Key::CaptureGone), md::ERROR), true);
    };
    set_status(hwnd, crate::i18n::t_current(crate::i18n::Key::Preparing));
    refresh_send(hwnd);
    let window_id = with(hwnd, |c| c.id).unwrap_or(WindowId::UNASSIGNED);
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let emit = |e: Event| unsafe {
            let p = Box::into_raw(Box::new((window_id, gen, e)));
            if PostMessageW(HWND(target as *mut _), WM_APP_EVENT, WPARAM(0), LPARAM(p as isize)).is_err() {
                drop(Box::from_raw(p));
            }
        };
        llm::answer_mode(&Config::load(), conv, &shot, &cancel, &emit, Some(mode));
    });
}

pub(super) fn on_event(hwnd: HWND, id: WindowId, gen: usize, e: Event) {
    if !is_current(hwnd, id) {
        return;
    }
    let Some((hwnd, view, current)) = with(hwnd, |c| (c.hwnd, c.view, c.gen == gen && c.cancel.is_some())) else { return };
    if !current {
        return;
    }
    match e {
        Event::Status(s) => set_status(hwnd, &s),
        Event::Ocr(t) => {
            with(hwnd, |c| c.conv.ocr = Some(t.clone()));
            // El OCR de la petición (modelo sin visión) es el único: el
            // botón «Traducir» se decide a partir de él, sin otro OCR.
            refresh_translate_button(hwnd, &t);
        }
        Event::Sources(s) => {
            with(hwnd, |c| c.pending_sources = s);
        }
        Event::Delta(t) => {
            let first = with(hwnd, |c| {
                c.partial += &t;
                !std::mem::replace(&mut c.dirty, true)
            });
            // Agrupa tokens: como mucho un repintado cada 40 ms.
            if first == Some(true) {
                unsafe {
                    SetTimer(hwnd, TIMER_FLUSH, 40, None);
                }
            }
        }
        Event::VisionOffNoText { model, sees } => {
            // Antes de `finish`: si no hay respuesta, este mensaje se
            // saca del historial y el botón lo vuelve a lanzar con la
            // misma captura. Con la captura ya no disponible no se
            // ofrece nada.
            let retry = with(hwnd, |c| c.shot.is_some()).filter(|s| *s).and_then(|_| {
                with(hwnd, |c| c.conv.messages.last().filter(|m| m.role == "user").map(|m| VisionOffRetry { text: m.text.clone(), auto: m.auto, forced: c.last_forced, replace: false }))
            }).flatten();
            with(hwnd, |c| c.pending_vision_off_suggestion = None);
            finish(hwnd, false);
            let text = if sees == Some(true) {
                crate::i18n::t_current(crate::i18n::Key::VisionOffCanSee).replace("{}", &model)
            } else {
                crate::i18n::t_current(crate::i18n::Key::VisionOffUnknownNoText).into()
            };
            append(hwnd, view, &md::plain(&text, md::MUTED), true);
            if let Some(retry) = retry {
                with(hwnd, |c| c.pending_vision_off = Some(retry));
                show_enable_vision_button(hwnd);
            }
        }
        Event::VisionOffWithText { model, sees } => {
            // No bloquea: la respuesta con el texto sigue su curso y
            // `finish` añade la sugerencia y ofrece el botón. El
            // reintento se guarda ya, con el modo forzado original,
            // para sustituir esa respuesta al pulsar el botón.
            with(hwnd, |c| c.pending_vision_off_suggestion = Some((model, sees)));
            if with(hwnd, |c| c.shot.is_some()) == Some(true) {
                let retry = with(hwnd, |c| {
                    c.conv.messages.last().filter(|m| m.role == "user").map(|m| VisionOffRetry {
                        text: m.text.clone(),
                        auto: m.auto,
                        forced: c.last_forced,
                        replace: true,
                    })
                }).flatten();
                if let Some(retry) = retry {
                    with(hwnd, |c| c.pending_vision_off = Some(retry));
                }
            }
        }
        Event::Done => finish(hwnd, false),
        Event::Error(err) => {
            with(hwnd, |c| {
                c.pending_vision_off_suggestion = None;
                c.pending_vision_off = None;
            });
            let partial = with(hwnd, |c| !c.partial.trim().is_empty()) == Some(true);
            let retry = if partial { None } else { with(hwnd, |c| c.conv.messages.last().map(|m| m.text.clone())).flatten() };
            finish(hwnd, false);
            append(hwnd, view, &md::plain(&err, md::ERROR), true);
            // La pregunta vuelve a la caja para reintentar con Intro.
            if let (Some(t), Some(input)) = (retry, with(hwnd, |c| c.input)) {
                if window_text(input).is_empty() {
                    set_text(input, &t);
                    send(input, EM_SETSEL, t.encode_utf16().count(), t.encode_utf16().count() as isize);
                }
            }
        }
    }
}
