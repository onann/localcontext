use super::*;
use super::{selection::*};

pub(super) fn side_x(r: RECT, a: RECT, w: i32, gap: i32) -> i32 {
    let x = if r.right + gap + w <= a.right {
        r.right + gap
    } else if r.left - gap - w >= a.left {
        r.left - gap - w
    } else {
        a.right - w - gap
    };
    x.clamp(a.left, (a.right - w).max(a.left))
}

/// A la derecha de la selección si cabe; si no, a la izquierda; si no, en la esquina del monitor.
pub(super) fn place(hwnd: HWND, r: RECT) {
    unsafe {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi);
        let a = mi.rcWork;
        // Primero al monitor de destino, para que adopte su DPI y con él su tamaño.
        let _ = SetWindowPos(hwnd, None, a.left, a.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        let mut wr = RECT::default();
        let _ = GetWindowRect(hwnd, &mut wr);
        let (w, h) = ((wr.right - wr.left).min(a.right - a.left), (wr.bottom - wr.top).min(a.bottom - a.top));
        let gap = scale(12, dpi_of(hwnd));
        let x = side_x(r, a, w, gap);
        let y = r.top.min(a.bottom - h - gap).max(a.top);
        let candidate = RECT { left: x, top: y, right: x + w, bottom: y + h };
        let mut existing = Vec::new();
        for h in all_hwnds() {
            if h == hwnd {
                continue;
            }
            // Solo abiertas: las cerradas no cuentan; las ocultas para
            // capturar cuentan con la posición guardada en la foto.
            let chat_id = with(h, |c| c.id);
            let saved = chat_id.and_then(|id| {
                CAPTURE_SNAPSHOT.with(|s| {
                    s.borrow().as_ref().and_then(|snap| {
                        snap.chats.iter().find(|c| c.hwnd == h && c.id == id).map(|c| c.rect)
                    })
                })
            });
            match saved {
                Some(er) => existing.push(er),
                None => {
                    if with(h, |c| c.window_state == WindowState::Closed).unwrap_or(false) {
                        continue;
                    }
                    let mut er = RECT::default();
                    if GetWindowRect(h, &mut er).is_ok() {
                        existing.push(er);
                    }
                }
            }
        }
        let placed = crate::chat_windows::cascade_position(candidate, a, &existing, (scale(28, dpi_of(hwnd)), scale(28, dpi_of(hwnd))));
        let _ = SetWindowPos(hwnd, None, placed.left, placed.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

pub(super) struct Areas {
    pub(super) thumb: RECT,
    pub(super) save: RECT,
    pub(super) save_as: RECT,
    pub(super) copy: RECT,
    pub(super) select_text: RECT,
    pub(super) view: RECT,
    pub(super) status: RECT,
    pub(super) again: RECT,
    pub(super) translate: RECT,
    pub(super) panel: RECT,
    pub(super) input: RECT,
    pub(super) send: RECT,
}

pub(super) fn areas(hwnd: HWND) -> Areas {
    let mut c = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut c);
    }
    let dpi = dpi_of(hwnd);
    let s = |v| scale(v, dpi);
    let (l, r) = (s(14), c.right - s(14));
    let panel = RECT { left: l, top: c.bottom - s(14) - s(68), right: r, bottom: c.bottom - s(14) };
    let row = RECT { left: l, top: panel.top - s(36), right: r, bottom: panel.top - s(8) };
    let btns = capture_button_rects(l, dpi, r - l);
    // Una fila: la foto en s(46)–s(166); dos filas: s(82)–s(202).
    // La vista empieza 8 px tras la foto, en ambos casos.
    let photo_top = if btns[3].top == s(10) { s(46) } else { s(82) };
    let photo_bottom = photo_top + s(120);
    Areas {
        thumb: RECT { left: l, top: photo_top, right: r, bottom: photo_bottom },
        save: btns[0],
        save_as: btns[1],
        copy: btns[2],
        select_text: btns[3],
        view: RECT { left: l, top: photo_bottom + s(8), right: r, bottom: (row.top - s(6)).max(photo_bottom + s(9)) },
        status: RECT { right: r - s(120), ..row },
        again: RECT { left: r - s(112), ..row },
        // A la izquierda de «Nueva captura», sin solaparse a ningún DPI.
        translate: RECT { left: r - s(236), right: r - s(124), ..row },
        input: RECT { left: panel.left + s(12), top: panel.top + s(10), right: panel.right - s(96), bottom: panel.bottom - s(8) },
        send: RECT { left: panel.right - s(84), top: panel.bottom - s(42), right: panel.right - s(10), bottom: panel.bottom - s(10) },
        panel,
    }
}

/// Ancho de un botón de captura: icono `s(30)` + texto medido con la
/// fuente real (`make_font(12, dpi)`) + `s(8)` de relleno.
pub(super) fn capture_button_width(text: &str, dpi: u32) -> i32 {
    unsafe {
        let dc = GetDC(None);
        if dc.0.is_null() {
            return scale(100, dpi);
        }
        let font = make_font(12, dpi, false);
        let mut t = wide(text);
        t.pop();
        let mut sz = SIZE { cx: 0, cy: 0 };
        let old = SelectObject(dc, font);
        let _ = GetTextExtentPoint32W(dc, &t, &mut sz);
        let _ = SelectObject(dc, old);
        let _ = DeleteObject(font);
        let _ = ReleaseDC(None, dc);
        scale(30, dpi) + sz.cx + scale(8, dpi)
    }
}

/// Botones de captura ENCIMA de la foto, alineados a la izquierda desde
/// `l` con hueco 8. Si los cuatro caben en `available` (el ancho entre
/// márgenes), van en una fila `s(10)`–`s(38)`; si no, los tres primeros
/// en esa fila y «Seleccionar texto» en la siguiente, `s(46)`–`s(74)`.
pub(super) fn capture_button_rects(l: i32, dpi: u32, available: i32) -> [RECT; 4] {
    let s = |v| scale(v, dpi);
    let gap = s(8);
    let w = [
        capture_button_width(crate::i18n::t_current(crate::i18n::Key::Save), dpi),
        capture_button_width(crate::i18n::t_current(crate::i18n::Key::SaveAs), dpi),
        capture_button_width(crate::i18n::t_current(crate::i18n::Key::Copy), dpi),
        capture_button_width(crate::i18n::t_current(crate::i18n::Key::SelectText), dpi),
    ];
    let one_row = w.iter().sum::<i32>() + 3 * gap <= available;
    let mut out = [RECT::default(); 4];
    let mut x = l;
    for (i, wi) in w.iter().enumerate() {
        let (top, bottom) = if one_row || i < 3 { (s(10), s(38)) } else { (s(46), s(74)) };
        out[i] = RECT { left: x, top, right: x + *wi, bottom };
        x = x + *wi + gap;
        if !one_row && i == 2 {
            x = l;
        }
    }
    out
}

/// Rectángulo real de la miniatura dibujada: a la izquierda de la
/// zona y centrada verticalmente. Solo sobre él se abre el menú de
/// la captura, no sobre el hueco vacío de la zona.
pub(super) fn drawn_thumb_rect(area: RECT, w: i32, h: i32) -> RECT {
    let y = area.top + (area.bottom - area.top - h) / 2;
    RECT { left: area.left, top: y, right: area.left + w, bottom: y + h }
}

pub(super) fn layout(hwnd: HWND) {
    let Some((hwnd, kids, visible, enable_visible, text_active)) = with(hwnd, |c| {
        (
            c.hwnd,
            [c.view, c.input, c.send, c.again, c.translate_btn, c.save_btn, c.save_as_btn, c.copy_btn, c.enable_btn, c.select_text_btn],
            c.translate_visible,
            c.enable_visible,
            c.text_active,
        )
    }) else { return };
    if text_active {
        let Some((tv, back, copy, activate, stop_btn)) = with(hwnd, |c| (c.text_view, c.text_back_btn, c.text_copy_btn, c.text_activate_btn, c.text_stop_btn)) else { return };
        let (show_activate, has_copy, busy) = with(hwnd, |c| c.text_state.as_ref().map(|s| (s.show_activate(), s.copy_all_text().is_some(), s.is_busy()))).flatten().unwrap_or((false, false, false));
        let mut c = RECT::default();
        unsafe { let _ = GetClientRect(hwnd, &mut c); }
        let show_error = with(hwnd, |c| c.text_error.is_some()).unwrap_or(false);
        let (v, b, cp, act, _error) = text_view::text_layout_measured(c, dpi_of(hwnd), show_activate, show_error);
        for (h, r) in [(tv, v), (back, b), (copy, cp)] {
            unsafe {
                let _ = SetWindowPos(h, None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
        }
        unsafe {
            let _ = EnableWindow(copy, if has_copy { BOOL(1) } else { BOOL(0) });
            if let Some(r) = act {
                let _ = SetWindowPos(activate, None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            } else {
                let _ = ShowWindow(activate, SW_HIDE);
            }
            // «Parar» en la misma fila, a la izquierda de «Copiar todo»
            // y solo mientras la lectura de la IA está en curso.
            let dpi = dpi_of(hwnd);
            let stop_w = text_view::stop_button_width(crate::i18n::t_current(crate::i18n::Key::Stop), dpi);
            let right = cp.left - scale(8, dpi);
            let left = right - stop_w.max(1);
            let fits = busy && left > act.map(|r| r.right + scale(8, dpi)).unwrap_or(b.right + scale(8, dpi));
            if fits {
                let _ = SetWindowPos(stop_btn, None, left, cp.top, (right - left).max(1), cp.bottom - cp.top, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            } else {
                let _ = ShowWindow(stop_btn, SW_HIDE);
            }
        }
        unsafe {
            for h in kids {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
        hide_selection_button(hwnd);
        return;
    }
    let a = areas(hwnd);
    for (h, r) in kids.into_iter().zip([a.view, a.input, a.send, a.again, a.translate, a.save, a.save_as, a.copy, a.translate, a.select_text]) {
        unsafe {
            // SW_SHOWWINDOW: sin él, los hijos ocultados por la vista de
            // texto seguirían ocultos al volver (solo «Traducir» y
            // «Activar» se muestran aparte, según su estado).
            let _ = SetWindowPos(h, None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }
    unsafe {
        let _ = ShowWindow(kids[4], if visible { SW_SHOWNORMAL } else { SW_HIDE });
        let _ = ShowWindow(kids[8], if enable_visible { SW_SHOWNORMAL } else { SW_HIDE });
    }
    if let Some([tv, back, copy, activate, stop_btn]) = with(hwnd, |c| [c.text_view, c.text_back_btn, c.text_copy_btn, c.text_activate_btn, c.text_stop_btn]) {
        unsafe {
            for h in [tv, back, copy, activate, stop_btn] {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
    hide_selection_button(hwnd);
}

/// La miniatura se reescala una vez, no en cada repintado.
pub(super) fn make_thumb(hwnd: HWND) {
    with(hwnd, |c| {
        let r = areas(c.hwnd).thumb;
        c.thumb = c.shot.as_ref().map(|s| s.fitted((r.right - r.left).max(1) as u32, (r.bottom - r.top) as u32));
    });
}

