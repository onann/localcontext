//! OCR local de Windows, para modelos sin visión.
//! Un solo hilo de OCR para todo el proceso (cola FIFO): cada OCR abre
//! el motor y trabaja sobre una copia ampliada de la captura, así que
//! con un hilo por ventana el pico era de decenas de MiB por ventana.
//! En serie el pico es el de un solo reconocimiento, y el motor de cada
//! llamada se suelta al terminar porque `recognize` lo crea en local.
use crate::image::{Image, Shot};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;
use windows::{
    core::Result,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Security::Cryptography::CryptographicBuffer,
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject},
    },
};

pub fn recognize(img: &Image) -> Result<String> {
    let max = OcrEngine::MaxImageDimension()?;
    // El texto de pantalla es pequeño para este motor: ampliarlo mejora mucho el acierto.
    let k = (max / img.w.max(img.h).max(1)).clamp(1, 2);
    let img = if k > 1 { std::borrow::Cow::Owned(img.resized(img.w * k, img.h * k)) } else { img.fit(max, max) };
    let buf = CryptographicBuffer::CreateFromByteArray(&img.px)?;
    let bmp = SoftwareBitmap::CreateCopyFromBuffer(&buf, BitmapPixelFormat::Bgra8, img.w as i32, img.h as i32)?;
    let res = OcrEngine::TryCreateFromUserProfileLanguages()?.RecognizeAsync(&bmp)?.get()?;
    let mut out = String::new();
    for l in res.Lines()? {
        out.push_str(&l.Text()?.to_string_lossy());
        out.push('\n');
    }
    Ok(out.trim().to_string())
}

/// OCR sobre la mejor imagen (`with_best`: BGRA vivo, `-full.png` y
/// por último el PNG reducido), para no perder el texto pequeño al
/// leer una captura que se abrió unos segundos antes.
pub fn recognize_shot(shot: &Shot) -> Result<String> {
    shot.with_best(recognize).unwrap_or_else(|| {
        Err(windows::core::Error::new(windows::core::HRESULT::from_win32(87), "El PNG de la captura no se pudo decodificar"))
    })
}

fn run_recognition(shot: &Shot) -> Result<String> {
    #[cfg(test)]
    if gate_blocks() {
        return Ok("gated".to_string());
    }
    recognize_shot(shot)
}

#[cfg(test)]
struct GateState {
    armed: bool,
    released: bool,
}
#[cfg(test)]
static GATE: Mutex<GateState> = Mutex::new(GateState { armed: false, released: false });
#[cfg(test)]
static GATE_CV: Condvar = Condvar::new();
#[cfg(test)]
fn gate_blocks() -> bool {
    let mut g = GATE.lock().unwrap();
    if !g.armed {
        return false;
    }
    g.armed = false;
    while !g.released {
        g = GATE_CV.wait(g).unwrap();
    }
    g.released = false;
    true
}
#[cfg(test)]
fn arm_gate() {
    let mut g = GATE.lock().unwrap();
    g.armed = true;
    g.released = false;
}
#[cfg(test)]
fn release_gate() {
    let mut g = GATE.lock().unwrap();
    g.released = true;
    GATE_CV.notify_all();
}

/// Un trabajo de la cola: la captura, qué hacer con el resultado y cómo
/// saber si se canceló antes de leerla o antes de entregarlo.
struct Job {
    shot: Arc<Shot>,
    done: Box<dyn FnOnce(Result<String>) + Send>,
    cancelled: Arc<AtomicBool>,
    /// Evento de `llm::Stop`, si el trabajo viene de `recognize_shot_sync`:
    /// señalarlo basta para que el trabajador lo salte sin leer la imagen.
    cancel_event: Option<HANDLE>,
}
// Los handles de Win32 no son Send/Sync según el crate, pero un evento
// manual de cancelación solo se señala y se espera desde cualquier hilo.
unsafe impl Send for Job {}

fn is_cancelled(job: &Job) -> bool {
    if job.cancelled.load(Ordering::Relaxed) {
        return true;
    }
    if let Some(event) = job.cancel_event {
        if !event.0.is_null() && unsafe { WaitForSingleObject(event, 0) }.0 == 0 {
            return true;
        }
    }
    false
}

/// Estado compartido de la cola: trabajos pendientes, cuántos hay en
/// cola o en reconocimiento y si el hilo de trabajo está vivo. Todo se
/// decide bajo el mismo cerrojo, así que el cierre tras inactividad y
/// un trabajo nuevo no pueden cruzarse.
struct QueueState {
    jobs: VecDeque<Job>,
    pending: usize,
    worker_running: bool,
}

struct Queue {
    state: Mutex<QueueState>,
    changed: Condvar,
}

static QUEUE: OnceLock<Queue> = OnceLock::new();

/// Tras tanto tiempo sin trabajo, el hilo de la cola se cierra y se
/// vuelve a crear al necesitarlo. En tests, mucho menos: se comprueba
/// el cierre y la recreación sin esperar segundos.
fn idle_timeout() -> Duration {
    if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(5) }
}

fn queue() -> &'static Queue {
    QUEUE.get_or_init(|| Queue {
        state: Mutex::new(QueueState { jobs: VecDeque::new(), pending: 0, worker_running: false }),
        changed: Condvar::new(),
    })
}

fn spawn_worker(queue: &'static Queue) {
    std::thread::spawn(move || worker_loop(queue));
}

fn worker_loop(queue: &'static Queue) {
    loop {
        let job = {
            let mut state = queue.state.lock().unwrap();
            loop {
                if let Some(job) = state.jobs.pop_front() {
                    break Some(job);
                }
                if state.worker_running {
                    let (next, timeout) = queue.changed.wait_timeout(state, idle_timeout()).unwrap();
                    state = next;
                    if state.jobs.is_empty() && timeout.timed_out() {
                        state.worker_running = false;
                        queue.changed.notify_all();
                        return;
                    }
                }
            }
        };
        let Some(job) = job else { return };
        if is_cancelled(&job) {
            finish(queue, 1);
            continue;
        }
        let result = run_recognition(&job.shot);
        if is_cancelled(&job) {
            finish(queue, 1);
            continue;
        }
        (job.done)(result);
        finish(queue, 1);
    }
}

fn finish(queue: &'static Queue, count: usize) {
    let mut state = queue.state.lock().unwrap();
    state.pending = state.pending.saturating_sub(count);
    if state.pending == 0 {
        queue.changed.notify_all();
    }
}

/// Cancelación de un trabajo en espera: al pedirla, el trabajador lo
/// salta sin leer la imagen si aún no lo ha empezado; si ya está en
/// marcha, termina y descarta el resultado sin llamar a `done`.
#[derive(Clone)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
}

impl Cancel {
    pub fn request(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }
}

fn enqueue(shot: Arc<Shot>, done: Box<dyn FnOnce(Result<String>) + Send>, cancel_event: Option<HANDLE>) -> Cancel {
    let flag = Arc::new(AtomicBool::new(false));
    let cancel = Cancel { flag: flag.clone() };
    let queue = queue();
    let mut state = queue.state.lock().unwrap();
    state.pending += 1;
    state.jobs.push_back(Job { shot, done, cancelled: flag, cancel_event });
    if !state.worker_running {
        state.worker_running = true;
        drop(state);
        spawn_worker(queue);
    } else {
        drop(state);
    }
    queue.changed.notify_all();
    cancel
}

/// Encola un OCR sin esperar: `done` se ejecuta en el hilo de la cola
/// con el resultado. Los trabajos salen en orden de llegada. Devuelve
/// el asa para cancelar el trabajo si aún está en espera.
pub fn submit(shot: Arc<Shot>, done: Box<dyn FnOnce(Result<String>) + Send>) -> Cancel {
    enqueue(shot, done, None)
}

/// OCR por la cola, esperando su turno: para el hilo de respuesta de un
/// modelo sin visión, que no debe lanzar un segundo motor a la vez.
/// Devuelve «cancelado» en cuanto se pide la parada, sin sondear: espera
/// sobre los eventos de resultado y de cancelación.
pub fn recognize_shot_sync(shot: Arc<Shot>, stop: &crate::llm::Stop) -> Result<String> {
    let result_event = match unsafe { CreateEventW(None, true, false, None) } {
        Ok(e) => e,
        Err(_) => {
            return Err(windows::core::Error::new(windows::core::HRESULT::from_win32(87), "cancelado"));
        }
    };
    let slot: Arc<Mutex<Option<Result<String>>>> = Arc::new(Mutex::new(None));
    let slot_in = slot.clone();
    let result_event_raw = result_event.0 as usize;
    enqueue(
        shot,
        Box::new(move |r| {
            *slot_in.lock().unwrap() = Some(r);
            unsafe {
                let _ = SetEvent(HANDLE(result_event_raw as *mut std::ffi::c_void));
            }
        }),
        if stop.cancel_handle().0.is_null() { None } else { Some(stop.cancel_handle()) },
    );
    let outcome = unsafe {
        if stop.cancel_handle().0.is_null() {
            match WaitForSingleObject(result_event, INFINITE).0 {
                0 => Some(0),
                _ => None,
            }
        } else {
            match WaitForMultipleObjects(&[result_event, stop.cancel_handle()], false, INFINITE).0 {
                0 => Some(0),
                1 => Some(1),
                _ => None,
            }
        }
    };
    unsafe {
        let _ = CloseHandle(result_event);
    }
    match outcome {
        Some(0) => slot.lock().unwrap().take().unwrap_or_else(|| {
            Err(windows::core::Error::new(windows::core::HRESULT::from_win32(87), "cancelado"))
        }),
        _ => Err(windows::core::Error::new(windows::core::HRESULT::from_win32(87), "cancelado")),
    }
}

/// ¿Hay algún OCR en cola o en curso? La medida de memoria sondea el
/// pico mientras es cierto y el reposo cuando deja de serlo.
#[cfg(test)]
pub fn busy() -> bool {
    queue().state.lock().map(|s| s.pending > 0).unwrap_or(false)
}

/// Espera a que no quede ningún OCR en cola ni en curso: la medida de
/// memoria lo usa para no muestrear con trabajos aún vivos.
#[cfg(test)]
pub fn wait_idle() {
    let mut state = queue().state.lock().unwrap();
    while state.pending > 0 {
        state = queue().changed.wait(state).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recognize_shot_usa_el_full_guardado_tras_soltar_el_bgra() {
        // Tras `preserve_full_async` + `wait_preserve` el BGRA ya se
        // soltó: la imagen que recibe el OCR debe ser el `-full.png`
        // a tamaño original, no el PNG reducido de `png()`.
        let d = std::env::temp_dir().join(format!("lc-ocr-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let shot = Shot::new(Image { w: 2000, h: 100, px: vec![9; 2000 * 100 * 4] });
        let dest = d.join("ocr-full.png");
        assert!(!shot.preserve_full_async(&dest), "queda en curso");
        shot.wait_preserve();
        assert!(shot.with_img(|_| ()).is_none(), "el BGRA ya se soltó");
        assert_eq!(shot.with_best(|i| (i.w, i.h)), Some((2000, 100)), "el OCR lee el original guardado");
        assert!(recognize_shot(&shot).is_ok(), "el OCR funciona desde el `-full.png`");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn recognize_shot_decodes_png_after_release() {
        // Sin la imagen a tamaño completo, el OCR debe seguir funcionando
        // decodificando el PNG guardado (no un error de decodificación).
        let mut px = Vec::new();
        for i in 0..16u32 {
            px.extend([(i % 5) as u8, (i % 7) as u8, 0, 255]);
        }
        let shot = Shot::new(Image { w: 4, h: 4, px: px.clone() });
        shot.release_img();
        assert!(shot.with_img(|_| ()).is_none());
        let back = Image::from_png(shot.png()).unwrap();
        assert_eq!((back.w, back.h, back.px), (4, 4, px));
        assert_eq!(recognize_shot(&shot).map_err(|e| e.message()).unwrap(), "");
    }

    fn dummy_shot() -> Arc<Shot> {
        Arc::new(Shot::new(Image { w: 4, h: 4, px: vec![0; 64] }))
    }

    #[test]
    fn cancel_queued_job_skips_it_without_running_done() {
        arm_gate();
        let first_done = Arc::new(AtomicBool::new(false));
        let first = first_done.clone();
        submit(dummy_shot(), Box::new(move |r| {
            assert_eq!(r.unwrap(), "gated");
            first.store(true, Ordering::Relaxed);
        }));
        // El primero está bloqueado en la compuerta; el segundo queda en espera.
        std::thread::sleep(Duration::from_millis(100));
        let second_done = Arc::new(AtomicBool::new(false));
        let second = second_done.clone();
        let cancel = submit(dummy_shot(), Box::new(move |_| second.store(true, Ordering::Relaxed)));
        cancel.request();
        release_gate();
        wait_idle();
        assert!(first_done.load(Ordering::Relaxed), "el primero sí se entrega");
        assert!(!second_done.load(Ordering::Relaxed), "el cancelado en espera no se ejecuta");
    }

    #[test]
    fn sync_returns_cancelled_as_soon_as_stop_is_requested() {
        arm_gate();
        // Bloquea al trabajador con un primer trabajo para que el sync quede en cola.
        let _first = submit(dummy_shot(), Box::new(|_| {}));
        std::thread::sleep(Duration::from_millis(100));
        let stop = Arc::new(crate::llm::Stop::new());
        let stop_in = stop.clone();
        let shot = dummy_shot();
        let handle = std::thread::spawn(move || recognize_shot_sync(shot, &stop_in));
        std::thread::sleep(Duration::from_millis(100));
        stop.request();
        let started = std::time::Instant::now();
        let result = handle.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2), "debe despertar al pedir la parada");
        assert_eq!(result.unwrap_err().message(), "cancelado");
        release_gate();
        wait_idle();
    }

    #[test]
    fn worker_restarts_after_idle_shutdown() {
        // Drena la cola y espera a que el hilo se cierre por inactividad.
        wait_idle();
        std::thread::sleep(Duration::from_millis(200));
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        submit(dummy_shot(), Box::new(move |r| {
            assert!(r.is_ok());
            flag.store(true, Ordering::Relaxed);
        }));
        wait_idle();
        assert!(done.load(Ordering::Relaxed), "un trabajo tras el cierre recrea el hilo");
    }
}
