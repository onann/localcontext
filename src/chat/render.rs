use super::*;
use super::{window::*, layout::*, request::*, selection::*};

/// Longitud del texto en unidades UTF-16, sin tocar la selección: la
/// consulta `EM_EXSETSEL(-1, -1)` que se usaba antes dependía de lo que
/// RichEdit hiciera con ese rango no documentado y podía devolver 0 con
/// el contenido ya insertado.

pub(super) fn text_end_raw(view: HWND) -> i32 {
    let gle = GETTEXTLENGTHEX { flags: GTL_DEFAULT, codepage: 1200 };
    send(view, EM_GETTEXTLENGTHEX, &gle as *const _ as usize, 0) as i32
}

/// Sin `EN_SELCHANGE` mientras se mueve la selección por programa:
/// si no, el botón parpadearía en cada repintado.
pub(super) fn text_end(view: HWND) -> i32 {
    let mask = send(view, EM_GETEVENTMASK, 0, 0);
    send(view, EM_SETEVENTMASK, 0, 0);
    let end = text_end_raw(view);
    send(view, EM_SETEVENTMASK, 0, mask);
    end
}

pub(crate) fn text_end_raw_pub(view: HWND) -> i32 { text_end_raw(view) }

/// Sustituye lo que hay desde `start` por `body` (RTF), sin mover al usuario si ha subido a leer.
/// La máscara de eventos se suspende durante la sustitución y el botón
/// de selección se actualiza una sola vez, al final, según la selección real.
pub(super) fn replace_from(hwnd: HWND, view: HWND, start: i32, body: &str, force_end: bool) {
    unsafe {
        let mask = send(view, EM_GETEVENTMASK, 0, 0);
        send(view, EM_SETEVENTMASK, 0, 0);
        let mut si = SCROLLINFO { cbSize: size_of::<SCROLLINFO>() as u32, fMask: SIF_ALL, ..Default::default() };
        let has = GetScrollInfo(view, SB_VERT, &mut si).is_ok();
        let bottom = force_end || !has || si.nPos + si.nPage as i32 >= si.nMax - 60;
        let (mut sel, mut pos) = (CHARRANGE::default(), POINT::default());
        send(view, EM_EXGETSEL, 0, &mut sel as *mut _ as isize);
        send(view, EM_GETSCROLLPOS, 0, &mut pos as *mut _ as isize);
        send(view, WM_SETREDRAW, 0, 0);

        let range = CHARRANGE { cpMin: start, cpMax: -1 };
        send(view, EM_EXSETSEL, 0, &range as *const _ as isize);
        let rtf = std::ffi::CString::new(md::document(body)).unwrap_or_default();
        let st = SETTEXTEX { flags: ST_SELECTION, codepage: 0 };
        // Con `ST_SELECTION` devuelve los caracteres copiados; 0 es fallo:
        // no se finge que el texto entró y se restaura lo anterior.
        let inserted = send(view, EM_SETTEXTEX, &st as *const _ as usize, rtf.as_ptr() as isize) != 0;

        if !inserted {
            send(view, EM_EXSETSEL, 0, &sel as *const _ as isize);
            send(view, EM_SETSCROLLPOS, 0, &pos as *const _ as isize);
        } else {
            if sel.cpMax > start || sel.cpMin == sel.cpMax {
                let end = text_end_raw(view);
                send(view, EM_EXSETSEL, 0, &CHARRANGE { cpMin: end, cpMax: end } as *const _ as isize);
            } else {
                send(view, EM_EXSETSEL, 0, &sel as *const _ as isize);
            }
            if bottom {
                send(view, WM_VSCROLL, SB_BOTTOM.0 as usize, 0);
            } else {
                send(view, EM_SETSCROLLPOS, 0, &pos as *const _ as isize);
            }
        }
        send(view, WM_SETREDRAW, 1, 0);
        send(view, EM_SETEVENTMASK, 0, mask);
        let _ = InvalidateRect(view, None, true);
    }
    update_selection_button(hwnd);
}

pub(super) fn append(hwnd: HWND, view: HWND, body: &str, force_end: bool) {
    let end = text_end(view);
    replace_from(hwnd, view, end, body, force_end);
}

/// Muestra «Traducir» solo si el texto OCR es otro idioma con claridad
/// y no se está respondiendo ya.
pub(super) fn refresh_translate_button(hwnd: HWND, text: &str) {
    // El texto se guarda siempre (aunque haya una respuesta en curso y
    // no se pueda mostrar): `finish` lo reevalúa al terminar.
    let show = with(hwnd, |c| {
        c.translate_text = text.to_string();
        if c.cancel.is_some() || c.translate_used {
            false
        } else {
            crate::language::should_translate(text, match crate::i18n::current() {
                crate::i18n::LanguageCode::En => "en",
                crate::i18n::LanguageCode::Es => "es",
                crate::i18n::LanguageCode::Gl => "gl",
            })
        }
    }) == Some(true);
    with(hwnd, |c| c.translate_visible = show);
    layout(hwnd);
}

pub(super) fn hide_translate_button(hwnd: HWND) {
    with(hwnd, |c| c.translate_visible = false);
    if let Some(h) = with(hwnd, |c| c.translate_btn) {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

pub(super) fn hide_enable_vision_button(hwnd: HWND) {
    with(hwnd, |c| c.enable_visible = false);
    if let Some(h) = with(hwnd, |c| c.enable_btn) {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

pub(super) fn show_enable_vision_button(hwnd: HWND) {
    with(hwnd, |c| c.enable_visible = true);
    layout(hwnd);
}

pub(super) fn vision_off_suggestion_text(model: &str, sees: Option<bool>) -> String {
    if sees == Some(true) {
        crate::i18n::t_current(crate::i18n::Key::VisionOffSuggestion).replace("{}", model)
    } else {
        crate::i18n::t_current(crate::i18n::Key::VisionOffSuggestionUnknown).into()
    }
}

// ---------- Conversación ----------

pub(super) fn flush(hwnd: HWND, final_text: bool) {
    if let Some((hwnd, view, start, text, template, sources, direct)) = with(hwnd, |c| {
        c.dirty = false;
        (c.hwnd, c.view, c.start, c.partial.clone(), c.search_template.clone(), c.pending_sources.clone(), c.pending_direct)
    }) {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_FLUSH);
        }
        if !text.is_empty() {
            let msg = Message { role: "assistant".into(), text, auto: false, sources, direct };
            replace_from(hwnd, view, start, &message_rtf(&msg, &template, final_text), false);
        }
    }
}

/// Cierra la respuesta en curso guardando lo recibido. Con `stopped`
/// (pulsó «Parar») no se pierde la pregunta aunque no haya texto.
pub(super) fn finish(hwnd: HWND, stopped: bool) {
    flush(hwnd, true);
    enum Outcome {
        /// Respuesta nueva guardada.
        New,
        /// Reintento sin texto: la respuesta anterior vuelve.
        Restored,
        /// Sin texto y sin respuesta anterior que restaurar.
        None,
        /// Parado sin texto: la pregunta del usuario se conserva.
        StoppedEmpty,
    }
    let outcome = with(hwnd, |c| {
        c.cancel = None;
        let text = std::mem::take(&mut c.partial);
        let sources = std::mem::take(&mut c.pending_sources);
        let direct = std::mem::take(&mut c.pending_direct);
        if text.trim().is_empty() {
            if let Some(prev) = c.stashed_prev.take() {
                // La vista no se ha tocado (sin deltas) y el historial
                // recupera la respuesta anterior, solo con texto.
                c.conv.messages.push(prev);
                if let Err(e) = c.conv.save() {
                    eprintln!("No se pudo guardar el historial: {e}");
                }
                Outcome::Restored
            } else if stopped {
                // Parado sin texto: la pregunta queda en el historial
                // (y vuelve a la caja) para reintentar; no se marca
                // como error ni se pierde.
                Outcome::StoppedEmpty
            } else {
                c.conv.messages.pop();
                Outcome::None
            }
        } else {
            let _ = c.stashed_prev.take();
            c.conv.messages.push(Message { role: "assistant".into(), text, auto: false, sources, direct });
            if let Err(e) = c.conv.save() {
                eprintln!("No se pudo guardar el historial: {e}");
            }
            Outcome::New
        }
    }).unwrap_or(Outcome::None);
    match outcome {
        Outcome::New => {
            // Tras el `flush` (que reescribe desde `start`): la
            // sugerencia se añade aquí, no se borra.
            if let Some((view, suggestion)) = with(hwnd, |c| c.view).zip(with(hwnd, |c| c.pending_vision_off_suggestion.take()).flatten()) {
                append(hwnd, view, &md::plain(&vision_off_suggestion_text(&suggestion.0, suggestion.1), md::MUTED), true);
            }
            // Con texto legible y envío desactivado, el botón sale
            // al terminar, no durante la respuesta.
            if with(hwnd, |c| c.shot.is_some() && c.pending_vision_off.is_some()) == Some(true) {
                show_enable_vision_button(hwnd);
            }
        }
        Outcome::Restored => {}
        Outcome::None => {
            with(hwnd, |c| {
                c.pending_vision_off_suggestion = None;
                c.pending_vision_off = None;
            });
        }
        Outcome::StoppedEmpty => {
            with(hwnd, |c| {
                c.pending_vision_off_suggestion = None;
                c.pending_vision_off = None;
            });
        }
    }
    if stopped {
        if let Some(view) = with(hwnd, |c| c.view) {
            append(hwnd, view, &md::plain(crate::i18n::t_current(crate::i18n::Key::AnswerStopped), md::MUTED), true);
        }
        if matches!(outcome, Outcome::StoppedEmpty) {
            if let (Some(t), Some(input)) = (with(hwnd, |c| c.conv.messages.last().filter(|m| m.role == "user").map(|m| m.text.clone())).flatten(), with(hwnd, |c| c.input)) {
                if window_text(input).is_empty() {
                    set_text(input, &t);
                    send(input, EM_SETSEL, t.encode_utf16().count(), t.encode_utf16().count() as isize);
                }
            }
        }
    }
    // La petición terminó: si «Traducir» no se usó y ya se conoce el
    // texto de la captura, se vuelve a evaluar (por si llegó con otra
    // respuesta en curso y `refresh_translate_button` no lo mostró).
    if let Some(text) = with(hwnd, |c| {
        if c.translate_used || c.translate_text.trim().is_empty() {
            None
        } else {
            Some(c.translate_text.clone())
        }
    }).flatten() {
        refresh_translate_button(hwnd, &text);
    }
    set_status(hwnd, &idle_status());
    refresh_send(hwnd);
    update_window_title(hwnd);
    schedule_destroy_if_idle(hwnd);
}

pub(super) fn stop(hwnd: HWND) {
    let running = with(hwnd, |c| {
        if let Some(f) = &c.ocr_cancel {
            f.request();
        }
        c.ocr_cancel = None;
        match &c.cancel {
            Some(f) => {
                f.request();
                true
            }
            None => false,
        }
    });
    if running == Some(true) {
        finish(hwnd, true);
    }
}

pub(super) fn set_status(hwnd: HWND, s: &str) {
    if let Some(hwnd) = with(hwnd, |c| {
        c.status = s.into();
        c.hwnd
    }) {
        unsafe {
            let _ = InvalidateRect(hwnd, Some(&areas(hwnd).status), true);
        }
    }
}

/// Reescribe los textos de los botones con el idioma actual (al
/// abrir y al cambiar el idioma en Ajustes, vía `config_changed`).
pub(super) fn retext_buttons(hwnd: HWND) {
    if let Some((hwnd, send, again, translate, enable, sel, save, save_as, copy, busy, select_text, text_back, text_copy, text_activate, text_stop)) = with(hwnd, |c| (
        c.hwnd, c.send, c.again, c.translate_btn, c.enable_btn, c.sel_btn, c.save_btn, c.save_as_btn, c.copy_btn, c.cancel.is_some(),
        c.select_text_btn, c.text_back_btn, c.text_copy_btn, c.text_activate_btn, c.text_stop_btn,
    )) {
        set_text(send, if busy { crate::i18n::t_current(crate::i18n::Key::Stop) } else { crate::i18n::t_current(crate::i18n::Key::Send) });
        set_text(again, crate::i18n::t_current(crate::i18n::Key::NewCapture));
        set_text(translate, crate::i18n::t_current(crate::i18n::Key::Translate));
        set_text(enable, crate::i18n::t_current(crate::i18n::Key::EnableAndRetry));
        set_text(sel, crate::i18n::t_current(crate::i18n::Key::SearchInBrowser));
        set_text(save, crate::i18n::t_current(crate::i18n::Key::Save));
        set_text(save_as, crate::i18n::t_current(crate::i18n::Key::SaveAs));
        set_text(copy, crate::i18n::t_current(crate::i18n::Key::Copy));
        set_text(select_text, crate::i18n::t_current(crate::i18n::Key::SelectText));
        set_text(text_back, crate::i18n::t_current(crate::i18n::Key::TextBack));
        set_text(text_copy, crate::i18n::t_current(crate::i18n::Key::TextCopyAll));
        set_text(text_activate, crate::i18n::t_current(crate::i18n::Key::TextActivate));
        set_text(text_stop, crate::i18n::t_current(crate::i18n::Key::Stop));
        // El ancho de los botones de captura se mide por texto
        // (`capture_button_rects`): sin relayout, un cambio de idioma
        // deja los botones con el ancho del idioma anterior y cortan.
        layout(hwnd);
        unsafe {
            for h in [send, again, translate, enable, sel, save, save_as, copy, select_text, text_back, text_copy, text_activate, text_stop] {
                let _ = InvalidateRect(h, None, true);
            }
            let _ = InvalidateRect(hwnd, None, true);
        }
    }
}

pub(super) fn on_enable_vision_click(hwnd: HWND) {
    if with(hwnd, |c| c.cancel.is_some()) == Some(true) {
        return;
    }
    let Some(retry) = with(hwnd, |c| c.pending_vision_off.take()).flatten() else { return };
    hide_enable_vision_button(hwnd);
    match crate::llm::enable_vision() {
        Ok(()) => {
            crate::settings::vision_enabled_from_chat();
            ask_mode_inner(hwnd, retry.text, retry.auto, retry.forced, retry.replace);
        }
        Err(e) => {
            // Sin fingir que se activó: el botón vuelve para reintentar
            // y el error se muestra en la conversación.
            with(hwnd, |c| c.pending_vision_off = Some(retry));
            show_enable_vision_button(hwnd);
            if let Some(view) = with(hwnd, |c| c.view) {
                append(hwnd, view, &md::plain(&e, md::ERROR), true);
            }
        }
    }
}

pub(super) fn refresh_send(hwnd: HWND) {
    if let Some((b, busy)) = with(hwnd, |c| (c.send, c.cancel.is_some())) {
        set_text(b, if busy { crate::i18n::t_current(crate::i18n::Key::Stop) } else { crate::i18n::t_current(crate::i18n::Key::Send) });
        unsafe {
            let _ = InvalidateRect(b, None, true);
        }
    }
}

pub(super) fn refresh_capture_buttons(hwnd: HWND) {
    if let Some((btns, has)) = with(hwnd, |c| ([c.save_btn, c.save_as_btn, c.copy_btn, c.select_text_btn], c.shot.is_some())) {
        for b in btns {
            unsafe {
                let _ = EnableWindow(b, if has { BOOL(1) } else { BOOL(0) });
            }
        }
    }
}

// ---------- Vista «Seleccionar texto» ----------

/// Cancela la lectura en curso (si la hay) y descarta su estado: los
/// resultados con la generación anterior no se aplican.

pub(super) unsafe fn round_rect(dc: HDC, r: &RECT, color: COLORREF, radius: i32) {
    let (b, p) = (CreateSolidBrush(color), CreatePen(PS_SOLID, 1, color));
    let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    let _ = DeleteObject(b);
    let _ = DeleteObject(p);
}

pub(super) unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    let a = areas(hwnd);
    let dpi = dpi_of(hwnd);
    round_rect(dc, &a.panel, PANEL, scale(14, dpi));
    let small = shared_pair(dpi).small;
    // Con la vista de texto abierta, la foto y el estado principal no
    // se pintan por debajo: solo queda la vista y sus botones.
    with(hwnd, |c| {
        if c.text_active {
            // Error de la vista de texto, fuera del RichEdit: su hueco
            // lo reserva `layout(hwnd)` y aquí se dibuja la línea.
            if let Some(e) = &c.text_error {
                let mut client = RECT::default();
                unsafe { let _ = GetClientRect(hwnd, &mut client); }
                let show_activate = c.text_state.as_ref().is_some_and(|s| s.show_activate());
                let (_, _, _, _, error) = text_view::text_layout_measured(client, dpi, show_activate, true);
                if let Some(mut r) = error {
                    let old = SelectObject(dc, small);
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, theme::WARN);
                    let mut t = wide(e);
                    t.pop();
                    DrawTextW(dc, &mut t, &mut r, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX);
                    SelectObject(dc, old);
                }
            }
            return;
        }
        if let Some(t) = &c.thumb {
            let (w, h) = (t.w as i32, t.h as i32);
            let r = drawn_thumb_rect(a.thumb, w, h);
            SetDIBitsToDevice(dc, r.left, r.top, t.w, t.h, 0, 0, 0, t.h, t.px.as_ptr() as _, &bitmap_info(w, h), DIB_RGB_COLORS);
        }
        let old = SelectObject(dc, small);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, MUTED);
        let mut r = a.status;
        if c.translate_visible {
            r.right = (a.translate.left - scale(12, dpi)).min(r.right);
        }
        let mut t = wide(&c.status);
        t.pop();
        DrawTextW(dc, &mut t, &mut r, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        SelectObject(dc, old);
    });
    let _ = EndPaint(hwnd, &ps);
}

pub(super) unsafe fn draw_button(d: &DRAWITEMSTRUCT) {
    let primary = matches!(d.CtlID as usize, ID_SEND | ID_TEXT_STOP);
    let dpi = dpi_of(d.hwndItem);
    let back = CreateSolidBrush(if primary { PANEL } else { BG });
    FillRect(d.hDC, &d.rcItem, back);
    let _ = DeleteObject(back);
    let pressed = d.itemState.0 & ODS_SELECTED.0 != 0;
    let is_stop = d.CtlID as usize == ID_TEXT_STOP || (d.CtlID as usize == ID_SEND && with(root(d.hwndItem), |c| c.cancel.is_some()).unwrap_or(false));
    let color = match (is_stop, primary, pressed) {
        (true, _, false) => theme::STOP_RED,
        (true, _, true) => theme::STOP_RED_PRESSED,
        (_, true, false) => ACCENT,
        (_, true, true) => theme::ACCENT_PRESSED,
        (_, false, false) => PANEL,
        (_, false, true) => COLORREF(0x453c3a),
    };
    round_rect(d.hDC, &d.rcItem, color, scale(10, dpi));
    let font = shared_pair(dpi).small;
    let old = SelectObject(d.hDC, font);
    SetBkMode(d.hDC, TRANSPARENT);
    let disabled = d.itemState.0 & ODS_DISABLED.0 != 0;
    SetTextColor(d.hDC, if primary { COLORREF(0xffffff) } else if disabled { theme::DISABLED } else { FG });
    let (mut t, r) = (wide(&window_text(d.hwndItem)), d.rcItem);
    t.pop();
    match d.CtlID as usize {
        ID_SAVE | ID_SAVE_AS | ID_COPY_CAPTURE | ID_SELECT_TEXT => {
            let glyph = match d.CtlID as usize {
                ID_SAVE => '\u{e74e}',
                ID_SAVE_AS => '\u{e792}',
                ID_SELECT_TEXT => '\u{e762}',
                _ => '\u{e8c8}',
            };
            let icon_font = unsafe { theme::icon_font(dpi) };
            let irect = RECT { left: r.left + scale(6, dpi), top: r.top, right: r.left + scale(30, dpi), bottom: r.bottom };
            unsafe { theme::glyph(d.hDC, icon_font, glyph, &irect, if disabled { theme::DISABLED } else { FG }) };
            let _ = DeleteObject(icon_font);
            let mut tr = r;
            tr.left = r.left + scale(30, dpi);
            let _ = DrawTextW(d.hDC, &mut t, &mut tr, DT_SINGLELINE | DT_VCENTER);
        }
        _ if is_stop => {
            // «Parar» distinguible de «Enviar» sin depender solo del
            // texto: texto, hueco y cuadrado centrados juntos en el
            // botón (medido con la fuente ya seleccionada).
            let mut sz = SIZE { cx: 0, cy: 0 };
            let _ = GetTextExtentPoint32W(d.hDC, &t, &mut sz);
            let (mut text_r, sq_rect) = text_view::stop_group_rect(r, sz.cx, dpi);
            let _ = DrawTextW(d.hDC, &mut t, &mut text_r, DT_SINGLELINE | DT_VCENTER);
            let brush = CreateSolidBrush(COLORREF(0xffffff));
            let _ = FillRect(d.hDC, &sq_rect, brush);
            let _ = DeleteObject(brush);
        }
        _ => {
            let mut tr = r;
            let _ = DrawTextW(d.hDC, &mut t, &mut tr, DT_SINGLELINE | DT_CENTER | DT_VCENTER);
        }
    }
    SelectObject(d.hDC, old);
    if d.itemState.0 & ODS_FOCUS.0 != 0 {
        let i = scale(3, dpi);
        let f = RECT { left: r.left + i, top: r.top + i, right: r.right - i, bottom: r.bottom - i };
        let _ = DrawFocusRect(d.hDC, &f);
    }
}
