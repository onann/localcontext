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
    reload_b: HWND,
    save_b: HWND,
    cancel_b: HWND,
    web_on: HWND,
    tavily_key: HWND,
    firecrawl_url: HWND,
    firecrawl_key: HWND,
    camofox_url: HWND,
    camofox_key: HWND,
    note: HWND,
    card: HWND,
    dpi: u32,
    font: HFONT,
    small: HFONT,
    bold: HFONT,
    title_font: HFONT,
    origin_font: HFONT,
    section_font: HFONT,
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
    /// Generación de la comprobación en curso: al abrir una ventana nueva
    /// sube, y los resultados de una ventana anterior se descartan.
    static CHECK_GEN: Cell<u32> = const { Cell::new(0) };
    /// Marcos de los EDIT (los dibuja el padre, no el EDIT).
    static FRAMES: RefCell<Vec<(HWND, RECT)>> = const { RefCell::new(Vec::new()) };
    /// Ayudas: se pintan en MUTED en WM_CTLCOLORSTATIC.
    static HELP: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
    /// Hover de botones owner-draw (ODS_HOTLIGHT no llega a BS_OWNERDRAW).
    static HOVER: RefCell<HashMap<isize, bool>> = RefCell::new(HashMap::new());
    /// La nota inferior es un error (rojo suave) o información (gris).
    static NOTE_ERROR: Cell<bool> = const { Cell::new(false) };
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

fn set_font(h: HWND, f: HFONT) {
    send(h, WM_SETFONT, f.0 as usize, 1);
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

fn set_note(u: &Ui, text: &str, error: bool) {
    NOTE_ERROR.set(error);
    set_text(u.note, text);
}

fn clear_note(u: &Ui) {
    if !window_text(u.note).is_empty() {
        NOTE_ERROR.set(false);
        set_text(u.note, "");
    }
}

/// Ancho del texto con su fuente seleccionada en el DC (se restaura).
fn measure_text(dc: HDC, font: HFONT, s: &str) -> i32 {
    let mut t = wide(s);
    t.pop();
    let mut sz = SIZE { cx: 0, cy: 0 };
    unsafe {
        let old = SelectObject(dc, font);
        let _ = GetTextExtentPoint32W(dc, &t, &mut sz);
        SelectObject(dc, old);
    }
    sz.cx
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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
    /// Verde = sí, ámbar = no (no es un error), gris = sin confirmar, acento = comprobando.
    fn color(self) -> COLORREF {
        match self {
            Self::Yes => theme::SUCCESS,
            Self::No => theme::WARN,
            Self::Unknown => theme::MUTED,
            Self::Checking => theme::ACCENT,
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

/// Estado de visión para un endpoint y un modelo explícitos: el llamante
/// decide qué modelo mirar (en `CBN_SELCHANGE`, el seleccionado).
fn vision_state_for(endpoint: &str, model: &str) -> (VisionUi, Option<&'static str>) {
    if CHECKING.get() {
        return (VisionUi::Checking, None);
    }
    let key = format!("{}|{}", endpoint.trim(), model.trim());
    if let Some(checked) = Config::load().vision_checked.get(&key) {
        return if *checked { (VisionUi::Yes, Some("Comprobado")) } else { (VisionUi::No, Some("Comprobado")) };
    }
    if let Some(Some(declared)) = DECLARED.with_borrow(|d| d.get(&key).copied()) {
        return if declared { (VisionUi::Yes, Some("Declarado por el servidor")) } else { (VisionUi::No, Some("Declarado por el servidor")) };
    }
    (VisionUi::Unknown, None)
}

fn vision_state(u: &Ui) -> (VisionUi, Option<&'static str>) {
    vision_state_for(&window_text(u.endpoint), &window_text(u.model))
}

struct CardLayout {
    icon: RECT,
    title: RECT,
    subtitle: RECT,
    origin: RECT,
    check: RECT,
}

/// Geometría de la tarjeta de visión (500×84 lógicos): icono de 32 px
/// centrado en vertical, título a y=14, subtítulo a y=38, origen a y=58
/// y «Comprobar» dentro, a la derecha y centrado, de 104×32.
fn card_layout(rc: &RECT, dpi: u32) -> CardLayout {
    let s = |v| scale(v, dpi);
    let h = rc.bottom - rc.top;
    let icon = RECT { left: rc.left + s(12), top: rc.top + (h - s(32)) / 2, right: rc.left + s(12) + s(32), bottom: rc.top + (h - s(32)) / 2 + s(32) };
    let check = RECT { left: rc.right - s(104) - s(12), top: rc.top + (h - s(32)) / 2, right: rc.right - s(12), bottom: rc.top + (h - s(32)) / 2 + s(32) };
    let text_right = check.left - s(12);
    let x = rc.left + s(50);
    CardLayout {
        icon,
        title: RECT { left: x, top: rc.top + s(14), right: text_right, bottom: rc.top + s(34) },
        subtitle: RECT { left: x, top: rc.top + s(38), right: text_right, bottom: rc.top + s(56) },
        origin: RECT { left: x, top: rc.top + s(58), right: text_right, bottom: rc.top + s(76) },
        check,
    }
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
            let lay = card_layout(&rc, u.dpi);
            theme::round_rect_bordered(dc, &rc, state.bg(), state.color(), scale(6, u.dpi));
            theme::round_rect_fill(dc, &lay.icon, state.color(), lay.icon.bottom - lay.icon.top);
            let ifont = theme::icon_font(u.dpi);
            theme::glyph(dc, ifont, state.glyph(), &lay.icon, COLORREF(0xffffff));
            let _ = DeleteObject(ifont);
            theme::text(dc, u.title_font, state.title(), &lay.title, theme::FG, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            theme::text(dc, u.small, state.subtitle(), &lay.subtitle, theme::MUTED, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            if let Some(o) = origin {
                theme::text(dc, u.origin_font, o, &lay.origin, theme::MUTED, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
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

/// Actualiza la tarjeta con un endpoint y un modelo dados (sin releer los
/// controles, para que el seleccionado mande sobre el texto anterior).
fn update_vision_for(u: &Ui, endpoint: &str, model: &str) {
    let (state, _) = vision_state_for(endpoint, model);
    set_text(u.card, state.title());
    unsafe {
        let _ = InvalidateRect(u.card, None, true);
    }
}

fn show_section(idx: usize) {
    CURRENT.set(idx);
    let focus = unsafe { GetFocus() };
    let mut focus_hidden = false;
    SECTIONS.with_borrow(|secs| {
        for (i, controls) in secs.iter().enumerate() {
            let show = i == idx;
            for h in controls {
                if h.0.is_null() {
                    continue;
                }
                unsafe {
                    let _ = ShowWindow(*h, if show { SW_SHOW } else { SW_HIDE });
                    // Solo ocultar: los ocultos no reciben Tab y no se
                    // reactiva nada (p. ej. «Comprobar» en mitad de una
                    // comprobación).
                }
                if !show && focus.0 == h.0 {
                    focus_hidden = true;
                }
            }
        }
    });
    if let Some(u) = ui() {
        unsafe {
            if focus_hidden {
                // El foco estaba en un control que se oculta: moverlo al
                // primer control visible de la sección nueva.
                let mut moved = false;
                if let Some(first) = SECTIONS.with_borrow(|secs| secs[idx].iter().copied().find(|h| IsWindowVisible(*h).as_bool() && IsWindowEnabled(*h).as_bool())) {
                    let _ = SetFocus(first);
                    moved = true;
                }
                if !moved {
                    let _ = SetFocus(u.nav[idx]);
                }
            }
            for h in u.nav {
                let _ = InvalidateRect(h, None, true);
            }
            clear_note(&u);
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
        CHECKING.set(false);
        CHECK_GEN.set(CHECK_GEN.get().wrapping_add(1));
        let dpi = force_dpi.unwrap_or_else(system_dpi);
        let s = |v| scale(v, dpi);
        // WS_CLIPCHILDREN: el padre pinta barra y marcos sin dibujar
        // encima de los hijos (evita fotogramas a medio pintar).
        let style = WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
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
        let font = make_font(13, dpi, false);
        let small = make_font(12, dpi, false);
        let bold = make_font(13, dpi, true);
        let title_font = make_font(15, dpi, true);
        let origin_font = make_font(11, dpi, false);
        let section_font = make_font(20, dpi, true);
        let child = |class: PCWSTR, text: &str, style: u32, ex: u32, id: usize, x: i32, y: i32, w: i32, h: i32| {
            let t = wide(text);
            let c = CreateWindowExW(WINDOW_EX_STYLE(ex), class, PCWSTR(t.as_ptr()), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), s(x), s(y), s(w), s(h), hwnd, HMENU(id as *mut _), instance(), None).unwrap_or_default();
            set_font(c, font);
            c
        };
        // Título de sección (20 semibold) y ayuda (12, MUTED).
        let section_title = |m: &mut Vec<HWND>, text: &str, y: i32| {
            let h = child(w!("STATIC"), text, 0, 0, 0, 200, y, 400, 28);
            set_font(h, section_font);
            m.push(h);
        };
        let help = |m: &mut Vec<HWND>, text: &str, y: i32, w: i32| {
            let h = child(w!("STATIC"), text, 0, 0, 0, 200, y, w, 20);
            set_font(h, small);
            HELP.with_borrow_mut(|v| v.push(h));
            m.push(h);
        };
        let label = |m: &mut Vec<HWND>, text: &str, y: i32, w: i32| {
            let h = child(w!("STATIC"), text, 0, 0, 0, 200, y, w, 20);
            set_font(h, small);
            m.push(h);
        };
        // Un EDIT de una línea no centra el texto: altura exacta de la
        // fuente (tmHeight) y centrado dentro del marco de 32 px.
        let (edit_h, edit_y_off) = {
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, font);
            let mut tm = TEXTMETRICW::default();
            let _ = GetTextMetricsW(dc, &mut tm);
            SelectObject(dc, old);
            let _ = DeleteDC(dc);
            let h = (tm.tmHeight * 96 / dpi as i32).max(1);
            (h, (32 - h) / 2)
        };
        // EDIT sin borde dentro de un marco de 32 px (10 px de margen
        // interior, centrado en vertical): el padre dibuja el marco.
        let field = |m: &mut Vec<HWND>, text: &str, style: u32, ex: u32, x: i32, y: i32, w: i32| {
            let h = child(w!("EDIT"), text, style, ex, 0, x + 10, y + edit_y_off, w - 20, edit_h);
            FRAMES.with_borrow_mut(|v| v.push((h, RECT { left: s(x), top: s(y), right: s(x + w), bottom: s(y + 32) })));
            m.push(h);
            h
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
        section_title(m, "Modelo", 16);
        help(m, "Endpoint y modelo de tu servidor compatible con OpenAI.", 46, 500);
        label(m, "Endpoint (termina en /v1)", 76, 500);
        let endpoint = field(m, &cfg.endpoint, tab | ES_AUTOHSCROLL as u32, 0, 200, 98, 500);
        label(m, "API key (se guarda cifrada; vacía si no hace falta)", 142, 500);
        let key = field(m, &cfg.api_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, 200, 164, 500);
        label(m, "Modelo", 208, 500);
        // «Actualizar lista»: ancho según su texto (mínimo 132); el
        // desplegable ocupa el resto de la línea, a 32 px de alto.
        let reload_w_logical = {
            let dc = CreateCompatibleDC(None);
            let measured = measure_text(dc, font, "Actualizar lista");
            let _ = DeleteDC(dc);
            (measured * 96 / dpi as i32 + 48).max(132)
        };
        let combo_w = 500 - 12 - reload_w_logical;
        // Como los demás campos: el padre dibuja el marco de 32 px y el
        // COMBOBOX va dentro, con altura de la fuente (texto centrado) y
        // recortado con SetWindowRgn para ocultar su borde nativo.
        let combo_h = edit_h + 6;
        let combo_y = 230 + (32 - combo_h) / 2;
        let model = child(w!("COMBOBOX"), "", tab | WS_VSCROLL.0 | (CBS_DROPDOWN | CBS_AUTOHSCROLL) as u32, 0, 0, 200, combo_y, combo_w, combo_h);
        m.push(model);
        FRAMES.with_borrow_mut(|v| v.push((model, RECT { left: s(200), top: s(230), right: s(200 + combo_w), bottom: s(230 + 32) })));
        if SetWindowTheme(model, w!("DarkMode_CFD"), None).is_err() {
            let _ = SetWindowTheme(model, w!("DarkMode_Explorer"), None);
        }
        // Índice -1: la parte de edición y los ítems miden tmHeight.
        let _ = send(model, CB_SETITEMHEIGHT, (-1i32) as usize, s(edit_h) as isize);
        let _ = SetWindowPos(model, None, s(200), s(combo_y), s(combo_w), s(combo_h), SWP_NOZORDER | SWP_NOACTIVATE);
        // Recorta 2 px a cada lado: queda el marco del padre y el
        // texto centrado. La región pasa a ser del sistema: no se
        // libera tras la llamada.
        let rgn = CreateRectRgn(2, 2, s(combo_w) - 2, s(combo_h) - 2);
        if !rgn.0.is_null() {
            let _ = SetWindowRgn(model, rgn, true);
        }
        set_text(model, &cfg.model);
        let reload_b = child(w!("BUTTON"), "Actualizar lista", tab | BS_OWNERDRAW as u32, 0, ID_RELOAD, 200 + combo_w + 12, 230, reload_w_logical, 32);
        m.push(reload_b);
        // Tarjeta de visión (500×84) con «Comprobar» dentro, a la derecha.
        // La tarjeta y el botón son hermanos solapados: WS_CLIPSIBLINGS
        // evita que uno pinte sobre el otro; la tarjeta se manda al fondo
        // tras crear el botón (ver abajo) para que quede encima.
        let t = wide("");
        let card = CreateWindowExW(WINDOW_EX_STYLE(0), CARD_CLASS, PCWSTR(t.as_ptr()), WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS, s(200), s(286), s(500), s(84), hwnd, None, instance(), None).unwrap_or_default();
        m.push(card);
        // card_layout devuelve píxeles físicos: se pasan a lógicos con el
        // factor dpi/96 (sin restar nada) y `child` los vuelve a escalar.
        let card_lay = card_layout(&RECT { left: s(200), top: s(286), right: s(700), bottom: s(286) + s(84) }, dpi);
        let to_logical = |v: i32| v * 96 / dpi as i32;
        let check = child(w!("BUTTON"), "Comprobar", tab | BS_OWNERDRAW as u32 | WS_CLIPSIBLINGS.0, 0, ID_CHECK, to_logical(card_lay.check.left), to_logical(card_lay.check.top), to_logical(card_lay.check.right - card_lay.check.left), to_logical(card_lay.check.bottom - card_lay.check.top));
        m.push(check);
        // Un hijo creado después queda DEBAJO en el orden Z: la tarjeta va
        // al fondo para que «Comprobar» quede encima (sin tocar el tab).
        let _ = SetWindowPos(card, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        // Sección Captura.
        let c = &mut secs[SECTION_CAPTURA];
        section_title(c, "Captura", 16);
        help(c, "Atajo para seleccionar una zona de la pantalla.", 46, 500);
        label(c, "Atajo de teclado", 76, 500);
        let hot = field(c, &cfg.hotkey, tab | ES_AUTOHSCROLL as u32, 0, 200, 98, 500);
        help(c, "Ejemplo: Ctrl+Shift+Space. Deja el campo vacío para no usar atajo.", 142, 500);
        let vision_on = child(w!("BUTTON"), "Enviar la imagen si el modelo la admite", tab | BS_OWNERDRAW as u32, 0, ID_VISION_ON, 200, 172, 500, 32);
        c.push(vision_on);
        help(c, "Si no la admite, se leerá el texto con OCR.", 212, 500);
        // Sección Búsqueda web.
        let b = &mut secs[SECTION_BUSQUEDA];
        section_title(b, "Búsqueda web", 16);
        // La ayuda no cabe en una línea de 500 px: dos líneas y el resto
        // de la sección baja 20 px.
        help(b, "Permite que el modelo consulte internet cuando lo necesite.", 46, 500);
        help(b, "Solo se envía la consulta, nunca la captura.", 66, 500);
        let web_on = child(w!("BUTTON"), "Búsqueda web (Tavily, Firecrawl o Camofox)", tab | BS_OWNERDRAW as u32, 0, ID_WEB_ON, 200, 96, 500, 32);
        b.push(web_on);
        help(b, "Se prueban en este orden: Tavily, Firecrawl y Camofox.", 140, 500);
        label(b, "Tavily", 166, 500);
        let tavily_key = field(b, &cfg.tavily_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, 200, 188, 500);
        label(b, "Firecrawl", 232, 500);
        let firecrawl_url = field(b, &cfg.firecrawl_url, tab | ES_AUTOHSCROLL as u32, 0, 200, 254, 240);
        // El segundo campo de la fila va a x=452 (misma anchura 248 que antes).
        let firecrawl_key = {
            let h = child(w!("EDIT"), &cfg.firecrawl_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, 0, 452 + 10, 254 + edit_y_off, 248 - 20, edit_h);
            FRAMES.with_borrow_mut(|v| v.push((h, RECT { left: s(452), top: s(254), right: s(452 + 248), bottom: s(254 + 32) })));
            b.push(h);
            h
        };
        label(b, "Camofox", 292, 500);
        let camofox_url = field(b, &cfg.camofox_url, tab | ES_AUTOHSCROLL as u32, 0, 200, 314, 240);
        let camofox_key = {
            let h = child(w!("EDIT"), &cfg.camofox_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, 0, 452 + 10, 314 + edit_y_off, 248 - 20, edit_h);
            FRAMES.with_borrow_mut(|v| v.push((h, RECT { left: s(452), top: s(314), right: s(452 + 248), bottom: s(314 + 32) })));
            b.push(h);
            h
        };
        let note = child(w!("STATIC"), "", 0, 0, 0, 200, 430, 500, 40);
        let save_b = child(w!("BUTTON"), "Guardar", tab | (BS_OWNERDRAW as u32) | (BS_DEFPUSHBUTTON as u32), 0, IDOK.0 as usize, 522, 492, 84, 32);
        let cancel_b = child(w!("BUTTON"), "Cancelar", tab | BS_OWNERDRAW as u32, 0, IDCANCEL.0 as usize, 612, 492, 88, 32);
        for h in [nav[0], nav[1], nav[2], reload_b, check, vision_on, web_on, save_b, cancel_b] {
            let _ = SetWindowSubclass(h, Some(button_proc), 1, 0);
        }
        UI.set(Some(Ui {
            hwnd, owner, endpoint, key, model, hotkey: hot, vision_on, check, reload_b, save_b, cancel_b, web_on,
            tavily_key, firecrawl_url, firecrawl_key, camofox_url, camofox_key, note, card,
            dpi, font, small, bold, title_font, origin_font, section_font, nav, vision_state: cfg.use_vision, web_state: cfg.web_search,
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
    }
}

/// Subclase de botones owner-draw: el hover llega con WM_MOUSEMOVE
/// (ODS_HOTLIGHT no se entrega a BS_OWNERDRAW).
extern "system" fn button_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, u_id: usize, _: usize) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEMOVE => {
                let mut tm = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, ..Default::default() };
                let _ = TrackMouseEvent(&mut tm);
                // Solo repintar al entrar en el botón, no en cada movimiento.
                let was = HOVER.with_borrow(|m| m.get(&(h.0 as isize)).copied().unwrap_or(false));
                if !was {
                    HOVER.with_borrow_mut(|m| m.insert(h.0 as isize, true));
                    let _ = InvalidateRect(h, None, true);
                }
                DefSubclassProc(h, msg, wp, lp)
            }
            WM_MOUSELEAVE => {
                let was = HOVER.with_borrow(|m| m.get(&(h.0 as isize)).copied().unwrap_or(false));
                if was {
                    HOVER.with_borrow_mut(|m| m.insert(h.0 as isize, false));
                    let _ = InvalidateRect(h, None, true);
                }
                DefSubclassProc(h, msg, wp, lp)
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(h, Some(button_proc), u_id);
                DefSubclassProc(h, msg, wp, lp)
            }
            _ => DefSubclassProc(h, msg, wp, lp),
        }
    }
}

fn is_hot(h: HWND) -> bool {
    HOVER.with_borrow(|m| m.get(&(h.0 as isize)).copied().unwrap_or(false))
}

fn read(u: &Ui) -> Result<Config, (&'static str, usize, HWND)> {
    let mut c = Config::load();
    c.endpoint = window_text(u.endpoint).trim().into();
    c.model = window_text(u.model).trim().into();
    c.hotkey = window_text(u.hotkey).trim().into();
    c.use_vision = u.vision_state;
    c.web_search = u.web_state;
    c.firecrawl_url = window_text(u.firecrawl_url).trim().into();
    c.camofox_url = window_text(u.camofox_url).trim().into();
    if !c.set_api_key(window_text(u.key).trim()) {
        return Err(("Windows no ha podido cifrar la API key; no se ha guardado nada.", SECTION_MODELO, u.key));
    }
    if !c.set_tavily_key(window_text(u.tavily_key).trim())
        || !c.set_firecrawl_key(window_text(u.firecrawl_key).trim())
        || !c.set_camofox_key(window_text(u.camofox_key).trim())
    {
        return Err(("Windows no ha podido cifrar una clave de búsqueda; no se ha guardado nada.", SECTION_BUSQUEDA, u.tavily_key));
    }
    Ok(c)
}

fn save(u: Ui) {
    let cfg = match read(&u) {
        Ok(c) => c,
        Err((msg, sec, field)) => {
            show_section(sec);
            set_note(&u, msg, true);
            unsafe {
                let _ = SetFocus(field);
            }
            return;
        }
    };
    if cfg.web_search && !cfg.any_search_provider() {
        show_section(SECTION_BUSQUEDA);
        set_note(&u, "La búsqueda web está activada pero no hay ningún proveedor configurado: pon una clave de Tavily, una clave o URL propia de Firecrawl, o una URL de Camofox.", true);
        unsafe {
            let _ = SetFocus(u.tavily_key);
        }
        return;
    }
    if !cfg.hotkey.is_empty() && hotkey::parse(&cfg.hotkey).is_none() {
        show_section(SECTION_CAPTURA);
        set_note(&u, "Atajo no válido. Ejemplo: Ctrl+Shift+Space", true);
        unsafe {
            let _ = SetFocus(u.hotkey);
        }
        return;
    }
    if let Err(e) = cfg.save() {
        set_note(&u, &format!("No se ha podido guardar: {e}"), true);
        unsafe {
            let _ = SetFocus(u.endpoint);
        }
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
        set_note(&u, "Consultando modelos…", false);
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
    gen: u32,
}

fn start_vision_check(u: Ui) {
    unsafe {
        if !IsWindowEnabled(u.check).as_bool() || CHECKING.get() {
            return;
        }
    }
    let Ok(cfg) = read(&u) else { return };
    if cfg.model.trim().is_empty() || cfg.endpoint.trim().is_empty() {
        set_note(&u, "Escribe el endpoint y el modelo antes de comprobar la visión.", true);
        return;
    }
    CHECKING.set(true);
    let gen = CHECK_GEN.get().wrapping_add(1);
    CHECK_GEN.set(gen);
    update_vision_status();
    unsafe {
        let _ = EnableWindow(u.check, false);
    }
    let target = u.hwnd.0 as isize;
    let (endpoint, model) = (cfg.endpoint.clone(), cfg.model.clone());
    std::thread::spawn(move || unsafe {
        let probe = VisionProbe { endpoint, model, outcome: llm::probe_vision(&cfg), gen };
        let p = Box::into_raw(Box::new(probe));
        if PostMessageW(HWND(target as *mut _), WM_APP_VISION, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    });
}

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

fn draw_button(d: &DRAWITEMSTRUCT) {
    unsafe {
        let dpi = if let Some(u) = ui() { u.dpi } else { GetDpiForWindow(d.hwndItem) };
        let s = |v| scale(v, dpi);
        let id = d.CtlID as usize;
        if id == ID_VISION_ON || id == ID_WEB_ON {
            let on = if let Some(u) = ui() { if id == ID_VISION_ON { u.vision_state } else { u.web_state } } else { false };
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
                        set_note(&u, &format!("Conectado: {} modelos disponibles.", list.len()), false);
                        update_vision_status();
                    }
                    Err(e) => set_note(&u, &format!("No se ha podido leer la lista de modelos: {e}"), true),
                }
                return LRESULT(0);
            }
            WM_APP_VISION => {
                let probe = *Box::from_raw(lp.0 as *mut VisionProbe);
                let Some(u) = ui() else { return LRESULT(0) };
                CHECKING.set(false);
                let _ = EnableWindow(u.check, true);
                // Resultado de una ventana anterior: se descarta.
                if probe.gen != CHECK_GEN.get() {
                    return LRESULT(0);
                }
                if window_text(u.endpoint).trim() != probe.endpoint || window_text(u.model).trim() != probe.model {
                    update_vision_status();
                    return LRESULT(0);
                }
                match probe.outcome {
                    llm::VisionCheck::Error(e) => {
                        set_note(&u, &e, true);
                        update_vision_status();
                    }
                    llm::VisionCheck::Yes | llm::VisionCheck::No => {
                        let yes = matches!(probe.outcome, llm::VisionCheck::Yes);
                        let mut disk = Config::load();
                        disk.vision_checked.insert(format!("{}|{}", probe.endpoint, probe.model), yes);
                        if disk.save().is_ok() {
                            llm::vision_set(&format!("{}|{}", probe.endpoint, probe.model), yes);
                        } else {
                            set_note(&u, "La comprobación no se ha podido guardar; el estado queda sin confirmar.", true);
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
                let dc = HDC(wp.0 as *mut _);
                let is_help = HELP.with_borrow(|v| v.iter().any(|h| h.0 == lp.0 as *mut _));
                let is_note = ui().map(|u| u.note.0 == lp.0 as *mut _).unwrap_or(false);
                // Error: rojo suave; información: gris; ayuda: MUTED.
                let color = if is_note && NOTE_ERROR.get() {
                    theme::SOFT_RED
                } else if is_help || is_note {
                    theme::MUTED
                } else {
                    theme::FG
                };
                SetTextColor(dc, color);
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
                let dpi = if let Some(u) = ui() { u.dpi } else { GetDpiForWindow(hwnd) };
                let s = |v| scale(v, dpi);
                // Barra lateral: fondo PANEL y marcos de los EDIT visibles.
                let sidebar = RECT { left: 0, top: 0, right: s(180), bottom: r.bottom };
                theme::fill_rect_color(dc, &sidebar, theme::PANEL);
                let focus = GetFocus();
                FRAMES.with_borrow(|frames| {
                    for (h, frame) in frames {
                        if IsWindowVisible(*h).as_bool() {
                            theme::round_rect_bordered(dc, frame, theme::FIELD, if focus.0 == h.0 { theme::ACCENT } else { theme::BORDER }, s(6));
                        }
                    }
                });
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
                // Foco en un EDIT: repintar los marcos (borde de acento).
                if notify == EN_SETFOCUS || notify == EN_KILLFOCUS {
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                if notify == BN_CLICKED || notify == BN_DOUBLECLICKED {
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
                    // El modelo seleccionado manda, no el texto anterior.
                    let model = selected_model_text(u.model);
                    let endpoint = window_text(u.endpoint);
                    update_vision_for(&u, &endpoint, &model);
                    clear_note(&u);
                } else if (notify == CBN_EDITCHANGE && lp.0 == u.model.0 as isize)
                    || (notify == EN_CHANGE && lp.0 == u.endpoint.0 as isize)
                {
                    update_vision_status();
                    clear_note(&u);
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                CHECKING.set(false);
                if let Some(u) = ui() {
                    for h in [u.nav[0], u.nav[1], u.nav[2], u.reload_b, u.check, u.vision_on, u.web_on, u.save_b, u.cancel_b] {
                        let _ = RemoveWindowSubclass(h, Some(button_proc), 1);
                    }
                    for f in [u.font, u.small, u.bold, u.title_font, u.origin_font, u.section_font] {
                        let _ = DeleteObject(f);
                    }
                    UI.set(None);
                }
                FRAMES.with_borrow_mut(|v| v.clear());
                HELP.with_borrow_mut(|v| v.clear());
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
    use std::sync::Mutex;

    /// Cerrojo común: los tests que fijan `LOCALCOMPANION_DATA` no corren a la
    /// vez entre sí. Todas las rutas son temporales (nunca la carpeta real).
    static DATA_LOCK: Mutex<()> = Mutex::new(());

    fn unique_data_dir() -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "localcompanion-ui-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ))
    }

    fn write_fictional_config(vision: Option<bool>) {
        let dir = unique_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        std::env::set_var("LOCALCOMPANION_DATA", &dir);
        let mut cfg = Config {
            endpoint: "http://127.0.0.1:9931/v1".into(),
            model: "modelo-ficticio".into(),
            hotkey: "Ctrl+Shift+Space".into(),
            use_vision: true,
            web_search: true,
            firecrawl_url: "https://api.firecrawl.dev".into(),
            camofox_url: "http://127.0.0.1:4444".into(),
            ..Default::default()
        };
        let _ = cfg.set_api_key("clave-ficticia");
        let _ = cfg.set_tavily_key("tv-ficticia");
        let _ = cfg.set_firecrawl_key("fc-ficticia");
        let _ = cfg.set_camofox_key("cx-ficticia");
        cfg.vision_checked.clear();
        if let Some(v) = vision {
            cfg.vision_checked.insert("http://127.0.0.1:9931/v1|modelo-ficticio".into(), v);
        }
        let _ = cfg.save();
        DECLARED.with_borrow_mut(|d| d.clear());
        UI.set(None);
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

    /// Cada control visible con contenido debe tener algún píxel distinto
    /// del fondo: detecta capturas a medio pintar sin mirar la imagen.
    fn assert_children_painted(hwnd: HWND, bits: &[u8], w: i32) {
        // BG (0x201c1b) en orden BGR de la captura.
        let bg = [0x20u8, 0x1c, 0x1b];
        for (h, _class, r) in visible_children(hwnd) {
            if window_text(h).is_empty() {
                continue;
            }
            let mut painted = false;
            for y in r.top.max(0)..r.bottom.min(1 << 30) {
                for x in r.left.max(0)..r.right.min(1 << 30) {
                    let i = ((y * w + x) * 4) as usize;
                    if i + 3 <= bits.len() && bits[i..i + 3] != bg {
                        painted = true;
                        break;
                    }
                }
                if painted {
                    break;
                }
            }
            assert!(painted, "el control {h:?} {r:?} salió todo fondo (sin pintar)");
        }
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
            // Repintado forzado de ventana e hijos, cola vacía y repetición
            // hasta que dos capturas seguidas sean idénticas: sin esto se
            // fotografiaba un fotograma anterior o a medio pintar tras
            // cambiar de sección.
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
                // PW_CLIENTONLY solo: PW_RENDERFULLCONTENT depende de la
                // composición y la ventana está fuera de pantalla; el
                // pintado síncrono de PW_CLIENTONLY basta.
                let ok = windows::Win32::Storage::Xps::PrintWindow(
                    hwnd,
                    dc,
                    windows::Win32::Storage::Xps::PW_CLIENTONLY,
                );
                assert!(ok.as_bool(), "PrintWindow de Ajustes");
                bits = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize).to_vec();
                if previous.as_ref() == Some(&bits) {
                    break;
                }
                previous = Some(bits.clone());
            }
            assert_children_painted(hwnd, &bits, w);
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
        let _guard = DATA_LOCK.lock().unwrap();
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
    fn vision_state_for_usa_el_modelo_dado_no_el_anterior() {
        let _guard = DATA_LOCK.lock().unwrap();
        write_fictional_config(None);
        DECLARED.with_borrow_mut(|d| {
            d.insert("http://127.0.0.1:9931/v1|vis".into(), Some(true));
            d.insert("http://127.0.0.1:9931/v1|decl".into(), Some(false));
        });
        // Con el código antiguo `vision_state` releía el control (el modelo
        // anterior); aquí cada modelo da su propio estado.
        assert_eq!(vision_state_for("http://127.0.0.1:9931/v1", "vis").0, VisionUi::Yes);
        assert_eq!(vision_state_for("http://127.0.0.1:9931/v1", "decl").0, VisionUi::No);
        assert_eq!(vision_state_for("http://127.0.0.1:9931/v1", "desconocido").0, VisionUi::Unknown);
    }

    #[test]
    fn geometria_tarjeta_vision_sin_solapes() {
        for dpi in [96u32, 120, 144, 192] {
            let s = |v| scale(v, dpi);
            let rc = RECT { left: 0, top: 0, right: s(500), bottom: s(84) };
            let lay = card_layout(&rc, dpi);
            assert_eq!(lay.icon.bottom - lay.icon.top, s(32), "icono de 32 px");
            assert_eq!((lay.icon.top + lay.icon.bottom) / 2, (rc.top + rc.bottom) / 2, "icono centrado en vertical");
            assert_eq!(lay.title.top, rc.top + s(14), "título en y=14");
            assert_eq!(lay.subtitle.top, rc.top + s(38), "subtítulo en y=38");
            assert_eq!(lay.origin.top, rc.top + s(58), "origen en y=58");
            assert!(lay.check.left >= rc.left && lay.check.right <= rc.right, "Comprobar dentro de la tarjeta");
            assert_eq!(lay.check.right - lay.check.left, s(104), "Comprobar de 104");
            assert_eq!(lay.check.bottom - lay.check.top, s(32), "Comprobar de 32");
            assert_eq!((lay.check.top + lay.check.bottom) / 2, (rc.top + rc.bottom) / 2, "Comprobar centrado");
            let dc = unsafe { CreateCompatibleDC(None) };
            let title_f = make_font(15, dpi, true);
            let small_f = make_font(12, dpi, false);
            let origin_f = make_font(11, dpi, false);
            let texts = [
                (lay.title, "Tiene visión", title_f),
                (lay.subtitle, "Se enviará la imagen de la captura.", small_f),
                (lay.origin, "Declarado por el servidor", origin_f),
            ];
            for (r, text, f) in texts {
                let w = measure_text(dc, f, text);
                assert!(w <= r.right - r.left, "dpi {dpi}: «{text}» {w} > rect {}", r.right - r.left);
            }
            let rects = [lay.icon, lay.title, lay.subtitle, lay.origin, lay.check];
            for (i, a) in rects.iter().enumerate() {
                for b in &rects[i + 1..] {
                    let overlap = a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
                    assert!(!overlap, "dpi {dpi}: rects solapados {a:?} y {b:?}");
                }
            }
            unsafe {
                let _ = DeleteObject(title_f);
                let _ = DeleteObject(small_f);
                let _ = DeleteObject(origin_f);
                let _ = DeleteDC(dc);
            }
        }
    }

    #[test]
    fn comprobar_queda_dentro_de_la_tarjeta_con_ventana_real() {
        let _guard = DATA_LOCK.lock().unwrap();
        for dpi in [96u32, 144] {
            let s = |v| scale(v, dpi);
            write_fictional_config(None);
            open_impl(HWND::default(), Some(dpi), true);
            let u = ui().unwrap();
            let (mut card_r, mut check_r) = (RECT::default(), RECT::default());
            unsafe {
                assert!(GetWindowRect(u.card, &mut card_r).is_ok(), "rect de la tarjeta");
                assert!(GetWindowRect(u.check, &mut check_r).is_ok(), "rect de Comprobar");
            }
            assert!(
                check_r.left >= card_r.left && check_r.right <= card_r.right
                    && check_r.top >= card_r.top && check_r.bottom <= card_r.bottom,
                "dpi {dpi}: Comprobar {check_r:?} fuera de la tarjeta {card_r:?}"
            );
            assert_eq!(check_r.right - check_r.left, s(104), "dpi {dpi}: Comprobar de 104");
            assert_eq!(check_r.bottom - check_r.top, s(32), "dpi {dpi}: Comprobar de 32");
            // El punto central de Comprobar debe resolver al botón, no a la tarjeta.
            let center = POINT { x: (check_r.left + check_r.right) / 2, y: (check_r.top + check_r.bottom) / 2 };
            unsafe {
                assert_eq!(WindowFromPoint(center), u.check, "dpi {dpi}: el centro de Comprobar cae en otro control");
                let _ = DestroyWindow(u.hwnd);
            }
        }
    }

    type ChildInfo = (HWND, String, RECT);

    /// Hijos visibles en coordenadas de cliente de la ventana.
    fn visible_children(hwnd: HWND) -> Vec<ChildInfo> {
        let mut out = Vec::new();
        unsafe {
            let mut after = HWND::default();
            loop {
                let Ok(child) = FindWindowExW(hwnd, after, None, None) else { break };
                after = child;
                if !IsWindowVisible(child).as_bool() {
                    continue;
                }
                let mut r = RECT::default();
                if GetWindowRect(child, &mut r).is_err() {
                    continue;
                }
                let mut buf = vec![0u16; 256];
                let n = GetClassNameW(child, &mut buf) as usize;
                let class = String::from_utf16_lossy(&buf[..n]);
                // De coordenadas de pantalla a coordenadas de cliente.
                let mut pts = [POINT { x: r.left, y: r.top }, POINT { x: r.right, y: r.bottom }];
                let _ = MapWindowPoints(HWND::default(), hwnd, &mut pts);
                out.push((child, class, RECT { left: pts[0].x, top: pts[0].y, right: pts[1].x, bottom: pts[1].y }));
            }
        }
        out
    }

    #[test]
    fn geometria_controles_reales_sin_solapes_ni_fuera_del_cliente() {
        let _guard = DATA_LOCK.lock().unwrap();
        for dpi in [96u32, 144] {
            let s = |v| scale(v, dpi);
            write_fictional_config(None);
            open_impl(HWND::default(), Some(dpi), true);
            let hwnd = window();
            let u = ui().unwrap();
            for idx in [SECTION_MODELO, SECTION_CAPTURA, SECTION_BUSQUEDA] {
                show_section(idx);
                drain_queue();
                // El cambio de sección oculta los controles ajenos.
                match idx {
                    SECTION_MODELO => {
                        assert!(unsafe { IsWindowVisible(u.endpoint).as_bool() });
                        assert!(unsafe { IsWindowVisible(u.card).as_bool() });
                        assert!(!unsafe { IsWindowVisible(u.hotkey).as_bool() });
                        assert!(!unsafe { IsWindowVisible(u.tavily_key).as_bool() });
                        let mut mr = RECT::default();
                        unsafe {
                            assert!(GetWindowRect(u.model, &mut mr).is_ok());
                        }
                        // Altura de la fuente + 6 de borde, dentro del marco de 32.
                        let expected = {
                            let dc = unsafe { CreateCompatibleDC(None) };
                            let old = unsafe { SelectObject(dc, u.font) };
                            let mut tm = TEXTMETRICW::default();
                            let _ = unsafe { GetTextMetricsW(dc, &mut tm) };
                            unsafe { SelectObject(dc, old); let _ = DeleteDC(dc); };
                            (tm.tmHeight * 96 / dpi as i32).max(1) + 6
                        };
                        assert_eq!(mr.bottom - mr.top, s(expected), "dpi {dpi}: el desplegable mide la fuente + 6");
                        assert!(mr.bottom - mr.top < s(32), "dpi {dpi}: el desplegable no llena el marco");
                    }
                    SECTION_CAPTURA => {
                        assert!(unsafe { IsWindowVisible(u.hotkey).as_bool() });
                        assert!(!unsafe { IsWindowVisible(u.endpoint).as_bool() });
                    }
                    _ => {
                        assert!(unsafe { IsWindowVisible(u.tavily_key).as_bool() });
                        assert!(!unsafe { IsWindowVisible(u.endpoint).as_bool() });
                    }
                }
                let mut client = RECT::default();
                unsafe {
                    assert!(GetClientRect(hwnd, &mut client).is_ok());
                }
                let kids = visible_children(hwnd);
                assert!(!kids.is_empty(), "dpi {dpi}: sin hijos visibles");
                for (h, _class, r) in &kids {
                    assert!(
                        r.left >= client.left && r.top >= client.top && r.right <= client.right && r.bottom <= client.bottom,
                        "dpi {dpi}: el control {h:?} {r:?} sale del área cliente {client:?}"
                    );
                }
                // Sin solapes entre visibles, salvo Comprobar dentro de la tarjeta.
                for i in 0..kids.len() {
                    for j in (i + 1)..kids.len() {
                        let (a, b) = (kids[i].2, kids[j].2);
                        let overlap = a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
                        if overlap {
                            let pair = (kids[i].0, kids[j].0);
                            assert!(
                                pair == (u.check, u.card) || pair == (u.card, u.check),
                                "dpi {dpi} sección {idx}: solape entre {:?} y {:?}",
                                kids[i], kids[j]
                            );
                        }
                    }
                }
                // Los marcos (los dibuja el padre) tampoco se solapan con
                // ningún hijo visible salvo su propio control.
                FRAMES.with_borrow(|frames| {
                    for (fh, frame) in frames {
                        if !unsafe { IsWindowVisible(*fh).as_bool() } {
                            continue;
                        }
                        assert!(
                            frame.left >= client.left && frame.top >= client.top && frame.right <= client.right && frame.bottom <= client.bottom,
                            "dpi {dpi} sección {idx}: el marco {frame:?} sale del área cliente"
                        );
                        for (h, _c, r) in &kids {
                            if h == fh {
                                continue;
                            }
                            let overlap = frame.left < r.right && r.left < frame.right && frame.top < r.bottom && r.top < frame.bottom;
                            assert!(!overlap, "dpi {dpi} sección {idx}: el marco de {fh:?} {frame:?} tapa a {h:?} {r:?}");
                        }
                    }
                });
                // Todo texto STATIC cabe en el ancho de su control.
                let dc = unsafe { CreateCompatibleDC(None) };
                for (h, class, r) in &kids {
                    if class != "STATIC" {
                        continue;
                    }
                    let text = window_text(*h);
                    if text.is_empty() {
                        continue;
                    }
                    let font: HFONT = HFONT(send(*h, WM_GETFONT, 0, 0) as *mut _);
                    if font.0.is_null() {
                        continue;
                    }
                    let w = measure_text(dc, font, &text);
                    assert!(w <= r.right - r.left, "dpi {dpi} sección {idx}: «{text}» {w} > ancho {}", r.right - r.left);
                }
                unsafe {
                    let _ = DeleteDC(dc);
                }
            }
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    /// Bomba de mensajes igual que la de `main.rs`: `IsDialogMessageW`
    /// decide si el mensaje es de diálogo.
    fn pump_dialog(hwnd: HWND) {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if !IsDialogMessageW(hwnd, &m).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
        }
    }

    #[test]
    fn dialog_intro_guarda_y_esc_cancela_por_isdialogmessage() {
        let _guard = DATA_LOCK.lock().unwrap();
        // Intro con el foco en un EDIT: guarda y destruye.
        write_fictional_config(None);
        open_impl(HWND::default(), Some(96), true);
        let hwnd = window();
        assert!(!hwnd.0.is_null());
        let u = ui().unwrap();
        unsafe {
            let _ = SetFocus(u.endpoint);
            let _ = PostMessageW(u.endpoint, WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(0));
        }
        pump_dialog(hwnd);
        assert!(!unsafe { IsWindow(hwnd) }.as_bool(), "Intro debe guardar y cerrar Ajustes");
        // Esc con el foco en un EDIT: cancela y destruye.
        write_fictional_config(None);
        open_impl(HWND::default(), Some(96), true);
        let hwnd = window();
        let u = ui().unwrap();
        unsafe {
            let _ = SetFocus(u.endpoint);
            let _ = PostMessageW(u.endpoint, WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
        }
        pump_dialog(hwnd);
        assert!(!unsafe { IsWindow(hwnd) }.as_bool(), "Esc debe cancelar y cerrar Ajustes");
    }

    #[test]
    fn ajustes_abrir_cerrar_sin_fugas_de_recursos() {
        let _guard = DATA_LOCK.lock().unwrap();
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

