//! Enumeración de pantallas y resolución de la captura de pantalla completa.
//!
//! La enumeración se hace en cada apertura del menú y, de nuevo, al capturar,
//! para poder avisar si la pantalla elegida ya no está. Los números se asignan
//! por posición (de izquierda a derecha y de arriba abajo), nunca por el
//! nombre `\\.\DISPLAYn`.

use windows::Win32::{
    Foundation::{BOOL, LPARAM, RECT},
    Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO},
    UI::WindowsAndMessaging::MONITORINFOF_PRIMARY,
};

/// Id del único renglón de pantalla completa con una sola pantalla.
pub const ID_FULLSCREEN: usize = 300;
/// Primer id libre para las filas de pantallas del submenú (con dos o más).
pub const ID_FULLSCREEN_MONITORS_BASE: usize = 301;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub rect: RECT,
    pub primary: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullscreenChoice {
    Monitor(RECT),
    All,
}

pub fn sort_monitors(mut monitors: Vec<Monitor>) -> Vec<Monitor> {
    monitors.sort_by_key(|m| (m.rect.left, m.rect.top));
    monitors
}

pub fn enumerate_monitors() -> Vec<Monitor> {
    let mut out: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(enum_callback), LPARAM(&mut out as *mut Vec<Monitor> as isize));
    }
    sort_monitors(out)
}

unsafe extern "system" fn enum_callback(hmon: HMONITOR, _hdc: HDC, _lprc: *mut RECT, lparam: LPARAM) -> BOOL {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if GetMonitorInfoW(hmon, &mut info).as_bool() {
        let out = unsafe { &mut *(lparam.0 as *mut Vec<Monitor>) };
        out.push(Monitor { rect: info.rcMonitor, primary: info.dwFlags & MONITORINFOF_PRIMARY != 0 });
    }
    BOOL(1)
}

/// Id de la fila de la pantalla `index` en el submenú, o `None` si hay una
/// sola pantalla (entonces se usa [`ID_FULLSCREEN`] en el menú principal).
pub fn fullscreen_id_for_monitor(count: usize, index: usize) -> Option<usize> {
    if count < 2 || index >= count {
        return None;
    }
    Some(ID_FULLSCREEN_MONITORS_BASE + index)
}

/// Id de la fila «todas las pantallas», solo con dos o más pantallas.
pub fn all_screens_id(count: usize) -> Option<usize> {
    if count < 2 {
        return None;
    }
    Some(ID_FULLSCREEN_MONITORS_BASE + count)
}

pub fn resolve_fullscreen_id(id: usize, monitors: &[Monitor]) -> Option<FullscreenChoice> {
    if id == ID_FULLSCREEN {
        // El renglón único solo se construye con una pantalla.
        return (monitors.len() == 1).then(|| FullscreenChoice::Monitor(monitors[0].rect));
    }
    if monitors.len() < 2 || id < ID_FULLSCREEN_MONITORS_BASE {
        return None;
    }
    let offset = id - ID_FULLSCREEN_MONITORS_BASE;
    if offset < monitors.len() {
        return Some(FullscreenChoice::Monitor(monitors[offset].rect));
    }
    if offset == monitors.len() {
        return Some(FullscreenChoice::All);
    }
    None
}

pub fn virtual_desktop_rect(monitors: &[Monitor]) -> Option<RECT> {
    let mut iter = monitors.iter();
    let first = iter.next()?;
    let mut rect = first.rect;
    for m in iter {
        rect.left = rect.left.min(m.rect.left);
        rect.top = rect.top.min(m.rect.top);
        rect.right = rect.right.max(m.rect.right);
        rect.bottom = rect.bottom.max(m.rect.bottom);
    }
    Some(rect)
}

pub fn rect_still_present(monitors: &[Monitor], rect: &RECT) -> bool {
    monitors.iter().any(|m| &m.rect == rect)
}

pub fn resolution(m: &Monitor) -> (i32, i32) {
    (m.rect.right - m.rect.left, m.rect.bottom - m.rect.top)
}

pub fn resolution_text(m: &Monitor) -> String {
    let (w, h) = resolution(m);
    format!("{w}×{h}")
}

/// Etiqueta «Pantalla 1» (con «· principal» en la principal).
pub fn screen_label(number: usize, primary: bool) -> String {
    let base = crate::i18n::t_current(crate::i18n::Key::Screen).replace("{}", &number.to_string());
    if primary {
        format!("{} · {}", base, crate::i18n::t_current(crate::i18n::Key::Primary))
    } else {
        base
    }
}

/// Rectángulo del escritorio virtual actual, desde las métricas del sistema.
pub fn virtual_desktop_now() -> RECT {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN};
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        RECT { left: x, top: y, right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN), bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::RECT;

    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rr, bottom: b }
    }
    fn m(l: i32, t: i32, rr: i32, b: i32, primary: bool) -> Monitor {
        Monitor { rect: r(l, t, rr, b), primary }
    }

    #[test]
    fn una_pantalla_es_la_principal_y_va_primera() {
        let v = sort_monitors(vec![m(0, 0, 1920, 1080, true)]);
        assert_eq!(v.len(), 1);
        assert!(v[0].primary);
        assert_eq!(fullscreen_id_for_monitor(1, 0), None);
        assert_eq!(all_screens_id(1), None);
        assert_eq!(resolve_fullscreen_id(ID_FULLSCREEN, &v), Some(FullscreenChoice::Monitor(r(0, 0, 1920, 1080))));
        assert_eq!(resolve_fullscreen_id(ID_FULLSCREEN_MONITORS_BASE, &v), None);
        assert_eq!(virtual_desktop_rect(&v), Some(r(0, 0, 1920, 1080)));
    }

    #[test]
    fn dos_pantallas_ordenadas_izquierda_a_derecha_con_negativas() {
        let v = sort_monitors(vec![m(1920, 0, 3840, 1080, true), m(-1920, 0, 0, 1080, false)]);
        assert_eq!(v[0].rect, r(-1920, 0, 0, 1080));
        assert!(!v[0].primary);
        assert_eq!(v[1].rect, r(1920, 0, 3840, 1080));
        assert!(v[1].primary);
        assert_eq!(fullscreen_id_for_monitor(2, 0), Some(301));
        assert_eq!(fullscreen_id_for_monitor(2, 1), Some(302));
        assert_eq!(all_screens_id(2), Some(303));
        assert_eq!(resolve_fullscreen_id(301, &v), Some(FullscreenChoice::Monitor(r(-1920, 0, 0, 1080))));
        assert_eq!(resolve_fullscreen_id(303, &v), Some(FullscreenChoice::All));
        assert_eq!(resolve_fullscreen_id(304, &v), None);
        assert_eq!(virtual_desktop_rect(&v), Some(r(-1920, 0, 3840, 1080)));
    }

    #[test]
    fn tres_pantallas_con_principal_a_la_derecha_y_una_arriba() {
        // EnumDisplayMonitors puede devolverlas en cualquier orden.
        let v = sort_monitors(vec![
            m(1920, 0, 3840, 1080, true),
            m(0, -800, 1920, 280, false),
            m(-1920, 0, 0, 1080, false),
        ]);
        assert_eq!(v[0].rect, r(-1920, 0, 0, 1080));
        assert_eq!(v[1].rect, r(0, -800, 1920, 280));
        assert_eq!(v[2].rect, r(1920, 0, 3840, 1080));
        assert!(v[2].primary);
        assert_eq!(fullscreen_id_for_monitor(3, 2), Some(303));
        assert_eq!(all_screens_id(3), Some(304));
        assert_eq!(resolve_fullscreen_id(304, &v), Some(FullscreenChoice::All));
        assert_eq!(virtual_desktop_rect(&v), Some(r(-1920, -800, 3840, 1080)));
    }

    #[test]
    fn ids_de_historial_y_abiertas_no_colisionan() {
        let v = sort_monitors(vec![m(0, 0, 1920, 1080, true), m(1920, 0, 3840, 1080, false)]);
        for id in [1usize, 6, 100, 125, 200, 225, 299] {
            assert_eq!(resolve_fullscreen_id(id, &v), None, "id {id} no debe ser pantalla completa");
        }
        assert_eq!(resolve_fullscreen_id(ID_FULLSCREEN, &v), None, "con dos pantallas el id único no se usa");
        assert_eq!(resolve_fullscreen_id(301, &v), Some(FullscreenChoice::Monitor(r(0, 0, 1920, 1080))));
    }

    #[test]
    fn pantalla_desconectada_antes_de_capturar() {
        let antes = vec![m(-1920, 0, 0, 1080, false), m(0, 0, 1920, 1080, true)];
        assert!(rect_still_present(&antes, &r(-1920, 0, 0, 1080)));
        // Al capturar solo queda la principal: la elegida ya no está.
        let despues = vec![m(0, 0, 1920, 1080, true)];
        assert!(!rect_still_present(&despues, &r(-1920, 0, 0, 1080)));
        assert!(rect_still_present(&despues, &r(0, 0, 1920, 1080)));
    }

    #[test]
    fn etiqueta_y_resolucion() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_from_config_value("es");
        assert_eq!(screen_label(1, false), "Pantalla 1");
        assert_eq!(screen_label(2, true), "Pantalla 2 · principal");
        assert_eq!(resolution_text(&m(-1920, 0, 0, 1080, false)), "1920×1080");
        assert_eq!(resolution_text(&m(0, -800, 1920, 280, false)), "1920×1080");
        crate::i18n::set_from_config_value("es");
    }
}
