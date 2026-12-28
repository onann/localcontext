//! Menú de la bandeja dibujado por nosotros (`MF_OWNERDRAW`).
//!
//! Sigue siendo un `HMENU` con `TrackPopupMenu`: teclado, submenú y
//! accesibilidad intactos. La cabecera solo usa datos ya guardados o en
//! caché: abrir el menú nunca hace red. Los datos de cada fila viven en
//! `ROWS` mientras el menú está abierto y se liberan al cerrarlo.

use crate::{config::Config, history::Conversation, theme, util::*};
use std::cell::RefCell;
use windows::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
};

pub const ID_CAPTURE: usize = 1;
pub const ID_SETTINGS: usize = 2;
pub const ID_AUTOSTART: usize = 3;
pub const ID_CLEAR: usize = 4;
pub const ID_EXIT: usize = 5;
pub const ID_HISTORY: usize = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VisionState {
    Yes,
    No,
    Unknown,
}

impl VisionState {
    /// De la configuración guardada y de lo declarado por el servidor.
    /// Sin red: solo `config.json` y la caché de `settings`.
    pub fn from_config(cfg: &Config) -> Self {
        let key = format!("{}|{}", cfg.endpoint.trim(), cfg.model.trim());
        if let Some(checked) = cfg.vision_checked.get(&key) {
            return if *checked { Self::Yes } else { Self::No };
        }
        match crate::settings::declared_vision(&cfg.endpoint, &cfg.model) {
            Some(true) => Self::Yes,
            Some(false) => Self::No,
            None => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Yes => "Con visión",
            Self::No => "Sin visión · OCR",
            Self::Unknown => "Visión sin confirmar",
        }
    }

    pub fn color(self) -> COLORREF {
        match self {
            Self::Yes => theme::SUCCESS,
            Self::No => theme::DANGER,
            Self::Unknown => theme::WARN,
        }
    }
}

#[derive(Clone)]
pub enum Row {
    Header { model: String, vision: VisionState },
    Capture { hotkey: String },
    HistoryPopup,
    History { title: String, time: String },
    HistoryEmpty,
    Separator,
    Settings,
    Autostart { on: bool },
    Clear,
    Exit,
}

thread_local! {
    static ROWS: RefCell<Vec<Row>> = const { RefCell::new(Vec::new()) };
    static BACK: std::cell::Cell<HBRUSH> = const { std::cell::Cell::new(HBRUSH(std::ptr::null_mut())) };
}

fn rows() -> Vec<Row> {
    ROWS.with_borrow(|r| r.clone())
}

/// Fila para la captura de pantalla de pruebas, con datos ficticios.
#[cfg(test)]
pub fn test_rows() -> Vec<Row> {
    vec![
        Row::Header { model: "modelo-ficticio".into(), vision: VisionState::Yes },
        Row::Capture { hotkey: "Ctrl+Shift+Space".into() },
        Row::HistoryPopup,
        Row::Separator,
        Row::Settings,
        Row::Autostart { on: true },
        Row::Separator,
        Row::Exit,
    ]
}

/// Submenú de historial para la captura de pruebas.
#[cfg(test)]
pub fn test_history_rows() -> Vec<Row> {
    vec![
        Row::History { title: "Conversación ficticia con un título bastante largo".into(), time: "28/12 19:40".into() },
        Row::History { title: "Segunda captura de prueba".into(), time: "27/12 10:15".into() },
        Row::Separator,
        Row::Clear,
    ]
}

fn row_id(row: &Row) -> usize {
    match row {
        Row::Capture { .. } => ID_CAPTURE,
        Row::History { .. } => 0, // se asigna por posición en `build`
        Row::Settings => ID_SETTINGS,
        Row::Autostart { .. } => ID_AUTOSTART,
        Row::Clear => ID_CLEAR,
        Row::Exit => ID_EXIT,
        _ => 0,
    }
}

unsafe fn insert(menu: HMENU, row: &Row, index: usize, id: usize, submenu: Option<HMENU>) {
    let mut mi = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_TYPE | MIIM_ID | MIIM_DATA | MIIM_STATE,
        fType: if matches!(row, Row::Separator) { MFT_SEPARATOR } else { MFT_OWNERDRAW },
        wID: id as u32,
        dwItemData: index + 1,
        fState: if matches!(row, Row::Autostart { on: true }) { MFS_CHECKED } else { MENU_ITEM_STATE(0) },
        ..Default::default()
    };
    if let Some(sub) = submenu {
        mi.fMask |= MIIM_SUBMENU;
        mi.hSubMenu = sub;
    }
    let _ = InsertMenuItemW(menu, u32::MAX, true, &mi);
}

fn apply_dark(menu: HMENU) {
    unsafe {
        let brush = BACK.get();
        let brush = if brush.0.is_null() {
            let b = CreateSolidBrush(theme::PANEL);
            BACK.set(b);
            b
        } else {
            brush
        };
        let info = MENUINFO {
            cbSize: size_of::<MENUINFO>() as u32,
            fMask: MIM_BACKGROUND | MIM_APPLYTOSUBMENUS,
            hbrBack: brush,
            ..Default::default()
        };
        let _ = SetMenuInfo(menu, &info);
    }
}

/// Construye los menús. `convs` ya está purgado y truncado por el llamante.
pub fn build(owner: HWND, convs: &[Conversation], autostart: bool, hotkey: &str) -> (HMENU, HMENU) {
    unsafe {
        let cfg = Config::load();
        let main_rows = vec![
            Row::Header { model: cfg.model.clone(), vision: VisionState::from_config(&cfg) },
            Row::Capture { hotkey: hotkey.to_string() },
            Row::HistoryPopup,
            Row::Separator,
            Row::Settings,
            Row::Autostart { on: autostart },
            Row::Separator,
            Row::Exit,
        ];
        let mut sub_rows: Vec<Row> = Vec::new();
        for c in convs {
            sub_rows.push(Row::History { title: c.title(), time: crate::main_time(c.updated) });
        }
        if convs.is_empty() {
            sub_rows.push(Row::HistoryEmpty);
        } else {
            sub_rows.push(Row::Separator);
            sub_rows.push(Row::Clear);
        }
        ROWS.with_borrow_mut(|r| {
            *r = main_rows.clone();
            r.extend_from_slice(&sub_rows);
        });
        let (Ok(m), Ok(sub)) = (CreatePopupMenu(), CreatePopupMenu()) else {
            clear();
            return (HMENU::default(), HMENU::default());
        };
        apply_dark(m);
        apply_dark(sub);
        let base = main_rows.len();
        for (i, row) in main_rows.iter().enumerate() {
            let sub_h = if matches!(row, Row::HistoryPopup) { Some(sub) } else { None };
            insert(m, row, i, row_id(row), sub_h);
        }
        for (j, row) in sub_rows.iter().enumerate() {
            let id = if matches!(row, Row::History { .. }) { ID_HISTORY + j } else { row_id(row) };
            insert(sub, row, base + j, id, None);
        }
        let _ = owner;
        (m, sub)
    }
}

/// Libera los datos de las filas (tras cerrar el menú).
pub fn clear() {
    ROWS.with_borrow_mut(|r| r.clear());
}

/// Muestra el menú y devuelve el id elegido (0 si se cierra sin elegir).
pub fn show(owner: HWND, convs: &[Conversation], autostart: bool, hotkey: &str) -> usize {
    unsafe {
        let (m, sub) = build(owner, convs, autostart, hotkey);
        if m.0.is_null() {
            return 0;
        }
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(owner);
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, owner, None).0 as usize;
        let _ = DestroyMenu(m);
        let _ = DestroyMenu(sub);
        clear();
        id
    }
}

fn measure_text(dc: HDC, _font: HFONT, s: &str) -> i32 {
    let mut t = wide(s);
    t.pop();
    let mut sz = SIZE { cx: 0, cy: 0 };
    unsafe {
        let _ = GetTextExtentPoint32W(dc, &t, &mut sz);
    }
    sz.cx
}

/// Medida de una fila en píxeles lógicos de `dpi` (sin ventana: DC de pantalla).
pub fn measure(row: &Row, dpi: u32) -> (i32, i32) {
    let s = |v| scale(v, dpi);
    let h = match row {
        Row::Header { .. } => s(58),
        Row::Separator => s(9),
        Row::History { .. } => s(34),
        _ => s(38),
    };
    let dc = unsafe { CreateCompatibleDC(None) };
    let font = make_font(13, dpi, true);
    let small = make_font(12, dpi, false);
    let (mut w, mut extra) = (s(24), 0);
    let mut right: i32 = 0;
    match row {
        Row::Header { model, .. } => {
            w = w.max(measure_text(dc, small, model) + s(24));
            w = w.max(measure_text(dc, small, "Sin visión · OCR") + s(24));
            extra = s(16);
        }
        Row::Capture { hotkey } => {
            w = w.max(measure_text(dc, font, "Seleccionar zona") + s(48));
            right = measure_text(dc, small, hotkey) + s(24);
        }
        Row::HistoryPopup => {
            w = w.max(measure_text(dc, font, "Historial") + s(52));
        }
        Row::History { title, time } => {
            w = w.max(measure_text(dc, font, title) + s(52));
            right = measure_text(dc, small, time) + s(24);
        }
        Row::HistoryEmpty => {
            w = w.max(measure_text(dc, small, "Sin conversaciones en los últimos 7 días") + s(24));
        }
        Row::Settings => {
            w = w.max(measure_text(dc, font, "Ajustes…") + s(48));
        }
        Row::Autostart { .. } => {
            w = w.max(measure_text(dc, font, "Iniciar con Windows") + s(52));
        }
        Row::Clear => {
            w = w.max(measure_text(dc, font, "Borrar historial…") + s(48));
        }
        Row::Exit => {
            w = w.max(measure_text(dc, font, "Salir") + s(48));
        }
        Row::Separator => {}
    }
    unsafe {
        let _ = DeleteObject(font);
        let _ = DeleteObject(small);
        let _ = DeleteDC(dc);
    }
    let mut total = w + right + extra;
    if matches!(row, Row::Header { .. }) {
        total = total.max(s(280));
    }
    (total.max(s(220)), h)
}

fn icon_for(row: &Row) -> char {
    match row {
        Row::Capture { .. } => '\u{e722}',
        Row::HistoryPopup => '\u{e823}',
        Row::Settings => '\u{e713}',
        Row::Autostart { .. } => '\u{e895}',
        Row::Clear => '\u{e74d}',
        Row::Exit => '\u{e7e8}',
        _ => '\u{e700}',
    }
}

/// Dibuja una fila. Misma función en `WM_DRAWITEM` y en las capturas de pruebas.
pub unsafe fn draw(dc: HDC, rc: &RECT, row: &Row, active: bool, dpi: u32) {
    let s = |v| scale(v, dpi);
    let (font, small, ifont) = (make_font(13, dpi, true), make_font(12, dpi, false), crate::theme::icon_font(dpi));
    if let Row::Separator = row {
        let y = rc.top + (rc.bottom - rc.top) / 2;
        let line = RECT { left: rc.left + s(28), top: y, right: rc.right - s(12), bottom: y + 1 };
        theme::fill_rect_color(dc, &line, theme::BORDER);
        let _ = DeleteObject(font);
        let _ = DeleteObject(small);
        let _ = DeleteObject(ifont);
        return;
    }
    if active {
        let inset = RECT { left: rc.left + s(4), top: rc.top + s(2), right: rc.right - s(4), bottom: rc.bottom - s(2) };
        theme::round_rect_fill(dc, &inset, theme::SELECTED, s(6));
    } else {
        theme::fill_rect_color(dc, rc, theme::PANEL);
    }
    match row {
        Row::Header { model, vision } => {
            let icon_r = RECT { left: rc.left + s(12), top: rc.top + s(6), right: rc.left + s(30), bottom: rc.top + s(26) };
            theme::glyph(dc, ifont, '\u{e8b4}', &icon_r, theme::ACCENT);
            let title = RECT { left: rc.left + s(36), top: rc.top + s(4), right: rc.right - s(12), bottom: rc.top + s(22) };
            theme::text(dc, font, "LocalCompanion", &title, theme::FG, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            let sub = RECT { left: rc.left + s(36), top: rc.top + s(26), right: rc.right - s(12), bottom: rc.bottom - s(4) };
            let model_text = if model.is_empty() { "Sin modelo configurado".to_string() } else { model.clone() };
            theme::text(dc, small, &format!("{model_text} · {}", vision.label()), &sub, vision.color(), DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        }
        Row::HistoryEmpty => {
            let r = RECT { left: rc.left + s(12), top: rc.top, right: rc.right - s(12), bottom: rc.bottom };
            theme::text(dc, small, "Sin conversaciones en los últimos 7 días", &r, theme::MUTED, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        }
        Row::History { title, time } => {
            let r = RECT { left: rc.left + s(12), top: rc.top, right: rc.right - s(12), bottom: rc.bottom };
            theme::text(dc, font, title, &r, theme::FG, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
            let tw = measure_text(dc, small, time);
            let tr = RECT { left: rc.right - tw - s(12), top: rc.top, right: rc.right - s(12), bottom: rc.bottom };
            theme::text(dc, small, time, &tr, theme::MUTED, DT_SINGLELINE | DT_RIGHT | DT_VCENTER | DT_NOPREFIX);
        }
        Row::Capture { hotkey } => {
            let icon_r = RECT { left: rc.left + s(12), top: rc.top, right: rc.left + s(32), bottom: rc.bottom };
            theme::glyph(dc, ifont, icon_for(row), &icon_r, if active { theme::ACCENT } else { theme::MUTED });
            let r = RECT { left: rc.left + s(36), top: rc.top, right: rc.right - s(12), bottom: rc.bottom };
            theme::text(dc, font, "Seleccionar zona", &r, theme::FG, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            let tw = measure_text(dc, small, hotkey);
            let tr = RECT { left: rc.right - tw - s(12), top: rc.top, right: rc.right - s(12), bottom: rc.bottom };
            theme::text(dc, small, hotkey, &tr, theme::MUTED, DT_SINGLELINE | DT_RIGHT | DT_VCENTER | DT_NOPREFIX);
        }
        _ => {
            let icon_r = RECT { left: rc.left + s(12), top: rc.top, right: rc.left + s(32), bottom: rc.bottom };
            let label = match row {
                Row::HistoryPopup => "Historial",
                Row::Settings => "Ajustes…",
                Row::Autostart { .. } => "Iniciar con Windows",
                Row::Clear => "Borrar historial…",
                Row::Exit => "Salir",
                _ => "",
            };
            theme::glyph(dc, ifont, icon_for(row), &icon_r, if active { theme::ACCENT } else { theme::MUTED });
            let r = RECT { left: rc.left + s(36), top: rc.top, right: rc.right - s(12), bottom: rc.bottom };
            theme::text(dc, font, label, &r, theme::FG, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            if let Row::HistoryPopup = row {
                let tr = RECT { left: rc.right - s(22), top: rc.top, right: rc.right - s(10), bottom: rc.bottom };
                theme::text(dc, small, "▸", &tr, theme::MUTED, DT_SINGLELINE | DT_RIGHT | DT_VCENTER | DT_NOPREFIX);
            }
            if let Row::Autostart { on } = row {
                if *on {
                    let tr = RECT { left: rc.right - s(22), top: rc.top, right: rc.right - s(10), bottom: rc.bottom };
                    theme::glyph(dc, ifont, '\u{e73a}', &tr, theme::SUCCESS);
                }
            }
        }
    }
    let _ = DeleteObject(font);
    let _ = DeleteObject(small);
    let _ = DeleteObject(ifont);
}

pub unsafe fn measure_item(mi: &mut MEASUREITEMSTRUCT, dpi: u32) {
    if let Some(row) = mi.itemData.checked_sub(1).and_then(|i| rows().get(i).cloned()) {
        let (w, h) = measure(&row, dpi);
        mi.itemWidth = w as u32;
        mi.itemHeight = h as u32;
    }
}

pub unsafe fn draw_item(di: &DRAWITEMSTRUCT) {
    let dpi = GetDpiForWindow(di.hwndItem);
    if let Some(row) = di.itemData.checked_sub(1).and_then(|i| rows().get(i).cloned()) {
        let active = theme::item_active(di);
        draw(di.hDC, &di.rcItem, &row, active, dpi);
    }
}

/// `WM_MENUCHAR`: teclas de acceso. Devuelve el `LRESULT` a enviar, o 0 para
/// dejar que Windows lo gestione.
pub fn menu_char(wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ch = (lp.0 as u32 & 0xffff) as u8;
    let id = match ch as char {
        's' | 'S' => ID_CAPTURE,
        'h' | 'H' => ID_HISTORY,
        'a' | 'A' => ID_SETTINGS,
        'i' | 'I' => ID_AUTOSTART,
        'b' | 'B' => ID_CLEAR,
        'l' | 'L' => ID_EXIT,
        _ => return LRESULT(0),
    };
    let _ = wp;
    LRESULT(((2u32 << 16) | id as u32) as isize) // MNC_EXECUTE | id
}

/// Dibuja una lista de filas en una imagen de memoria y la guarda como PNG.
/// Solo para la prueba `#[ignore]` de capturas.
#[cfg(test)]
pub(crate) fn render_png(rows: &[Row], dpi: u32, path: &std::path::Path) {
    let s = |v| scale(v, dpi);
    let mut w = 0;
    let mut h = s(12);
    for r in rows {
        let (rw, rh) = measure(r, dpi);
        w = w.max(rw);
        h += rh;
    }
    let info = crate::util::bitmap_info(w, h);
    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let bmp = unsafe { CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0).expect("sección DIB del menú") };
    let dc = unsafe { CreateCompatibleDC(HDC::default()) };
    let old = unsafe { SelectObject(dc, bmp) };
    unsafe { FillRect(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, CreateSolidBrush(theme::PANEL)) };
    let mut y = s(6);
    for r in rows {
        let (rw, rh) = measure(r, dpi);
        let rc = RECT { left: 0, top: y, right: rw, bottom: y + rh };
        unsafe { draw(dc, &rc, r, false, dpi) };
        y += rh;
    }
    let mut bits = unsafe { std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize).to_vec() };
    unsafe {
        SelectObject(dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(dc);
    }
    // BGRA -> RGBA, con alfa opaco (GetDIBits/DIBSection no lo rellenan).
    for px in bits.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut f = std::fs::File::create(path).expect("PNG de menú");
    let mut enc = png::Encoder::new(&mut f, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().expect("cabecera PNG");
    wr.write_image_data(&bits).expect("datos PNG");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vision_label_no_hace_red() {
        assert_eq!(VisionState::Yes.label(), "Con visión");
        assert_eq!(VisionState::No.label(), "Sin visión · OCR");
        assert_eq!(VisionState::Unknown.label(), "Visión sin confirmar");
    }

    #[ignore = "genera PNG de las capturas de interfaz en target/ui"]
    #[test]
    fn menu_screenshots() {
        let dir = std::path::Path::new("target/ui");
        for (name, dpi) in [("96", 96), ("144", 144)] {
            render_png(&test_rows(), dpi, &dir.join(format!("menu-{name}dpi.png")));
            render_png(&test_history_rows(), dpi, &dir.join(format!("menu-historial-{name}dpi.png")));
        }
    }
}
