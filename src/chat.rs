//! Ventana de conversación.
use crate::{
    capture_io,
    chat_windows::{FontPair, SharedFonts, WindowId, WindowRegistry, WindowState},
    config::Config,
    history::{image_path, Conversation, Message},
    image::{Image, Shot},
    links,
    llm::{self, Event, TextEvent},
    markdown as md,
    theme,
    text_view,
    util::*,
};
use std::{
    cell::RefCell,
    sync::{
        atomic::{AtomicUsize, Ordering},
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
const ID_ENABLE_VISION: usize = 23;
const ID_SAVE: usize = 20;
const ID_SAVE_AS: usize = 21;
const ID_COPY_CAPTURE: usize = 22;
const ID_SELECT_TEXT: usize = 24;
const ID_TEXT_BACK: usize = 25;
const ID_TEXT_COPY_ALL: usize = 26;
const ID_TEXT_ACTIVATE: usize = 27;
const ID_TEXT_STOP: usize = 28;
const TIMER_TEXT_COPY: usize = 5;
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

/// Pregunta que se repite, con la imagen, al pulsar «Activar y reintentar».
#[derive(Clone)]
struct VisionOffRetry {
    text: String,
    auto: bool,
    /// Modo forzado de la pregunta original (p. ej. «Traducir»).
    forced: Option<crate::harness::Mode>,
    /// Si hay una respuesta solo con texto que el reintento sustituye.
    replace: bool,
}

/// OCR e IA terminados de una captura y un modelo (`endpoint|modelo`),
/// para no repetirlos al volver a abrir la vista de texto. Solo se
/// guardan resultados terminados buenos; error o cancelación no.
#[derive(Clone)]
struct TextCache {
    conv_id: String,
    key: String,
    ocr: Option<String>,
    ai: Option<text_view::AiState>,
}

struct Chat {
    hwnd: HWND,
    owner: HWND,
    view: HWND,
    input: HWND,
    send: HWND,
    again: HWND,
    /// Identificador único de esta ventana (nunca reutilizado).
    id: WindowId,
    /// DPI de las fuentes compartidas que aplica esta ventana (0: ninguna).
    font_dpi: u32,
    conv: Conversation,
    shot: Option<Arc<Shot>>,
    thumb: Option<Image>,
    status: String,
    /// Identifica la petición en curso; los eventos de otras se descartan.
    gen: usize,
    cancel: Option<Arc<llm::Stop>>,
    /// Respuesta parcial y posición donde empieza en la vista.
    partial: String,
    /// Fuentes acumuladas del turno en curso, para pintar citas.
    pending_sources: Vec<crate::history::Source>,
    /// Turno forzado a acción directa: sus `[n]` son texto literal.
    pending_direct: bool,
    /// Modo forzado del turno en curso, para repetirlo al reintentar.
    last_forced: Option<crate::harness::Mode>,
    /// Respuesta solo con texto apartada mientras se reintenta con la
    /// imagen: si el reintento no da texto, vuelve al historial.
    stashed_prev: Option<Message>,
    start: i32,
    dirty: bool,
    /// Plantilla de búsqueda del navegador, de `Config::load()`.
    search_template: String,
    /// Botón flotante junto a la selección, oculto salvo con selección.
    sel_btn: HWND,
    translate_btn: HWND,
    /// «Activar y reintentar»: ocupa la misma fila que «Traducir»
    /// cuando no hay texto legible y el envío de la imagen está off.
    enable_btn: HWND,
    save_btn: HWND,
    save_as_btn: HWND,
    copy_btn: HWND,
    select_text_btn: HWND,
    /// Vista «Seleccionar texto» (RichEdit plano de solo lectura).
    text_view: HWND,
    text_back_btn: HWND,
    text_copy_btn: HWND,
    text_activate_btn: HWND,
    text_stop_btn: HWND,
    /// Estado de la vista de texto si está abierta y su cancelación.
    text_state: Option<text_view::State>,
    text_gen: usize,
    text_cancel: Option<Arc<llm::Stop>>,
    text_active: bool,
    /// Cancelación del OCR de la ventana (`open`) y del de la vista de texto.
    ocr_cancel: Option<crate::ocr::Cancel>,
    text_ocr_cancel: Option<crate::ocr::Cancel>,
    /// OCR e IA terminados de esta captura y modelo, para no repetirlos
    /// al volver a abrir la vista. Se borra al cambiar de captura.
    text_cache: Option<TextCache>,
    /// «Copiado» en el botón «Copiar todo» durante 2 s, sin tocar el texto.
    text_copied: bool,
    /// Error de la vista de texto en una línea fuera del texto.
    text_error: Option<String>,
    /// Diálogo «Guardar como…» abierto: no se abre un segundo.
    dialog_open: bool,
    /// «Traducir» visible solo si el OCR de la captura es otro idioma.
    translate_visible: bool,
    /// Ya pulsado: no vuelve a ofrecerse en esta captura.
    translate_used: bool,
    /// Texto OCR de la captura, para decidir el botón al abrir o al terminar.
    translate_text: String,
    enable_visible: bool,
    /// Pregunta pendiente de reintentar con la imagen al activar el envío.
    pending_vision_off: Option<VisionOffRetry>,
    /// Sugerencia con texto legible, para añadirla al terminar el turno.
    pending_vision_off_suggestion: Option<(String, Option<bool>)>,
    sel_range: CHARRANGE,
    sel_text: String,
    /// Oculta y ojeable para reutilizarla al abrir (solo una a la vez).
    hidden_reusable: bool,
    /// Estado explícito: abierta, oculta para capturar o cerrada en memoria.
    window_state: WindowState,
}

/// Foto de una ventana oculta para capturar: `HWND` + id, posición y
/// si estaba maximizada, para restaurarla sin tocar su contenido.
#[derive(Clone, Copy)]
struct ChatSnapshot {
    hwnd: HWND,
    id: WindowId,
    rect: RECT,
    maximized: bool,
}

#[derive(Clone, Copy)]
struct SettingsSnapshot {
    hwnd: HWND,
    rect: RECT,
    maximized: bool,
}

struct CaptureSnapshot {
    chats: Vec<ChatSnapshot>,
    settings: Option<SettingsSnapshot>,
    foreground: HWND,
    /// Todos los ocultados (chats y Ajustes) de arriba a abajo según
    /// el orden Z real con el que se ocultan, para restaurarlos en ese
    /// orden y no en el de creación ni de uso.
    z: Vec<HWND>,
}

thread_local! {
    /// RTF acumulado por el callback de `EM_STREAMOUT` (solo en este hilo).
    static STREAM_OUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

thread_local! {
    /// Estados por ventana, por `HWND`: con una sola ventana en uso, el
    /// llamante resuelve su `HWND` con `current_hwnd()`.
    static CHATS: RefCell<WindowRegistry<Chat>> = RefCell::new(WindowRegistry::new());
    /// Fuentes compartidas por DPI, fuera del estado de cada ventana.
    static SHARED_FONTS: RefCell<SharedFonts> = RefCell::new(SharedFonts::new());
    /// Rectángulo de la ventana al destruirla, para reaplicarlo al crearla.
    static SAVED_RECT: RefCell<Option<RECT>> = const { RefCell::new(None) };
    /// Foto de las ventanas ocultadas para capturar (chats y Ajustes),
    /// con el foco previo: se restaura siempre al terminar la captura.
    static CAPTURE_SNAPSHOT: RefCell<Option<CaptureSnapshot>> = const { RefCell::new(None) };
    /// Borradores sin enviar por conversación, al cerrar la ventana.
    static DRAFTS: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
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
/// recrea las fuentes y reposiciona) ya ve la escala nueva en `fonts(hwnd)`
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

/// Acceso breve al estado de la ventana `hwnd`. Dentro no se debe
/// llamar a nada que envíe mensajes a una ventana.
fn with<R>(hwnd: HWND, f: impl FnOnce(&mut Chat) -> R) -> Option<R> {
    CHATS.with(|c| c.borrow_mut().get_mut(hwnd).map(f))
}

fn all_hwnds() -> Vec<HWND> {
    CHATS.with(|c| c.borrow().hwnds())
}

fn mru_hwnds() -> Vec<HWND> {
    CHATS.with(|c| c.borrow().hwnds_mru())
}

fn touch(hwnd: HWND) {
    CHATS.with(|c| c.borrow_mut().touch(hwnd));
}

/// Número de ventanas abiertas según el estado explícito (incluye las
/// ocultas para capturar; excluye las cerradas en memoria).
fn count_open() -> usize {
    let states: Vec<WindowState> = all_hwnds()
        .into_iter()
        .filter_map(|h| with(h, |c| c.window_state))
        .collect();
    crate::chat_windows::count_open(&states)
}

fn find_by_conv(conv_id: &str) -> Option<HWND> {
    all_hwnds().into_iter().find(|h| {
        with(*h, |c| c.window_state != WindowState::Closed && c.conv.id.as_str() == conv_id).unwrap_or(false)
    })
}

/// ids de las conversaciones abiertas, para no borrarlas por caducidad.
pub fn open_conv_ids() -> std::collections::HashSet<String> {
    all_hwnds()
        .into_iter()
        .filter_map(|h| with(h, |c| (c.window_state != WindowState::Closed).then(|| c.conv.id.clone())).flatten())
        .collect()
}

pub fn can_open_new() -> bool {
    crate::chat_windows::can_open_new(count_open())
}

/// Consultas abiertas (no cerradas en memoria ni ocultas para
/// capturar), de la más reciente a la menos reciente.
pub fn open_consultations() -> Vec<Conversation> {
    mru_hwnds()
        .into_iter()
        .filter_map(|h| with(h, |c| (c.window_state == WindowState::Open).then(|| c.conv.clone())).flatten())
        .collect()
}

/// Trae al frente `hwnd`: minimizada se restaura con `SW_RESTORE`
/// (conserva el maximizado) y con foco en su caja de texto.
fn focus_window(hwnd: HWND) {
    show_chat(hwnd);
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        if let Some(input) = with(hwnd, |c| c.input) {
            let _ = SetFocus(input);
        }
    }
}

/// Trae al frente la ventana abierta usada más recientemente.
pub fn focus_mru() -> bool {
    if let Some(hwnd) = mru_hwnds().into_iter().find(|h| with(*h, |c| c.window_state == WindowState::Open).unwrap_or(false)) {
        focus_window(hwnd);
        true
    } else {
        false
    }
}

/// Trae al frente la ventana de `conv_id` si está registrada.
pub fn focus_conv(conv_id: &str) -> bool {
    if let Some(hwnd) = find_by_conv(conv_id) {
        focus_window(hwnd);
        true
    } else {
        false
    }
}

/// Cierra (oculta) todas las ventanas, cortando sus peticiones. Se
/// conservan en el historial; como mucho una queda oculta reutilizable.
pub fn close_all() {
    for hwnd in all_hwnds() {
        close_window(hwnd);
    }
}

fn window_title(conv: &Conversation) -> String {
    let base = if conv.messages.is_empty() {
        crate::i18n::t_current(crate::i18n::Key::CapturePrefix).into()
    } else {
        conv.title()
    };
    crate::chat_windows::make_title(&base, &crate::main_time(conv.updated))
}

fn update_window_title(hwnd: HWND) {
    if let Some(t) = with(hwnd, |c| window_title(&c.conv)) {
        set_text(hwnd, &t);
    }
}

fn is_reusable_hidden(hwnd: HWND) -> bool {
    !unsafe { IsWindowVisible(hwnd).as_bool() }
        && with(hwnd, |c| c.window_state == WindowState::Closed && c.hidden_reusable && c.cancel.is_none() && window_text(c.input).is_empty()).unwrap_or(false)
}

fn reusable_hidden() -> Option<HWND> {
    mru_hwnds().into_iter().find(|h| is_reusable_hidden(*h))
}

/// ¿Sigue registrada la ventana `id` en `hwnd`? Descarta avisos de
/// una ventana ya cerrada aunque el sistema reutilice su `HWND`.
fn is_current(hwnd: HWND, id: WindowId) -> bool {
    CHATS.with(|c| c.borrow().matches(hwnd, id))
}

/// Ventana raíz (de nivel superior) de un control hijo: la de chat
/// de la que forma parte, sin pasar por «la ventana actual».
fn root(hwnd: HWND) -> HWND {
    unsafe {
        let r = GetAncestor(hwnd, GA_ROOT);
        if r.0.is_null() { hwnd } else { r }
    }
}

/// Par de fuentes compartidas de la escala `dpi`, sin adquirirlas.
fn shared_pair(dpi: u32) -> FontPair {
    SHARED_FONTS.with(|f| f.borrow().pair(dpi)).unwrap_or_default()
}

/// Orden Z real de `hwnds` de arriba a abajo, recorriendo con
/// `GetWindow(..., GW_HWNDNEXT)` desde cada ventana hacia abajo.
fn z_order_top_to_bottom(hwnds: &[HWND]) -> Vec<HWND> {
    let mut sorted = hwnds.to_vec();
    for i in 0..sorted.len() {
        for j in (i + 1)..sorted.len() {
            let above = unsafe {
                let mut cur = sorted[j];
                let mut up = false;
                while !cur.0.is_null() {
                    cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
                    if cur == sorted[i] {
                        up = true;
                        break;
                    }
                }
                up
            };
            if above {
                sorted.swap(i, j);
            }
        }
    }
    sorted
}

/// Oculta chats y Ajustes para capturar, sin tocar su estado: sin
/// temporizadores ni limpieza de respuestas, textos ni miniaturas.
/// Guarda `HWND` + id, posición, si estaba maximizada y el foco previo.
/// Minimizadas o ya ocultas no se tocan; si ya hay una foto, no se
/// vuelve a ocultar (el selector ya está abierto).
pub fn hide_for_capture() {
    if CAPTURE_SNAPSHOT.with(|s| s.borrow().is_some()) {
        return;
    }
    let mut chats: Vec<ChatSnapshot> = Vec::new();
    unsafe {
        for h in all_hwnds() {
            let info = with(h, |c| {
                (c.window_state == WindowState::Open && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool())
                    .then_some((c.id, c.hwnd))
            }).flatten();
            if let Some((id, hwnd)) = info {
                let mut rect = RECT::default();
                if GetWindowRect(hwnd, &mut rect).is_ok() {
                    chats.push(ChatSnapshot { hwnd, id, rect, maximized: IsZoomed(hwnd).as_bool() });
                }
            }
        }
        let settings = crate::settings::window();
        let settings_snap = if !settings.0.is_null() && IsWindowVisible(settings).as_bool() && !IsIconic(settings).as_bool() {
            let mut rect = RECT::default();
            if GetWindowRect(settings, &mut rect).is_ok() {
                Some(SettingsSnapshot { hwnd: settings, rect, maximized: IsZoomed(settings).as_bool() })
            } else { None }
        } else { None };
        let foreground = GetForegroundWindow();
        if chats.is_empty() && settings_snap.is_none() {
            // Nada que ocultar: no se crea foto; el foco no se toca.
            // (Si había una foto previa ya se habría salido arriba.)
            return;
        }
        let mut hidden: Vec<HWND> = chats.iter().map(|c| c.hwnd).collect();
        if let Some(s) = settings_snap {
            hidden.push(s.hwnd);
        }
        let z = z_order_top_to_bottom(&hidden);
        CAPTURE_SNAPSHOT.with(|s| {
            *s.borrow_mut() = Some(CaptureSnapshot { chats: chats.clone(), settings: settings_snap, foreground, z });
        });
        for snap in &chats {
            let _ = SetWindowDisplayAffinity(snap.hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(snap.hwnd, SW_HIDE);
            with(snap.hwnd, |c| {
                if c.id == snap.id {
                    c.window_state = WindowState::HiddenForCapture;
                }
            });
        }
        if let Some(s) = settings_snap {
            let _ = SetWindowDisplayAffinity(s.hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(s.hwnd, SW_HIDE);
        }
    }
}

/// Muestra una ventana restaurada justo detrás de `insert_after`,
/// sin activarla: con su rectángulo si no estaba maximizada y con
/// `NOMOVE|NOSIZE` si lo estaba, para conservar el maximizado.
unsafe fn show_restored(hwnd: HWND, rect: RECT, maximized: bool, insert_after: HWND) {
    let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
    if maximized {
        let _ = SetWindowPos(hwnd, insert_after, 0, 0, 0, 0, SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
    } else {
        let _ = SetWindowPos(hwnd, insert_after, rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top, SWP_SHOWWINDOW | SWP_NOACTIVATE);
    }
}

/// Restaura lo ocultado por `hide_for_capture`, siempre: captura
/// correcta, cancelación, fallo o límite. Con `success`, las ventanas
/// vuelven detrás de la nueva sin activarse y sin tocar el foco; en
/// cancelación/fallo el foco vuelve al previo. El orden Z se guarda en
/// la foto y se restaura en ese orden, con `SetWindowPos` encadenando
/// cada ventana detrás de la anterior, y con Ajustes en su sitio.
/// Devuelve si había foto.
pub fn restore_after_capture(success: bool) -> bool {
    let Some(snap) = CAPTURE_SNAPSHOT.with(|s| s.borrow_mut().take()) else {
        return false;
    };
    unsafe {
        // En éxito la ventana nueva (la abierta más reciente, no en la
        // foto) queda arriba de todas las restauradas; sin ella, o en
        // cancelación, la primera restaurada va al frente.
        let mut insert_after: Option<HWND> = None;
        if success {
            insert_after = mru_hwnds().into_iter().find(|h| {
                !snap.chats.iter().any(|c| c.hwnd == *h)
                    && with(*h, |c| c.window_state == WindowState::Open).unwrap_or(false)
            });
        }
        let insert_after = insert_after.unwrap_or(HWND_TOP);
        // Sin orden Z guardado (foto creada a mano en pruebas): chats
        // y luego Ajustes, como antes.
        let order = if snap.z.is_empty() {
            let mut v: Vec<HWND> = snap.chats.iter().map(|c| c.hwnd).collect();
            if let Some(s) = snap.settings {
                v.push(s.hwnd);
            }
            v
        } else {
            snap.z.clone()
        };
        let mut behind: HWND = insert_after;
        for hwnd in order {
            if let Some(s) = snap.settings.filter(|s| s.hwnd == hwnd) {
                show_restored(hwnd, s.rect, s.maximized, behind);
                behind = hwnd;
            } else if let Some(snap_chat) = snap.chats.iter().find(|c| c.hwnd == hwnd) {
                // Solo restaurar la ventana que se ocultó: descarta si
                // el HWND se reutilizó o la conversación cambió.
                let still = with(hwnd, |c| (c.id == snap_chat.id && c.window_state == WindowState::HiddenForCapture).then_some(c.hwnd));
                if let Some(hwnd) = still.flatten() {
                    with(hwnd, |c| c.window_state = WindowState::Open);
                    show_restored(hwnd, snap_chat.rect, snap_chat.maximized, behind);
                    behind = hwnd;
                    make_thumb(hwnd);
                }
            }
        }
        if !success && !snap.foreground.0.is_null() && IsWindow(snap.foreground).as_bool() {
            let _ = SetForegroundWindow(snap.foreground);
        }
    }
    true
}

fn show_chat(hwnd: HWND) {
    if let Some(h) = with(hwnd, |c| { c.hidden_reusable = false; c.window_state = WindowState::Open; c.hwnd }) {
        touch(hwnd);
        unsafe {
            let _ = KillTimer(h, TIMER_HIDE);
            let _ = KillTimer(h, TIMER_TRIM);
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            } else {
                let _ = ShowWindow(h, SW_SHOW);
            }
        }
        make_thumb(hwnd);
    }
    // Sin ventana (destruida tras 60 s oculta) no hay nada que mostrar:
    // la próxima captura o historial abrirá una nueva con `open`.
}

/// Cancela el OCR en espera de la ventana (si lo hay) sin tocar el
/// estado de la vista de texto.
fn cancel_ocr(hwnd: HWND) {
    with(hwnd, |c| {
        if let Some(f) = &c.ocr_cancel {
            f.request();
        }
        c.ocr_cancel = None;
    });
}

/// Cancela el OCR en espera de la vista de texto (si lo hay).
fn cancel_text_ocr(hwnd: HWND) {
    with(hwnd, |c| {
        if let Some(f) = &c.text_ocr_cancel {
            f.request();
        }
        c.text_ocr_cancel = None;
    });
}

/// Cierra una ventana: para respuesta y lectura de texto, re-lee el
/// borrador tras parar y lo guarda en memoria por conversación si
/// queda texto; con borrador se destruye al momento (y antes la
/// cerrada reutilizable anterior), sin texto queda oculta como la
/// única cerrada reutilizable. X, Alt+F4, Esc y «Cerrar todas»
/// pasan por aquí.
fn close_window(hwnd: HWND) {
    cancel_ocr(hwnd);
    if with(hwnd, |c| c.text_active).unwrap_or(false) {
        close_text_view(hwnd);
    }
    stop_text_reading(hwnd);
    stop(hwnd);
    let Some((hwnd, conv_id, input)) = with(hwnd, |c| (c.hwnd, c.conv.id.clone(), c.input)) else { return };
    let draft = window_text(input);
    let has_draft = !draft.is_empty();
    if has_draft {
        DRAFTS.with(|d| crate::chat_windows::drafts_insert(&mut d.borrow_mut(), &conv_id, draft));
    }
    // Como mucho una cerrada en memoria: al cerrar otra, la anterior
    // se destruye al momento, no a los 60 s.
    for h in all_hwnds() {
        if h != hwnd && with(h, |c| c.window_state == WindowState::Closed).unwrap_or(false) {
            destroy_chat(h);
        }
    }
    if has_draft {
        destroy_chat(hwnd);
        return;
    }
    for h in all_hwnds() {
        if h != hwnd {
            with(h, |c| c.hidden_reusable = false);
        }
    }
    // Sin borrador queda oculta reutilizable, pero como `hide_chat`:
    // suelta la captura sin comprimir y la miniatura, y programa el
    // trim a 2 s y la destrucción a 60 s si sigue oculta e inactiva.
    if let Some(shot) = with(hwnd, |c| c.shot.clone()).flatten() {
        shot.release_img();
    }
    with(hwnd, |c| {
        c.window_state = WindowState::Closed;
        c.hidden_reusable = true;
        c.thumb = None;
    });
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        let _ = SetTimer(hwnd, TIMER_TRIM, 2000, None);
        let _ = SetTimer(hwnd, TIMER_HIDE, 60_000, None);
    }
}

/// Si la ventana está oculta y no hay respuesta ni texto sin enviar,
/// programa su destrucción.
fn schedule_destroy_if_idle(hwnd: HWND) {
    let Some((hwnd, busy, input)) = with(hwnd, |c| (c.hwnd, c.cancel.is_some(), c.input)) else { return };
    if unsafe { IsWindowVisible(hwnd).as_bool() } || busy || !window_text(input).is_empty() {
        return;
    }
    unsafe {
        let _ = SetTimer(hwnd, TIMER_HIDE, 60_000, None);
    }
}

fn hide_still_idle(hwnd: HWND) -> bool {
    let Some((hwnd, busy, input)) = with(hwnd, |c| (c.hwnd, c.cancel.is_some(), c.input)) else { return false };
    !unsafe { IsWindowVisible(hwnd).as_bool() } && !busy && window_text(input).is_empty()
}

fn destroy_chat(hwnd: HWND) {
    let Some((_id, chat)) = CHATS.with(|c| c.borrow_mut().remove(hwnd)) else { return };
    if let Some(f) = &chat.text_cancel {
        f.request();
    }
    if let Some(f) = &chat.ocr_cancel {
        f.request();
    }
    if let Some(f) = &chat.text_ocr_cancel {
        f.request();
    }
    let font_dpi = chat.font_dpi;
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() && rect.right > rect.left && rect.bottom > rect.top {
            SAVED_RECT.with(|s| *s.borrow_mut() = Some(rect));
        }
        let _ = KillTimer(hwnd, TIMER_HIDE);
        let _ = KillTimer(hwnd, TIMER_TRIM);
        let _ = KillTimer(hwnd, TIMER_FLUSH);
        let _ = KillTimer(hwnd, TIMER_STATUS);
        // Vaciar todos los WM_APP_* en cola, liberando sus Box: cada
        // uno lleva su tipo de aviso en el LPARAM.
        let mut m = MSG::default();
        for msg in [WM_APP_EVENT, WM_APP_OCR_DETECTED, WM_APP_CAPTURE_RESULT, WM_APP_TEXT_EVENT, WM_APP_TEXT_OCR, WM_APP_TEXT_VISION] {
            while PeekMessageW(&mut m, hwnd, msg, msg, PM_REMOVE).as_bool() {
                match m.message {
                    WM_APP_EVENT => drop(Box::from_raw(m.lParam.0 as *mut (WindowId, usize, Event))),
                    WM_APP_OCR_DETECTED => drop(Box::from_raw(m.lParam.0 as *mut (WindowId, String, String))),
                    WM_APP_CAPTURE_RESULT => drop(Box::from_raw(m.lParam.0 as *mut (WindowId, String))),
                    WM_APP_TEXT_EVENT => drop(Box::from_raw(m.lParam.0 as *mut (WindowId, usize, TextEvent))),
                    WM_APP_TEXT_OCR => drop(Box::from_raw(m.lParam.0 as *mut (WindowId, usize, Result<String, String>))),
                    _ => drop(Box::from_raw(m.lParam.0 as *mut (WindowId, usize, Option<bool>))),
                }
            }
        }
        let _ = DestroyWindow(hwnd);
    }
    if font_dpi != 0 {
        SHARED_FONTS.with(|f| f.borrow_mut().release(font_dpi));
    }
    trim_working_set();
}

/// Conversación nueva a partir de una captura, colocada junto a la selección.
pub fn start(owner: HWND, img: Image, rect: RECT, capture: crate::image::CaptureInfo) -> bool {
    let cfg = Config::load();
    let Some(hwnd) = open(owner, Conversation::new(), Arc::new(Shot::new_with_capture(img, capture)), Some(rect)) else { return false };
    let auto = crate::i18n::effective_auto_prompt(&cfg);
    if !auto.trim().is_empty() {
        ask(hwnd, auto, true);
    }
    true
}

pub fn resume(owner: HWND, conv: Conversation) {
    let img = std::fs::read(image_path(&conv.id)).ok().and_then(|b| Image::from_png(&b).ok());
    // Sin imagen (borrada a mano) la conversación se puede leer, pero no continuar.
    match img {
        Some(i) => {
            let _ = open(owner, conv, Arc::new(Shot::new(i)), None);
        }
        None => {
            let blank = Image { w: 1, h: 1, px: vec![0, 0, 0, 255] };
            let Some(hwnd) = open(owner, conv, Arc::new(Shot::new(blank)), None) else { return };
            with(hwnd, |c| {
                c.shot = None;
                c.thumb = None;
            });
            // Sin imagen ni miniatura: botones y menú contextual fuera
            // (open() ya los había habilitado con el blanco).
            refresh_capture_buttons(hwnd);
        }
    }
}

fn open(owner: HWND, conv: Conversation, shot: Arc<Shot>, near: Option<RECT>) -> Option<HWND> {
    // Conversación ya abierta: traer su ventana al frente sin tocar su
    // estado. Dos ventanas nunca editan la misma conversación.
    if let Some(hwnd) = find_by_conv(&conv.id) {
        focus_window(hwnd);
        return Some(hwnd);
    }
    if !crate::chat_windows::can_open_new(count_open()) {
        return None;
    }
    let reused = reusable_hidden();
    let hwnd = match reused {
        Some(h) => h,
        None => create(owner, &conv)?,
    };
    if reused.is_some() {
        cancel_ocr(hwnd);
        cancel_text_reading(hwnd);
        stop(hwnd);
    }
    unsafe {
        let _ = KillTimer(hwnd, TIMER_HIDE);
        let _ = KillTimer(hwnd, TIMER_TRIM);
        let _ = KillTimer(hwnd, TIMER_STATUS);
    }
    let cfg = Config::load();
    let template = cfg.browser_search_url.clone();
    let mut body = String::new();
    for m in conv.messages.iter().filter(|m| !m.auto) {
        body += &message_rtf(m, &template, true);
    }
    let conv_id = conv.id.clone();
    let (view, input) = with(hwnd, |c| {
        c.conv = conv;
        c.shot = Some(shot.clone());
        c.status = idle_status();
        c.search_template = template.clone();
        c.translate_visible = false;
        c.translate_used = false;
        c.translate_text.clear();
        c.enable_visible = false;
        c.pending_vision_off = None;
        c.pending_vision_off_suggestion = None;
        c.last_forced = None;
        c.stashed_prev = None;
        // Sin datos de la conversación anterior: la reutilizable se vacía.
        c.text_active = false;
        c.text_state = None;
        c.text_cancel = None;
        c.ocr_cancel = None;
        c.text_ocr_cancel = None;
        c.text_gen += 1;
        c.text_cache = None;
        c.text_copied = false;
        c.text_error = None;
        c.dialog_open = false;
        c.partial.clear();
        c.dirty = false;
        c.thumb = None;
        c.hidden_reusable = false;
        c.window_state = WindowState::Open;
        c.pending_sources.clear();
        c.pending_direct = false;
        c.start = 0;
        c.sel_range = CHARRANGE::default();
        c.sel_text.clear();
        (c.view, c.input)
    })?;
    update_window_title(hwnd);
    // El botón «Traducir» no debe esperar al OCR ni retrasar la primera
    // petición. Con un modelo sin visión el OCR lo hace la petición y
    // llega por `Event::Ocr`: un solo OCR por captura. Con visión, se
    // hace en otro hilo y sin retrasar la primera respuesta.
    if let Some(t) = with(hwnd, |c| c.conv.ocr.clone()).flatten().filter(|t| !t.trim().is_empty()) {
        refresh_translate_button(hwnd, &t);
    } else if crate::llm::vision_initial(&cfg, false) {
        let window_id = with(hwnd, |c| c.id).unwrap_or(WindowId::UNASSIGNED);
        let target = hwnd.0 as isize;
        // Por la cola única de OCR: con un hilo por ventana el pico era
        // de decenas de MiB por ventana. El manejador valida que el
        // `conv_id` siga siendo el actual, así que el retraso en cola
        // no contamina otra captura.
        let conv_id_ocr = conv_id.clone();
        let ocr_cancel = crate::ocr::submit(shot, Box::new(move |result| {
            if let Ok(t) = result {
                if !t.trim().is_empty() {
                    let p = Box::into_raw(Box::new((window_id, conv_id_ocr, t)));
                    unsafe {
                        if PostMessageW(HWND(target as *mut _), WM_APP_OCR_DETECTED, WPARAM(0), LPARAM(p as isize)).is_err() {
                            drop(Box::from_raw(p));
                        }
                    }
                }
            }
        }));
        with(hwnd, |c| c.ocr_cancel = Some(ocr_cancel));
    }
    refresh_capture_buttons(hwnd);
    make_thumb(hwnd);
    // Con la miniatura hecha, el original a tamaño completo se guarda
    // en `-full.png` en un hilo propio: al terminar, el propio hilo
    // suelta el BGRA, así que la ventana no lo retiene hasta enviar.
    // Guardar/Copiar caen al fichero, y si la escritura falla se
    // conserva la imagen viva para reintentar. Si cabe en `MAX_SEND`
    // no hace nada. El envío lo vuelve a pedir: si ya está guardado
    // (o en curso) no reescribe nada.
    if let Some(shot) = with(hwnd, |c| c.shot.clone()).flatten() {
        let _ = shot.preserve_full_async(&crate::history::full_path(&conv_id));
    }
    set_text(input, "");
    if let Some(draft) = DRAFTS.with(|d| crate::chat_windows::drafts_take(&mut d.borrow_mut(), &conv_id)) {
        if !draft.is_empty() {
            set_text(input, &draft);
        }
    }
    set_text(view, "");
    replace_from(hwnd, view, 0, &body, true);
    unsafe {
        if let Some(r) = near {
            place(hwnd, r);
        }
        layout(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(input);
        let _ = InvalidateRect(hwnd, None, true);
    }
    Some(hwnd)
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

fn create(owner: HWND, conv: &Conversation) -> Option<HWND> {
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
        // Títulos iniciales en el idioma actual; `retext_buttons(hwnd)` los
        // vuelve a fijar (y los actualiza al cambiar el idioma).
        let send_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Send));
        let again_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::NewCapture));
        let translate_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Translate));
        let sel_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::SearchInBrowser));
        let save_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Save));
        let save_as_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::SaveAs));
        let copy_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Copy));
        let enable_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::EnableAndRetry));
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
        let enable_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(enable_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_ENABLE_VISION as *mut _), instance(), None,
        ).ok()?;
        let save_btn = child(w!("BUTTON"), PCWSTR(save_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_SAVE).ok()?;
        let save_as_btn = child(w!("BUTTON"), PCWSTR(save_as_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_SAVE_AS).ok()?;
        let copy_btn = child(w!("BUTTON"), PCWSTR(copy_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_COPY_CAPTURE).ok()?;
        // Ocultos hasta abrir la vista de texto: sin WS_VISIBLE.
        let text_view = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("RICHEDIT50W"), w!(""),
            WINDOW_STYLE(WS_CHILD.0 | WS_VSCROLL.0 | (ES_MULTILINE | ES_READONLY) as u32), 0, 0, 10, 10, hwnd, None, instance(), None,
        ).ok()?;
        let back_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::TextBack));
        let copy_all_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::TextCopyAll));
        let activate_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::TextActivate));
        let text_back_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(back_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_TEXT_BACK as *mut _), instance(), None,
        ).ok()?;
        let text_copy_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(copy_all_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_TEXT_COPY_ALL as *mut _), instance(), None,
        ).ok()?;
        let text_activate_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(activate_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_TEXT_ACTIVATE as *mut _), instance(), None,
        ).ok()?;
        let stop_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Stop));
        let text_stop_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(stop_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_TEXT_STOP as *mut _), instance(), None,
        ).ok()?;
        let select_text_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::SelectText));
        let select_text_btn = child(w!("BUTTON"), PCWSTR(select_text_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_SELECT_TEXT).ok()?;
        let _ = SetWindowTheme(view, w!("DarkMode_Explorer"), None);
        let _ = SetWindowTheme(text_view, w!("DarkMode_Explorer"), None);
        let _ = SetWindowSubclass(input, Some(input_proc), 1, 0);
        let _ = SetWindowSubclass(view, Some(view_proc), 1, 0);
        let _ = SetWindowSubclass(text_view, Some(text_view_proc), 1, 0);
        let _ = SetWindowSubclass(text_back_btn, Some(text_button_proc), 1, 0);
        let _ = SetWindowSubclass(text_copy_btn, Some(text_button_proc), 1, 0);
        let _ = SetWindowSubclass(text_activate_btn, Some(text_button_proc), 1, 0);
        let _ = SetWindowSubclass(text_stop_btn, Some(text_button_proc), 1, 0);
        send(view, EM_SETBKGNDCOLOR, 0, BG.0 as isize);
        send(view, EM_EXLIMITTEXT, 0, 16 << 20);
        // Sin detección automática: los enlaces son solo los campos propios.
        send(view, EM_AUTOURLDETECT, 0, 0);
        send(view, EM_SETEVENTMASK, 0, (ENM_LINK | ENM_SELCHANGE | ENM_SCROLL) as isize);
        send(text_view, EM_SETBKGNDCOLOR, 0, BG.0 as isize);
        send(text_view, EM_EXLIMITTEXT, 0, 16 << 20);
        send(text_view, EM_AUTOURLDETECT, 0, 0);
        // Formato del tema desde el primer carácter, no el negro por
        // defecto del RichEdit: `render_text_view` lo reaplica.
        text_view::apply_default_charformat(text_view);

        let window_id = CHATS.with(|c| c.borrow_mut().allocate_id());
        CHATS.with(|c| {
            c.borrow_mut().insert(
                hwnd,
                window_id,
                Chat {
                    hwnd, owner, view, input, send: send_b, again, sel_btn, translate_btn, enable_btn,
                    save_btn, save_as_btn, copy_btn, select_text_btn, text_view, text_back_btn, text_copy_btn, text_activate_btn, text_stop_btn,
                    text_state: None, text_gen: 0, text_cancel: None, text_active: false, ocr_cancel: None, text_ocr_cancel: None,
                    text_cache: None, text_copied: false, text_error: None, dialog_open: false,
                    translate_visible: false, translate_used: false, translate_text: String::new(),
                    enable_visible: false, pending_vision_off: None, pending_vision_off_suggestion: None,
                    id: window_id, font_dpi: 0,
                    conv: conv.clone(), shot: None, thumb: None, status: String::new(),
                    gen: next_gen(), cancel: None, partial: String::new(), pending_sources: Vec::new(), pending_direct: false,
                    last_forced: None, stashed_prev: None, start: 0, dirty: false,
                    search_template: Config::load().browser_search_url,
                    sel_range: CHARRANGE::default(), sel_text: String::new(), hidden_reusable: false, window_state: WindowState::Open,
                },
            );
        });
        retext_buttons(hwnd);
        fonts(hwnd);
        if let Some(r) = SAVED_RECT.with(|s| s.borrow_mut().take()) {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool()
                && r.left >= mi.rcWork.left && r.top >= mi.rcWork.top
                && r.right <= mi.rcWork.right && r.bottom <= mi.rcWork.bottom
            {
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        Some(hwnd)
    }
}

fn fonts(hwnd: HWND) {
    let Some((input, text_view, text_active, old_dpi)) =
        with(hwnd, |c| (c.input, c.text_view, c.text_active, c.font_dpi))
    else { return };
    let dpi = dpi_of(hwnd);
    if old_dpi == dpi && old_dpi != 0 {
        return;
    }
    // Se adquiere el nuevo par antes de soltar el anterior: si la
    // escala no cambia de fondo, las dos ventanas comparten el par.
    let pair = SHARED_FONTS.with(|f| f.borrow_mut().acquire(dpi));
    with(hwnd, |c| c.font_dpi = dpi);
    send(input, WM_SETFONT, pair.main.0 as usize, 1);
    if text_active {
        send(text_view, WM_SETFONT, pair.main.0 as usize, 1);
    }
    if old_dpi != 0 {
        SHARED_FONTS.with(|f| f.borrow_mut().release(old_dpi));
    }
    // Tras un cambio de escala, el formato de la vista se reaplica
    // (con el texto intacto, `set_segments_preserving` no reescribe).
    if text_active {
        render_text_view(hwnd);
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
        let candidate = RECT { left: x, top: y, right: x + w, bottom: y + h };
        let mut existing = Vec::new();
        for h in all_hwnds() {
            if h == hwnd {
                continue;
            }
            // Solo abiertas: las cerradas no cuentan; las ocultas para
            // capturar cuentan con la posición guardada en la foto.
            let chat_id = with(h, |c| c.id);
            let saved = chat_id.and_then(|id| {
                CAPTURE_SNAPSHOT.with(|s| {
                    s.borrow().as_ref().and_then(|snap| {
                        snap.chats.iter().find(|c| c.hwnd == h && c.id == id).map(|c| c.rect)
                    })
                })
            });
            match saved {
                Some(er) => existing.push(er),
                None => {
                    if with(h, |c| c.window_state == WindowState::Closed).unwrap_or(false) {
                        continue;
                    }
                    let mut er = RECT::default();
                    if GetWindowRect(h, &mut er).is_ok() {
                        existing.push(er);
                    }
                }
            }
        }
        let placed = crate::chat_windows::cascade_position(candidate, a, &existing, (scale(28, dpi_of(hwnd)), scale(28, dpi_of(hwnd))));
        let _ = SetWindowPos(hwnd, None, placed.left, placed.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

struct Areas {
    thumb: RECT,
    save: RECT,
    save_as: RECT,
    copy: RECT,
    select_text: RECT,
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
    let btns = capture_button_rects(l, dpi, r - l);
    // Una fila: la foto en s(46)–s(166); dos filas: s(82)–s(202).
    // La vista empieza 8 px tras la foto, en ambos casos.
    let photo_top = if btns[3].top == s(10) { s(46) } else { s(82) };
    let photo_bottom = photo_top + s(120);
    Areas {
        thumb: RECT { left: l, top: photo_top, right: r, bottom: photo_bottom },
        save: btns[0],
        save_as: btns[1],
        copy: btns[2],
        select_text: btns[3],
        view: RECT { left: l, top: photo_bottom + s(8), right: r, bottom: (row.top - s(6)).max(photo_bottom + s(9)) },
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

/// Botones de captura ENCIMA de la foto, alineados a la izquierda desde
/// `l` con hueco 8. Si los cuatro caben en `available` (el ancho entre
/// márgenes), van en una fila `s(10)`–`s(38)`; si no, los tres primeros
/// en esa fila y «Seleccionar texto» en la siguiente, `s(46)`–`s(74)`.
fn capture_button_rects(l: i32, dpi: u32, available: i32) -> [RECT; 4] {
    let s = |v| scale(v, dpi);
    let gap = s(8);
    let w = [
        capture_button_width(crate::i18n::t_current(crate::i18n::Key::Save), dpi),
        capture_button_width(crate::i18n::t_current(crate::i18n::Key::SaveAs), dpi),
        capture_button_width(crate::i18n::t_current(crate::i18n::Key::Copy), dpi),
        capture_button_width(crate::i18n::t_current(crate::i18n::Key::SelectText), dpi),
    ];
    let one_row = w.iter().sum::<i32>() + 3 * gap <= available;
    let mut out = [RECT::default(); 4];
    let mut x = l;
    for (i, wi) in w.iter().enumerate() {
        let (top, bottom) = if one_row || i < 3 { (s(10), s(38)) } else { (s(46), s(74)) };
        out[i] = RECT { left: x, top, right: x + *wi, bottom };
        x = x + *wi + gap;
        if !one_row && i == 2 {
            x = l;
        }
    }
    out
}

/// Rectángulo real de la miniatura dibujada: a la izquierda de la
/// zona y centrada verticalmente. Solo sobre él se abre el menú de
/// la captura, no sobre el hueco vacío de la zona.
fn drawn_thumb_rect(area: RECT, w: i32, h: i32) -> RECT {
    let y = area.top + (area.bottom - area.top - h) / 2;
    RECT { left: area.left, top: y, right: area.left + w, bottom: y + h }
}

fn layout(hwnd: HWND) {
    let Some((hwnd, kids, visible, enable_visible, text_active)) = with(hwnd, |c| {
        (
            c.hwnd,
            [c.view, c.input, c.send, c.again, c.translate_btn, c.save_btn, c.save_as_btn, c.copy_btn, c.enable_btn, c.select_text_btn],
            c.translate_visible,
            c.enable_visible,
            c.text_active,
        )
    }) else { return };
    if text_active {
        let Some((tv, back, copy, activate, stop_btn)) = with(hwnd, |c| (c.text_view, c.text_back_btn, c.text_copy_btn, c.text_activate_btn, c.text_stop_btn)) else { return };
        let (show_activate, has_copy, busy) = with(hwnd, |c| c.text_state.as_ref().map(|s| (s.show_activate(), s.copy_all_text().is_some(), s.is_busy()))).flatten().unwrap_or((false, false, false));
        let mut c = RECT::default();
        unsafe { let _ = GetClientRect(hwnd, &mut c); }
        let show_error = with(hwnd, |c| c.text_error.is_some()).unwrap_or(false);
        let (v, b, cp, act, _error) = text_view::text_layout_measured(c, dpi_of(hwnd), show_activate, show_error);
        for (h, r) in [(tv, v), (back, b), (copy, cp)] {
            unsafe {
                let _ = SetWindowPos(h, None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
        }
        unsafe {
            let _ = EnableWindow(copy, if has_copy { BOOL(1) } else { BOOL(0) });
            if let Some(r) = act {
                let _ = SetWindowPos(activate, None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            } else {
                let _ = ShowWindow(activate, SW_HIDE);
            }
            // «Parar» en la misma fila, a la izquierda de «Copiar todo»
            // y solo mientras la lectura de la IA está en curso.
            let dpi = dpi_of(hwnd);
            let stop_w = text_view::stop_button_width(crate::i18n::t_current(crate::i18n::Key::Stop), dpi);
            let right = cp.left - scale(8, dpi);
            let left = right - stop_w.max(1);
            let fits = busy && left > act.map(|r| r.right + scale(8, dpi)).unwrap_or(b.right + scale(8, dpi));
            if fits {
                let _ = SetWindowPos(stop_btn, None, left, cp.top, (right - left).max(1), cp.bottom - cp.top, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            } else {
                let _ = ShowWindow(stop_btn, SW_HIDE);
            }
        }
        unsafe {
            for h in kids {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
        hide_selection_button(hwnd);
        return;
    }
    let a = areas(hwnd);
    for (h, r) in kids.into_iter().zip([a.view, a.input, a.send, a.again, a.translate, a.save, a.save_as, a.copy, a.translate, a.select_text]) {
        unsafe {
            let _ = SetWindowPos(h, None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
    unsafe {
        let _ = ShowWindow(kids[4], if visible { SW_SHOWNORMAL } else { SW_HIDE });
        let _ = ShowWindow(kids[8], if enable_visible { SW_SHOWNORMAL } else { SW_HIDE });
    }
    if let Some([tv, back, copy, activate, stop_btn]) = with(hwnd, |c| [c.text_view, c.text_back_btn, c.text_copy_btn, c.text_activate_btn, c.text_stop_btn]) {
        unsafe {
            for h in [tv, back, copy, activate, stop_btn] {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
    hide_selection_button(hwnd);
}

/// La miniatura se reescala una vez, no en cada repintado.
fn make_thumb(hwnd: HWND) {
    with(hwnd, |c| {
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

pub(crate) fn text_end_raw_pub(view: HWND) -> i32 { text_end_raw(view) }

/// Sustituye lo que hay desde `start` por `body` (RTF), sin mover al usuario si ha subido a leer.
/// La máscara de eventos se suspende durante la sustitución y el botón
/// de selección se actualiza una sola vez, al final, según la selección real.
fn replace_from(hwnd: HWND, view: HWND, start: i32, body: &str, force_end: bool) {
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
    update_selection_button(hwnd);
}

fn append(hwnd: HWND, view: HWND, body: &str, force_end: bool) {
    let end = text_end(view);
    replace_from(hwnd, view, end, body, force_end);
}

/// Muestra «Traducir» solo si el texto OCR es otro idioma con claridad
/// y no se está respondiendo ya.
fn refresh_translate_button(hwnd: HWND, text: &str) {
    // El texto se guarda siempre (aunque haya una respuesta en curso y
    // no se pueda mostrar): `finish` lo reevalúa al terminar.
    let show = with(hwnd, |c| {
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
    with(hwnd, |c| c.translate_visible = show);
    layout(hwnd);
}

fn hide_translate_button(hwnd: HWND) {
    with(hwnd, |c| c.translate_visible = false);
    if let Some(h) = with(hwnd, |c| c.translate_btn) {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

fn hide_enable_vision_button(hwnd: HWND) {
    with(hwnd, |c| c.enable_visible = false);
    if let Some(h) = with(hwnd, |c| c.enable_btn) {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

fn show_enable_vision_button(hwnd: HWND) {
    with(hwnd, |c| c.enable_visible = true);
    layout(hwnd);
}

fn vision_off_suggestion_text(model: &str, sees: Option<bool>) -> String {
    if sees == Some(true) {
        crate::i18n::t_current(crate::i18n::Key::VisionOffSuggestion).replace("{}", model)
    } else {
        crate::i18n::t_current(crate::i18n::Key::VisionOffSuggestionUnknown).into()
    }
}

// ---------- Conversación ----------

fn ask(hwnd: HWND, text: String, auto: bool) {
    ask_mode(hwnd, text, auto, None);
}

fn ask_mode(hwnd: HWND, text: String, auto: bool, forced: Option<crate::harness::Mode>) {
    ask_mode_inner(hwnd, text, auto, forced, false);
}

/// Con `replace`, la pregunta ya está en la vista y en el historial:
/// solo se repite la petición (con la imagen) y la respuesta anterior,
/// solo con texto, se aparta para no arrastrarla como contexto.
fn ask_mode_inner(hwnd: HWND, text: String, auto: bool, forced: Option<crate::harness::Mode>, replace: bool) {
    // El modo se decide una sola vez aquí (forzado o `classify`): así
    // `pending_direct` y la petición usan el mismo, también cuando el
    // usuario escribe «tradúcelo» sin pulsar el botón.
    let mode = forced.unwrap_or_else(|| crate::harness::classify(&text, auto));
    // Mientras se responde no se ofrece «Traducir»: `finish` lo reevalúa.
    hide_translate_button(hwnd);
    hide_enable_vision_button(hwnd);
    with(hwnd, |c| {
        c.pending_vision_off = None;
        c.pending_vision_off_suggestion = None;
        c.last_forced = forced;
        c.stashed_prev = None;
    });
    let Some((hwnd, view, template)) = with(hwnd, |c| (c.hwnd, c.view, c.search_template.clone())) else { return };
    if !replace && !auto {
        let msg = Message { role: "user".into(), text: text.clone(), auto, ..Default::default() };
        append(hwnd, view, &message_rtf(&msg, &template, true), true);
    }
    let start = if replace {
        with(hwnd, |c| c.start).unwrap_or(0)
    } else {
        text_end(view)
    };
    let Some((conv, shot, gen, cancel)) = with(hwnd, |c| {
        let shot = c.shot.clone()?;
        if replace {
            // La respuesta anterior solo con texto sale del contexto;
            // `finish` la restaura si el reintento no da texto.
            if c.conv.messages.last().is_some_and(|m| m.role == "assistant") {
                c.stashed_prev = c.conv.messages.pop();
            }
        } else {
            c.conv.messages.push(Message { role: "user".into(), text, auto, ..Default::default() });
        }
        c.gen = next_gen();
        let cancel = Arc::new(llm::Stop::new());
        c.cancel = Some(cancel.clone());
        c.partial.clear();
        c.pending_sources.clear();
        c.pending_direct = mode == crate::harness::Mode::AccionDirecta;
        c.start = start;
        Some((c.conv.clone(), shot, c.gen, cancel))
    })
    .flatten() else {
        return append(hwnd, view, &md::plain(crate::i18n::t_current(crate::i18n::Key::CaptureGone), md::ERROR), true);
    };
    set_status(hwnd, crate::i18n::t_current(crate::i18n::Key::Preparing));
    refresh_send(hwnd);
    let window_id = with(hwnd, |c| c.id).unwrap_or(WindowId::UNASSIGNED);
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let emit = |e: Event| unsafe {
            let p = Box::into_raw(Box::new((window_id, gen, e)));
            if PostMessageW(HWND(target as *mut _), WM_APP_EVENT, WPARAM(0), LPARAM(p as isize)).is_err() {
                drop(Box::from_raw(p));
            }
        };
        llm::answer_mode(&Config::load(), conv, &shot, &cancel, &emit, Some(mode));
    });
}

fn on_event(hwnd: HWND, id: WindowId, gen: usize, e: Event) {
    if !is_current(hwnd, id) {
        return;
    }
    let Some((hwnd, view, current)) = with(hwnd, |c| (c.hwnd, c.view, c.gen == gen && c.cancel.is_some())) else { return };
    if !current {
        return;
    }
    match e {
        Event::Status(s) => set_status(hwnd, &s),
        Event::Ocr(t) => {
            with(hwnd, |c| c.conv.ocr = Some(t.clone()));
            // El OCR de la petición (modelo sin visión) es el único: el
            // botón «Traducir» se decide a partir de él, sin otro OCR.
            refresh_translate_button(hwnd, &t);
        }
        Event::Sources(s) => {
            with(hwnd, |c| c.pending_sources = s);
        }
        Event::Delta(t) => {
            let first = with(hwnd, |c| {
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
        Event::VisionOffNoText { model, sees } => {
            // Antes de `finish`: si no hay respuesta, este mensaje se
            // saca del historial y el botón lo vuelve a lanzar con la
            // misma captura. Con la captura ya no disponible no se
            // ofrece nada.
            let retry = with(hwnd, |c| c.shot.is_some()).filter(|s| *s).and_then(|_| {
                with(hwnd, |c| c.conv.messages.last().filter(|m| m.role == "user").map(|m| VisionOffRetry { text: m.text.clone(), auto: m.auto, forced: c.last_forced, replace: false }))
            }).flatten();
            with(hwnd, |c| c.pending_vision_off_suggestion = None);
            finish(hwnd, false);
            let text = if sees == Some(true) {
                crate::i18n::t_current(crate::i18n::Key::VisionOffCanSee).replace("{}", &model)
            } else {
                crate::i18n::t_current(crate::i18n::Key::VisionOffUnknownNoText).into()
            };
            append(hwnd, view, &md::plain(&text, md::MUTED), true);
            if let Some(retry) = retry {
                with(hwnd, |c| c.pending_vision_off = Some(retry));
                show_enable_vision_button(hwnd);
            }
        }
        Event::VisionOffWithText { model, sees } => {
            // No bloquea: la respuesta con el texto sigue su curso y
            // `finish` añade la sugerencia y ofrece el botón. El
            // reintento se guarda ya, con el modo forzado original,
            // para sustituir esa respuesta al pulsar el botón.
            with(hwnd, |c| c.pending_vision_off_suggestion = Some((model, sees)));
            if with(hwnd, |c| c.shot.is_some()) == Some(true) {
                let retry = with(hwnd, |c| {
                    c.conv.messages.last().filter(|m| m.role == "user").map(|m| VisionOffRetry {
                        text: m.text.clone(),
                        auto: m.auto,
                        forced: c.last_forced,
                        replace: true,
                    })
                }).flatten();
                if let Some(retry) = retry {
                    with(hwnd, |c| c.pending_vision_off = Some(retry));
                }
            }
        }
        Event::Done => finish(hwnd, false),
        Event::Error(err) => {
            with(hwnd, |c| {
                c.pending_vision_off_suggestion = None;
                c.pending_vision_off = None;
            });
            let partial = with(hwnd, |c| !c.partial.trim().is_empty()) == Some(true);
            let retry = if partial { None } else { with(hwnd, |c| c.conv.messages.last().map(|m| m.text.clone())).flatten() };
            finish(hwnd, false);
            append(hwnd, view, &md::plain(&err, md::ERROR), true);
            // La pregunta vuelve a la caja para reintentar con Intro.
            if let (Some(t), Some(input)) = (retry, with(hwnd, |c| c.input)) {
                if window_text(input).is_empty() {
                    set_text(input, &t);
                    send(input, EM_SETSEL, t.encode_utf16().count(), t.encode_utf16().count() as isize);
                }
            }
        }
    }
}

fn flush(hwnd: HWND, final_text: bool) {
    if let Some((hwnd, view, start, text, template, sources, direct)) = with(hwnd, |c| {
        c.dirty = false;
        (c.hwnd, c.view, c.start, c.partial.clone(), c.search_template.clone(), c.pending_sources.clone(), c.pending_direct)
    }) {
        unsafe {
            let _ = KillTimer(hwnd, TIMER_FLUSH);
        }
        if !text.is_empty() {
            let msg = Message { role: "assistant".into(), text, auto: false, sources, direct };
            replace_from(hwnd, view, start, &message_rtf(&msg, &template, final_text), false);
        }
    }
}

/// Cierra la respuesta en curso guardando lo recibido. Con `stopped`
/// (pulsó «Parar») no se pierde la pregunta aunque no haya texto.
fn finish(hwnd: HWND, stopped: bool) {
    flush(hwnd, true);
    enum Outcome {
        /// Respuesta nueva guardada.
        New,
        /// Reintento sin texto: la respuesta anterior vuelve.
        Restored,
        /// Sin texto y sin respuesta anterior que restaurar.
        None,
        /// Parado sin texto: la pregunta del usuario se conserva.
        StoppedEmpty,
    }
    let outcome = with(hwnd, |c| {
        c.cancel = None;
        let text = std::mem::take(&mut c.partial);
        let sources = std::mem::take(&mut c.pending_sources);
        let direct = std::mem::take(&mut c.pending_direct);
        if text.trim().is_empty() {
            if let Some(prev) = c.stashed_prev.take() {
                // La vista no se ha tocado (sin deltas) y el historial
                // recupera la respuesta anterior, solo con texto.
                c.conv.messages.push(prev);
                if let Err(e) = c.conv.save() {
                    eprintln!("No se pudo guardar el historial: {e}");
                }
                Outcome::Restored
            } else if stopped {
                // Parado sin texto: la pregunta queda en el historial
                // (y vuelve a la caja) para reintentar; no se marca
                // como error ni se pierde.
                Outcome::StoppedEmpty
            } else {
                c.conv.messages.pop();
                Outcome::None
            }
        } else {
            let _ = c.stashed_prev.take();
            c.conv.messages.push(Message { role: "assistant".into(), text, auto: false, sources, direct });
            if let Err(e) = c.conv.save() {
                eprintln!("No se pudo guardar el historial: {e}");
            }
            Outcome::New
        }
    }).unwrap_or(Outcome::None);
    match outcome {
        Outcome::New => {
            // Tras el `flush` (que reescribe desde `start`): la
            // sugerencia se añade aquí, no se borra.
            if let Some((view, suggestion)) = with(hwnd, |c| c.view).zip(with(hwnd, |c| c.pending_vision_off_suggestion.take()).flatten()) {
                append(hwnd, view, &md::plain(&vision_off_suggestion_text(&suggestion.0, suggestion.1), md::MUTED), true);
            }
            // Con texto legible y envío desactivado, el botón sale
            // al terminar, no durante la respuesta.
            if with(hwnd, |c| c.shot.is_some() && c.pending_vision_off.is_some()) == Some(true) {
                show_enable_vision_button(hwnd);
            }
        }
        Outcome::Restored => {}
        Outcome::None => {
            with(hwnd, |c| {
                c.pending_vision_off_suggestion = None;
                c.pending_vision_off = None;
            });
        }
        Outcome::StoppedEmpty => {
            with(hwnd, |c| {
                c.pending_vision_off_suggestion = None;
                c.pending_vision_off = None;
            });
        }
    }
    if stopped {
        if let Some(view) = with(hwnd, |c| c.view) {
            append(hwnd, view, &md::plain(crate::i18n::t_current(crate::i18n::Key::AnswerStopped), md::MUTED), true);
        }
        if matches!(outcome, Outcome::StoppedEmpty) {
            if let (Some(t), Some(input)) = (with(hwnd, |c| c.conv.messages.last().filter(|m| m.role == "user").map(|m| m.text.clone())).flatten(), with(hwnd, |c| c.input)) {
                if window_text(input).is_empty() {
                    set_text(input, &t);
                    send(input, EM_SETSEL, t.encode_utf16().count(), t.encode_utf16().count() as isize);
                }
            }
        }
    }
    // La petición terminó: si «Traducir» no se usó y ya se conoce el
    // texto de la captura, se vuelve a evaluar (por si llegó con otra
    // respuesta en curso y `refresh_translate_button` no lo mostró).
    if let Some(text) = with(hwnd, |c| {
        if c.translate_used || c.translate_text.trim().is_empty() {
            None
        } else {
            Some(c.translate_text.clone())
        }
    }).flatten() {
        refresh_translate_button(hwnd, &text);
    }
    set_status(hwnd, &idle_status());
    refresh_send(hwnd);
    update_window_title(hwnd);
    schedule_destroy_if_idle(hwnd);
}

fn stop(hwnd: HWND) {
    let running = with(hwnd, |c| {
        if let Some(f) = &c.ocr_cancel {
            f.request();
        }
        c.ocr_cancel = None;
        match &c.cancel {
            Some(f) => {
                f.request();
                true
            }
            None => false,
        }
    });
    if running == Some(true) {
        finish(hwnd, true);
    }
}

fn set_status(hwnd: HWND, s: &str) {
    if let Some(hwnd) = with(hwnd, |c| {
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
fn retext_buttons(hwnd: HWND) {
    if let Some((hwnd, send, again, translate, enable, sel, save, save_as, copy, busy, select_text, text_back, text_copy, text_activate, text_stop)) = with(hwnd, |c| (
        c.hwnd, c.send, c.again, c.translate_btn, c.enable_btn, c.sel_btn, c.save_btn, c.save_as_btn, c.copy_btn, c.cancel.is_some(),
        c.select_text_btn, c.text_back_btn, c.text_copy_btn, c.text_activate_btn, c.text_stop_btn,
    )) {
        set_text(send, if busy { crate::i18n::t_current(crate::i18n::Key::Stop) } else { crate::i18n::t_current(crate::i18n::Key::Send) });
        set_text(again, crate::i18n::t_current(crate::i18n::Key::NewCapture));
        set_text(translate, crate::i18n::t_current(crate::i18n::Key::Translate));
        set_text(enable, crate::i18n::t_current(crate::i18n::Key::EnableAndRetry));
        set_text(sel, crate::i18n::t_current(crate::i18n::Key::SearchInBrowser));
        set_text(save, crate::i18n::t_current(crate::i18n::Key::Save));
        set_text(save_as, crate::i18n::t_current(crate::i18n::Key::SaveAs));
        set_text(copy, crate::i18n::t_current(crate::i18n::Key::Copy));
        set_text(select_text, crate::i18n::t_current(crate::i18n::Key::SelectText));
        set_text(text_back, crate::i18n::t_current(crate::i18n::Key::TextBack));
        set_text(text_copy, crate::i18n::t_current(crate::i18n::Key::TextCopyAll));
        set_text(text_activate, crate::i18n::t_current(crate::i18n::Key::TextActivate));
        set_text(text_stop, crate::i18n::t_current(crate::i18n::Key::Stop));
        // El ancho de los botones de captura se mide por texto
        // (`capture_button_rects`): sin relayout, un cambio de idioma
        // deja los botones con el ancho del idioma anterior y cortan.
        layout(hwnd);
        unsafe {
            for h in [send, again, translate, enable, sel, save, save_as, copy, select_text, text_back, text_copy, text_activate, text_stop] {
                let _ = InvalidateRect(h, None, true);
            }
            let _ = InvalidateRect(hwnd, None, true);
        }
    }
}

fn on_enable_vision_click(hwnd: HWND) {
    if with(hwnd, |c| c.cancel.is_some()) == Some(true) {
        return;
    }
    let Some(retry) = with(hwnd, |c| c.pending_vision_off.take()).flatten() else { return };
    hide_enable_vision_button(hwnd);
    match crate::llm::enable_vision() {
        Ok(()) => {
            crate::settings::vision_enabled_from_chat();
            ask_mode_inner(hwnd, retry.text, retry.auto, retry.forced, retry.replace);
        }
        Err(e) => {
            // Sin fingir que se activó: el botón vuelve para reintentar
            // y el error se muestra en la conversación.
            with(hwnd, |c| c.pending_vision_off = Some(retry));
            show_enable_vision_button(hwnd);
            if let Some(view) = with(hwnd, |c| c.view) {
                append(hwnd, view, &md::plain(&e, md::ERROR), true);
            }
        }
    }
}

fn refresh_send(hwnd: HWND) {
    if let Some((b, busy)) = with(hwnd, |c| (c.send, c.cancel.is_some())) {
        set_text(b, if busy { crate::i18n::t_current(crate::i18n::Key::Stop) } else { crate::i18n::t_current(crate::i18n::Key::Send) });
        unsafe {
            let _ = InvalidateRect(b, None, true);
        }
    }
}

fn refresh_capture_buttons(hwnd: HWND) {
    if let Some((btns, has)) = with(hwnd, |c| ([c.save_btn, c.save_as_btn, c.copy_btn, c.select_text_btn], c.shot.is_some())) {
        for b in btns {
            unsafe {
                let _ = EnableWindow(b, if has { BOOL(1) } else { BOOL(0) });
            }
        }
    }
}

// ---------- Vista «Seleccionar texto» ----------

/// Cancela la lectura en curso (si la hay) y descarta su estado: los
/// resultados con la generación anterior no se aplican.
fn cancel_text_reading(hwnd: HWND) {
    cancel_text_ocr(hwnd);
    with(hwnd, |c| {
        if let Some(f) = &c.text_cancel {
            f.request();
        }
        c.text_cancel = None;
        c.text_state = None;
        c.text_gen += 1;
    });
}

/// «Parar» de la vista de texto: corta la lectura de la IA y conserva
/// el OCR y lo ya escrito, marcándolo como detenido. Los eventos de
/// la generación anterior se descartan al subir `text_gen`.
fn stop_text_reading(hwnd: HWND) {
    cancel_text_ocr(hwnd);
    with(hwnd, |c| {
        if let Some(f) = &c.text_cancel {
            f.request();
        }
        c.text_cancel = None;
        c.text_gen += 1;
        if let Some(s) = &mut c.text_state {
            s.stop_ai();
        }
    });
    render_text_view(hwnd);
    layout(hwnd);
}

fn store_text_cache_ocr(hwnd: HWND, text: String) {
    with(hwnd, |c| {
        let key = text_cache_key(&Config::load());
        let entry = c.text_cache.get_or_insert_with(|| TextCache { conv_id: c.conv.id.clone(), key: key.clone(), ocr: None, ai: None });
        if entry.conv_id != c.conv.id || entry.key != key {
            *entry = TextCache { conv_id: c.conv.id.clone(), key, ocr: None, ai: None };
        }
        entry.ocr = Some(text);
    });
}

fn store_text_cache_ai(hwnd: HWND, ai: text_view::AiState) {
    with(hwnd, |c| {
        let key = text_cache_key(&Config::load());
        let entry = c.text_cache.get_or_insert_with(|| TextCache { conv_id: c.conv.id.clone(), key: key.clone(), ocr: None, ai: None });
        if entry.conv_id != c.conv.id || entry.key != key {
            *entry = TextCache { conv_id: c.conv.id.clone(), key, ocr: None, ai: None };
        }
        entry.ai = Some(ai);
    });
}

fn render_text_view(hwnd: HWND) {
    let Some((view, segments)) = with(hwnd, |c| {
        c.text_state.as_ref().map(|s| (c.text_view, s.render_segments()))
    }).flatten() else { return };
    text_view::set_segments_preserving(view, &segments);
    // El botón «Copiar todo» se desactiva si no hay nada que copiar.
    if let Some(copy) = with(hwnd, |c| c.text_copy_btn) {
        let enabled = with(hwnd, |c| c.text_state.as_ref().is_some_and(|s| s.copy_all_text().is_some())).unwrap_or(false);
        unsafe {
            let _ = EnableWindow(copy, if enabled { BOOL(1) } else { BOOL(0) });
        }
    }
}

/// Solo cambia el texto del botón «Copiar todo» («Copiado» o su texto
/// normal): el layout mide siempre el texto normal, así que el ancho
/// no varía, y el RichEdit no se toca.
fn refresh_text_copy_button(hwnd: HWND) {
    let Some((btn, copied)) = with(hwnd, |c| (c.text_copy_btn, c.text_copied)) else { return };
    let key = if copied { crate::i18n::Key::TextCopied } else { crate::i18n::Key::TextCopyAll };
    set_text(btn, crate::i18n::t_current(key));
    unsafe {
        let _ = InvalidateRect(btn, None, true);
    }
}

fn launch_text_ai(hwnd: HWND, shot: Arc<Shot>, cfg: Config, gen: usize, window_id: WindowId, cancel: Arc<llm::Stop>) {
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let capture = shot.capture();
        let (png, w, h, upscaled) = shot.text_png_info();
        let emit = |e: TextEvent| unsafe {
            let p = Box::into_raw(Box::new((window_id, gen, e)));
            if PostMessageW(HWND(target as *mut _), WM_APP_TEXT_EVENT, WPARAM(0), LPARAM(p as isize)).is_err() {
                drop(Box::from_raw(p));
            }
        };
        crate::llm::transcribe_text_info(&cfg, &png, &cancel, &emit, w, h, upscaled, capture);
    });
}

fn text_cache_key(cfg: &Config) -> String {
    format!("{}|{}", cfg.endpoint, cfg.model)
}

fn open_text_view(hwnd: HWND) {
    if with(hwnd, |c| c.text_active).unwrap_or(false) {
        return;
    }
    let Some((hwnd, shot, id, cached_ocr_conv)) = with(hwnd, |c| c.shot.as_ref().map(|shot| (c.hwnd, shot.clone(), c.conv.id.clone(), c.conv.ocr.clone()))).flatten() else { return };
    let cfg = Config::load();
    let key = text_cache_key(&cfg);
    let cached_entry = with(hwnd, |c| c.text_cache.clone().filter(|e| e.conv_id == id && e.key == key)).flatten();
    let cached_ocr = cached_entry.as_ref().and_then(|e| e.ocr.clone())
        .or_else(|| cached_ocr_conv.filter(|t| !t.trim().is_empty()));
    let cached_ai = cached_entry.as_ref().and_then(|e| e.ai.clone());
    let cached_ai_terminal = cached_ai.as_ref().is_some_and(|a| matches!(a, text_view::AiState::Done(_) | text_view::AiState::DoneIncomplete(_) | text_view::AiState::NoText));
    // Visión ya comprobada (disco o sesión): decide sin red. Solo si
    // lo declarado es solo texto se comprueba en hilo; si no se sabe,
    // se intenta la IA como en `answer_mode_search`.
    let checked = cfg.vision_checked.get(&key).copied().or_else(|| crate::llm::vision_cached(&cfg.endpoint, &cfg.model));
    let checking = cfg.use_vision && checked.is_none() && crate::llm::vision_declared_cached(&cfg.endpoint, &cfg.model) == Some(false);
    let ai_requested = if cached_ai_terminal {
        true
    } else if checking {
        false
    } else if let Some(v) = checked {
        cfg.use_vision && v
    } else {
        cfg.use_vision && crate::llm::vision_initial(&cfg, false)
    };
    let vision_off_model = if !cfg.use_vision && !cached_ai_terminal {
        crate::llm::vision_off_sees(&cfg, &key).and_then(|sees| sees.then(|| cfg.model.clone()))
    } else {
        None
    };
    let gen = with(hwnd, |c| {
        c.text_gen = next_gen();
        c.text_gen
    }).unwrap_or(0);
    let window_id = with(hwnd, |c| c.id).unwrap_or(WindowId::UNASSIGNED);
    let cancel = Arc::new(llm::Stop::new());
    let initial = if let Some(ai) = cached_ai.filter(|_| cached_ai_terminal) {
        text_view::State::new_with_ai(gen, ai, None, false)
    } else if checking {
        text_view::State::new_with_ai(gen, text_view::AiState::Checking, None, false)
    } else if ai_requested {
        text_view::State::new(gen, true, None, false)
    } else {
        text_view::State::new(gen, false, vision_off_model, true)
    };
    with(hwnd, |c| {
        c.text_state = Some(initial);
        c.text_cancel = Some(cancel.clone());
        c.text_active = true;
    });
    if let Some(t) = cached_ocr.as_ref().filter(|t| !t.trim().is_empty()) {
        with(hwnd, |c| {
            if let Some(s) = &mut c.text_state {
                s.apply_ocr(gen, Ok(t.clone()));
            }
        });
    }
    hide_selection_button(hwnd);
    layout(hwnd);
    render_text_view(hwnd);
    unsafe {
        let _ = SetFocus(with(hwnd, |c| c.text_view).unwrap_or_default());
    }
    if cached_ocr.is_none() {
        let target = hwnd.0 as isize;
        // Por la cola única de OCR: el resultado se aplica solo si la
        // generación sigue vigente, así que esperar en cola es seguro.
        let text_ocr_cancel = crate::ocr::submit(shot.clone(), Box::new(move |result| {
            let result = result.map_err(|e| e.message().to_string());
            let p = Box::into_raw(Box::new((window_id, gen, result)));
            unsafe {
                if PostMessageW(HWND(target as *mut _), WM_APP_TEXT_OCR, WPARAM(0), LPARAM(p as isize)).is_err() {
                    drop(Box::from_raw(p));
                }
            }
        }));
        with(hwnd, |c| c.text_ocr_cancel = Some(text_ocr_cancel));
    }
    if checking {
        let cfg = cfg.clone();
        let cancel = cancel.clone();
        let target = hwnd.0 as isize;
        std::thread::spawn(move || {
            let result = crate::llm::probe_vision_if_declared_text(&cfg, &cancel);
            let p = Box::into_raw(Box::new((window_id, gen, result)));
            unsafe {
                if PostMessageW(HWND(target as *mut _), WM_APP_TEXT_VISION, WPARAM(0), LPARAM(p as isize)).is_err() {
                    drop(Box::from_raw(p));
                }
            }
        });
    } else if ai_requested && !cached_ai_terminal {
        launch_text_ai(hwnd, shot, cfg, gen, window_id, cancel);
    }
}

fn close_text_view(hwnd: HWND) {
    if with(hwnd, |c| c.text_active).unwrap_or(false) {
        cancel_text_reading(hwnd);
        // La caché se conserva: volver a abrir no repite OCR ni IA.
        with(hwnd, |c| {
            c.text_active = false;
            c.text_copied = false;
            c.text_error = None;
        });
        layout(hwnd);
        if let Some(input) = with(hwnd, |c| c.input) {
            unsafe {
                let _ = SetFocus(input);
            }
        }
    }
}

fn on_text_copy_all_click(hwnd: HWND) {
    let Some(text) = with(hwnd, |c| c.text_state.as_ref().and_then(|s| s.copy_all_text())).flatten() else { return };
    match text_view::set_clipboard_text(&text) {
        Ok(()) => { with(hwnd, |c| c.text_copied = true); }
        Err(e) => { with(hwnd, |c| c.text_error = Some(crate::i18n::t_current(crate::i18n::Key::TextCopyFailed).replace("{}", &e))); }
    }
    if let Some(hwnd) = with(hwnd, |c| c.hwnd) {
        unsafe {
            let _ = SetTimer(hwnd, TIMER_TEXT_COPY, 2_000, None);
        }
    }
    // Éxito: solo el botón. Error: línea fuera del texto, con hueco.
    if with(hwnd, |c| c.text_error.is_some()).unwrap_or(false) {
        layout(hwnd);
        if let Some(hwnd) = with(hwnd, |c| c.hwnd) {
            unsafe {
                let _ = InvalidateRect(hwnd, None, true);
            }
        }
    } else {
        refresh_text_copy_button(hwnd);
    }
}

fn on_text_activate_click(hwnd: HWND) {
    if with(hwnd, |c| c.text_state.as_ref().is_some_and(|s| !s.show_activate())).unwrap_or(true) {
        return;
    }
    match crate::llm::enable_vision() {
        Ok(()) => {
            crate::settings::vision_enabled_from_chat();
            // Sin salir de la vista: se relanza la IA con el envío on.
            let Some((shot, gen, cancel, window_id)) = with(hwnd, |c| {
                c.text_state.as_ref().map(|_| (c.shot.clone(), c.text_gen, c.text_cancel.clone(), c.id))
            }).flatten() else { return };
            let Some(shot) = shot else { return };
            let Some(cancel) = cancel else { return };
            // Marcar Pending sin tocar el OCR ya aplicado: la sonda
            // `Some(true)` hace exactamente eso si la generación cuadra.
            with(hwnd, |c| {
                if let Some(s) = &mut c.text_state {
                    s.apply_vision_probe(gen, Some(true));
                }
            });
            layout(hwnd);
            render_text_view(hwnd);
            let cfg = Config::load();
            launch_text_ai(hwnd, shot, cfg, gen, window_id, cancel);
        }
        Err(e) => {
            // Sin fingir que se activó: error en una línea fuera del
            // texto, durante 2 s, como en «Copiar todo».
            with(hwnd, |c| c.text_error = Some(e));
            if let Some(hwnd) = with(hwnd, |c| c.hwnd) {
                unsafe {
                    let _ = SetTimer(hwnd, TIMER_TEXT_COPY, 2_000, None);
                }
            }
            layout(hwnd);
            unsafe {
                if let Some(h) = with(hwnd, |c| c.hwnd) {
                    let _ = InvalidateRect(h, None, true);
                }
            }
        }
    }
}

fn post_capture_result(target: isize, window_id: WindowId, msg: String) {
    let p = Box::into_raw(Box::new((window_id, msg)));
    unsafe {
        if PostMessageW(HWND(target as *mut _), WM_APP_CAPTURE_RESULT, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

fn on_save_click(hwnd: HWND) {
    let Some((window_id, shot, id)) = with(hwnd, |c| (c.id, c.shot.clone(), c.conv.id.clone())) else { return };
    let Some(shot) = shot else { return };
    let dir = capture_io::effective_save_dir(&Config::load());
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let msg = match capture_io::save_to_dir(&shot, &id, &dir) {
            Ok(p) => crate::i18n::t_current(crate::i18n::Key::SavedIn).replace("{}", &p.display().to_string()),
            Err(e) => crate::i18n::t_current(crate::i18n::Key::SaveFailed).replace("{}", &e.to_string()),
        };
        post_capture_result(target, window_id, msg);
    });
}

fn on_save_as_click(hwnd: HWND) {
    if with(hwnd, |c| c.dialog_open).unwrap_or(false) {
        return;
    }
    let Some((hwnd, window_id, shot, id)) = with(hwnd, |c| {
        c.dialog_open = true;
        (c.hwnd, c.id, c.shot.clone(), c.conv.id.clone())
    }) else { return };
    let Some(shot) = shot else {
        with(hwnd, |c| c.dialog_open = false);
        return;
    };
    // Sin ningún préstamo activo: el diálogo bombea mensajes.
    let dir = capture_io::effective_save_dir(&Config::load());
    let _ = std::fs::create_dir_all(&dir);
    let outcome = capture_io::save_as_dialog(hwnd, &dir, &capture_io::capture_file_name());
    with(hwnd, |c| c.dialog_open = false);
    match outcome {
        capture_io::SaveAsOutcome::Cancelled => {}
        capture_io::SaveAsOutcome::Error(e) => {
            if with(hwnd, |c| c.cancel.is_none()) == Some(true) {
                set_status(hwnd, &crate::i18n::t_current(crate::i18n::Key::SaveFailedShort).replace("{}", &e.to_string()));
            }
        }
        capture_io::SaveAsOutcome::Chosen(choice) => {
            // Siempre: `read()` de Ajustes carga `Config::load()` fresco
            // y no toca `save_dir`, así que al guardar conserva el que
            // haya en disco en ese momento (esta elección incluida).
            let persist_default = choice.use_as_default
                && choice.path.parent().is_some_and(|p| !p.as_os_str().is_empty());
            let target = hwnd.0 as isize;
            std::thread::spawn(move || {
                let png = match capture_io::original_png(&shot, &id) {
                    Ok(p) => p,
                    Err(e) => return post_capture_result(target, window_id, crate::i18n::t_current(crate::i18n::Key::SaveFailed).replace("{}", &e.to_string())),
                };
                if let Err(e) = crate::config::write_atomic(&choice.path, &png) {
                    return post_capture_result(target, window_id, crate::i18n::t_current(crate::i18n::Key::SaveFailed).replace("{}", &e.to_string()));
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
                post_capture_result(target, window_id, crate::i18n::t_current(crate::i18n::Key::SavedIn).replace("{}", &choice.path.display().to_string()));
            });
        }
    }
}

fn on_copy_click(hwnd: HWND) {
    let Some((window_id, shot, id)) = with(hwnd, |c| (c.id, c.shot.clone(), c.conv.id.clone())) else { return };
    let Some(shot) = shot else { return };
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let msg = match capture_io::copy_original(&shot, &id, HWND(target as *mut _)) {
            Ok(()) => crate::i18n::t_current(crate::i18n::Key::ImageCopied).into(),
            Err(e) => crate::i18n::t_current(crate::i18n::Key::CopyImageFailed).replace("{}", &e.to_string()),
        };
        post_capture_result(target, window_id, msg);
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
        on_copy_click(hwnd);
    }
}

fn submit(hwnd: HWND) {
    let Some((input, busy)) = with(hwnd, |c| (c.input, c.cancel.is_some())) else { return };
    let text = window_text(input).replace("\r\n", "\n").trim().to_string();
    if busy || text.is_empty() {
        return;
    }
    set_text(input, "");
    ask(hwnd, text, false);
}

/// Recarga el estado visible tras cambiar los ajustes.
pub fn config_changed() {
    crate::i18n::set_from_config_value(&Config::load().ui_language);
    let template = Config::load().browser_search_url.clone();
    for hwnd in all_hwnds() {
        retext_buttons(hwnd);
        if with(hwnd, |c| c.text_active).unwrap_or(false) {
            render_text_view(hwnd);
        }
        with(hwnd, |c| c.search_template = template.clone());
        update_window_title(hwnd);
        if with(hwnd, |c| c.cancel.is_none()) == Some(true) {
            set_status(hwnd, &idle_status());
        }
    }
}

/// Para todas las peticiones en curso (salida de la app).
pub fn stop_all() {
    for hwnd in all_hwnds() {
        stop_text_reading(hwnd);
        stop(hwnd);
    }
}

/// «Borrar historial»: corta y destruye todas las ventanas, para que
/// ninguna conserve en memoria una conversación ya borrada del disco.
pub fn forget() {
    // Primero restaura lo ocultado para capturar (Ajustes y chats): si
    // la foto se borrara sin restaurar, Ajustes no volvería nunca.
    // Sin foto no hace nada; con foto, los chats restaurados se
    // destruyen abajo y Ajustes queda visible.
    let _ = restore_after_capture(false);
    for hwnd in all_hwnds() {
        stop_text_reading(hwnd);
        stop(hwnd);
        destroy_chat(hwnd);
    }
    DRAFTS.with(|d| d.borrow_mut().clear());
}

// ---------- Procedimientos de ventana ----------

extern "system" fn input_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        let key = wp.0 as u16;
        let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
        match msg {
            WM_KEYDOWN if key == VK_RETURN.0 && !shift => {
                submit(root(h));
                return LRESULT(0);
            }
            WM_CHAR if (key == 13 && !shift) || key == 27 || key == 9 => return LRESULT(0),
            WM_KEYDOWN if key == VK_ESCAPE.0 => {
                close_window(root(h));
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
                close_window(root(h));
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
                    show_view_menu(root(h), h, pt);
                } else {
                    let mut range = CHARRANGE::default();
                    let _ = send(h, EM_EXGETSEL, 0, &mut range as *mut _ as isize);
                    let mut pt = POINT::default();
                    let _ = send(h, EM_POSFROMCHAR, range.cpMax as usize, &mut pt as *mut _ as isize);
                    let _ = ClientToScreen(h, &mut pt);
                    show_view_menu(root(h), h, pt);
                }
                return LRESULT(0);
            }
            WM_VSCROLL | WM_MOUSEWHEEL => {
                hide_selection_button(root(h));
            }
            _ => {}
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

extern "system" fn text_view_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        if msg == WM_KEYDOWN && wp.0 as u16 == VK_ESCAPE.0 {
            close_text_view(root(h));
            return LRESULT(0);
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

/// Esc en un botón de la vista de texto (Volver, Copiar todo o
/// Activar): misma salida que con el foco en la vista.
extern "system" fn text_button_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        if msg == WM_KEYDOWN && wp.0 as u16 == VK_ESCAPE.0 {
            close_text_view(root(h));
            return LRESULT(0);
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
    let small = shared_pair(dpi).small;
    // Con la vista de texto abierta, la foto y el estado principal no
    // se pintan por debajo: solo queda la vista y sus botones.
    with(hwnd, |c| {
        if c.text_active {
            // Error de la vista de texto, fuera del RichEdit: su hueco
            // lo reserva `layout(hwnd)` y aquí se dibuja la línea.
            if let Some(e) = &c.text_error {
                let mut client = RECT::default();
                unsafe { let _ = GetClientRect(hwnd, &mut client); }
                let show_activate = c.text_state.as_ref().is_some_and(|s| s.show_activate());
                let (_, _, _, _, error) = text_view::text_layout_measured(client, dpi, show_activate, true);
                if let Some(mut r) = error {
                    let old = SelectObject(dc, small);
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, theme::WARN);
                    let mut t = wide(e);
                    t.pop();
                    DrawTextW(dc, &mut t, &mut r, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX);
                    SelectObject(dc, old);
                }
            }
            return;
        }
        if let Some(t) = &c.thumb {
            let (w, h) = (t.w as i32, t.h as i32);
            let r = drawn_thumb_rect(a.thumb, w, h);
            SetDIBitsToDevice(dc, r.left, r.top, t.w, t.h, 0, 0, 0, t.h, t.px.as_ptr() as _, &bitmap_info(w, h), DIB_RGB_COLORS);
        }
        let old = SelectObject(dc, small);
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
    let primary = matches!(d.CtlID as usize, ID_SEND | ID_TEXT_STOP);
    let dpi = dpi_of(d.hwndItem);
    let back = CreateSolidBrush(if primary { PANEL } else { BG });
    FillRect(d.hDC, &d.rcItem, back);
    let _ = DeleteObject(back);
    let pressed = d.itemState.0 & ODS_SELECTED.0 != 0;
    let is_stop = d.CtlID as usize == ID_TEXT_STOP || (d.CtlID as usize == ID_SEND && with(root(d.hwndItem), |c| c.cancel.is_some()).unwrap_or(false));
    let color = match (is_stop, primary, pressed) {
        (true, _, false) => theme::STOP_RED,
        (true, _, true) => theme::STOP_RED_PRESSED,
        (_, true, false) => ACCENT,
        (_, true, true) => theme::ACCENT_PRESSED,
        (_, false, false) => PANEL,
        (_, false, true) => COLORREF(0x453c3a),
    };
    round_rect(d.hDC, &d.rcItem, color, scale(10, dpi));
    let font = shared_pair(dpi).small;
    let old = SelectObject(d.hDC, font);
    SetBkMode(d.hDC, TRANSPARENT);
    let disabled = d.itemState.0 & ODS_DISABLED.0 != 0;
    SetTextColor(d.hDC, if primary { COLORREF(0xffffff) } else if disabled { theme::DISABLED } else { FG });
    let (mut t, r) = (wide(&window_text(d.hwndItem)), d.rcItem);
    t.pop();
    match d.CtlID as usize {
        ID_SAVE | ID_SAVE_AS | ID_COPY_CAPTURE | ID_SELECT_TEXT => {
            let glyph = match d.CtlID as usize {
                ID_SAVE => '\u{e74e}',
                ID_SAVE_AS => '\u{e792}',
                ID_SELECT_TEXT => '\u{e762}',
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
        _ if is_stop => {
            // «Parar» distinguible de «Enviar» sin depender solo del
            // texto: texto, hueco y cuadrado centrados juntos en el
            // botón (medido con la fuente ya seleccionada).
            let mut sz = SIZE { cx: 0, cy: 0 };
            let _ = GetTextExtentPoint32W(d.hDC, &t, &mut sz);
            let (mut text_r, sq_rect) = text_view::stop_group_rect(r, sz.cx, dpi);
            let _ = DrawTextW(d.hDC, &mut t, &mut text_r, DT_SINGLELINE | DT_VCENTER);
            let brush = CreateSolidBrush(COLORREF(0xffffff));
            let _ = FillRect(d.hDC, &sq_rect, brush);
            let _ = DeleteObject(brush);
        }
        _ => {
            let mut tr = r;
            let _ = DrawTextW(d.hDC, &mut t, &mut tr, DT_SINGLELINE | DT_CENTER | DT_VCENTER);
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

fn hide_selection_button(hwnd: HWND) {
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
fn update_selection_button(hwnd: HWND) {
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

fn on_selection_button_click(hwnd: HWND) {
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

fn ask_about(hwnd: HWND, text: &str) {
    let Some(input) = with(hwnd, |c| c.input) else { return };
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

fn show_view_menu(hwnd: HWND, view: HWND, screen_pt: POINT) {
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
                let (id, gen, event) = *Box::from_raw(lp.0 as *mut (WindowId, usize, Event));
                if is_current(hwnd, id) {
                    on_event(hwnd, id, gen, event);
                }
                return LRESULT(0);
            }
            WM_APP_OCR_DETECTED => {
                let (window_id, ocr_id, text) = *Box::from_raw(lp.0 as *mut (WindowId, String, String));
                // Solo vale para la captura que lo pidió: si el usuario ya
                // hizo otra, el texto antiguo no contamina la nueva.
                let current = is_current(hwnd, window_id)
                    && with(hwnd, |c| ocr_belongs(&ocr_id, &c.conv.id)).unwrap_or(false);
                if current && !text.trim().is_empty() {
                    with(hwnd, |c| {
                        if c.conv.ocr.is_none() {
                            c.conv.ocr = Some(text.clone());
                        }
                    });
                    refresh_translate_button(hwnd, &text);
                }
                return LRESULT(0);
            }
            WM_APP_TEXT_EVENT => {
                let (window_id, gen, event) = *Box::from_raw(lp.0 as *mut (WindowId, usize, TextEvent));
                if !is_current(hwnd, window_id) {
                    return LRESULT(0);
                }
                let cache_ai = match &event {
                    TextEvent::Done(t) => Some(text_view::AiState::Done(t.clone())),
                    TextEvent::Truncated(t) => Some(text_view::AiState::DoneIncomplete(t.clone())),
                    TextEvent::NoText => Some(text_view::AiState::NoText),
                    _ => None,
                };
                let applied = with(hwnd, |c| {
                    if c.text_active && c.text_gen == gen {
                        c.text_state.as_mut().map(|s| s.apply_event(gen, event))
                    } else {
                        None
                    }
                }).flatten().unwrap_or(false);
                if applied {
                    if let Some(ai) = cache_ai {
                        store_text_cache_ai(hwnd, ai);
                    }
                    render_text_view(hwnd);
                    layout(hwnd);
                }
                return LRESULT(0);
            }
            WM_APP_TEXT_OCR => {
                let (window_id, gen, result) = *Box::from_raw(lp.0 as *mut (WindowId, usize, Result<String, String>));
                if !is_current(hwnd, window_id) {
                    return LRESULT(0);
                }
                let cache_ocr = result.as_ref().ok().cloned();
                let applied = with(hwnd, |c| {
                    if c.text_active && c.text_gen == gen {
                        c.text_state.as_mut().map(|s| s.apply_ocr(gen, result))
                    } else {
                        None
                    }
                }).flatten().unwrap_or(false);
                if applied {
                    if let Some(t) = cache_ocr {
                        store_text_cache_ocr(hwnd, t);
                    }
                    render_text_view(hwnd);
                    layout(hwnd);
                }
                return LRESULT(0);
            }
            WM_APP_TEXT_VISION => {
                let (window_id, gen, result) = *Box::from_raw(lp.0 as *mut (WindowId, usize, Option<bool>));
                if !is_current(hwnd, window_id) {
                    return LRESULT(0);
                }
                let should_launch = with(hwnd, |c| {
                    if c.text_active && c.text_gen == gen {
                        if let Some(s) = &mut c.text_state {
                            if s.apply_vision_probe(gen, result) {
                                return s.ai_is_pending();
                            }
                        }
                    }
                    false
                }).unwrap_or(false);
                if should_launch {
                    if let Some((shot, cancel, window_id)) = with(hwnd, |c| {
                        c.shot.as_ref().and_then(|shot| {
                            c.text_cancel.as_ref().map(|cancel| (shot.clone(), cancel.clone(), c.id))
                        })
                    }).flatten() {
                        layout(hwnd);
                        render_text_view(hwnd);
                        launch_text_ai(hwnd, shot, Config::load(), gen, window_id, cancel);
                        return LRESULT(0);
                    }
                }
                render_text_view(hwnd);
                layout(hwnd);
                return LRESULT(0);
            }
            WM_APP_CAPTURE_RESULT => {
                let (window_id, msg) = *Box::from_raw(lp.0 as *mut (WindowId, String));
                // Sin pisar el estado de una respuesta en curso.
                if is_current(hwnd, window_id) && with(hwnd, |c| c.cancel.is_none()) == Some(true) {
                    set_status(hwnd, &msg);
                    // Vuelve al estado normal a los pocos segundos.
                    let _ = SetTimer(hwnd, TIMER_STATUS, 4_000, None);
                }
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_STATUS => {
                let _ = KillTimer(hwnd, TIMER_STATUS);
                if with(hwnd, |c| c.cancel.is_none()) == Some(true) {
                    set_status(hwnd, &idle_status());
                }
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_TEXT_COPY => {
                let _ = KillTimer(hwnd, TIMER_TEXT_COPY);
                let had_error = with(hwnd, |c| {
                    let had = c.text_error.is_some();
                    c.text_copied = false;
                    c.text_error = None;
                    had
                }).unwrap_or(false);
                if had_error {
                    layout(hwnd);
                }
                refresh_text_copy_button(hwnd);
                let _ = InvalidateRect(hwnd, None, true);
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_FLUSH => {
                flush(hwnd, false);
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_HIDE => {
                let _ = KillTimer(hwnd, TIMER_HIDE);
                if crate::overlay::is_open() {
                    // Con el selector abierto no se destruye: se reprograma.
                    let _ = SetTimer(hwnd, TIMER_HIDE, 60_000, None);
                } else if hide_still_idle(hwnd) {
                    destroy_chat(hwnd);
                }
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_TRIM => {
                let _ = KillTimer(hwnd, TIMER_TRIM);
                let hidden_idle = with(hwnd, |c| (c.cancel.is_none(), c.hwnd)).is_some_and(|(idle, h)| {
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
                        let inside = with(hwnd, |c| {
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
                layout(hwnd);
                make_thumb(hwnd);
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
                fonts(hwnd);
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
                    update_selection_button(hwnd);
                }
            }
            WM_COMMAND => {
                let (id, code) = (wp.0 & 0xffff, (wp.0 >> 16) as u32);
                // Los desplazamientos llegan por `WM_COMMAND` con el
                // identificador de la vista: `EN_HSCROLL` / `EN_VSCROLL`
                // (no hay un `EN_SCROLL` por `WM_NOTIFY`).
                if HWND(lp.0 as *mut _) == with(hwnd, |c| c.view).unwrap_or_default() && matches!(code, EN_HSCROLL | EN_VSCROLL) {
                    hide_selection_button(hwnd);
                    return LRESULT(0);
                }
                match id {
                    ID_SEND if code == BN_CLICKED => {
                        if with(hwnd, |c| c.cancel.is_some()) == Some(true) {
                            stop(hwnd);
                        } else {
                            submit(hwnd);
                        }
                        if let Some(i) = with(hwnd, |c| c.input) {
                            let _ = SetFocus(i);
                        }
                    }
                    ID_NEW if code == BN_CLICKED => {
                        if let Some(o) = with(hwnd, |c| c.owner) {
                            let _ = PostMessageW(o, WM_APP_CAPTURE, WPARAM(0), LPARAM(0));
                        }
                    }
                    ID_SEL if code == BN_CLICKED => {
                        on_selection_button_click(hwnd);
                    }
                    ID_SAVE if code == BN_CLICKED => on_save_click(hwnd),
                    ID_SAVE_AS if code == BN_CLICKED => on_save_as_click(hwnd),
                    ID_COPY_CAPTURE if code == BN_CLICKED => on_copy_click(hwnd),
                    ID_SELECT_TEXT if code == BN_CLICKED => open_text_view(hwnd),
                    ID_TEXT_BACK if code == BN_CLICKED => close_text_view(hwnd),
                    ID_TEXT_COPY_ALL if code == BN_CLICKED => on_text_copy_all_click(hwnd),
                    ID_TEXT_ACTIVATE if code == BN_CLICKED => on_text_activate_click(hwnd),
                    ID_TEXT_STOP if code == BN_CLICKED => stop_text_reading(hwnd),
                    ID_ENABLE_VISION if code == BN_CLICKED => {
                        on_enable_vision_click(hwnd);
                    }
                    ID_TRANSLATE if code == BN_CLICKED => {
                        // Solo si no hay respuesta en curso: un clic lanza
                        // la acción directa y el botón no vuelve en esta captura.
                        if with(hwnd, |c| c.cancel.is_none()) == Some(true) {
                            with(hwnd, |c| c.translate_used = true);
                            hide_translate_button(hwnd);
                            let target = crate::i18n::current().own_name();
                            ask_mode(hwnd, crate::i18n::t_current(crate::i18n::Key::TranslateTo).replace("{}", target), false, Some(crate::harness::Mode::AccionDirecta));
                        }
                    }
                    ID_INPUT if code == EN_CHANGE => {
                        hide_selection_button(hwnd);
                        let _ = InvalidateRect(HWND(lp.0 as *mut _), None, true);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_ACTIVATE if wp.0 & 0xffff != 0 => {
                touch(hwnd);
                if let Some(i) = with(hwnd, |c| c.input) {
                    let _ = SetFocus(i);
                }
                return LRESULT(0);
            }
            // Cerrar para y guarda el borrador; si queda texto, la
            // ventana se destruye y el borrador se recupera al reabrir.
            WM_CLOSE => {
                close_window(hwnd);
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

    /// Estado de la ventana más reciente (la que se usa en los tests).
    fn test_with<R>(f: impl FnOnce(&mut Chat) -> R) -> Option<R> {
        let hwnd = mru_hwnds().into_iter().next()?;
        with(hwnd, f)
    }

    /// `HWND` de la ventana más reciente.
    fn chat_hwnd() -> HWND {
        mru_hwnds().into_iter().next().expect("ventana de chat")
    }

    /// Destruye todas las ventanas de chat registradas.
    fn destroy_current() {
        for hwnd in all_hwnds() {
            destroy_chat(hwnd);
        }
    }

    #[test]
    fn capture_buttons_encima_de_la_foto_y_caben_en_360() {
        for dpi in [96u32, 144, 192] {
            let l = scale(14, dpi);
            // Ancho entre márgenes de una ventana de 360 px lógicos.
            let available = scale(360, dpi) - 2 * scale(14, dpi);
            let [a, b, c, d] = capture_button_rects(l, dpi, available);
            assert_eq!((a.top, a.bottom), (scale(10, dpi), scale(38, dpi)), "dpi {dpi}");
            assert_eq!(a.left, l);
            assert!(a.right < b.left && b.right < c.left, "dpi {dpi}: {a:?} {b:?} {c:?}");
            // Si caben en una fila, la foto sube a s(46); si no, el
            // cuarto va en s(46)–s(74) y la foto en s(82)–s(202).
            if d.top == scale(10, dpi) {
                assert!(c.right < d.left, "dpi {dpi}: {c:?} {d:?}");
                assert!(d.bottom <= scale(46, dpi), "dpi {dpi}: {d:?}");
                let r = drawn_thumb_rect(RECT { left: l, top: scale(46, dpi), right: l + scale(300, dpi), bottom: scale(166, dpi) }, 100, 90);
                assert!(r.bottom <= scale(166, dpi) && r.left == l, "dpi {dpi}: {r:?}");
            } else {
                assert_eq!((d.top, d.bottom), (scale(46, dpi), scale(74, dpi)), "dpi {dpi}: {d:?}");
                assert!(c.bottom <= scale(82, dpi), "dpi {dpi}: {c:?}");
                let r = drawn_thumb_rect(RECT { left: l, top: scale(82, dpi), right: l + scale(300, dpi), bottom: scale(202, dpi) }, 100, 90);
                assert!(r.bottom <= scale(202, dpi) && r.left == l, "dpi {dpi}: {r:?}");
            }
        }
        // Con ancho holgado siempre caben los cuatro en una fila.
        for dpi in [96u32, 144, 192] {
            let [a, b, c, d] = capture_button_rects(scale(14, dpi), dpi, scale(480, dpi));
            assert_eq!((a.top, b.top, c.top, d.top), (scale(10, dpi), scale(10, dpi), scale(10, dpi), scale(10, dpi)), "dpi {dpi}");
        }
    }

    /// Servidor que responde siempre el mismo SSE de IA y cuenta
    /// las peticiones recibidas (hasta diez, para que una repetición
    /// indebida también se vea en el contador).
    fn counting_transcribe_server() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        use serde_json::json;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let count: std::sync::Arc<std::sync::atomic::AtomicUsize> = Default::default();
        let seen = count.clone();
        std::thread::spawn(move || {
            let body = format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({"choices":[{"delta":{"content":"Hola cache"}}]})
            );
            for _ in 0..10 {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut raw = Vec::new();
                let mut byte = [0u8; 1];
                let mut content_len = 0usize;
                loop {
                    if stream.read(&mut byte).unwrap_or(0) == 0 {
                        break;
                    }
                    raw.push(byte[0]);
                    if raw.ends_with(b"\r\n\r\n") {
                        for line in String::from_utf8_lossy(&raw).lines() {
                            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        break;
                    }
                }
                let mut body_bytes = vec![0u8; content_len];
                if content_len > 0 {
                    let _ = stream.read_exact(&mut body_bytes);
                }
                seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let _ = stream.write_all(
                    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes(),
                );
            }
        });
        (base, count)
    }

    #[test]
    fn text_cache_counts_one_ai_request_on_reopen() {
        use std::sync::atomic::Ordering;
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
        let data_dir = std::env::temp_dir().join(format!("localcompanion-chat-text-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data_dir);
        let _ = std::fs::create_dir_all(&data_dir);
        std::env::set_var("LOCALCOMPANION_DATA", &data_dir);
        let (base, requests) = counting_transcribe_server();
        let mut cfg = Config { endpoint: format!("{base}/v1"), model: "cache-model".into(), use_vision: true, ..Default::default() };
        cfg.vision_checked.insert(format!("{base}/v1|cache-model"), true);
        cfg.save().unwrap();
        let conv = |id: &str| {
            let mut c = Conversation::new();
            c.id = id.into();
            c.ocr = Some("OCR cache".into());
            c
        };
        let wait_ai_text = |expected: &str| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                drain_queue();
                let got = test_with(|c| c.text_state.as_ref().and_then(|s| s.copy_all_text())).flatten();
                if got.as_deref() == Some(expected) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("la IA no terminó con «{expected}»: peticiones={}", requests.load(Ordering::Relaxed));
        };
        open(HWND::default(), conv("cache-cap-1"), Arc::new(Shot::new(synthetic_image(480, 240))), None);
        let hwnd = test_with(|c| c.hwnd).expect("ventana de chat");
        unsafe {
            let _ = SetWindowPos(hwnd, None, -2000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        drain_queue();
        open_text_view(chat_hwnd());
        wait_ai_text("Hola cache");
        assert_eq!(requests.load(Ordering::Relaxed), 1);
        close_text_view(chat_hwnd());
        drain_queue();
        // Volver a abrir sin cambiar de captura: la caché sirve el
        // resultado y no se repite la petición de IA.
        open_text_view(chat_hwnd());
        drain_queue();
        assert_eq!(
            test_with(|c| c.text_state.as_ref().and_then(|s| s.copy_all_text())).flatten().as_deref(),
            Some("Hola cache")
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(400);
        while std::time::Instant::now() < deadline {
            drain_queue();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(requests.load(Ordering::Relaxed), 1, "abrir, volver y abrir debe hacer una sola petición");
        // Al cambiar de captura la caché se borra y la IA se repite.
        open(HWND::default(), conv("cache-cap-2"), Arc::new(Shot::new(synthetic_image(480, 240))), None);
        open_text_view(chat_hwnd());
        wait_ai_text("Hola cache");
        assert_eq!(requests.load(Ordering::Relaxed), 2);
        close_chat();
        let _ = std::fs::remove_dir_all(&data_dir);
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
        replace_from(hidden.parent, view, 0, &message_rtf(&Message { role: "assistant".into(), text: "**coche**".into(), auto: false, ..Default::default() }, "https://b.es/?q={q}", true), true);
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
        replace_from(hidden.parent, view, 0, &body, true);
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
            hidden.parent,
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
            replace_from(hidden.parent, view, 0, &body, true);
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
        replace_from(hidden.parent, view, 0, &body, true);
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
        replace_from(hidden.parent, view, 0, &body, true);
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
        replace_from(hidden.parent, view, 0, &body, true);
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
        replace_from(hidden.parent, view, 0, &message_rtf(&Message { role: "user".into(), text: "pregunta".into(), auto: false, ..Default::default() }, template, true), true);
        let start = text_end(view);
        replace_from(hidden.parent, view, start, &message_rtf(&Message { role: "assistant".into(), text: "El **coche**".into(), auto: false, ..Default::default() }, template, false), false);
        let _ = send(view, EM_EXSETSEL, 0, &CHARRANGE { cpMin: 0, cpMax: 2 } as *const _ as isize);
        replace_from(hidden.parent, view, start, &message_rtf(&Message { role: "assistant".into(), text: "El **coche** y `Rust`".into(), auto: false, ..Default::default() }, template, false), false);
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
                    replace_from(hidden.parent, view, 0, &body, true);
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

    /// Posición de un carácter en la vista: `EM_POSFROMCHAR` la
    /// devuelve codificada en el valor de retorno (palabra baja = x,
    /// alta = y); el `POINT` del `lParam` queda en (0, 0).
    fn char_pos(view: HWND, cp: i32) -> POINT {
        let mut pt = POINT::default();
        let ret = send(view, EM_POSFROMCHAR, cp as usize, &mut pt as *mut _ as isize);
        POINT { x: (ret & 0xffff) as i16 as i32, y: ((ret >> 16) & 0xffff) as i16 as i32 }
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

    /// Píxeles claros de texto sobre el fondo oscuro: con el formato
    /// por defecto del RichEdit saldrían negros y este conteo caería.
    fn assert_bright_pixels(hwnd: HWND) {
        let (bits, _, _) = capture_bits(hwnd);
        let bright = bits.as_chunks::<4>().0
            .iter()
            .filter(|px| px[0] > 150 && px[1] > 150 && px[2] > 150)
            .count();
        assert!(bright > 100, "pocos píxeles claros de texto: {bright}");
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
        destroy_current();
        drain_queue();
    }

    fn test_data_dir(name: &str) -> (std::path::PathBuf, std::sync::MutexGuard<'static, ()>) {
        unsafe {
            let _ = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            });
        }
        let lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("localcompanion-chat-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        std::env::set_var("LOCALCOMPANION_DATA", &dir);
        std::fs::write(dir.join("config.json"), r#"{"ui_language":"en"}"#).unwrap();
        crate::i18n::set_from_config_value(&Config::load().ui_language);
        (dir, lock)
    }

    #[test]
    fn ocultar_para_capturar_no_cierra_ni_toca_estado() {
        let (data_dir, _lock) = test_data_dir("hide-capture");
        let conv = Conversation::new();
        let hwnd = open(HWND::default(), conv, Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("chat abierto");
        let input = test_with(|c| c.input).expect("input");
        set_text(input, "borrador sin enviar");
        let mut before = RECT::default();
        unsafe { let _ = GetWindowRect(hwnd, &mut before); }
        hide_for_capture();
        assert!(!unsafe { IsWindowVisible(hwnd).as_bool() }, "oculta para capturar");
        assert_eq!(test_with(|c| c.window_state), Some(WindowState::HiddenForCapture));
        assert_eq!(count_open(), 1, "oculta para capturar cuenta como abierta");
        assert!(open_consultations().is_empty(), "no sale en Consultas abiertas");
        assert_eq!(window_text(input), "borrador sin enviar", "el borrador no se toca");
        assert!(restore_after_capture(false));
        assert!(unsafe { IsWindowVisible(hwnd).as_bool() }, "restaurada");
        assert_eq!(test_with(|c| c.window_state), Some(WindowState::Open));
        let mut after = RECT::default();
        unsafe { let _ = GetWindowRect(hwnd, &mut after); }
        assert_eq!(after, before, "misma posición");
        assert_eq!(window_text(input), "borrador sin enviar");
        destroy_current();
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Muestra de memoria/handles del proceso, en MiB para memoria.
    #[derive(Debug, Clone, Copy)]
    struct MemSample {
        private_mib: usize,
        working_mib: usize,
        gdi: u32,
        user: u32,
    }

    fn mem_sample_quiet() -> MemSample {
        use windows::Win32::System::{
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX},
            Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS},
        };
        let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
        unsafe {
            let _ = GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut counters as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            );
        }
        MemSample {
            private_mib: counters.PrivateUsage / (1024 * 1024),
            working_mib: counters.WorkingSetSize / (1024 * 1024),
            gdi: unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) },
            user: unsafe { GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS) },
        }
    }

    fn mem_sample(label: &str) -> MemSample {
        let s = mem_sample_quiet();
        println!("memoria [{label}]: privada={} MiB, working set={} MiB, GDI={}, USER={}", s.private_mib, s.working_mib, s.gdi, s.user);
        s
    }

    /// Abre una ventana de 1920x1080 fuera de la pantalla, sin foco.
    fn open_memory_window() -> HWND {
        let hwnd = open(HWND::default(), Conversation::new(), Arc::new(Shot::new(synthetic_image(1920, 1080))), None).expect("ventana de memoria");
        unsafe {
            let _ = SetWindowPos(hwnd, None, -4000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        drain_queue();
        hwnd
    }

    /// Bomba de mensajes hasta `pred` o el plazo (para `WM_TIMER`).
    fn pump_until<F: Fn() -> bool>(deadline: std::time::Duration, pred: F) {
        use windows::Win32::System::Threading::Sleep;
        let start = std::time::Instant::now();
        while start.elapsed() < deadline && !pred() {
            unsafe { Sleep(10) };
            drain_queue();
        }
    }

    /// Espera a todos los guardados asíncronos de las ventanas vivas:
    /// sin esto la muestra vería los BGRA y PNG en curso.
    fn wait_all_preserve() {
        let shots: Vec<Arc<Shot>> = all_hwnds().into_iter().filter_map(|h| with(h, |c| c.shot.clone()).flatten()).collect();
        for shot in &shots {
            shot.wait_preserve();
        }
    }

    /// Espera a TODO lo lanzado en `open`: guardados de `-full.png` y
    /// la cola de OCR. Sin esto la muestra pilla el motor a mitad de
    /// trabajo y 4 ventanas puede salir por encima de 8.
    fn wait_all() {
        wait_all_preserve();
        crate::ocr::wait_idle();
        drain_queue();
    }

    /// Pico mientras la cola de OCR aún trabaja (sondeo de 10 ms) y
    /// reposo con las ventanas abiertas tras 10 s sin actividad.
    fn peak_and_rest(label: &str) -> (MemSample, MemSample) {
        let mut pico = mem_sample_quiet();
        while crate::ocr::busy() {
            std::thread::sleep(std::time::Duration::from_millis(10));
            let s = mem_sample_quiet();
            if s.private_mib > pico.private_mib {
                pico = s;
            }
        }
        crate::ocr::wait_idle();
        println!("memoria [{label} pico]: privada={} MiB", pico.private_mib);
        std::thread::sleep(std::time::Duration::from_secs(10));
        drain_queue();
        let reposo = mem_sample(&format!("{label} reposo tras 10 s"));
        (pico, reposo)
    }

    /// Caducidad de la reutilizable acortada solo en el test.
    fn expire_reusable() {
        let last = all_hwnds()[0];
        unsafe {
            let _ = SetTimer(last, TIMER_HIDE, 50, None);
        }
        pump_until(std::time::Duration::from_secs(2), || all_hwnds().is_empty());
        // Los OCR en cola son ajenos a la ventana: dejan de retener la
        // captura al terminar, no al destruirla.
        crate::ocr::wait_idle();
        drain_queue();
    }

    #[test]
    #[ignore = "medición de memoria/handles: solo a mano con --ignored -- --nocapture"]
    fn memoria_con_1_4_y_8_ventanas_y_50_aperturas() {
        let (data_dir, _lock) = test_data_dir("memory");
        destroy_current();
        drain_queue();
        trim_working_set();
        let rest = mem_sample("reposo, sin ventanas");
        let mut hwnds = Vec::new();
        hwnds.push(open_memory_window());
        wait_all_preserve();
        let (one_peak, one) = peak_and_rest("1 ventana 1920x1080");
        for _ in 0..3 {
            hwnds.push(open_memory_window());
        }
        wait_all_preserve();
        let (four_peak, four) = peak_and_rest("4 ventanas 1920x1080");
        for _ in 0..4 {
            hwnds.push(open_memory_window());
        }
        assert_eq!(hwnds.len(), 8, "ocho ventanas abiertas");
        wait_all_preserve();
        let (eight_peak, eight) = peak_and_rest("8 ventanas 1920x1080");
        println!(
            "memoria: pico 1={} 4={} 8={} MiB; coste reposo por ventana (reposo->1) {} MiB; (4->8) {:.1} MiB/ventana",
            one_peak.private_mib,
            four_peak.private_mib,
            eight_peak.private_mib,
            one.private_mib.saturating_sub(rest.private_mib),
            (eight.private_mib as f64 - four.private_mib as f64) / 4.0
        );
        // Topes: el reposo con ventanas abiertas es ~2 MiB/ventana y el
        // pico es el de UN OCR en curso (cola única), no uno por ventana.
        assert!(rest.private_mib <= 8, "reposo: {} MiB", rest.private_mib);
        assert!(one.private_mib <= 16, "reposo 1 ventana: {} MiB", one.private_mib);
        assert!(four.private_mib <= 24, "reposo 4 ventanas: {} MiB", four.private_mib);
        assert!(eight.private_mib <= 32, "reposo 8 ventanas: {} MiB", eight.private_mib);
        assert!(one_peak.private_mib <= 200, "pico 1 ventana: {} MiB", one_peak.private_mib);
        assert!(four_peak.private_mib <= 200, "pico 4 ventanas: {} MiB", four_peak.private_mib);
        assert!(eight_peak.private_mib <= 200, "pico 8 ventanas: {} MiB", eight_peak.private_mib);
        // Cerrar todas sin borrador: queda una sola reutilizable.
        for h in hwnds.clone() {
            close_window(h);
        }
        wait_all();
        let after_close = mem_sample("tras cerrar todas");
        assert!(
            after_close.private_mib < rest.private_mib + 16,
            "tras cerrar no vuelve a menos de 16 MiB del reposo: {} -> {} MiB",
            rest.private_mib, after_close.private_mib
        );
        assert_eq!(all_hwnds().len(), 1, "una cerrada reutilizable");
        expire_reusable();
        wait_all();
        let after_expiry = mem_sample("tras vencer el plazo de 60 s (acortado)");
        assert!(all_hwnds().is_empty(), "sin ventanas tras la caducidad");
        // 50 aperturas y cierres seguidos: sin crecimiento sostenido.
        // El heap compromete páginas en las primeras aperturas y las
        // reutiliza después: se compara tras un calentamiento de 10,
        // no contra el reposo sin ventanas.
        wait_all();
        let _antes_loop = mem_sample("antes de 50 aperturas/cierres");
        for _ in 0..10 {
            let h = open_memory_window();
            close_window(h);
        }
        wait_all();
        let warm = mem_sample("tras 10 aperturas/cierres (calentamiento)");
        for _ in 0..40 {
            let h = open_memory_window();
            close_window(h);
        }
        expire_reusable();
        wait_all();
        let after_loop = mem_sample("tras 50 aperturas/cierres y caducidad");
        assert!(
            after_loop.private_mib <= warm.private_mib + 16,
            "privada crece sin parar: {} -> {} MiB",
            warm.private_mib, after_loop.private_mib
        );
        assert!(after_loop.gdi <= warm.gdi + 4, "GDI: {} -> {}", warm.gdi, after_loop.gdi);
        assert!(after_loop.user <= warm.user + 4, "USER: {} -> {}", warm.user, after_loop.user);
        assert!(
            after_expiry.private_mib < rest.private_mib + 16,
            "tras la caducidad no vuelve a menos de 16 MiB del reposo: {} -> {} MiB",
            rest.private_mib, after_expiry.private_mib
        );
        assert!(
            after_loop.private_mib < rest.private_mib + 16,
            "tras las 50 aperturas y caducidad no queda a menos de 16 MiB del reposo: {} -> {} MiB",
            rest.private_mib, after_loop.private_mib
        );
        assert!(after_expiry.gdi <= rest.gdi + 32, "GDI tras caducidad: {} -> {}", rest.gdi, after_expiry.gdi);
        assert!(after_expiry.user <= rest.user + 32, "USER tras caducidad: {} -> {}", rest.user, after_expiry.user);
        destroy_current();
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Tiempo de `open()` con una captura 1920x1080: mediana de 5
    /// aperturas, sin esperar a guardados ni OCR (ambos son asíncronos).
    /// Solo a mano con `-- --ignored -- --nocapture`.
    #[test]
    #[ignore = "medición de tiempo de open: solo a mano con --ignored -- --nocapture"]
    fn tiempo_open_mediana() {
        let (data_dir, _lock) = test_data_dir("tiempo-open");
        destroy_current();
        drain_queue();
        let mut times: Vec<f64> = Vec::new();
        for _ in 0..5 {
            let t0 = std::time::Instant::now();
            let h = open_memory_window();
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
            close_window(h);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("tiempo open (ms): {:?}; mediana={:.1} ms", times, times[times.len() / 2]);
        destroy_current();
        crate::ocr::wait_idle();
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Atribución sin ventanas: BGRA vivo, PNG reducido y PNG completo,
    /// uno a la vez, con el resto soltado y `trim_working_set` entre pasos.
    /// Solo a mano con `-- --ignored`.
    #[test]
    #[ignore = "atribución de memoria: solo a mano con --ignored -- --nocapture"]
    fn atribucion_piezas_imagen() {
        trim_working_set();
        let _reposo = mem_sample("atribución: reposo");
        let shot = Arc::new(Shot::new(synthetic_image(1920, 1080)));
        let _bgra = mem_sample("atribución: solo BGRA 1920x1080");
        let reducido = shot.png().to_vec();
        let _bgra_reducido = mem_sample(&format!("atribución: BGRA + PNG reducido ({} bytes)", reducido.len()));
        drop(reducido);
        let completo = shot.with_img(|i| i.to_png()).expect("BGRA vivo");
        let _bgra_completo = mem_sample(&format!("atribución: BGRA + PNG completo ({} bytes)", completo.len()));
        drop(completo);
        drop(shot);
        trim_working_set();
        let _suelto = mem_sample("atribución: tras soltar todo + trim");
    }

    /// Atribución de ventana: 1x1 (controles, RichEdit y fuentes) frente a
    /// 1920x1080 tras `wait_all_preserve` (con los hilos de OCR aún
    /// corriendo: es la cifra del pico, no del reposo). Solo a mano.
    #[test]
    #[ignore = "atribución de memoria: solo a mano con --ignored -- --nocapture"]
    fn atribucion_ventana() {
        let (data_dir, _lock) = test_data_dir("atribucion-ventana");
        destroy_current();
        drain_queue();
        trim_working_set();
        let _reposo = mem_sample("atribución ventana: reposo");
        let h = open(HWND::default(), Conversation::new(), Arc::new(Shot::new(Image { w: 1, h: 1, px: vec![0, 0, 0, 255] })), None).expect("ventana 1x1");
        drain_queue();
        let _una_1x1 = mem_sample("atribución ventana: 1 ventana 1x1");
        close_window(h);
        destroy_current();
        trim_working_set();
        let _tras_1x1 = mem_sample("atribución ventana: tras cerrar 1x1 + trim");
        let h = open_memory_window();
        wait_all_preserve();
        drain_queue();
        let _una_grande = mem_sample("atribución ventana: 1 ventana 1920x1080 tras preserve (OCR en curso)");
        close_window(h);
        destroy_current();
        let _tras_grande = mem_sample("atribución ventana: tras cerrar 1920x1080");
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Pico y residuo de un solo OCR sobre el `-full.png` ya guardado:
    /// sondea la privada cada 10 ms mientras el hilo vive. Solo a mano.
    #[test]
    #[ignore = "atribución de OCR: solo a mano con --ignored -- --nocapture"]
    fn atribucion_ocr_un_hilo() {
        let d = std::env::temp_dir().join(format!("lc-atrib-ocr1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let shot = Arc::new(Shot::new(synthetic_image(1920, 1080)));
        let _ = shot.preserve_full_async(&d.join("1-full.png"));
        shot.wait_preserve();
        trim_working_set();
        let _antes = mem_sample("atribución OCR: tras preserve, BGRA suelto");
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = done.clone();
        let run = Arc::clone(&shot);
        let handle = std::thread::spawn(move || {
            let _ = crate::ocr::recognize_shot(&run);
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        let mut pico = 0usize;
        while !done.load(std::sync::atomic::Ordering::Relaxed) {
            pico = pico.max(mem_sample("atribución OCR: en curso").private_mib);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = handle.join();
        trim_working_set();
        let _despues = mem_sample("atribución OCR: tras terminar + trim");
        println!("atribución OCR: pico durante el OCR = {pico} MiB");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Lo mismo con cuatro OCR a la vez: si el pico cuádruplica al de un
    /// hilo, el coste es por hilo (copias ampliadas), no el motor. Solo a mano.
    #[test]
    #[ignore = "atribución de OCR: solo a mano con --ignored -- --nocapture"]
    fn atribucion_ocr_cuatro_hilos() {
        let d = std::env::temp_dir().join(format!("lc-atrib-ocr4-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut shots = Vec::new();
        for i in 0..4 {
            let shot = Arc::new(Shot::new(synthetic_image(1920, 1080)));
            let _ = shot.preserve_full_async(&d.join(format!("{i}-full.png")));
            shot.wait_preserve();
            shots.push(shot);
        }
        trim_working_set();
        let _antes = mem_sample("atribución OCR x4: tras preserve");
        let done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut handles = Vec::new();
        for shot in shots {
            let f = done.clone();
            handles.push(std::thread::spawn(move || {
                let _ = crate::ocr::recognize_shot(&shot);
                f.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }));
        }
        let mut pico = 0usize;
        while done.load(std::sync::atomic::Ordering::Relaxed) < 4 {
            pico = pico.max(mem_sample("atribución OCR x4: en curso").private_mib);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for h in handles {
            let _ = h.join();
        }
        trim_working_set();
        let _despues = mem_sample("atribución OCR x4: tras terminar + trim");
        println!("atribución OCR x4: pico con 4 hilos a la vez = {pico} MiB");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Orden Z real de `hwnds` de arriba a abajo, recorriendo con
    /// `GetWindow(..., GW_HWNDNEXT)` desde cada ventana hacia abajo:
    /// no deduce nada del orden de uso.
    fn z_order_top_to_bottom(hwnds: &[HWND]) -> Vec<HWND> {
        let mut sorted = hwnds.to_vec();
        for i in 0..sorted.len() {
            for j in (i + 1)..sorted.len() {
                let above = unsafe {
                    let mut cur = sorted[j];
                    let mut up = false;
                    while !cur.0.is_null() {
                        cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
                        if cur == sorted[i] {
                            up = true;
                            break;
                        }
                    }
                    up
                };
                if above {
                    sorted.swap(i, j);
                }
            }
        }
        sorted
    }

    #[test]
    fn restaurar_conserva_el_orden_z_real_no_el_de_creacion() {
        let (data_dir, _lock) = test_data_dir("z-order");
        let mut hwnds = Vec::new();
        for _ in 0..3 {
            hwnds.push(open(HWND::default(), Conversation::new(), Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("consulta abierta"));
        }
        // Fuera de la pantalla y sin activar; B al frente: el orden Z
        // real es B, C, A, distinto del de creación (A, B, C).
        unsafe {
            for (i, h) in hwnds.iter().enumerate() {
                let _ = SetWindowPos(*h, None, -4000 + i as i32 * 30, -2000 + i as i32 * 30, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            let _ = SetWindowPos(hwnds[1], HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        let before = z_order_top_to_bottom(&hwnds);
        assert_eq!(before, vec![hwnds[1], hwnds[2], hwnds[0]], "orden Z real antes de ocultar");
        hide_for_capture();
        assert!(restore_after_capture(false), "había foto");
        assert_eq!(z_order_top_to_bottom(&hwnds), before, "cancelación: el orden Z real se conserva");
        // Éxito con ventana nueva: la nueva queda arriba de las tres y
        // el orden Z real de las restauradas se conserva.
        unsafe {
            for (i, h) in hwnds.iter().enumerate() {
                let _ = SetWindowPos(*h, None, -4000 + i as i32 * 30, -2000 + i as i32 * 30, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        hide_for_capture();
        let fresh = open(HWND::default(), Conversation::new(), Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("nueva consulta");
        unsafe {
            let _ = SetWindowPos(fresh, None, -4000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        assert!(restore_after_capture(true), "había foto");
        let mut all = hwnds.clone();
        all.push(fresh);
        assert_eq!(
            z_order_top_to_bottom(&all),
            [fresh, before[0], before[1], before[2]],
            "la nueva queda arriba y el orden Z real de las restauradas se conserva"
        );
        destroy_current();
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn forget_restaura_lo_oculto_para_capturar_antes_de_destruir() {
        let (data_dir, _lock) = test_data_dir("forget-restore");
        let hwnd = open(HWND::default(), Conversation::new(), Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("chat abierto");
        crate::settings::open(HWND::default());
        let settings = crate::settings::window();
        assert!(!settings.0.is_null(), "Ajustes abierto");
        unsafe {
            let _ = SetWindowPos(hwnd, None, -4000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = SetWindowPos(settings, None, -4000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        hide_for_capture();
        assert!(!unsafe { IsWindowVisible(settings).as_bool() }, "Ajustes oculto para capturar");
        forget();
        assert!(unsafe { IsWindowVisible(settings).as_bool() }, "forget restaura Ajustes antes de destruir los chats");
        assert!(all_hwnds().is_empty(), "los chats se destruyen");
        unsafe { let _ = DestroyWindow(settings); }
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn cerrar_con_borrador_guarda_y_recupera_al_reabrir() {
        let (data_dir, _lock) = test_data_dir("draft-close");
        let conv = Conversation::new();
        let hwnd = open(HWND::default(), conv.clone(), Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("chat abierto");
        let input = test_with(|c| c.input).expect("input");
        set_text(input, "pregunta a medias");
        close_window(hwnd);
        assert!(all_hwnds().is_empty(), "con borrador se destruye al momento");
        assert_eq!(DRAFTS.with(|d| d.borrow().len()), 1);
        let reopened = open(HWND::default(), conv, Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("reabierto");
        assert_eq!(window_text(test_with(|c| c.input).expect("input")), "pregunta a medias");
        assert_eq!(DRAFTS.with(|d| d.borrow().len()), 0, "recuperado una sola vez");
        let _ = reopened;
        destroy_current();
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn cerrar_sin_texto_deja_una_sola_cerrada_reutilizable() {
        let (data_dir, _lock) = test_data_dir("close-empty");
        let first = open(HWND::default(), Conversation::new(), Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("chat abierto");
        close_window(first);
        assert_eq!(all_hwnds().len(), 1, "sin texto queda cerrada en memoria");
        assert_eq!(test_with(|c| c.window_state), Some(WindowState::Closed));
        assert!(open_consultations().is_empty());
        assert!(can_open_new());
        let reused = open(HWND::default(), Conversation::new(), Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("reutiliza");
        assert_eq!(reused, first, "reutiliza la única cerrada");
        destroy_current();
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn abrir_con_captura_grande_guarda_el_original_y_suelta_el_bgra() {
        let (data_dir, _lock) = test_data_dir("preserve-on-open");
        let hwnd = open(HWND::default(), Conversation::new(), Arc::new(Shot::new(synthetic_image(1920, 1080))), None).expect("chat abierto");
        unsafe {
            let _ = SetWindowPos(hwnd, None, -4000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        let (shot, id) = test_with(|c| (c.shot.clone().expect("captura"), c.conv.id.clone())).expect("ventana");
        shot.wait_preserve();
        assert!(shot.with_img(|_| ()).is_none(), "al abrir se guarda el original y se suelta el BGRA");
        assert!(crate::history::full_path(&id).is_file(), "el original queda en -full.png");
        destroy_current();
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn cerrar_sin_texto_suelta_imagen_y_miniatura() {
        let (data_dir, _lock) = test_data_dir("close-release");
        let hwnd = open(HWND::default(), Conversation::new(), Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("chat abierto");
        unsafe {
            let _ = SetWindowPos(hwnd, None, -4000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        let shot = test_with(|c| c.shot.clone()).flatten().expect("captura antes de cerrar");
        assert!(shot.with_img(|_| ()).is_some(), "la imagen vive antes de cerrar");
        assert_eq!(test_with(|c| c.thumb.is_some()), Some(true), "la miniatura vive antes de cerrar");
        close_window(hwnd);
        assert_eq!(test_with(|c| c.window_state), Some(WindowState::Closed));
        assert_eq!(test_with(|c| c.thumb.is_none()), Some(true), "la cerrada reutilizable no retiene la miniatura");
        assert!(shot.with_img(|_| ()).is_none(), "la cerrada reutilizable suelta la captura sin comprimir");
        destroy_current();
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    extern "system" fn known_color_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
        unsafe {
            if msg == WM_PAINT {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(h, &mut rc);
                let brush = CreateSolidBrush(COLORREF(0x00ff00ff));
                let _ = FillRect(dc, &rc, brush);
                let _ = DeleteObject(brush);
                let _ = EndPaint(h, &ps);
                return LRESULT(0);
            }
            DefSubclassProc(h, msg, wp, lp)
        }
    }

    /// Punto 11 (manual, una vez): 3 consultas + ventana propia de
    /// color conocido bajo la primera. Tras `hide_for_capture`, ni
    /// BitBlt ni HDR deben ver la consulta (el magenta reaparece) y
    /// al restaurar, las 3 vuelven con la misma posición y orden.
    /// Solo con `-- --ignored` (toca la pantalla real).
    #[ignore = "prueba real de captura: usa ventanas y la pantalla del usuario"]
    #[test]
    fn captura_real_oculta_y_restaura_tres_consultas() {
        let (data_dir, _lock) = test_data_dir("capture-real");
        // Ventana propia de color conocido, detrás de la primera consulta.
        let own = unsafe {
            let hwnd = CreateWindowExW(WS_EX_TOPMOST, w!("STATIC"), w!(""), WS_POPUP, 200, 200, 480, 680, None, None, instance(), None).expect("ventana conocida");
            let _ = SetWindowSubclass(hwnd, Some(known_color_proc), 0, 0);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            drain_queue();
            hwnd
        };
        let mut hwnds = Vec::new();
        for _ in 0..3 {
            hwnds.push(open(HWND::default(), Conversation::new(), Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("consulta abierta"));
        }
        let mut rects = Vec::new();
        for (i, h) in hwnds.iter().enumerate() {
            unsafe { let _ = SetWindowPos(*h, None, 200 + i as i32 * 30, 200 + i as i32 * 30, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE); }
            drain_queue();
            let mut r = RECT::default();
            unsafe { let _ = GetWindowRect(*h, &mut r); }
            rects.push(r);
        }
        // Las consultas van topmost por encima de la propia: si no, el
        // fondo conocido (topmost) quedaría sobre ellas y tras ocultarlas
        // no probaría nada frente a ventanas ajenas de pantalla completa.
        unsafe {
            for h in &hwnds {
                let _ = SetWindowPos(*h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            drain_queue();
        }
        let order_before = mru_hwnds();
        let start = std::time::Instant::now();
        hide_for_capture();
        let hide_ms = start.elapsed().as_millis();
        eprintln!("ocultar 3 consultas: {hide_ms} ms");
        for h in &hwnds {
            assert!(!unsafe { IsWindowVisible(*h).as_bool() }, "oculta para capturar");
            assert_eq!(with(*h, |c| c.window_state), Some(WindowState::HiddenForCapture));
        }
        // BitBlt sobre la primera consulta: debe verse el magenta, no la consulta.
        unsafe { let _ = DwmFlush(); }
        std::thread::sleep(std::time::Duration::from_millis(50));
        drain_queue();
        let bitblt_pixel = |x: i32, y: i32| -> Option<(u8, u8, u8)> {
            unsafe {
                let dc = GetDC(None);
                if dc.0.is_null() { return None; }
                let c = GetPixel(dc, x, y);
                ReleaseDC(None, dc);
                Some(((c.0 & 0xff) as u8, ((c.0 >> 8) & 0xff) as u8, ((c.0 >> 16) & 0xff) as u8))
            }
        };
        assert_eq!(bitblt_pixel(210, 210), Some((255, 0, 255)), "BitBlt ve el fondo conocido: la consulta está oculta");
        // HDR (solo si hay monitor HDR): mismo punto, con tolerancia de tono.
        let mut buf = vec![0u8; 480 * 680 * 4];
        if crate::hdr::capture_hdr(&mut buf, 480, 680, 200, 200) {
            let (r, g, b) = (buf[4] as u8, buf[5] as u8, buf[6] as u8);
            assert!(r > 180 && b > 180 && g < 120, "HDR ve el fondo conocido: r={r} g={g} b={b}");
        } else {
            eprintln!("sin monitor HDR: se omite la comprobación HDR");
        }
        assert!(restore_after_capture(true));
        for (h, r) in hwnds.iter().zip(&rects) {
            assert!(unsafe { IsWindowVisible(*h).as_bool() }, "restaurada");
            let mut now = RECT::default();
            unsafe { let _ = GetWindowRect(*h, &mut now); }
            assert_eq!(&now, r, "misma posición tras restaurar");
        }
        assert_eq!(mru_hwnds(), order_before, "mismo orden tras restaurar");
        destroy_current();
        unsafe { let _ = DestroyWindow(own); }
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn focus_restaura_minimizada() {
        let (data_dir, _lock) = test_data_dir("focus-min");
        let hwnd = open(HWND::default(), Conversation::new(), Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("chat abierto");
        unsafe { let _ = ShowWindow(hwnd, SW_MINIMIZE); }
        assert!(unsafe { IsIconic(hwnd).as_bool() });
        focus_window(hwnd);
        assert!(!unsafe { IsIconic(hwnd).as_bool() }, "SW_RESTORE desminimiza");
        assert!(unsafe { IsWindowVisible(hwnd).as_bool() });
        destroy_current();
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Terminal ficticia dibujada con GDI: un error E0599 de Rust. Sin
    /// rutas de usuario ni datos reales. Las capturas nuevas usan
    /// `demo_crop_image` (recorte exacto de la selección de demo).
    #[allow(dead_code)]
    fn terminal_image(w: u32, h: u32) -> Image {
        unsafe {
            let info = crate::util::bitmap_info(w as i32, h as i32);
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0)
                .expect("sección DIB de la terminal");
            let dc = CreateCompatibleDC(HDC::default());
            let old_bmp = SelectObject(dc, bmp);
            let brush = CreateSolidBrush(COLORREF(0x1a1a1a));
            let _ = FillRect(dc, &RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }, brush);
            let _ = DeleteObject(brush);
            let font = CreateFontW(-26, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Consolas"));
            let old_font = SelectObject(dc, font);
            let _ = SetBkMode(dc, TRANSPARENT);
            // COLORREF es 0x00BBGGRR.
            const FG_TERM: COLORREF = COLORREF(0x00ece8e8);
            const ERROR_TERM: COLORREF = COLORREF(0x00808aff);
            const GREEN_TERM: COLORREF = COLORREF(0x006ec86e);
            const MUTED_TERM: COLORREF = COLORREF(0x009a9ba5);
            const LINES: &[(&str, COLORREF)] = &[
                ("PS C:\\demo> cargo build", GREEN_TERM),
                ("   Compiling demo v0.1.0 (C:\\demo)", MUTED_TERM),
                ("error[E0599]: no method named `guardar`", ERROR_TERM),
                (" --> src\\captura.rs:42:14", FG_TERM),
                ("42 |     captura.guardar(ruta);", FG_TERM),
                ("  |            ^^^^^^^ method not found", ERROR_TERM),
                ("error: could not compile `demo` due to", ERROR_TERM),
                ("1 previous error", ERROR_TERM),
                ("PS C:\\demo>", GREEN_TERM),
            ];
            for (i, (line, color)) in LINES.iter().enumerate() {
                let _ = SetTextColor(dc, *color);
                let mut r = RECT {
                    left: 28,
                    top: 20 + i as i32 * 32,
                    right: w as i32 - 28,
                    bottom: 20 + i as i32 * 32 + 32,
                };
                let mut t = wide(line);
                t.pop();
                let _ = DrawTextW(dc, &mut t, &mut r, DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX);
            }
            let _ = SelectObject(dc, old_font);
            let _ = DeleteObject(font);
            let px = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize).to_vec();
            let _ = SelectObject(dc, old_bmp);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
            Image { w, h, px }
        }
    }

    /// El RTF de `markdown.rs` fija `\\fs20` en puntos físicos: a 144 ppp
    /// el texto del RichEdit sale sin escalar frente al resto. Solo en la
    /// captura de portada se activa el zoom (3/2) con el estilo extendido
    /// `ES_EX_ZOOMABLE` (`0x0010`, no expuesto por `windows` 0.58).
    fn zoom_view_144(view: HWND) {
        unsafe {
            const ES_EX_ZOOMABLE: usize = 0x0010;
            send(view, EM_SETEXTENDEDSTYLE, ES_EX_ZOOMABLE, ES_EX_ZOOMABLE as isize);
            send(view, EM_SETZOOM, 3, 2);
            let _ = InvalidateRect(view, None, true);
        }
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
            let (send, again, translate, save, save_as, copy) = test_with(|c| (c.send, c.again, c.translate_btn, c.save_btn, c.save_as_btn, c.copy_btn)).expect("chat abierto");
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
            let hwnd = test_with(|c| c.hwnd).expect("ventana de chat");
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
        let hwnd = test_with(|c| c.hwnd).expect("ventana de chat de ancho mínimo");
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
                test_with(|c| (c.send, c.again, c.translate_btn, c.save_btn, c.save_as_btn, c.copy_btn)).expect("chat abierto");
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
            let hwnd = test_with(|c| c.hwnd).expect("ventana de chat con cita");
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
            let hwnd = test_with(|c| c.hwnd).expect("ventana de chat sin verificar");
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
            let hwnd = test_with(|c| c.hwnd).expect("ventana de chat con botón Traducir");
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
        let hwnd = test_with(|c| c.hwnd).expect("ventana de chat de ancho mínimo");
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

    /// Inyecta el estado de la vista de texto sin lanzar OCR ni IA:
    /// los renders del punto 8 deben ser deterministas.
    fn inject_text_view(ai: text_view::AiState, vision_off_model: Option<String>, no_vision_note: bool, ocr: &str) {
        cancel_text_reading(chat_hwnd());
        test_with(|c| {
            let gen = c.text_gen;
            let mut s = text_view::State::new_with_ai(gen, ai, vision_off_model, no_vision_note);
            let _ = s.apply_ocr(gen, Ok(ocr.to_string()));
            c.text_state = Some(s);
            c.text_active = true;
        });
        layout(chat_hwnd());
        render_text_view(chat_hwnd());
    }

    #[ignore = "genera PNG de la vista de texto en target/text-view"]
    #[test]
    fn text_view_screenshots() {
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
        let data_dir = std::env::temp_dir().join(format!("localcompanion-chat-text-view-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data_dir);
        let _ = std::fs::create_dir_all(&data_dir);
        std::env::set_var("LOCALCOMPANION_DATA", &data_dir);
        crate::i18n::set_from_config_value("es");
        let dir = std::path::Path::new("target/text-view");
        let ocr = "El precio es el mismo y no tienes que pagar por eso, porque la entrega y el servicio no están incluidos";
        let ai_done = "El precio es el mismo y no tienes que pagar por eso. La entrega y el servicio no están incluidos en el importe indicado.";
        for (name, dpi) in [("96", 96u32), ("144", 144)] {
            set_test_dpi(Some(dpi));
            let mut conv = Conversation::new();
            conv.ocr = Some(ocr.into());
            conv.messages = vec![
                msg("user", "¿Qué pone?", Vec::new()),
                msg("assistant", "Es un texto en español.", Vec::new()),
            ];
            open(HWND::default(), conv, Arc::new(Shot::new(synthetic_image(480, 240))), None);
            let hwnd = test_with(|c| c.hwnd).expect("ventana de chat");
            unsafe {
                let _ = SetWindowPos(hwnd, None, -2000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            drain_queue();
            capture_png(hwnd, &dir.join(format!("chat-{name}dpi.png")));
            // Vista de texto con OCR e IA terminada.
            inject_text_view(text_view::AiState::Done(ai_done.into()), None, false, ocr);
            drain_queue();
            assert_eq!(test_with(|c| c.text_active), Some(true));
            let rendered = test_with(|c| c.text_state.as_ref().map(|s| s.render_text())).flatten().unwrap_or_default();
            assert!(rendered.contains(ocr) && rendered.contains(ai_done), "{rendered}");
            capture_png(hwnd, &dir.join(format!("text-ocr-ia-{name}dpi.png")));
            assert_bright_pixels(hwnd);
            // Vista con el envío apagado: aparece el botón «Activar».
            inject_text_view(text_view::AiState::Idle, Some("modelo-demo".into()), true, ocr);
            drain_queue();
            let activate_visible = test_with(|c| c.text_activate_btn).is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() });
            assert!(activate_visible, "con el envío apagado y un modelo que ve, «Activar» debe verse");
            capture_png(hwnd, &dir.join(format!("text-envio-apagado-{name}dpi.png")));
            // Mucho texto: muchas líneas de OCR y de IA, con
            // desplazamiento posible y sin recortar el render.
            let many: String = (0..40).map(|i| format!("Línea {i:02} del texto capturado, con contenido suficiente para envolver")).collect::<Vec<_>>().join("\n");
            let many_ai: String = (0..40).map(|i| format!("Línea {i:02} de la lectura de la IA, también con contenido para envolver")).collect::<Vec<_>>().join("\n");
            inject_text_view(text_view::AiState::Done(many_ai), None, false, &many);
            drain_queue();
            capture_png(hwnd, &dir.join(format!("text-mucho-{name}dpi.png")));
            // Parte seleccionada en el primer párrafo.
            if let Some(view) = test_with(|c| c.text_view) {
                let sel = CHARRANGE { cpMin: 0, cpMax: 60 };
                unsafe {
                    let _ = SetFocus(view);
                }
                send(view, EM_EXSETSEL, 0, &sel as *const _ as isize);
                unsafe {
                    let _ = InvalidateRect(view, None, true);
                }
                drain_queue();
                capture_png(hwnd, &dir.join(format!("text-seleccion-{name}dpi.png")));
            }
            close_chat();
        }
        set_test_dpi(None);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Capturas del botón «Parar» en chat (mismo botón que «Enviar»,
    /// ocupado) y en la vista de texto (en curso y detenida), en
    /// `target/parar`: deterministas, sin lanzar peticiones reales.
    #[ignore = "genera PNG de «Parar» en target/parar"]
    #[test]
    fn parar_screenshots() {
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
        let data_dir = std::env::temp_dir().join(format!("localcompanion-parar-screenshots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data_dir);
        let _ = std::fs::create_dir_all(&data_dir);
        std::env::set_var("LOCALCOMPANION_DATA", &data_dir);
        crate::i18n::set_from_config_value("es");
        let dir = std::path::Path::new("target/parar");
        let ocr = "El precio es el mismo y no tienes que pagar por eso, porque la entrega y el servicio no están incluidos";
        for (name, dpi) in [("96", 96u32), ("144", 144)] {
            set_test_dpi(Some(dpi));
            let mut conv = Conversation::new();
            conv.ocr = Some(ocr.into());
            conv.messages = vec![
                msg("user", "¿Qué pone?", Vec::new()),
                msg("assistant", "Es un texto en español.", Vec::new()),
            ];
            open(HWND::default(), conv, Arc::new(Shot::new(synthetic_image(480, 240))), None);
            let hwnd = test_with(|c| c.hwnd).expect("ventana de chat de «Parar»");
            unsafe {
                let _ = SetWindowPos(hwnd, None, -2000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            // Ocupado: el botón de «Enviar» pasa a «Parar».
            test_with(|c| c.cancel = Some(Arc::new(crate::llm::Stop::new())));
            refresh_send(chat_hwnd());
            drain_queue();
            assert_eq!(window_text(test_with(|c| c.send).expect("botón de envío")), crate::i18n::t_current(crate::i18n::Key::Stop));
            capture_png(hwnd, &dir.join(format!("parar-chat-{name}dpi.png")));
            // Vista de texto con la lectura en curso: «Parar» junto a «Copiar todo».
            inject_text_view(text_view::AiState::Streaming("El precio es el mismo y no tienes que pagar por eso".into()), None, false, ocr);
            drain_queue();
            assert!(test_with(|c| c.text_stop_btn).is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() }), "«Parar» debe verse en la vista de texto en curso");
            capture_png(hwnd, &dir.join(format!("parar-texto-{name}dpi.png")));
            // Detenida: se conserva lo escrito y se marca «Respuesta detenida».
            inject_text_view(text_view::AiState::Stopped("El precio es el mismo y no tienes que pagar por eso".into()), None, false, ocr);
            drain_queue();
            capture_png(hwnd, &dir.join(format!("parar-texto-detenida-{name}dpi.png")));
            close_chat();
        }
        set_test_dpi(None);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Idioma de las demostraciones: `LC_DEMO_LANG=es|en` (por defecto es).
    /// Solo cambia el texto ficticio de usuario y asistente; los botones y
    /// etiquetas del chat salen de `open()`, con la interfaz de la app.
    fn demo_lang() -> &'static str {
        match std::env::var("LC_DEMO_LANG").as_deref().unwrap_or("es") {
            "en" => "en",
            other => {
                assert_eq!(other, "es", "LC_DEMO_LANG solo admite es|en");
                "es"
            }
        }
    }

    /// Diálogo ficticio de la portada y del demo: primera pregunta,
    /// respuesta parcial, respuesta completa, seguimiento y segunda
    /// respuesta en una sola línea (máximo dos con el salto): sin
    /// bloque de código, para que el fotograma final la muestre
    /// entera. Los nombres del código también cambian de idioma:
    /// `guardar`/`Captura` en español, `save`/`Capture` en inglés.
    fn demo_dialogue(lang: &str) -> (String, String, String, String, String) {
        match lang {
            "en" => (
                "What error is this?".into(),
                "**E0599**: the `save` method is missing on the type.".into(),
                "**E0599**: the `save` method is missing on the type. Add the method to the type or fix the name you are calling.".into(),
                "How do I fix it?".into(),
                "Add `fn save(&self, path: &Path)` inside `impl Capture`.".into(),
            ),
            _ => (
                "¿Qué error es este?".into(),
                "**E0599**: falta el método `guardar` en el tipo.".into(),
                "**E0599**: falta el método `guardar` en el tipo. Añade el método al tipo o corrige el nombre que llamas.".into(),
                "¿Cómo lo arreglo?".into(),
                "Añade `fn guardar(&self, ruta: &Path)` dentro de `impl Captura`.".into(),
            ),
        }
    }

    /// Pasos de la primera respuesta del demo: la respuesta aparece por
    /// fragmentos, no de golpe.
    fn demo_first_answer_partials(lang: &str) -> Vec<String> {
        match lang {
            "en" => vec![
                "**E0599**:".into(),
                "**E0599**: the `save` method is missing on the type.".into(),
                "**E0599**: the `save` method is missing on the type. Add the method...".into(),
            ],
            _ => vec![
                "**E0599**:".into(),
                "**E0599**: falta el método `guardar` en el tipo.".into(),
                "**E0599**: falta el método `guardar` en el tipo. Añade el método...".into(),
            ],
        }
    }

    /// Introducción de la segunda respuesta, antes de la firma: el
    /// estado previo al final, para que el demo no salte de golpe.
    fn demo_answer_intro(lang: &str) -> &'static str {
        if lang == "en" { "Add `fn save(&self, path: &Path)`" } else { "Añade `fn guardar(&self, ruta: &Path)`" }
    }

    /// Configuración ficticia de las capturas de demo: solo el modelo y
    /// sin visión, para que no se lance el OCR de fondo de `open()`.
    /// El nombre del modelo también cambia de idioma: `demo-model` en
    /// inglés, `modelo-demo` en español. `ui_language` fija el idioma
    /// de la interfaz de las capturas (no el del sistema).
    fn demo_config(lang: &str) -> String {
        let model = if lang == "en" { "demo-model" } else { "modelo-demo" };
        format!(r#"{{"model":"{model}","use_vision":false,"ui_language":"{lang}","browser_search_url":"https://www.google.com/search?q={{q}}"}}"#)
    }

    /// Recorte exacto de `DEMO_SEL` (88,178)-(800,338) de la terminal del
    /// escritorio de demo: las cuatro líneas del error, a x=12 y
    /// y=12,46,80,114 con Consolas 26 px. Es la miniatura del chat. Los
    /// nombres del código cambian de idioma (`guardar`/`Captura`,
    /// `save`/`Capture`).
    fn demo_crop_image(lang: &str) -> Image {
        let (w, h) = (712u32, 160u32);
        const ERROR_TERM: COLORREF = COLORREF(0x00808aff);
        const FG_TERM: COLORREF = COLORREF(0x00ece8e8);
        let lines: [(&str, COLORREF); 4] = if lang == "en" {
            [
                ("error[E0599]: no method named `save`", ERROR_TERM),
                (" --> src\\capture.rs:42:14", FG_TERM),
                ("42 |     capture.save(path);", FG_TERM),
                ("  |            ^^^^ method not found", ERROR_TERM),
            ]
        } else {
            [
                ("error[E0599]: no method named `guardar`", ERROR_TERM),
                (" --> src\\captura.rs:42:14", FG_TERM),
                ("42 |     captura.guardar(ruta);", FG_TERM),
                ("  |            ^^^^^^^ method not found", ERROR_TERM),
            ]
        };
        unsafe {
            let info = crate::util::bitmap_info(w as i32, h as i32);
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0)
                .expect("sección DIB del recorte");
            let dc = CreateCompatibleDC(HDC::default());
            let old_bmp = SelectObject(dc, bmp);
            let brush = CreateSolidBrush(COLORREF(0x1a1a1a));
            let _ = FillRect(dc, &RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }, brush);
            let _ = DeleteObject(brush);
            let font = CreateFontW(-26, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Consolas"));
            let old_font = SelectObject(dc, font);
            let _ = SetBkMode(dc, TRANSPARENT);
            for (i, (line, color)) in lines.iter().enumerate() {
                let _ = SetTextColor(dc, *color);
                let mut r = RECT { left: 12, top: 12 + i as i32 * 34, right: w as i32 - 12, bottom: 12 + i as i32 * 34 + 34 };
                let mut t = wide(line);
                t.pop();
                let _ = DrawTextW(dc, &mut t, &mut r, DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX);
            }
            let px = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize).to_vec();
            let _ = SelectObject(dc, old_font);
            let _ = DeleteObject(font);
            SelectObject(dc, old_bmp);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
            Image { w, h, px }
        }
    }

    /// Portada del README: conversación ficticia sobre una terminal con
    /// error E0599, a 144 ppp y sin mostrar la ventana en pantalla.
    #[ignore = "genera la portada del README en target/ui/readme-chat.png"]
    #[test]
    fn readme_chat_screenshot() {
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
        // Datos ficticios y temporales: nunca la carpeta real del usuario.
        // Solo el modelo y sin visión: el estado muestra el modelo y no se
        // lanza el OCR de fondo de `open()`.
        let data_dir = std::env::temp_dir().join(format!("localcompanion-readme-chat-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&data_dir);
        std::env::set_var("LOCALCOMPANION_DATA", &data_dir);
        std::fs::write(data_dir.join("config.json"), demo_config(demo_lang()))
        .expect("config.json temporal de la portada");
        crate::i18n::set_from_config_value(demo_lang());

        let (q1, _parcial, a1, q2, a2) = demo_dialogue(demo_lang());
        set_test_dpi(Some(144));
        let mut conv = Conversation::new();
        conv.messages = vec![
            msg("user", &q1, Vec::new()),
            msg("assistant", &a1, Vec::new()),
            msg("user", &q2, Vec::new()),
            msg("assistant", &a2, Vec::new()),
        ];
        open(HWND::default(), conv, Arc::new(Shot::new(demo_crop_image(demo_lang()))), None);
        let (hwnd, view) = test_with(|c| (c.hwnd, c.view)).expect("ventana de chat de la portada");
        unsafe {
            let _ = SetWindowPos(hwnd, None, -2000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        zoom_view_144(view);
        drain_queue();
        let out = if demo_lang() == "en" {
            std::path::Path::new("target/ui/readme-chat-en.png")
        } else {
            std::path::Path::new("target/ui/readme-chat.png")
        };
        capture_png(hwnd, out);
        close_chat();
        set_test_dpi(None);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Estados del chat para `demo.gif`: respuesta parcial, completa,
    /// pregunta de seguimiento y respuesta final en una línea. Sin
    /// ventanas visibles ni red.
    #[ignore = "genera los estados del chat de demo.gif en target/ui/demo"]
    #[test]
    fn demo_chat_frames() {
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
        let data_dir = std::env::temp_dir().join(format!("localcompanion-demo-chat-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&data_dir);
        std::env::set_var("LOCALCOMPANION_DATA", &data_dir);
        std::fs::write(data_dir.join("config.json"), demo_config(demo_lang()))
        .expect("config.json temporal del demo");
        crate::i18n::set_from_config_value(demo_lang());

        let lang = demo_lang();
        let (q1_t, _parcial, a1_t, q2_t, a2_t) = demo_dialogue(lang);
        let q1 = msg("user", &q1_t, Vec::new());
        let a1 = msg("assistant", &a1_t, Vec::new());
        let q2 = msg("user", &q2_t, Vec::new());
        let a2 = msg("assistant", &a2_t, Vec::new());
        let a2_intro = msg("assistant", demo_answer_intro(lang), Vec::new());
        // Ocho estados: la primera respuesta aparece en fragmentos y el
        // seguimiento termina con la firma parcial y luego la respuesta
        // final en una sola línea.
        let mut states: Vec<Vec<Message>> = vec![vec![q1.clone()]];
        for partial in demo_first_answer_partials(lang) {
            states.push(vec![q1.clone(), msg("assistant", &partial, Vec::new())]);
        }
        states.push(vec![q1.clone(), a1.clone()]);
        states.push(vec![q1.clone(), a1.clone(), q2.clone()]);
        states.push(vec![q1.clone(), a1.clone(), q2.clone(), a2_intro]);
        states.push(vec![q1, a1, q2, a2]);
        assert_eq!(states.len(), 8, "el demo debe tener 8 estados de chat");
        let total_states = states.len();
        set_test_dpi(Some(144));
        let dir = if demo_lang() == "en" {
            std::path::Path::new("target/ui/demo-en")
        } else {
            std::path::Path::new("target/ui/demo")
        };
        for (i, messages) in states.into_iter().enumerate() {
            let mut conv = Conversation::new();
            conv.messages = messages;
            open(HWND::default(), conv, Arc::new(Shot::new(demo_crop_image(lang))), None);
            let (hwnd, view) = test_with(|c| (c.hwnd, c.view)).expect("ventana de chat del demo");
            unsafe {
                // Ventana más baja (480x566): en el GIF el chat ocupa 520 px
                // de ancho y casi toda la altura, sin recortar el texto ni
                // dejar barra de desplazamiento (el párrafo vacío final
                // cuenta en `nMax`, así que el alto es el máximo que aún
                // deja el chat por encima de la barra de tareas en
                // `tools/demo.py`).
                let _ = SetWindowPos(hwnd, None, -2000, -2000, scale(480, 144), scale(566, 144), SWP_NOZORDER | SWP_NOACTIVATE);
            }
            zoom_view_144(view);
            drain_queue();
            capture_png(hwnd, &dir.join(format!("chat-{i}.png")));
            if i + 1 == total_states {
                // Sobre la MISMA ventana que acaba de generar
                // `chat-7.png` y tras la última redimensión/zoom: la
                // última línea, con su altura, debe caber en la vista y
                // no debe quedar barra de desplazamiento. `EM_POSFROMCHAR`
                // devuelve la posición codificada en el valor de retorno
                // (palabra baja = x, alta = y), no en el `POINT` del
                // `lParam`: medir ese `POINT` siempre da (0, 0) y la
                // aserción anterior no detectaba nada. La ausencia de
                // barra se prueba desplazando al fondo: si el contenido
                // entero cabe, `EM_GETSCROLLPOS` no se mueve de (0, 0)
                // (a 560 px de alto sí lo hacía: y=2, y el último
                // párrafo vacío desbordaba). `GetScrollInfo` no sirve
                // para esto: cuando el contenido cabe devuelve un valor
                // señuelo (`nPage=10`).
                let end = text_end(view);
                assert!(end > 0, "el estado final no tiene texto");
                let count = send(view, EM_GETLINECOUNT, 0, 0) as i32;
                assert!(count > 0, "el estado final no tiene líneas");
                let line_top = |ln: i32| char_pos(view, send(view, EM_LINEINDEX, ln as usize, 0) as i32).y;
                let line_bottom = |ln: i32| {
                    let top = line_top(ln);
                    if ln + 1 < count {
                        line_top(ln + 1)
                    } else if ln > 0 {
                        top + (top - line_top(ln - 1)).max(1)
                    } else {
                        top + scale(28, 144)
                    }
                };
                let mut vr = RECT::default();
                unsafe {
                    let _ = GetClientRect(view, &mut vr);
                }
                let last_line = send(view, EM_LINEFROMCHAR, (end - 1) as usize, 0) as i32;
                assert!(last_line >= 0, "sin línea para el final del texto");
                assert!(
                    line_top(last_line) >= 0 && line_bottom(last_line) <= vr.bottom,
                    "última línea fuera de la vista: y={}..{} de {}, {count} líneas",
                    line_top(last_line),
                    line_bottom(last_line),
                    vr.bottom
                );
                assert_eq!(
                    send(view, EM_GETFIRSTVISIBLELINE, 0, 0),
                    0,
                    "la vista final está desplazada: la primera línea visible no es la 0"
                );
                send(view, WM_VSCROLL, SB_BOTTOM.0 as usize, 0);
                let mut pos = POINT::default();
                send(view, EM_GETSCROLLPOS, 0, &mut pos as *mut _ as isize);
                assert_eq!(
                    (pos.x, pos.y),
                    (0, 0),
                    "barra de desplazamiento en el fotograma final: al ir al fondo la vista se mueve a ({},{})",
                    pos.x,
                    pos.y
                );
            }
            close_chat();
        }
        set_test_dpi(None);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Captura ficticia dibujada con GDI: cartel en francés.
    fn sign_image(w: u32, h: u32) -> Image {
        unsafe {
            let info = crate::util::bitmap_info(w as i32, h as i32);
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0)
                .expect("sección DIB del cartel");
            let dc = CreateCompatibleDC(HDC::default());
            let old_bmp = SelectObject(dc, bmp);
            let brush = CreateSolidBrush(COLORREF(0xf2f2ee));
            let _ = FillRect(dc, &RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }, brush);
            let _ = DeleteObject(brush);
            let font = CreateFontW(-44, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe UI"));
            let old_font = SelectObject(dc, font);
            let _ = SetBkMode(dc, TRANSPARENT);
            let _ = SetTextColor(dc, COLORREF(0x1a1a1a));
            for (i, line) in ["Ouvert", "Lundi à dimanche", "9 h 00 – 18 h 00"].iter().enumerate() {
                let mut r = RECT { left: 36, top: 36 + i as i32 * 78, right: w as i32 - 36, bottom: 36 + i as i32 * 78 + 78 };
                let mut t = wide(line);
                t.pop();
                let _ = DrawTextW(dc, &mut t, &mut r, DT_CENTER | DT_SINGLELINE | DT_NOPREFIX);
            }
            let px = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize).to_vec();
            let _ = SelectObject(dc, old_font);
            let _ = DeleteObject(font);
            SelectObject(dc, old_bmp);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
            Image { w, h, px }
        }
    }

    /// Captura ficticia dibujada con GDI: gráfico de barras con valores
    /// rotulados (42, 58, 51). La respuesta de la galería repite esos
    /// números, sin más. Los ejes se dibujan con un `MoveToEx` por
    /// tramo (vertical y horizontal por separado) y las alturas son
    /// proporcionales al valor desde cero (3 px por unidad).
    fn chart_image(w: u32, h: u32, lang: &str) -> Image {
        unsafe {
            let info = crate::util::bitmap_info(w as i32, h as i32);
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0)
                .expect("sección DIB del gráfico");
            let dc = CreateCompatibleDC(HDC::default());
            let old_bmp = SelectObject(dc, bmp);
            let brush = CreateSolidBrush(COLORREF(0xffffff));
            let _ = FillRect(dc, &RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }, brush);
            let _ = DeleteObject(brush);
            let pen = CreatePen(PS_SOLID, 2, COLORREF(0x1a1a1a));
            let old_pen = SelectObject(dc, pen);
            // Eje vertical y eje horizontal: un `MoveToEx` por tramo, o
            // el horizontal saldría como diagonal desde la punta del
            // vertical.
            let _ = MoveToEx(dc, 60, h as i32 - 80, None);
            let _ = LineTo(dc, 60, 40);
            let _ = MoveToEx(dc, 60, h as i32 - 80, None);
            let _ = LineTo(dc, w as i32 - 30, h as i32 - 80);
            SelectObject(dc, old_pen);
            let _ = DeleteObject(pen);
            let bar = CreateSolidBrush(COLORREF(0x2563eb));
            let font = CreateFontW(-32, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Consolas"));
            let old_font = SelectObject(dc, font);
            let _ = SetBkMode(dc, TRANSPARENT);
            let _ = SetTextColor(dc, COLORREF(0x1a1a1a));
            let labels: [&str; 3] = if lang == "en" { ["Jan", "Feb", "Mar"] } else { ["Ene", "Feb", "Mar"] };
            for (i, value) in [42u32, 58, 51].iter().enumerate() {
                let x = 120 + i as i32 * 160;
                let top = h as i32 - 80 - *value as i32 * 3;
                let _ = FillRect(dc, &RECT { left: x, top, right: x + 110, bottom: h as i32 - 80 }, bar);
                let mut r = RECT { left: x, top: top - 42, right: x + 110, bottom: top };
                let mut t = wide(&value.to_string());
                t.pop();
                let _ = DrawTextW(dc, &mut t, &mut r, DT_CENTER | DT_SINGLELINE | DT_NOPREFIX);
                let mut r = RECT { left: x, top: h as i32 - 70, right: x + 110, bottom: h as i32 - 30 };
                let mut t = wide(labels[i]);
                t.pop();
                let _ = DrawTextW(dc, &mut t, &mut r, DT_CENTER | DT_SINGLELINE | DT_NOPREFIX);
            }
            let _ = DeleteObject(bar);
            let _ = SelectObject(dc, old_font);
            let _ = DeleteObject(font);
            let px = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize).to_vec();
            // Ejes y barras por píxel (el DIB guarda BGRA): eje vertical
            // en x=60, horizontal en y=h-80, blanco donde cruzaría la
            // diagonal, y cada barra con su altura (3 px/unidad) desde
            // el eje horizontal.
            let pix = |x: i32, y: i32| -> [u8; 4] {
                let p = ((y * w as i32 + x) * 4) as usize;
                px[p..p + 4].try_into().expect("píxel del gráfico")
            };
            assert_eq!(&pix(60, 100)[..3], [0x1a, 0x1a, 0x1a], "eje vertical");
            assert_eq!(&pix(300, h as i32 - 80)[..3], [0x1a, 0x1a, 0x1a], "eje horizontal");
            assert_eq!(&pix(300, 100)[..3], [255, 255, 255], "sin diagonal sobre las barras");
            for (i, value) in [42u32, 58, 51].iter().enumerate() {
                let x = 120 + i as i32 * 160;
                let top = h as i32 - 80 - *value as i32 * 3;
                assert_eq!(&pix(x + 55, top + 4)[..3], [0x25, 0x63, 0xeb], "barra {value} sin altura {top}");
                assert_eq!(&pix(x + 55, top - 4)[..3], [255, 255, 255], "barra {value} por encima de su altura");
            }
            SelectObject(dc, old_bmp);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
            Image { w, h, px }
        }
    }

    /// Galería de casos de uso del README: chat real con capturas
    /// ficticias dibujadas por código. Sin ventanas visibles ni red.
    #[ignore = "genera las imágenes de la galería de casos de uso"]
    #[test]
    fn gallery_screenshots() {
        unsafe {
            let _ = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            });
        }
        let data_dir = std::env::temp_dir().join(format!("localcompanion-gallery-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&data_dir);
        std::env::set_var("LOCALCOMPANION_DATA", &data_dir);
        std::fs::write(data_dir.join("config.json"), demo_config(demo_lang()))
        .expect("config.json temporal de la galería");
        crate::i18n::set_from_config_value(demo_lang());
        let en = demo_lang() == "en";
        let suffix = if en { "-en" } else { "" };
        let cases: [(&str, Image, Vec<Message>); 3] = [
            (
                "caso-error",
                demo_crop_image(demo_lang()),
                if en {
                    vec![msg("user", "What error is this?", Vec::new()), msg("assistant", "**E0599**: the `save` method is missing on the type. Add the method to the type or fix the name you are calling.", Vec::new())]
                } else {
                    vec![msg("user", "¿Qué error es este?", Vec::new()), msg("assistant", "**E0599**: falta el método `guardar` en el tipo. Añade el método al tipo o corrige el nombre que llamas.", Vec::new())]
                },
            ),
            (
                "caso-traduccion",
                sign_image(640, 360),
                if en {
                    vec![msg("user", "What does this sign say?", Vec::new()), msg("assistant", "It says: Open · Monday to Sunday, 9:00 a.m.–6:00 p.m.", Vec::new())]
                } else {
                    vec![msg("user", "¿Qué pone este cartel?", Vec::new()), msg("assistant", "Pone: Abierto · De lunes a domingo, de 9:00 a 18:00.", Vec::new())]
                },
            ),
            (
                "caso-grafico",
                chart_image(640, 360, demo_lang()),
                if en {
                    vec![msg("user", "What does this chart show?", Vec::new()), msg("assistant", "January: 42, February: 58, March: 51. February is the highest, with 58.", Vec::new())]
                } else {
                    vec![msg("user", "¿Qué muestra este gráfico?", Vec::new()), msg("assistant", "Enero: 42, febrero: 58 y marzo: 51. Febrero es el mayor, con 58.", Vec::new())]
                },
            ),
        ];
        set_test_dpi(Some(96));
        for (name, shot, messages) in cases {
            let mut conv = Conversation::new();
            conv.messages = messages;
            open(HWND::default(), conv, Arc::new(Shot::new(shot)), None);
            let hwnd = test_with(|c| c.hwnd).expect("ventana de chat de la galería");
            unsafe {
                // Ventana baja (480x440 en exterior, 464x400 de cliente):
                // a 280 px en el README se lee mejor que con aire vacío.
                let _ = SetWindowPos(hwnd, None, -2000, -2000, 480, 440, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            drain_queue();
            capture_png(hwnd, &std::path::Path::new("docs/img").join(format!("{name}{suffix}.png")));
            close_chat();
        }
        set_test_dpi(None);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    /// Mezcla una imagen BGRA con alfa sobre `bg` (RGB) antes de
    /// reescalar: `resized` promedia solo RGB e ignora el alfa, y
    /// `SetDIBitsToDevice` con `DIB_RGB_COLORS` también lo ignora, así
    /// que sin esta mezcla las zonas transparentes saldrían negras.
    fn blend_over(src: &Image, bg: [u8; 3]) -> Image {
        let mut px = Vec::with_capacity(src.px.len());
        for p in src.px.as_chunks::<4>().0 {
            let a = p[3] as u32;
            let mix = |c: u8, bg_c: u8| ((c as u32 * a + bg_c as u32 * (255 - a) + 127) / 255) as u8;
            px.extend_from_slice(&[mix(p[0], bg[2]), mix(p[1], bg[1]), mix(p[2], bg[0]), 255]);
        }
        Image { w: src.w, h: src.h, px }
    }

    /// Icono real de la app (PNG dentro de `assets/icon.ico`): se usa
    /// la entrada mayor (256 px), no la primera (16 px), para no
    /// pixelar al redimensionar. Se mezcla con alfa sobre `bg` (RGB)
    /// antes de reescalar.
    fn real_icon(size: u32, bg: [u8; 3]) -> Image {
        let ico = std::fs::read("assets/icon.ico").expect("assets/icon.ico");
        let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
        let mut best: Option<Image> = None;
        for i in 0..count {
            let e = 6 + i * 16;
            let (sz, off) = (u32::from_le_bytes([ico[e + 8], ico[e + 9], ico[e + 10], ico[e + 11]]) as usize,
                            u32::from_le_bytes([ico[e + 12], ico[e + 13], ico[e + 14], ico[e + 15]]) as usize);
            if ico[off..].starts_with(&[0x89, b'P', b'N', b'G']) {
                let mut reader = png::Decoder::new(&ico[off..off + sz]).read_info().expect("cabecera del icono");
                let mut buf = vec![0u8; reader.output_buffer_size()];
                let info = reader.next_frame(&mut buf).expect("datos del icono");
                let mut px = Vec::with_capacity((info.width * info.height * 4) as usize);
                for p in buf[..(info.width * info.height * 4) as usize].as_chunks::<4>().0 {
                    px.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
                }
                let img = Image { w: info.width, h: info.height, px };
                if best.as_ref().is_none_or(|b: &Image| img.w * img.h > b.w * b.h) {
                    best = Some(img);
                }
            }
        }
        let best = best.expect("sin PNG en assets/icon.ico");
        blend_over(&best, bg).resized(size, size)
    }

    /// Social preview 1280x640 para los ajustes de GitHub (no va en el
    /// README). Reutiliza la portada de la lengua elegida, que debe
    /// existir: primero `readme_chat_screenshot`. Márgenes de 40 px y
    /// texto medido para que no se salga del área izquierda.
    #[ignore = "genera docs/img/social-preview.png desde target/ui/readme-chat.png"]
    #[test]
    fn social_preview() {
        // Inglés por defecto; `LC_DEMO_LANG=es` genera la versión en
        // español en target/ui/social-preview-es.png.
        let lang = match std::env::var("LC_DEMO_LANG").as_deref() {
            Ok("es") => "es",
            Ok("en") | Err(_) => "en",
            Ok(other) => panic!("LC_DEMO_LANG solo admite es|en (recibido {other})"),
        };
        let (hooks, footer): (&[&str], &str) = match lang {
            "en" => (&["Point at anything on", "your screen. Your local", "AI tells you what it is."], "Windows  ·  Rust  ·  no webview"),
            _ => (&["Señala cualquier cosa", "de tu pantalla. Tu IA", "local te dice qué es."], "Windows  ·  Rust  ·  sin webview"),
        };
        let src = if lang == "en" { "target/ui/readme-chat-en.png" } else { "target/ui/readme-chat.png" };
        // `capture_png` escribe RGBA y `Image::from_png` solo lee RGB:
        // se decodifica aquí y se pasa a BGRA.
        let chat = {
            let bytes = std::fs::read(src).expect("readme-chat.png previo");
            let mut reader = png::Decoder::new(&bytes[..]).read_info().expect("cabecera de la portada");
            let mut buf = vec![0u8; reader.output_buffer_size()];
            let info = reader.next_frame(&mut buf).expect("datos de la portada");
            assert_eq!(info.color_type, png::ColorType::Rgba);
            let (w, h) = (info.width, info.height);
            let mut px = Vec::with_capacity((w * h * 4) as usize);
            for p in buf[..(w * h * 4) as usize].as_chunks::<4>().0 {
                px.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            }
            Image { w, h, px }
        };
        let (w, h) = (1280i32, 640i32);
        unsafe {
            let info = crate::util::bitmap_info(w, h);
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0)
                .expect("sección DIB de la social preview");
            let dc = CreateCompatibleDC(HDC::default());
            let old_bmp = SelectObject(dc, bmp);
            // Fondo #0d1117 y texto claro #e6edf3 (contraste > 14:1).
            let bg = CreateSolidBrush(COLORREF(0x17110d));
            let _ = FillRect(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, bg);
            let _ = DeleteObject(bg);
            let _ = SetBkMode(dc, TRANSPARENT);
            // Icono real de la app, desde assets/icon.ico (la entrada
            // mayor, 256 px). El bloque izquierdo va centrado en
            // vertical: icono 90..210, nombre y gancho hasta y=530.
            let icon = real_icon(120, [13, 17, 23]); // RGB de #0d1117
            let _ = SetDIBitsToDevice(dc, 40, 90, 120, 120, 0, 0, 0, 120, icon.px.as_ptr() as _, &crate::util::bitmap_info(120, 120), DIB_RGB_COLORS);
            // Textos: se miden y se exige que quepan en 680 px desde x=40
            // (el chat empieza en x=760): así hay al menos 40 px entre
            // el texto y el chat. El gancho va en 3 líneas de 50 px.
            let draw_text = |text: &str, px: i32, semibold: bool, y: i32, color: COLORREF| {
                let font = CreateFontW(-px, 0, 0, 0, if semibold { 600 } else { 400 }, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe UI"));
                let old = SelectObject(dc, font);
                let _ = SetTextColor(dc, color);
                let mut sz = SIZE::default();
                let mut t = wide(text);
                let _ = GetTextExtentPoint32W(dc, &t[..t.len() - 1], &mut sz);
                assert!(sz.cx <= 680, "{text:?} mide {} px: no cabe en el área izquierda", sz.cx);
                let mut r = RECT { left: 40, top: y, right: 720, bottom: y + px + 16 };
                t.pop();
                let _ = DrawTextW(dc, &mut t, &mut r, DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX);
                SelectObject(dc, old);
                let _ = DeleteObject(font);
            };
            draw_text("LocalCompanion", 88, true, 235, COLORREF(0xf3ede6));
            for (i, line) in hooks.iter().enumerate() {
                draw_text(line, 44, false, 340 + i as i32 * 50, COLORREF(0xf3ede6));
            }
            draw_text(footer, 26, false, 530, COLORREF(0xb2a49a));
            // Chat a la derecha, 480 px de ancho y con margen de 40 px
            // a la derecha: se corta por abajo a propósito (su alto a
            // esa anchura supera los 640 px).
            let chat_img = chat.resized(480, (chat.h as f32 * 480.0 / chat.w as f32).round() as u32);
            let _ = SetDIBitsToDevice(dc, 760, 0, 480, chat_img.h, 0, 0, 0, chat_img.h, chat_img.px.as_ptr() as _, &crate::util::bitmap_info(480, chat_img.h as i32), DIB_RGB_COLORS);
            let px = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize).to_vec();
            // El icono (40,90)-(160,210) se compuso con alfa sobre el
            // fondo: cada esquina debe ser exactamente el fondo
            // #0d1117 en BGRA (23,17,13), no negro.
            for (x, y) in [(40i32, 90i32), (159, 90), (40, 209), (159, 209)] {
                let idx = ((y * w + x) * 4) as usize;
                assert_eq!(&px[idx..idx + 3], &[23, 17, 13], "esquina ({x},{y}) del icono no es el fondo");
            }
            SelectObject(dc, old_bmp);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
            let out = if lang == "en" {
                std::path::Path::new("docs/img/social-preview.png")
            } else {
                std::path::Path::new("target/ui/social-preview-es.png")
            };
            if let Some(parent) = out.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(out, Image { w: w as u32, h: h as u32, px }.to_png()).expect("social-preview.png");
        }
    }
}
