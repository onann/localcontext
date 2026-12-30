use super::*;
use super::{layout::*, proc::*};

/// Punto de pantalla de `WM_CONTEXTMENU`: `None` si `lParam` es -1
/// (teclado), para usar la posición de la selección en su lugar.
pub(super) fn context_menu_point(lp: isize) -> Option<POINT> {
    if lp == -1 {
        return None;
    }
    Some(POINT {
        x: (lp as u32 & 0xffff) as i16 as i32,
        y: ((lp >> 16) as u32 & 0xffff) as i16 as i32,
    })
}

pub(super) fn open_url(dest: &str) {
    if !links::is_safe_http_url(dest) {
        return;
    }
    let w = wide(dest);
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), PCWSTR(w.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

/// Destino del campo `HYPERLINK` de la selección, con `EM_STREAMOUT`:
/// el texto visible no basta, porque el destino va en el grupo oculto.
/// El destino ya va codificado en porcentaje en el campo: se devuelve
/// tal cual, sin descodificarlo (descodificarlo rompería `?q=Visual%20Studio`
/// o convertiría `C#` en un fragmento). La selección previa se restaura
/// y `EN_SELCHANGE` se suprime mientras se cambia la selección.
pub(super) fn field_destination(view: HWND, range: CHARRANGE) -> Option<String> {
    let mut prev_sel = CHARRANGE::default();
    let _ = send(view, EM_EXGETSEL, 0, &mut prev_sel as *mut _ as isize);
    let mask = send(view, EM_GETEVENTMASK, 0, 0);
    send(view, EM_SETEVENTMASK, 0, 0);
    STREAM_OUT.with(|v| v.borrow_mut().clear());
    let mut es = EDITSTREAM { dwCookie: 0, dwError: 0, pfnCallback: Some(stream_out_callback) };
    let _ = send(view, EM_EXSETSEL, 0, &range as *const _ as isize);
    let _ = send(view, EM_STREAMOUT, SF_RTF as usize | SFF_SELECTION as usize, &mut es as *mut _ as isize);
    let _ = send(view, EM_EXSETSEL, 0, &prev_sel as *const _ as isize);
    send(view, EM_SETEVENTMASK, 0, mask);
    let rtf = STREAM_OUT.with(|v| String::from_utf8_lossy(&v.borrow()).into_owned());
    let start = rtf.find("HYPERLINK \"")? + "HYPERLINK \"".len();
    let end = rtf[start..].find('"')? + start;
    let dest = rtf[start..end].to_string();
    (!dest.is_empty()).then_some(dest)
}

/// Texto visible del rango, sin el destino oculto de un campo.
pub(super) fn text_range(view: HWND, range: CHARRANGE) -> String {
    if range.cpMax <= range.cpMin || range.cpMax - range.cpMin > 65536 {
        return String::new();
    }
    let mut buf = vec![0u16; (range.cpMax - range.cpMin + 1) as usize];
    let tr = TEXTRANGEW { chrg: range, lpstrText: windows::core::PWSTR(buf.as_mut_ptr()) };
    send(view, EM_GETTEXTRANGE, 0, &tr as *const _ as isize);
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Normaliza los saltos de `EM_GETTEXTEX` a `\r\n` y quita el U+200B
/// que se añade a los campos cuyo resultado es la propia URL: `\r`,
/// `\n` y el salto suave `\v` (U+000B, de `\line`) son todos `\r\n`.
pub(super) fn normalize_line_breaks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("\r\n");
            }
            '\n' | '\u{0b}' => out.push_str("\r\n"),
            '\u{200b}' => {}
            c => out.push(c),
        }
    }
    out
}

/// Solo el texto visible de la selección: `EM_GETTEXTEX` con
/// `GT_SELECTION | GT_NOHIDDENTEXT` no devuelve la parte oculta de los
/// campos (`HYPERLINK "…"`) ni el U+200B de los enlaces. `GT_USECRLF`
/// devuelve `\r\n` (el búfer va sobredimensionado: cada `\r` crece un
/// carácter) y `normalize_line_breaks` remata los saltos suaves.
pub(super) fn selection_text(view: HWND) -> Option<(CHARRANGE, String)> {
    let mut range = CHARRANGE::default();
    send(view, EM_EXGETSEL, 0, &mut range as *mut _ as isize);
    if range.cpMax <= range.cpMin {
        return None;
    }
    let n = ((range.cpMax - range.cpMin) + 1).max(2) as usize;
    let mut buf = vec![0u16; 2 * n + 3];
    let gte = GETTEXTEX {
        // `cb` es el tamaño del búfer en bytes y 1200 (UTF-16) devuelve
        // los caracteres en UTF-16LE, no en el codepage ANSI por defecto.
        cb: (buf.len() * 2) as u32,
        flags: GETTEXTEX_FLAGS(GT_SELECTION.0 | GT_NOHIDDENTEXT.0 | GT_USECRLF.0),
        codepage: 1200,
        lpDefaultChar: windows::core::PCSTR::null(),
        lpUsedDefChar: std::ptr::null_mut(),
    };
    send(view, EM_GETTEXTEX, &gte as *const _ as usize, buf.as_mut_ptr() as isize);
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    let text = normalize_line_breaks(&String::from_utf16_lossy(&buf[..end]));
    (!text.trim().is_empty()).then_some((range, text))
}

pub(super) fn hide_selection_button(hwnd: HWND) {
    let Some(btn) = with(hwnd, |c| c.sel_btn) else { return };
    unsafe {
        let _ = ShowWindow(btn, SW_HIDE);
    }
    with(hwnd, |c| {
        c.sel_text.clear();
        c.sel_range = CHARRANGE::default();
    });
}

/// Rectángulo del botón flotante junto al ancla de la selección: centrado
/// sobre ella, encima si cabe y si no debajo del fondo real de la línea,
/// sin salirse de la vista. `anchor` y `line_bottom` van en coordenadas
/// de cliente del RichEdit y `view` en las de la ventana padre: se suman
/// `view.left`/`view.top` al convertir. `None` si el ancla está fuera de
/// la zona visible del cliente.
pub(super) fn selection_button_rect(anchor: POINT, line_bottom: i32, view: RECT, bw: i32, bh: i32, gap: i32) -> Option<RECT> {
    if anchor.x < 0 || anchor.x >= view.right - view.left || anchor.y < 0 || anchor.y >= view.bottom - view.top {
        return None;
    }
    let parent = POINT { x: anchor.x + view.left, y: anchor.y + view.top };
    let parent_line_bottom = line_bottom + view.top;
    let left = (parent.x - bw / 2).clamp(view.left, (view.right - bw).max(view.left));
    let above = parent.y - gap - bh;
    let top = if above >= view.top {
        above
    } else {
        let top = (parent_line_bottom + gap).min((view.bottom - bh).max(view.top));
        if top < parent_line_bottom + gap {
            return None;
        }
        top
    };
    Some(RECT { left, top, right: left + bw, bottom: top + bh })
}

pub(super) unsafe fn place_selection_button(hwnd: HWND, view: HWND, btn: HWND, range: CHARRANGE) -> bool {
    let dpi = dpi_of(hwnd);
    let (bw, bh) = (scale(200, dpi), scale(28, dpi));
    let mut pt = POINT::default();
    let cp = if range.cpMax > range.cpMin { range.cpMax - 1 } else { range.cpMin };
    let _ = send(view, EM_POSFROMCHAR, cp as usize, &mut pt as *mut _ as isize);
    // Fondo real de la línea: `y` de la siguiente línea, o una altura
    // de línea si el ancla ya está en la última.
    let mut line_bottom = pt.y + scale(28, dpi);
    let line = send(view, EM_LINEFROMCHAR, cp as usize, 0);
    let count = send(view, EM_GETLINECOUNT, 0, 0);
    if line >= 0 && line + 1 < count {
        let next_start = send(view, EM_LINEINDEX, (line + 1) as usize, 0);
        let mut next_pt = POINT::default();
        if send(view, EM_POSFROMCHAR, next_start as usize, &mut next_pt as *mut _ as isize) != 0 {
            line_bottom = next_pt.y;
        }
    }
    let v = areas(hwnd).view;
    let Some(r) = selection_button_rect(pt, line_bottom, v, bw, bh, scale(6, dpi)) else {
        return false;
    };
    let _ = SetWindowPos(btn, None, r.left, r.top, bw, bh, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    true
}

/// Texto que va al portapapeles: visible, con saltos `\r\n` y sin el
/// U+200B que se añade a los campos cuyo resultado es la propia URL.
pub(super) fn clipboard_text(text: &str) -> String {
    normalize_line_breaks(text)
}

/// Pone el texto visible (sin U+200B) en el portapapeles como
/// `CF_UNICODETEXT` (13: la feature `Win32_System_Ole` no está cargada).
pub(super) fn copy_visible_selection(view: HWND) {
    let Some((_, text)) = selection_text(view) else { return };
    let clean = clipboard_text(&text);
    let wide_text = crate::util::wide(&clean);
    unsafe {
        use windows::Win32::System::DataExchange::*;
        use windows::Win32::System::Memory::*;
        if OpenClipboard(HWND::default()).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(handle) = GlobalAlloc(GMEM_MOVEABLE, (wide_text.len() * 2).max(2)) {
            let ptr = GlobalLock(handle).cast::<u16>();
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide_text.as_ptr(), ptr, wide_text.len());
                let _ = GlobalUnlock(handle);
                let _ = SetClipboardData(13, HANDLE(handle.0));
            }
        }
        let _ = CloseClipboard();
    }
}

/// Contenido de la caja tras citar una selección: el EDIT clásico
/// necesita `\r\n`, no `\n` solo.
pub(super) fn quote_text(text: &str, draft: &str) -> String {
    let quoted = normalize_line_breaks(text)
        .lines()
        .map(|l| format!("> {l}"))
        .collect::<Vec<_>>()
        .join("\r\n");
    if draft.trim().is_empty() {
        quoted
    } else {
        format!("{draft}\r\n\r\n{quoted}")
    }
}

/// Muestra u oculta el botón según la selección actual, sin enviar
/// mensajes dentro de los préstamos de `with`.
pub(super) fn update_selection_button(hwnd: HWND) {
    let Some((hwnd, view)) = with(hwnd, |c| (c.hwnd, c.view)) else { return };
    let Some((range, text)) = selection_text(view) else {
        hide_selection_button(hwnd);
        return;
    };
    let Some(btn) = with(hwnd, |c| {
        c.sel_range = range;
        c.sel_text = text;
        c.sel_btn
    }) else {
        return;
    };
    if !unsafe { place_selection_button(hwnd, view, btn, range) } {
        // Ancla fuera de la zona visible: no se muestra el botón.
        hide_selection_button(hwnd);
    }
}

pub(super) fn on_selection_button_click(hwnd: HWND) {
    let Some((view, range, text, template)) =
        with(hwnd, |c| (c.view, c.sel_range, c.sel_text.clone(), c.search_template.clone()))
    else {
        return;
    };
    if text.trim().is_empty() {
        return;
    }
    open_url(&links::selection_destination(&template, &text));
    unsafe {
        let _ = SetFocus(view);
        let _ = send(view, EM_EXSETSEL, 0, &range as *const _ as isize);
    }
}

pub(super) fn ask_about(hwnd: HWND, text: &str) {
    let Some(input) = with(hwnd, |c| c.input) else { return };
    let new = quote_text(text, &window_text(input));
    set_text(input, &new);
    unsafe {
        let end = new.encode_utf16().count();
        let _ = send(input, EM_SETSEL, end, end as isize);
        let _ = SetFocus(input);
    }
}

pub(super) fn append_menu(menu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: &str) {
    unsafe {
        let t = wide(text);
        let _ = AppendMenuW(menu, flags, id, PCWSTR(t.as_ptr()));
    }
}

pub(super) fn show_view_menu(hwnd: HWND, view: HWND, screen_pt: POINT) {
    let (sel, template) = (
        selection_text(view),
        with(hwnd, |c| c.search_template.clone()).unwrap_or_default(),
    );
    let (range, text) = sel.unwrap_or((CHARRANGE::default(), String::new()));
    let has = !text.trim().is_empty();
    let _ = range;
    let menu = unsafe { CreatePopupMenu() }.unwrap_or_default();
    if menu.0.is_null() {
        return;
    }
    let f = |enabled: bool| MENU_ITEM_FLAGS(if enabled { MF_STRING.0 } else { MF_GRAYED.0 | MF_STRING.0 });
    append_menu(
        menu,
        f(has),
        ID_MENU_SEARCH,
        if links::is_single_url(&text) { crate::i18n::t_current(crate::i18n::Key::OpenLink) } else { crate::i18n::t_current(crate::i18n::Key::SearchInBrowser) },
    );
    append_menu(menu, f(has), ID_MENU_COPY, crate::i18n::t_current(crate::i18n::Key::Copy));
    append_menu(menu, f(has), ID_MENU_ASK, crate::i18n::t_current(crate::i18n::Key::AskAboutThis));
    let id = unsafe { TrackPopupMenu(menu, TPM_RETURNCMD, screen_pt.x, screen_pt.y, 0, view, None).0 };
    unsafe {
        let _ = DestroyMenu(menu);
    }
    match id {
        i32 if i32 == ID_MENU_SEARCH as i32 && has => open_url(&links::selection_destination(&template, &text)),
        i32 if i32 == ID_MENU_COPY as i32 && has => {
            let _ = send(view, WM_COPY, 0, 0);
        }
        i32 if i32 == ID_MENU_ASK as i32 && has => ask_about(hwnd, &text),
        _ => {}
    }
}

pub(super) unsafe fn open_link(view: HWND, l: &ENLINK) {
    if l.msg != WM_LBUTTONUP {
        return;
    }
    // Arrastrando para seleccionar y soltando sobre un enlace: hay
    // selección no vacía, no se abre nada.
    let mut sel = CHARRANGE::default();
    let _ = send(view, EM_EXGETSEL, 0, &mut sel as *mut _ as isize);
    if sel.cpMax > sel.cpMin {
        return;
    }
    let range = l.chrg;
    if range.cpMax <= range.cpMin || range.cpMax - range.cpMin > 2048 {
        return;
    }
    // El destino va en el grupo oculto del campo: se lee con EM_STREAMOUT.
    if let Some(dest) = field_destination(view, range) {
        if links::is_safe_http_url(&dest) {
            open_url(&dest);
        }
        return;
    }
    // Sin campo: solo se abre si el texto visible es una URL segura.
    let text = text_range(view, range);
    if links::is_safe_http_url(text.trim()) {
        open_url(text.trim());
    }
}
