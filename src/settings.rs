use crate::{config::Config, hotkey, llm, theme, util::*};
use std::{cell::{Cell, RefCell}, collections::HashMap, sync::atomic::{AtomicBool, Ordering}};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{Controls::*, HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow}, Input::KeyboardAndMouse::*, Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass, ShellExecuteW}, WindowsAndMessaging::*},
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
const ID_DIAG_ON: usize = 24;
const ID_DIAG_OPEN: usize = 25;
/// Base de los botones de proveedor: interruptor = base + 3*i, subir =
/// base + 3*i + 1, bajar = base + 3*i + 2, con `i` el índice inicial.
/// Los ids se quedan con su botón al reordenar las tarjetas.
const ID_PROV_BASE: usize = 100;
/// Geometría de las tarjetas de proveedor (lógicos): primera tarjeta y paso.
const PROV_TOP: i32 = 172;
const PROV_STEP: i32 = 122;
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
    diag_on: HWND,
    browser_search: HWND,
    language: HWND,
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
    diag_state: bool,
}

/// Rectángulo de diseño a 96 ppp: (x, y, ancho, alto) lógicos.
type DesignEntry = (HWND, (i32, i32, i32, i32));
/// Marco de diseño a 96 ppp de un campo.
type DesignFrameEntry = (HWND, RECT);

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
    /// Rectángulos de diseño a 96 ppp de cada hijo creado: al cambiar de
    /// escala se vuelve a escalar desde aquí, sin acumular redondeos.
    static DESIGN: RefCell<Vec<DesignEntry>> = const { RefCell::new(Vec::new()) };
    /// Marcos de diseño a 96 ppp de cada campo (EDIT o desplegable).
    static DESIGN_FRAMES: RefCell<Vec<DesignFrameEntry>> = const { RefCell::new(Vec::new()) };
    /// Tarjetas de proveedor de la sección de búsqueda, en el orden del
    /// borrador: nada se guarda hasta pulsar «Guardar».
    static PROVIDERS: RefCell<Vec<ProviderUi>> = const { RefCell::new(Vec::new()) };
    /// Color del texto de estado de cada tarjeta (WM_CTLCOLORSTATIC).
    static PROVIDER_STATUS_COLOR: RefCell<HashMap<isize, COLORREF>> = RefCell::new(HashMap::new());
}

/// Una tarjeta de proveedor: cabecera, interruptor, subir/bajar y sus
/// campos. Los `HWND` quedan fijos; al mover, se recolocan.
struct ProviderUi {
    id: String,
    name: &'static str,
    enabled: bool,
    header: HWND,
    status: HWND,
    toggle: HWND,
    up: HWND,
    down: HWND,
    toggle_id: usize,
    up_id: usize,
    down_id: usize,
    labels: Vec<HWND>,
    fields: Vec<HWND>,
    help: Option<HWND>,
}

fn provider_name(id: &str) -> &'static str {
    match id {
        "tavily" => "Tavily",
        "firecrawl" => "Firecrawl",
        "camofox" => "Camofox",
        _ => crate::i18n::t_current(crate::i18n::Key::ProviderGeneric),
    }
}

fn provider_index_by_button(id: usize) -> Option<usize> {
    if !(ID_PROV_BASE..ID_PROV_BASE + 9).contains(&id) {
        return None;
    }
    PROVIDERS.with_borrow(|v| {
        v.iter().position(|p| p.toggle_id == id || p.up_id == id || p.down_id == id)
    })
}

fn first_provider_field() -> Option<HWND> {
    PROVIDERS.with_borrow(|v| v.first().and_then(|p| p.fields.first().copied()))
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

/// Configuración con los valores actuales de los controles de proveedor
/// (claves y direcciones tecleadas, orden y activación del borrador),
/// para consultar estados sin guardar nada.
fn draft_provider_config() -> Config {
    let snapshot: Vec<(String, bool, Vec<String>)> = PROVIDERS.with_borrow(|v| {
        v.iter()
            .map(|p| (p.id.clone(), p.enabled, p.fields.iter().map(|h| window_text(*h).trim().to_string()).collect()))
            .collect()
    });
    let mut c = Config::load();
    for (id, enabled, texts) in &snapshot {
        match id.as_str() {
            "tavily" => { let _ = c.set_tavily_key(texts.first().map(String::as_str).unwrap_or("")); }
            "firecrawl" => {
                c.firecrawl_url = texts.first().cloned().unwrap_or_default();
                let _ = c.set_firecrawl_key(texts.get(1).map(String::as_str).unwrap_or(""));
            }
            "camofox" => {
                c.camofox_url = texts.first().cloned().unwrap_or_default();
                let _ = c.set_camofox_key(texts.get(1).map(String::as_str).unwrap_or(""));
            }
            _ => {}
        }
        let _ = c.set_search_provider_enabled(id, *enabled);
    }
    c
}

/// Refresca número, estado y colores de las tarjetas desde los valores
/// actuales de los controles: se actualizan al escribir, sin esperar a
/// «Guardar». También deja subir/bajar según la posición.
fn refresh_provider_statuses() {
    let cfg = draft_provider_config();
    // Se captura todo lo necesario y se suelta el préstamo antes de las
    // llamadas Win32: `set_text`/`InvalidateRect` pueden reentrar en
    // `wndproc` (p. ej. por `EN_CHANGE`) y el `RefCell` no admite dos
    // préstamos a la vez.
    struct Snapshot {
        id: String,
        name: &'static str,
        header: HWND,
        status: HWND,
        toggle: HWND,
        up: HWND,
        down: HWND,
    }
    let snapshot: Vec<Snapshot> = PROVIDERS.with_borrow(|providers| {
        providers
            .iter()
            .map(|p| Snapshot { id: p.id.clone(), name: p.name, header: p.header, status: p.status, toggle: p.toggle, up: p.up, down: p.down })
            .collect()
    });
    let count = snapshot.len();
    for (idx, p) in snapshot.iter().enumerate() {
        set_text(p.header, &format!("{}. {}", idx + 1, p.name));
        let (text, color) = match cfg.search_provider_status(&p.id) {
            crate::config::SearchProviderStatus::Active => (crate::i18n::t_current(crate::i18n::Key::Ready), theme::SUCCESS),
            crate::config::SearchProviderStatus::Disabled => (crate::i18n::t_current(crate::i18n::Key::Disabled), theme::DISABLED),
            crate::config::SearchProviderStatus::Unconfigured => {
                let text = match p.id.as_str() {
                    "tavily" => crate::i18n::t_current(crate::i18n::Key::MissingKey),
                    "firecrawl" if cfg.firecrawl_url.trim().is_empty() => crate::i18n::t_current(crate::i18n::Key::MissingAddress),
                    "camofox" => crate::i18n::t_current(crate::i18n::Key::MissingAddress),
                    _ => crate::i18n::t_current(crate::i18n::Key::MissingKey),
                };
                (text, theme::WARN)
            }
        };
        set_text(p.status, text);
        PROVIDER_STATUS_COLOR.with_borrow_mut(|m| { m.insert(p.status.0 as isize, color); });
        unsafe {
            let _ = InvalidateRect(p.status, None, true);
            let _ = InvalidateRect(p.toggle, None, true);
            let _ = EnableWindow(p.up, idx > 0);
            let _ = EnableWindow(p.down, idx + 1 < count);
        }
    }
}

/// Recoloca las tarjetas en el orden actual del borrador y reordena el
/// tabulado: el primer control de la primera tarjeta queda el primero
/// (se traen a `HWND_TOP` en orden inverso, que es como Win32 tabula).
fn layout_providers() {
    let Some(u) = ui() else { return };
    let dpi = u.dpi;
    let s = |v: i32| scale(v, dpi);
    let (edit_h, edit_y_off) = edit_metrics(u.font, dpi);
    let move_hwnd = |h: HWND, x: i32, y: i32, w: i32, hgt: i32| unsafe {
        let _ = SetWindowPos(h, HWND_TOP, s(x), s(y), s(w), s(hgt), SWP_NOACTIVATE);
    };
    // Copia de los controles antes de moverlos: `SetWindowPos` puede
    // reentrar en `wndproc` y no debe hacerse bajo un préstamo de
    // `PROVIDERS`.
    struct Layout {
        fields: Vec<HWND>,
        labels: Vec<HWND>,
        help: Option<HWND>,
        toggle: HWND,
        up: HWND,
        down: HWND,
        status: HWND,
        header: HWND,
    }
    let snapshot: Vec<Layout> = PROVIDERS.with_borrow(|providers| {
        providers
            .iter()
            .map(|p| Layout { fields: p.fields.clone(), labels: p.labels.clone(), help: p.help, toggle: p.toggle, up: p.up, down: p.down, status: p.status, header: p.header })
            .collect()
    });
    // Repintar la zona anterior y la nueva de cada marco al mover: el
    // padre dibuja FRAMES, que no se mueve solo con el EDIT.
    let mut repainted: Vec<(RECT, RECT)> = Vec::new();
    for (idx, p) in snapshot.iter().enumerate().rev() {
        let top = PROV_TOP + idx as i32 * PROV_STEP;
        let two = p.fields.len() > 1;
        // Campos: el último primero, para que el primero quede el último en Z.
        for (fi, h) in p.fields.iter().enumerate().rev() {
            let (x, w) = if !two { (200, 500) } else if fi == 0 { (200, 240) } else { (452, 248) };
            let new_frame = RECT { left: s(x), top: s(top + 66), right: s(x + w), bottom: s(top + 98) };
            let old_frame = FRAMES.with_borrow(|v| v.iter().find(|(fh, _)| fh == h).map(|(_, r)| *r));
            move_hwnd(*h, x + 10, top + 66 + edit_y_off, w - 20, edit_h);
            FRAMES.with_borrow_mut(|v| {
                if let Some(entry) = v.iter_mut().find(|(fh, _)| fh == h) {
                    entry.1 = new_frame;
                }
            });
            if let Some(old) = old_frame {
                if old != new_frame {
                    repainted.push((old, new_frame));
                }
            }
        }
        if let Some(help) = p.help { move_hwnd(help, 200, top + 100, 500, 20); }
        for (li, h) in p.labels.iter().enumerate().rev() {
            let (x, w) = if !two { (200, 500) } else if li == 0 { (200, 240) } else { (452, 248) };
            move_hwnd(*h, x, top + 44, w, 20);
        }
        move_hwnd(p.down, 672, top, 28, 32);
        move_hwnd(p.up, 644, top, 28, 32);
        move_hwnd(p.toggle, 592, top, 52, 32);
        move_hwnd(p.status, 462, top, 130, 32);
        move_hwnd(p.header, 200, top, 170, 32);
    }
    for (old, new) in repainted {
        unsafe {
            let _ = InvalidateRect(u.hwnd, Some(&old), false);
            let _ = InvalidateRect(u.hwnd, Some(&new), false);
        }
    }
    refresh_provider_statuses();
}

/// Rectángulo exterior para que el cliente mida 720×600 a 96 ppp escalados
/// a `dpi`. Los bordes no escalan en proporción al cliente, así que usar
/// el tamaño exterior sugerido (o `AdjustWindowRect`, que usa el dpi del
/// sistema) dejaba el cliente 2–14 px más pequeño y Guardar/Cancelar
/// tocando el borde inferior. Función pura: no depende del dpi real de la
/// ventana ni de ningún estado.
fn window_rect_for_dpi(dpi: u32) -> RECT {
    let mut r = RECT { left: 0, top: 0, right: scale(720, dpi), bottom: scale(600, dpi) };
    let style = WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let _ = unsafe { AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi) };
    r
}

/// Reescala la ventana y todos sus hijos de `old_dpi` a `new_dpi`,
/// siguiendo el rectángulo sugerido `rect`. Se usa desde `WM_DPICHANGED`
/// (con el rectángulo y el dpi reales) y desde las pruebas (simulados):
/// nunca lee `GetDpiForWindow`, así que el cambio es reproducible fuera
/// de pantalla. No envía mensajes a la ventana dentro de un préstamo de
/// ningún `RefCell`: se copia todo lo necesario primero.
fn rescale_to_dpi(hwnd: HWND, new_dpi: u32, rect: RECT) {
    let Some(old_u) = ui() else { return };
    if new_dpi == old_u.dpi || new_dpi == 0 {
        return;
    }
    let old_fonts = [old_u.font, old_u.small, old_u.bold, old_u.title_font, old_u.origin_font, old_u.section_font];
    let new_fonts = make_fonts(new_dpi);
    let new_fonts_arr = [new_fonts.0, new_fonts.1, new_fonts.2, new_fonts.3, new_fonts.4, new_fonts.5];
    let designs: Vec<DesignEntry> = DESIGN.with_borrow(|d| d.clone());
    let design_frames: Vec<DesignFrameEntry> = DESIGN_FRAMES.with_borrow(|v| v.clone());
    let (provider_fields, provider_owned): (Vec<HWND>, Vec<HWND>) = PROVIDERS.with_borrow(|ps| {
        let fields: Vec<HWND> = ps.iter().flat_map(|p| p.fields.clone()).collect();
        let mut owned: Vec<HWND> = Vec::new();
        for p in ps.iter() {
            owned.extend([p.header, p.status, p.toggle, p.up, p.down]);
            owned.extend(p.labels.iter().copied());
            owned.extend(p.fields.iter().copied());
            if let Some(h) = p.help { owned.push(h); }
        }
        (fields, owned)
    });
    // (1) Ventana: `left`/`top` del rectángulo sugerido, pero ancho y
    //     alto recalculados desde el cliente de diseño (720×600) con el
    //     dpi nuevo: el tamaño exterior sugerido no conserva el cliente.
    //     `Ui` pasa a las fuentes nuevas, sin borrar las antiguas todavía.
    let outer = window_rect_for_dpi(new_dpi);
    let _ = unsafe { SetWindowPos(hwnd, None, rect.left, rect.top, outer.right - outer.left, outer.bottom - outer.top, SWP_NOZORDER | SWP_NOACTIVATE) };
    UI.with_borrow_mut(|state| {
        if let Some(u) = state.as_mut() {
            u.dpi = new_dpi;
            u.font = new_fonts.0;
            u.small = new_fonts.1;
            u.bold = new_fonts.2;
            u.title_font = new_fonts.3;
            u.origin_font = new_fonts.4;
            u.section_font = new_fonts.5;
        }
    });
    let (edit_h, edit_y_off) = edit_metrics(new_fonts.0, new_dpi);
    let move_hwnd = |h: HWND, x: i32, y: i32, w: i32, hgt: i32| unsafe {
        let _ = SetWindowPos(h, None, scale(x, new_dpi), scale(y, new_dpi), scale(w, new_dpi), scale(hgt, new_dpi), SWP_NOZORDER | SWP_NOACTIVATE);
    };
    // (2) EDITs ajenos a proveedores, desde su marco de diseño y con la
    //     altura de la fuente nueva; su marco se vuelve a escalar igual.
    let mut skip: Vec<HWND> = vec![old_u.model, old_u.reload_b, old_u.check];
    for (h, fr) in &design_frames {
        if provider_fields.contains(h) || *h == old_u.model {
            skip.push(*h);
            continue;
        }
        if *h == old_u.language {
            // Combo de idioma: como el desplegable de modelo, altura de
            // fuente + 6 dentro de su marco de 32 px.
            skip.push(*h);
            move_hwnd(*h, fr.left, fr.top + (32 - (edit_h + 6)) / 2, fr.right - fr.left, edit_h + 6);
            let _ = send(*h, CB_SETITEMHEIGHT, (-1i32) as usize, scale(edit_h, new_dpi) as isize);
            let scaled = RECT { left: scale(fr.left, new_dpi), top: scale(fr.top, new_dpi), right: scale(fr.right, new_dpi), bottom: scale(fr.bottom, new_dpi) };
            FRAMES.with_borrow_mut(|v| {
                if let Some(entry) = v.iter_mut().find(|(fh, _)| fh == h) {
                    entry.1 = scaled;
                }
            });
            continue;
        }
        skip.push(*h);
        move_hwnd(*h, fr.left + 10, fr.top + edit_y_off, fr.right - fr.left - 20, edit_h);
        let scaled = RECT { left: scale(fr.left, new_dpi), top: scale(fr.top, new_dpi), right: scale(fr.right, new_dpi), bottom: scale(fr.bottom, new_dpi) };
        FRAMES.with_borrow_mut(|v| {
            if let Some(entry) = v.iter_mut().find(|(fh, _)| fh == h) {
                entry.1 = scaled;
            }
        });
    }
    // (3) Fila del desplegable: anchos medidos con la fuente nueva y
    //     «Comprobar» dentro de la tarjeta, como al crearla.
    let (reload_w_logical, check_w_logical) = {
        let dc = unsafe { CreateCompatibleDC(None) };
        let widths = (measured_button_width(dc, new_fonts.0, crate::i18n::t_current(crate::i18n::Key::RefreshList), new_dpi, 132), measured_button_width(dc, new_fonts.0, crate::i18n::t_current(crate::i18n::Key::Check), new_dpi, 84));
        let _ = unsafe { DeleteDC(dc) };
        widths
    };
    let combo_w = 500 - 12 - reload_w_logical;
    let combo_h = edit_h + 6;
    let combo_y = 230 + (32 - combo_h) / 2;
    move_hwnd(old_u.model, 200, combo_y, combo_w, combo_h);
    let _ = send(old_u.model, CB_SETITEMHEIGHT, (-1i32) as usize, scale(edit_h, new_dpi) as isize);
    move_hwnd(old_u.reload_b, 200 + combo_w + 12, 230, reload_w_logical, 32);
    let frame = RECT { left: scale(200, new_dpi), top: scale(230, new_dpi), right: scale(200 + combo_w, new_dpi), bottom: scale(230 + 32, new_dpi) };
    FRAMES.with_borrow_mut(|v| {
        if let Some(entry) = v.iter_mut().find(|(fh, _)| fh == &old_u.model) {
            entry.1 = frame;
        }
    });
    let card_lay = card_layout(
        &RECT { left: scale(200, new_dpi), top: scale(286, new_dpi), right: scale(700, new_dpi), bottom: scale(286, new_dpi) + scale(84, new_dpi) },
        new_dpi,
        scale(check_w_logical, new_dpi),
    );
    let to_logical = |v: i32| v * 96 / new_dpi as i32;
    move_hwnd(old_u.check, to_logical(card_lay.check.left), to_logical(card_lay.check.top), to_logical(card_lay.check.right - card_lay.check.left), to_logical(card_lay.check.bottom - card_lay.check.top));
    // (4) Resto de hijos, desde su rectángulo de diseño a 96 ppp.
    for (h, (x, y, w, hgt)) in &designs {
        if skip.contains(h) || provider_owned.contains(h) {
            continue;
        }
        move_hwnd(*h, *x, *y, *w, *hgt);
    }
    // (5) Proveedores por el orden actual del borrador: `layout_providers`
    //     recoloca campos, etiquetas y botones y rehace sus marcos.
    layout_providers();
    // (6) Fuente nueva equivalente para cada hijo (tabla de 6 pares), con
    //     la del EDIT interior del desplegable incluida; sin mostrar
    //     ninguno de los ocultos: `WM_SETFONT` no cambia la visibilidad.
    let mut targets = all_children(hwnd);
    let inner = unsafe { FindWindowExW(old_u.model, HWND::default(), w!("EDIT"), None).unwrap_or_default() };
    if !inner.0.is_null() {
        targets.push(inner);
    }
    for h in targets {
        let cur = HFONT(send(h, WM_GETFONT, 0, 0) as *mut _);
        if let Some(pos) = old_fonts.iter().position(|f| *f == cur) {
            set_font(h, new_fonts_arr[pos]);
        }
    }
    // El paso (6) puede hacer crecer el combo de idioma (el cambio de
    // fuente lo recalcula): se reaplica su altura de ítem, como al
    // crearlo tras fijar la fuente.
    let _ = send(old_u.language, CB_SETITEMHEIGHT, (-1i32) as usize, scale(edit_h, new_dpi) as isize);
    move_hwnd(old_u.language, 200, 358 + (32 - (edit_h + 6)) / 2, 500, edit_h + 6);
    // (7) Solo ahora se liberan las fuentes antiguas y se repinta.
    for f in old_fonts {
        let _ = unsafe { DeleteObject(f) };
    }
    for h in all_children(hwnd) {
        let _ = unsafe { InvalidateRect(h, None, true) };
    }
    let _ = unsafe { InvalidateRect(hwnd, None, true) };
}

fn set_font(h: HWND, f: HFONT) {
    send(h, WM_SETFONT, f.0 as usize, 1);
}

/// Las seis fuentes de la ventana, en el orden de `Ui`:
/// base, pequeña, negrita, título, origen y sección.
fn make_fonts(dpi: u32) -> (HFONT, HFONT, HFONT, HFONT, HFONT, HFONT) {
    (
        make_font(13, dpi, false),
        make_font(12, dpi, false),
        make_font(13, dpi, true),
        make_font(15, dpi, true),
        make_font(11, dpi, false),
        make_font(20, dpi, true),
    )
}

/// Altura lógica de un EDIT de una línea y su desplazamiento dentro del
/// marco de 32 px, según la fuente base: mismo cálculo que al crear.
fn edit_metrics(font: HFONT, dpi: u32) -> (i32, i32) {
    let dc = unsafe { CreateCompatibleDC(None) };
    let old = unsafe { SelectObject(dc, font) };
    let mut tm = TEXTMETRICW::default();
    let _ = unsafe { GetTextMetricsW(dc, &mut tm) };
    unsafe { SelectObject(dc, old); let _ = DeleteDC(dc); }
    let h = (tm.tmHeight * 96 / dpi as i32).max(1);
    (h, (32 - h) / 2)
}

/// Guarda el rectángulo de diseño (lógicos a 96 ppp) de un hijo.
fn record_design(h: HWND, x: i32, y: i32, w: i32, hgt: i32) {
    DESIGN.with_borrow_mut(|d| {
        if let Some(entry) = d.iter_mut().find(|(hw, _)| *hw == h) {
            entry.1 = (x, y, w, hgt);
        } else {
            d.push((h, (x, y, w, hgt)));
        }
    });
}

/// Todos los hijos directos de `hwnd`, visibles o no.
fn all_children(hwnd: HWND) -> Vec<HWND> {
    let mut out = Vec::new();
    unsafe {
        let mut after = HWND::default();
        while let Ok(child) = FindWindowExW(hwnd, after, None, None) {
            after = child;
            out.push(child);
        }
    }
    out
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

/// Texto de aviso recortado con elipsis si no cabe en una línea: red de
/// seguridad para los mensajes con texto variable (errores del servidor,
/// número de modelos…), para que nunca salgan cortados a media frase.
fn fit_note(u: &Ui, text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut rc = RECT::default();
    if unsafe { GetClientRect(u.note, &mut rc) }.is_err() || rc.right <= rc.left {
        return text.to_string();
    }
    let avail = rc.right - rc.left;
    let dc = unsafe { CreateCompatibleDC(None) };
    if dc.0.is_null() {
        return text.to_string();
    }
    let fits = |s: &str| measure_text(dc, u.font, s) <= avail;
    let out = if fits(text) {
        text.to_string()
    } else {
        let mut prefix = String::new();
        for ch in text.chars() {
            let candidate = format!("{prefix}{ch}…");
            if !fits(&candidate) {
                break;
            }
            prefix.push(ch);
        }
        format!("{prefix}…")
    };
    let _ = unsafe { DeleteDC(dc) };
    out
}

fn set_note(u: &Ui, text: &str, error: bool) {
    NOTE_ERROR.set(error);
    set_text(u.note, &fit_note(u, text));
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

/// Ancho lógico de un botón según su texto (medido en píxeles físicos y
/// convertido), con 48 px de margen: nunca se corta el texto.
fn measured_button_width(dc: HDC, font: HFONT, text: &str, dpi: u32, min: i32) -> i32 {
    (measure_text(dc, font, text) * 96 / dpi as i32 + 48).max(min)
}

/// Subclase del desplegable: tras el pintado original tapa el anillo
/// exterior con el color FIELD y dibuja la flecha, para que solo se
/// vea el marco del padre (PrintWindow ignora SetWindowRgn). El combo
/// sin EDIT interior (idioma) no tiene quien pinte su fondo: se
/// rellena todo con FIELD y se dibuja el texto seleccionado y la
/// flecha, como un campo. El foco lo indica el borde de acento del
/// padre, como en los EDIT.
extern "system" fn combo_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, u_id: usize, _: usize) -> LRESULT {
    unsafe {
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(h, Some(combo_proc), u_id);
            return DefSubclassProc(h, msg, wp, lp);
        }
        let r = DefSubclassProc(h, msg, wp, lp);
        // PrintWindow pinta con WM_PRINT, no con WM_PAINT: hay que tapar
        // el anillo en ambos. En WM_PRINT el DC viene en `lp`.
        // WM_PRINT real es 133 (0x85); la constante de `windows` 0.58
        // vale 791, así que se compara con el literal.
        let from_print = msg == 133;
        if msg != WM_PAINT && !from_print {
            return r;
        }
        let mut rc = RECT::default();
        if GetClientRect(h, &mut rc).is_err() || rc.right <= 0 || rc.bottom <= 0 {
            return r;
        }
        let dpi = ui().map(|u| u.dpi).unwrap_or_else(|| GetDpiForWindow(h));
        let s = |v| scale(v, dpi);
        let t = s(2).max(1);
        let dc = if from_print { HDC(lp.0 as *mut _) } else { GetDC(h) };
        if dc.0.is_null() {
            return r;
        }
        let w = rc.right;
        let hgt = rc.bottom;
        let strip = s(17).max(t + 1);
        if FindWindowExW(h, HWND::default(), w!("EDIT"), None).unwrap_or_default().0.is_null() {
            // Sin EDIT: Windows pinta el gris nativo de la parte de
            // selección. Se repinta todo con FIELD, el texto elegido
            // con la fuente del control (margen de 10 px de diseño
            // más el relleno interno del EDIT, medido: 13 lógicos)
            // y la flecha.
            theme::fill_rect_color(dc, &RECT { left: 0, top: 0, right: w, bottom: hgt }, theme::FIELD);
            let font = HFONT(send(h, WM_GETFONT, 0, 0) as *mut _);
            if !font.0.is_null() {
                theme::text(
                    dc, font, &selected_model_text(h),
                    &RECT { left: s(13), top: 0, right: w - strip, bottom: hgt },
                    theme::FG, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
                );
            }
        } else {
            // Con EDIT interior (modelo): anillo exterior de 2 px
            // lógicos en FIELD y banda de la flecha en FIELD para
            // que no se vea el botón nativo.
            theme::fill_rect_color(dc, &RECT { left: 0, top: 0, right: w, bottom: t }, theme::FIELD);
            theme::fill_rect_color(dc, &RECT { left: 0, top: hgt - t, right: w, bottom: hgt }, theme::FIELD);
            theme::fill_rect_color(dc, &RECT { left: 0, top: t, right: t, bottom: hgt - t }, theme::FIELD);
            theme::fill_rect_color(dc, &RECT { left: w - t, top: t, right: w, bottom: hgt - t }, theme::FIELD);
            theme::fill_rect_color(dc, &RECT { left: w - strip, top: 0, right: w, bottom: hgt }, theme::FIELD);
        }
        let arrow = RECT { left: w - strip + t, top: t, right: w - t, bottom: hgt - t };
        let ifont = theme::icon_font(dpi);
        theme::glyph(dc, ifont, '\u{e70d}', &arrow, theme::FG);
        let _ = DeleteObject(ifont);
        if !from_print {
            let _ = ReleaseDC(h, dc);
        }
        r
    }
}

/// Subclase del EDIT interior del desplegable: pinta por encima del
/// padre, así que tapa con FIELD su borde superior e izquierdo (los
/// que coinciden con el anillo del desplegable).
extern "system" fn edit_frame_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, u_id: usize, _: usize) -> LRESULT {
    unsafe {
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(h, Some(edit_frame_proc), u_id);
            return DefSubclassProc(h, msg, wp, lp);
        }
        let r = DefSubclassProc(h, msg, wp, lp);
        let from_print = msg == 133;
        if msg != WM_PAINT && !from_print {
            return r;
        }
        let mut rc = RECT::default();
        if GetClientRect(h, &mut rc).is_err() || rc.right <= 0 || rc.bottom <= 0 {
            return r;
        }
        let dpi = ui().map(|u| u.dpi).unwrap_or_else(|| GetDpiForWindow(h));
        let t = scale(2, dpi).max(1);
        let dc = if from_print { HDC(lp.0 as *mut _) } else { GetDC(h) };
        if dc.0.is_null() {
            return r;
        }
        // El borde del EDIT está fuera de su área cliente: se pinta con
        // coordenadas negativas para cubrir también el marco.
        theme::fill_rect_color(dc, &RECT { left: -4, top: -4, right: rc.right + 4, bottom: t }, theme::FIELD);
        theme::fill_rect_color(dc, &RECT { left: -4, top: -4, right: t, bottom: rc.bottom + 4 }, theme::FIELD);
        theme::fill_rect_color(dc, &RECT { left: -4, top: rc.bottom, right: rc.right + 4, bottom: rc.bottom + 4 }, theme::FIELD);
        if !from_print {
            let _ = ReleaseDC(h, dc);
        }
        r
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum VisionUi {
    Yes,
    No,
    Unknown,
    /// Declarado solo texto pero sin comprobar: no se afirma que no
    /// vea imágenes; la primera captura lo comprobará.
    DeclaredTextOnly,
    Checking,
    /// Envío de la imagen desactivado, con el modelo comprobado o
    /// declarado como con visión.
    OffSees,
    /// Envío de la imagen desactivado sin saber si el modelo ve.
    Off,
}

impl VisionUi {
    fn title(self) -> String {
        match self {
            Self::Yes => crate::i18n::t_current(crate::i18n::Key::VisionHas).to_string(),
            Self::No => crate::i18n::t_current(crate::i18n::Key::VisionNo).to_string(),
            Self::Unknown => crate::i18n::t_current(crate::i18n::Key::VisionUnconfirmedCard).to_string(),
            Self::DeclaredTextOnly => crate::i18n::t_current(crate::i18n::Key::VisionUnconfirmedCard).to_string(),
            Self::Checking => crate::i18n::t_current(crate::i18n::Key::CheckingCard).to_string(),
            Self::OffSees | Self::Off => crate::i18n::t_current(crate::i18n::Key::VisionOffTitle).to_string(),
        }
    }
    fn subtitle(self) -> String {
        match self {
            Self::Yes => crate::i18n::t_current(crate::i18n::Key::SendImageSubtitle).to_string(),
            Self::No => crate::i18n::t_current(crate::i18n::Key::ReadOcrSubtitle).to_string(),
            Self::Unknown => crate::i18n::t_current(crate::i18n::Key::PressCheckSubtitle).to_string(),
            Self::DeclaredTextOnly => crate::i18n::t_current(crate::i18n::Key::FirstCaptureSubtitle).to_string(),
            Self::Checking => crate::i18n::t_current(crate::i18n::Key::ConsultingSubtitle).to_string(),
            Self::OffSees => crate::i18n::t_current(crate::i18n::Key::VisionOffSeesSubtitle).to_string(),
            Self::Off => crate::i18n::t_current(crate::i18n::Key::VisionOffSubtitle).to_string(),
        }
    }
    /// Verde = sí, ámbar = no (no es un error), gris = sin confirmar, acento = comprobando.
    fn color(self) -> COLORREF {
        match self {
            Self::Yes => theme::SUCCESS,
            Self::No => theme::WARN,
            Self::Unknown | Self::DeclaredTextOnly | Self::Off | Self::OffSees => theme::MUTED,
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
            Self::Unknown | Self::DeclaredTextOnly | Self::Off | Self::OffSees => '\u{e78b}',
            Self::Checking => '\u{e838}',
        }
    }
}

/// Estado de visión para un endpoint y un modelo explícitos: el llamante
/// decide qué modelo mirar (en `CBN_SELCHANGE`, el seleccionado). Con el
/// envío desactivado manda el interruptor de la ventana: `Off` (o
/// `OffSees` si se sabe que el modelo ve), sin guardar nada.
fn vision_state_for(endpoint: &str, model: &str, use_vision: bool) -> (VisionUi, Option<String>) {
    if CHECKING.get() {
        return (VisionUi::Checking, None);
    }
    if !use_vision {
        return (
            if matches!(vision_state_underlying(endpoint, model).0, VisionUi::Yes) {
                VisionUi::OffSees
            } else {
                VisionUi::Off
            },
            None,
        );
    }
    vision_state_underlying(endpoint, model)
}

/// Estado comprobado o declarado, sin mirar el interruptor.
fn vision_state_underlying(endpoint: &str, model: &str) -> (VisionUi, Option<String>) {
    let key = format!("{}|{}", endpoint.trim(), model.trim());
    if let Some(checked) = Config::load().vision_checked.get(&key) {
        return if *checked { (VisionUi::Yes, Some(crate::i18n::t_current(crate::i18n::Key::CheckedOrigin).to_string())) } else { (VisionUi::No, Some(crate::i18n::t_current(crate::i18n::Key::CheckedOrigin).to_string())) };
    }
    if let Some(Some(declared)) = DECLARED.with_borrow(|d| d.get(&key).copied()) {
        return if declared {
            (VisionUi::Yes, Some(crate::i18n::t_current(crate::i18n::Key::DeclaredOrigin).to_string()))
        } else {
            // Declarado solo texto sin comprobar: no se afirma «sin
            // visión»; la primera captura lo comprobará.
            (VisionUi::DeclaredTextOnly, Some(crate::i18n::t_current(crate::i18n::Key::ServerTextOnlyOrigin).to_string()))
        };
    }
    (VisionUi::Unknown, None)
}

fn vision_state(u: &Ui) -> (VisionUi, Option<String>) {
    vision_state_for(&window_text(u.endpoint), &window_text(u.model), u.vision_state)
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
/// y «Comprobar» dentro, a la derecha y centrado; su ancho (en píxeles
/// físicos) se mide según su texto al crear la ventana.
fn card_layout(rc: &RECT, dpi: u32, check_w: i32) -> CardLayout {
    let s = |v| scale(v, dpi);
    let h = rc.bottom - rc.top;
    let icon = RECT { left: rc.left + s(12), top: rc.top + (h - s(32)) / 2, right: rc.left + s(12) + s(32), bottom: rc.top + (h - s(32)) / 2 + s(32) };
    let check = RECT { left: rc.right - check_w - s(12), top: rc.top + (h - s(32)) / 2, right: rc.right - s(12), bottom: rc.top + (h - s(32)) / 2 + s(32) };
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
            let lay = card_layout(&rc, u.dpi, scale(104, u.dpi));
            // Todo el rectángulo antes del redondeado: sin esto las
            // esquinas salen blancas (el rectángulo redondeado no las
            // rellena y WM_ERASEBKGND no pinta nada).
            theme::fill_rect_color(dc, &rc, theme::BG);
            theme::round_rect_bordered(dc, &rc, state.bg(), state.color(), scale(6, u.dpi));
            theme::round_rect_fill(dc, &lay.icon, state.color(), lay.icon.bottom - lay.icon.top);
            let ifont = theme::icon_font(u.dpi);
            theme::glyph(dc, ifont, state.glyph(), &lay.icon, COLORREF(0xffffff));
            let _ = DeleteObject(ifont);
            let title = state.title();
            theme::text(dc, u.title_font, &title, &lay.title, theme::FG, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            let subtitle = state.subtitle();
            theme::text(dc, u.small, &subtitle, &lay.subtitle, theme::MUTED, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            if let Some(o) = origin {
                theme::text(dc, u.origin_font, &o, &lay.origin, theme::MUTED, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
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
        let title = state.title();
        set_text(u.card, &title);
        unsafe {
            let _ = InvalidateRect(u.card, None, true);
        }
    }
}

/// El chat activó el envío (guardándolo ya en disco): si Ajustes está
/// abierto, su interruptor y su tarjeta reflejan el cambio, para que un
/// «Guardar» posterior no lo vuelva a apagar.
pub(crate) fn vision_enabled_from_chat() {
    let Some(u) = ui() else { return };
    UI.with_borrow_mut(|state| {
        if let Some(s) = state.as_mut() {
            s.vision_state = true;
        }
    });
    unsafe {
        let _ = InvalidateRect(u.vision_on, None, true);
    }
    update_vision_status();
}

/// Actualiza la tarjeta con un endpoint y un modelo dados (sin releer los
/// controles, para que el seleccionado mande sobre el texto anterior).
fn update_vision_for(u: &Ui, endpoint: &str, model: &str) {
    let (state, _) = vision_state_for(endpoint, model, u.vision_state);
    let title = state.title();
    set_text(u.card, &title);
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
        // 600 lógicos: las tres tarjetas de proveedor caben en Búsqueda
        // web (172 + 3×122) y en 1080p al 150 % hay margen tras la barra
        // de título y la de tareas (1080·1,5 = 1620 > 600·1,5 + título).
        // Exterior desde el cliente de diseño con este dpi, no con el del
        // sistema: en pruebas se crea a 96/144 con cualquier dpi real.
        let r = window_rect_for_dpi(dpi);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let (x, y) = if offscreen {
            (-s(2000), -s(2000))
        } else {
            ((GetSystemMetrics(SM_CXSCREEN) - w) / 2, (GetSystemMetrics(SM_CYSCREEN) - h) / 2)
        };
        let ex = if offscreen { WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW } else { WS_EX_CONTROLPARENT };
        let title_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::SettingsTitle));
        let Ok(hwnd) = CreateWindowExW(ex, CLASS, PCWSTR(title_w.as_ptr()), style, x, y, w, h, None, None, instance(), None) else {
            return;
        };
        apply_dark(hwnd);
        send(hwnd, WM_SETICON, ICON_SMALL as usize, icon(s(16)).0 as isize);
        DESIGN.with_borrow_mut(|v| v.clear());
        DESIGN_FRAMES.with_borrow_mut(|v| v.clear());
        let (font, small, bold, title_font, origin_font, section_font) = make_fonts(dpi);
        let child = |class: PCWSTR, text: &str, style: u32, ex: u32, id: usize, x: i32, y: i32, w: i32, h: i32| {
            let t = wide(text);
            let c = CreateWindowExW(WINDOW_EX_STYLE(ex), class, PCWSTR(t.as_ptr()), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), s(x), s(y), s(w), s(h), hwnd, HMENU(id as *mut _), instance(), None).unwrap_or_default();
            set_font(c, font);
            record_design(c, x, y, w, h);
            c
        };
        // Título de sección (20 semibold) y ayuda (12, MUTED).
        let section_title = |m: &mut Vec<HWND>, text: &str, y: i32| {
            let h = child(w!("STATIC"), text, 0, 0, 0, 200, y, 400, 28);
            set_font(h, section_font);
            m.push(h);
        };
        let help = |m: &mut Vec<HWND>, text: &str, y: i32, w: i32| -> HWND {
            let h = child(w!("STATIC"), text, 0, 0, 0, 200, y, w, 20);
            set_font(h, small);
            HELP.with_borrow_mut(|v| v.push(h));
            m.push(h);
            h
        };
        let label = |m: &mut Vec<HWND>, text: &str, y: i32, w: i32| -> HWND {
            let h = child(w!("STATIC"), text, 0, 0, 0, 200, y, w, 20);
            set_font(h, small);
            m.push(h);
            h
        };
        // Un EDIT de una línea no centra el texto: altura exacta de la
        // fuente (tmHeight) y centrado dentro del marco de 32 px.
        let (edit_h, edit_y_off) = edit_metrics(font, dpi);
        // EDIT sin borde dentro de un marco de 32 px (10 px de margen
        // interior, centrado en vertical): el padre dibuja el marco.
        let field = |m: &mut Vec<HWND>, text: &str, style: u32, ex: u32, x: i32, y: i32, w: i32| {
            let h = child(w!("EDIT"), text, style, ex, 0, x + 10, y + edit_y_off, w - 20, edit_h);
            FRAMES.with_borrow_mut(|v| v.push((h, RECT { left: s(x), top: s(y), right: s(x + w), bottom: s(y + 32) })));
            DESIGN_FRAMES.with_borrow_mut(|v| v.push((h, RECT { left: x, top: y, right: x + w, bottom: y + 32 })));
            m.push(h);
            h
        };
        let cfg = Config::load();
        crate::i18n::set_from_config_value(&cfg.ui_language);
        let tab = WS_TABSTOP.0;
        // Navegación lateral.
        let nav = [
            child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::NavModel), tab | BS_OWNERDRAW as u32, 0, ID_NAV_MODELO, 12, 16, 156, 40),
            child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::NavCapture), tab | BS_OWNERDRAW as u32, 0, ID_NAV_CAPTURA, 12, 64, 156, 40),
            child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::NavSearch), tab | BS_OWNERDRAW as u32, 0, ID_NAV_BUSQUEDA, 12, 112, 156, 40),
        ];
        let mut secs: [Vec<HWND>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        // Sección Modelo.
        let m = &mut secs[SECTION_MODELO];
        section_title(m, crate::i18n::t_current(crate::i18n::Key::NavModel), 16);
        help(m, crate::i18n::t_current(crate::i18n::Key::ModelHelp), 46, 500);
        label(m, crate::i18n::t_current(crate::i18n::Key::EndpointLabel), 76, 500);
        let endpoint = field(m, &cfg.endpoint, tab | ES_AUTOHSCROLL as u32, 0, 200, 98, 500);
        label(m, crate::i18n::t_current(crate::i18n::Key::ApiKeyLabel), 142, 500);
        let key = field(m, &cfg.api_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, 200, 164, 500);
        label(m, crate::i18n::t_current(crate::i18n::Key::NavModel), 208, 500);
        // «Actualizar lista» y «Comprobar»: ancho según su texto; el
        // desplegable ocupa el resto de la línea, a 32 px de alto.
        let (reload_w_logical, check_w_logical) = {
            let dc = CreateCompatibleDC(None);
            let widths = (measured_button_width(dc, font, crate::i18n::t_current(crate::i18n::Key::RefreshList), dpi, 132), measured_button_width(dc, font, crate::i18n::t_current(crate::i18n::Key::Check), dpi, 84));
            let _ = DeleteDC(dc);
            widths
        };
        let combo_w = 500 - 12 - reload_w_logical;
        // Como los demás campos: el padre dibuja el marco de 32 px y el
        // COMBOBOX va dentro, con altura de la fuente (texto centrado); la
        // subclase `combo_proc` tapa su borde nativo tras cada pintado.
        let combo_h = edit_h + 6;
        let combo_y = 230 + (32 - combo_h) / 2;
        let model = child(w!("COMBOBOX"), "", tab | WS_VSCROLL.0 | (CBS_DROPDOWN | CBS_AUTOHSCROLL) as u32, 0, 0, 200, combo_y, combo_w, combo_h);
        m.push(model);
        FRAMES.with_borrow_mut(|v| v.push((model, RECT { left: s(200), top: s(230), right: s(200 + combo_w), bottom: s(230 + 32) })));
        DESIGN_FRAMES.with_borrow_mut(|v| v.push((model, RECT { left: 200, top: 230, right: 200 + combo_w, bottom: 230 + 32 })));
        if SetWindowTheme(model, w!("DarkMode_CFD"), None).is_err() {
            let _ = SetWindowTheme(model, w!("DarkMode_Explorer"), None);
        }
        // Índice -1: la parte de edición y los ítems miden tmHeight.
        let _ = send(model, CB_SETITEMHEIGHT, (-1i32) as usize, s(edit_h) as isize);
        let _ = SetWindowPos(model, None, s(200), s(combo_y), s(combo_w), s(combo_h), SWP_NOZORDER | SWP_NOACTIVATE);
        let _ = SetWindowSubclass(model, Some(combo_proc), 2, 0);
        // El EDIT interior pinta después que el desplegable: también se
        // subclasa para que su borde no vuelva a asomar en el anillo.
        let edit_child = FindWindowExW(model, HWND::default(), w!("EDIT"), None).unwrap_or_default();
        if !edit_child.0.is_null() {
            let _ = SetWindowSubclass(edit_child, Some(edit_frame_proc), 3, 0);
        }
        set_text(model, &cfg.model);
        let reload_b = child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::RefreshList), tab | BS_OWNERDRAW as u32, 0, ID_RELOAD, 200 + combo_w + 12, 230, reload_w_logical, 32);
        m.push(reload_b);
        // Tarjeta de visión (500×84) con «Comprobar» dentro, a la derecha.
        // La tarjeta y el botón son hermanos solapados: WS_CLIPSIBLINGS
        // evita que uno pinte sobre el otro; la tarjeta se manda al fondo
        // tras crear el botón (ver abajo) para que quede encima.
        let t = wide("");
        let card = CreateWindowExW(WINDOW_EX_STYLE(0), CARD_CLASS, PCWSTR(t.as_ptr()), WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS, s(200), s(286), s(500), s(84), hwnd, None, instance(), None).unwrap_or_default();
        m.push(card);
        record_design(card, 200, 286, 500, 84);
        // card_layout devuelve píxeles físicos: se pasan a lógicos con el
        // factor dpi/96 (sin restar nada) y `child` los vuelve a escalar.
        let card_lay = card_layout(&RECT { left: s(200), top: s(286), right: s(700), bottom: s(286) + s(84) }, dpi, s(check_w_logical));
        let to_logical = |v: i32| v * 96 / dpi as i32;
        let check = child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::Check), tab | BS_OWNERDRAW as u32 | WS_CLIPSIBLINGS.0, 0, ID_CHECK, to_logical(card_lay.check.left), to_logical(card_lay.check.top), to_logical(card_lay.check.right - card_lay.check.left), to_logical(card_lay.check.bottom - card_lay.check.top));
        m.push(check);
        // Un hijo creado después queda DEBAJO en el orden Z: la tarjeta va
        // al fondo para que «Comprobar» quede encima (sin tocar el tab).
        let _ = SetWindowPos(card, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        // Sección Captura y chat.
        let c = &mut secs[SECTION_CAPTURA];
        section_title(c, crate::i18n::t_current(crate::i18n::Key::NavCapture), 16);
        help(c, crate::i18n::t_current(crate::i18n::Key::HotkeyHelp), 46, 500);
        label(c, crate::i18n::t_current(crate::i18n::Key::HotkeyLabel), 76, 500);
        let hot = field(c, &cfg.hotkey, tab | ES_AUTOHSCROLL as u32, 0, 200, 98, 500);
        help(c, crate::i18n::t_current(crate::i18n::Key::HotkeyExample), 142, 500);
        let vision_on = child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::SendImageOn), tab | BS_OWNERDRAW as u32, 0, ID_VISION_ON, 200, 172, 500, 32);
        c.push(vision_on);
        help(c, crate::i18n::t_current(crate::i18n::Key::VisionOcrHelp), 212, 500);
        label(c, crate::i18n::t_current(crate::i18n::Key::BrowserSearchLabel), 248, 500);
        let browser_search = field(c, &cfg.browser_search_url, tab | ES_AUTOHSCROLL as u32, 0, 200, 270, 500);
        help(c, crate::i18n::t_current(crate::i18n::Key::BrowserSearchHelp), 304, 500);
        // Idioma de la interfaz: etiqueta bilingüe para que se entienda
        // en cualquier idioma; el combo a y=358, como los demás campos.
        label(c, crate::i18n::t_current(crate::i18n::Key::LanguageLabel), 336, 500);
        let lang_combo_h = edit_h + 6;
        let lang_combo_y = 358 + (32 - lang_combo_h) / 2;
        let language = child(w!("COMBOBOX"), "", tab | WS_VSCROLL.0 | (CBS_DROPDOWNLIST) as u32, 0, 0, 200, lang_combo_y, 500, lang_combo_h);
        c.push(language);
        FRAMES.with_borrow_mut(|v| v.push((language, RECT { left: s(200), top: s(358), right: s(700), bottom: s(358 + 32) })));
        DESIGN_FRAMES.with_borrow_mut(|v| v.push((language, RECT { left: 200, top: 358, right: 700, bottom: 358 + 32 })));
        if SetWindowTheme(language, w!("DarkMode_CFD"), None).is_err() {
            let _ = SetWindowTheme(language, w!("DarkMode_Explorer"), None);
        }
        let _ = send(language, CB_SETITEMHEIGHT, (-1i32) as usize, s(edit_h) as isize);
        // Como el desplegable de modelo: al fijar la altura de ítem
        // Windows puede recalcularla; se reposiciona a su rectángulo
        // de diseño para que no quede banda gris ni texto pegado.
        let _ = SetWindowPos(language, None, s(200), s(lang_combo_y), s(500), s(lang_combo_h), SWP_NOZORDER | SWP_NOACTIVATE);
        let _ = SetWindowSubclass(language, Some(combo_proc), 2, 0);
        for text in [
            crate::i18n::t_current(crate::i18n::Key::SystemOption),
            crate::i18n::t_current(crate::i18n::Key::LanguageEnglish),
            crate::i18n::t_current(crate::i18n::Key::LanguageSpanish),
            crate::i18n::t_current(crate::i18n::Key::LanguageGalician),
        ] {
            let t = wide(text);
            let _ = send(language, CB_ADDSTRING, 0, t.as_ptr() as isize);
        }
        let _ = send(language, CB_SETCURSEL, language_index(&cfg.ui_language), 0);
        // Registro de diagnóstico: apagado por defecto, en esta sección
        // porque también registra el método de captura.
        let diag_on = child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::DiagLogOn), tab | BS_OWNERDRAW as u32, 0, ID_DIAG_ON, 200, 410, 500, 32);
        c.push(diag_on);
        help(c, crate::i18n::t_current(crate::i18n::Key::DiagLogHelp), 450, 500);
        let diag_open = child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::DiagOpenLog), tab | BS_OWNERDRAW as u32, 0, ID_DIAG_OPEN, 200, 480, 160, 32);
        c.push(diag_open);
        // Sección Búsqueda web: una tarjeta por proveedor, en el orden de
        // `cfg.search_providers`. El borrador vive en `PROVIDERS` hasta
        // «Guardar».
        let b = &mut secs[SECTION_BUSQUEDA];
        section_title(b, crate::i18n::t_current(crate::i18n::Key::NavSearch), 16);
        help(b, crate::i18n::t_current(crate::i18n::Key::WebHelp), 46, 500);
        help(b, crate::i18n::t_current(crate::i18n::Key::OnlyQueryHelp), 66, 500);
        let web_on = child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::WebOn), tab | BS_OWNERDRAW as u32, 0, ID_WEB_ON, 200, 96, 500, 32);
        b.push(web_on);
        help(b, crate::i18n::t_current(crate::i18n::Key::OrderHelp), 140, 500);
        // Segundo campo de una fila de dos: a x=452, como el resto.
        let field_second = |m: &mut Vec<HWND>, text: &str, style: u32, ex: u32, y: i32| {
            let h = child(w!("EDIT"), text, style, ex, 0, 452 + 10, y + edit_y_off, 248 - 20, edit_h);
            FRAMES.with_borrow_mut(|v| v.push((h, RECT { left: s(452), top: s(y), right: s(452 + 248), bottom: s(y + 32) })));
            DESIGN_FRAMES.with_borrow_mut(|v| v.push((h, RECT { left: 452, top: y, right: 700, bottom: y + 32 })));
            m.push(h);
            h
        };
        let label_second = |m: &mut Vec<HWND>, text: &str, y: i32| {
            let h = child(w!("STATIC"), text, 0, 0, 0, 452, y, 248, 20);
            set_font(h, small);
            m.push(h);
            h
        };
        let mut providers_ui: Vec<ProviderUi> = Vec::new();
        for (i, p) in crate::config::normalize_search_providers(&cfg.search_providers).into_iter().enumerate() {
            let top = PROV_TOP + i as i32 * PROV_STEP;
            // 512 = SS_CENTERIMAGE: el nombre se centra en vertical en la
            // misma fila que el interruptor.
            let header = child(w!("STATIC"), &format!("{}. {}", i + 1, provider_name(&p.id)), 512, 0, 0, 200, top, 170, 32);
            set_font(header, bold);
            b.push(header);
            // Alineados a la derecha con el borde de los campos (x=700):
            // estado justo a la izquierda del interruptor, todos a 32 px
            // de alto y centrados en vertical en la misma fila.
            // 1|512 = SS_RIGHT | SS_CENTERIMAGE: estado a la derecha y
            // centrado en vertical con el interruptor.
            let status = child(w!("STATIC"), "", 1 | 512, 0, 0, 462, top, 130, 32);
            set_font(status, small);
            b.push(status);
            let toggle = child(w!("BUTTON"), "", tab | BS_OWNERDRAW as u32, 0, ID_PROV_BASE + 3 * i, 592, top, 52, 32);
            b.push(toggle);
            let up = child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::MoveUp), tab | BS_OWNERDRAW as u32, 0, ID_PROV_BASE + 3 * i + 1, 644, top, 28, 32);
            b.push(up);
            let down = child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::MoveDown), tab | BS_OWNERDRAW as u32, 0, ID_PROV_BASE + 3 * i + 2, 672, top, 28, 32);
            b.push(down);
            let mut labels: Vec<HWND> = Vec::new();
            let mut fields: Vec<HWND> = Vec::new();
            let help_h: Option<HWND> = None;
            match p.id.as_str() {
                "tavily" => {
                    labels.push(label(b, crate::i18n::t_current(crate::i18n::Key::KeyLabel), top + 44, 500));
                    fields.push(field(b, &cfg.tavily_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, 200, top + 66, 500));
                }
                "firecrawl" => {
                    labels.push(label(b, crate::i18n::t_current(crate::i18n::Key::AddressLabel), top + 44, 240));
                    labels.push(label_second(b, crate::i18n::t_current(crate::i18n::Key::KeyLabel), top + 44));
                    fields.push(field(b, &cfg.firecrawl_url, tab | ES_AUTOHSCROLL as u32, 0, 200, top + 66, 240));
                    fields.push(field_second(b, &cfg.firecrawl_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, top + 66));
                }
                "camofox" => {
                    labels.push(label(b, crate::i18n::t_current(crate::i18n::Key::AddressLabel), top + 44, 240));
                    labels.push(label_second(b, crate::i18n::t_current(crate::i18n::Key::AccessKeyOptional), top + 44));
                    fields.push(field(b, &cfg.camofox_url, tab | ES_AUTOHSCROLL as u32, 0, 200, top + 66, 240));
                    fields.push(field_second(b, &cfg.camofox_key(), tab | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32, 0, top + 66));
                    // El ejemplo va dentro del campo (cue banner), no como
                    // ayuda pegada a la tarjeta siguiente.
                    let cue = wide(crate::i18n::t_current(crate::i18n::Key::CamofoxExample));
                    let _ = send(fields[0], EM_SETCUEBANNER, 1, cue.as_ptr() as isize);
                }
                _ => {}
            }
            let _ = EnableWindow(up, i > 0);
            let _ = EnableWindow(down, i + 1 < crate::config::SEARCH_PROVIDER_IDS.len());
            providers_ui.push(ProviderUi {
                id: p.id.clone(), name: provider_name(&p.id),
                enabled: p.enabled, header, status, toggle, up, down,
                toggle_id: ID_PROV_BASE + 3 * i, up_id: ID_PROV_BASE + 3 * i + 1, down_id: ID_PROV_BASE + 3 * i + 2,
                labels, fields, help: help_h,
            });
        }
        PROVIDERS.with_borrow_mut(|v| *v = providers_ui);
        let note = child(w!("STATIC"), "", 0, 0, 0, 200, 538, 500, 20);
        let save_b = child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::SettingsSave), tab | (BS_OWNERDRAW as u32) | (BS_DEFPUSHBUTTON as u32), 0, IDOK.0 as usize, 522, 560, 84, 32);
        let cancel_b = child(w!("BUTTON"), crate::i18n::t_current(crate::i18n::Key::SettingsCancel), tab | BS_OWNERDRAW as u32, 0, IDCANCEL.0 as usize, 612, 560, 88, 32);
        for h in [nav[0], nav[1], nav[2], reload_b, check, vision_on, web_on, diag_on, diag_open, save_b, cancel_b] {
            let _ = SetWindowSubclass(h, Some(button_proc), 1, 0);
        }
        let provider_buttons: Vec<HWND> = PROVIDERS.with_borrow(|providers| {
            providers.iter().flat_map(|p| [p.toggle, p.up, p.down]).collect()
        });
        for h in provider_buttons {
            let _ = SetWindowSubclass(h, Some(button_proc), 1, 0);
        }
        UI.set(Some(Ui {
            hwnd, owner, endpoint, key, model, hotkey: hot, vision_on, check, reload_b, save_b, cancel_b, web_on, diag_on,
            browser_search, language, note, card,
            dpi, font, small, bold, title_font, origin_font, section_font, nav, vision_state: cfg.use_vision, web_state: cfg.web_search, diag_state: cfg.diagnostics_log,
        }));
        SECTIONS.set(secs);
        CURRENT.set(SECTION_MODELO);
        show_section(SECTION_MODELO);
        refresh_provider_statuses();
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

/// Índice del combo de idioma para un valor de `Config.ui_language`.
fn language_index(value: &str) -> usize {
    match crate::i18n::UiLanguage::from_config(value) {
        crate::i18n::UiLanguage::System => 0,
        crate::i18n::UiLanguage::En => 1,
        crate::i18n::UiLanguage::Es => 2,
        crate::i18n::UiLanguage::Gl => 3,
    }
}

/// Valor de `Config.ui_language` para un índice del combo de idioma.
fn language_value(idx: isize) -> &'static str {
    match idx {
        1 => crate::i18n::LanguageCode::En.as_config_str(),
        2 => crate::i18n::LanguageCode::Es.as_config_str(),
        3 => crate::i18n::LanguageCode::Gl.as_config_str(),
        _ => "system",
    }
}

fn is_hot(h: HWND) -> bool {
    HOVER.with_borrow(|m| m.get(&(h.0 as isize)).copied().unwrap_or(false))
}

fn read(u: &Ui) -> Result<Config, (&'static str, usize, HWND)> {
    // `Config::load()` fresco: al guardar se conserva el `save_dir` que
    // haya en disco en ese momento (p. ej. el fijado desde el chat
    // mientras Ajustes está abierto). No se asigna nunca aquí.
    let mut c = Config::load();
    c.endpoint = window_text(u.endpoint).trim().into();
    c.model = window_text(u.model).trim().into();
    c.hotkey = window_text(u.hotkey).trim().into();
    c.use_vision = u.vision_state;
    c.web_search = u.web_state;
    c.diagnostics_log = u.diag_state;
    c.browser_search_url = window_text(u.browser_search).trim().into();
    c.ui_language = language_value(send(u.language, CB_GETCURSEL, 0, 0)).into();
    if !c.set_api_key(window_text(u.key).trim()) {
        return Err((crate::i18n::t_current(crate::i18n::Key::EncryptApiKeyFailed), SECTION_MODELO, u.key));
    }
    // Claves y direcciones de las tarjetas, en el borrador actual.
    let snapshot: Vec<(String, bool, Vec<String>)> = PROVIDERS.with_borrow(|v| {
        v.iter()
            .map(|p| (p.id.clone(), p.enabled, p.fields.iter().map(|h| window_text(*h).trim().to_string()).collect()))
            .collect()
    });
    for (id, enabled, texts) in &snapshot {
        let first = texts.first().map(String::as_str).unwrap_or("");
        let second = texts.get(1).map(String::as_str).unwrap_or("");
        let ok = match id.as_str() {
            "tavily" => c.set_tavily_key(first),
            "firecrawl" => { c.firecrawl_url = first.into(); c.set_firecrawl_key(second) }
            "camofox" => { c.camofox_url = first.into(); c.set_camofox_key(second) }
            _ => true,
        };
        if !ok {
            return Err((crate::i18n::t_current(crate::i18n::Key::EncryptSearchKeyFailed), SECTION_BUSQUEDA, first_provider_field().unwrap_or(u.web_on)));
        }
        let _ = enabled;
    }
    // Orden y activación del borrador, con la API de `config`: sube cada
    // proveedor hasta su posición y fija su interruptor.
    for (pos, (id, enabled, _)) in snapshot.iter().enumerate() {
        while c.search_providers.get(pos).map(|p| p.id.as_str()) != Some(id.as_str()) {
            if !c.move_search_provider(id, true) { break; }
        }
        let _ = c.set_search_provider_enabled(id, *enabled);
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
        let msg = if cfg.search_providers.iter().all(|p| !p.enabled) {
            crate::i18n::t_current(crate::i18n::Key::ActivateAtLeastOne)
        } else {
            crate::i18n::t_current(crate::i18n::Key::MissingKeyOrAddress)
        };
        set_note(&u, msg, true);
        unsafe {
            let _ = SetFocus(first_provider_field().unwrap_or(u.web_on));
        }
        return;
    }
    if !cfg.browser_search_url.is_empty()
        && (!cfg.browser_search_url.contains("{q}") || !crate::links::is_safe_http_url(&cfg.browser_search_url))
    {
        show_section(SECTION_CAPTURA);
        set_note(&u, crate::i18n::t_current(crate::i18n::Key::InvalidBrowserSearch), true);
        unsafe {
            let _ = SetFocus(u.browser_search);
        }
        return;
    }
    if !cfg.hotkey.is_empty() && hotkey::parse(&cfg.hotkey).is_none() {
        show_section(SECTION_CAPTURA);
        set_note(&u, crate::i18n::t_current(crate::i18n::Key::InvalidHotkeyNote), true);
        unsafe {
            let _ = SetFocus(u.hotkey);
        }
        return;
    }
    if let Err(e) = cfg.save() {
        set_note(&u, &crate::i18n::t_current(crate::i18n::Key::SaveFailedGeneric).replace("{}", &e.to_string()), true);
        unsafe {
            let _ = SetFocus(u.endpoint);
        }
        return;
    }
    // El idioma nuevo aplica de inmediato: el chat lo relee por
    // `config_changed` y el menú/tray en la próxima apertura.
    crate::i18n::set_from_config_value(&cfg.ui_language);
    unsafe {
        let _ = PostMessageW(u.owner, WM_APP_CONFIG, WPARAM(0), LPARAM(0));
        let _ = DestroyWindow(u.hwnd);
    }
}

fn reload(announce: bool) {
    let Some(u) = ui() else { return };
    let Ok(cfg) = read(&u) else { return };
    if announce {
        set_note(&u, crate::i18n::t_current(crate::i18n::Key::FetchingModels), false);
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
        set_note(&u, crate::i18n::t_current(crate::i18n::Key::EnterEndpointModelFirst), true);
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
        if (ID_PROV_BASE..ID_PROV_BASE + 9).contains(&id) {
            if (id - ID_PROV_BASE) % 3 == 0 {
                let on = PROVIDERS.with_borrow(|v| v.iter().find(|p| p.toggle == d.hwndItem).map(|p| p.enabled).unwrap_or(false));
                draw_toggle(d, on);
                return;
            }
            // Subir/bajar: glifo de chevrón centrado.
            let up = (id - ID_PROV_BASE) % 3 == 1;
            let disabled = theme::item_disabled(d);
            theme::fill_rect_color(d.hDC, &d.rcItem, theme::BG);
            theme::round_rect_bordered(d.hDC, &d.rcItem, if theme::item_active(d) { theme::SELECTED } else { theme::PANEL }, theme::BORDER, s(6));
            let ifont = theme::icon_font(dpi);
            theme::glyph(d.hDC, ifont, if up { '\u{e70e}' } else { '\u{e70d}' }, &d.rcItem, if disabled { theme::DISABLED } else { theme::FG });
            let _ = DeleteObject(ifont);
            if d.itemState.0 & ODS_FOCUS.0 != 0 {
                let _ = DrawFocusRect(d.hDC, &d.rcItem);
            }
            return;
        }
        if id == ID_VISION_ON || id == ID_WEB_ON || id == ID_DIAG_ON {
            let on = if let Some(u) = ui() {
                if id == ID_VISION_ON { u.vision_state } else if id == ID_WEB_ON { u.web_state } else { u.diag_state }
            } else { false };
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
                        llm::cache_declared_vision(&endpoint, &list);
                        set_note(&u, &crate::i18n::t_current(crate::i18n::Key::ConnectedModels).replace("{}", &list.len().to_string()), false);
                        update_vision_status();
                    }
                    Err(e) => set_note(&u, &crate::i18n::t_current(crate::i18n::Key::ModelsListFailed).replace("{}", &e.to_string()), true),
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
                    llm::VisionCheck::Cancelled => {
                        set_note(&u, crate::i18n::t_current(crate::i18n::Key::VisionCheckStopped), false);
                        update_vision_status();
                    }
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
                            set_note(&u, crate::i18n::t_current(crate::i18n::Key::VisionCheckNotSaved), true);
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
                if let Some(color) = PROVIDER_STATUS_COLOR.with_borrow(|m| m.get(&lp.0).copied()) {
                    SetTextColor(dc, color);
                    SetBkColor(dc, theme::BG);
                    SetDCBrushColor(dc, theme::BG);
                    return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
                }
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
                // Foco en un EDIT o en un desplegable: repintar los
                // marcos (borde de acento, el indicador de foco).
                if notify == EN_SETFOCUS || notify == EN_KILLFOCUS || notify == CBN_SETFOCUS || notify == CBN_KILLFOCUS {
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
                            update_vision_status();
                        }
                        x if x == ID_WEB_ON => {
                            UI.with_borrow_mut(|state| {
                                if let Some(s) = state.as_mut() {
                                    s.web_state = !s.web_state;
                                }
                            });
                            let _ = InvalidateRect(u.web_on, None, true);
                        }
                        x if x == ID_DIAG_ON => {
                            UI.with_borrow_mut(|state| {
                                if let Some(s) = state.as_mut() {
                                    s.diag_state = !s.diag_state;
                                }
                            });
                            let _ = InvalidateRect(u.diag_on, None, true);
                        }
                        x if x == ID_DIAG_OPEN => {
                            // Abre el registro si existe; si está apagado
                            // o aún no hay turnos, no hay nada que abrir.
                            let path = crate::diag::path();
                            if path.exists() {
                                let w = crate::util::wide(&path.to_string_lossy());
                                let _ = ShellExecuteW(None, w!("open"), PCWSTR(w.as_ptr()), None, None, SW_SHOWNORMAL);
                            } else {
                                set_note(&u, crate::i18n::t_current(crate::i18n::Key::DiagLogHelp), false);
                            }
                        }
                        x if (ID_PROV_BASE..ID_PROV_BASE + 9).contains(&x) => {
                            let Some(pos) = provider_index_by_button(x) else { return LRESULT(0) };
                            let kind = (x - ID_PROV_BASE) % 3;
                            if kind == 0 {
                                PROVIDERS.with_borrow_mut(|v| v[pos].enabled = !v[pos].enabled);
                                refresh_provider_statuses();
                            } else {
                                let up = kind == 1;
                                let other = if up { pos.checked_sub(1) } else { Some(pos + 1).filter(|&i| i < PROVIDERS.with_borrow(|v| v.len())) };
                                if let Some(other) = other {
                                    let clicked = GetFocus();
                                    PROVIDERS.with_borrow_mut(|v| v.swap(pos, other));
                                    layout_providers();
                                    if !IsWindowEnabled(clicked).as_bool() {
                                        // Llegó al extremo: el foco pasa al contrario.
                                        let opposite = PROVIDERS.with_borrow(|v| {
                                            if up { v[other].down } else { v[other].up }
                                        });
                                        let _ = SetFocus(opposite);
                                    } else {
                                        let _ = SetFocus(clicked);
                                    }
                                }
                            }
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
                } else if notify == EN_CHANGE
                    && PROVIDERS.with_borrow(|v| v.iter().any(|p| p.fields.iter().any(|h| h.0 as isize == lp.0)))
                {
                    refresh_provider_statuses();
                }
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                // El rectángulo sugerido y el dpi ya actualizados: el
                // reescalado completo (fuentes, hijos y marcos) vive en
                // `rescale_to_dpi`.
                let r = *(lp.0 as *const RECT);
                rescale_to_dpi(hwnd, GetDpiForWindow(hwnd), r);
                return LRESULT(0);
            }
            WM_DESTROY => {
                CHECKING.set(false);
                let provider_buttons: Vec<HWND> = PROVIDERS.with_borrow(|providers| {
                    providers.iter().flat_map(|p| [p.toggle, p.up, p.down]).collect()
                });
                for h in provider_buttons {
                    let _ = RemoveWindowSubclass(h, Some(button_proc), 1);
                }
                if let Some(u) = ui() {
                    for h in [u.nav[0], u.nav[1], u.nav[2], u.reload_b, u.check, u.vision_on, u.web_on, u.save_b, u.cancel_b] {
                        let _ = RemoveWindowSubclass(h, Some(button_proc), 1);
                    }
                    for f in [u.font, u.small, u.bold, u.title_font, u.origin_font, u.section_font] {
                        let _ = DeleteObject(f);
                    }
                    UI.set(None);
                }
                PROVIDERS.with_borrow_mut(|v| v.clear());
                PROVIDER_STATUS_COLOR.with_borrow_mut(|v| v.clear());
                FRAMES.with_borrow_mut(|v| v.clear());
                DESIGN.with_borrow_mut(|v| v.clear());
                DESIGN_FRAMES.with_borrow_mut(|v| v.clear());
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

    /// Guard que además toma un mutex nombrado global: con varias
    /// ejecuciones de la suite en paralelo, las ventanas de prueba
    /// quedarían una sobre otra en la misma posición fuera de pantalla
    /// y `WindowFromPoint` resolvería a la de otro proceso.
    struct TestGuard {
        _inner: std::sync::MutexGuard<'static, ()>,
        _data: std::sync::MutexGuard<'static, ()>,
        handle: HANDLE,
    }
    impl Drop for TestGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
    fn test_guard() -> TestGuard {
        unsafe {
            let handle = windows::Win32::System::Threading::CreateMutexW(None, false, w!("LocalCompanionUiTestLock"))
                .unwrap_or_default();
            if !handle.0.is_null() {
                let _ = windows::Win32::System::Threading::WaitForSingleObject(handle, windows::Win32::System::Threading::INFINITE);
            }
            TestGuard {
                _inner: DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner()),
                _data: crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner()),
                handle,
            }
        }
    }

    fn unique_data_dir() -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "localcompanion-ui-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ))
    }

    fn write_fictional_config(vision: Option<bool>) {
        write_fictional_config_lang(vision, "es")
    }

    fn write_fictional_config_lang(vision: Option<bool>, ui_language: &str) {
        let dir = unique_data_dir();
        let _ = std::fs::create_dir_all(&dir);
        std::env::set_var("LOCALCOMPANION_DATA", &dir);
        let mut cfg = Config {
            endpoint: "http://127.0.0.1:9931/v1".into(),
            model: "modelo-ficticio".into(),
            // Fijado a un idioma explícito: con "system" el idioma
            // dependería del locale de la máquina y las aserciones de
            // texto serían inestables; además `open_impl` lo publica en
            // el atómico.
            ui_language: ui_language.into(),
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

    /// Captura el área cliente en píxeles BGRA top-down, repitiendo hasta
    /// dos capturas idénticas. DIB de 32 bpp: se lee directamente, sin
    /// GetDIBits (que devolvía solo negro/blanco en estas capturas).
    fn capture_bits(hwnd: HWND) -> (Vec<u8>, i32, i32) {
        unsafe {
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let info = crate::util::bitmap_info(w, h);
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0).expect("sección DIB de Ajustes");
            let dc = CreateCompatibleDC(HDC::default());
            let old = SelectObject(dc, bmp);
            // PrintWindow pinta ventana e hijos en el DC destino (incluye
            // controles owner-draw). Repintado forzado, cola vacía y
            // repetición hasta dos capturas idénticas: sin esto se
            // fotografiaba un fotograma anterior o a medio pintar.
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
                // composición y la ventana está fuera de pantalla.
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
            SelectObject(dc, old);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
            (bits, w, h)
        }
    }

    fn capture_png(hwnd: HWND, path: &std::path::Path) {
        let (mut bits, w, h) = capture_bits(hwnd);
        assert_children_painted(hwnd, &bits, w);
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

    /// Rectángulo de un hijo en coordenadas de cliente de `parent`.
    fn client_rect(parent: HWND, child: HWND) -> RECT {
        let mut r = RECT::default();
        unsafe {
            assert!(GetWindowRect(child, &mut r).is_ok());
            let mut pts = [POINT { x: r.left, y: r.top }, POINT { x: r.right, y: r.bottom }];
            let _ = MapWindowPoints(HWND::default(), parent, &mut pts);
            RECT { left: pts[0].x, top: pts[0].y, right: pts[1].x, bottom: pts[1].y }
        }
    }

    /// (Altura de la fuente de `h` y si `GetObjectW` la acepta: una fuente
    /// ya borrada devuelve 0.)
    fn font_info(h: HWND) -> (i32, bool) {
        let f = HFONT(send(h, WM_GETFONT, 0, 0) as *mut _);
        if f.0.is_null() {
            // Sin fuente asignada (la tarjeta de visión): no es una fuente
            // borrada.
            return (0, true);
        }
        let mut lf = LOGFONTW::default();
        let n = unsafe { GetObjectW(f, size_of::<LOGFONTW>() as i32, Some(&mut lf as *mut LOGFONTW as *mut _)) };
        (if n > 0 { lf.lfHeight } else { 0 }, n > 0)
    }

    /// Todos los hijos directos en un orden determinista: navegación,
    /// secciones en el orden de creación y nota/guardar/cancelar.
    /// `layout_providers` cambia el orden Z, no este orden.
    fn ordered_handles() -> Vec<HWND> {
        let u = ui().unwrap();
        let mut v: Vec<HWND> = vec![u.nav[0], u.nav[1], u.nav[2]];
        SECTIONS.with_borrow(|secs| {
            for sec in secs.iter() {
                for h in sec.iter() {
                    if !v.contains(h) {
                        v.push(*h);
                    }
                }
            }
        });
        for h in [u.note, u.save_b, u.cancel_b] {
            if !v.contains(&h) {
                v.push(h);
            }
        }
        v
    }

    struct Snap {
        rect: RECT,
        font_h: i32,
        font_ok: bool,
        visible: bool,
    }

    /// Rectángulo de cliente, altura de fuente y visibilidad de cada hijo
    /// (también los ocultos) más el EDIT interior del desplegable, cuyo
    /// rectángulo es relativo al desplegable.
    fn snapshot(hwnd: HWND) -> Vec<Snap> {
        let mut out: Vec<Snap> = ordered_handles()
            .iter()
            .map(|h| {
                let (font_h, font_ok) = font_info(*h);
                Snap { rect: client_rect(hwnd, *h), font_h, font_ok, visible: unsafe { IsWindowVisible(*h).as_bool() } }
            })
            .collect();
        let u = ui().unwrap();
        let inner = unsafe { FindWindowExW(u.model, HWND::default(), w!("EDIT"), None).unwrap_or_default() };
        if !inner.0.is_null() {
            let (font_h, font_ok) = font_info(inner);
            out.push(Snap { rect: client_rect(u.model, inner), font_h, font_ok, visible: true });
        }
        out
    }

    fn suggested_rect(new_dpi: u32) -> RECT {
        let old_dpi = ui().unwrap().dpi;
        let mut r = RECT::default();
        unsafe { assert!(GetWindowRect(window(), &mut r).is_ok()) };
        RECT {
            left: r.left,
            top: r.top,
            right: r.left + (r.right - r.left) * new_dpi as i32 / old_dpi as i32,
            bottom: r.top + (r.bottom - r.top) * new_dpi as i32 / old_dpi as i32,
        }
    }

    fn assert_close(a: i32, b: i32, what: &str) {
        assert!((a - b).abs() <= 2, "{what}: {a} frente a {b} (tolerancia 2 px)");
    }

    /// Margen inferior de Guardar contra el cliente real tras el
    /// reescalado: en simulación el marco es el del sistema (no cambia
    /// con `new_dpi`), así que se exige el margen de diseño (8 px
    /// lógicos) frente al cliente que de verdad hay, no un alto exacto.
    fn assert_guardar_margen(hwnd: HWND, dpi: u32) {
        let mut c = RECT::default();
        unsafe { assert!(GetClientRect(hwnd, &mut c).is_ok()) };
        let save = client_rect(hwnd, ui().unwrap().save_b);
        assert!(
            save.bottom <= c.bottom - scale(8, dpi) + 1,
            "dpi {dpi}: Guardar {save:?} pierde el margen inferior del cliente {c:?}"
        );
    }

    fn assert_equivalent(from: u32, to: u32, reorder: bool) {
        write_fictional_config(None);
        open_impl(HWND::default(), Some(from), true);
        let hwnd = window();
        if reorder {
            PROVIDERS.with_borrow_mut(|v| v.swap(0, 2));
            layout_providers();
        }
        rescale_to_dpi(hwnd, to, suggested_rect(to));
        assert_guardar_margen(hwnd, to);
        let after = snapshot(hwnd);
        for (i, s) in after.iter().enumerate() {
            assert!(s.font_ok, "tras {from}->{to} (reordenar={reorder}) el hijo {i} devuelve una fuente borrada");
        }
        unsafe { let _ = DestroyWindow(hwnd); };
        write_fictional_config(None);
        open_impl(HWND::default(), Some(to), true);
        if reorder {
            PROVIDERS.with_borrow_mut(|v| v.swap(0, 2));
            layout_providers();
        }
        assert_guardar_margen(window(), to);
        let reference = snapshot(window());
        unsafe { let _ = DestroyWindow(window()); };
        assert_eq!(after.len(), reference.len(), "{from}->{to} (reordenar={reorder}): distinto número de hijos");
        for (i, (a, r)) in after.iter().zip(reference.iter()).enumerate() {
            assert_eq!(a.visible, r.visible, "{from}->{to} (reordenar={reorder}) hijo {i}: el reescalado cambió la visibilidad");
            assert_close(a.rect.left, r.rect.left, &format!("{from}->{to} (reordenar={reorder}) hijo {i} left"));
            assert_close(a.rect.top, r.rect.top, &format!("{from}->{to} (reordenar={reorder}) hijo {i} top"));
            assert_close(a.rect.right, r.rect.right, &format!("{from}->{to} (reordenar={reorder}) hijo {i} right"));
            assert_close(a.rect.bottom, r.rect.bottom, &format!("{from}->{to} (reordenar={reorder}) hijo {i} bottom"));
            assert_close(a.font_h, r.font_h, &format!("{from}->{to} (reordenar={reorder}) hijo {i} altura de fuente"));
        }
    }

    /// El rectángulo exterior calculado a mano para cada dpi debe
    /// devolver, al restar los bordes (medidos con cliente 0), el
    /// cliente de diseño escalado: sin depender del dpi del sistema.
    #[test]
    fn rectangulo_exterior_devuelve_el_cliente_de_diseno() {
        for dpi in [96u32, 120, 144, 192] {
            let outer = window_rect_for_dpi(dpi);
            let mut zero = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            let style = WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
            let _ = unsafe { AdjustWindowRectExForDpi(&mut zero, style, false, WINDOW_EX_STYLE(0), dpi) };
            assert_eq!(outer.right - outer.left - (zero.right - zero.left), scale(720, dpi), "dpi {dpi}: ancho de cliente");
            assert_eq!(outer.bottom - outer.top - (zero.bottom - zero.top), scale(600, dpi), "dpi {dpi}: alto de cliente");
            assert!(outer.left <= 0 && outer.top <= 0, "dpi {dpi}: {outer:?} no incluye bordes");
        }
    }

    #[test]
    fn rescale_to_dpi_equivale_a_abrir_directo_en_el_otro_dpi() {
        let _guard = test_guard();
        assert_equivalent(96, 144, false);
        assert_equivalent(144, 96, false);
        assert_equivalent(96, 144, true);
        assert_equivalent(144, 96, true);
    }

    #[ignore = "genera PNG de Ajustes tras un cambio de dpi en target/ui"]
    #[test]
    fn settings_dpi_screenshots() {
        let _guard = test_guard();
        let dir = std::path::Path::new("target/ui");
        write_fictional_config(None);
        open_impl(HWND::default(), Some(96), true);
        let hwnd = window();
        show_section(SECTION_BUSQUEDA);
        rescale_to_dpi(hwnd, 144, suggested_rect(144));
        unsafe { let _ = UpdateWindow(hwnd); };
        capture_png(hwnd, &dir.join("ajustes-dpi-96a144.png"));
        unsafe { let _ = DestroyWindow(hwnd); };
        write_fictional_config(None);
        open_impl(HWND::default(), Some(144), true);
        let hwnd = window();
        show_section(SECTION_BUSQUEDA);
        rescale_to_dpi(hwnd, 96, suggested_rect(96));
        unsafe { let _ = UpdateWindow(hwnd); };
        capture_png(hwnd, &dir.join("ajustes-dpi-144a96.png"));
        unsafe { let _ = DestroyWindow(hwnd); };
    }

    #[ignore = "genera PNG de las capturas de interfaz en target/ui/<idioma>"]
    #[test]
    fn settings_screenshots() {
        let _guard = test_guard();
        for lang in ["es", "en", "gl"] {
            let dir = std::path::Path::new("target/ui").join(lang);
            let wc = |v: Option<bool>| write_fictional_config_lang(v, lang);
            for (name, dpi) in [("96", 96), ("144", 144)] {
                wc(None);
                open_impl(HWND::default(), Some(dpi), true);
                let hwnd = window();
                unsafe { let _ = UpdateWindow(hwnd); };
                capture_png(hwnd, &dir.join(format!("ajustes-modelo-sinconfirmar-{name}dpi.png")));
            unsafe { let _ = DestroyWindow(hwnd); };
            wc(Some(true));
            open_impl(HWND::default(), Some(dpi), true);
            let hwnd = window();
            unsafe { let _ = UpdateWindow(hwnd); };
            capture_png(hwnd, &dir.join(format!("ajustes-modelo-vision-{name}dpi.png")));
            unsafe { let _ = DestroyWindow(hwnd); };
            wc(Some(false));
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
            // Otro orden, un proveedor desactivado y otro sin configurar:
            // Camofox primero, Firecrawl desactivado, Tavily sin clave.
            let tavily_field = PROVIDERS.with_borrow(|v| v.iter().find(|p| p.id == "tavily").and_then(|p| p.fields.first().copied()));
            PROVIDERS.with_borrow_mut(|v| {
                v.swap(0, 2);
                for p in v.iter_mut() {
                    if p.id == "firecrawl" { p.enabled = false; }
                }
            });
            // Fuera del préstamo: `set_text` en un EDIT envía `EN_CHANGE`
            // a `wndproc`, que vuelve a leer `PROVIDERS`.
            if let Some(h) = tavily_field { set_text(h, ""); }
            layout_providers();
            show_section(SECTION_BUSQUEDA);
            unsafe { let _ = UpdateWindow(hwnd); };
            capture_png(hwnd, &dir.join(format!("ajustes-busqueda-orden-{name}dpi.png")));
            unsafe { let _ = DestroyWindow(hwnd); };
            // Aviso inferior con el mensaje más largo de «ningún proveedor»:
            // sin clave ni dirección en ningún proveedor activado.
            wc(None);
            open_impl(HWND::default(), Some(dpi), true);
            let hwnd = window();
            show_section(SECTION_BUSQUEDA);
            let fields: Vec<HWND> = PROVIDERS.with_borrow(|v| v.iter().flat_map(|p| p.fields.clone()).collect());
            for h in fields { set_text(h, ""); }
            save(ui().unwrap());
            unsafe { let _ = UpdateWindow(hwnd); };
            capture_png(hwnd, &dir.join(format!("ajustes-busqueda-aviso-{name}dpi.png")));
            unsafe { let _ = DestroyWindow(hwnd); };
            }
        }
    }

    #[test]
    fn vision_state_for_usa_el_modelo_dado_no_el_anterior() {
        let _guard = test_guard();
        write_fictional_config(None);
        DECLARED.with_borrow_mut(|d| {
            d.insert("http://127.0.0.1:9931/v1|vis".into(), Some(true));
            d.insert("http://127.0.0.1:9931/v1|decl".into(), Some(false));
        });
        // Con el código antiguo `vision_state` releía el control (el modelo
        // anterior); aquí cada modelo da su propio estado.
        assert_eq!(vision_state_for("http://127.0.0.1:9931/v1", "vis", true).0, VisionUi::Yes);
        // Declarado solo texto sin comprobar: no es «Sin visión».
        assert_eq!(
            vision_state_for("http://127.0.0.1:9931/v1", "decl", true),
            (
                VisionUi::DeclaredTextOnly,
                Some(crate::i18n::t_current(crate::i18n::Key::ServerTextOnlyOrigin).to_string()),
            )
        );
        assert_eq!(vision_state_for("http://127.0.0.1:9931/v1", "desconocido", true).0, VisionUi::Unknown);
        // Envío desactivado: manda el interruptor, por encima de lo
        // comprobado o declarado.
        assert_eq!(vision_state_for("http://127.0.0.1:9931/v1", "vis", false).0, VisionUi::OffSees);
        assert_eq!(vision_state_for("http://127.0.0.1:9931/v1", "decl", false).0, VisionUi::Off);
        assert_eq!(vision_state_for("http://127.0.0.1:9931/v1", "desconocido", false).0, VisionUi::Off);
    }

    #[test]
    fn geometria_tarjeta_vision_sin_solapes() {
        for dpi in [96u32, 120, 144, 192] {
            let s = |v| scale(v, dpi);
            let rc = RECT { left: 0, top: 0, right: s(500), bottom: s(84) };
            let check_dc = unsafe { CreateCompatibleDC(None) };
            let check_font = make_font(13, dpi, false);
            let check_w = s(measured_button_width(check_dc, check_font, "Comprobar", dpi, 84));
            let _ = unsafe { DeleteDC(check_dc) };
            let _ = unsafe { DeleteObject(check_font) };
            let lay = card_layout(&rc, dpi, check_w);
            assert_eq!(lay.icon.bottom - lay.icon.top, s(32), "icono de 32 px");
            assert_eq!((lay.icon.top + lay.icon.bottom) / 2, (rc.top + rc.bottom) / 2, "icono centrado en vertical");
            assert_eq!(lay.title.top, rc.top + s(14), "título en y=14");
            assert_eq!(lay.subtitle.top, rc.top + s(38), "subtítulo en y=38");
            assert_eq!(lay.origin.top, rc.top + s(58), "origen en y=58");
            assert!(lay.check.left >= rc.left && lay.check.right <= rc.right, "Comprobar dentro de la tarjeta");
            assert_eq!(lay.check.right - lay.check.left, check_w, "Comprobar con su ancho medido");
            // El texto medido de «Comprobar» cabe en su rectángulo.
            let dc2 = unsafe { CreateCompatibleDC(None) };
            let f2 = make_font(13, dpi, false);
            let w_check = measure_text(dc2, f2, "Comprobar");
            assert!(w_check <= lay.check.right - lay.check.left, "dpi {dpi}: «Comprobar» {w_check} > {}", lay.check.right - lay.check.left);
            let _ = unsafe { DeleteDC(dc2) };
            let _ = unsafe { DeleteObject(f2) };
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
        let _guard = test_guard();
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
            let dc = unsafe { CreateCompatibleDC(None) };
            let expected_w = s(measured_button_width(dc, u.font, "Comprobar", dpi, 84));
            let _ = unsafe { DeleteDC(dc) };
            assert_eq!(check_r.right - check_r.left, expected_w, "dpi {dpi}: Comprobar con su ancho medido");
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
        let _guard = test_guard();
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
                        assert!(!unsafe { IsWindowVisible(first_provider_field().unwrap()).as_bool() });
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
                        assert!(unsafe { IsWindowVisible(first_provider_field().unwrap()).as_bool() });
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

    #[test]
    fn marcos_de_proveedores_en_las_6_permutaciones() {
        let _guard = test_guard();
        let perms: Vec<[&str; 3]> = vec![
            ["tavily", "firecrawl", "camofox"],
            ["tavily", "camofox", "firecrawl"],
            ["firecrawl", "tavily", "camofox"],
            ["firecrawl", "camofox", "tavily"],
            ["camofox", "tavily", "firecrawl"],
            ["camofox", "firecrawl", "tavily"],
        ];
        for dpi in [96u32, 144] {
            let s = |v| scale(v, dpi);
            for perm in &perms {
                write_fictional_config(None);
                open_impl(HWND::default(), Some(dpi), true);
                let hwnd = window();
                PROVIDERS.with_borrow_mut(|v| {
                    v.sort_by_key(|p| perm.iter().position(|id| *id == p.id).unwrap_or(usize::MAX));
                });
                layout_providers();
                show_section(SECTION_BUSQUEDA);
                drain_queue();
                struct Snapshot {
                    id: String,
                    fields: Vec<HWND>,
                    header: HWND,
                    status: HWND,
                    toggle: HWND,
                    up: HWND,
                    down: HWND,
                }
                let snapshot: Vec<Snapshot> = PROVIDERS.with_borrow(|v| {
                    v.iter()
                        .map(|p| Snapshot {
                            id: p.id.clone(),
                            fields: p.fields.clone(),
                            header: p.header,
                            status: p.status,
                            toggle: p.toggle,
                            up: p.up,
                            down: p.down,
                        })
                        .collect()
                });
                assert_eq!(
                    snapshot.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
                    *perm,
                    "dpi {dpi}: orden tras layout_providers"
                );
                for (idx, snap) in snapshot.iter().enumerate() {
                    let (id, fields) = (&snap.id, &snap.fields);
                    let top = PROV_TOP + idx as i32 * PROV_STEP;
                    let two = fields.len() > 1;
                    for (fi, h) in fields.iter().enumerate() {
                        let (x, w) = if !two { (200, 500) } else if fi == 0 { (200, 240) } else { (452, 248) };
                        let frame = FRAMES.with_borrow(|v| v.iter().find(|(fh, _)| fh == h).map(|(_, r)| *r))
                            .unwrap_or_else(|| panic!("dpi {dpi} {id}: sin marco para el campo {fi}"));
                        assert_eq!(
                            frame,
                            RECT { left: s(x), top: s(top + 66), right: s(x + w), bottom: s(top + 98) },
                            "dpi {dpi} {id} campo {fi}: el marco no sigue al campo"
                        );
                        let er = client_rect(hwnd, *h);
                        assert_eq!(er.left, frame.left + s(10), "dpi {dpi} {id} campo {fi}: margen izquierdo");
                        assert_eq!(er.right, frame.right - s(10), "dpi {dpi} {id} campo {fi}: margen derecho");
                        assert!(er.top >= frame.top && er.bottom <= frame.bottom, "dpi {dpi} {id} campo {fi}: EDIT {er:?} fuera del marco {frame:?}");
                    }
                    for (name, h, exp_left, exp_right) in [
                        ("cabecera", snap.header, s(200), s(370)),
                        ("estado", snap.status, s(462), s(592)),
                        ("interruptor", snap.toggle, s(592), s(644)),
                        ("subir", snap.up, s(644), s(672)),
                        ("bajar", snap.down, s(672), s(700)),
                    ] {
                        let r = client_rect(hwnd, h);
                        assert_eq!(r, RECT { left: exp_left, top: s(top), right: exp_right, bottom: s(top + 32) },
                            "dpi {dpi} {id} {name}: {r:?} no alineado a la derecha en la fila");
                    }
                }
                unsafe { let _ = DestroyWindow(hwnd); };
            }
        }
    }

    #[test]
    fn anillo_del_desplegable_es_field() {
        let _guard = test_guard();
        for dpi in [96u32, 144] {
            write_fictional_config(None);
            open_impl(HWND::default(), Some(dpi), true);
            let hwnd = window();
            show_section(SECTION_MODELO);
            let (bits, _w, _h) = capture_bits(hwnd);
            let model = ui().unwrap().model;
            // Área cliente del desplegable en coordenadas de la ventana:
            // el anillo se tapa dentro de ella, no en el borde exterior.
            let mut crc = RECT::default();
            unsafe {
                assert!(GetClientRect(model, &mut crc).is_ok());
                let mut pts = [POINT { x: crc.left, y: crc.top }, POINT { x: crc.right, y: crc.bottom }];
                let _ = MapWindowPoints(model, hwnd, &mut pts);
                crc = RECT { left: pts[0].x, top: pts[0].y, right: pts[1].x, bottom: pts[1].y };
            }
            let r = crc;
            let s = |v| scale(v, dpi);
            let t = s(2).max(1);
            let field_px = [0x2au8, 0x25, 0x24];
            let pixel = |x: i32, y: i32| -> [u8; 3] {
                let i = ((y * _w + x) * 4) as usize;
                [bits[i], bits[i + 1], bits[i + 2]]
            };
            for y in r.top..r.top + t {
                for x in r.left..r.right {
                    assert_eq!(pixel(x, y), field_px, "dpi {dpi}: anillo superior ({x},{y}) no es FIELD");
                }
            }
            for y in r.bottom - t..r.bottom {
                for x in r.left..r.right {
                    assert_eq!(pixel(x, y), field_px, "dpi {dpi}: anillo inferior ({x},{y}) no es FIELD");
                }
            }
            for y in r.top..r.bottom {
                for x in r.left..r.left + t {
                    assert_eq!(pixel(x, y), field_px, "dpi {dpi}: anillo izquierdo ({x},{y}) no es FIELD");
                }
                for x in r.right - t..r.right {
                    assert_eq!(pixel(x, y), field_px, "dpi {dpi}: anillo derecho ({x},{y}) no es FIELD");
                }
            }
            unsafe { let _ = DestroyWindow(hwnd); };
        }
    }

    #[test]
    fn texto_de_botones_cabe_en_su_rectangulo() {
        let _guard = test_guard();
        for dpi in [96u32, 120, 144, 192] {
            let s = |v| scale(v, dpi);
            write_fictional_config(None);
            open_impl(HWND::default(), Some(dpi), true);
            let hwnd = window();
            for idx in [SECTION_MODELO, SECTION_CAPTURA, SECTION_BUSQUEDA] {
                show_section(idx);
                drain_queue();
                let dc = unsafe { CreateCompatibleDC(None) };
                for (h, class, r) in visible_children(hwnd) {
                    if class != "BUTTON" {
                        continue;
                    }
                    let text = window_text(h);
                    if text.is_empty() {
                        continue;
                    }
                    let font: HFONT = HFONT(send(h, WM_GETFONT, 0, 0) as *mut _);
                    if font.0.is_null() {
                        continue;
                    }
                    let w = measure_text(dc, font, &text);
                    // Con icono, el texto arranca a +36 y acaba a -8.
                    let avail = if ["Modelo", "Captura y chat", "Búsqueda web", "Actualizar lista", "Comprobar"].contains(&text.as_str()) {
                        r.right - r.left - s(44)
                    } else {
                        r.right - r.left
                    };
                    assert!(w <= avail, "dpi {dpi} sección {idx}: «{text}» {w} > {avail}");
                }
                unsafe { let _ = DeleteDC(dc); };
            }
            unsafe { let _ = DestroyWindow(hwnd); };
        }
    }

    #[test]
    fn avisos_fijos_caben_enteros_en_su_rectangulo() {
        let _guard = test_guard();
        // Todos los avisos fijos de Ajustes: deben caber enteros en una
        // línea del rectángulo de la nota (sin elipsis) a cualquier dpi.
        const FIXOS: &[&str] = &[
            "Falta la clave o la dirección de los buscadores activados.",
            "Activa al menos un buscador.",
            "Windows no ha podido cifrar la API key; no se ha guardado nada.",
            "Windows no ha podido cifrar una clave de búsqueda; no se ha guardado nada.",
            "Buscador no válido: usa http:// o https:// y {q}.",
            "Atajo no válido. Ejemplo: Ctrl+Shift+Space",
            "Consultando modelos…",
            "Escribe el endpoint y el modelo antes de comprobar la visión.",
            "La comprobación no se ha podido guardar.",
        ];
        for dpi in [96u32, 120, 144, 192] {
            write_fictional_config(None);
            open_impl(HWND::default(), Some(dpi), true);
            let hwnd = window();
            let u = ui().unwrap();
            let mut note_rc = RECT::default();
            unsafe { let _ = GetClientRect(u.note, &mut note_rc); };
            let dc = unsafe { CreateCompatibleDC(None) };
            for msg in FIXOS {
                set_note(&u, msg, true);
                assert_eq!(window_text(u.note), *msg, "dpi {dpi}: el aviso fijo debe quedar entero: {msg}");
                assert!(
                    measure_text(dc, u.font, msg) <= note_rc.right - note_rc.left,
                    "dpi {dpi}: «{msg}» no cabe en el rectángulo de la nota"
                );
            }
            let _ = unsafe { DeleteDC(dc) };
            unsafe { let _ = DestroyWindow(hwnd); };
        }
    }

    #[test]
    fn aviso_variable_se_recorta_con_elipsis() {
        let _guard = test_guard();
        for dpi in [96u32, 144, 192] {
            write_fictional_config(None);
            open_impl(HWND::default(), Some(dpi), true);
            let u = ui().unwrap();
            let long = format!("No se ha podido leer la lista de modelos: {}", "error de red ".repeat(20));
            set_note(&u, &long, true);
            let shown = window_text(u.note);
            assert!(shown.ends_with('…'), "dpi {dpi}: el aviso variable debe terminar en elipsis: {shown}");
            assert!(shown.len() < long.len(), "dpi {dpi}: el aviso variable debe recortarse: {shown}");
            let mut note_rc = RECT::default();
            unsafe { let _ = GetClientRect(u.note, &mut note_rc); };
            let dc = unsafe { CreateCompatibleDC(None) };
            assert!(measure_text(dc, u.font, &shown) <= note_rc.right - note_rc.left, "dpi {dpi}: el aviso recortado no cabe");
            let _ = unsafe { DeleteDC(dc) };
            unsafe { let _ = DestroyWindow(ui().unwrap().hwnd); };
        }
    }

    #[test]
    fn aviso_sin_proveedor_no_tapa_tercera_tarjeta_ni_botones() {
        let _guard = test_guard();
        for dpi in [96u32, 144] {
            write_fictional_config(None);
            open_impl(HWND::default(), Some(dpi), true);
            let hwnd = window();
            show_section(SECTION_BUSQUEDA);
            let fields: Vec<HWND> = PROVIDERS.with_borrow(|v| v.iter().flat_map(|p| p.fields.clone()).collect());
            for h in fields { set_text(h, ""); }
            let u = ui().unwrap();
            save(u);
            assert_eq!(
                window_text(u.note),
                "Falta la clave o la dirección de los buscadores activados.",
                "dpi {dpi}: el aviso debe ser el de falta de clave o dirección"
            );
            let note_r = client_rect(hwnd, u.note);
            let last_field = PROVIDERS.with_borrow(|v| v.last().and_then(|p| p.fields.last().copied())).unwrap();
            let last_r = client_rect(hwnd, last_field);
            assert!(note_r.top > last_r.bottom, "dpi {dpi}: el aviso {note_r:?} tapa la tercera tarjeta {last_r:?}");
            for h in [u.save_b, u.cancel_b] {
                let r = client_rect(hwnd, h);
                assert!(note_r.bottom <= r.top, "dpi {dpi}: el aviso {note_r:?} tapa a un botón {r:?}");
            }
            unsafe { let _ = DestroyWindow(hwnd); };
        }
    }

    #[test]
    fn aviso_sin_buscadores_activos_es_corto() {
        let _guard = test_guard();
        write_fictional_config(None);
        open_impl(HWND::default(), Some(96), true);
        PROVIDERS.with_borrow_mut(|v| { for p in v.iter_mut() { p.enabled = false; } });
        let u = ui().unwrap();
        save(u);
        assert_eq!(window_text(u.note), "Activa al menos un buscador.");
        unsafe { let _ = DestroyWindow(u.hwnd); };
    }

    #[test]
    fn tarjetas_proveedores_reordenan_y_guardan() {
        let _guard = test_guard();
        write_fictional_config(None);
        open_impl(HWND::default(), Some(96), true);
        show_section(SECTION_BUSQUEDA);
        drain_queue();
        let ids = | | -> Vec<String> { PROVIDERS.with_borrow(|v| v.iter().map(|p| p.id.clone()).collect()) };
        assert_eq!(ids(), ["tavily", "firecrawl", "camofox"]);
        let click = |hwnd: HWND, id: usize, h: HWND| unsafe {
            let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(id), LPARAM(h.0 as isize));
            drain_queue();
        };
        // Camofox sube una vez: queda en medio, el foco se queda en «Subir».
        let (hwnd, up, up_id) = { let u = ui().unwrap(); let (up, up_id) = PROVIDERS.with_borrow(|v| (v[2].up, v[2].up_id)); (u.hwnd, up, up_id) };
        unsafe { let _ = SetFocus(up); }
        click(hwnd, up_id, up);
        assert_eq!(ids(), ["tavily", "camofox", "firecrawl"], "tras subir una vez");
        assert_eq!(unsafe { GetFocus() }, up, "el foco se queda en el botón pulsado");
        // Sube otra vez: llega arriba, «Subir» se deshabilita y el foco pasa a «Bajar».
        unsafe { let _ = SetFocus(up); }
        click(hwnd, up_id, up);
        assert_eq!(ids(), ["camofox", "tavily", "firecrawl"]);
        assert!(!unsafe { IsWindowEnabled(up).as_bool() });
        let down = PROVIDERS.with_borrow(|v| v[0].down);
        assert_eq!(unsafe { GetFocus() }, down, "al llegar arriba, el foco pasa al contrario");
        // Desactivar Firecrawl y guardar: el borrador llega al fichero.
        let (toggle, toggle_id) = PROVIDERS.with_borrow(|v| { let p = v.iter().find(|p| p.id == "firecrawl").unwrap(); (p.toggle, p.toggle_id) });
        click(hwnd, toggle_id, toggle);
        assert!(!PROVIDERS.with_borrow(|v| v.iter().find(|p| p.id == "firecrawl").unwrap().enabled));
        let u = ui().unwrap();
        click(u.hwnd, IDOK.0 as usize, u.save_b);
        assert!(ui().is_none(), "Guardar cierra la ventana");
        let cfg = Config::load();
        assert_eq!(cfg.search_providers.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["camofox", "tavily", "firecrawl"]);
        assert!(!cfg.search_providers.iter().find(|p| p.id == "firecrawl").unwrap().enabled);
    }

    #[test]
    fn guardar_con_ajustes_abierto_conserva_el_save_dir_de_disco() {
        let _guard = test_guard();
        write_fictional_config(None);
        let mut cfg = Config::load();
        cfg.save_dir = "C:\\Guardados\\inicial".into();
        cfg.save().unwrap();
        open_impl(HWND::default(), Some(96), true);
        // Mientras Ajustes está abierto, el chat fija otra carpeta.
        let mut cfg = Config::load();
        cfg.save_dir = "C:\\Guardados\\desde-el-chat".into();
        cfg.save().unwrap();
        save(ui().unwrap());
        assert!(ui().is_none(), "Guardar cierra la ventana");
        assert_eq!(Config::load().save_dir, "C:\\Guardados\\desde-el-chat");
    }

    #[test]
    fn buscador_del_navegador_invalido_no_guarda() {
        let _guard = test_guard();
        write_fictional_config(None);
        open_impl(HWND::default(), Some(96), true);
        let u = ui().unwrap();
        set_text(u.browser_search, "https://example.com/search"); // sin {q}
        save(u);
        assert!(ui().is_some(), "con {{q}} ausente, no se guarda ni se cierra");
        assert!(window_text(u.note).contains("{q}"));
        set_text(u.browser_search, "https://duckduckgo.com/?q={q}");
        save(ui().unwrap());
        assert!(ui().is_none());
        assert_eq!(Config::load().browser_search_url, "https://duckduckgo.com/?q={q}");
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
        let _guard = test_guard();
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
        let _guard = test_guard();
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

    #[test]
    fn combo_de_idioma_paridad_con_el_de_modelo() {
        let _guard = test_guard();
        write_fictional_config_lang(None, "es");
        open_impl(HWND::default(), Some(96), true);
        let u = ui().expect("Ajustes abierto");
        unsafe {
            // Teclado: tabulación en el orden de tabulación.
            let style = GetWindowLongW(u.language, GWL_STYLE);
            assert!(style & (WS_TABSTOP.0 as i32) != 0, "el combo de idioma debe ser alcanzable con Tab");
            // Cuatro entradas y altura igual a la del desplegable de modelo.
            assert_eq!(send(u.language, CB_GETCOUNT, 0, 0), 4);
            let mut lang_r = RECT::default();
            let mut model_r = RECT::default();
            let _ = GetClientRect(u.language, &mut lang_r);
            let _ = GetClientRect(u.model, &mut model_r);
            assert_eq!(lang_r.bottom - lang_r.top, model_r.bottom - model_r.top, "altura del combo de idioma y de modelo");
            assert_eq!(lang_r.right - lang_r.left, scale(500, 96), "ancho del combo de idioma");
        }
        // Cambia con flecha al tener el foco (navegación con teclado).
        unsafe {
            let _ = SetFocus(u.language);
            let _ = send(u.language, WM_KEYDOWN, VK_DOWN.0 as usize, 0);
        }
        assert_eq!(send(u.language, CB_GETCURSEL, 0, 0) as usize, language_index("gl"));
        unsafe { let _ = DestroyWindow(u.hwnd); }
    }

    /// El combo de idioma (sin EDIT interior) debe pintarse como un
    /// campo: interior en `theme::FIELD` fuera de texto y flecha, y
    /// texto con el mismo margen izquierdo que el EDIT del atajo.
    /// Mide píxeles de la captura real, en los 3 idiomas y a 96/144.
    #[test]
    fn combo_idioma_pinta_como_un_campo() {
        let _guard = test_guard();
        // Fondo FIELD (0x2a2524) en orden BGRA de `capture_bits`.
        const FIELD_PX: [u8; 3] = [0x2a, 0x25, 0x24];
        let first_text_col = |bits: &[u8], w: i32, r: RECT, dpi: u32, with_arrow: bool| -> Option<i32> {
            let t = scale(2, dpi).max(1);
            let strip = if with_arrow { scale(17, dpi).max(t + 1) } else { 0 };
            for x in (r.left + t)..(r.right - strip - t) {
                for y in (r.top + t)..(r.bottom - t) {
                    let i = ((y * w + x) * 4) as usize;
                    if bits.get(i..i + 3).is_some_and(|p| p != FIELD_PX) {
                        return Some(x);
                    }
                }
            }
            None
        };
        for lang in ["es", "en", "gl"] {
            for dpi in [96u32, 144] {
                write_fictional_config_lang(None, lang);
                open_impl(HWND::default(), Some(dpi), true);
                let u = ui().expect("Ajustes abierto");
                show_section(SECTION_CAPTURA);
                unsafe { let _ = UpdateWindow(u.hwnd); };
                let (bits, w, _h) = capture_bits(u.hwnd);
                let lang_r = client_rect(u.hwnd, u.language);
                let hot_r = client_rect(u.hwnd, u.hotkey);
                let lang_first = first_text_col(&bits, w, lang_r, dpi, true);
                let hot_first = first_text_col(&bits, w, hot_r, dpi, false);
                // Ancho del texto seleccionado, con la fuente del combo.
                let text_w = unsafe {
                    let dc = GetDC(None);
                    let font = HFONT(send(u.language, WM_GETFONT, 0, 0) as *mut _);
                    let mut t = wide(&selected_model_text(u.language));
                    t.pop();
                    let mut sz = SIZE { cx: 0, cy: 0 };
                    let old = SelectObject(dc, font);
                    let _ = GetTextExtentPoint32W(dc, &t, &mut sz);
                    SelectObject(dc, old);
                    let _ = ReleaseDC(None, dc);
                    sz.cx
                };
                let (Some(lf), Some(hf)) = (lang_first, hot_first) else {
                    panic!("{lang} {dpi}ppp: sin columna de texto (combo={lang_first:?}, atajo={hot_first:?})");
                };
                let t = scale(2, dpi).max(1);
                let strip = scale(17, dpi).max(t + 1);
                // El EDIT deja su propio relleno dentro de su ventana:
                // el texto del combo debe caer en la misma columna
                // absoluta que el del atajo.
                let text_left = lang_r.left + scale(10, dpi) + (hf - hot_r.left);
                let mut bad = 0usize;
                let mut first_bad: Option<(i32, i32, [u8; 3])> = None;
                for y in (lang_r.top + t)..(lang_r.bottom - t) {
                    for x in (lang_r.left + t)..(lang_r.right - strip - t) {
                        if (text_left - 2..=text_left + text_w + 2).contains(&x) {
                            continue;
                        }
                        let i = ((y * w + x) * 4) as usize;
                        let p = [bits[i], bits[i + 1], bits[i + 2]];
                        if p != FIELD_PX {
                            bad += 1;
                            if first_bad.is_none() {
                                first_bad = Some((x, y, p));
                            }
                        }
                    }
                }
                assert_eq!(
                    bad, 0,
                    "{lang} {dpi}ppp: {bad} píxeles no-FIELD fuera de texto/flecha en el combo de idioma; primero {first_bad:?}; texto combo={lang_first:?} atajo={hot_first:?}"
                );
                assert!(
                    (lf - hf).abs() <= scale(2, dpi),
                    "{lang} {dpi}ppp: texto del combo en x={lf}, del atajo en x={hf} (tolerancia ±{} px)",
                    scale(2, dpi)
                );
                unsafe { let _ = DestroyWindow(u.hwnd); }
            }
        }
    }
}

