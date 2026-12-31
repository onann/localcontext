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
mod window;
mod layout;
mod render;
mod request;
mod textview;
mod capture;
mod selection;
mod proc;
use window::*; use render::*; use request::*; use textview::*;
#[cfg(test)]
use layout::*;
#[cfg(test)]
use selection::*;
pub use window::{hide_for_capture, restore_after_capture, resume, start};
pub use proc::wndproc;
pub(crate) use render::text_end_raw_pub;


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

/// Ventana auxiliar visible (Ajustes o búsqueda) oculta para capturar.
#[derive(Clone, Copy)]
struct ToolSnapshot {
    hwnd: HWND,
    rect: RECT,
    maximized: bool,
}

struct CaptureSnapshot {
    chats: Vec<ChatSnapshot>,
    tools: Vec<ToolSnapshot>,
    foreground: HWND,
    /// Todos los ocultados (chats y ventanas auxiliares) de arriba a
    /// abajo según el orden Z real con el que se ocultan, para
    /// restaurarlos en ese orden y no en el de creación ni de uso.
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
    /// Foto de las ventanas ocultadas para capturar (chats y ventanas
    /// auxiliares), con el foco previo: se restaura siempre al terminar.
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
    // Una sola lectura: el idioma y la plantilla salen del mismo
    // `Config`, para no releer el disco en el mismo evento.
    let cfg = Config::load();
    crate::i18n::set_from_config_value(&cfg.ui_language);
    let template = cfg.browser_search_url.clone();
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
    // Primero restaura lo ocultado para capturar (ventanas auxiliares
    // y chats): si la foto se borrara sin restaurar, no volverían nunca.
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

/// El OCR de fondo solo vale si su `id` es el de la conversación actual:
/// descarta el de una captura anterior si el usuario hizo otra mientras.
fn ocr_belongs(ocr_id: &str, conv_id: &str) -> bool {
    ocr_id == conv_id
}

/// Guarda el OCR ya fijado en `conv.ocr` en disco, sin cambiar `updated`.
/// Se llama en el hilo de la interfaz, el único que escribe ese JSON
/// (también `finish`), así que no hay carrera con `save()`. Fuera de
/// cualquier préstamo `with`: la copia del id se hace antes de escribir.
fn persist_ocr(hwnd: HWND, text: &str) {
    let Some(id) = with(hwnd, |c| c.conv.id.clone()) else { return };
    if let Err(e) = crate::history::store_ocr(&id, text) {
        eprintln!("No se pudo guardar el OCR en el historial: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::test_helpers::real_icon;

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

    /// «Volver» tras recibir la lectura: la conversación y el borrador
    /// quedan intactos y visibles, sin red ni portapapeles.
    #[test]
    fn volver_restaura_conversacion_y_borrador() {
        let (data_dir, _lock) = test_data_dir("volver");
        std::fs::write(data_dir.join("config.json"), r#"{"ui_language":"en","use_vision":false}"#).unwrap();
        let mut conv = Conversation::new();
        conv.messages = vec![
            msg("user", "¿Qué pone?", Vec::new()),
            msg("assistant", "Es un Seat Ibiza.", Vec::new()),
        ];
        open(HWND::default(), conv, Arc::new(Shot::new(synthetic_image(480, 240))), None);
        let hwnd = chat_hwnd();
        unsafe {
            let _ = SetWindowPos(hwnd, None, -2000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        drain_queue();
        let (view, input, send) = test_with(|c| (c.view, c.input, c.send)).expect("hijos del chat");
        set_text(input, "borrador ficticio");
        let view_before = window_text(view);
        assert!(!view_before.is_empty(), "la conversación debe estar pintada antes de abrir la vista");
        assert_eq!(window_text(input), "borrador ficticio");
        inject_text_view(
            text_view::AiState::Done("Lectura de la IA: Seat Ibiza.".into()),
            None,
            false,
            "OCR de la captura",
        );
        drain_queue();
        assert_eq!(test_with(|c| c.text_active), Some(true));
        assert!(!unsafe { IsWindowVisible(input).as_bool() }, "la caja queda oculta en la vista de texto");
        assert!(!unsafe { IsWindowVisible(view).as_bool() }, "la vista queda oculta en la vista de texto");
        close_text_view(chat_hwnd());
        drain_queue();
        assert_eq!(test_with(|c| c.text_active), Some(false));
        assert!(unsafe { IsWindowVisible(view).as_bool() }, "la vista debe volver visible al pulsar «Volver»");
        assert!(unsafe { IsWindowVisible(input).as_bool() }, "la caja debe volver visible al pulsar «Volver»");
        assert!(unsafe { IsWindowVisible(send).as_bool() }, "«Enviar» debe volver visible al pulsar «Volver»");
        assert_eq!(window_text(view), view_before, "la conversación no debe cambiar al volver");
        assert_eq!(window_text(input), "borrador ficticio", "el borrador no debe cambiar al volver");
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

    #[test]
    fn stop_no_cancela_el_ocr_de_fondo() {
        let (data_dir, _lock) = test_data_dir("stop-keeps-ocr");
        let hwnd = open(HWND::default(), Conversation::new(), Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("chat abierto");
        unsafe {
            let _ = SetWindowPos(hwnd, None, -2000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        // OCR de fondo propio y petición en curso: «Parar» debe parar
        // solo la petición y dejar el OCR para que «Traducir» se ofrezca.
        test_with(|c| {
            c.ocr_cancel = Some(crate::ocr::submit(
                Arc::new(Shot::new(Image { w: 4, h: 4, px: vec![0; 64] })),
                Box::new(|_| {}),
            ));
        });
        let stop_arc = Arc::new(crate::llm::Stop::new());
        test_with(|c| c.cancel = Some(stop_arc.clone()));
        stop(hwnd);
        assert!(stop_arc.requested(), "la petición en curso se detiene");
        assert_eq!(test_with(|c| c.cancel.is_none()), Some(true), "la petición se da por terminada");
        assert_eq!(
            test_with(|c| c.ocr_cancel.as_ref().is_some_and(|f| !f.requested())),
            Some(true),
            "el OCR de fondo no se cancela al parar la respuesta"
        );
        destroy_current();
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn ocr_de_fondo_llega_al_disco_y_el_de_otra_captura_no() {
        let (data_dir, _lock) = test_data_dir("ocr-disco");
        // Sin visión inicial `open` no lanza su propio OCR de fondo.
        std::fs::write(data_dir.join("config.json"), r#"{"ui_language":"en","use_vision":false}"#).unwrap();
        let mut conv = Conversation::new();
        conv.id = "ocr-disco-1".into();
        conv.messages = vec![
            msg("user", "¿Qué pone?", Vec::new()),
            msg("assistant", "Pone algo.", Vec::new()),
        ];
        conv.save().unwrap();
        let updated = conv.updated;
        let json_path = data_dir.join("history").join("ocr-disco-1.json");
        open(HWND::default(), conv, Arc::new(Shot::new(synthetic_image(480, 240))), None).expect("chat abierto");
        let hwnd = chat_hwnd();
        unsafe {
            let _ = SetWindowPos(hwnd, None, -2000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        drain_queue();
        let (window_id, conv_id) = test_with(|c| (c.id, c.conv.id.clone())).expect("estado del chat");
        // Id de otra captura: ni memoria ni disco.
        assert!(post_box(hwnd, WM_APP_OCR_DETECTED, (window_id, "otra-captura".to_string(), "Texto ajeno".to_string())));
        drain_queue();
        let saved: Conversation = serde_json::from_slice(&std::fs::read(&json_path).unwrap()).unwrap();
        assert_eq!(saved.ocr, None, "el OCR de otra captura no se escribe");
        assert_eq!(test_with(|c| c.conv.ocr.clone()).flatten().as_deref(), None);
        // Id actual: llega al disco sin cambiar `updated`.
        assert!(post_box(hwnd, WM_APP_OCR_DETECTED, (window_id, conv_id, "Texto de la captura".to_string())));
        drain_queue();
        let saved: Conversation = serde_json::from_slice(&std::fs::read(&json_path).unwrap()).unwrap();
        assert_eq!(saved.ocr.as_deref(), Some("Texto de la captura"));
        assert_eq!(saved.updated, updated, "añadir OCR no cambia `updated`");
        assert_eq!(saved.messages.len(), 2);
        assert_eq!(test_with(|c| c.conv.ocr.clone()).flatten().as_deref(), Some("Texto de la captura"));
        close_chat();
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
    fn ocultar_y_restaurar_busqueda_para_capturar() {
        let (data_dir, _lock) = test_data_dir("find-hide");
        crate::find_window::open(HWND::default());
        let find = crate::find_window::window();
        assert!(!find.0.is_null(), "búsqueda abierta");
        unsafe {
            let _ = SetWindowPos(find, None, -4000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        hide_for_capture();
        assert!(!unsafe { IsWindowVisible(find).as_bool() }, "la búsqueda se oculta para capturar");
        assert!(restore_after_capture(false), "había foto");
        assert!(unsafe { IsWindowVisible(find).as_bool() }, "la búsqueda vuelve");
        crate::find_window::close();
        assert!(!unsafe { IsWindow(find) }.as_bool());
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn ocultar_y_restaurar_ajustes_y_busqueda_en_orden_z() {
        let (data_dir, _lock) = test_data_dir("find-settings-z");
        crate::settings::open(HWND::default());
        let settings = crate::settings::window();
        crate::find_window::open(HWND::default());
        let find = crate::find_window::window();
        assert!(!settings.0.is_null() && !find.0.is_null(), "Ajustes y búsqueda abiertos");
        unsafe {
            let _ = SetWindowPos(settings, None, -4000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = SetWindowPos(find, HWND_TOP, -4000, -2000, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        let before = z_order_top_to_bottom(&[find, settings]);
        assert_eq!(before, vec![find, settings], "la búsqueda queda por encima");
        hide_for_capture();
        assert!(!unsafe { IsWindowVisible(settings).as_bool() }, "Ajustes oculto");
        assert!(!unsafe { IsWindowVisible(find).as_bool() }, "búsqueda oculta");
        assert!(restore_after_capture(false), "había foto");
        assert!(unsafe { IsWindowVisible(settings).as_bool() && IsWindowVisible(find).as_bool() }, "vuelven las dos");
        assert_eq!(z_order_top_to_bottom(&[find, settings]), before, "vuelven en su orden Z");
        crate::find_window::close();
        unsafe { let _ = DestroyWindow(settings); }
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn restaurar_no_falla_si_busqueda_se_cierra_oculta() {
        let (data_dir, _lock) = test_data_dir("find-hide-closed");
        crate::find_window::open(HWND::default());
        let find = crate::find_window::window();
        unsafe {
            let _ = SetWindowPos(find, None, -4000, -2000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        hide_for_capture();
        assert!(!unsafe { IsWindowVisible(find).as_bool() }, "oculta para capturar");
        unsafe { let _ = DestroyWindow(find); }
        drain_queue();
        assert!(restore_after_capture(false), "restaurar con la búsqueda cerrada no falla");
        assert!(!unsafe { IsWindow(find) }.as_bool());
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
