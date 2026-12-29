//! Ventana de conversación.
use crate::{
    capture_io,
    config::Config,
    history::{image_path, Conversation, Message},
    image::{Image, Shot},
    links,
    llm::{self, Event},
    markdown as md,
    theme,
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
const ID_SEL: usize = 13;
const ID_TRANSLATE: usize = 14;
const ID_SAVE: usize = 20;
const ID_SAVE_AS: usize = 21;
const ID_COPY_CAPTURE: usize = 22;
/// OCR de fondo para el botón «Traducir» (LPARAM: `Box<String>`).
const WM_APP_OCR_DETECTED: u32 = WM_APP + 8;
const ID_MENU_SEARCH: usize = 100;
const ID_MENU_COPY: usize = 101;
const ID_MENU_ASK: usize = 102;
const ID_MENU_COPY_CAPTURE: usize = 103;
const TIMER_FLUSH: usize = 1;
const TIMER_HIDE: usize = 2;
const TIMER_TRIM: usize = 3;
const TIMER_STATUS: usize = 4;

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
    /// Fuentes acumuladas del turno en curso, para pintar citas.
    pending_sources: Vec<crate::history::Source>,
    /// Turno forzado a acción directa: sus `[n]` son texto literal.
    pending_direct: bool,
    start: i32,
    dirty: bool,
    /// Plantilla de búsqueda del navegador, de `Config::load()`.
    search_template: String,
    /// Botón flotante junto a la selección, oculto salvo con selección.
    sel_btn: HWND,
    translate_btn: HWND,
    save_btn: HWND,
    save_as_btn: HWND,
    copy_btn: HWND,
    /// Diálogo «Guardar como…» abierto: no se abre un segundo.
    dialog_open: bool,
    /// «Traducir» visible solo si el OCR de la captura es otro idioma.
    translate_visible: bool,
    /// Ya pulsado: no vuelve a ofrecerse en esta captura.
    translate_used: bool,
    /// Texto OCR de la captura, para decidir el botón al abrir o al terminar.
    translate_text: String,
    sel_range: CHARRANGE,
    sel_text: String,
}

thread_local! {
    /// RTF acumulado por el callback de `EM_STREAMOUT` (solo en este hilo).
    static STREAM_OUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

thread_local! {
    static CHAT: RefCell<Option<Chat>> = const { RefCell::new(None) };
    /// Rectángulo de la ventana al destruirla, para reaplicarlo al crearla.
    static SAVED_RECT: RefCell<Option<RECT>> = const { RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// PPP forzado solo por las capturas de prueba (`#[ignore]`).
    static TEST_DPI: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn set_test_dpi(dpi: Option<u32>) {
    TEST_DPI.with(|c| c.set(dpi));
}

/// PPP de la ventana, siempre el actual: así `WM_DPICHANGED` (que solo
/// recrea las fuentes y reposiciona) ya ve la escala nueva en `fonts()`
/// y `areas()` sin tener que guardar nada al crearla.
fn dpi_of(hwnd: HWND) -> u32 {
    #[cfg(test)]
    if let Some(dpi) = TEST_DPI.with(|c| c.get()) {
        return dpi;
    }
    unsafe { GetDpiForWindow(hwnd) }
}

/// PPP para crear la ventana: el del sistema, salvo que las capturas de
/// prueba fuerzan 96/144 (solo compilado en tests).
fn create_dpi() -> u32 {
    #[cfg(test)]
    {
        TEST_DPI.with(|c| c.get()).unwrap_or_else(system_dpi)
    }
    #[cfg(not(test))]
    {
        system_dpi()
    }
}

/// Secuencia global: ningún `gen` se repite, ni siquiera tras destruir y
/// recrear la ventana.
static GEN_SEQ: AtomicUsize = AtomicUsize::new(0);
fn next_gen() -> usize {
    GEN_SEQ.fetch_add(1, Ordering::Relaxed).saturating_add(1)
}

/// La primera creación de `RICHEDIT50W` carga `msftedit.dll` y registra
/// la clase: si varios hilos la crean a la vez, algunas ventanas quedan
/// con el contenido insertado pero ilegible (`EM_GETTEXTRANGE` y
/// `EM_STREAMOUT` devuelven vacío). Una única creación sonda, en
/// exclusiva, antes de la primera ventana de verdad.
fn ensure_richedit() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| unsafe {
        let _ = LoadLibraryW(w!("msftedit.dll"));
        let Ok(parent) = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10,
            None, None, instance(), None,
        ) else {
            return;
        };
        if let Ok(view) = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("RICHEDIT50W"), w!(""),
            WINDOW_STYLE(WS_CHILD.0 | WS_VSCROLL.0 | (ES_MULTILINE | ES_READONLY) as u32),
            0, 0, 10, 10, parent, None, instance(), None,
        ) {
            let _ = DestroyWindow(view);
        }
        let _ = DestroyWindow(parent);
    });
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
    hide_selection_button();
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
        let _ = KillTimer(hwnd, TIMER_STATUS);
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
    let auto = crate::i18n::effective_auto_prompt(&cfg);
    if !auto.trim().is_empty() {
        ask(auto, true);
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
            // Sin imagen ni miniatura: botones y menú contextual fuera
            // (open() ya los había habilitado con el blanco).
            refresh_capture_buttons();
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
            let _ = KillTimer(h, TIMER_STATUS);
        }
    }
    let cfg = Config::load();
    let template = cfg.browser_search_url.clone();
    let mut body = String::new();
    for m in conv.messages.iter().filter(|m| !m.auto) {
        body += &message_rtf(m, &template, true);
    }
    let conv_id = conv.id.clone();
    let Some((hwnd, view, input)) = with(|c| {
        c.conv = conv;
        c.shot = Some(shot.clone());
        c.status = idle_status();
        c.search_template = template.clone();
        c.translate_visible = false;
        c.translate_used = false;
        c.translate_text.clear();
        (c.hwnd, c.view, c.input)
    }) else {
        return;
    };
    // El botón «Traducir» no debe esperar al OCR ni retrasar la primera
    // petición. Con un modelo sin visión el OCR lo hace la petición y
    // llega por `Event::Ocr`: un solo OCR por captura. Con visión, se
    // hace en otro hilo y sin retrasar la primera respuesta.
    if let Some(t) = with(|c| c.conv.ocr.clone()).flatten().filter(|t| !t.trim().is_empty()) {
        refresh_translate_button(&t);
    } else if crate::llm::vision_initial(&cfg, false) {
        let target = hwnd.0 as isize;
        std::thread::spawn(move || {
            if let Ok(t) = crate::ocr::recognize_shot(&shot) {
                if !t.trim().is_empty() {
                    let p = Box::into_raw(Box::new((conv_id, t)));
                    unsafe {
                        if PostMessageW(HWND(target as *mut _), WM_APP_OCR_DETECTED, WPARAM(0), LPARAM(p as isize)).is_err() {
                            drop(Box::from_raw(p));
                        }
                    }
                }
            }
        });
    }
    refresh_capture_buttons();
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
    if m.is_empty() { crate::i18n::t_current(crate::i18n::Key::IdleNoModel).into() } else { m }
}

fn message_rtf(m: &Message, template: &str, final_text: bool) -> String {
    if m.role == "user" {
        // En los mensajes del usuario no hay enlaces de palabras clave.
        md::label(crate::i18n::t_current(crate::i18n::Key::You)) + &md::plain(&m.text, md::TEXT)
    } else {
        let body = if m.direct {
            md::render_with_literal(&m.text, template, final_text, &m.sources)
        } else {
            md::render_with(&m.text, template, final_text, &m.sources)
        };
        md::label(crate::i18n::t_current(crate::i18n::Key::Companion)) + &body
    }
}

fn create(owner: HWND, conv: &Conversation) -> Option<()> {
    unsafe {
        ensure_richedit();
        let dpi = create_dpi();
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
        // Títulos iniciales en el idioma actual; `retext_buttons()` los
        // vuelve a fijar (y los actualiza al cambiar el idioma).
        let send_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Send));
        let again_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::NewCapture));
        let translate_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Translate));
        let sel_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::SearchInBrowser));
        let save_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Save));
        let save_as_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::SaveAs));
        let copy_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Copy));
        let send_b = child(w!("BUTTON"), PCWSTR(send_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_SEND).ok()?;
        let again = child(w!("BUTTON"), PCWSTR(again_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_NEW).ok()?;
        let translate_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(translate_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_TRANSLATE as *mut _), instance(), None,
        ).ok()?;
        // Botón flotante de selección: sin WS_VISIBLE ni tabulación, para no
        // robar el foco; se muestra con SWP_NOACTIVATE.
        let sel_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(sel_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_SEL as *mut _), instance(), None,
        ).ok()?;
        let save_btn = child(w!("BUTTON"), PCWSTR(save_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_SAVE).ok()?;
        let save_as_btn = child(w!("BUTTON"), PCWSTR(save_as_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_SAVE_AS).ok()?;
        let copy_btn = child(w!("BUTTON"), PCWSTR(copy_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_COPY_CAPTURE).ok()?;
        let _ = SetWindowTheme(view, w!("DarkMode_Explorer"), None);
        let _ = SetWindowSubclass(input, Some(input_proc), 1, 0);
        let _ = SetWindowSubclass(view, Some(view_proc), 1, 0);
        send(view, EM_SETBKGNDCOLOR, 0, BG.0 as isize);
        send(view, EM_EXLIMITTEXT, 0, 16 << 20);
        // Sin detección automática: los enlaces son solo los campos propios.
        send(view, EM_AUTOURLDETECT, 0, 0);
        send(view, EM_SETEVENTMASK, 0, (ENM_LINK | ENM_SELCHANGE | ENM_SCROLL) as isize);

        CHAT.set(Some(Chat {
            hwnd, owner, view, input, send: send_b, again, sel_btn, translate_btn,
            save_btn, save_as_btn, copy_btn, dialog_open: false,
            translate_visible: false, translate_used: false, translate_text: String::new(),
            font: HFONT::default(), small: HFONT::default(),
            conv: conv.clone(), shot: None, thumb: None, status: String::new(),
            gen: next_gen(), cancel: None, partial: String::new(), pending_sources: Vec::new(), pending_direct: false, start: 0, dirty: false,
            search_template: Config::load().browser_search_url,
            sel_range: CHARRANGE::default(), sel_text: String::new(),
        }));
        retext_buttons();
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
    let dpi = dpi_of(hwnd);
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
        let gap = scale(12, dpi_of(hwnd));
        let x = side_x(r, a, w, gap);
        let y = r.top.min(a.bottom - h - gap).max(a.top);
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

struct Areas {
    thumb: RECT,
    save: RECT,
    save_as: RECT,
    copy: RECT,
    view: RECT,
    status: RECT,
    again: RECT,
    translate: RECT,
    panel: RECT,
    input: RECT,
    send: RECT,
}

fn areas(hwnd: HWND) -> Areas {
    let mut c = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut c);
    }
    let dpi = dpi_of(hwnd);
    let s = |v| scale(v, dpi);
    let (l, r) = (s(14), c.right - s(14));
    let panel = RECT { left: l, top: c.bottom - s(14) - s(68), right: r, bottom: c.bottom - s(14) };
    let row = RECT { left: l, top: panel.top - s(36), right: r, bottom: panel.top - s(8) };
    let (save, save_as, copy) = capture_button_rects(l, dpi);
    Areas {
        thumb: RECT { left: l, top: s(46), right: r, bottom: s(166) },
        save,
        save_as,
        copy,
        view: RECT { left: l, top: s(174), right: r, bottom: (row.top - s(6)).max(s(175)) },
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
fn capture_button_width(text: &str, dpi: u32) -> i32 {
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

/// Fila de captura ENCIMA de la foto: botones `s(10)`–`s(38)`, hueco 8,
/// alineada a la izquierda desde `l`. La foto va en `s(46)`–`s(166)`
/// (120 px) y la vista empieza en `s(174)`, sin solapes a ningún DPI.
fn capture_button_rects(l: i32, dpi: u32) -> (RECT, RECT, RECT) {
    let s = |v| scale(v, dpi);
    let (top, bottom) = (s(10), s(38));
    let gap = s(8);
    let w1 = capture_button_width(crate::i18n::t_current(crate::i18n::Key::Save), dpi);
    let w2 = capture_button_width(crate::i18n::t_current(crate::i18n::Key::SaveAs), dpi);
    let w3 = capture_button_width(crate::i18n::t_current(crate::i18n::Key::Copy), dpi);
    (
        RECT { left: l, top, right: l + w1, bottom },
        RECT { left: l + w1 + gap, top, right: l + w1 + gap + w2, bottom },
        RECT { left: l + w1 + w2 + 2 * gap, top, right: l + w1 + w2 + 2 * gap + w3, bottom },
    )
}

/// Rectángulo real de la miniatura dibujada: a la izquierda de la
/// zona y centrada verticalmente. Solo sobre él se abre el menú de
/// la captura, no sobre el hueco vacío de la zona.
fn drawn_thumb_rect(area: RECT, w: i32, h: i32) -> RECT {
    let y = area.top + (area.bottom - area.top - h) / 2;
    RECT { left: area.left, top: y, right: area.left + w, bottom: y + h }
}

fn layout() {
    let Some((hwnd, kids, visible)) = with(|c| {
        (
            c.hwnd,
            [c.view, c.input, c.send, c.again, c.translate_btn, c.save_btn, c.save_as_btn, c.copy_btn],
            c.translate_visible,
        )
    }) else { return };
    let a = areas(hwnd);
    for (h, r) in kids.into_iter().zip([a.view, a.input, a.send, a.again, a.translate, a.save, a.save_as, a.copy]) {
        unsafe {
            let _ = SetWindowPos(h, None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
    unsafe {
        let _ = ShowWindow(kids[4], if visible { SW_SHOWNORMAL } else { SW_HIDE });
    }
    hide_selection_button();
}

/// La miniatura se reescala una vez, no en cada repintado.
fn make_thumb() {
    with(|c| {
        let r = areas(c.hwnd).thumb;
        c.thumb = c.shot.as_ref().map(|s| s.fitted((r.right - r.left).max(1) as u32, (r.bottom - r.top) as u32));
    });
}

// ---------- Vista ----------

/// Longitud del texto en unidades UTF-16, sin tocar la selección: la
/// consulta `EM_EXSETSEL(-1, -1)` que se usaba antes dependía de lo que
/// RichEdit hiciera con ese rango no documentado y podía devolver 0 con
/// el contenido ya insertado.
fn text_end_raw(view: HWND) -> i32 {
    let gle = GETTEXTLENGTHEX { flags: GTL_DEFAULT, codepage: 1200 };
    send(view, EM_GETTEXTLENGTHEX, &gle as *const _ as usize, 0) as i32
}

/// Sin `EN_SELCHANGE` mientras se mueve la selección por programa:
/// si no, el botón parpadearía en cada repintado.
fn text_end(view: HWND) -> i32 {
    let mask = send(view, EM_GETEVENTMASK, 0, 0);
    send(view, EM_SETEVENTMASK, 0, 0);
    let end = text_end_raw(view);
    send(view, EM_SETEVENTMASK, 0, mask);
    end
}

/// Sustituye lo que hay desde `start` por `body` (RTF), sin mover al usuario si ha subido a leer.
/// La máscara de eventos se suspende durante la sustitución y el botón
/// de selección se actualiza una sola vez, al final, según la selección real.
fn replace_from(view: HWND, start: i32, body: &str, force_end: bool) {
    unsafe {
        let mask = send(view, EM_GETEVENTMASK, 0, 0);
        send(view, EM_SETEVENTMASK, 0, 0);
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
        // Con `ST_SELECTION` devuelve los caracteres copiados; 0 es fallo:
        // no se finge que el texto entró y se restaura lo anterior.
        let inserted = send(view, EM_SETTEXTEX, &st as *const _ as usize, rtf.as_ptr() as isize) != 0;

        if !inserted {
            send(view, EM_EXSETSEL, 0, &sel as *const _ as isize);
            send(view, EM_SETSCROLLPOS, 0, &pos as *const _ as isize);
        } else {
            if sel.cpMax > start || sel.cpMin == sel.cpMax {
                let end = text_end_raw(view);
                send(view, EM_EXSETSEL, 0, &CHARRANGE { cpMin: end, cpMax: end } as *const _ as isize);
            } else {
                send(view, EM_EXSETSEL, 0, &sel as *const _ as isize);
            }
            if bottom {
                send(view, WM_VSCROLL, SB_BOTTOM.0 as usize, 0);
            } else {
                send(view, EM_SETSCROLLPOS, 0, &pos as *const _ as isize);
            }
        }
        send(view, WM_SETREDRAW, 1, 0);
        send(view, EM_SETEVENTMASK, 0, mask);
        let _ = InvalidateRect(view, None, true);
    }
    update_selection_button();
}

fn append(view: HWND, body: &str, force_end: bool) {
    let end = text_end(view);
    replace_from(view, end, body, force_end);
}

/// Muestra «Traducir» solo si el texto OCR es otro idioma con claridad
/// y no se está respondiendo ya.
fn refresh_translate_button(text: &str) {
    // El texto se guarda siempre (aunque haya una respuesta en curso y
    // no se pueda mostrar): `finish` lo reevalúa al terminar.
    let show = with(|c| {
        c.translate_text = text.to_string();
        if c.cancel.is_some() || c.translate_used {
            false
        } else {
            crate::language::should_translate(text, match crate::i18n::current() {
                crate::i18n::LanguageCode::En => "en",
                crate::i18n::LanguageCode::Es => "es",
                crate::i18n::LanguageCode::Gl => "gl",
            })
        }
    }) == Some(true);
    with(|c| c.translate_visible = show);
    layout();
}

fn hide_translate_button() {
    with(|c| c.translate_visible = false);
    if let Some(h) = with(|c| c.translate_btn) {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

// ---------- Conversación ----------

fn ask(text: String, auto: bool) {
    ask_mode(text, auto, None);
}

fn ask_mode(text: String, auto: bool, forced: Option<crate::harness::Mode>) {
    // El modo se decide una sola vez aquí (forzado o `classify`): así
    // `pending_direct` y la petición usan el mismo, también cuando el
    // usuario escribe «tradúcelo» sin pulsar el botón.
    let mode = forced.unwrap_or_else(|| crate::harness::classify(&text, auto));
    // Mientras se responde no se ofrece «Traducir»: `finish` lo reevalúa.
    hide_translate_button();
    let Some((hwnd, view, template)) = with(|c| (c.hwnd, c.view, c.search_template.clone())) else { return };
    let msg = Message { role: "user".into(), text, auto, ..Default::default() };
    if !auto {
        append(view, &message_rtf(&msg, &template, true), true);
    }
    let start = text_end(view);
    let Some((conv, shot, gen, cancel)) = with(|c| {
        let shot = c.shot.clone()?;
        c.conv.messages.push(msg);
        c.gen = next_gen();
        let cancel = Arc::new(AtomicBool::new(false));
        c.cancel = Some(cancel.clone());
        c.partial.clear();
        c.pending_sources.clear();
        c.pending_direct = mode == crate::harness::Mode::AccionDirecta;
        c.start = start;
        Some((c.conv.clone(), shot, c.gen, cancel))
    })
    .flatten() else {
        return append(view, &md::plain(crate::i18n::t_current(crate::i18n::Key::CaptureGone), md::ERROR), true);
    };
    set_status(crate::i18n::t_current(crate::i18n::Key::Preparing));
    refresh_send();
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let emit = |e: Event| unsafe {
            let p = Box::into_raw(Box::new(e));
            if PostMessageW(HWND(target as *mut _), WM_APP_EVENT, WPARAM(gen), LPARAM(p as isize)).is_err() {
                drop(Box::from_raw(p));
            }
        };
        llm::answer_mode(&Config::load(), conv, &shot, &cancel, &emit, Some(mode));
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
            with(|c| c.conv.ocr = Some(t.clone()));
            // El OCR de la petición (modelo sin visión) es el único: el
            // botón «Traducir» se decide a partir de él, sin otro OCR.
            refresh_translate_button(&t);
        }
        Event::Sources(s) => {
            with(|c| c.pending_sources = s);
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

fn flush(final_text: bool) {
    if let Some((hwnd, view, start, text, template, sources, direct)) = with(|c| {
        c.dirty = false;
        (c.hwnd, c.view, c.start, c.partial.clone(), c.search_template.clone(), c.pending_sources.clone(), c.pending_direct)
    }) {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_FLUSH);
        }
        if !text.is_empty() {
            let msg = Message { role: "assistant".into(), text, auto: false, sources, direct };
            replace_from(view, start, &message_rtf(&msg, &template, final_text), false);
        }
    }
}

/// Cierra la respuesta en curso guardando lo recibido.
fn finish() {
    flush(true);
    with(|c| {
        c.cancel = None;
        let text = std::mem::take(&mut c.partial);
        let sources = std::mem::take(&mut c.pending_sources);
        let direct = std::mem::take(&mut c.pending_direct);
        if text.trim().is_empty() {
            c.conv.messages.pop();
        } else {
            c.conv.messages.push(Message { role: "assistant".into(), text, auto: false, sources, direct });
            if let Err(e) = c.conv.save() {
                eprintln!("No se pudo guardar el historial: {e}");
            }
        }
    });
    // La petición terminó: si «Traducir» no se usó y ya se conoce el
    // texto de la captura, se vuelve a evaluar (por si llegó con otra
    // respuesta en curso y `refresh_translate_button` no lo mostró).
    if let Some(text) = with(|c| {
        if c.translate_used || c.translate_text.trim().is_empty() {
            None
        } else {
            Some(c.translate_text.clone())
        }
    }).flatten() {
        refresh_translate_button(&text);
    }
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

/// Reescribe los textos de los botones con el idioma actual (al
/// abrir y al cambiar el idioma en Ajustes, vía `config_changed`).
fn retext_buttons() {
    if let Some((hwnd, send, again, translate, sel, save, save_as, copy, busy)) = with(|c| (
        c.hwnd, c.send, c.again, c.translate_btn, c.sel_btn, c.save_btn, c.save_as_btn, c.copy_btn, c.cancel.is_some(),
    )) {
        set_text(send, if busy { crate::i18n::t_current(crate::i18n::Key::Stop) } else { crate::i18n::t_current(crate::i18n::Key::Send) });
        set_text(again, crate::i18n::t_current(crate::i18n::Key::NewCapture));
        set_text(translate, crate::i18n::t_current(crate::i18n::Key::Translate));
        set_text(sel, crate::i18n::t_current(crate::i18n::Key::SearchInBrowser));
        set_text(save, crate::i18n::t_current(crate::i18n::Key::Save));
        set_text(save_as, crate::i18n::t_current(crate::i18n::Key::SaveAs));
        set_text(copy, crate::i18n::t_current(crate::i18n::Key::Copy));
        // El ancho de los botones de captura se mide por texto
        // (`capture_button_rects`): sin relayout, un cambio de idioma
        // deja los botones con el ancho del idioma anterior y cortan.
        layout();
        unsafe {
            for h in [send, again, translate, sel, save, save_as, copy] {
                let _ = InvalidateRect(h, None, true);
            }
            let _ = InvalidateRect(hwnd, None, true);
        }
    }
}

fn refresh_send() {
    if let Some((b, busy)) = with(|c| (c.send, c.cancel.is_some())) {
        set_text(b, if busy { crate::i18n::t_current(crate::i18n::Key::Stop) } else { crate::i18n::t_current(crate::i18n::Key::Send) });
        unsafe {
            let _ = InvalidateRect(b, None, true);
        }
    }
}

fn refresh_capture_buttons() {
    if let Some((btns, has)) = with(|c| ([c.save_btn, c.save_as_btn, c.copy_btn], c.shot.is_some())) {
        for b in btns {
            unsafe {
                let _ = EnableWindow(b, if has { BOOL(1) } else { BOOL(0) });
            }
        }
    }
}

fn post_capture_result(hwnd: HWND, msg: String) {
    let p = Box::into_raw(Box::new(msg));
    unsafe {
        if PostMessageW(hwnd, WM_APP_CAPTURE_RESULT, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

fn on_save_click() {
    let Some((target, shot, id)) = with(|c| (c.hwnd.0 as isize, c.shot.clone(), c.conv.id.clone())) else { return };
    let Some(shot) = shot else { return };
    let dir = capture_io::effective_save_dir(&Config::load());
    std::thread::spawn(move || {
        let msg = match capture_io::save_to_dir(&shot, &id, &dir) {
            Ok(p) => crate::i18n::t_current(crate::i18n::Key::SavedIn).replace("{}", &p.display().to_string()),
            Err(e) => crate::i18n::t_current(crate::i18n::Key::SaveFailed).replace("{}", &e.to_string()),
        };
        post_capture_result(HWND(target as *mut _), msg);
    });
}

fn on_save_as_click() {
    if with(|c| c.dialog_open).unwrap_or(false) {
        return;
    }
    let Some((hwnd, target, shot, id)) = with(|c| {
        c.dialog_open = true;
        (c.hwnd, c.hwnd.0 as isize, c.shot.clone(), c.conv.id.clone())
    }) else { return };
    let Some(shot) = shot else {
        with(|c| c.dialog_open = false);
        return;
    };
    // Sin ningún préstamo activo: el diálogo bombea mensajes.
    let dir = capture_io::effective_save_dir(&Config::load());
    let _ = std::fs::create_dir_all(&dir);
    let outcome = capture_io::save_as_dialog(hwnd, &dir, &capture_io::capture_file_name());
    with(|c| c.dialog_open = false);
    match outcome {
        capture_io::SaveAsOutcome::Cancelled => {}
        capture_io::SaveAsOutcome::Error(e) => {
            if with(|c| c.cancel.is_none()) == Some(true) {
                set_status(&crate::i18n::t_current(crate::i18n::Key::SaveFailedShort).replace("{}", &e.to_string()));
            }
        }
        capture_io::SaveAsOutcome::Chosen(choice) => {
            // Siempre: `read()` de Ajustes carga `Config::load()` fresco
            // y no toca `save_dir`, así que al guardar conserva el que
            // haya en disco en ese momento (esta elección incluida).
            let persist_default = choice.use_as_default
                && choice.path.parent().is_some_and(|p| !p.as_os_str().is_empty());
            std::thread::spawn(move || {
                let png = match capture_io::original_png(&shot, &id) {
                    Ok(p) => p,
                    Err(e) => return post_capture_result(HWND(target as *mut _), crate::i18n::t_current(crate::i18n::Key::SaveFailed).replace("{}", &e.to_string())),
                };
                if let Err(e) = crate::config::write_atomic(&choice.path, &png) {
                    return post_capture_result(HWND(target as *mut _), crate::i18n::t_current(crate::i18n::Key::SaveFailed).replace("{}", &e.to_string()));
                }
                if persist_default {
                    if let Some(dir) = choice.path.parent() {
                        let mut cfg = Config::load();
                        if cfg.save_dir != dir.to_string_lossy() {
                            cfg.save_dir = dir.to_string_lossy().into();
                            let _ = cfg.save();
                        }
                    }
                }
                post_capture_result(HWND(target as *mut _), crate::i18n::t_current(crate::i18n::Key::SavedIn).replace("{}", &choice.path.display().to_string()));
            });
        }
    }
}

fn on_copy_click() {
    let Some((hwnd, shot, id)) = with(|c| (c.hwnd, c.shot.clone(), c.conv.id.clone())) else { return };
    let Some(shot) = shot else { return };
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let msg = match capture_io::copy_original(&shot, &id, HWND(target as *mut _)) {
            Ok(()) => crate::i18n::t_current(crate::i18n::Key::ImageCopied).into(),
            Err(e) => crate::i18n::t_current(crate::i18n::Key::CopyImageFailed).replace("{}", &e.to_string()),
        };
        post_capture_result(HWND(target as *mut _), msg);
    });
}

fn show_capture_menu(hwnd: HWND, screen_pt: POINT) {
    let menu = unsafe { CreatePopupMenu() }.unwrap_or_default();
    if menu.0.is_null() {
        return;
    }
    append_menu(menu, MENU_ITEM_FLAGS(MF_STRING.0), ID_MENU_COPY_CAPTURE, crate::i18n::t_current(crate::i18n::Key::Copy));
    let id = unsafe { TrackPopupMenu(menu, TPM_RETURNCMD, screen_pt.x, screen_pt.y, 0, hwnd, None).0 };
    unsafe {
        let _ = DestroyMenu(menu);
    }
    if id == ID_MENU_COPY_CAPTURE as i32 {
        on_copy_click();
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
    crate::i18n::set_from_config_value(&Config::load().ui_language);
    retext_buttons();
    with(|c| c.search_template = Config::load().browser_search_url);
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

/// Punto de pantalla de `WM_CONTEXTMENU`: `None` si `lParam` es -1
/// (teclado), para usar la posición de la selección en su lugar.
fn context_menu_point(lp: isize) -> Option<POINT> {
    if lp == -1 {
        return None;
    }
    Some(POINT {
        x: (lp as u32 & 0xffff) as i16 as i32,
        y: ((lp >> 16) as u32 & 0xffff) as i16 as i32,
    })
}

extern "system" fn view_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        match msg {
            WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
                show(false);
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
                    show_view_menu(h, pt);
                } else {
                    let mut range = CHARRANGE::default();
                    let _ = send(h, EM_EXGETSEL, 0, &mut range as *mut _ as isize);
                    let mut pt = POINT::default();
                    let _ = send(h, EM_POSFROMCHAR, range.cpMax as usize, &mut pt as *mut _ as isize);
                    let _ = ClientToScreen(h, &mut pt);
                    show_view_menu(h, pt);
                }
                return LRESULT(0);
            }
            WM_VSCROLL | WM_MOUSEWHEEL => {
                hide_selection_button();
            }
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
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
    let dpi = dpi_of(hwnd);
    round_rect(dc, &a.panel, PANEL, scale(14, dpi));
    with(|c| {
        if let Some(t) = &c.thumb {
            let (w, h) = (t.w as i32, t.h as i32);
            let r = drawn_thumb_rect(a.thumb, w, h);
            SetDIBitsToDevice(dc, r.left, r.top, t.w, t.h, 0, 0, 0, t.h, t.px.as_ptr() as _, &bitmap_info(w, h), DIB_RGB_COLORS);
        }
        let old = SelectObject(dc, c.small);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, MUTED);
        let mut r = a.status;
        if c.translate_visible {
            r.right = (a.translate.left - scale(12, dpi)).min(r.right);
        }
        let mut t = wide(&c.status);
        t.pop();
        DrawTextW(dc, &mut t, &mut r, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        SelectObject(dc, old);
    });
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn draw_button(d: &DRAWITEMSTRUCT) {
    let primary = d.CtlID as usize == ID_SEND;
    let dpi = dpi_of(d.hwndItem);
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
    let disabled = d.itemState.0 & ODS_DISABLED.0 != 0;
    SetTextColor(d.hDC, if primary { COLORREF(0xffffff) } else if disabled { theme::DISABLED } else { FG });
    let (mut t, mut r) = (wide(&window_text(d.hwndItem)), d.rcItem);
    t.pop();
    match d.CtlID as usize {
        ID_SAVE | ID_SAVE_AS | ID_COPY_CAPTURE => {
            let glyph = match d.CtlID as usize {
                ID_SAVE => '\u{e74e}',
                ID_SAVE_AS => '\u{e792}',
                _ => '\u{e8c8}',
            };
            let icon_font = unsafe { theme::icon_font(dpi) };
            let irect = RECT { left: r.left + scale(6, dpi), top: r.top, right: r.left + scale(30, dpi), bottom: r.bottom };
            unsafe { theme::glyph(d.hDC, icon_font, glyph, &irect, if disabled { theme::DISABLED } else { FG }) };
            let _ = DeleteObject(icon_font);
            let mut tr = r;
            tr.left = r.left + scale(30, dpi);
            let _ = DrawTextW(d.hDC, &mut t, &mut tr, DT_SINGLELINE | DT_VCENTER);
        }
        _ => {
            let _ = DrawTextW(d.hDC, &mut t, &mut r, DT_SINGLELINE | DT_CENTER | DT_VCENTER);
        }
    }
    SelectObject(d.hDC, old);
    if d.itemState.0 & ODS_FOCUS.0 != 0 {
        let i = scale(3, dpi);
        let f = RECT { left: r.left + i, top: r.top + i, right: r.right - i, bottom: r.bottom - i };
        let _ = DrawFocusRect(d.hDC, &f);
    }
}

/// Solo se abre con `ShellExecuteW` tras un clic o una orden expresa, y
/// solo si pasa [`links::is_safe_http_url`].
fn open_url(dest: &str) {
    if !links::is_safe_http_url(dest) {
        return;
    }
    let w = wide(dest);
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), PCWSTR(w.as_ptr()), None, None, SW_SHOWNORMAL);
    }
}

extern "system" fn stream_out_callback(_cookie: usize, pbbuff: *mut u8, cb: i32, pcb: *mut i32) -> u32 {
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

/// Destino del campo `HYPERLINK` de la selección, con `EM_STREAMOUT`:
/// el texto visible no basta, porque el destino va en el grupo oculto.
/// El destino ya va codificado en porcentaje en el campo: se devuelve
/// tal cual, sin descodificarlo (descodificarlo rompería `?q=Visual%20Studio`
/// o convertiría `C#` en un fragmento). La selección previa se restaura
/// y `EN_SELCHANGE` se suprime mientras se cambia la selección.
fn field_destination(view: HWND, range: CHARRANGE) -> Option<String> {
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
fn text_range(view: HWND, range: CHARRANGE) -> String {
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
fn normalize_line_breaks(text: &str) -> String {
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
fn selection_text(view: HWND) -> Option<(CHARRANGE, String)> {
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

fn hide_selection_button() {
    let Some(btn) = with(|c| c.sel_btn) else { return };
    unsafe {
        let _ = ShowWindow(btn, SW_HIDE);
    }
    with(|c| {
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
fn selection_button_rect(anchor: POINT, line_bottom: i32, view: RECT, bw: i32, bh: i32, gap: i32) -> Option<RECT> {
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

unsafe fn place_selection_button(hwnd: HWND, view: HWND, btn: HWND, range: CHARRANGE) -> bool {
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
fn clipboard_text(text: &str) -> String {
    normalize_line_breaks(text)
}

/// Pone el texto visible (sin U+200B) en el portapapeles como
/// `CF_UNICODETEXT` (13: la feature `Win32_System_Ole` no está cargada).
fn copy_visible_selection(view: HWND) {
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
fn quote_text(text: &str, draft: &str) -> String {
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
fn update_selection_button() {
    let Some((hwnd, view)) = with(|c| (c.hwnd, c.view)) else { return };
    let Some((range, text)) = selection_text(view) else {
        hide_selection_button();
        return;
    };
    let Some(btn) = with(|c| {
        c.sel_range = range;
        c.sel_text = text;
        c.sel_btn
    }) else {
        return;
    };
    if !unsafe { place_selection_button(hwnd, view, btn, range) } {
        // Ancla fuera de la zona visible: no se muestra el botón.
        hide_selection_button();
    }
}

fn on_selection_button_click() {
    let Some((view, range, text, template)) =
        with(|c| (c.view, c.sel_range, c.sel_text.clone(), c.search_template.clone()))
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

fn ask_about(text: &str) {
    let Some(input) = with(|c| c.input) else { return };
    let new = quote_text(text, &window_text(input));
    set_text(input, &new);
    unsafe {
        let end = new.encode_utf16().count();
        let _ = send(input, EM_SETSEL, end, end as isize);
        let _ = SetFocus(input);
    }
}

fn append_menu(menu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: &str) {
    unsafe {
        let t = wide(text);
        let _ = AppendMenuW(menu, flags, id, PCWSTR(t.as_ptr()));
    }
}

fn show_view_menu(view: HWND, screen_pt: POINT) {
    let (sel, template) = (
        selection_text(view),
        with(|c| c.search_template.clone()).unwrap_or_default(),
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
        i32 if i32 == ID_MENU_ASK as i32 && has => ask_about(&text),
        _ => {}
    }
}

unsafe fn open_link(view: HWND, l: &ENLINK) {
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

pub extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_APP_EVENT => {
                on_event(wp.0, *Box::from_raw(lp.0 as *mut Event));
                return LRESULT(0);
            }
            WM_APP_OCR_DETECTED => {
                let (id, text) = *Box::from_raw(lp.0 as *mut (String, String));
                // Solo vale para la captura que lo pidió: si el usuario ya
                // hizo otra, el texto antiguo no contamina la nueva.
                let current = with(|c| ocr_belongs(&id, &c.conv.id)).unwrap_or(false);
                if current && !text.trim().is_empty() {
                    with(|c| {
                        if c.conv.ocr.is_none() {
                            c.conv.ocr = Some(text.clone());
                        }
                    });
                    refresh_translate_button(&text);
                }
                return LRESULT(0);
            }
            WM_APP_CAPTURE_RESULT => {
                let msg = *Box::from_raw(lp.0 as *mut String);
                // Sin pisar el estado de una respuesta en curso.
                if with(|c| c.cancel.is_none()) == Some(true) {
                    set_status(&msg);
                    // Vuelve al estado normal a los pocos segundos.
                    let _ = SetTimer(hwnd, TIMER_STATUS, 4_000, None);
                }
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_STATUS => {
                let _ = KillTimer(hwnd, TIMER_STATUS);
                if with(|c| c.cancel.is_none()) == Some(true) {
                    set_status(&idle_status());
                }
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_FLUSH => {
                flush(false);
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
            WM_CONTEXTMENU => {
                // Solo sobre la ventana (no sobre hijos) y solo si el
                // punto cae en la miniatura dibujada, no en su hueco.
                if wp.0 == hwnd.0 as usize {
                    if let Some(pt) = context_menu_point(lp.0) {
                        let mut pt = pt;
                        let _ = ScreenToClient(hwnd, &mut pt);
                        let inside = with(|c| {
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
                layout();
                make_thumb();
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
                } else if h.code == EN_SELCHANGE {
                    update_selection_button();
                }
            }
            WM_COMMAND => {
                let (id, code) = (wp.0 & 0xffff, (wp.0 >> 16) as u32);
                // Los desplazamientos llegan por `WM_COMMAND` con el
                // identificador de la vista: `EN_HSCROLL` / `EN_VSCROLL`
                // (no hay un `EN_SCROLL` por `WM_NOTIFY`).
                if HWND(lp.0 as *mut _) == with(|c| c.view).unwrap_or_default() && matches!(code, EN_HSCROLL | EN_VSCROLL) {
                    hide_selection_button();
                    return LRESULT(0);
                }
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
                    ID_SEL if code == BN_CLICKED => {
                        on_selection_button_click();
                    }
                    ID_SAVE if code == BN_CLICKED => on_save_click(),
                    ID_SAVE_AS if code == BN_CLICKED => on_save_as_click(),
                    ID_COPY_CAPTURE if code == BN_CLICKED => on_copy_click(),
                    ID_TRANSLATE if code == BN_CLICKED => {
                        // Solo si no hay respuesta en curso: un clic lanza
                        // la acción directa y el botón no vuelve en esta captura.
                        if with(|c| c.cancel.is_none()) == Some(true) {
                            with(|c| c.translate_used = true);
                            hide_translate_button();
                            let target = crate::i18n::current().own_name();
                            ask_mode(crate::i18n::t_current(crate::i18n::Key::TranslateTo).replace("{}", target), false, Some(crate::harness::Mode::AccionDirecta));
                        }
                    }
                    ID_INPUT if code == EN_CHANGE => {
                        hide_selection_button();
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

/// El OCR de fondo solo vale si su `id` es el de la conversación actual:
/// descarta el de una captura anterior si el usuario hizo otra mientras.
fn ocr_belongs(ocr_id: &str, conv_id: &str) -> bool {
    ocr_id == conv_id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_buttons_encima_de_la_foto_y_caben_en_360() {
        for dpi in [96u32, 144, 192] {
            let l = scale(14, dpi);
            let (a, b, c) = capture_button_rects(l, dpi);
            // Botones encima de la foto: s(10)–s(38); la foto, s(46)–s(166).
            assert_eq!((a.top, a.bottom), (scale(10, dpi), scale(38, dpi)), "dpi {dpi}");
            assert_eq!(a.left, l);
            assert!(a.right < b.left && b.right < c.left, "dpi {dpi}: {a:?} {b:?} {c:?}");
            // Encima de la foto de 120 px: el último botón termina antes
            // de que empiece la foto y la vista empieza en s(174).
            assert!(c.bottom <= scale(46, dpi), "boton.bottom <= foto.top (dpi {dpi})");
            assert!(c.right <= l + scale(316, dpi), "dpi {dpi}: {c:?}");
            // La miniatura (s(46)–s(166), 120 px) nunca llega a la vista.
            let r = drawn_thumb_rect(RECT { left: l, top: scale(46, dpi), right: l + scale(300, dpi), bottom: scale(166, dpi) }, 100, 90);
            assert!(r.bottom <= scale(166, dpi) && r.left == l, "dpi {dpi}: {r:?}");
        }
    }

    #[test]
    fn idle_no_model_cabe_en_el_estado() {
        use crate::i18n::{Key, LanguageCode};
        // El estado idle se pinta con la fuente pequeña (12 px) en
        // `areas().status`: de s(14) a s(480)-s(14)-s(120). Mide el
        // ancho real de los tres idiomas a 96 y 144 ppp: sin elipsis.
        for dpi in [96u32, 144] {
            let width = scale(480, dpi) - scale(14, dpi) - scale(14, dpi) - scale(120, dpi);
            for lang in [LanguageCode::En, LanguageCode::Es, LanguageCode::Gl] {
                let text = crate::i18n::t(lang, Key::IdleNoModel);
                let w = unsafe {
                    let dc = GetDC(None);
                    if dc.0.is_null() { return; }
                    let font = make_font(12, dpi, false);
                    let mut t = wide(text);
                    t.pop();
                    let mut sz = SIZE { cx: 0, cy: 0 };
                    let old = SelectObject(dc, font);
                    let _ = GetTextExtentPoint32W(dc, &t, &mut sz);
                    SelectObject(dc, old);
                    let _ = DeleteObject(font);
                    ReleaseDC(None, dc);
                    sz.cx
                };
                assert!(w <= width, "{lang:?} {dpi}ppp: «{text}» {w} > ancho de estado {width}");
            }
        }
    }

    #[test]
    fn ocr_only_belongs_to_its_capture() {
        assert!(ocr_belongs("cap-1", "cap-1"));
        assert!(!ocr_belongs("cap-1", "cap-2"));
        assert!(!ocr_belongs("", "cap-1"));
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn selection_button_rect_stays_above_or_below_and_inside_view() {
        // Centro de la vista (96 y 144 ppp): encima, pegado a la selección.
        for dpi in [96u32, 144] {
            let (bw, bh) = (scale(200, dpi), scale(28, dpi));
            let r = selection_button_rect(POINT { x: 200, y: 200 }, 218, rect(0, 0, 400, 300), bw, bh, scale(6, dpi)).expect("dentro de la vista");
            assert_eq!(r.bottom, 200 - scale(6, dpi), "dpi {dpi}");
            assert_eq!(r.left, 200 - bw / 2, "dpi {dpi}");
            assert!(r.left >= 0 && r.right <= 400, "dpi {dpi}: {r:?}");
        }
        // Borde superior: debajo de la selección.
        let r = selection_button_rect(POINT { x: 200, y: 10 }, 28, rect(0, 0, 400, 300), 200, 28, 6).expect("dentro de la vista");
        assert!(r.top >= 10, "{r:?}");
        // Borde izquierdo y derecho: el rectángulo no sale de la vista.
        let r = selection_button_rect(POINT { x: 2, y: 200 }, 218, rect(0, 0, 400, 300), 200, 28, 6).expect("dentro de la vista");
        assert_eq!(r.left, 0, "{r:?}");
        let r = selection_button_rect(POINT { x: 398, y: 200 }, 218, rect(0, 0, 400, 300), 200, 28, 6).expect("dentro de la vista");
        assert_eq!(r.right, 400, "{r:?}");
        // Borde inferior: encima, dentro de la vista.
        let r = selection_button_rect(POINT { x: 200, y: 298 }, 316, rect(0, 0, 400, 300), 200, 28, 6).expect("dentro de la vista");
        assert!(r.bottom <= 300 && r.top >= 0, "{r:?}");
    }

    #[test]
    fn selection_button_rect_converts_client_coords_to_parent() {
        // `EM_POSFROMCHAR` da coordenadas de cliente del RichEdit, pero
        // el botón es hijo de la ventana: hay que sumar `v.left`/`v.top`.
        let r = selection_button_rect(POINT { x: 200, y: 200 }, 218, rect(14, 140, 514, 440), 200, 28, 6).expect("dentro de la vista");
        assert_eq!(r.left, 114, "{r:?}");
        assert_eq!(r.bottom, 334, "{r:?}");
    }

    #[test]
    fn selection_button_rect_below_uses_line_bottom_not_anchor_top() {
        // El ancla es la parte superior de la línea: debajo hay que
        // esperar a `line_bottom + gap`, no a `anchor.y + gap`.
        let r = selection_button_rect(POINT { x: 200, y: 10 }, 34, rect(0, 0, 400, 300), 200, 28, 6).expect("dentro de la vista");
        assert_eq!(r.top, 40, "{r:?}");
    }

    #[test]
    fn selection_button_rect_is_none_when_anchor_is_off_view() {
        // Ancla desplazada fuera de la zona visible (y u x): sin botón.
        assert_eq!(selection_button_rect(POINT { x: 200, y: -5 }, 20, rect(0, 0, 400, 300), 200, 28, 6), None);
        assert_eq!(selection_button_rect(POINT { x: 200, y: 999 }, 1017, rect(0, 0, 400, 300), 200, 28, 6), None);
        assert_eq!(selection_button_rect(POINT { x: 999, y: 200 }, 218, rect(0, 0, 400, 300), 200, 28, 6), None);
    }

    #[test]
    fn quote_text_uses_crlf_for_the_classic_edit() {
        assert_eq!(quote_text("uno\ndos", ""), "> uno\r\n> dos");
        assert_eq!(quote_text("uno", "hola"), "hola\r\n\r\n> uno");
    }

    #[test]
    fn context_menu_point_uses_screen_coords_or_keyboard() {
        assert_eq!(context_menu_point(-1), None);
        assert_eq!(context_menu_point(0x00020010), Some(POINT { x: 16, y: 2 }));
    }

    #[test]
    fn field_destination_restores_previous_selection() {
        let hidden = hidden_view();
        let view = hidden.view;
        replace_from(view, 0, &message_rtf(&Message { role: "assistant".into(), text: "**coche**".into(), auto: false, ..Default::default() }, "https://b.es/?q={q}", true), true);
        let range = storage_range(view, "coche");
        let _ = send(view, EM_EXSETSEL, 0, &CHARRANGE { cpMin: 0, cpMax: 2 } as *const _ as isize);
        assert_eq!(field_destination(view, range).as_deref(), Some("https://b.es/?q=coche"));
        let mut sel = CHARRANGE::default();
        let _ = send(view, EM_EXGETSEL, 0, &mut sel as *mut _ as isize);
        assert_eq!((sel.cpMin, sel.cpMax), (0, 2), "field_destination no debe mover la selección");
    }

    #[test]
    fn clipboard_text_drops_zero_width_space() {
        assert_eq!(clipboard_text("https://ejemplo.es/x\u{200b}"), "https://ejemplo.es/x");
        assert_eq!(clipboard_text("a\u{200b}b"), "ab");
    }

    #[test]
    fn clipboard_text_normalizes_cr_and_soft_breaks_to_crlf() {
        // `EM_GETTEXTEX` sin `GT_USECRLF` devuelve `\r` y `\line` llega
        // como `\v` (U+000B): ambos deben quedar como `\r\n` al copiar.
        assert_eq!(clipboard_text("a\rb\u{0b}c\r\nd\ne\u{200b}"), "a\r\nb\r\nc\r\nd\r\ne");
    }

    #[test]
    fn quote_text_uses_crlf_for_cr_and_soft_breaks() {
        assert_eq!(quote_text("uno\rdos\u{0b}tres", ""), "> uno\r\n> dos\r\n> tres");
    }

    /// Dos párrafos y una lista en RichEdit real: la copia lleva `\r\n`
    /// y la cita pone `> ` en cada línea, sin líneas vacías de más.
    #[test]
    fn selection_text_uses_crlf_for_paragraphs_and_lists() {
        let hidden = hidden_view();
        let view = hidden.view;
        let body = message_rtf(
            &Message {
                role: "assistant".into(),
                text: "Primero texto\n\n- uno\n- dos".into(),
                auto: false,
                ..Default::default()
            },
            "https://b.es/?q={q}",
            true,
        );
        replace_from(view, 0, &body, true);
        let _ = send(view, EM_EXSETSEL, 0, &CHARRANGE { cpMin: 0, cpMax: -1 } as *const _ as isize);
        let (_range, text) = selection_text(view).expect("hay selección");
        let clip = clipboard_text(&text);
        assert!(clip.contains("Primero texto\r\n"), "clip: {clip:?}");
        assert!(!clip.contains('\u{b}'), "clip: {clip:?}");
        assert!(
            clip.bytes().enumerate().all(|(i, b)| b != b'\r' || clip.as_bytes().get(i + 1) == Some(&b'\n')),
            "salto \\r suelto en {clip:?}"
        );
        assert!(
            clip.bytes().enumerate().all(|(i, b)| b != b'\n' || clip.as_bytes().get(i - 1) == Some(&b'\r')),
            "salto \\n suelto en {clip:?}"
        );
        let quoted = quote_text(&text, "");
        let lines: Vec<&str> = quoted.lines().collect();
        assert!(lines.len() >= 4, "citado: {quoted:?}");
        assert!(
            lines.iter().all(|l| l.starts_with("> ") && l.len() > 2),
            "citado: {quoted:?}"
        );
    }

    /// `md::plain` une líneas de un mensaje con `\line`: al seleccionarlas
    /// el salto suave debe salir como `\r\n`, no como `\v`.
    #[test]
    fn selection_text_soft_line_break_becomes_crlf() {
        let hidden = hidden_view();
        let view = hidden.view;
        replace_from(
            view,
            0,
            &message_rtf(&Message { role: "user".into(), text: "uno\ndos".into(), auto: false, ..Default::default() }, "https://b.es/?q={q}", true),
            true,
        );
        let _ = send(view, EM_EXSETSEL, 0, &CHARRANGE { cpMin: 0, cpMax: -1 } as *const _ as isize);
        let (_range, text) = selection_text(view).expect("hay selección");
        assert!(clipboard_text(&text).contains("uno\r\ndos"), "texto: {text:?}");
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

    struct Hidden {
        parent: HWND,
        view: HWND,
    }
    impl Drop for Hidden {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.view);
                let _ = DestroyWindow(self.parent);
            }
        }
    }

    /// RichEdit oculto (sin mostrar ni dar el foco), listo para `replace_from`.
    /// La creación se serializa entre hilos: los `WM_CREATE` de varios
    /// `RICHEDIT50W` a la vez dejan controles con el texto insertado pero
    /// ilegible para `EM_STREAMOUT`/`EM_GETTEXTEX` (solo se ha visto al
    /// arrancar los seis tests de RichEdit a la vez).
    fn hidden_view() -> Hidden {
        static CREATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = CREATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        ensure_richedit();
        unsafe {
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10,
                None, None, instance(), None,
            )
            .expect("ventana oculta");
            let view = CreateWindowExW(
                WINDOW_EX_STYLE(0), w!("RICHEDIT50W"), w!(""),
                WINDOW_STYLE(WS_CHILD.0 | WS_VSCROLL.0 | (ES_MULTILINE | ES_READONLY) as u32),
                0, 0, 400, 200, parent, None, instance(), None,
            )
            .expect("RichEdit oculto");
            send(view, EM_AUTOURLDETECT, 0, 0);
            Hidden { parent, view }
        }
    }

    /// Texto del almacén (incluye la parte oculta de los campos).
    fn storage_text(view: HWND) -> String {
        let end = text_end(view);
        text_range(view, CHARRANGE { cpMin: 0, cpMax: end })
    }

    fn storage_range(view: HWND, needle: &str) -> CHARRANGE {
        let s = storage_text(view);
        let at = s.find(needle).unwrap_or_else(|| panic!("{needle:?} no está en {s:?}"));
        CHARRANGE {
            cpMin: s[..at].encode_utf16().count() as i32,
            cpMax: s[..at + needle.len()].encode_utf16().count() as i32,
        }
    }

    /// El destino leído del campo debe ser idéntico al calculado (con la
    /// codificación en porcentaje intacta) y seguro para abrir.
    #[test]
    fn field_destination_preserves_encoded_search_destinations() {
        let hidden = hidden_view();
        let view = hidden.view;
        let template = "https://b.es/?q={q}";
        for term in ["Visual Studio", "C#", "AT&T", "C++", "100 %", "café"] {
            let body = message_rtf(
                &Message { role: "assistant".into(), text: format!("**{term}**"), auto: false, ..Default::default() },
                template, true,
            );
            replace_from(view, 0, &body, true);
            let expected = links::search_destination(template, term);
            let got = field_destination(view, storage_range(view, term));
            assert_eq!(got.as_deref(), Some(expected.as_str()), "término {term:?}");
            assert!(got.as_deref().is_some_and(links::is_safe_http_url), "destino inseguro para {term:?}: {got:?}");
        }
        // URL suelta con %20 ya codificado: destino idéntico, sin recodificar.
        let body = message_rtf(
            &Message { role: "assistant".into(), text: "Mira https://ejemplo.es/a%20b".into(), auto: false, ..Default::default() },
            template, true,
        );
        replace_from(view, 0, &body, true);
        assert_eq!(
            field_destination(view, storage_range(view, "https://ejemplo.es/a%20b")).as_deref(),
            Some("https://ejemplo.es/a%20b")
        );
    }

    /// La selección devuelta es solo el texto visible, sin la parte oculta
    /// de los campos ni el U+200B de los enlaces con resultado igual al destino.
    #[test]
    fn selection_text_returns_only_visible_text() {
        let hidden = hidden_view();
        let view = hidden.view;
        let body = message_rtf(
            &Message {
                role: "assistant".into(),
                text: "El **coche** y `Rust`, https://ejemplo.es/x".into(),
                auto: false,
                ..Default::default()
            },
            "https://b.es/?q={q}",
            true,
        );
        replace_from(view, 0, &body, true);
        // Desde «El» (tras la etiqueta «Companion\r») hasta el final.
        let _ = send(view, EM_EXSETSEL, 0, &CHARRANGE { cpMin: 10, cpMax: -1 } as *const _ as isize);
        let (_range, text) = selection_text(view).expect("hay selección");
        assert_eq!(text.trim_end_matches(['\r', '\n']), "El coche y Rust, https://ejemplo.es/x");
    }

    /// RichEdit oculto (sin mostrar ni dar el foco) con el RTF real de una
    /// respuesta: el texto visible no lleva el destino, `field_destination`
    /// lo recupera, copiar no incluye la URL oculta y `replace_from` no
    /// mueve una selección previa al inicio de la respuesta en curso.
    #[test]
    fn hidden_richedit_keeps_hyperlink_destinations_and_selection() {
        let hidden = hidden_view();
        let view = hidden.view;
        let template = "https://b.es/?q={q}";
        let body = message_rtf(
            &Message { role: "assistant".into(), text: "El **coche** y https://ejemplo.es/x".into(), auto: false, ..Default::default() },
            template,
            true,
        );
        replace_from(view, 0, &body, true);
        let visible = {
            let end = text_end(view);
            let text = text_range(view, CHARRANGE { cpMin: 0, cpMax: end });
            assert_eq!(end, text.encode_utf16().count() as i32, "text_end debe ser la longitud en UTF-16");
            text
        };
        assert!(visible.contains("Companion"), "{visible:?}");
        // El almacén de texto incluye la parte oculta de cada campo: el
        // destino va como instrucción `HYPERLINK`, no como texto visible.
        assert!(visible.contains(r#"HYPERLINK "https://b.es/?q=coche"coche"#), "{visible:?}");
        assert!(visible.contains(r#"HYPERLINK "https://ejemplo.es/x"https://ejemplo.es/x"#), "{visible:?}");
        assert!(!visible.contains(r#"HYPERLINK "https://b.es/?q=coche" y"#), "{visible:?}");

        let utf16 = |s: &str, needle: &str| {
            let at = s.find(needle).unwrap_or_else(|| panic!("{needle:?} no está en {s:?}"));
            (s[..at].encode_utf16().count() as i32, s[..at + needle.len()].encode_utf16().count() as i32)
        };
        let (min, max) = utf16(&visible, "coche");
        assert_eq!(field_destination(view, CHARRANGE { cpMin: min, cpMax: max }).as_deref(), Some("https://b.es/?q=coche"));
        let (min, max) = utf16(&visible, "https://ejemplo.es/x");
        assert_eq!(field_destination(view, CHARRANGE { cpMin: min, cpMax: max }).as_deref(), Some("https://ejemplo.es/x"));

        // Copiar la palabra enlazada solo copia el texto visible: se
        // prueba el texto que se copiaría, sin tocar el portapapeles real.
        let (min, max) = utf16(&visible, "coche");
        let _ = send(view, EM_EXSETSEL, 0, &CHARRANGE { cpMin: min, cpMax: max } as *const _ as isize);
        let (_range, text) = selection_text(view).expect("hay selección");
        assert_eq!(clipboard_text(&text), "coche", "copiar no debe incluir la URL oculta");

        // Streaming: la selección anterior al inicio de la respuesta queda
        // donde estaba al repintar la parcial.
        replace_from(view, 0, &message_rtf(&Message { role: "user".into(), text: "pregunta".into(), auto: false, ..Default::default() }, template, true), true);
        let start = text_end(view);
        replace_from(view, start, &message_rtf(&Message { role: "assistant".into(), text: "El **coche**".into(), auto: false, ..Default::default() }, template, false), false);
        let _ = send(view, EM_EXSETSEL, 0, &CHARRANGE { cpMin: 0, cpMax: 2 } as *const _ as isize);
        replace_from(view, start, &message_rtf(&Message { role: "assistant".into(), text: "El **coche** y `Rust`".into(), auto: false, ..Default::default() }, template, false), false);
        let mut sel = CHARRANGE::default();
        let _ = send(view, EM_EXGETSEL, 0, &mut sel as *mut _ as isize);
        assert_eq!((sel.cpMin, sel.cpMax), (0, 2), "replace_from no debe mover la selección previa");
        assert!(text_end(view) > start);
    }

    /// Estrés en paralelo: la secuencia completa de los tests reales
    /// (`replace_from` + `text_range` + `field_destination` +
    /// `selection_text`) sobre ocho RichEdit distintos a la vez.
    #[test]
    fn parallel_richedit_full_sequence() {
        let mut handles = Vec::new();
        for _ in 0..8 {
            handles.push(std::thread::spawn(|| {
                let mut fails: Vec<String> = Vec::new();
                for i in 0..10 {
                    let hidden = hidden_view();
                    let view = hidden.view;
                    let body = message_rtf(
                        &Message { role: "assistant".into(), text: "El **coche** y https://ejemplo.es/x".into(), auto: false, ..Default::default() },
                        "https://b.es/?q={q}",
                        true,
                    );
                    replace_from(view, 0, &body, true);
                    let end = text_end(view);
                    if end <= 0 {
                        fails.push(format!("iter {i}: text_end={end}"));
                        continue;
                    }
                    let text = text_range(view, CHARRANGE { cpMin: 0, cpMax: end });
                    if !text.contains("coche") {
                        fails.push(format!("iter {i}: text_range sin coche (len {end}, text {text:?})"));
                        continue;
                    }
                    let at = text.find("coche").unwrap();
                    let range = CHARRANGE {
                        cpMin: text[..at].encode_utf16().count() as i32,
                        cpMax: text[..at + 5].encode_utf16().count() as i32,
                    };
                    if field_destination(view, range).as_deref() != Some("https://b.es/?q=coche") {
                        fails.push(format!("iter {i}: field_destination no da el destino"));
                    }
                    let _ = send(view, EM_EXSETSEL, 0, &CHARRANGE { cpMin: 0, cpMax: -1 } as *const _ as isize);
                    if selection_text(view).is_none() {
                        fails.push(format!("iter {i}: selection_text None tras EXSETSEL(0,-1)"));
                    }
                }
                fails
            }));
        }
        let mut all = Vec::new();
        for h in handles {
            all.extend(h.join().unwrap());
        }
        assert!(all.is_empty(), "fallos: {all:?}");
    }

    /// Vacía la cola de mensajes (pintados y notificaciones pendientes).
    fn drain_queue() {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                let _ = DispatchMessageW(&m);
            }
        }
    }

    /// Captura el área cliente en píxeles BGRA top-down, repitiendo hasta
    /// dos capturas idénticas (misma técnica que `settings::tests`).
    fn capture_bits(hwnd: HWND) -> (Vec<u8>, i32, i32) {
        unsafe {
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let info = crate::util::bitmap_info(w, h);
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0).expect("sección DIB del chat");
            let dc = CreateCompatibleDC(HDC::default());
            let old = SelectObject(dc, bmp);
            let mut bits = Vec::new();
            let mut previous: Option<Vec<u8>> = None;
            for _ in 0..5 {
                let _ = RedrawWindow(
                    hwnd,
                    None,
                    HRGN::default(),
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
                drain_queue();
                let ok = windows::Win32::Storage::Xps::PrintWindow(
                    hwnd,
                    dc,
                    windows::Win32::Storage::Xps::PW_CLIENTONLY,
                );
                assert!(ok.as_bool(), "PrintWindow del chat");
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
        let mut f = std::fs::File::create(path).expect("PNG del chat");
        let mut enc = png::Encoder::new(&mut f, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().expect("cabecera PNG del chat");
        wr.write_image_data(&bits).expect("datos PNG del chat");
    }

    fn msg(role: &str, text: &str, sources: Vec<crate::history::Source>) -> Message {
        Message { role: role.into(), text: text.into(), sources, ..Message::default() }
    }

    fn close_chat() {
        // `destroy_chat` vacía `CHAT` y destruye la ventana: sin él,
        // `open` reutilizaría el `hwnd` muerto de la captura anterior.
        destroy_chat();
        drain_queue();
    }

    /// Captura sintética reconocible: cuatro esquinas de colores
    /// distintos (rojo, verde, azul, amarillo en BGRA).
    fn synthetic_image(w: u32, h: u32) -> Image {
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let color = match (x * 2 >= w, y * 2 >= h) {
                    (false, false) => [0u8, 0, 255, 255],
                    (true, false) => [0, 255, 0, 255],
                    (false, true) => [255, 0, 0, 255],
                    (true, true) => [0, 255, 255, 255],
                };
                px.extend_from_slice(&color);
            }
        }
        Image { w, h, px }
    }

    /// Tras un cambio de idioma vía `config_changed`, `retext_buttons`
    /// debe relayoutear: cada botón mide al menos su texto nuevo, a
    /// 96/144/192 ppp y a ancho mínimo (360 lógicos).
    #[test]
    fn botones_relayoutean_al_cambiar_el_idioma() {
        use crate::i18n::{Key, LanguageCode};
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _ = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            });
        }
        let data_dir = std::env::temp_dir().join(format!("localcompanion-chat-retext-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&data_dir);
        std::env::set_var("LOCALCOMPANION_DATA", &data_dir);
        let write_lang = |lang: &str| {
            std::fs::write(data_dir.join("config.json"), format!(r#"{{"ui_language":"{lang}"}}"#)).unwrap();
        };
        let text_width = |text: &str, dpi: u32| -> i32 {
            unsafe {
                let dc = GetDC(None);
                if dc.0.is_null() { return 0; }
                let font = make_font(12, dpi, false);
                let mut t = wide(text);
                t.pop();
                let mut sz = SIZE { cx: 0, cy: 0 };
                let old = SelectObject(dc, font);
                let _ = GetTextExtentPoint32W(dc, &t, &mut sz);
                let _ = SelectObject(dc, old);
                let _ = DeleteObject(font);
                let _ = ReleaseDC(None, dc);
                sz.cx
            }
        };
        let assert_fit = |lang: LanguageCode, dpi: u32| {
            let (send, again, translate, save, save_as, copy) = with(|c| (c.send, c.again, c.translate_btn, c.save_btn, c.save_as_btn, c.copy_btn)).expect("chat abierto");
            let cases: [(HWND, Key, bool); 6] = [
                (send, Key::Send, false),
                (again, Key::NewCapture, false),
                (translate, Key::Translate, false),
                (save, Key::Save, true),
                (save_as, Key::SaveAs, true),
                (copy, Key::Copy, true),
            ];
            for (h, key, capture) in cases {
                let expected = crate::i18n::t(lang, key);
                assert_eq!(window_text(h), expected, "{lang:?} dpi {dpi}: texto de {key:?}");
                let mut r = RECT::default();
                unsafe { let _ = GetClientRect(h, &mut r); }
                let needed = if capture { capture_button_width(expected, dpi) } else { text_width(expected, dpi) };
                assert!(r.right - r.left >= needed, "{lang:?} dpi {dpi}: {key:?} ancho {} < texto {needed}", r.right - r.left);
            }
        };
        let simple_conv = || {
            let mut conv = Conversation::new();
            conv.ocr = Some("El precio es el mismo y no tienes que pagar por eso".into());
            conv.messages = vec![msg("user", "¿Qué es París?", Vec::new()), msg("assistant", "París es la capital de Francia.", Vec::new())];
            conv
        };
        for dpi in [96u32, 144, 192] {
            set_test_dpi(Some(dpi));
            write_lang("en");
            // Como en el arranque: el idioma del disco va al atómico.
            crate::i18n::set_from_config_value(&Config::load().ui_language);
            open(HWND::default(), simple_conv(), Arc::new(Shot::new(synthetic_image(480, 240))), None);
            let hwnd = with(|c| c.hwnd).expect("ventana de chat");
            unsafe { let _ = SetWindowPos(hwnd, None, -2000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE); }
            drain_queue();
            assert_fit(LanguageCode::En, dpi);
            write_lang("es");
            config_changed();
            drain_queue();
            assert_fit(LanguageCode::Es, dpi);
            write_lang("gl");
            config_changed();
            drain_queue();
            assert_fit(LanguageCode::Gl, dpi);
            close_chat();
        }
        // Ancho mínimo: 360 lógicos a 96 ppp.
        set_test_dpi(Some(96));
        write_lang("en");
        crate::i18n::set_from_config_value(&Config::load().ui_language);
        open(HWND::default(), simple_conv(), Arc::new(Shot::new(synthetic_image(480, 240))), None);
        let hwnd = with(|c| c.hwnd).expect("ventana de chat de ancho mínimo");
        unsafe { let _ = SetWindowPos(hwnd, None, -2000, -2000, scale(360, 96), scale(420, 96), SWP_NOZORDER | SWP_NOACTIVATE); }
        drain_queue();
        assert_fit(LanguageCode::En, 96);
        write_lang("es");
        config_changed();
        drain_queue();
        assert_fit(LanguageCode::Es, 96);
        write_lang("gl");
        config_changed();
        drain_queue();
        assert_fit(LanguageCode::Gl, 96);
        close_chat();
        set_test_dpi(None);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[ignore = "genera PNG de las capturas de interfaz en target/ui"]
    #[test]
    fn chat_screenshots() {
        use crate::history::Source;
        // Datos ficticios y temporales: nunca la carpeta real del usuario.
        // La clase solo se registra en `main()`: aquí, una vez, como allí.
        unsafe {
            let _ = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            });
        }
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let data_dir = std::env::temp_dir().join(format!("localcompanion-chat-screenshots-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&data_dir);
        std::env::set_var("LOCALCOMPANION_DATA", &data_dir);
        let assert_buttons = |lang_code: crate::i18n::LanguageCode| {
            let (send, again, translate, save, save_as, copy) =
                with(|c| (c.send, c.again, c.translate_btn, c.save_btn, c.save_as_btn, c.copy_btn)).expect("chat abierto");
            for (h, key) in [
                (send, crate::i18n::Key::Send),
                (again, crate::i18n::Key::NewCapture),
                (translate, crate::i18n::Key::Translate),
                (save, crate::i18n::Key::Save),
                (save_as, crate::i18n::Key::SaveAs),
                (copy, crate::i18n::Key::Copy),
            ] {
                assert_eq!(window_text(h), crate::i18n::t(lang_code, key), "{lang_code:?}: botón {key:?}");
            }
        };
        for lang in ["es", "en", "gl"] {
            crate::i18n::set_from_config_value(lang);
            let lang_code = match lang {
                "en" => crate::i18n::LanguageCode::En,
                "gl" => crate::i18n::LanguageCode::Gl,
                _ => crate::i18n::LanguageCode::Es,
            };
            // Datos de demostración en el idioma de la carpeta; en (c)
            // el OCR va en otro idioma para que aparezca «Traducir».
            let (ocr_main, user_cita, asst_cita, user_sinver, asst_sinver, user_ocr, asst_ocr, ocr_other) = match lang_code {
                crate::i18n::LanguageCode::En => (
                    "The price is the same and you do not have to pay for it",
                    "What is Paris?",
                    "Paris is the capital of France[1].",
                    "Are you sure that is true?",
                    "Probably this is it[?].",
                    "What does it say?",
                    "It is a text in Spanish.",
                    "El precio es el mismo y no tienes que pagar por eso, porque la entrega y el servicio no están incluidos",
                ),
                crate::i18n::LanguageCode::Gl => (
                    "O prezo é o mesmo e non tes que pagar por iso",
                    "Que é París?",
                    "París é a capital de Francia[1].",
                    "Seguro que é verdade?",
                    "Probablemente é isto[?].",
                    "Que pon?",
                    "É un texto en inglés.",
                    "The price is not the same and you have to pay for it, because the delivery and the service are not included",
                ),
                _ => (
                    "El precio es el mismo y no tienes que pagar por eso",
                    "¿Qué es París?",
                    "París es la capital de Francia[1].",
                    "¿Seguro que es verdad?",
                    "Probablemente es esto[?].",
                    "¿Qué pone?",
                    "Es un texto en inglés.",
                    "The price is not the same and you have to pay for it, because the delivery and the service are not included",
                ),
            };
            let dir = std::path::Path::new("target/ui").join(lang);
            for (name, dpi) in [("96", 96u32), ("144", 144), ("192", 192)] {
            // (a) Cita válida: el número se pinta como superíndice.
            let mut conv = Conversation::new();
            conv.ocr = Some(ocr_main.into());
            conv.messages = vec![
                msg("user", user_cita, Vec::new()),
                msg(
                    "assistant",
                    asst_cita,
                    vec![Source { number: 1, title: format!("{user_cita} — ejemplo"), url: "https://ejemplo.test/paris".into() }],
                ),
            ];
            set_test_dpi(Some(dpi));
            open(HWND::default(), conv, Arc::new(Shot::new(synthetic_image(480, 240))), None);
            let hwnd = with(|c| c.hwnd).expect("ventana de chat con cita");
            unsafe {
                let _ = SetWindowPos(hwnd, None, -2000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            drain_queue();
            assert_buttons(lang_code);
            capture_png(hwnd, &dir.join(format!("chat-cita-{name}dpi.png")));
            close_chat();

            // (b) «[?]» sin fuentes válidas: «Sin verificar».
            let mut conv = Conversation::new();
            conv.ocr = Some(ocr_main.into());
            conv.messages = vec![
                msg("user", user_sinver, Vec::new()),
                msg("assistant", asst_sinver, Vec::new()),
            ];
            set_test_dpi(Some(dpi));
            open(HWND::default(), conv, Arc::new(Shot::new(synthetic_image(240, 480))), None);
            let hwnd = with(|c| c.hwnd).expect("ventana de chat sin verificar");
            unsafe {
                let _ = SetWindowPos(hwnd, None, -2000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            drain_queue();
            assert_buttons(lang_code);
            capture_png(hwnd, &dir.join(format!("chat-sinverificar-{name}dpi.png")));
            close_chat();

            // (c) OCR en inglés claro: aparece el botón «Traducir».
            let mut conv = Conversation::new();
            conv.ocr = Some(ocr_other.into());
            conv.messages = vec![
                msg("user", user_ocr, Vec::new()),
                msg("assistant", asst_ocr, Vec::new()),
            ];
            set_test_dpi(Some(dpi));
            open(HWND::default(), conv, Arc::new(Shot::new(synthetic_image(480, 240))), None);
            let hwnd = with(|c| c.hwnd).expect("ventana de chat con botón Traducir");
            unsafe {
                let _ = SetWindowPos(hwnd, None, -2000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            drain_queue();
            assert_buttons(lang_code);
            capture_png(hwnd, &dir.join(format!("chat-traducir-{name}dpi.png")));
            close_chat();
        }
        // Ancho mínimo (360 lógicos a 96 ppp): los botones medidos caben.
        set_test_dpi(Some(96));
        let mut conv = Conversation::new();
        conv.ocr = Some(ocr_main.into());
        conv.messages = vec![
            msg("user", user_cita, Vec::new()),
            msg("assistant", asst_cita.trim_end_matches("[1]"), Vec::new()),
        ];
        open(HWND::default(), conv, Arc::new(Shot::new(synthetic_image(480, 240))), None);
        let hwnd = with(|c| c.hwnd).expect("ventana de chat de ancho mínimo");
        unsafe {
            let _ = SetWindowPos(hwnd, None, -2000, -2000, scale(360, 96), scale(420, 96), SWP_NOZORDER | SWP_NOACTIVATE);
        }
        drain_queue();
        assert_buttons(lang_code);
        capture_png(hwnd, &dir.join("chat-minimo-96dpi.png"));
        close_chat();
        }
        set_test_dpi(None);
        let _ = std::fs::remove_dir_all(&data_dir);
    }
}
