//! Paleta y helpers de dibujo compartidos por Ajustes y el menú de la bandeja.
//!
//! La paleta es la que ya usaba `chat.rs` (reexportada de `util`); aquí se
//! añaden los colores de campos, bordes y estados de la visión. Los
//! pinceles y fuentes se crean al dibujar y se liberan enseguida: nada
//! residente en reposo.

use crate::util::{scale, wide};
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
/// Rojo #e06c6c, solo para errores.
pub const DANGER: COLORREF = COLORREF(0x6c6ce0);
/// Rojo suave para avisos de error (texto sobre el fondo oscuro).
pub const SOFT_RED: COLORREF = COLORREF(0x8a8ad9);
/// Acento en hover: naranja #ff8a5c.
pub const ACCENT_HOVER: COLORREF = COLORREF(0x5c8aff);
/// Acento pulsado: naranja oscuro #d0603a.
pub const ACCENT_PRESSED: COLORREF = COLORREF(0x3a60d0);
/// Fondo de la tarjeta de visión según estado.
pub const VISION_YES_BG: COLORREF = COLORREF(0x2a3a2d);
pub const VISION_NO_BG: COLORREF = COLORREF(0x242a2e);
pub const VISION_UNKNOWN_BG: COLORREF = COLORREF(0x33302f);

pub unsafe fn round_rect_fill(dc: HDC, r: &RECT, color: COLORREF, radius: i32) {
    let (b, p) = (CreateSolidBrush(color), CreatePen(PS_SOLID, 1, color));
    let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    let _ = DeleteObject(b);
    let _ = DeleteObject(p);
}

/// Rectángulo redondeado con relleno y borde de otro color (1 px).
pub unsafe fn round_rect_bordered(dc: HDC, r: &RECT, fill: COLORREF, border: COLORREF, radius: i32) {
    let (b, p) = (CreateSolidBrush(fill), CreatePen(PS_SOLID, 1, border));
    let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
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

/// El estado está activo (pulsado u hover) en un `DRAWITEMSTRUCT`.
pub fn item_active(d: &DRAWITEMSTRUCT) -> bool {
    d.itemState.0 & (ODS_SELECTED.0 | ODS_HOTLIGHT.0) != 0
}

pub fn item_disabled(d: &DRAWITEMSTRUCT) -> bool {
    d.itemState.0 & ODS_DISABLED.0 != 0
}
