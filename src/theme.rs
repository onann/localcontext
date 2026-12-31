//! Paleta y helpers de dibujo compartidos por Ajustes y el menú de la bandeja.
//!
//! La paleta es la que ya usaba `chat.rs` (reexportada de `util`); aquí se
//! añaden los colores de campos, bordes y estados de la visión. Los
//! pinceles y fuentes se crean al dibujar y se liberan enseguida: nada
//! residente en reposo.

use crate::util::{make_font, scale, wide};
use windows::{
    core::w,
    Win32::{Foundation::*, Graphics::Gdi::*, UI::Controls::*},
};

pub use crate::util::{ACCENT, BG, FG, MUTED, PANEL};

/// Borde de 1 px de campos y tarjetas.
pub const BORDER: COLORREF = COLORREF(0x443c3b);
/// Fondo de campos de texto.
pub const FIELD: COLORREF = COLORREF(0x2a2524);
/// Fondo de la fila seleccionada (navegación lateral y menú).
pub const SELECTED: COLORREF = COLORREF(0x353130);
/// Texto atenuado para controles deshabilitados.
pub const DISABLED: COLORREF = COLORREF(0x6e6665);
/// Verde #4fc74f de «tiene visión».
pub const SUCCESS: COLORREF = COLORREF(0x4fc74f);
/// Ámbar #f5b041 de «sin visión» y de «sin confirmar»: no es un error.
pub const WARN: COLORREF = COLORREF(0x41b0f5);
/// Rojo suave para avisos de error (texto sobre el fondo oscuro).
pub const SOFT_RED: COLORREF = COLORREF(0x8a8ad9);
/// Acento en hover: azul claro #6a91ff.
pub const ACCENT_HOVER: COLORREF = COLORREF(0xff916a);
/// Acento pulsado: azul oscuro #3a60d0.
pub const ACCENT_PRESSED: COLORREF = COLORREF(0xd0603a);
/// Rojo apagado #b04a3f de «Parar»: propio, distinto del azul de
/// «Enviar» y con contraste 5,4:1 con el texto blanco.
pub const STOP_RED: COLORREF = COLORREF(0x3f4ab0);
/// Rojo apagado pulsado #8f3a31 de «Parar».
pub const STOP_RED_PRESSED: COLORREF = COLORREF(0x313a8f);
/// Fondo de la tarjeta de visión según estado.
pub const VISION_YES_BG: COLORREF = COLORREF(0x26331f);
pub const VISION_NO_BG: COLORREF = COLORREF(0x1a2933);
pub const VISION_UNKNOWN_BG: COLORREF = COLORREF(0x33302f);

/// `RoundRect` recibe el DIÁMETRO de la esquina: el `radius` de los
/// helpers es el radio, así que se pasa `2 * radius`.
pub unsafe fn round_rect_fill(dc: HDC, r: &RECT, color: COLORREF, radius: i32) {
    let (b, p) = (CreateSolidBrush(color), CreatePen(PS_SOLID, 1, color));
    let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    let _ = DeleteObject(b);
    let _ = DeleteObject(p);
}

/// Rectángulo redondeado con relleno y borde de otro color (1 px).
pub unsafe fn round_rect_bordered(dc: HDC, r: &RECT, fill: COLORREF, border: COLORREF, radius: i32) {
    let (b, p) = (CreateSolidBrush(fill), CreatePen(PS_SOLID, 1, border));
    let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    let _ = DeleteObject(b);
    let _ = DeleteObject(p);
}

pub unsafe fn fill_rect_color(dc: HDC, r: &RECT, color: COLORREF) {
    let b = CreateSolidBrush(color);
    let _ = FillRect(dc, r, b);
    let _ = DeleteObject(b);
}

/// Texto con la fuente dada, en el rectángulo indicado, con transparencia.
pub unsafe fn text(dc: HDC, font: HFONT, s: &str, r: &RECT, color: COLORREF, flags: DRAW_TEXT_FORMAT) {
    let old = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, color);
    let (mut t, mut rr) = (wide(s), *r);
    t.pop();
    let _ = DrawTextW(dc, &mut t, &mut rr, flags);
    SelectObject(dc, old);
}

/// Fuente de iconos: Segoe Fluent Icons, con alternativa Segoe MDL2 Assets.
pub unsafe fn icon_font(dpi: u32) -> HFONT {
    let f = CreateFontW(-scale(16, dpi), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe Fluent Icons"));
    if f.0.is_null() {
        CreateFontW(-scale(16, dpi), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe MDL2 Assets"))
    } else {
        f
    }
}

/// Un glifo de la fuente de iconos, centrado en el rectángulo.
pub unsafe fn glyph(dc: HDC, font: HFONT, ch: char, r: &RECT, color: COLORREF) {
    let mut s = String::new();
    s.push(ch);
    text(dc, font, &s, r, color, DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_NOPREFIX);
}

/// Extensión de `s` con la fuente ya seleccionada en `dc` (ancho y alto).
pub unsafe fn measure_size(dc: HDC, font: HFONT, s: &str) -> SIZE {
    let mut t = wide(s);
    t.pop();
    let mut sz = SIZE { cx: 0, cy: 0 };
    unsafe {
        let old = SelectObject(dc, font);
        let _ = GetTextExtentPoint32W(dc, &t, &mut sz);
        SelectObject(dc, old);
    }
    sz
}

/// Ancho de `s` con la fuente ya seleccionada en `dc`.
pub unsafe fn measure_text(dc: HDC, font: HFONT, s: &str) -> i32 {
    measure_size(dc, font, s).cx
}

/// Ancho de `s` en un DC de pantalla con una fuente Segoe UI de `px` px
/// lógicos a `dpi` (semibold si se pide). `None` si no se pudo medir:
/// el llamador decide su ancho de reserva.
pub fn text_width_with_font(px: i32, dpi: u32, semibold: bool, text: &str) -> Option<i32> {
    unsafe {
        let dc = GetDC(None);
        if dc.0.is_null() {
            return None;
        }
        let font = make_font(px, dpi, semibold);
        let w = measure_text(dc, font, text);
        let _ = DeleteObject(font);
        let _ = ReleaseDC(None, dc);
        Some(w)
    }
}

/// El estado está activo (pulsado u hover) en un `DRAWITEMSTRUCT`.
pub fn item_active(d: &DRAWITEMSTRUCT) -> bool {
    d.itemState.0 & (ODS_SELECTED.0 | ODS_HOTLIGHT.0) != 0
}

pub fn item_disabled(d: &DRAWITEMSTRUCT) -> bool {
    d.itemState.0 & ODS_DISABLED.0 != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Componentes R, G y B de un COLORREF por desplazamientos
    /// (0x00BBGGRR: el macro GetRValue no está expuesto en windows 0.58).
    fn rgb(c: COLORREF) -> (u8, u8, u8) {
        (c.0 as u8, (c.0 >> 8) as u8, (c.0 >> 16) as u8)
    }

    fn luminance(c: COLORREF) -> f64 {
        let lin = |v: u8| {
            let c = f64::from(v) / 255.0;
            if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        let (r, g, b) = rgb(c);
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    #[test]
    fn stop_red_es_apagado_distinto_del_acento_y_con_contraste_suficiente() {
        assert_eq!(rgb(STOP_RED), (0xb0, 0x4a, 0x3f), "rojo apagado #b04a3f");
        assert_ne!(STOP_RED, ACCENT, "«Parar» no usa el azul de «Enviar»");
        for c in [STOP_RED, STOP_RED_PRESSED] {
            // Contraste con el texto blanco (luminancia 1).
            let contrast = 1.05 / (luminance(c) + 0.05);
            assert!(contrast >= 4.5, "contraste {contrast:.2} con blanco");
        }
    }

    #[test]
    fn acento_y_fondos_de_vision_tienen_los_componentes_esperados() {
        assert_eq!(rgb(ACCENT), (0x4f, 0x7c, 0xff), "acento azul #4f7cff");
        assert_eq!(rgb(ACCENT_HOVER), (0x6a, 0x91, 0xff), "hover azul #6a91ff");
        assert_eq!(rgb(ACCENT_PRESSED), (0x3a, 0x60, 0xd0), "pulsado azul #3a60d0");
        assert_eq!(rgb(VISION_YES_BG), (0x1f, 0x33, 0x26), "verde muy oscuro #1f3326");
        assert_eq!(rgb(VISION_NO_BG), (0x33, 0x29, 0x1a), "ámbar muy oscuro #33291a");
    }
}
