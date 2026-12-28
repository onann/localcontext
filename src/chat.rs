//! Ventana de conversación.
use crate::{
    config::Config,
    history::{image_path, Conversation, Message},
    image::{Image, Shot},
    llm::{self, Event},
    markdown as md,
    util::*,
};
use std::{
    cell::RefCell,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::LibraryLoader::LoadLibraryW,
        UI::{
            Controls::{RichEdit::*, *},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::*,
            Shell::{DefSubclassProc, SetWindowSubclass, ShellExecuteW},
            WindowsAndMessaging::*,
        },
    },
};

pub const CLASS: PCWSTR = w!("LocalCompanionChat");
const ID_SEND: usize = 10;
const ID_NEW: usize = 11;
const ID_INPUT: usize = 12;
const TIMER_FLUSH: usize = 1;
const TIMER_HIDE: usize = 2;
const TIMER_TRIM: usize = 3;

struct Chat {
    hwnd: HWND,
    owner: HWND,
    view: HWND,
    input: HWND,
    send: HWND,
    again: HWND,
    font: HFONT,
    small: HFONT,
    conv: Conversation,
    shot: Option<Arc<Shot>>,
    thumb: Option<Image>,
    status: String,
    /// Identifica la petición en curso; los eventos de otras se descartan.
    gen: usize,
    cancel: Option<Arc<AtomicBool>>,
    /// Respuesta parcial y posición donde empieza en la vista.
    partial: String,
    start: i32,
    dirty: bool,
}

thread_local! {
    static CHAT: RefCell<Option<Chat>> = const { RefCell::new(None) };
    /// Rectángulo de la ventana al destruirla, para reaplicarlo al crearla.
    static SAVED_RECT: RefCell<Option<RECT>> = const { RefCell::new(None) };
}

/// Secuencia global: ningún `gen` se repite, ni siquiera tras destruir y
/// recrear la ventana.
static GEN_SEQ: AtomicUsize = AtomicUsize::new(0);
fn next_gen() -> usize {
    GEN_SEQ.fetch_add(1, Ordering::Relaxed).saturating_add(1)
}

/// Acceso breve al estado. Dentro no se debe llamar a nada que envíe mensajes a esta ventana.
fn with<R>(f: impl FnOnce(&mut Chat) -> R) -> Option<R> {
    CHAT.with(|c| c.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn is_visible() -> bool {
    with(|c| c.hwnd).is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() })
}

pub fn show(visible: bool) {
    if visible {
        show_chat()
    } else {
        hide_chat()
    }
}

fn show_chat() {
    if let Some(h) = with(|c| c.hwnd) {
        unsafe {
            let _ = KillTimer(h, TIMER_HIDE);
            let _ = KillTimer(h, TIMER_TRIM);
            let _ = ShowWindow(h, SW_SHOW);
        }
        make_thumb();
    }
    // Sin ventana (destruida tras 60 s oculta) no hay nada que mostrar:
    // la próxima captura o historial abrirá una nueva con `open`.
}

fn hide_chat() {
    let Some((hwnd, input, shot, busy)) = with(|c| (c.hwnd, c.input, c.shot.clone(), c.cancel.is_some())) else { return };
    let draft = window_text(input);
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        // El trim no va aquí: justo después suele abrirse el selector.
        // Se programa una sola vez a ~2 s y solo actúa si el chat sigue
        // oculto, sin respuesta en curso y sin selector abierto.
        let _ = SetTimer(hwnd, TIMER_TRIM, 2000, None);
    }
    if busy {
        return;
    }
    if let Some(s) = shot {
        s.release_img();
    }
    with(|c| c.thumb = None);
    if !draft.is_empty() {
        return;
    }
    unsafe {
        let _ = SetTimer(hwnd, TIMER_HIDE, 60_000, None);
    }
}

/// Si la ventana está oculta y no hay respuesta ni texto sin enviar,
/// programa su destrucción.
fn schedule_destroy_if_idle() {
    let Some((hwnd, busy, input)) = with(|c| (c.hwnd, c.cancel.is_some(), c.input)) else { return };
    if unsafe { IsWindowVisible(hwnd).as_bool() } || busy || !window_text(input).is_empty() {
        return;
    }
    unsafe {
        let _ = SetTimer(hwnd, TIMER_HIDE, 60_000, None);
    }
}

fn hide_still_idle() -> bool {
    let Some((hwnd, busy, input)) = with(|c| (c.hwnd, c.cancel.is_some(), c.input)) else { return false };
    !unsafe { IsWindowVisible(hwnd).as_bool() } && !busy && window_text(input).is_empty()
}

fn destroy_chat() {
    let Some(chat) = CHAT.with(|c| c.try_borrow_mut().ok()?.take()) else { return };
    let (hwnd, fonts) = (chat.hwnd, [chat.font, chat.small]);
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() && rect.right > rect.left && rect.bottom > rect.top {
            SAVED_RECT.with(|s| *s.borrow_mut() = Some(rect));
        }
        let _ = KillTimer(hwnd, TIMER_HIDE);
        let _ = KillTimer(hwnd, TIMER_TRIM);
        let _ = KillTimer(hwnd, TIMER_FLUSH);
        // Vaciar los WM_APP_EVENT en cola, liberando sus Box.
        let mut m = MSG::default();
        while PeekMessageW(&mut m, hwnd, WM_APP_EVENT, WM_APP_EVENT, PM_REMOVE).as_bool() {
            drop(Box::from_raw(m.lParam.0 as *mut Event));
        }
        let _ = DestroyWindow(hwnd);
        for f in fonts {
            if !f.0.is_null() {
                let _ = DeleteObject(f);
            }
        }
    }
    trim_working_set();
}

/// Conversación nueva a partir de una captura, colocada junto a la selección.
pub fn start(owner: HWND, img: Image, rect: RECT) {
    let cfg = Config::load();
    open(owner, Conversation::new(), Arc::new(Shot::new(img)), Some(rect));
    if !cfg.auto_prompt.trim().is_empty() {
        ask(cfg.auto_prompt, true);
    }
}

pub fn resume(owner: HWND, conv: Conversation) {
    let img = std::fs::read(image_path(&conv.id)).ok().and_then(|b| Image::from_png(&b).ok());
    // Sin imagen (borrada a mano) la conversación se puede leer, pero no continuar.
    match img {
        Some(i) => open(owner, conv, Arc::new(Shot::new(i)), None),
        None => {
            let blank = Image { w: 1, h: 1, px: vec![0, 0, 0, 255] };
            open(owner, conv, Arc::new(Shot::new(blank)), None);
            with(|c| {
                c.shot = None;
                c.thumb = None;
            });
        }
    }
}

fn open(owner: HWND, conv: Conversation, shot: Arc<Shot>, near: Option<RECT>) {
    stop();
    if with(|_| ()).is_none() && create(owner, &conv).is_none() {
        return;
    }
    if let Some(h) = with(|c| c.hwnd) {
        unsafe {
            let _ = KillTimer(h, TIMER_HIDE);
            let _ = KillTimer(h, TIMER_TRIM);
        }
    }
    let mut body = String::new();
    for m in conv.messages.iter().filter(|m| !m.auto) {
        body += &message_rtf(m);
    }
    let Some((hwnd, view, input)) = with(|c| {
        c.conv = conv;
        c.shot = Some(shot);
        c.status = idle_status();
        (c.hwnd, c.view, c.input)
    }) else {
        return;
    };
    make_thumb();
    set_text(input, "");
    set_text(view, "");
    replace_from(view, 0, &body, true);
    unsafe {
        if let Some(r) = near {
            place(hwnd, r);
        }
        layout();
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(input);
        let _ = InvalidateRect(hwnd, None, true);
    }
}

fn idle_status() -> String {
    let m = Config::load().model;
    if m.is_empty() { "Sin modelo: elígelo en Ajustes".into() } else { m }
}

fn message_rtf(m: &Message) -> String {
    if m.role == "user" {
        md::label("Tú") + &md::plain(&m.text, md::TEXT)
    } else {
        md::label("Companion") + &md::render(&m.text)
    }
}

fn create(owner: HWND, conv: &Conversation) -> Option<()> {
    unsafe {
        LoadLibraryW(w!("msftedit.dll")).ok()?;
        let dpi = system_dpi();
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW, CLASS, w!("LocalCompanion"), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT, CW_USEDEFAULT, scale(480, dpi), scale(680, dpi), None, None, instance(), None,
        ).ok()?;
        let on = BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &on as *const _ as _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &BG as *const _ as _, 4);
        send(hwnd, WM_SETICON, ICON_SMALL as usize, icon(scale(16, dpi)).0 as isize);
        send(hwnd, WM_SETICON, ICON_BIG as usize, icon(scale(32, dpi)).0 as isize);

        let child = |class: PCWSTR, text: PCWSTR, style: u32, id: usize| {
            CreateWindowExW(WINDOW_EX_STYLE(0), class, text, WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), 0, 0, 10, 10, hwnd, HMENU(id as *mut _), instance(), None)
        };
        let view = child(w!("RICHEDIT50W"), w!(""), WS_VSCROLL.0 | (ES_MULTILINE | ES_READONLY) as u32, 0).ok()?;
        let input = child(w!("EDIT"), w!(""), WS_TABSTOP.0 | (ES_MULTILINE | ES_AUTOVSCROLL) as u32, ID_INPUT).ok()?;
        let send_b = child(w!("BUTTON"), w!("Enviar"), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_SEND).ok()?;
        let again = child(w!("BUTTON"), w!("Nueva captura"), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_NEW).ok()?;
        let _ = SetWindowTheme(view, w!("DarkMode_Explorer"), None);
        let _ = SetWindowSubclass(input, Some(input_proc), 1, 0);
        let _ = SetWindowSubclass(view, Some(view_proc), 1, 0);
        send(view, EM_SETBKGNDCOLOR, 0, BG.0 as isize);
        send(view, EM_EXLIMITTEXT, 0, 16 << 20);
        send(view, EM_AUTOURLDETECT, 1, 0);
        send(view, EM_SETEVENTMASK, 0, ENM_LINK as isize);

        CHAT.set(Some(Chat {
            hwnd, owner, view, input, send: send_b, again,
            font: HFONT::default(), small: HFONT::default(),
            conv: conv.clone(), shot: None, thumb: None, status: String::new(),
            gen: next_gen(), cancel: None, partial: String::new(), start: 0, dirty: false,
        }));
        fonts();
        if let Some(r) = SAVED_RECT.with(|s| s.borrow_mut().take()) {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool()
                && r.left >= mi.rcWork.left && r.top >= mi.rcWork.top
                && r.right <= mi.rcWork.right && r.bottom <= mi.rcWork.bottom
            {
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        Some(())
    }
}

fn fonts() {
    let Some((hwnd, input, old)) = with(|c| (c.hwnd, c.input, [c.font, c.small])) else { return };
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let (font, small) = (make_font(14, dpi, false), make_font(12, dpi, false));
    with(|c| (c.font, c.small) = (font, small));
    send(input, WM_SETFONT, font.0 as usize, 1);
    for f in old {
        unsafe {
            let _ = DeleteObject(f);
        }
    }
}

/// Coordenada X junto a la selección, acotada al área útil del monitor.
fn side_x(r: RECT, a: RECT, w: i32, gap: i32) -> i32 {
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
fn place(hwnd: HWND, r: RECT) {
    unsafe {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi);
        let a = mi.rcWork;
        // Primero al monitor de destino, para que adopte su DPI y con él su tamaño.
        let _ = SetWindowPos(hwnd, None, a.left, a.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        let mut wr = RECT::default();
        let _ = GetWindowRect(hwnd, &mut wr);
        let (w, h) = ((wr.right - wr.left).min(a.right - a.left), (wr.bottom - wr.top).min(a.bottom - a.top));
        let gap = scale(12, GetDpiForWindow(hwnd));
        let x = side_x(r, a, w, gap);
        let y = r.top.min(a.bottom - h - gap).max(a.top);
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

struct Areas {
    thumb: RECT,
    view: RECT,
    status: RECT,
    again: RECT,
    panel: RECT,
    input: RECT,
    send: RECT,
}

fn areas(hwnd: HWND) -> Areas {
    let mut c = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut c);
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let s = |v| scale(v, dpi);
    let (l, r) = (s(14), c.right - s(14));
    let panel = RECT { left: l, top: c.bottom - s(14) - s(68), right: r, bottom: c.bottom - s(14) };
    let row = RECT { left: l, top: panel.top - s(36), right: r, bottom: panel.top - s(8) };
    Areas {
        thumb: RECT { left: l, top: s(10), right: r, bottom: s(130) },
        view: RECT { left: l, top: s(140), right: r, bottom: (row.top - s(6)).max(s(141)) },
        status: RECT { right: r - s(120), ..row },
        again: RECT { left: r - s(112), ..row },
        input: RECT { left: panel.left + s(12), top: panel.top + s(10), right: panel.right - s(96), bottom: panel.bottom - s(8) },
        send: RECT { left: panel.right - s(84), top: panel.bottom - s(42), right: panel.right - s(10), bottom: panel.bottom - s(10) },
        panel,
    }
}

fn layout() {
    let Some((hwnd, kids)) = with(|c| (c.hwnd, [c.view, c.input, c.send, c.again])) else { return };
    let a = areas(hwnd);
    for (h, r) in kids.into_iter().zip([a.view, a.input, a.send, a.again]) {
        unsafe {
            let _ = SetWindowPos(h, None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

/// La miniatura se reescala una vez, no en cada repintado.
fn make_thumb() {
    with(|c| {
        let r = areas(c.hwnd).thumb;
        c.thumb = c.shot.as_ref().map(|s| s.fitted((r.right - r.left).max(1) as u32, (r.bottom - r.top) as u32));
    });
}

// ---------- Vista ----------

fn text_end(view: HWND) -> i32 {
    let mut cr = CHARRANGE::default();
    let all = CHARRANGE { cpMin: -1, cpMax: -1 };
    send(view, EM_EXSETSEL, 0, &all as *const _ as isize);
    send(view, EM_EXGETSEL, 0, &mut cr as *mut _ as isize);
    cr.cpMax
}

/// Sustituye lo que hay desde `start` por `body` (RTF), sin mover al usuario si ha subido a leer.
fn replace_from(view: HWND, start: i32, body: &str, force_end: bool) {
    unsafe {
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
        send(view, EM_SETTEXTEX, &st as *const _ as usize, rtf.as_ptr() as isize);

        if sel.cpMax > start || sel.cpMin == sel.cpMax {
            text_end(view);
        } else {
            send(view, EM_EXSETSEL, 0, &sel as *const _ as isize);
        }
        if bottom {
            send(view, WM_VSCROLL, SB_BOTTOM.0 as usize, 0);
        } else {
            send(view, EM_SETSCROLLPOS, 0, &pos as *const _ as isize);
        }
        send(view, WM_SETREDRAW, 1, 0);
        let _ = InvalidateRect(view, None, true);
    }
}

fn append(view: HWND, body: &str, force_end: bool) {
    let end = text_end(view);
    replace_from(view, end, body, force_end);
}

// ---------- Conversación ----------

fn ask(text: String, auto: bool) {
    let Some((hwnd, view)) = with(|c| (c.hwnd, c.view)) else { return };
    let msg = Message { role: "user".into(), text, auto };
    if !auto {
        append(view, &message_rtf(&msg), true);
    }
    let start = text_end(view);
    let Some((conv, shot, gen, cancel)) = with(|c| {
        let shot = c.shot.clone()?;
        c.conv.messages.push(msg);
        c.gen = next_gen();
        let cancel = Arc::new(AtomicBool::new(false));
        c.cancel = Some(cancel.clone());
        c.partial.clear();
        c.start = start;
        Some((c.conv.clone(), shot, c.gen, cancel))
    })
    .flatten() else {
        return append(view, &md::plain("La captura de esta conversación ya no existe; haz una nueva.", md::ERROR), true);
    };
    set_status("Preparando…");
    refresh_send();
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let emit = |e: Event| unsafe {
            let p = Box::into_raw(Box::new(e));
            if PostMessageW(HWND(target as *mut _), WM_APP_EVENT, WPARAM(gen), LPARAM(p as isize)).is_err() {
                drop(Box::from_raw(p));
            }
        };
        llm::answer(&Config::load(), conv, &shot, &cancel, &emit);
    });
}

fn on_event(gen: usize, e: Event) {
    let Some((hwnd, view, current)) = with(|c| (c.hwnd, c.view, c.gen == gen && c.cancel.is_some())) else { return };
    if !current {
        return;
    }
    match e {
        Event::Status(s) => set_status(&s),
        Event::Ocr(t) => {
            with(|c| c.conv.ocr = Some(t));
        }
        Event::Delta(t) => {
            let first = with(|c| {
                c.partial += &t;
                !std::mem::replace(&mut c.dirty, true)
            });
            // Agrupa tokens: como mucho un repintado cada 40 ms.
            if first == Some(true) {
                unsafe {
                    SetTimer(hwnd, TIMER_FLUSH, 40, None);
                }
            }
        }
        Event::Done => finish(),
        Event::Error(err) => {
            let partial = with(|c| !c.partial.trim().is_empty()) == Some(true);
            let retry = if partial { None } else { with(|c| c.conv.messages.last().map(|m| m.text.clone())).flatten() };
            finish();
            append(view, &md::plain(&err, md::ERROR), true);
            // La pregunta vuelve a la caja para reintentar con Intro.
            if let (Some(t), Some(input)) = (retry, with(|c| c.input)) {
                if window_text(input).is_empty() {
                    set_text(input, &t);
                    send(input, EM_SETSEL, t.encode_utf16().count(), t.encode_utf16().count() as isize);
                }
            }
        }
    }
}

fn flush() {
    if let Some((hwnd, view, start, text)) = with(|c| {
        c.dirty = false;
        (c.hwnd, c.view, c.start, c.partial.clone())
    }) {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_FLUSH);
        }
        if !text.is_empty() {
            replace_from(view, start, &message_rtf(&Message { role: "assistant".into(), text, auto: false }), false);
        }
    }
}

/// Cierra la respuesta en curso guardando lo recibido.
fn finish() {
    flush();
    with(|c| {
        c.cancel = None;
        let text = std::mem::take(&mut c.partial);
        if text.trim().is_empty() {
            c.conv.messages.pop();
        } else {
            c.conv.messages.push(Message { role: "assistant".into(), text, auto: false });
            if let Err(e) = c.conv.save() {
                eprintln!("No se pudo guardar el historial: {e}");
            }
        }
    });
    set_status(&idle_status());
    refresh_send();
    schedule_destroy_if_idle();
}

fn stop() {
    let running = with(|c| match &c.cancel {
        Some(f) => {
            f.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    });
    if running == Some(true) {
        finish();
    }
}

fn set_status(s: &str) {
    if let Some(hwnd) = with(|c| {
        c.status = s.into();
        c.hwnd
    }) {
        unsafe {
            let _ = InvalidateRect(hwnd, Some(&areas(hwnd).status), true);
        }
    }
}

fn refresh_send() {
    if let Some((b, busy)) = with(|c| (c.send, c.cancel.is_some())) {
        set_text(b, if busy { "Parar" } else { "Enviar" });
        unsafe {
            let _ = InvalidateRect(b, None, true);
        }
    }
}

fn submit() {
    let Some((input, busy)) = with(|c| (c.input, c.cancel.is_some())) else { return };
    let text = window_text(input).replace("\r\n", "\n").trim().to_string();
    if busy || text.is_empty() {
        return;
    }
    set_text(input, "");
    ask(text, false);
}

/// Recarga el estado visible tras cambiar los ajustes.
pub fn config_changed() {
    if with(|c| c.cancel.is_none()) == Some(true) {
        set_status(&idle_status());
    }
}

pub fn forget() {
    stop();
    show(false);
}

// ---------- Procedimientos de ventana ----------

extern "system" fn input_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        let key = wp.0 as u16;
        let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
        match msg {
            WM_KEYDOWN if key == VK_RETURN.0 && !shift => {
                submit();
                return LRESULT(0);
            }
            WM_CHAR if (key == 13 && !shift) || key == 27 || key == 9 => return LRESULT(0),
            WM_KEYDOWN if key == VK_ESCAPE.0 => {
                show(false);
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
                    let mut t = wide("Pregunta sobre la captura…");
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

extern "system" fn view_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    if msg == WM_KEYDOWN && wp.0 as u16 == VK_ESCAPE.0 {
        show(false);
        return LRESULT(0);
    }
    unsafe { DefSubclassProc(h, msg, wp, lp) }
}

unsafe fn round_rect(dc: HDC, r: &RECT, color: COLORREF, radius: i32) {
    let (b, p) = (CreateSolidBrush(color), CreatePen(PS_SOLID, 1, color));
    let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
    let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    let _ = DeleteObject(b);
    let _ = DeleteObject(p);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    let a = areas(hwnd);
    let dpi = GetDpiForWindow(hwnd);
    round_rect(dc, &a.panel, PANEL, scale(14, dpi));
    with(|c| {
        if let Some(t) = &c.thumb {
            let (w, h) = (t.w as i32, t.h as i32);
            let y = a.thumb.top + (a.thumb.bottom - a.thumb.top - h) / 2;
            SetDIBitsToDevice(dc, a.thumb.left, y, t.w, t.h, 0, 0, 0, t.h, t.px.as_ptr() as _, &bitmap_info(w, h), DIB_RGB_COLORS);
        }
        let old = SelectObject(dc, c.small);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, MUTED);
        let (mut t, mut r) = (wide(&c.status), a.status);
        t.pop();
        DrawTextW(dc, &mut t, &mut r, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        SelectObject(dc, old);
    });
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn draw_button(d: &DRAWITEMSTRUCT) {
    let primary = d.CtlID as usize == ID_SEND;
    let dpi = GetDpiForWindow(d.hwndItem);
    let back = CreateSolidBrush(if primary { PANEL } else { BG });
    FillRect(d.hDC, &d.rcItem, back);
    let _ = DeleteObject(back);
    let pressed = d.itemState.0 & ODS_SELECTED.0 != 0;
    let color = match (primary, pressed) {
        (true, false) => ACCENT,
        (true, true) => COLORREF(0xd0603a),
        (false, false) => PANEL,
        (false, true) => COLORREF(0x453c3a),
    };
    round_rect(d.hDC, &d.rcItem, color, scale(10, dpi));
    let font = with(|c| c.small).unwrap_or_default();
    let old = SelectObject(d.hDC, font);
    SetBkMode(d.hDC, TRANSPARENT);
    SetTextColor(d.hDC, if primary { COLORREF(0xffffff) } else { FG });
    let (mut t, mut r) = (wide(&window_text(d.hwndItem)), d.rcItem);
    t.pop();
    DrawTextW(d.hDC, &mut t, &mut r, DT_SINGLELINE | DT_CENTER | DT_VCENTER);
    SelectObject(d.hDC, old);
    if d.itemState.0 & ODS_FOCUS.0 != 0 {
        let i = scale(3, dpi);
        let f = RECT { left: r.left + i, top: r.top + i, right: r.right - i, bottom: r.bottom - i };
        let _ = DrawFocusRect(d.hDC, &f);
    }
}

unsafe fn open_link(view: HWND, l: &ENLINK) {
    if l.msg != WM_LBUTTONUP {
        return;
    }
    let (min, max) = (l.chrg.cpMin, l.chrg.cpMax);
    if max - min > 2048 {
        return;
    }
    let mut buf = vec![0u16; (max - min) as usize + 1];
    let tr = TEXTRANGEW { chrg: CHARRANGE { cpMin: min, cpMax: max }, lpstrText: windows::core::PWSTR(buf.as_mut_ptr()) };
    send(view, EM_GETTEXTRANGE, 0, &tr as *const _ as isize);
    let url = String::from_utf16_lossy(&buf);
    // El texto lo escribe el modelo: solo se abren enlaces web, nunca file:, rutas ni otros protocolos.
    if url.starts_with("http://") || url.starts_with("https://") {
        ShellExecuteW(None, w!("open"), PCWSTR(buf.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

pub extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_APP_EVENT => {
                on_event(wp.0, *Box::from_raw(lp.0 as *mut Event));
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_FLUSH => {
                flush();
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_HIDE => {
                let _ = KillTimer(hwnd, TIMER_HIDE);
                if crate::overlay::is_open() {
                    // Con el selector abierto no se destruye: se reprograma.
                    let _ = SetTimer(hwnd, TIMER_HIDE, 60_000, None);
                } else if hide_still_idle() {
                    destroy_chat();
                }
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_TRIM => {
                let _ = KillTimer(hwnd, TIMER_TRIM);
                let hidden_idle = with(|c| (c.cancel.is_none(), c.hwnd)).is_some_and(|(idle, h)| {
                    idle && !IsWindowVisible(h).as_bool()
                });
                if hidden_idle && !crate::overlay::is_open() {
                    trim_working_set();
                }
                return LRESULT(0);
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
                layout();
                make_thumb();
                let _ = InvalidateRect(hwnd, None, true);
                return LRESULT(0);
            }
            WM_GETMINMAXINFO => {
                let m = &mut *(lp.0 as *mut MINMAXINFO);
                let dpi = GetDpiForWindow(hwnd);
                m.ptMinTrackSize = POINT { x: scale(360, dpi), y: scale(420, dpi) };
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                let r = &*(lp.0 as *const RECT);
                fonts();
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
                }
            }
            WM_COMMAND => {
                let (id, code) = (wp.0 & 0xffff, (wp.0 >> 16) as u32);
                match id {
                    ID_SEND if code == BN_CLICKED => {
                        if with(|c| c.cancel.is_some()) == Some(true) {
                            stop();
                        } else {
                            submit();
                        }
                        if let Some(i) = with(|c| c.input) {
                            let _ = SetFocus(i);
                        }
                    }
                    ID_NEW if code == BN_CLICKED => {
                        if let Some(o) = with(|c| c.owner) {
                            let _ = PostMessageW(o, WM_APP_CAPTURE, WPARAM(0), LPARAM(0));
                        }
                    }
                    ID_INPUT if code == EN_CHANGE => {
                        let _ = InvalidateRect(HWND(lp.0 as *mut _), None, true);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_ACTIVATE if wp.0 & 0xffff != 0 => {
                if let Some(i) = with(|c| c.input) {
                    let _ = SetFocus(i);
                }
                return LRESULT(0);
            }
            // Cerrar solo oculta: si hay una respuesta en curso, termina y se guarda.
            WM_CLOSE => {
                show(false);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn side_x_fits_right_and_left() {
        let work = rect(0, 0, 1920, 1040);
        assert_eq!(side_x(rect(100, 100, 200, 200), work, 480, 12), 212);
        assert_eq!(side_x(rect(1700, 100, 1800, 200), work, 480, 12), 1208);
        assert_eq!(side_x(rect(100, 100, 1700, 200), work, 480, 12), 1428);
    }

    #[test]
    fn side_x_clamps_when_window_is_the_whole_work_area() {
        assert_eq!(side_x(rect(100, 100, 200, 200), rect(0, 0, 1920, 1040), 1920, 12), 0);
    }

    #[test]
    fn side_x_handles_negative_monitor_origin() {
        let work = rect(-1920, -1080, 0, -40);
        assert_eq!(side_x(rect(-1800, -1000, -1700, -900), work, 480, 12), -1688);
        assert_eq!(side_x(rect(-120, -1000, -20, -900), work, 480, 12), -612);
        assert_eq!(side_x(rect(-1800, -1000, -1700, -900), work, 1920, 12), -1920);
    }
}
