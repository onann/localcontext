use super::*;
use super::{window::*, layout::*, render::*, request::*, textview::*, capture::*, selection::*};

pub(super) extern "system" fn input_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        let key = wp.0 as u16;
        let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
        match msg {
            WM_KEYDOWN if key == VK_RETURN.0 && !shift => {
                submit(root(h));
                return LRESULT(0);
            }
            WM_CHAR if (key == 13 && !shift) || key == 27 || key == 9 => return LRESULT(0),
            WM_KEYDOWN if key == VK_ESCAPE.0 => {
                close_window(root(h));
                return LRESULT(0);
            }
            WM_PAINT => {
                let r = DefSubclassProc(h, msg, wp, lp);
                if GetWindowTextLengthW(h) == 0 {
                    let dc = GetDC(h);
                    let old = SelectObject(dc, HGDIOBJ(send(h, WM_GETFONT, 0, 0) as *mut _));
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, MUTED);
                    let mut rc = RECT::default();
                    let _ = GetClientRect(h, &mut rc);
                    let mut t = wide(crate::i18n::t_current(crate::i18n::Key::QuestionPlaceholder));
                    t.pop();
                    DrawTextW(dc, &mut t, &mut rc, DT_LEFT | DT_NOPREFIX);
                    SelectObject(dc, old);
                    ReleaseDC(h, dc);
                }
                return r;
            }
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

pub(super) extern "system" fn view_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        match msg {
            WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
                close_window(root(h));
                return LRESULT(0);
            }
            // Copiar sin el U+200B ni la parte oculta: Ctrl+C, Ctrl+Insert
            // y WM_COPY (también desde el menú contextual) se interceptan.
            WM_KEYDOWN if (wp.0 as u16 == VK_C.0 || wp.0 as u16 == VK_INSERT.0)
                && GetKeyState(VK_CONTROL.0 as i32) < 0
            => {
                copy_visible_selection(h);
                return LRESULT(0);
            }
            WM_COPY => {
                copy_visible_selection(h);
                return LRESULT(0);
            }
            WM_CONTEXTMENU => {
                // `WM_CONTEXTMENU` ya trae coordenadas de pantalla; solo
                // si `lParam` es -1 (teclado) se usa la posición de la
                // selección. Mayús+F10 llega como `WM_SYSKEYDOWN`: no se
                // maneja a mano para no abrir el menú dos veces.
                if let Some(pt) = context_menu_point(lp.0) {
                    show_view_menu(root(h), h, pt);
                } else {
                    let mut range = CHARRANGE::default();
                    let _ = send(h, EM_EXGETSEL, 0, &mut range as *mut _ as isize);
                    let mut pt = POINT::default();
                    let _ = send(h, EM_POSFROMCHAR, range.cpMax as usize, &mut pt as *mut _ as isize);
                    let _ = ClientToScreen(h, &mut pt);
                    show_view_menu(root(h), h, pt);
                }
                return LRESULT(0);
            }
            WM_VSCROLL | WM_MOUSEWHEEL => {
                hide_selection_button(root(h));
            }
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

pub(super) extern "system" fn text_view_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        if msg == WM_KEYDOWN && wp.0 as u16 == VK_ESCAPE.0 {
            close_text_view(root(h));
            return LRESULT(0);
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

pub(super) extern "system" fn text_button_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        if msg == WM_KEYDOWN && wp.0 as u16 == VK_ESCAPE.0 {
            close_text_view(root(h));
            return LRESULT(0);
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

pub(super) extern "system" fn stream_out_callback(_cookie: usize, pbbuff: *mut u8, cb: i32, pcb: *mut i32) -> u32 {
    unsafe {
        if !pbbuff.is_null() && cb > 0 {
            STREAM_OUT.with(|v| v.borrow_mut().extend_from_slice(std::slice::from_raw_parts(pbbuff, cb as usize)));
        }
        if !pcb.is_null() {
            *pcb = cb;
        }
    }
    0
}

pub extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_APP_EVENT => {
                let (id, gen, event) = *Box::from_raw(lp.0 as *mut (WindowId, usize, Event));
                if is_current(hwnd, id) {
                    on_event(hwnd, id, gen, event);
                }
                return LRESULT(0);
            }
            WM_APP_OCR_DETECTED => {
                let (window_id, ocr_id, text) = *Box::from_raw(lp.0 as *mut (WindowId, String, String));
                // Solo vale para la captura que lo pidió: si el usuario ya
                // hizo otra, el texto antiguo no contamina la nueva.
                let current = is_current(hwnd, window_id)
                    && with(hwnd, |c| ocr_belongs(&ocr_id, &c.conv.id)).unwrap_or(false);
                if current && !text.trim().is_empty() {
                    with(hwnd, |c| {
                        if c.conv.ocr.is_none() {
                            c.conv.ocr = Some(text.clone());
                        }
                    });
                    refresh_translate_button(hwnd, &text);
                }
                return LRESULT(0);
            }
            WM_APP_TEXT_EVENT => {
                let (window_id, gen, event) = *Box::from_raw(lp.0 as *mut (WindowId, usize, TextEvent));
                if !is_current(hwnd, window_id) {
                    return LRESULT(0);
                }
                let cache_ai = match &event {
                    TextEvent::Done(t) => Some(text_view::AiState::Done(t.clone())),
                    TextEvent::Truncated(t) => Some(text_view::AiState::DoneIncomplete(t.clone())),
                    TextEvent::NoText => Some(text_view::AiState::NoText),
                    _ => None,
                };
                let applied = with(hwnd, |c| {
                    if c.text_active && c.text_gen == gen {
                        c.text_state.as_mut().map(|s| s.apply_event(gen, event))
                    } else {
                        None
                    }
                }).flatten().unwrap_or(false);
                if applied {
                    if let Some(ai) = cache_ai {
                        store_text_cache_ai(hwnd, ai);
                    }
                    render_text_view(hwnd);
                    layout(hwnd);
                }
                return LRESULT(0);
            }
            WM_APP_TEXT_OCR => {
                let (window_id, gen, result) = *Box::from_raw(lp.0 as *mut (WindowId, usize, Result<String, String>));
                if !is_current(hwnd, window_id) {
                    return LRESULT(0);
                }
                let cache_ocr = result.as_ref().ok().cloned();
                let applied = with(hwnd, |c| {
                    if c.text_active && c.text_gen == gen {
                        c.text_state.as_mut().map(|s| s.apply_ocr(gen, result))
                    } else {
                        None
                    }
                }).flatten().unwrap_or(false);
                if applied {
                    if let Some(t) = cache_ocr {
                        store_text_cache_ocr(hwnd, t);
                    }
                    render_text_view(hwnd);
                    layout(hwnd);
                }
                return LRESULT(0);
            }
            WM_APP_TEXT_VISION => {
                let (window_id, gen, result) = *Box::from_raw(lp.0 as *mut (WindowId, usize, Option<bool>));
                if !is_current(hwnd, window_id) {
                    return LRESULT(0);
                }
                let should_launch = with(hwnd, |c| {
                    if c.text_active && c.text_gen == gen {
                        if let Some(s) = &mut c.text_state {
                            if s.apply_vision_probe(gen, result) {
                                return s.ai_is_pending();
                            }
                        }
                    }
                    false
                }).unwrap_or(false);
                if should_launch {
                    if let Some((shot, cancel, window_id)) = with(hwnd, |c| {
                        c.shot.as_ref().and_then(|shot| {
                            c.text_cancel.as_ref().map(|cancel| (shot.clone(), cancel.clone(), c.id))
                        })
                    }).flatten() {
                        layout(hwnd);
                        render_text_view(hwnd);
                        launch_text_ai(hwnd, shot, Config::load(), gen, window_id, cancel);
                        return LRESULT(0);
                    }
                }
                render_text_view(hwnd);
                layout(hwnd);
                return LRESULT(0);
            }
            WM_APP_CAPTURE_RESULT => {
                let (window_id, msg) = *Box::from_raw(lp.0 as *mut (WindowId, String));
                // Sin pisar el estado de una respuesta en curso.
                if is_current(hwnd, window_id) && with(hwnd, |c| c.cancel.is_none()) == Some(true) {
                    set_status(hwnd, &msg);
                    // Vuelve al estado normal a los pocos segundos.
                    let _ = SetTimer(hwnd, TIMER_STATUS, 4_000, None);
                }
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_STATUS => {
                let _ = KillTimer(hwnd, TIMER_STATUS);
                if with(hwnd, |c| c.cancel.is_none()) == Some(true) {
                    set_status(hwnd, &idle_status());
                }
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_TEXT_COPY => {
                let _ = KillTimer(hwnd, TIMER_TEXT_COPY);
                let had_error = with(hwnd, |c| {
                    let had = c.text_error.is_some();
                    c.text_copied = false;
                    c.text_error = None;
                    had
                }).unwrap_or(false);
                if had_error {
                    layout(hwnd);
                }
                refresh_text_copy_button(hwnd);
                let _ = InvalidateRect(hwnd, None, true);
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_FLUSH => {
                flush(hwnd, false);
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_HIDE => {
                let _ = KillTimer(hwnd, TIMER_HIDE);
                if crate::overlay::is_open() {
                    // Con el selector abierto no se destruye: se reprograma.
                    let _ = SetTimer(hwnd, TIMER_HIDE, 60_000, None);
                } else if hide_still_idle(hwnd) {
                    destroy_chat(hwnd);
                }
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_TRIM => {
                let _ = KillTimer(hwnd, TIMER_TRIM);
                let hidden_idle = with(hwnd, |c| (c.cancel.is_none(), c.hwnd)).is_some_and(|(idle, h)| {
                    idle && !IsWindowVisible(h).as_bool()
                });
                if hidden_idle && !crate::overlay::is_open() {
                    trim_working_set();
                }
                return LRESULT(0);
            }
            WM_CONTEXTMENU => {
                // Solo sobre la ventana (no sobre hijos) y solo si el
                // punto cae en la miniatura dibujada, no en su hueco.
                if wp.0 == hwnd.0 as usize {
                    if let Some(pt) = context_menu_point(lp.0) {
                        let mut pt = pt;
                        let _ = ScreenToClient(hwnd, &mut pt);
                        let inside = with(hwnd, |c| {
                            c.shot.is_some()
                                && c.thumb.as_ref().is_some_and(|th| {
                                    let r = drawn_thumb_rect(areas(hwnd).thumb, th.w as i32, th.h as i32);
                                    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
                                })
                        })
                        .unwrap_or(false);
                        if inside {
                            let mut screen_pt = pt;
                            let _ = ClientToScreen(hwnd, &mut screen_pt);
                            show_capture_menu(hwnd, screen_pt);
                        }
                        return LRESULT(0);
                    }
                }
            }
            WM_PAINT => {
                paint(hwnd);
                return LRESULT(0);
            }
            WM_ERASEBKGND => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let b = CreateSolidBrush(BG);
                FillRect(HDC(wp.0 as *mut _), &r, b);
                let _ = DeleteObject(b);
                return LRESULT(1);
            }
            WM_SIZE => {
                layout(hwnd);
                make_thumb(hwnd);
                let _ = InvalidateRect(hwnd, None, true);
                return LRESULT(0);
            }
            WM_GETMINMAXINFO => {
                let m = &mut *(lp.0 as *mut MINMAXINFO);
                let dpi = dpi_of(hwnd);
                m.ptMinTrackSize = POINT { x: scale(360, dpi), y: scale(420, dpi) };
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                let r = &*(lp.0 as *const RECT);
                fonts(hwnd);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                return LRESULT(0);
            }
            WM_CTLCOLOREDIT => {
                let dc = HDC(wp.0 as *mut _);
                SetTextColor(dc, FG);
                SetBkColor(dc, PANEL);
                SetDCBrushColor(dc, PANEL);
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            WM_DRAWITEM => {
                draw_button(&*(lp.0 as *const DRAWITEMSTRUCT));
                return LRESULT(1);
            }
            WM_NOTIFY => {
                let h = &*(lp.0 as *const NMHDR);
                if h.code == EN_LINK {
                    open_link(h.hwndFrom, &*(lp.0 as *const ENLINK));
                } else if h.code == EN_SELCHANGE {
                    update_selection_button(hwnd);
                }
            }
            WM_COMMAND => {
                let (id, code) = (wp.0 & 0xffff, (wp.0 >> 16) as u32);
                // Los desplazamientos llegan por `WM_COMMAND` con el
                // identificador de la vista: `EN_HSCROLL` / `EN_VSCROLL`
                // (no hay un `EN_SCROLL` por `WM_NOTIFY`).
                if HWND(lp.0 as *mut _) == with(hwnd, |c| c.view).unwrap_or_default() && matches!(code, EN_HSCROLL | EN_VSCROLL) {
                    hide_selection_button(hwnd);
                    return LRESULT(0);
                }
                match id {
                    ID_SEND if code == BN_CLICKED => {
                        if with(hwnd, |c| c.cancel.is_some()) == Some(true) {
                            stop(hwnd);
                        } else {
                            submit(hwnd);
                        }
                        if let Some(i) = with(hwnd, |c| c.input) {
                            let _ = SetFocus(i);
                        }
                    }
                    ID_NEW if code == BN_CLICKED => {
                        if let Some(o) = with(hwnd, |c| c.owner) {
                            let _ = PostMessageW(o, WM_APP_CAPTURE, WPARAM(0), LPARAM(0));
                        }
                    }
                    ID_SEL if code == BN_CLICKED => {
                        on_selection_button_click(hwnd);
                    }
                    ID_SAVE if code == BN_CLICKED => on_save_click(hwnd),
                    ID_SAVE_AS if code == BN_CLICKED => on_save_as_click(hwnd),
                    ID_COPY_CAPTURE if code == BN_CLICKED => on_copy_click(hwnd),
                    ID_SELECT_TEXT if code == BN_CLICKED => open_text_view(hwnd),
                    ID_TEXT_BACK if code == BN_CLICKED => close_text_view(hwnd),
                    ID_TEXT_COPY_ALL if code == BN_CLICKED => on_text_copy_all_click(hwnd),
                    ID_TEXT_ACTIVATE if code == BN_CLICKED => on_text_activate_click(hwnd),
                    ID_TEXT_STOP if code == BN_CLICKED => stop_text_reading(hwnd),
                    ID_ENABLE_VISION if code == BN_CLICKED => {
                        on_enable_vision_click(hwnd);
                    }
                    ID_TRANSLATE if code == BN_CLICKED => {
                        // Solo si no hay respuesta en curso: un clic lanza
                        // la acción directa y el botón no vuelve en esta captura.
                        if with(hwnd, |c| c.cancel.is_none()) == Some(true) {
                            with(hwnd, |c| c.translate_used = true);
                            hide_translate_button(hwnd);
                            let target = crate::i18n::current().own_name();
                            ask_mode(hwnd, crate::i18n::t_current(crate::i18n::Key::TranslateTo).replace("{}", target), false, Some(crate::harness::Mode::AccionDirecta));
                        }
                    }
                    ID_INPUT if code == EN_CHANGE => {
                        hide_selection_button(hwnd);
                        let _ = InvalidateRect(HWND(lp.0 as *mut _), None, true);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_ACTIVATE if wp.0 & 0xffff != 0 => {
                touch(hwnd);
                if let Some(i) = with(hwnd, |c| c.input) {
                    let _ = SetFocus(i);
                }
                return LRESULT(0);
            }
            // Cerrar para y guarda el borrador; si queda texto, la
            // ventana se destruye y el borrador se recupera al reabrir.
            WM_CLOSE => {
                close_window(hwnd);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}
