use crate::{config::Config, hotkey, llm, theme, util::*};
use std::{cell::{Cell, RefCell}, collections::HashMap, sync::atomic::{AtomicBool, Ordering}};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{Controls::*, HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass}, WindowsAndMessaging::*},
    },
};

pub const CLASS: PCWSTR = w!("LocalCompanionSettings");
const CARD_CLASS: PCWSTR = w!("LocalCompanionVisionCard");
const ID_RELOAD: usize = 20;
const ID_CHECK: usize = 21;
const ID_NAV_MODELO: usize = 30;
const ID_NAV_CAPTURA: usize = 31;
const ID_NAV_BUSQUEDA: usize = 32;
const ID_VISION_ON: usize = 22;
const ID_WEB_ON: usize = 23;
const SECTION_MODELO: usize = 0;
const SECTION_CAPTURA: usize = 1;
const SECTION_BUSQUEDA: usize = 2;

static CARD_REGISTERED: AtomicBool = AtomicBool::new(false);
static SETTINGS_REGISTERED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
struct Ui {
    hwnd: HWND,
    owner: HWND,
    endpoint: HWND,
    key: HWND,
    model: HWND,
    hotkey: HWND,
    vision_on: HWND,
    check: HWND,
    web_on: HWND,
    tavily_key: HWND,
    firecrawl_url: HWND,
    firecrawl_key: HWND,
    camofox_url: HWND,
    camofox_key: HWND,
    note: HWND,
    card: HWND,
    font: HFONT,
    small: HFONT,
    bold: HFONT,
    nav: [HWND; 3],
    vision_state: bool,
    web_state: bool,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    /// Visión declarada por el servidor, guardada al cargar la lista
    /// (`endpoint|modelo` -> lo que dice `/v1/models`).
    static DECLARED: RefCell<HashMap<String, Option<bool>>> = RefCell::new(HashMap::new());
    /// Controles de cada sección, para mostrar solo una a la vez.
    static SECTIONS: RefCell<[Vec<HWND>; 3]> = const { RefCell::new([Vec::new(), Vec::new(), Vec::new()]) };
    static CURRENT: Cell<usize> = const { Cell::new(SECTION_MODELO) };
    static CHECKING: Cell<bool> = const { Cell::new(false) };
}

fn ui() -> Option<Ui> {
    UI.with_borrow(|u| *u)
}

pub fn window() -> HWND {
    ui().map(|u| u.hwnd).unwrap_or_default()
}

pub fn declared_vision(endpoint: &str, model: &str) -> Option<bool> {
    DECLARED.with_borrow(|d| d.get(&format!("{}|{}", endpoint.trim(), model.trim())).copied().flatten())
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
        let corner: i32 = 2; // DWMWCP_ROUND
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            size_of::<i32>() as u32,
        );
    }
}

fn register_settings() {
    if SETTINGS_REGISTERED.swap(true, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(std::ptr::null_mut()),
            lpszClassName: CLASS,
            ..Default::default()
        });
    }
}

fn register_card() {
    if CARD_REGISTERED.swap(true, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(card_proc),
            hInstance: instance(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CARD_CLASS,
            ..Default::default()
        });
    }
}

extern "system" fn field_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        if msg == WM_PAINT {
            let r = DefSubclassProc(h, msg, wp, lp);
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            let focused = GetFocus().0 == h.0;
            let dc = GetDC(h);
            let color = if focused { theme::ACCENT } else { theme::BORDER };
            let (b, p) = (CreateSolidBrush(color), CreatePen(PS_SOLID, 1, color));
            let (ob, op) = (SelectObject(dc, b), SelectObject(dc, p));
            let _ = RoundRect(dc, rc.left, rc.top, rc.right, rc.bottom, 6, 6);
            SelectObject(dc, ob);
            SelectObject(dc, op);
            let _ = DeleteObject(b);
            let _ = DeleteObject(p);
            let _ = ReleaseDC(h, dc);
            return r;
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisionUi {
    Yes,
    No,
    Unknown,
    Checking,
}

impl VisionUi {
    fn title(self) -> &'static str {
        match self {
            Self::Yes => "Tiene visión",
            Self::No => "Sin visión",
            Self::Unknown => "Visión sin confirmar",
            Self::Checking => "Comprobando…",
        }
    }
    fn subtitle(self) -> &'static str {
        match self {
            Self::Yes => "Se enviará la imagen de la captura.",
            Self::No => "Se leerá el texto de la captura con OCR.",
            Self::Unknown => "Pulsa Comprobar para saberlo.",
            Self::Checking => "Consultando al modelo…",
        }
    }
    fn color(self) -> COLORREF {
        match self {
            Self::Yes => theme::SUCCESS,
            Self::No => theme::DANGER,
            Self::Unknown | Self::Checking => theme::WARN,
        }
    }
    fn bg(self) -> COLORREF {
        match self {
            Self::Yes => theme::VISION_YES_BG,
            Self::No => theme::VISION_NO_BG,
            _ => theme::VISION_UNKNOWN_BG,
        }
    }
    fn glyph(self) -> char {
        match self {
            Self::Yes => '\u{e73a}',
            Self::No => '\u{e8b1}',
            Self::Unknown => '\u{e78b}',
            Self::Checking => '\u{e838}',
        }
    }
}

fn vision_state(u: &Ui) -> (VisionUi, Option<&'static str>) {
    if CHECKING.get() {
        return (VisionUi::Checking, None);
    }
    let key = format!("{}|{}", window_text(u.endpoint).trim(), window_text(u.model).trim());
    if let Some(checked) = Config::load().vision_checked.get(&key) {
        return if *checked { (VisionUi::Yes, Some("Comprobado")) } else { (VisionUi::No, Some("Comprobado")) };
    }
    if let Some(Some(declared)) = DECLARED.with_borrow(|d| d.get(&key).copied()) {
        return if declared { (VisionUi::Yes, Some("Declarado por el servidor")) } else { (VisionUi::No, Some("Declarado por el servidor")) };
    }
    (VisionUi::Unknown, None)
}

extern "system" fn card_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_PAINT {
            let Some(u) = ui() else {
                return DefWindowProcW(h, msg, wp, lp);
            };
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            let (state, origin) = vision_state(&u);
            let dpi = GetDpiForWindow(h);
            let s = |v| scale(v, dpi);
            theme::round_rect_bordered(dc, &rc, state.bg(), state.color(), s(10));
            let circle = RECT { left: rc.left + s(12), top: rc.top + s(10), right: rc.left + s(38), bottom: rc.top + s(36) };
            theme::round_rect_fill(dc, &circle, state.color(), s(13));
            let ifont = theme::icon_font(dpi);
            theme::glyph(dc, ifont, state.glyph(), &circle, COLORREF(0xffffff));
            let _ = DeleteObject(ifont);
            let tr = RECT { left: rc.left + s(50), top: rc.top + s(8), right: rc.right - s(12), bottom: rc.top + s(28) };
            theme::text(dc, u.bold, state.title(), &tr, theme::FG, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            let sr = RECT { left: rc.left + s(50), top: rc.top + s(30), right: rc.right - s(12), bottom: rc.bottom - s(8) };
            theme::text(dc, u.small, state.subtitle(), &sr, theme::MUTED, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            if let Some(o) = origin {
                let or = RECT { left: rc.left + s(50), top: rc.top + s(48), right: rc.right - s(12), bottom: rc.bottom - s(4) };
                theme::text(dc, u.small, o, &or, theme::MUTED, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            }
            let _ = EndPaint(h, &ps);
            return LRESULT(1);
        }
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}

fn update_vision_status() {
    if let Some(u) = ui() {
        let (state, _) = vision_state(&u);
        set_text(u.card, state.title());
        unsafe {
            let _ = InvalidateRect(u.card, None, true);
        }
    }
}

fn show_section(idx: usize) {
    CURRENT.set(idx);
    SECTIONS.with_borrow(|secs| {
        for (i, controls) in secs.iter().enumerate() {
            let show = i == idx;
            for h in controls {
                if h.0.is_null() {
                    continue;
                }
                unsafe {
                    let _ = ShowWindow(*h, if show { SW_SHOW } else { SW_HIDE });
                    let _ = EnableWindow(*h, show);
                }
            }
        }
    });
    if let Some(u) = ui() {
        unsafe {
            for h in u.nav {
                let _ = InvalidateRect(h, None, true);
            }
        }
    }
}

pub fn open(owner: HWND) {
    open_impl(owner, None, false);
}

fn open_impl(owner: HWND, force_dpi: Option<u32>, offscreen: bool) {
    unsafe {
        if !offscreen {
            if let Some(u) = ui() {
                let _ = SetForegroundWindow(u.hwnd);
                return;
            }
        }
        register_settings();
        register_card();
        let dpi = force_dpi.unwrap_or_else(system_dpi);
        let s = |v| scale(v, dpi);
        let style = WS_CAPTION | WS_SYSMENU;
        let mut r = RECT { left: 0, top: 0, right: s(720), bottom: s(540) };
        let _ = AdjustWindowRect(&mut r, style, false);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let (x, y) = if offscreen {
            (-s(2000), -s(2000))
        } else {
            ((GetSystemMetrics(SM_CXSCREEN) - w) / 2, (GetSystemMetrics(SM_CYSCREEN) - h) / 2)
        };
        let ex = if offscreen { WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW } else { WS_EX_CONTROLPARENT };
        let Ok(hwnd) = CreateWindowExW(ex, CLASS, w!("Ajustes de LocalCompanion"), style, x, y, w, h, None, None, instance(), None) else {
            return;
        };
        apply_dark(hwnd);
        send(hwnd, WM_SETICON, ICON_SMALL as usize, icon(s(16)).0 as isize);
        let font = make_font(13, GetDpiForWindow(hwnd), false);
        let small = make_font(12, dpi, false);
        let bold = make_font(13, dpi, true);
        let child = |class: PCWSTR, text: &str, style: u32, ex: u32, id: usize, x: i32, y: i32, w: i32, h: i32| {
            let t = wide(text);
            let c = CreateWindowExW(WINDOW_EX_STYLE(ex), class, PCWSTR(t.as_ptr()), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), s(x), s(y), s(w), s(h), hwnd, HMENU(id as *mut _), instance(), None).unwrap_or_default();
            send(c, WM_SETFONT, font.0 as usize, 1);
            c
        };
        let cfg = Config::load();
        let tab = WS_TABSTOP.0;
        // Navegación lateral.
        let nav = [
            child(w!("BUTTON"), "Modelo", tab | BS_OWNERDRAW as u32, 0, ID_NAV_MODELO, 12, 16, 156, 40),
            child(w!("BUTTON"), "Captura", tab | BS_OWNERDRAW as u32, 0, ID_NAV_CAPTURA, 12, 64, 156, 40),
            child(w!("BUTTON"), "Búsqueda web", tab | BS_OWNERDRAW as u32, 0, ID_NAV_BUSQUEDA, 12, 112, 156, 40),
        ];
        let mut secs: [Vec<HWND>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        // Sección Modelo.
        let m = &mut secs[SECTION_MODELO];
        m.push(child(w!("STATIC"), "Modelo", 0, 0, 0, 200, 16, 400, 24));
        m.push(child(w!("STATIC"), "Endpoint y modelo de tu servidor compatible con OpenAI.", 0, 0, 0, 200, 42, 500, 20));
        m.push(child(w!("STATIC"), "Endpoint (termina en /v1)", 0, 0, 0, 200, 76, 500, 20));
        let endpoint = child(w!("EDIT"), &cfg.endpoint, tab | ES_AUTOHSCROLL as u32, 0, 0, 200, 98, 500, 28);
        m.push(endpoint);
        m.push(child(w!("STATIC"), "API key (se guarda cifrada; vacía si no hace falta)", 0, 0, 0, 200, 134, 500, 20));
        let key = child(w!("EDIT"), &cfg.api_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, 0, 200, 156, 500, 28);
        m.push(key);
        m.push(child(w!("STATIC"), "Modelo", 0, 0, 0, 200, 192, 500, 20));
        let model = child(w!("COMBOBOX"), "", tab | WS_VSCROLL.0 | (CBS_DROPDOWN | CBS_AUTOHSCROLL) as u32, 0, 0, 200, 214, 300, 240);
        m.push(model);
        let _ = SetWindowTheme(model, w!("DarkMode_Explorer"), None);
        set_text(model, &cfg.model);
        let reload_b = child(w!("BUTTON"), "Actualizar lista", tab | BS_OWNERDRAW as u32, 0, ID_RELOAD, 512, 214, 92, 28);
        m.push(reload_b);
        let check = child(w!("BUTTON"), "Comprobar", tab | BS_OWNERDRAW as u32, 0, ID_CHECK, 612, 214, 88, 28);
        m.push(check);
        // Tarjeta de visión: dibujo propio, con el botón «Comprobar» encima.
        let t = wide("");
        let card = CreateWindowExW(WINDOW_EX_STYLE(0), CARD_CLASS, PCWSTR(t.as_ptr()), WS_CHILD | WS_VISIBLE, s(200), s(254), s(500), s(92), hwnd, None, instance(), None).unwrap_or_default();
        m.push(card);
        let vision_on = child(w!("BUTTON"), "Enviar la imagen si el modelo la admite (si no, usar OCR)", tab | BS_OWNERDRAW as u32, 0, ID_VISION_ON, 200, 358, 500, 28);
        m.push(vision_on);
        // Sección Captura.
        let c = &mut secs[SECTION_CAPTURA];
        c.push(child(w!("STATIC"), "Captura", 0, 0, 0, 200, 16, 400, 24));
        c.push(child(w!("STATIC"), "Atajo para seleccionar una zona de la pantalla.", 0, 0, 0, 200, 42, 500, 20));
        c.push(child(w!("STATIC"), "Atajo de teclado", 0, 0, 0, 200, 76, 500, 20));
        let hot = child(w!("EDIT"), &cfg.hotkey, tab | ES_AUTOHSCROLL as u32, 0, 0, 200, 98, 500, 28);
        c.push(hot);
        c.push(child(w!("STATIC"), "Ejemplo: Ctrl+Shift+Space. Deja el campo vacío para no usar atajo.", 0, 0, 0, 200, 136, 500, 20));
        // Sección Búsqueda web.
        let b = &mut secs[SECTION_BUSQUEDA];
        b.push(child(w!("STATIC"), "Búsqueda web", 0, 0, 0, 200, 16, 400, 24));
        b.push(child(w!("STATIC"), "Permite al modelo buscar en la web con la herramienta buscar_web.", 0, 0, 0, 200, 42, 500, 20));
        let web_on = child(w!("BUTTON"), "Búsqueda web (Tavily, Firecrawl o Camofox)", tab | BS_OWNERDRAW as u32, 0, ID_WEB_ON, 200, 76, 500, 28);
        b.push(web_on);
        b.push(child(w!("STATIC"), "Clave de Tavily (se guarda cifrada; vacía si no se usa)", 0, 0, 0, 200, 120, 500, 20));
        let tavily_key = child(w!("EDIT"), &cfg.tavily_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, 0, 200, 142, 500, 28);
        b.push(tavily_key);
        b.push(child(w!("STATIC"), "URL de Firecrawl", 0, 0, 0, 200, 180, 240, 20));
        b.push(child(w!("STATIC"), "Clave de Firecrawl", 0, 0, 0, 452, 180, 248, 20));
        let firecrawl_url = child(w!("EDIT"), &cfg.firecrawl_url, tab | ES_AUTOHSCROLL as u32, 0, 0, 200, 202, 240, 28);
        b.push(firecrawl_url);
        let firecrawl_key = child(w!("EDIT"), &cfg.firecrawl_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, 0, 452, 202, 248, 28);
        b.push(firecrawl_key);
        b.push(child(w!("STATIC"), "URL de Camofox", 0, 0, 0, 200, 240, 240, 20));
        b.push(child(w!("STATIC"), "Clave de Camofox", 0, 0, 0, 452, 240, 248, 20));
        let camofox_url = child(w!("EDIT"), &cfg.camofox_url, tab | ES_AUTOHSCROLL as u32, 0, 0, 200, 262, 240, 28);
        b.push(camofox_url);
        let camofox_key = child(w!("EDIT"), &cfg.camofox_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, 0, 452, 262, 248, 28);
        b.push(camofox_key);
        let note = child(w!("STATIC"), "", 0, 0, 0, 200, 420, 500, 40);
        let save_b = child(w!("BUTTON"), "Guardar", tab | (BS_OWNERDRAW as u32) | (BS_DEFPUSHBUTTON as u32), 0, IDOK.0 as usize, 522, 492, 84, 30);
        let cancel_b = child(w!("BUTTON"), "Cancelar", tab | BS_OWNERDRAW as u32, 0, IDCANCEL.0 as usize, 612, 492, 88, 30);
        for h in [endpoint, key, hot, tavily_key, firecrawl_url, firecrawl_key, camofox_url, camofox_key] {
            let _ = SetWindowSubclass(h, Some(field_proc), 1, 0);
        }
        UI.set(Some(Ui {
            hwnd, owner, endpoint, key, model, hotkey: hot, vision_on, check, web_on,
            tavily_key, firecrawl_url, firecrawl_key, camofox_url, camofox_key, note, card,
            font, small, bold, nav, vision_state: cfg.use_vision, web_state: cfg.web_search,
        }));
        SECTIONS.set(secs);
        CURRENT.set(SECTION_MODELO);
        show_section(SECTION_MODELO);
        let _ = ShowWindow(hwnd, if offscreen { SW_SHOWNOACTIVATE } else { SW_SHOW });
        if !offscreen {
            let _ = SetForegroundWindow(hwnd);
        }
        update_vision_status();
        if !offscreen {
            reload(false);
        }
        let _ = (save_b, cancel_b);
    }
}

fn read(u: &Ui) -> Result<Config, (&'static str, usize)> {
    let mut c = Config::load();
    c.endpoint = window_text(u.endpoint).trim().into();
    c.model = window_text(u.model).trim().into();
    c.hotkey = window_text(u.hotkey).trim().into();
    c.use_vision = u.vision_state;
    c.web_search = u.web_state;
    c.firecrawl_url = window_text(u.firecrawl_url).trim().into();
    c.camofox_url = window_text(u.camofox_url).trim().into();
    if !c.set_api_key(window_text(u.key).trim()) {
        return Err(("Windows no ha podido cifrar la API key; no se ha guardado nada.", SECTION_MODELO));
    }
    if !c.set_tavily_key(window_text(u.tavily_key).trim())
        || !c.set_firecrawl_key(window_text(u.firecrawl_key).trim())
        || !c.set_camofox_key(window_text(u.camofox_key).trim())
    {
        return Err(("Windows no ha podido cifrar una clave de búsqueda; no se ha guardado nada.", SECTION_BUSQUEDA));
    }
    Ok(c)
}

fn save(u: Ui) {
    let cfg = match read(&u) {
        Ok(c) => c,
        Err((msg, sec)) => {
            set_text(u.note, msg);
            show_section(sec);
            return;
        }
    };
    if cfg.web_search && !cfg.any_search_provider() {
        set_text(u.note, "La búsqueda web está activada pero no hay ningún proveedor configurado: pon una clave de Tavily, una clave o URL propia de Firecrawl, o una URL de Camofox.");
        show_section(SECTION_BUSQUEDA);
        return;
    }
    if !cfg.hotkey.is_empty() && hotkey::parse(&cfg.hotkey).is_none() {
        set_text(u.note, "Atajo no válido. Ejemplo: Ctrl+Shift+Space");
        show_section(SECTION_CAPTURA);
        return;
    }
    if let Err(e) = cfg.save() {
        set_text(u.note, &format!("No se ha podido guardar: {e}"));
        return;
    }
    unsafe {
        let _ = PostMessageW(u.owner, WM_APP_CONFIG, WPARAM(0), LPARAM(0));
        let _ = DestroyWindow(u.hwnd);
    }
}

fn reload(announce: bool) {
    let Some(u) = ui() else { return };
    let Ok(cfg) = read(&u) else { return };
    if announce {
        set_text(u.note, "Consultando modelos…");
    }
    let target = u.hwnd.0 as isize;
    std::thread::spawn(move || unsafe {
        let p = Box::into_raw(Box::new(llm::list_models_with_vision(&cfg)));
        if PostMessageW(HWND(target as *mut _), WM_APP_MODELS, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    });
}

fn selected_model_text(h: HWND) -> String {
    let idx = send(h, CB_GETCURSEL, 0, 0);
    if idx < 0 {
        return window_text(h);
    }
    let len = send(h, CB_GETLBTEXTLEN, idx as usize, 0);
    if len < 0 {
        return window_text(h);
    }
    let mut buf = vec![0u16; len as usize + 1];
    send(h, CB_GETLBTEXT, idx as usize, buf.as_mut_ptr() as isize);
    String::from_utf16_lossy(&buf[..len as usize])
}

struct VisionProbe {
    endpoint: String,
    model: String,
    outcome: llm::VisionCheck,
}

fn start_vision_check(u: Ui) {
    unsafe {
        if !IsWindowEnabled(u.check).as_bool() || CHECKING.get() {
            return;
        }
    }
    let Ok(cfg) = read(&u) else { return };
    if cfg.model.trim().is_empty() || cfg.endpoint.trim().is_empty() {
        set_text(u.note, "Escribe el endpoint y el modelo antes de comprobar la visión.");
        return;
    }
    CHECKING.set(true);
    update_vision_status();
    unsafe {
        let _ = EnableWindow(u.check, false);
    }
    let target = u.hwnd.0 as isize;
    let (endpoint, model) = (cfg.endpoint.clone(), cfg.model.clone());
    std::thread::spawn(move || unsafe {
        let probe = VisionProbe { endpoint, model, outcome: llm::probe_vision(&cfg) };
        let p = Box::into_raw(Box::new(probe));
        if PostMessageW(HWND(target as *mut _), WM_APP_VISION, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    });
}

fn draw_toggle(d: &DRAWITEMSTRUCT, on: bool) {
    unsafe {
        let dpi = GetDpiForWindow(d.hwndItem);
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

fn draw_button(d: &DRAWITEMSTRUCT) {
    unsafe {
        let dpi = GetDpiForWindow(d.hwndItem);
        let s = |v| scale(v, dpi);
        let id = d.CtlID as usize;
        if id == ID_VISION_ON || id == ID_WEB_ON {
            let on = if let Some(u) = ui() { if id == ID_VISION_ON { u.vision_state } else { u.web_state } } else { false };
            draw_toggle(d, on);
            return;
        }
        let primary = id == IDOK.0 as usize;
        let active = theme::item_active(d);
        let disabled = theme::item_disabled(d);
        let (back, border) = if primary {
            (
                if disabled {
                    theme::DISABLED
                } else if d.itemState.0 & ODS_SELECTED.0 != 0 {
                    theme::ACCENT_PRESSED
                } else if d.itemState.0 & ODS_HOTLIGHT.0 != 0 {
                    theme::ACCENT_HOVER
                } else {
                    theme::ACCENT
                },
                theme::ACCENT,
            )
        } else if (ID_NAV_MODELO..=ID_NAV_BUSQUEDA).contains(&id) {
            (if CURRENT.get() == id - ID_NAV_MODELO || active { theme::SELECTED } else { theme::PANEL }, theme::PANEL)
        } else if active {
            (theme::SELECTED, theme::BORDER)
        } else {
            (theme::PANEL, theme::BORDER)
        };
        theme::round_rect_bordered(d.hDC, &d.rcItem, back, border, s(8));
        let ifont = theme::icon_font(dpi);
        let glyph = match id {
            x if x == ID_NAV_MODELO => '\u{e774}',
            x if x == ID_NAV_CAPTURA => '\u{e722}',
            x if x == ID_NAV_BUSQUEDA => '\u{e72e}',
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
            let icon_r = RECT { left: d.rcItem.left + s(8), top: d.rcItem.top, right: d.rcItem.left + s(24), bottom: d.rcItem.bottom };
            theme::glyph(d.hDC, ifont, glyph, &icon_r, if disabled { theme::DISABLED } else { theme::FG });
            let tr = RECT { left: d.rcItem.left + s(24), top: d.rcItem.top, right: d.rcItem.right - s(8), bottom: d.rcItem.bottom };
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

pub extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_APP_MODELS => {
                let r = *Box::from_raw(lp.0 as *mut Result<Vec<llm::ModelInfo>, String>);
                let Some(u) = ui() else { return LRESULT(0) };
                match r {
                    Ok(list) => {
                        let current = window_text(u.model);
                        send(u.model, CB_RESETCONTENT, 0, 0);
                        for m in &list {
                            send(u.model, CB_ADDSTRING, 0, wide(&m.id).as_ptr() as isize);
                        }
                        set_text(u.model, &current);
                        let endpoint = window_text(u.endpoint).trim().to_string();
                        DECLARED.with_borrow_mut(|d| {
                            for m in &list {
                                for name in std::iter::once(&m.id).chain(&m.aliases) {
                                    d.insert(format!("{endpoint}|{name}"), m.vision);
                                }
                            }
                        });
                        llm::cache_declared_vision(&endpoint, &Config::load().vision_checked, &list);
                        set_text(u.note, &format!("Conectado: {} modelos disponibles.", list.len()));
                        update_vision_status();
                    }
                    Err(e) => set_text(u.note, &format!("No se ha podido leer la lista de modelos: {e}")),
                }
                return LRESULT(0);
            }
            WM_APP_VISION => {
                let probe = *Box::from_raw(lp.0 as *mut VisionProbe);
                let Some(u) = ui() else { return LRESULT(0) };
                CHECKING.set(false);
                let _ = EnableWindow(u.check, true);
                if window_text(u.endpoint).trim() != probe.endpoint || window_text(u.model).trim() != probe.model {
                    update_vision_status();
                    return LRESULT(0);
                }
                match probe.outcome {
                    llm::VisionCheck::Error(e) => {
                        set_text(u.note, &e);
                        update_vision_status();
                    }
                    llm::VisionCheck::Yes | llm::VisionCheck::No => {
                        let yes = matches!(probe.outcome, llm::VisionCheck::Yes);
                        let mut disk = Config::load();
                        disk.vision_checked.insert(format!("{}|{}", probe.endpoint, probe.model), yes);
                        if disk.save().is_ok() {
                            llm::vision_set(&format!("{}|{}", probe.endpoint, probe.model), yes);
                        } else {
                            set_text(u.note, "La comprobación no se ha podido guardar; el estado queda sin confirmar.");
                        }
                        update_vision_status();
                    }
                }
                return LRESULT(0);
            }
            WM_DRAWITEM => {
                draw_button(&*(lp.0 as *const DRAWITEMSTRUCT));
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
                // Fondo oscuro igual que el del padre: con COLOR_WINDOW las
                // etiquetas salían con fondo claro sobre el tema oscuro.
                let dc = HDC(wp.0 as *mut _);
                SetTextColor(dc, theme::FG);
                SetBkColor(dc, theme::BG);
                SetDCBrushColor(dc, theme::BG);
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN => {
                let dc = HDC(wp.0 as *mut _);
                SetTextColor(dc, theme::FG);
                SetBkColor(dc, theme::FIELD);
                SetDCBrushColor(dc, theme::FIELD);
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
                let dpi = GetDpiForWindow(hwnd);
                let sidebar = RECT { left: 0, top: 0, right: scale(180, dpi), bottom: r.bottom };
                theme::fill_rect_color(dc, &sidebar, theme::PANEL);
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                if wp.0 as u16 == VK_ESCAPE.0 {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                if wp.0 as u16 == VK_RETURN.0 {
                    if let Some(u) = ui() {
                        save(u);
                    }
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_COMMAND => {
                let Some(u) = ui() else { return LRESULT(0) };
                let (notify, id) = ((wp.0 >> 16) as u32, wp.0 & 0xffff);
                if notify == BN_CLICKED {
                    match id {
                        x if x == ID_RELOAD => reload(true),
                        x if x == ID_CHECK => start_vision_check(u),
                        x if x == IDOK.0 as usize => save(u),
                        x if x == IDCANCEL.0 as usize => {
                            let _ = DestroyWindow(hwnd);
                        }
                        x if x == ID_NAV_MODELO => show_section(SECTION_MODELO),
                        x if x == ID_NAV_CAPTURA => show_section(SECTION_CAPTURA),
                        x if x == ID_NAV_BUSQUEDA => show_section(SECTION_BUSQUEDA),
                        x if x == ID_VISION_ON => {
                            UI.with_borrow_mut(|state| {
                                if let Some(s) = state.as_mut() {
                                    s.vision_state = !s.vision_state;
                                }
                            });
                            let _ = InvalidateRect(u.vision_on, None, true);
                        }
                        x if x == ID_WEB_ON => {
                            UI.with_borrow_mut(|state| {
                                if let Some(s) = state.as_mut() {
                                    s.web_state = !s.web_state;
                                }
                            });
                            let _ = InvalidateRect(u.web_on, None, true);
                        }
                        _ => {}
                    }
                } else if notify == CBN_SELCHANGE && lp.0 == u.model.0 as isize {
                    let model = selected_model_text(u.model);
                    let _ = model;
                    update_vision_status();
                } else if (notify == CBN_EDITCHANGE && lp.0 == u.model.0 as isize)
                    || (notify == EN_CHANGE && lp.0 == u.endpoint.0 as isize)
                {
                    update_vision_status();
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                if let Some(u) = ui() {
                    for h in [u.endpoint, u.key, u.hotkey, u.tavily_key, u.firecrawl_url, u.firecrawl_key, u.camofox_url, u.camofox_key] {
                        let _ = RemoveWindowSubclass(h, Some(field_proc), 1);
                    }
                    for f in [u.font, u.small, u.bold] {
                        let _ = DeleteObject(f);
                    }
                    UI.set(None);
                }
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

    fn write_fictional_config(vision: Option<bool>) {
        let dir = std::env::temp_dir().join("localcompanion-ui-test");
        let _ = std::fs::create_dir_all(&dir);
        std::env::set_var("LOCALCOMPANION_DATA", &dir);
        let mut cfg = Config {
            endpoint: "http://127.0.0.1:9931/v1".into(),
            model: "modelo-ficticio".into(),
            ..Default::default()
        };
        cfg.vision_checked.clear();
        if let Some(v) = vision {
            cfg.vision_checked.insert("http://127.0.0.1:9931/v1|modelo-ficticio".into(), v);
        }
        let _ = cfg.save();
        DECLARED.with_borrow_mut(|d| d.clear());
        UI.set(None);
    }

    fn capture_png(hwnd: HWND, path: &std::path::Path) {
        unsafe {
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            // DIB de 32 bpp en orden top-down: se lee directamente, sin
            // GetDIBits (que devolvía solo negro/blanco en estas capturas).
            let info = crate::util::bitmap_info(w, h);
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0).expect("sección DIB de Ajustes");
            let dc = CreateCompatibleDC(HDC::default());
            let old = SelectObject(dc, bmp);
            // PrintWindow pinta ventana e hijos en el DC destino (incluye
            // controles owner-draw). WM_PRINT por hijo solo pintaba dos
            // controles: el resto devolvía 1 sin dibujar nada.
            // La primera captura del proceso salía uniforme (negro): se
            // reintenta mientras el resultado sea un solo color.
            let mut bits = Vec::new();
            for _ in 0..3 {
                let _ = InvalidateRect(hwnd, None, true);
                let ok = windows::Win32::Storage::Xps::PrintWindow(
                    hwnd,
                    dc,
                    windows::Win32::Storage::Xps::PRINT_WINDOW_FLAGS(windows::Win32::Storage::Xps::PW_CLIENTONLY.0 | 2), // + PW_RENDERFULLCONTENT
                );
                assert!(ok.as_bool(), "PrintWindow de Ajustes");
                bits = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize).to_vec();
                if !bits.as_chunks::<4>().0.iter().all(|px| *px == bits[..4]) {
                    break;
                }
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
            for px in bits.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                px[3] = 255;
            }
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let mut f = std::fs::File::create(path).expect("PNG de Ajustes");
            let mut enc = png::Encoder::new(&mut f, w as u32, h as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut wr = enc.write_header().expect("cabecera PNG");
            wr.write_image_data(&bits).expect("datos PNG");
        }
    }

    #[ignore = "genera PNG de las capturas de interfaz en target/ui"]
    #[test]
    fn settings_screenshots() {
        let dir = std::path::Path::new("target/ui");
        for (name, dpi) in [("96", 96), ("144", 144)] {
            write_fictional_config(None);
            open_impl(HWND::default(), Some(dpi), true);
            let hwnd = window();
            unsafe { let _ = UpdateWindow(hwnd); };
            capture_png(hwnd, &dir.join(format!("ajustes-modelo-sinconfirmar-{name}dpi.png")));
            unsafe { let _ = DestroyWindow(hwnd); };
            write_fictional_config(Some(true));
            open_impl(HWND::default(), Some(dpi), true);
            let hwnd = window();
            unsafe { let _ = UpdateWindow(hwnd); };
            capture_png(hwnd, &dir.join(format!("ajustes-modelo-vision-{name}dpi.png")));
            unsafe { let _ = DestroyWindow(hwnd); };
            write_fictional_config(Some(false));
            open_impl(HWND::default(), Some(dpi), true);
            let hwnd = window();
            unsafe { let _ = UpdateWindow(hwnd); };
            capture_png(hwnd, &dir.join(format!("ajustes-modelo-ocr-{name}dpi.png")));
            show_section(SECTION_CAPTURA);
            unsafe { let _ = UpdateWindow(hwnd); };
            capture_png(hwnd, &dir.join(format!("ajustes-captura-{name}dpi.png")));
            show_section(SECTION_BUSQUEDA);
            unsafe { let _ = UpdateWindow(hwnd); };
            capture_png(hwnd, &dir.join(format!("ajustes-busqueda-{name}dpi.png")));
            unsafe { let _ = DestroyWindow(hwnd); };
        }
    }

    #[test]
    fn ajustes_abrir_cerrar_sin_fugas_de_recursos() {
        write_fictional_config(None);
        for _ in 0..2 {
            open_impl(HWND::default(), None, true);
            let hwnd = window();
            unsafe { let _ = DestroyWindow(hwnd); };
        }
        let (g0, u0) = unsafe {
            (
                windows::Win32::System::Threading::GetGuiResources(windows::Win32::System::Threading::GetCurrentProcess(), windows::Win32::System::Threading::GR_GDIOBJECTS),
                windows::Win32::System::Threading::GetGuiResources(windows::Win32::System::Threading::GetCurrentProcess(), windows::Win32::System::Threading::GR_USEROBJECTS),
            )
        };
        for _ in 0..20 {
            open_impl(HWND::default(), None, true);
            let hwnd = window();
            unsafe { let _ = DestroyWindow(hwnd); };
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
}
