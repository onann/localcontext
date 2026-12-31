//! Transporte WinHTTP: sesión compartida, `Stop`/`Waiter` y la petición
//! asíncrona. Solo este módulo toca los handles de WinHTTP.

use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
};
use windows::{
    core::{w, HSTRING, PCWSTR, PWSTR},
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Networking::WinHttp::*,
        System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject},
    },
};

struct Handle(*mut c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}
fn handle(h: *mut c_void) -> Result<Handle, String> {
    if h.is_null() {
        Err(windows::core::Error::from_win32().message())
    } else {
        Ok(Handle(h))
    }
}

/// Aviso registrado con un `Stop`: `request` lo despierta. Quien espera
/// comprueba su condición con el cerrojo del aviso tomado, así que un
/// aviso entre la comprobación y la espera no se pierde, sin sondear la
/// bandera ni usar handles de Win32 que otro propietario pueda cerrar.
pub struct Waiter {
    /// Candado de aviso: `true` cuando `notify` lo ha despertado.
    latch: Mutex<bool>,
    cv: Condvar,
}
impl Waiter {
    pub fn new() -> Arc<Self> {
        Arc::new(Waiter { latch: Mutex::new(false), cv: Condvar::new() })
    }
    /// Despierta a quien espera en este aviso.
    pub fn notify(&self) {
        let mut g = self.latch.lock().unwrap();
        *g = true;
        self.cv.notify_all();
    }
    /// Espera hasta que `check` sea cierto. La comprobación se hace
    /// con el cerrojo del aviso tomado: si `notify` ya se produjo, su
    /// efecto (bandera o resultado) se ve antes de dormir; si llega
    /// después, despierta y se vuelve a comprobar.
    pub fn wait_until(&self, mut check: impl FnMut() -> bool) {
        let mut g = self.latch.lock().unwrap();
        loop {
            if check() {
                return;
            }
            *g = false;
            g = self.cv.wait(g).unwrap();
            if !*g {
                // Despertado sin aviso (espurio): se vuelve a comprobar.
                continue;
            }
        }
    }
}

/// Cancelación compartida entre el hilo que hace la petición y el hilo
/// de interfaz que pulsa «Parar».
///
/// WinHTTP en modo asíncrono (`WINHTTP_FLAG_ASYNC`) avisa por
/// `WinHttpSetStatusCallback` y las llamadas devuelven de inmediato,
/// así que el hilo de la petición espera sobre un evento auto-reiniciable
/// y puede despertar en cuanto se pide la parada. `request` solo marca
/// la bandera, señala el evento de la petición en curso (si lo hay) y
/// despierta los avisos registrados: nunca toca los handles de WinHTTP,
/// que solo cierra el hilo de la petición. El cerrojo protege el evento
/// registrado: al desregistrarlo (al cerrar) ninguna señal posterior
/// puede caer sobre un handle ya cerrado, y el evento se cierra solo
/// tras `HANDLE_CLOSING`. Los avisos son memoria compartida (`Arc`), sin
/// handle que cerrar, así que pueden sobrevivir al `Stop` sin riesgo.
pub struct Stop {
    requested: AtomicBool,
    event: Mutex<Option<HANDLE>>,
    waiters: Mutex<Vec<Arc<Waiter>>>,
}
impl Stop {
    pub fn new() -> Self {
        // Sin evento inicial: el de la petición lo registra `set_event`
        // y lo desregistra/cierra el guard al terminar. Crear uno aquí
        // lo perdería `set_event` al sobrescribirlo sin cerrarlo.
        Self { requested: AtomicBool::new(false), event: Mutex::new(None), waiters: Mutex::new(Vec::new()) }
    }
    pub fn requested(&self) -> bool {
        self.requested.load(Ordering::Relaxed)
    }
    /// Registra un aviso: `request` lo despierta. Si la parada ya se
    /// pidió, el llamador lo ve en su comprobación y no espera.
    pub fn register_waiter(&self) -> Arc<Waiter> {
        let w = Waiter::new();
        self.waiters.lock().unwrap().push(w.clone());
        w
    }
    /// Desregistra un aviso: a partir de aquí `request` ya no lo
    /// despierta.
    pub fn unregister_waiter(&self, waiter: &Arc<Waiter>) {
        self.waiters.lock().unwrap().retain(|w| !Arc::ptr_eq(w, waiter));
    }
    /// Pide la parada: marca la bandera, despierta los avisos y señala
    /// el evento en curso. No espera a que la petición termine ni
    /// cierra ningún handle.
    pub fn request(&self) {
        self.requested.store(true, Ordering::Relaxed);
        let waiters = self.waiters.lock().unwrap().clone();
        for w in &waiters {
            w.notify();
        }
        let guard = self.event.lock().unwrap();
        if let Some(e) = *guard {
            unsafe {
                let _ = SetEvent(e);
            }
        }
    }
    fn set_event(&self, event: HANDLE) {
        *self.event.lock().unwrap() = Some(event);
    }
    /// Desregistra `event` si sigue siendo el registrado: a partir de
    /// aquí `request` ya no puede señalarlo. Lo llama el guard de la
    /// petición antes de liberar el estado y cerrar el evento.
    fn clear_event(&self, event: HANDLE) {
        let mut guard = self.event.lock().unwrap();
        if guard.is_some_and(|e| e.0 == event.0) {
            *guard = None;
        }
    }
}
impl Drop for Stop {
    fn drop(&mut self) {
        if let Some(e) = self.event.get_mut().unwrap_or_else(|e| e.into_inner()).take() {
            unsafe {
                let _ = CloseHandle(e);
            }
        }
    }
}
unsafe impl Send for Stop {}
unsafe impl Sync for Stop {}

#[derive(Default)]
struct AsyncInner {
    send_done: bool,
    headers_done: bool,
    data_done: bool,
    data_avail: u32,
    read_done: bool,
    read_len: u32,
    error: Option<String>,
    /// `HANDLE_CLOSING` ya avisado: el estado puede liberarse.
    closing: bool,
}
struct AsyncState {
    inner: Mutex<AsyncInner>,
    buf: Vec<u8>,
    event: HANDLE,
}
impl AsyncState {
    fn reset(&self, data: bool) {
        let mut g = self.inner.lock().unwrap();
        if data {
            g.data_done = false;
            g.data_avail = 0;
            g.read_done = false;
            g.read_len = 0;
        } else {
            g.send_done = false;
            g.headers_done = false;
        }
        g.error = None;
    }
    fn wait_for(&self, stop: &Stop, pred: impl Fn(&AsyncInner) -> bool) -> bool {
        // Evento auto-reiniciable: la señal queda puesta hasta que la
        // consume un `WaitForSingleObject`, así que ningún aviso se
        // pierde entre la comprobación y la espera (sin sondeo).
        while !stop.requested() {
            if pred(&self.inner.lock().unwrap()) {
                return true;
            }
            if self.inner.lock().unwrap().error.is_some() {
                return false;
            }
            unsafe {
                let _ = WaitForSingleObject(self.event, INFINITE);
            }
        }
        false
    }
    /// Espera a `HANDLE_CLOSING` tras cerrar el handle: solo entonces
    /// es seguro liberar el estado, el búfer y el evento.
    fn wait_closing(&self) {
        while !self.inner.lock().unwrap().closing {
            unsafe {
                let _ = WaitForSingleObject(self.event, INFINITE);
            }
        }
    }
    fn error(&self) -> Option<String> {
        self.inner.lock().unwrap().error.clone()
    }
}

/// Guard RAII de una petición asíncrona: al salir de `request_ext` por
/// cualquier camino, cierra el handle de petición (solo desde este
/// hilo), espera a `HANDLE_CLOSING` si la callback estaba instalada,
/// desregistra el evento y libera estado, búfer y evento. La callback
/// no se desinstala antes de ese aviso.
struct RequestGuard {
    req: *mut c_void,
    state_ptr: *mut AsyncState,
    event: HANDLE,
    installed: std::cell::Cell<bool>,
    stop: *const Stop,
}
impl Drop for RequestGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.req);
            if self.installed.get() {
                (&*self.state_ptr).wait_closing();
            }
            (*self.stop).clear_event(self.event);
            drop(Box::from_raw(self.state_ptr));
            let _ = CloseHandle(self.event);
        }
    }
}

/// Mensaje claro para los códigos habituales de `WINHTTP_ASYNC_RESULT.
/// dwError` (en `lpvStatusInformation` de `REQUEST_ERROR`); `GetLastError`
/// no vale ahí. Los demás conservan el código numérico.
pub(super) fn winhttp_error_text(code: u32) -> String {
    use crate::i18n::{t_current, Key};
    match code {
        ERROR_WINHTTP_OPERATION_CANCELLED => "cancelled".into(),
        ERROR_WINHTTP_CANNOT_CONNECT => t_current(Key::ConnectFailed).to_string(),
        ERROR_WINHTTP_NAME_NOT_RESOLVED => t_current(Key::NameNotResolved).to_string(),
        ERROR_WINHTTP_TIMEOUT => t_current(Key::RequestTimeout).to_string(),
        ERROR_WINHTTP_CONNECTION_ERROR => t_current(Key::ConnectionDropped).to_string(),
        ERROR_WINHTTP_SECURE_CERT_DATE_INVALID
        | ERROR_WINHTTP_SECURE_CERT_CN_INVALID
        | ERROR_WINHTTP_SECURE_CERT_REVOKED
        | ERROR_WINHTTP_SECURE_CERT_REV_FAILED
        | ERROR_WINHTTP_SECURE_CERT_WRONG_USAGE
        | ERROR_WINHTTP_SECURE_INVALID_CA
        | ERROR_WINHTTP_SECURE_INVALID_CERT
        | ERROR_WINHTTP_SECURE_CHANNEL_ERROR
        | ERROR_WINHTTP_SECURE_FAILURE
        | ERROR_WINHTTP_CLIENT_AUTH_CERT_NEEDED => t_current(Key::CertificateFailed).to_string(),
        _ => format!("WinHTTP error {code}"),
    }
}

unsafe extern "system" fn status_callback(
    _h: *mut c_void,
    context: usize,
    status: u32,
    _info: *mut c_void,
    len: u32,
) {
    if context == 0 {
        return;
    }
    let Some(state) = (context as *mut AsyncState).as_mut() else { return };
    // Se captura el evento antes de soltar el cerrojo: con
    // `HANDLE_CLOSING` el guard puede liberar el estado en cuanto ve
    // `closing`, así que la callback no debe tocar `state` después.
    // El `SetEvent` de abajo se hace con el cerrojo aún tomado: si el
    // hilo de la petición ya estaba despierto, `wait_closing` se
    // bloquea en el cerrojo hasta soltarlo, así que la señal no cae
    // sobre un evento ya cerrado ni sobre un handle reutilizado.
    let event = state.event;
    let mut g = state.inner.lock().unwrap();
    match status {
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE => {
            g.send_done = true;
        }
        WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => {
            g.headers_done = true;
        }
        WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE => {
            g.data_done = true;
            g.data_avail = len;
        }
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => {
            g.read_done = true;
            g.read_len = len;
        }
        WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING => {
            g.closing = true;
        }
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => {
            // El código viene en `WINHTTP_ASYNC_RESULT` de
            // `lpvStatusInformation`, no en `GetLastError()`.
            let code = if _info.is_null() { 0 } else { (*(_info as *const WINHTTP_ASYNC_RESULT)).dwError };
            g.error = Some(winhttp_error_text(code));
        }
        _ => return,
    }
    let _ = SetEvent(event);
    drop(g);
}

/// Sesión WinHTTP compartida por todas las peticiones. Crear una sesión
/// por petición filtra un handle por sesión (medido: 100 peticiones
/// con sesión propia dejan +97 handles; reutilizando la sesión, +0),
/// así que se crea una sola vez y no se cierra (vive el proceso).
/// Los timeouts se fijan en la petición, no en la sesión compartida.
struct SessionHandle(*mut c_void);
// Los handles de WinHTTP son seguros entre hilos: cada petición usa
// su propio handle de petición y contexto de callback.
unsafe impl Send for SessionHandle {}
unsafe impl Sync for SessionHandle {}
static SESSION: std::sync::Mutex<Option<SessionHandle>> = std::sync::Mutex::new(None);

fn shared_session() -> Result<*mut c_void, String> {
    let mut g = SESSION.lock().unwrap();
    if let Some(s) = g.as_ref() {
        return Ok(s.0);
    }
    let h = unsafe { WinHttpOpen(w!("LocalCompanion"), WINHTTP_ACCESS_TYPE_NO_PROXY, PCWSTR::null(), PCWSTR::null(), WINHTTP_FLAG_ASYNC) };
    if h.is_null() {
        return Err(windows::core::Error::from_win32().message());
    }
    *g = Some(SessionHandle(h));
    Ok(h)
}

/// Petición WinHTTP asíncrona. `on_data` recibe el cuerpo a medida que
/// llega; si devuelve `false` se corta. `timeouts` es (resolver,
/// conectar, enviar, recibir) en milisegundos. Con `stop` pedido, el
/// handle de petición lo cierra el guard de este hilo (tras esperar
/// a `HANDLE_CLOSING`) y se devuelve error.
pub(crate) fn request_ext(
    url: &str,
    method: &str,
    body: Option<&[u8]>,
    headers: &[(&str, &str)],
    timeouts: (u32, u32, u32, u32),
    stop: &Stop,
    on_data: &mut dyn FnMut(u16, &[u8]) -> bool,
) -> Result<u16, String> {
    let e = |e: windows::core::Error| e.message().trim().to_string();
    if stop.requested() {
        return Err("cancelled".into());
    }
    unsafe {
        let wurl: Vec<u16> = url.encode_utf16().collect();
        let mut c = URL_COMPONENTS {
            dwStructSize: size_of::<URL_COMPONENTS>() as u32,
            dwHostNameLength: u32::MAX,
            dwUrlPathLength: u32::MAX,
            dwExtraInfoLength: u32::MAX,
            ..Default::default()
        };
        WinHttpCrackUrl(&wurl, 0, &mut c).map_err(|_| crate::i18n::t_current(crate::i18n::Key::EndpointUrlInvalid).to_string())?;
        let part = |p: PWSTR, n: u32| HSTRING::from_wide(std::slice::from_raw_parts(p.0, n as usize)).unwrap_or_default();
        let host = part(c.lpszHostName, c.dwHostNameLength);
        let mut path = part(c.lpszUrlPath, c.dwUrlPathLength).to_string_lossy();
        if c.dwExtraInfoLength != u32::MAX {
            path.push_str(&part(c.lpszExtraInfo, c.dwExtraInfoLength).to_string_lossy());
        }
        let session = shared_session()?;
        let conn = handle(WinHttpConnect(session, &host, c.nPort, 0))?;
        let flags = if c.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let verb: Vec<u16> = method.encode_utf16().collect();
        let verb_w = HSTRING::from_wide(&verb).unwrap_or_default();
        let path_w = HSTRING::from(&path);
        let req = WinHttpOpenRequest(conn.0, &verb_w, &path_w, PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags);
        if req.is_null() {
            return Err(windows::core::Error::from_win32().message());
        }
        // Todas las llamadas asíncronas devuelven de inmediato: no hay
        // llamada bloqueante que proteger. El guard se crea nada más
        // obtener el handle de petición (tras crear el evento y el
        // estado, que son los únicos pasos que pueden fallar antes de
        // él): así ningún `?` posterior filtra el handle ni lo cierra
        // dos veces, y el guard cierra el handle y espera a
        // `HANDLE_CLOSING` al salir por cualquier camino.
        macro_rules! call {
            ($expr:expr) => {
                $expr.map_err(e)
            };
        }
        // Si la parada se pidió entre dos llamadas, aborta: el guard
        // cerrará el handle al salir.
        macro_rules! bail_if_cancelled {
            () => {
                if stop.requested() {
                    return Err("cancelled".into());
                }
            };
        }
        let event = match CreateEventW(None, false, false, None) {
            Ok(ev) => ev,
            Err(err) => {
                // Sin guard todavía: cerrar el handle a mano, una vez.
                let _ = WinHttpCloseHandle(req);
                return Err(e(err));
            }
        };
        stop.set_event(event);
        let state_ptr = Box::into_raw(Box::new(AsyncState {
            inner: Mutex::new(AsyncInner::default()),
            buf: vec![0u8; 16 * 1024],
            event,
        }));
        let guard = RequestGuard { req, state_ptr, event, installed: std::cell::Cell::new(false), stop: stop as *const Stop };
        // Los timeouts se fijan también sobre la petición: en modo
        // asíncrono no surten efecto si solo se fijan en la sesión.
        // Con el guard ya en vigor, un fallo aquí lo cierra él.
        WinHttpSetTimeouts(req, timeouts.0 as i32, timeouts.1 as i32, timeouts.2 as i32, timeouts.3 as i32).map_err(e)?;
        let state = &mut *state_ptr;
        // Sin redirecciones automáticas: una clave no debe acabar en otro host.
        call!(WinHttpSetOption(
            Some(req as *const c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()[..])
        ))?;
        bail_if_cancelled!();
        let result: Result<u16, String> = (|| {
            // `WinHttpSetStatusCallback` devuelve el callback previo,
            // no un `Result`: se protege a mano como las demás llamadas.
            // La callback recibe el estado por `dwContext`, que se fija
            // con WINHTTP_OPTION_CONTEXT antes de instalarla.
            let ctx = (state_ptr as usize).to_ne_bytes();
            call!(WinHttpSetOption(
                Some(req as *const c_void),
                WINHTTP_OPTION_CONTEXT_VALUE,
                Some(&ctx[..])
            ))?;
            let prev = WinHttpSetStatusCallback(req, Some(status_callback), WINHTTP_CALLBACK_FLAG_ALL_NOTIFICATIONS, 0usize);
            // Al fallar devuelve `WINHTTP_INVALID_STATUS_CALLBACK`
            // (`(WINHTTP_STATUS_CALLBACK)-1`, todo unos), no `None`:
            // hay que comparar la dirección, o se marcaría `installed`
            // y `wait_closing` esperaría para siempre a un aviso que
            // nunca llega. Sin marcar, el guard cierra sin esperar.
            if prev.map(|f| f as usize).unwrap_or(0) == usize::MAX {
                return Err(windows::core::Error::from_win32().message());
            }
            guard.installed.set(true);
            bail_if_cancelled!();
            let mut header_text = String::new();
            for (k, v) in headers {
                header_text += &format!("{k}: {v}\r\n");
            }
            let header_w: Vec<u16> = header_text.encode_utf16().collect();
            let n = body.map_or(0, <[u8]>::len) as u32;
            state.reset(false);
            // Sin cabeceras, `None`: un puntero a un búfer vacío no es
            // una cadena UTF-16 válida para WinHTTP.
            let headers_ptr: Option<&[u16]> = if header_w.is_empty() { None } else { Some(&header_w) };
            call!(WinHttpSendRequest(req, headers_ptr, body.map(|b| b.as_ptr() as *const c_void), n, n, 0))?;
            bail_if_cancelled!();
            if !state.wait_for(stop, |g| g.send_done) {
                return Err(state.error().unwrap_or_else(|| "cancelled".into()));
            }
            state.reset(false);
            call!(WinHttpReceiveResponse(req, std::ptr::null_mut()))?;
            bail_if_cancelled!();
            if !state.wait_for(stop, |g| g.headers_done) {
                return Err(state.error().unwrap_or_else(|| "cancelled".into()));
            }
            let (mut status, mut len) = (0u32, 4u32);
            call!(WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut _ as *mut c_void),
                &mut len,
                std::ptr::null_mut(),
            ))?;
            bail_if_cancelled!();
            if (300..400).contains(&status) {
                return Err(crate::i18n::t_current(crate::i18n::Key::ServerRedirect).replace("{}", &status.to_string()));
            }
            loop {
                state.reset(true);
                call!(WinHttpQueryDataAvailable(req, std::ptr::null_mut()))?;
                bail_if_cancelled!();
                if !state.wait_for(stop, |g| g.data_done) {
                    return Err(state.error().unwrap_or_else(|| "cancelled".into()));
                }
                let avail = state.inner.lock().unwrap().data_avail;
                if avail == 0 {
                    return Ok(status as u16);
                }
                let want = avail.min(state.buf.len() as u32);
                state.reset(true);
                // El `avail` ya vino del callback: no se pasa el `buf`
                // de nuevo a `reset` (se pierde). Se guarda en el inner
                // antes de la lectura.
                state.inner.lock().unwrap().data_avail = avail;
                call!(WinHttpReadData(req, state.buf.as_mut_ptr() as *mut c_void, want, std::ptr::null_mut()))?;
                bail_if_cancelled!();
                if !state.wait_for(stop, |g| g.read_done) {
                    return Err(state.error().unwrap_or_else(|| "cancelled".into()));
                }
                let read = state.inner.lock().unwrap().read_len;
                if read == 0 || !on_data(status as u16, &state.buf[..read as usize]) {
                    return Ok(status as u16);
                }
            }
        })();
        // Al salir, `guard` cierra el handle, espera a `HANDLE_CLOSING`
        // y libera estado, búfer y evento (antes que sesión y conexión).
        result
    }
}

/// Petición del modelo: POST con JSON y la clave del endpoint, 5 minutos para
/// que llama-swap pueda cargar el modelo antes de responder.
pub(super) fn request(url: &str, key: &str, body: Option<&[u8]>, stop: &Stop, on_data: &mut dyn FnMut(u16, &[u8]) -> bool) -> Result<u16, String> {
    let mut owned = vec![("Content-Type".to_string(), "application/json".to_string())];
    if !key.is_empty() {
        owned.push(("Authorization".to_string(), format!("Bearer {key}")));
    }
    let headers: Vec<(&str, &str)> = owned.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let method = if body.is_some() { "POST" } else { "GET" };
    request_ext(url, method, body, &headers, (4000, 4000, 30_000, 300_000), stop, on_data)
}

pub(super) fn join(endpoint: &str, path: &str) -> String {
    format!("{}/{path}", endpoint.trim().trim_end_matches('/'))
}

