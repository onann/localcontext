//! Dibujo owner-drawn de interruptores y botones de Ajustes.

use super::*;

fn draw_toggle(d: &DRAWITEMSTRUCT, on: bool) {
    unsafe {
        let dpi = if let Some(u) = ui() { u.dpi } else { GetDpiForWindow(d.hwndItem) };
        let s = |v| scale(v, dpi);
        theme::fill_rect_color(d.hDC, &d.rcItem, theme::BG);
        let tw = s(42);
        let th = s(22);
        let track = RECT { left: d.rcItem.left + s(6), top: d.rcItem.top + (d.rcItem.bottom - d.rcItem.top - th) / 2, right: d.rcItem.left + s(6) + tw, bottom: d.rcItem.top + (d.rcItem.bottom - d.rcItem.top - th) / 2 + th };
        theme::round_rect_fill(d.hDC, &track, if on { theme::ACCENT } else { theme::SELECTED }, th / 2);
        let knob_d = th - s(6);
        let kx = if on { track.right - s(3) - knob_d } else { track.left + s(3) };
        let knob = RECT { left: kx, top: track.top + s(3), right: kx + knob_d, bottom: track.top + s(3) + knob_d };
        theme::round_rect_fill(d.hDC, &knob, COLORREF(0xffffff), knob_d / 2);
        let text_r = RECT { left: track.right + s(10), top: d.rcItem.top, right: d.rcItem.right, bottom: d.rcItem.bottom };
        let font = if let Some(u) = ui() { u.small } else { HFONT::default() };
        theme::text(d.hDC, font, &window_text(d.hwndItem), &text_r, if theme::item_disabled(d) { theme::DISABLED } else { theme::FG }, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        if d.itemState.0 & ODS_FOCUS.0 != 0 {
            let _ = DrawFocusRect(d.hDC, &d.rcItem);
        }
    }
}

pub(super) fn draw_button(d: &DRAWITEMSTRUCT) {
    unsafe {
        let dpi = if let Some(u) = ui() { u.dpi } else { GetDpiForWindow(d.hwndItem) };
        let s = |v| scale(v, dpi);
        let id = d.CtlID as usize;
        if (ID_PROV_BASE..ID_PROV_BASE + 9).contains(&id) {
            if (id - ID_PROV_BASE) % 3 == 0 {
                let on = PROVIDERS.with_borrow(|v| v.iter().find(|p| p.toggle == d.hwndItem).map(|p| p.enabled).unwrap_or(false));
                draw_toggle(d, on);
                return;
            }
            // Subir/bajar: glifo de chevrón centrado.
            let up = (id - ID_PROV_BASE) % 3 == 1;
            let disabled = theme::item_disabled(d);
            theme::fill_rect_color(d.hDC, &d.rcItem, theme::BG);
            theme::round_rect_bordered(d.hDC, &d.rcItem, if theme::item_active(d) { theme::SELECTED } else { theme::PANEL }, theme::BORDER, s(6));
            let ifont = theme::icon_font(dpi);
            theme::glyph(d.hDC, ifont, if up { '\u{e70e}' } else { '\u{e70d}' }, &d.rcItem, if disabled { theme::DISABLED } else { theme::FG });
            let _ = DeleteObject(ifont);
            if d.itemState.0 & ODS_FOCUS.0 != 0 {
                let _ = DrawFocusRect(d.hDC, &d.rcItem);
            }
            return;
        }
        if id == ID_VISION_ON || id == ID_WEB_ON || id == ID_DIAG_ON {
            let on = if let Some(u) = ui() {
                if id == ID_VISION_ON { u.vision_state } else if id == ID_WEB_ON { u.web_state } else { u.diag_state }
            } else { false };
            draw_toggle(d, on);
            return;
        }
        let primary = id == IDOK.0 as usize;
        let active = theme::item_active(d) || is_hot(d.hwndItem);
        let disabled = theme::item_disabled(d);
        let (back, border) = if primary {
            (
                if disabled {
                    theme::DISABLED
                } else if d.itemState.0 & ODS_SELECTED.0 != 0 {
                    theme::ACCENT_PRESSED
                } else if active {
                    theme::ACCENT_HOVER
                } else {
                    theme::ACCENT
                },
                theme::ACCENT,
            )
        } else if (ID_NAV_MODELO..=ID_NAV_BUSQUEDA).contains(&id) {
            // Fondo fundido con el panel; activo u hover, SELECTED.
            (if CURRENT.get() == id - ID_NAV_MODELO || active { theme::SELECTED } else { theme::PANEL }, theme::PANEL)
        } else if active {
            (theme::SELECTED, theme::BORDER)
        } else {
            (theme::PANEL, theme::BORDER)
        };
        // Relleno previo con el fondo que hay detrás: sin él, las esquinas
        // fuera del redondeo quedan con marcas oscuras.
        let behind = if (ID_NAV_MODELO..=ID_NAV_BUSQUEDA).contains(&id) { theme::PANEL } else { theme::BG };
        theme::fill_rect_color(d.hDC, &d.rcItem, behind);
        theme::round_rect_bordered(d.hDC, &d.rcItem, back, border, s(6));
        if (ID_NAV_MODELO..=ID_NAV_BUSQUEDA).contains(&id) && CURRENT.get() == id - ID_NAV_MODELO {
            let bar = RECT { left: d.rcItem.left, top: d.rcItem.top, right: d.rcItem.left + s(3), bottom: d.rcItem.bottom };
            theme::fill_rect_color(d.hDC, &bar, theme::ACCENT);
        }
        let ifont = theme::icon_font(dpi);
        let glyph = match id {
            x if x == ID_NAV_MODELO => '\u{e774}',
            x if x == ID_NAV_CAPTURA => '\u{e722}',
            x if x == ID_NAV_BUSQUEDA => '\u{e721}',
            x if x == ID_RELOAD => '\u{e72c}',
            x if x == ID_CHECK => '\u{e8b4}',
            _ => '\u{e700}',
        };
        if (ID_NAV_MODELO..=ID_NAV_BUSQUEDA).contains(&id) {
            let icon_r = RECT { left: d.rcItem.left + s(10), top: d.rcItem.top, right: d.rcItem.left + s(30), bottom: d.rcItem.bottom };
            theme::glyph(d.hDC, ifont, glyph, &icon_r, if CURRENT.get() == id - ID_NAV_MODELO { theme::ACCENT } else { theme::MUTED });
            let tr = RECT { left: d.rcItem.left + s(36), top: d.rcItem.top, right: d.rcItem.right - s(8), bottom: d.rcItem.bottom };
            let font = if let Some(u) = ui() { u.font } else { HFONT::default() };
            theme::text(d.hDC, font, &window_text(d.hwndItem), &tr, if disabled { theme::DISABLED } else { theme::FG }, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
        } else if id == ID_RELOAD || id == ID_CHECK {
            let icon_r = RECT { left: d.rcItem.left + s(8), top: d.rcItem.top, right: d.rcItem.left + s(28), bottom: d.rcItem.bottom };
            theme::glyph(d.hDC, ifont, glyph, &icon_r, if disabled { theme::DISABLED } else { theme::FG });
            let tr = RECT { left: d.rcItem.left + s(36), top: d.rcItem.top, right: d.rcItem.right - s(8), bottom: d.rcItem.bottom };
            let font = if let Some(u) = ui() { u.small } else { HFONT::default() };
            theme::text(d.hDC, font, &window_text(d.hwndItem), &tr, if disabled { theme::DISABLED } else { theme::FG }, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
        } else {
            let font = if let Some(u) = ui() { u.font } else { HFONT::default() };
            theme::text(d.hDC, font, &window_text(d.hwndItem), &d.rcItem, if primary { COLORREF(0xffffff) } else if disabled { theme::DISABLED } else { theme::FG }, DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOPREFIX);
        }
        let _ = DeleteObject(ifont);
        if d.itemState.0 & ODS_FOCUS.0 != 0 {
            let i = s(3);
            let f = RECT { left: d.rcItem.left + i, top: d.rcItem.top + i, right: d.rcItem.right - i, bottom: d.rcItem.bottom - i };
            let _ = DrawFocusRect(d.hDC, &f);
        }
    }
}

