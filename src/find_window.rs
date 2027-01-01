//! Ventana de búsqueda en el historial: caja de texto, línea de estado y
//! lista con dos líneas por conversación, sin tocar el disco en el hilo
//! de la interfaz.

use crate::{
    find::{Doc, Query, Source},
    history, i18n, theme,
    util::*,
};
use std::{
    cell::RefCell,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Once,
    },
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::*,
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            Input::KeyboardAndMouse::*,
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};

pub const CLASS: PCWSTR = w!("LocalContextFind");
const ID_EDIT: usize = 1;
const ID_LIST: usize = 2;
/// Alto lógico de una fila de la lista.
const ROW_H: i32 = 54;

struct State {
    hwnd: HWND,
    owner: HWND,
    edit: HWND,
    status: HWND,
    list: HWND,
    dpi: u32,
    font: HFONT,
    small: HFONT,
    bold: HFONT,
    bold_small: HFONT,
    docs: Vec<Doc>,
    query: Query,
    results: Vec<usize>,
    loading: bool,
    loaded: bool,
    gen: usize,
    /// Aviso que sustituye al estado calculado (máximo de ventanas o
    /// conversación ya borrada): se borra al filtrar o al cargar.
    status_override: Option<String>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Contador global: ningún `gen` se repite, ni tras cerrar y reabrir.
static GEN_SEQ: AtomicUsize = AtomicUsize::new(0);
fn next_gen() -> usize {
    GEN_SEQ.fetch_add(1, Ordering::Relaxed).saturating_add(1)
}

/// Geometría de los controles: `w` y `h` son el cliente en píxeles
/// físicos y `dpi` escala los márgenes y alturas lógicas. El marco va de
/// 14 a 46, el estado de 54 a 74 y la lista hasta 14 del fondo.
pub(crate) struct Areas {
    pub(crate) frame: RECT,
    pub(crate) edit: RECT,
    pub(crate) status: RECT,
    pub(crate) list: RECT,
}

pub(crate) fn areas(w: i32, h: i32, dpi: u32) -> Areas {
    let s = |v: i32| scale(v, dpi);
    let (m, r) = (s(14), (w - s(14)).max(s(15)));
    let frame = RECT { left: m, top: s(14), right: r, bottom: s(46) };
    let edit_h = s(20);
    let edit = RECT {
        left: frame.left + s(10),
        top: frame.top + (frame.bottom - frame.top - edit_h) / 2,
        right: frame.right - s(10),
        bottom: frame.top + (frame.bottom - frame.top - edit_h) / 2 + edit_h,
    };
    let status = RECT { left: m, top: s(54), right: r, bottom: s(74) };
    let list = RECT { left: m, top: s(82), right: r, bottom: (h - s(14)).max(s(83)) };
    Areas { frame, edit, status, list }
}

/// Texto de la línea de estado, sin tocar ventanas: cargando por primera
/// vez, historial vacío, consulta sin resultados o recuento. En los dos
/// últimos casos se añade el aviso de conversaciones sin texto de imagen.
pub(crate) fn status_text(first_loading: bool, total: usize, shown: usize, without_image: usize, query: &str) -> String {
    let t = |k: i18n::Key| i18n::t_current(k);
    let suffix = |base: String| {
        if without_image > 0 {
            format!("{} · {}", base, t(i18n::Key::FindNoImageText).replace("{}", &without_image.to_string()))
        } else {
            base
        }
    };
    if first_loading {
        return t(i18n::Key::FindLoading).to_string();
    }
    if total == 0 {
        return t(i18n::Key::NoConversations).to_string();
    }
    if !Query::parse(query).is_empty() && shown == 0 {
        return suffix(t(i18n::Key::FindNone).replace("{}", query.trim()));
    }
    suffix(t(i18n::Key::FindCount).replace("{n}", &shown.to_string()).replace("{total}", &total.to_string()))
}

fn make_fonts(dpi: u32) -> (HFONT, HFONT, HFONT, HFONT) {
    (make_font(13, dpi, false), make_font(12, dpi, false), make_font(13, dpi, true), make_font(12, dpi, true))
}

fn source_label(source: Source) -> &'static str {
    i18n::t_current(match source {
        Source::Answer => i18n::Key::FindSourceAnswer,
        Source::Image => i18n::Key::FindSourceImage,
        Source::Question => i18n::Key::FindSourceQuestion,
    })
}

pub fn window() -> HWND {
    STATE.with_borrow(|s| s.as_ref().map(|s| s.hwnd).unwrap_or_default())
}

pub fn open(owner: HWND) {
    open_impl(owner, None, false);
}

#[cfg(test)]
pub(crate) fn open_offscreen() {
    open_impl(HWND::default(), Some(96), true);
}

pub fn close() {
    let hwnd = window();
    if !hwnd.0.is_null() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

pub fn config_changed() {
    let Some((hwnd, edit, list)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.hwnd, s.edit, s.list))) else { return };
    unsafe {
        set_text(hwnd, i18n::t_current(i18n::Key::FindTitle));
        // La caja vacía se pinta en `edit_proc`: invalidarla repinta
        // el texto de guía en el idioma nuevo.
        let _ = InvalidateRect(edit, None, true);
        let _ = InvalidateRect(hwnd, None, true);
        // Con WS_CLIPCHILDREN invalidar el padre no repinta los hijos:
        // sin esto las filas seguirían en el idioma anterior.
        let _ = InvalidateRect(list, None, true);
    }
    refresh_status();
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: CLASS,
            ..Default::default()
        });
    });
}

fn apply_dark(hwnd: HWND) {
    unsafe {
        let v: i32 = 1;
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE,
            &v as *const _ as *const _,
            size_of::<i32>() as u32,
        );
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_CAPTION_COLOR,
            &BG as *const _ as *const _,
            size_of::<COLORREF>() as u32,
        );
    }
}

/// Rectángulo exterior para que el cliente mida 560×520 lógicos a `dpi`.
fn window_rect_for_dpi(dpi: u32) -> RECT {
    let mut r = RECT { left: 0, top: 0, right: scale(560, dpi), bottom: scale(520, dpi) };
    let _ = unsafe { AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, false, WINDOW_EX_STYLE(0), dpi) };
    r
}

fn centered_pos(w: i32, h: i32, offscreen: bool, dpi: u32) -> (i32, i32) {
    if offscreen {
        return (-scale(2000, dpi), -scale(2000, dpi));
    }
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return ((GetSystemMetrics(SM_CXSCREEN) - w) / 2, (GetSystemMetrics(SM_CYSCREEN) - h) / 2);
        }
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            let a = mi.rcWork;
            return ((a.left + a.right - w) / 2, (a.top + a.bottom - h) / 2);
        }
        ((GetSystemMetrics(SM_CXSCREEN) - w) / 2, (GetSystemMetrics(SM_CYSCREEN) - h) / 2)
    }
}

fn open_impl(owner: HWND, force_dpi: Option<u32>, offscreen: bool) {
    unsafe {
        if !offscreen {
            if let Some(hwnd) = STATE.with_borrow(|s| s.as_ref().map(|s| s.hwnd)) {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
                return;
            }
        }
        register_class();
        let mut dpi = force_dpi.unwrap_or_else(system_dpi);
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let outer = window_rect_for_dpi(dpi);
        let (x, y) = centered_pos(outer.right - outer.left, outer.bottom - outer.top, offscreen, dpi);
        let ex = if offscreen { WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW } else { WS_EX_APPWINDOW };
        let title = wide(i18n::t_current(i18n::Key::FindTitle));
        let Ok(hwnd) = CreateWindowExW(ex, CLASS, PCWSTR(title.as_ptr()), style, x, y, outer.right - outer.left, outer.bottom - outer.top, None, None, instance(), None) else {
            return;
        };
        apply_dark(hwnd);
        let _ = send(hwnd, WM_SETICON, ICON_SMALL as usize, icon(scale(16, dpi)).0 as isize);
        let _ = send(hwnd, WM_SETICON, ICON_BIG as usize, icon(scale(32, dpi)).0 as isize);
        // Sin dpi forzado, el real puede diferir del del sistema: se
        // vuelve a leer tras crearla y se corrige el exterior antes de
        // crear los hijos, sin que el cliente cambie de tamaño lógico.
        if force_dpi.is_none() {
            let real = GetDpiForWindow(hwnd);
            if real != dpi && real != 0 {
                dpi = real;
                let outer = window_rect_for_dpi(dpi);
                let (x, y) = centered_pos(outer.right - outer.left, outer.bottom - outer.top, offscreen, dpi);
                let _ = SetWindowPos(hwnd, None, x, y, outer.right - outer.left, outer.bottom - outer.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        let (font, small, bold, bold_small) = make_fonts(dpi);
        let mk = |class: PCWSTR, text: PCWSTR, style: WINDOW_STYLE, id: usize| -> HWND {
            CreateWindowExW(WINDOW_EX_STYLE(0), class, text, WS_CHILD | WS_VISIBLE | style, 0, 0, 10, 10, hwnd, HMENU(id as *mut _), instance(), None).unwrap_or_default()
        };
        let edit = mk(w!("EDIT"), w!(""), WINDOW_STYLE(WS_TABSTOP.0 | (ES_AUTOHSCROLL as u32)), ID_EDIT);
        // 128 | 16384 = SS_NOPREFIX | SS_ENDELLIPSIS (SystemServices no
        // está entre las features de `windows` 0.58 activadas).
        let status = mk(w!("STATIC"), w!(""), WINDOW_STYLE(128 | 16384), 0);
        let list = mk(w!("LISTBOX"), w!(""), WINDOW_STYLE(WS_TABSTOP.0 | WS_VSCROLL.0 | (LBS_OWNERDRAWFIXED | LBS_NODATA | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32), ID_LIST);
        let _ = send(edit, WM_SETFONT, font.0 as usize, 1);
        let _ = send(status, WM_SETFONT, small.0 as usize, 1);
        let _ = send(list, WM_SETFONT, font.0 as usize, 1);
        let _ = SetWindowTheme(list, w!("DarkMode_Explorer"), None);
        let _ = send(list, LB_SETITEMHEIGHT, 0, scale(ROW_H, dpi) as isize);
        let _ = SetWindowSubclass(edit, Some(edit_proc), 1, 0);
        let _ = SetWindowSubclass(list, Some(list_proc), 2, 0);
        STATE.with_borrow_mut(|s| {
            *s = Some(State {
                hwnd, owner, edit, status, list, dpi, font, small, bold, bold_small,
                docs: Vec::new(), query: Query::default(), results: Vec::new(),
                loading: false, loaded: false, gen: 0, status_override: None,
            });
        });
        layout(hwnd);
        let _ = ShowWindow(hwnd, if offscreen { SW_SHOWNOACTIVATE } else { SW_SHOW });
        if !offscreen {
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(edit);
        }
        start_load(hwnd);
    }
}

/// Una carga a la vez, siempre en un hilo: el historial no se lee en la
/// interfaz. El `gen` de la carga descarta resultados de aperturas viejas.
fn start_load(hwnd: HWND) {
    let Some(gen) = STATE.with_borrow_mut(|s| {
        let st = s.as_mut()?;
        if st.loading {
            return None;
        }
        st.loading = true;
        st.gen = next_gen();
        st.status_override = None;
        Some(st.gen)
    }) else { return };
    refresh_status();
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let docs: Vec<Doc> = history::list().into_iter().map(|c| Doc::new(&c)).collect();
        let _ = post_box(HWND(target as *mut _), WM_APP_FIND, (gen, docs));
    });
}

fn refresh_status() {
    let Some((status, edit)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.status, s.edit))) else { return };
    let query_text = window_text(edit);
    let text = STATE.with_borrow(|s| {
        let Some(st) = s.as_ref() else { return String::new() };
        if let Some(over) = &st.status_override {
            return over.clone();
        }
        status_text(st.loading && !st.loaded, st.docs.len(), st.results.len(), st.docs.iter().filter(|d| !d.has_image_text).count(), &query_text)
    });
    set_text(status, &text);
}

/// Rellena la lista con la consulta actual. Si `preserve` es cierto, la
/// selección se mantiene por `id`; si no, se elige el primero y se va
/// arriba. Los mensajes se envían solo tras soltar el préstamo.
/// La lista es virtual (`LBS_NODATA`): con 500 conversaciones los
/// `LB_ADDSTRING` costaban 40-200 ms por pulsación y `LB_SETCOUNT`
/// 0,05 ms; `draw_row` ya pinta cada fila desde el estado por `itemID`.
fn refill(preserve: bool) {
    let Some((edit, list)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.edit, s.list))) else { return };
    let text = window_text(edit);
    // La selección se lee antes de tomar el préstamo: `send` envía un
    // mensaje a la ventana y no puede hacerse con el `RefCell` prestado.
    let cur = if preserve { send(list, LB_GETCURSEL, 0, 0) } else { -1 };
    let selected_id = if preserve && cur >= 0 {
        STATE.with_borrow(|s| {
            let st = s.as_ref()?;
            st.results.get(cur as usize).and_then(|&di| st.docs.get(di)).map(|d| d.id.clone())
        })
    } else {
        None
    };
    let (count, sel_idx) = STATE.with_borrow_mut(|s| {
        let Some(st) = s.as_mut() else { return (0usize, 0usize) };
        let query = Query::parse(&text);
        st.query = query.clone();
        st.results = st.docs.iter().enumerate().filter(|(_, d)| d.matches(&query)).map(|(i, _)| i).collect();
        st.status_override = None;
        let sel_idx = selected_id
            .as_deref()
            .and_then(|id| st.results.iter().position(|&di| st.docs.get(di).is_some_and(|d| d.id == id)))
            .unwrap_or(0);
        (st.results.len(), sel_idx)
    });
    unsafe {
        let _ = send(list, WM_SETREDRAW, 0, 0);
        let _ = send(list, LB_SETCOUNT, count, 0);
        if count > 0 {
            let _ = send(list, LB_SETCURSEL, sel_idx, 0);
        }
        if !preserve {
            let _ = send(list, LB_SETTOPINDEX, 0, 0);
        }
        let _ = send(list, WM_SETREDRAW, 1, 0);
        let _ = InvalidateRect(list, None, true);
    }
    refresh_status();
}

fn on_find_loaded(gen: usize, docs: Vec<Doc>) {
    let same = STATE.with_borrow_mut(|s| {
        let Some(st) = s.as_mut() else { return true };
        if gen != st.gen {
            return true;
        }
        let fingerprint = |docs: &[Doc]| -> Vec<(String, u64, bool)> { docs.iter().map(|d| (d.id.clone(), d.updated, d.has_image_text)).collect() };
        if fingerprint(&st.docs) == fingerprint(&docs) {
            st.loading = false;
            st.loaded = true;
            return true;
        }
        st.docs = docs;
        st.loading = false;
        st.loaded = true;
        false
    });
    if same {
        refresh_status();
        return;
    }
    refill(true);
}

fn set_status_override(text: String) {
    STATE.with_borrow_mut(|s| {
        if let Some(st) = s.as_mut() {
            st.status_override = Some(text);
        }
    });
    refresh_status();
}

fn open_selected() {
    let Some((list, owner)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.list, s.owner))) else { return };
    let cur = send(list, LB_GETCURSEL, 0, 0);
    if cur < 0 {
        return;
    }
    let Some(id) = STATE.with_borrow(|s| {
        let st = s.as_ref()?;
        st.results.get(cur as usize).and_then(|&di| st.docs.get(di)).map(|d| d.id.clone())
    }) else { return };
    if crate::chat::focus_conv(&id) {
        STATE.with_borrow_mut(|s| {
            if let Some(st) = s.as_mut() {
                st.status_override = None;
            }
        });
        refresh_status();
        return;
    }
    if !crate::chat::can_open_new() {
        set_status_override(i18n::t_current(i18n::Key::FindMaxWindows).to_string());
        return;
    }
    match history::load(&id) {
        None => set_status_override(i18n::t_current(i18n::Key::FindGone).to_string()),
        Some(c) => {
            crate::chat::resume(owner, c);
            STATE.with_borrow_mut(|s| {
                if let Some(st) = s.as_mut() {
                    st.status_override = None;
                }
            });
            refresh_status();
        }
    }
}

fn layout(hwnd: HWND) {
    let Some((edit, status, list, dpi)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.edit, s.status, s.list, s.dpi))) else { return };
    let mut c = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut c) }.is_err() {
        return;
    }
    let a = areas(c.right, c.bottom, dpi);
    unsafe {
        for (h, r) in [(edit, a.edit), (status, a.status), (list, a.list)] {
            let _ = SetWindowPos(h, None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

/// Dibuja `text` por tramos según `marks` (rangos de bytes): el tramo
/// marcado con `marked_font`/`marked`, el resto con `font`/`base`. El
/// último tramo que no quepa se acorta con «…»; nada se dibuja más allá
/// de `width`.
#[allow(clippy::too_many_arguments)]
unsafe fn draw_segments(dc: HDC, text: &str, marks: &[std::ops::Range<usize>], x: i32, y: i32, width: i32, height: i32, font: HFONT, marked_font: HFONT, base: COLORREF, marked: COLORREF) {
    let mut pos = x;
    let end_x = x + width;
    let mut start = 0usize;
    let draw = |seg: &str, f: HFONT, color: COLORREF, pos: &mut i32| {
        if seg.is_empty() {
            return;
        }
        let w = theme::measure_text(dc, f, seg);
        if *pos + w <= end_x {
            theme::text(dc, f, seg, &RECT { left: *pos, top: y, right: *pos + w, bottom: y + height }, color, DT_SINGLELINE | DT_TOP | DT_NOPREFIX);
            *pos += w;
        } else {
            // `DT_END_ELLIPSIS` recorta con «…» dentro del rectángulo
            // hasta `end_x`, sin medir carácter a carácter.
            theme::text(dc, f, seg, &RECT { left: *pos, top: y, right: end_x, bottom: y + height }, color, DT_SINGLELINE | DT_TOP | DT_NOPREFIX | DT_END_ELLIPSIS);
            *pos = end_x + 1; // marca «no cabe más»
        }
    };
    for range in marks {
        draw(&text[start..range.start.min(text.len())], font, base, &mut pos);
        if pos > end_x {
            return;
        }
        draw(&text[range.start..range.end.min(text.len())], marked_font, marked, &mut pos);
        start = range.end.min(text.len());
    }
    if pos <= end_x {
        draw(&text[start..], font, base, &mut pos);
    }
}

fn draw_row(d: &DRAWITEMSTRUCT) {
    if d.itemID == u32::MAX {
        return;
    }
    // Copia lo necesario para dibujar fuera del préstamo: el fragmento se
    // calcula solo para esta fila visible.
    let Some((dpi, small, bold, bold_small, title, updated, query, snippet)) = STATE.with_borrow(|s| {
        let st = s.as_ref()?;
        let doc = st.docs.get(*st.results.get(d.itemID as usize)?)?;
        Some((st.dpi, st.small, st.bold, st.bold_small, doc.title.clone(), doc.updated, st.query.clone(), doc.snippet(&st.query)))
    }) else { return };
    let s = |v: i32| scale(v, dpi);
    let dc = d.hDC;
    let r = d.rcItem;
    unsafe {
        // Windows no borra el fondo al cambiar la selección: sin esto
        // queda el rectángulo de la fila antes seleccionada.
        theme::fill_rect_color(dc, &r, theme::BG);
        if (d.itemState.0 & ODS_SELECTED.0) != 0 {
            theme::round_rect_fill(dc, &RECT { left: r.left + s(4), top: r.top + s(2), right: r.right - s(4), bottom: r.bottom - s(2) }, theme::SELECTED, s(6));
        }
        let pad = s(12);
        let date = crate::main_time(updated);
        let date_w = theme::measure_text(dc, small, &date);
        let y1 = r.top + s(9);
        draw_segments(dc, &title, &crate::find::marks(&title, &query), r.left + pad, y1, (r.right - pad - date_w - s(8) - (r.left + pad)).max(0), s(18), bold, bold, theme::FG, theme::ACCENT);
        theme::text(dc, small, &date, &RECT { left: r.right - pad - date_w, top: y1, right: r.right - pad, bottom: y1 + s(18) }, theme::MUTED, DT_SINGLELINE | DT_TOP | DT_NOPREFIX | DT_RIGHT);
        if let Some(snippet) = snippet {
            let prefix = format!("{} · ", source_label(snippet.source));
            let combined = format!("{prefix}{}", snippet.text);
            let marks: Vec<std::ops::Range<usize>> = crate::find::marks(&snippet.text, &query)
                .into_iter()
                .map(|m| prefix.len() + m.start..prefix.len() + m.end)
                .collect();
            draw_segments(dc, &combined, &marks, r.left + pad, y1 + s(20), r.right - pad - (r.left + pad), s(16), small, bold_small, theme::MUTED, theme::ACCENT);
        }
    }
}

fn state_hwnds() -> (HWND, HWND, HWND, HWND) {
    STATE.with_borrow(|s| s.as_ref().map(|st| (st.hwnd, st.edit, st.status, st.list)).unwrap_or_default())
}

extern "system" fn edit_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, u_id: usize, _: usize) -> LRESULT {
    unsafe {
        match msg {
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(h, Some(edit_proc), u_id);
                return DefSubclassProc(h, msg, wp, lp);
            }
            WM_PAINT => {
                let r = DefSubclassProc(h, msg, wp, lp);
                if GetWindowTextLengthW(h) == 0 {
                    let dc = GetDC(h);
                    let old = SelectObject(dc, HGDIOBJ(send(h, WM_GETFONT, 0, 0) as *mut _));
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, theme::MUTED);
                    let mut rc = RECT::default();
                    let _ = GetClientRect(h, &mut rc);
                    let mut t = wide(i18n::t_current(i18n::Key::FindPlaceholder));
                    t.pop();
                    let _ = DrawTextW(dc, &mut t, &mut rc, DT_LEFT | DT_NOPREFIX);
                    SelectObject(dc, old);
                    ReleaseDC(h, dc);
                }
                return r;
            }
            WM_KEYDOWN => match wp.0 as u16 {
                k if k == VK_UP.0 || k == VK_DOWN.0 || k == VK_PRIOR.0 || k == VK_NEXT.0 => {
                    let (_, _, _, list) = state_hwnds();
                    if !list.0.is_null() {
                        return SendMessageW(list, msg, wp, lp);
                    }
                }
                k if k == VK_RETURN.0 => {
                    open_selected();
                    return LRESULT(0);
                }
                k if k == VK_ESCAPE.0 => {
                    let (hwnd, _, _, _) = state_hwnds();
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                    return LRESULT(0);
                }
                k if k == VK_TAB.0 => {
                    let (_, _, _, list) = state_hwnds();
                    if !list.0.is_null() {
                        let _ = SetFocus(list);
                    }
                    return LRESULT(0);
                }
                _ => {}
            },
            WM_CHAR if wp.0 == 13 || wp.0 == 27 || wp.0 == 9 => return LRESULT(0),
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

extern "system" fn list_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, u_id: usize, _: usize) -> LRESULT {
    unsafe {
        match msg {
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(h, Some(list_proc), u_id);
                return DefSubclassProc(h, msg, wp, lp);
            }
            WM_KEYDOWN => match wp.0 as u16 {
                k if k == VK_RETURN.0 => {
                    open_selected();
                    return LRESULT(0);
                }
                k if k == VK_ESCAPE.0 => {
                    let (hwnd, _, _, _) = state_hwnds();
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                    return LRESULT(0);
                }
                k if k == VK_TAB.0 => {
                    let (_, edit, _, _) = state_hwnds();
                    if !edit.0.is_null() {
                        let _ = SetFocus(edit);
                    }
                    return LRESULT(0);
                }
                _ => {}
            },
            WM_CHAR if wp.0 == 8 || wp.0 >= 32 => {
                let (_, edit, _, _) = state_hwnds();
                if !edit.0.is_null() {
                    let _ = SetFocus(edit);
                    return SendMessageW(edit, msg, wp, lp);
                }
            }
            WM_CHAR if wp.0 == 13 || wp.0 == 27 || wp.0 == 9 => return LRESULT(0),
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

pub extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_APP_FIND => {
                let (gen, docs) = take_box::<(usize, Vec<Doc>)>(lp);
                on_find_loaded(gen, docs);
                return LRESULT(0);
            }
            WM_GETMINMAXINFO => {
                let dpi = STATE.with_borrow(|s| s.as_ref().map(|st| st.dpi).unwrap_or_else(system_dpi));
                let mmi = &mut *(lp.0 as *mut MINMAXINFO);
                mmi.ptMinTrackSize = POINT { x: scale(380, dpi), y: scale(300, dpi) };
                return LRESULT(0);
            }
            WM_ACTIVATE if wp.0 & 0xffff != 0 => {
                let (_, edit, _, _) = state_hwnds();
                start_load(hwnd);
                if !edit.0.is_null() {
                    let _ = SetFocus(edit);
                }
                return LRESULT(0);
            }
            WM_SIZE => {
                layout(hwnd);
                // El marco lo dibuja el padre en `WM_PAINT`: tras recolocar
                // los hijos, el cliente queda con restos sin invalidar.
                let _ = InvalidateRect(hwnd, None, true);
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                let new_dpi = GetDpiForWindow(hwnd);
                let Some((old_fonts, (hwnd2, edit, status, list))) = STATE.with_borrow(|s| {
                    s.as_ref().map(|st| ((st.font, st.small, st.bold, st.bold_small), (st.hwnd, st.edit, st.status, st.list)))
                }) else { return LRESULT(0) };
                if new_dpi == 0 || new_dpi == STATE.with_borrow(|s| s.as_ref().map(|st| st.dpi).unwrap_or(0)) {
                    return LRESULT(0);
                }
                let new_fonts = make_fonts(new_dpi);
                STATE.with_borrow_mut(|s| {
                    if let Some(st) = s.as_mut() {
                        st.dpi = new_dpi;
                        st.font = new_fonts.0;
                        st.small = new_fonts.1;
                        st.bold = new_fonts.2;
                        st.bold_small = new_fonts.3;
                    }
                });
                let r = *(lp.0 as *const RECT);
                let _ = SetWindowPos(hwnd2, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                let _ = send(edit, WM_SETFONT, new_fonts.0.0 as usize, 1);
                let _ = send(status, WM_SETFONT, new_fonts.1.0 as usize, 1);
                let _ = send(list, WM_SETFONT, new_fonts.0.0 as usize, 1);
                let _ = send(list, LB_SETITEMHEIGHT, 0, scale(ROW_H, new_dpi) as isize);
                layout(hwnd2);
                for f in [old_fonts.0, old_fonts.1, old_fonts.2, old_fonts.3] {
                    let _ = DeleteObject(f);
                }
                let _ = InvalidateRect(hwnd2, None, true);
                return LRESULT(0);
            }
            WM_COMMAND => {
                let notify = (wp.0 >> 16) as u32;
                let (_, edit, _, list) = state_hwnds();
                if notify == EN_CHANGE && lp.0 == edit.0 as isize {
                    // Vacía <-> con texto: repintar entera para que el
                    // texto de guía (pintado en `edit_proc`) aparezca o
                    // desaparezca, no solo el carácter editado.
                    let _ = InvalidateRect(edit, None, true);
                    refill(false);
                    return LRESULT(0);
                }
                if notify == LBN_DBLCLK && lp.0 == list.0 as isize {
                    open_selected();
                    return LRESULT(0);
                }
                if notify == EN_SETFOCUS || notify == EN_KILLFOCUS {
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                return LRESULT(0);
            }
            WM_DRAWITEM => {
                draw_row(&*(lp.0 as *const DRAWITEMSTRUCT));
                return LRESULT(1);
            }
            WM_CTLCOLOREDIT => {
                let dc = HDC(wp.0 as *mut _);
                SetTextColor(dc, theme::FG);
                SetBkColor(dc, theme::FIELD);
                SetDCBrushColor(dc, theme::FIELD);
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            WM_CTLCOLORSTATIC => {
                let dc = HDC(wp.0 as *mut _);
                SetTextColor(dc, theme::MUTED);
                SetBkColor(dc, theme::BG);
                SetDCBrushColor(dc, theme::BG);
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            WM_CTLCOLORLISTBOX => {
                let dc = HDC(wp.0 as *mut _);
                SetTextColor(dc, theme::FG);
                SetBkColor(dc, theme::BG);
                SetDCBrushColor(dc, theme::BG);
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            WM_ERASEBKGND => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let b = CreateSolidBrush(theme::BG);
                let _ = FillRect(HDC(wp.0 as *mut _), &r, b);
                let _ = DeleteObject(b);
                return LRESULT(1);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let (dpi, edit) = STATE.with_borrow(|s| s.as_ref().map(|st| (st.dpi, st.edit)).unwrap_or((GetDpiForWindow(hwnd), HWND::default())));
                let a = areas(r.right, r.bottom, dpi);
                let focused = GetFocus().0 == edit.0;
                theme::round_rect_bordered(dc, &a.frame, theme::FIELD, if focused { theme::ACCENT } else { theme::BORDER }, scale(6, dpi));
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                // Estado fuera del préstamo antes de tocar GDI ni la cola:
                // los Box de WM_APP_FIND pendientes se liberan aquí.
                let taken = STATE.with_borrow_mut(|s| s.take());
                if let Some(st) = taken {
                    for f in [st.font, st.small, st.bold, st.bold_small] {
                        let _ = DeleteObject(f);
                    }
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, hwnd, WM_APP_FIND, WM_APP_FIND, PM_REMOVE).as_bool() {
                        let _ = take_box::<(usize, Vec<Doc>)>(m.lParam);
                    }
                    drop(st);
                }
                trim_working_set();
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Conversation, Message};
    use std::{
        path::PathBuf,
        sync::Mutex,
        time::Duration,
    };

    /// Mismo mutex nombrado que Ajustes: las ventanas de prueba de dos
    /// módulos no corren a la vez sobre el mismo punto fuera de pantalla.
    static LOCAL: Mutex<()> = Mutex::new(());
    struct TestGuard {
        _inner: std::sync::MutexGuard<'static, ()>,
        _data: std::sync::MutexGuard<'static, ()>,
        handle: windows::Win32::Foundation::HANDLE,
        /// Carpeta temporal creada por `setup`: el `Drop` la borra,
        /// solo la de este test.
        dir: std::cell::RefCell<Option<PathBuf>>,
    }
    impl Drop for TestGuard {
        fn drop(&mut self) {
            if let Some(dir) = self.dir.take() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            unsafe { let _ = windows::Win32::Foundation::CloseHandle(self.handle); }
        }
    }
    fn test_guard() -> TestGuard {
        unsafe {
            let handle = windows::Win32::System::Threading::CreateMutexW(None, false, w!("LocalContextUiTestLock")).unwrap_or_default();
            if !handle.0.is_null() {
                let _ = windows::Win32::System::Threading::WaitForSingleObject(handle, windows::Win32::System::Threading::INFINITE);
            }
            TestGuard {
                _inner: LOCAL.lock().unwrap_or_else(|e| e.into_inner()),
                _data: crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner()),
                handle,
                dir: std::cell::RefCell::new(None),
            }
        }
    }
    fn unique_data_dir() -> PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        std::env::temp_dir().join(format!("localcontext-find-test-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)))
    }
    /// Carpeta temporal nueva y idioma fijado (nunca la real). La
    /// registra en el guardián para que la borre al terminar el test.
    fn setup(guard: &TestGuard, lang: &str) -> PathBuf {
        if let Some(prev) = guard.dir.take() {
            let _ = std::fs::remove_dir_all(&prev);
        }
        let dir = unique_data_dir();
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("history")).unwrap();
        std::env::set_var("LOCALCONTEXT_DATA", &dir);
        crate::i18n::set_from_config_value(lang);
        guard.dir.replace(Some(dir.clone()));
        dir
    }
    fn msg(role: &str, text: &str, auto: bool) -> Message {
        Message { role: role.into(), text: text.into(), auto, sources: Vec::new(), direct: false }
    }
    fn write_conv(dir: &std::path::Path, id: &str, updated: u64, ocr: Option<&str>, messages: Vec<Message>) {
        let c = Conversation { id: id.into(), updated, ocr: ocr.map(str::to_string), messages };
        std::fs::write(dir.join("history").join(format!("{id}.json")), serde_json::to_vec(&c).unwrap()).unwrap();
    }
    fn open_find(dpi: u32) -> HWND {
        open_impl(HWND::default(), Some(dpi), true);
        let hwnd = window();
        assert!(!hwnd.0.is_null(), "la ventana de búsqueda debe crearse");
        hwnd
    }
    fn drain_queue() {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                let _ = DispatchMessageW(&m);
            }
        }
    }
    fn state_loaded() -> bool {
        STATE.with_borrow(|s| s.as_ref().is_some_and(|st| st.loaded && !st.loading))
    }
    fn state_docs_len() -> usize {
        STATE.with_borrow(|s| s.as_ref().map(|st| st.docs.len()).unwrap_or(0))
    }
    fn wait_loaded() {
        for _ in 0..200 {
            drain_queue();
            if state_loaded() { return; }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("la carga no llegó: docs={} loaded={}", state_docs_len(), state_loaded());
    }
    fn wait_docs(n: usize) {
        for _ in 0..200 {
            drain_queue();
            if state_docs_len() == n && state_loaded() { return; }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("docs={} esperado {n}", state_docs_len());
    }
    fn hwnds() -> (HWND, HWND, HWND) {
        STATE.with_borrow(|s| s.as_ref().map(|st| (st.edit, st.status, st.list)).unwrap_or_default())
    }
    fn list_count() -> isize { let (_, _, list) = hwnds(); send(list, LB_GETCOUNT, 0, 0) }
    fn list_sel() -> isize { let (_, _, list) = hwnds(); send(list, LB_GETCURSEL, 0, 0) }
    fn set_query(edit: HWND, text: &str) { set_text(edit, text); drain_queue(); }
    fn close_find(hwnd: HWND) {
        if !hwnd.0.is_null() {
            unsafe { let _ = DestroyWindow(hwnd); }
            drain_queue();
        }
    }
    fn status() -> String {
        let (_, status, _) = hwnds();
        window_text(status)
    }
    fn state_gen() -> usize {
        STATE.with_borrow(|s| s.as_ref().map(|st| st.gen).unwrap_or(0))
    }
    /// Tres conversaciones en orden descendente de `updated`.
    fn seed_tres(dir: &std::path::Path) {
        write_conv(dir, "a", 1_700_000_003, Some("texto de la imagen"), vec![msg("assistant", "La Factura del proveedor", false)]);
        write_conv(dir, "b", 1_700_000_002, None, vec![msg("assistant", "Otro tema general", false)]);
        write_conv(dir, "c", 1_700_000_001, None, vec![msg("user", "pregunta sobre el importe", false), msg("assistant", "Respuesta breve", false)]);
    }

    #[test]
    fn carga_y_lista_mas_de_25() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        for i in 0..30 {
            write_conv(&dir, &format!("c{i}"), 1_700_000_000 + i, Some("texto de la imagen"), vec![msg("assistant", &format!("Conversación {i} tema general"), false)]);
        }
        let hwnd = open_find(96);
        wait_docs(30);
        assert_eq!(list_count(), 30);
        assert_eq!(list_sel(), 0);
        close_find(hwnd);
    }

    #[test]
    fn escribir_filtra_y_factura_con_tilde() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        seed_tres(&dir);
        let hwnd = open_find(96);
        wait_loaded();
        assert_eq!(list_count(), 3);
        let (edit, _, _) = hwnds();
        set_query(edit, "factúra");
        assert_eq!(list_count(), 1, "«factúra» debe encontrar «Factura»");
        assert!(status().contains("1 de 3"), "estado: {}", status());
        close_find(hwnd);
    }

    #[test]
    fn flecha_abajo_mueve_la_seleccion() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        seed_tres(&dir);
        let hwnd = open_find(96);
        wait_loaded();
        assert_eq!(list_sel(), 0);
        // La tecla va a la caja, que es lo que hace el usuario: el
        // subclase la reenvía a la lista sin salir de la caja.
        let (edit, _, _) = hwnds();
        let _ = send(edit, WM_KEYDOWN, VK_DOWN.0 as usize, 0);
        drain_queue();
        assert_eq!(list_sel(), 1);
        assert_eq!(window_text(edit), "", "la flecha no se escribe en la caja");
        close_find(hwnd);
    }

    #[test]
    fn tab_en_la_caja_pasa_a_la_lista_sin_escribir() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        seed_tres(&dir);
        let hwnd = open_find(96);
        wait_loaded();
        let (edit, _, list) = hwnds();
        let _ = send(edit, WM_KEYDOWN, VK_TAB.0 as usize, 0);
        drain_queue();
        assert_eq!(window_text(edit), "", "Tab no se escribe en la caja");
        assert_eq!(unsafe { GetFocus() }, list, "Tab pasa el foco a la lista");
        close_find(hwnd);
    }

    #[test]
    fn caracter_en_la_lista_acaba_en_la_caja() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        seed_tres(&dir);
        let hwnd = open_find(96);
        wait_loaded();
        let (edit, _, list) = hwnds();
        let _ = send(list, WM_CHAR, 'x' as usize, 0);
        drain_queue();
        assert_eq!(window_text(edit), "x", "escribir con la lista activa sigue en la caja");
        close_find(hwnd);
    }

    #[test]
    fn esc_en_la_caja_cierra_la_ventana() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        seed_tres(&dir);
        let hwnd = open_find(96);
        wait_loaded();
        let (edit, _, _) = hwnds();
        let _ = send(edit, WM_KEYDOWN, VK_ESCAPE.0 as usize, 0);
        drain_queue();
        assert!(!unsafe { IsWindow(hwnd) }.as_bool(), "Esc cierra la búsqueda");
        assert!(STATE.with_borrow(|s| s.is_none()));
    }

    #[test]
    fn sin_resultados_muestra_find_none() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        for i in 0..2 {
            write_conv(&dir, &format!("c{i}"), 1_700_000_000 + i, Some("texto de la imagen"), vec![msg("assistant", "Tema general", false)]);
        }
        let hwnd = open_find(96);
        wait_loaded();
        let (edit, _, _) = hwnds();
        set_query(edit, "palabranadie");
        assert_eq!(list_count(), 0);
        assert_eq!(status(), crate::i18n::t_current(crate::i18n::Key::FindNone).replace("{}", "palabranadie"));
        close_find(hwnd);
    }

    #[test]
    fn historial_vacio_muestra_sin_conversaciones() {
        let _guard = test_guard();
        let _dir = setup(&_guard, "es");
        let hwnd = open_find(96);
        wait_loaded();
        assert_eq!(list_count(), 0);
        assert_eq!(status(), crate::i18n::t_current(crate::i18n::Key::NoConversations));
        close_find(hwnd);
    }

    #[test]
    fn gen_vieja_se_descarta() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        seed_tres(&dir);
        let hwnd = open_find(96);
        wait_loaded();
        let gen = state_gen();
        assert!(gen > 0);
        // Una carga anterior que llega tarde: no debe pisar los docs.
        on_find_loaded(gen - 1, Vec::new());
        drain_queue();
        assert_eq!(state_docs_len(), 3);
        assert_eq!(list_count(), 3);
        close_find(hwnd);
    }

    #[test]
    fn recargar_conserva_seleccion_y_consulta() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        // Cuatro con «factura»; la segunda por orden es «d».
        write_conv(&dir, "a", 1_700_000_004, None, vec![msg("assistant", "factura uno", false)]);
        write_conv(&dir, "d", 1_700_000_003, None, vec![msg("assistant", "factura dos", false)]);
        write_conv(&dir, "e", 1_700_000_002, None, vec![msg("assistant", "factura tres", false)]);
        write_conv(&dir, "f", 1_700_000_001, None, vec![msg("assistant", "factura cuatro", false)]);
        let hwnd = open_find(96);
        wait_loaded();
        let (edit, _, list) = hwnds();
        set_query(edit, "factura");
        assert_eq!(list_count(), 4);
        let _ = send(list, LB_SETCURSEL, 1, 0);
        assert_eq!(list_sel(), 1);
        // Cambia un campo de la huella (OCR de «a») sin reordenar: la
        // recarga sí rellena la lista, pero debe mantener la selección.
        write_conv(&dir, "a", 1_700_000_004, Some("texto de la imagen"), vec![msg("assistant", "factura uno", false)]);
        start_load(hwnd);
        wait_loaded();
        assert_eq!(list_count(), 4);
        assert_eq!(list_sel(), 1, "la selección se mantiene por id al recargar");
        assert_eq!(window_text(edit), "factura");
        close_find(hwnd);
    }

    #[test]
    fn borrar_json_e_intro_muestra_find_gone() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        seed_tres(&dir);
        let hwnd = open_find(96);
        wait_loaded();
        assert_eq!(list_sel(), 0, "la primera es «a», la de mayor updated");
        let _ = std::fs::remove_file(dir.join("history").join("a.json"));
        let (edit, _, _) = hwnds();
        let _ = send(edit, WM_KEYDOWN, VK_RETURN.0 as usize, 0);
        drain_queue();
        assert_eq!(status(), crate::i18n::t_current(crate::i18n::Key::FindGone));
        close_find(hwnd);
    }

    #[test]
    fn cerrar_con_carga_pendiente_no_rompe_nada() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        seed_tres(&dir);
        let hwnd = open_find(96);
        // Sin esperar a la carga: el hilo puede publicar tras destruir,
        // y el Box debe liberarse sin ventana destino.
        close_find(hwnd);
        assert!(!unsafe { IsWindow(hwnd) }.as_bool());
        assert!(STATE.with_borrow(|s| s.is_none()));
        std::thread::sleep(Duration::from_millis(30));
        drain_queue();
        assert!(STATE.with_borrow(|s| s.is_none()));
    }

    #[test]
    fn abrir_cerrar_50_sin_fugas() {
        if crate::util::relaunch_alone("find_window::tests::abrir_cerrar_50_sin_fugas") {
            return;
        }
        let _guard = test_guard();
        let _dir = setup(&_guard, "es");
        for _ in 0..2 {
            let hwnd = open_find(96);
            close_find(hwnd);
        }
        let (g0, u0) = unsafe {
            (
                windows::Win32::System::Threading::GetGuiResources(windows::Win32::System::Threading::GetCurrentProcess(), windows::Win32::System::Threading::GR_GDIOBJECTS),
                windows::Win32::System::Threading::GetGuiResources(windows::Win32::System::Threading::GetCurrentProcess(), windows::Win32::System::Threading::GR_USEROBJECTS),
            )
        };
        for _ in 0..50 {
            let hwnd = open_find(96);
            close_find(hwnd);
        }
        let (g1, u1) = unsafe {
            (
                windows::Win32::System::Threading::GetGuiResources(windows::Win32::System::Threading::GetCurrentProcess(), windows::Win32::System::Threading::GR_GDIOBJECTS),
                windows::Win32::System::Threading::GetGuiResources(windows::Win32::System::Threading::GetCurrentProcess(), windows::Win32::System::Threading::GR_USEROBJECTS),
            )
        };
        assert!(g1 <= g0 + 2, "GDI: {g0} -> {g1}");
        assert!(u1 <= u0 + 2, "USER: {u0} -> {u1}");
    }

    #[test]
    fn geometria_sin_solapes_en_96_144_y_192_dpi() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for dpi in [96u32, 144, 192] {
            let outer = window_rect_for_dpi(dpi);
            let mut zero = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            let _ = unsafe { AdjustWindowRectExForDpi(&mut zero, WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, false, WINDOW_EX_STYLE(0), dpi) };
            assert_eq!(outer.right - outer.left - (zero.right - zero.left), scale(560, dpi), "ancho de cliente a {dpi} dpi");
            assert_eq!(outer.bottom - outer.top - (zero.bottom - zero.top), scale(520, dpi), "alto de cliente a {dpi} dpi");
            let a = areas(scale(560, dpi), scale(520, dpi), dpi);
            let inside = |r: &RECT| r.left >= 0 && r.top >= 0 && r.right <= scale(560, dpi) && r.bottom <= scale(520, dpi);
            assert!(inside(&a.frame) && inside(&a.edit) && inside(&a.status) && inside(&a.list), "fuera del cliente a {dpi} dpi");
            assert!(a.frame.left <= a.edit.left && a.edit.right <= a.frame.right && a.frame.top <= a.edit.top && a.edit.bottom <= a.frame.bottom, "la caja no cabe en el marco a {dpi}");
            assert!(a.status.top >= a.frame.bottom, "estado sobre el marco a {dpi}");
            assert!(a.list.top >= a.status.bottom, "lista sobre el estado a {dpi}");
            let no_overlap = |x: &RECT, y: &RECT| !(x.left < y.right && y.left < x.right && x.top < y.bottom && y.top < x.bottom);
            assert!(no_overlap(&a.edit, &a.status) && no_overlap(&a.edit, &a.list) && no_overlap(&a.status, &a.list), "solapes a {dpi} dpi");
        }
    }

    #[test]
    fn status_text_casos_puros() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_from_config_value("es");
        assert_eq!(status_text(true, 3, 0, 1, "x"), "Cargando el historial…");
        assert_eq!(status_text(false, 0, 0, 0, ""), "Sin conversaciones en los últimos 7 días");
        assert_eq!(status_text(false, 3, 0, 0, "factura"), "Ninguna conversación contiene «factura»");
        assert_eq!(status_text(false, 3, 0, 2, "factura"), "Ninguna conversación contiene «factura» · 2 sin texto de imagen guardado");
        assert_eq!(status_text(false, 3, 2, 0, ""), "2 de 3 conversaciones");
        assert_eq!(status_text(false, 3, 2, 1, ""), "2 de 3 conversaciones · 1 sin texto de imagen guardado");
        crate::i18n::set_from_config_value("en");
        assert_eq!(status_text(false, 3, 2, 0, ""), "2 of 3 conversations");
        crate::i18n::set_from_config_value("es");
    }

    fn row_surface(w: i32, h: i32) -> (HBITMAP, HDC, *mut std::ffi::c_void) {
        let info = crate::util::bitmap_info(w, h);
        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let bmp = unsafe { CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0).expect("DIB de draw_row") };
        let dc = unsafe { CreateCompatibleDC(HDC::default()) };
        unsafe { SelectObject(dc, bmp) };
        (bmp, dc, bits_ptr)
    }
    fn row_bits(ptr: *const std::ffi::c_void, w: i32, h: i32) -> Vec<u8> {
        unsafe { std::slice::from_raw_parts(ptr as *const u8, (w * h * 4) as usize).to_vec() }
    }

    #[test]
    fn draw_row_borra_el_fondo_antes_de_pintar() {
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        write_conv(&dir, "a", 1_700_000_001, Some("texto de la imagen con factura"), vec![msg("assistant", "La Factura del proveedor", false)]);
        let hwnd = open_find(96);
        wait_loaded();
        let (edit, _, list) = hwnds();
        set_query(edit, "factura");
        assert_eq!(list_count(), 1);
        let (w, h) = (400, scale(ROW_H, 96));
        let (bmp, dc, ptr) = row_surface(w, h);
        let mk = |state: ODS_FLAGS| DRAWITEMSTRUCT {
            CtlType: ODT_LISTBOX,
            hwndItem: list,
            hDC: dc,
            rcItem: RECT { left: 0, top: 0, right: w, bottom: h },
            itemID: 0,
            itemAction: ODA_DRAWENTIRE,
            itemState: state,
            ..Default::default()
        };
        unsafe {
            // Fondo sucio (acento): sin el borrado, asomaría en la fila.
            theme::fill_rect_color(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, theme::ACCENT);
            draw_row(&mk(ODS_SELECTED));
        }
        let selected = row_bits(ptr, w, h);
        unsafe {
            theme::fill_rect_color(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, theme::ACCENT);
            draw_row(&mk(ODS_FLAGS(0)));
        }
        let dirty = row_bits(ptr, w, h);
        unsafe {
            theme::fill_rect_color(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, theme::BG);
            draw_row(&mk(ODS_FLAGS(0)));
        }
        let clean = row_bits(ptr, w, h);
        assert_eq!(dirty, clean, "sin seleccionar, el fondo previo no debe asomar");
        assert_ne!(selected, clean, "la fila seleccionada debe diferir de la no seleccionada");
        // Un píxel del resaltado SELECTED (0x353130 -> BGRA 35 31 30).
        assert!(selected.as_chunks::<4>().0.iter().any(|px| px[..3] == [0x35, 0x31, 0x30]), "sin píxeles SELECTED en la fila seleccionada");
        unsafe { let _ = DeleteObject(bmp); let _ = DeleteDC(dc); }
        close_find(hwnd);
    }

    /// Captura el área cliente en píxeles BGRA top-down, repitiendo hasta
    /// dos capturas idénticas (misma técnica que `chat::tests`).
    fn capture_bits(hwnd: HWND) -> (Vec<u8>, i32, i32) {
        unsafe {
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let info = crate::util::bitmap_info(w, h);
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0).expect("sección DIB de búsqueda");
            let dc = CreateCompatibleDC(HDC::default());
            let old = SelectObject(dc, bmp);
            let mut bits = Vec::new();
            let mut previous: Option<Vec<u8>> = None;
            for _ in 0..5 {
                let _ = RedrawWindow(hwnd, None, HRGN::default(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW);
                drain_queue();
                let ok = windows::Win32::Storage::Xps::PrintWindow(hwnd, dc, windows::Win32::Storage::Xps::PW_CLIENTONLY);
                assert!(ok.as_bool(), "PrintWindow de búsqueda");
                bits = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize).to_vec();
                if previous.as_ref() == Some(&bits) {
                    break;
                }
                previous = Some(bits.clone());
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
            (bits, w, h)
        }
    }

    fn capture_png(hwnd: HWND, path: &std::path::Path) {
        let (mut bits, w, h) = capture_bits(hwnd);
        for px in bits.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut f = std::fs::File::create(path).expect("PNG de búsqueda");
        let mut enc = png::Encoder::new(&mut f, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().expect("cabecera PNG de búsqueda");
        wr.write_image_data(&bits).expect("datos PNG de búsqueda");
    }

    fn seed_screenshots(dir: &std::path::Path) {
        write_conv(dir, "largo", 100, Some("texto de la imagen"), vec![msg("assistant", "La factura del proveedor principal de servicios y suministros varios del trimestre", false)]);
        write_conv(dir, "ans", 99, None, vec![msg("assistant", "La factura llegó hoy", false)]);
        write_conv(dir, "q", 98, None, vec![msg("user", "¿Dónde está la factura?", false), msg("assistant", "Revisa la bandeja", false)]);
        write_conv(dir, "img", 97, Some("Factura escaneada del recibo"), vec![msg("assistant", "Sin pista aquí", false)]);
        write_conv(dir, "dos", 96, None, vec![msg("user", "pregunta por el importe", false), msg("assistant", "La factura adjunta", false)]);
        write_conv(dir, "dos2", 95, None, vec![msg("assistant", "Factura e importe revisados", false)]);
        write_conv(dir, "otra", 94, Some("otro texto"), vec![msg("assistant", "Tema distinto", false)]);
    }

    #[test]
    #[ignore = "capturas de interfaz: solo a mano con --ignored"]
    fn find_screenshots() {
        let _guard = test_guard();
        for lang in ["es", "en", "gl"] {
            let dir = setup(&_guard, lang);
            seed_screenshots(&dir);
            for dpi in [96u32, 144] {
                for (caso, consulta) in [
                    ("lista", ""),
                    ("una-palabra", "factura"),
                    ("dos-palabras", "factura importe"),
                    ("titulo-largo", "proveedor"),
                    ("sin-resultados", "palabranadie"),
                ] {
                    let hwnd = open_find(dpi);
                    wait_loaded();
                    if !consulta.is_empty() {
                        let (edit, _, _) = hwnds();
                        set_query(edit, consulta);
                    }
                    let path = std::path::Path::new("target/ui").join(lang).join(format!("buscar-{caso}-{dpi}dpi.png"));
                    capture_png(hwnd, &path);
                    close_find(hwnd);
                }
            }
        }
    }

    fn seed_readme_en(dir: &std::path::Path) {
        write_conv(dir, "largo", 1798626000, Some("Invoice INV-1042 from the main supplier"), vec![msg("assistant", "The invoice total is $1,240.00, due on Friday.", false)]);
        write_conv(dir, "ans", 1798617000, None, vec![msg("assistant", "The invoice arrived this morning.", false)]);
        write_conv(dir, "q", 1798556000, None, vec![msg("user", "Where is the invoice?", false), msg("assistant", "Check the Inbox folder.", false)]);
        write_conv(dir, "img", 1798535000, Some("Scanned invoice receipt"), vec![msg("assistant", "It is a receipt for office supplies.", false)]);
        write_conv(dir, "dos", 1798466000, None, vec![msg("user", "What is the invoice amount?", false), msg("assistant", "The invoice is attached.", false)]);
        write_conv(dir, "dos2", 1798455000, None, vec![msg("assistant", "Invoice and amount reviewed.", false)]);
        write_conv(dir, "otra", 1798376000, Some("Other text"), vec![msg("assistant", "A different topic.", false)]);
    }

    #[test]
    #[ignore = "genera docs/img/search-history.png en inglés a 144 ppp"]
    fn search_history_readme_screenshot() {
        let _guard = test_guard();
        let dir = setup(&_guard, "en");
        seed_readme_en(&dir);
        let hwnd = open_find(144);
        wait_loaded();
        let (edit, _, _) = hwnds();
        set_query(edit, "invoice");
        assert!(list_count() >= 3, "se esperaban al menos 3 resultados, hay {}", list_count());
        assert!(status().contains("of 7 conversations"), "estado: {}", status());
        capture_png(hwnd, std::path::Path::new("docs/img/search-history.png"));
        close_find(hwnd);
    }

    #[test]
    #[ignore = "medición: solo a mano con --ignored --nocapture en release"]
    fn tiempo_de_pulsacion() {
        use std::time::Instant;
        let _guard = test_guard();
        let dir = setup(&_guard, "es");
        let vocab = [
            "factura", "importe", "captura", "imagen", "texto", "respuesta", "pregunta", "precio", "fecha", "usuario",
            "modelo", "pantalla", "boton", "ventana", "archivo", "proyecto", "documento", "servicio", "cliente", "resumen",
        ];
        for i in 0..500usize {
            let mut messages = Vec::new();
            for m in 0..6 {
                let mut text = String::new();
                for k in 0..200 {
                    text.push_str(vocab[(i + m * 3 + k) % vocab.len()]);
                    text.push(' ');
                }
                if m == 0 {
                    text.push_str("factura ");
                }
                messages.push(msg(if m % 2 == 0 { "assistant" } else { "user" }, &text, false));
            }
            write_conv(&dir, &format!("c{i}"), 1_700_000_000 + i as u64, Some("texto de la imagen"), messages);
        }
        let start = Instant::now();
        let hwnd = open_find(96);
        wait_loaded();
        println!("cargar 500 conversaciones: {:?}, filas={}", start.elapsed(), list_count());
        assert_eq!(list_count(), 500);
        let (edit, _, list) = hwnds();
        // Se limpia fuera de la medida para que cada repetición cambie
        // el texto y dispare el filtrado; se mide `set_text` más
        // `UpdateWindow` de la lista.
        let medir = |consulta: &str| {
            let mut times = Vec::new();
            for _ in 0..20 {
                set_text(edit, "");
                drain_queue();
                let t = Instant::now();
                set_text(edit, consulta);
                let _ = unsafe { UpdateWindow(list) };
                times.push(t.elapsed());
                drain_queue();
            }
            times.sort();
            (times[times.len() / 2], *times.last().unwrap(), list_count())
        };
        let (mediana, maximo, filas) = medir("factura");
        println!("«factura»: mediana {:?}, máximo {:?}, filas={}", mediana, maximo, filas);
        assert_eq!(filas, 500);
        // La ventana está fuera de pantalla y Windows no la pinta: se
        // mide aparte dibujar 8 filas con `draw_row` en un DC de
        // memoria, tras buscar «factura», 20 veces.
        set_query(edit, "factura");
        assert_eq!(list_count(), 500);
        let (w, h) = (400, scale(ROW_H, 96));
        let (bmp, dc, _ptr) = row_surface(w, h * 8);
        let mut times = Vec::new();
        for _ in 0..20 {
            let t = Instant::now();
            for item in 0..8u32 {
                let dis = DRAWITEMSTRUCT {
                    CtlType: ODT_LISTBOX,
                    hwndItem: list,
                    hDC: dc,
                    rcItem: RECT { left: 0, top: item as i32 * h, right: w, bottom: (item as i32 + 1) * h },
                    itemID: item,
                    itemAction: ODA_DRAWENTIRE,
                    itemState: ODS_FLAGS(0),
                    ..Default::default()
                };
                draw_row(&dis);
            }
            times.push(t.elapsed());
        }
        unsafe { let _ = DeleteObject(bmp); let _ = DeleteDC(dc); }
        times.sort();
        println!("dibujar 8 filas tras «factura»: mediana {:?}, máximo {:?} (20 iteraciones)", times[times.len() / 2], times.last().unwrap());
        let (mediana, maximo, filas) = medir("palabranadie");
        println!("«palabranadie»: mediana {:?}, máximo {:?}, filas={}", mediana, maximo, filas);
        assert_eq!(filas, 0);
        close_find(hwnd);
    }
}
