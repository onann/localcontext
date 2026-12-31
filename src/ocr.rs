use crate::image::{Image, Shot};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;
#[cfg(test)]
use std::time::Instant;
use windows::{
    core::Result,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Security::Cryptography::CryptographicBuffer,
};

pub fn recognize(img: &Image) -> Result<String> {
    let max = OcrEngine::MaxImageDimension()?;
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

pub fn recognize_shot(shot: &Shot) -> Result<String> {
    shot.with_best(recognize).unwrap_or_else(|| {
        Err(windows::core::Error::new(windows::core::HRESULT::from_win32(87), "El PNG de la captura no se pudo decodificar"))
    })
}

struct Job {
    shot: Arc<Shot>,
    done: Box<dyn FnOnce(Result<String>) + Send>,
    cancelled: Arc<AtomicBool>,
}

fn is_cancelled(job: &Job) -> bool {
    job.cancelled.load(Ordering::Relaxed)
}

struct QueueState {
    jobs: VecDeque<Job>,
    pending: usize,
    worker_running: bool,
}

type Recognize = dyn Fn(&Shot) -> Result<String> + Send + Sync;

struct Queue {
    state: Mutex<QueueState>,
    changed: Condvar,
    recognize: Arc<Recognize>,
    #[cfg(test)]
    sync_done: Arc<AtomicUsize>,
}

impl Queue {
    fn new(recognize: impl Fn(&Shot) -> Result<String> + Send + Sync + 'static) -> Self {
        Self {
            state: Mutex::new(QueueState { jobs: VecDeque::new(), pending: 0, worker_running: false }),
            changed: Condvar::new(),
            recognize: Arc::new(recognize),
            #[cfg(test)]
            sync_done: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn enqueue(self: &Arc<Self>, shot: Arc<Shot>, done: Box<dyn FnOnce(Result<String>) + Send>) -> Cancel {
        let flag = Arc::new(AtomicBool::new(false));
        let cancel = Cancel { flag: flag.clone() };
        let mut state = self.state.lock().unwrap();
        state.pending += 1;
        state.jobs.push_back(Job { shot, done, cancelled: flag });
        if !state.worker_running {
            state.worker_running = true;
            drop(state);
            spawn_worker(self.clone());
        } else {
            drop(state);
        }
        self.changed.notify_all();
        cancel
    }

    #[cfg(test)]
    fn submit(self: &Arc<Self>, shot: Arc<Shot>, done: Box<dyn FnOnce(Result<String>) + Send>) -> Cancel {
        self.enqueue(shot, done)
    }

    fn recognize_sync(self: &Arc<Self>, shot: Arc<Shot>, stop: &crate::llm::Stop) -> Result<String> {
        let slot: Arc<Mutex<Option<Result<String>>>> = Arc::new(Mutex::new(None));
        let slot_in = slot.clone();
        let waiter = stop.register_waiter();
        let waiter_in = waiter.clone();
        struct WaiterGuard<'a> {
            stop: &'a crate::llm::Stop,
            waiter: std::sync::Arc<crate::llm::Waiter>,
        }
        impl Drop for WaiterGuard<'_> {
            fn drop(&mut self) {
                self.stop.unregister_waiter(&self.waiter);
            }
        }
        let _guard = WaiterGuard { stop, waiter: waiter.clone() };
        #[cfg(test)]
        let done_calls = self.sync_done.clone();
        let cancel = self.enqueue(shot, Box::new(move |r| {
            #[cfg(test)]
            done_calls.fetch_add(1, Ordering::Relaxed);
            *slot_in.lock().unwrap() = Some(r);
            waiter_in.notify();
        }));
        waiter.wait_until(|| slot.lock().unwrap().is_some() || stop.requested());
        if stop.requested() {
            cancel.request();
            return Err(windows::core::Error::new(windows::core::HRESULT::from_win32(87), "cancelado"));
        }
        let taken = { slot.lock().unwrap().take() };
        taken.unwrap_or_else(|| {
            Err(windows::core::Error::new(windows::core::HRESULT::from_win32(87), "cancelado"))
        })
    }

    #[cfg(test)]
    fn pending(&self) -> usize {
        self.state.lock().map(|s| s.pending).unwrap_or(0)
    }

    #[cfg(test)]
    fn wait_idle_for(&self, deadline: Duration) -> bool {
        let mut state = self.state.lock().unwrap();
        let start = Instant::now();
        while state.pending > 0 {
            let remaining = deadline.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return false;
            }
            let (next, timeout) = self.changed.wait_timeout(state, remaining).unwrap();
            state = next;
            if timeout.timed_out() && state.pending > 0 {
                return false;
            }
        }
        true
    }

    #[cfg(test)]
    fn sync_done_calls(&self) -> usize {
        self.sync_done.load(Ordering::Relaxed)
    }
}

static QUEUE: OnceLock<Arc<Queue>> = OnceLock::new();

fn idle_timeout() -> Duration {
    if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(5) }
}

fn queue() -> Arc<Queue> {
    QUEUE.get_or_init(|| Arc::new(Queue::new(recognize_shot))).clone()
}

fn spawn_worker(queue: Arc<Queue>) {
    std::thread::spawn(move || worker_loop(queue));
}

fn worker_loop(queue: Arc<Queue>) {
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
            finish(&queue, 1);
            continue;
        }
        let result = (queue.recognize)(&job.shot);
        if is_cancelled(&job) {
            finish(&queue, 1);
            continue;
        }
        (job.done)(result);
        finish(&queue, 1);
    }
}

fn finish(queue: &Queue, count: usize) {
    let mut state = queue.state.lock().unwrap();
    state.pending = state.pending.saturating_sub(count);
    if state.pending == 0 {
        queue.changed.notify_all();
    }
}

#[derive(Clone)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
}

impl Cancel {
    pub fn request(&self) {
        self.flag.store(true, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn requested(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }
}

pub fn submit(shot: Arc<Shot>, done: Box<dyn FnOnce(Result<String>) + Send>) -> Cancel {
    queue().enqueue(shot, done)
}

pub fn recognize_shot_sync(shot: Arc<Shot>, stop: &crate::llm::Stop) -> Result<String> {
    queue().recognize_sync(shot, stop)
}

#[cfg(test)]
pub fn busy() -> bool {
    queue().pending() > 0
}

#[cfg(test)]
pub fn wait_idle() {
    let queue = queue();
    let mut state = queue.state.lock().unwrap();
    while state.pending > 0 {
        state = queue.changed.wait(state).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    const TEST_TIMEOUT: Duration = Duration::from_secs(10);

    struct Block {
        state: Mutex<BlockState>,
        cv: Condvar,
    }
    struct BlockState {
        entered: usize,
        released: usize,
    }
    impl Block {
        fn new() -> Arc<Self> {
            Arc::new(Block { state: Mutex::new(BlockState { entered: 0, released: 0 }), cv: Condvar::new() })
        }
        fn gate_timeout() -> windows::core::Error {
            windows::core::Error::new(windows::core::HRESULT::from_win32(87), "bloqueo de test agotado")
        }
        fn recognize(&self, _shot: &Shot) -> Result<String> {
            let mut s = self.state.lock().unwrap();
            s.entered += 1;
            let mine = s.entered;
            self.cv.notify_all();
            let deadline = Instant::now() + TEST_TIMEOUT;
            while s.released < mine {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(Self::gate_timeout());
                }
                let (next, timeout) = self.cv.wait_timeout(s, remaining).unwrap();
                s = next;
                if timeout.timed_out() && s.released < mine {
                    return Err(Self::gate_timeout());
                }
            }
            Ok("gated".to_string())
        }
        fn wait_entered(&self, n: usize) {
            let deadline = Instant::now() + TEST_TIMEOUT;
            let mut s = self.state.lock().unwrap();
            while s.entered < n {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    panic!("el reconocimiento no entró en el bloqueo en 10 s (entradas: {})", s.entered);
                }
                let (next, timeout) = self.cv.wait_timeout(s, remaining).unwrap();
                s = next;
                if timeout.timed_out() && s.entered < n {
                    panic!("el reconocimiento no entró en el bloqueo en 10 s (entradas: {})", s.entered);
                }
            }
        }
        fn release(&self) {
            let mut s = self.state.lock().unwrap();
            s.released += 1;
            self.cv.notify_all();
        }
    }

    fn test_queue(block: &Arc<Block>) -> Arc<Queue> {
        let b = block.clone();
        Arc::new(Queue::new(move |shot| b.recognize(shot)))
    }

    fn plain_queue() -> Arc<Queue> {
        Arc::new(Queue::new(|_| Ok(String::new())))
    }

    fn assert_idle(queue: &Queue) {
        assert!(queue.wait_idle_for(TEST_TIMEOUT), "la cola no quedó vacía en 10 s");
    }

    fn run_sync(queue: Arc<Queue>, shot: Arc<Shot>, stop: Arc<crate::llm::Stop>) -> mpsc::Receiver<Result<String>> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(queue.recognize_sync(shot, &stop));
        });
        rx
    }

    fn recv_sync(rx: mpsc::Receiver<Result<String>>) -> Result<String> {
        rx.recv_timeout(TEST_TIMEOUT).expect("recognize_sync no devolvió en 10 s")
    }
    #[test]
    fn recognize_shot_usa_el_full_guardado_tras_soltar_el_bgra() {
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
        let block = Block::new();
        let queue = test_queue(&block);
        let first_done = Arc::new(AtomicBool::new(false));
        let first = first_done.clone();
        queue.submit(dummy_shot(), Box::new(move |r| {
            assert_eq!(r.unwrap(), "gated");
            first.store(true, Ordering::Relaxed);
        }));
        block.wait_entered(1);
        let second_done = Arc::new(AtomicBool::new(false));
        let second = second_done.clone();
        let cancel = queue.submit(dummy_shot(), Box::new(move |_| second.store(true, Ordering::Relaxed)));
        cancel.request();
        block.release();
        assert_idle(&queue);
        assert!(first_done.load(Ordering::Relaxed), "el primero sí se entrega");
        assert!(!second_done.load(Ordering::Relaxed), "el cancelado en espera no se ejecuta");
    }

    #[test]
    fn sync_returns_cancelled_as_soon_as_stop_is_requested() {
        let block = Block::new();
        let queue = test_queue(&block);
        queue.submit(dummy_shot(), Box::new(|_| {}));
        block.wait_entered(1);
        let stop = Arc::new(crate::llm::Stop::new());
        let rx = run_sync(queue.clone(), dummy_shot(), stop.clone());
        std::thread::sleep(Duration::from_millis(100));
        stop.request();
        let started = Instant::now();
        let result = recv_sync(rx);
        assert!(started.elapsed() < Duration::from_secs(2), "debe despertar al pedir la parada");
        assert_eq!(result.unwrap_err().message(), "cancelado");
        block.release();
        assert_idle(&queue);
        assert_eq!(queue.sync_done_calls(), 0);
    }

    #[test]
    fn stop_in_progress_does_not_signal_reused_events() {
        use windows::Win32::{
            Foundation::{CloseHandle, HANDLE},
            System::Threading::{CreateEventW, WaitForSingleObject},
        };
        let block = Block::new();
        let queue = test_queue(&block);
        let stop = Arc::new(crate::llm::Stop::new());
        let rx = run_sync(queue.clone(), dummy_shot(), stop.clone());
        block.wait_entered(1);
        stop.request();
        let started = Instant::now();
        let result = recv_sync(rx);
        assert!(started.elapsed() < Duration::from_secs(2), "debe despertar al pedir la parada");
        assert_eq!(result.unwrap_err().message(), "cancelado");
        drop(stop);
        let mut events: Vec<HANDLE> = Vec::new();
        for _ in 0..1024 {
            events.push(unsafe { CreateEventW(None, true, false, None).expect("evento de prueba") });
        }
        block.release();
        assert_idle(&queue);
        assert_eq!(queue.sync_done_calls(), 0, "done se llamó tras la parada");
        for e in &events {
            assert_ne!(unsafe { WaitForSingleObject(*e, 0) }.0, 0, "un evento nuevo quedó señalado tras la parada");
        }
        for e in events {
            unsafe {
                let _ = CloseHandle(e);
            }
        }
    }

    #[test]
    fn stop_queued_job_does_not_run_after_stop_dropped() {
        let block = Block::new();
        let queue = test_queue(&block);
        queue.submit(dummy_shot(), Box::new(|_| {}));
        block.wait_entered(1);
        let stop = Arc::new(crate::llm::Stop::new());
        let rx = run_sync(queue.clone(), dummy_shot(), stop.clone());
        std::thread::sleep(Duration::from_millis(100));
        stop.request();
        let started = Instant::now();
        let result = recv_sync(rx);
        assert!(started.elapsed() < Duration::from_secs(2), "debe despertar al pedir la parada");
        assert_eq!(result.unwrap_err().message(), "cancelado");
        drop(stop);
        block.release();
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(queue.pending(), 0, "el trabajo en espera cancelado se ejecutó tras soltar el Stop");
        block.release();
        assert_idle(&queue);
        assert_eq!(queue.sync_done_calls(), 0);
    }

    fn process_handle_count() -> u32 {
        use windows::Win32::{Foundation::{BOOL, HANDLE}, System::Threading::GetCurrentProcess};
        extern "system" {
            fn GetProcessHandleCount(hprocess: HANDLE, pdwhandlecount: *mut u32) -> BOOL;
        }
        let mut n = 0u32;
        unsafe {
            let _ = GetProcessHandleCount(GetCurrentProcess(), &mut n);
        }
        n
    }

    fn stable_handle_count() -> u32 {
        let mut last = process_handle_count();
        let mut same = 1usize;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            let n = process_handle_count();
            if n == last {
                same += 1;
                if same >= 5 {
                    return n;
                }
            } else {
                last = n;
                same = 1;
            }
        }
        last
    }

    #[test]
    fn two_hundred_stops_at_random_moments_leak_no_handles() {
        if crate::util::relaunch_alone("ocr::tests::two_hundred_stops_at_random_moments_leak_no_handles") {
            return;
        }
        {
            let block = Block::new();
            let queue = test_queue(&block);
            let rx = run_sync(queue.clone(), dummy_shot(), Arc::new(crate::llm::Stop::new()));
            block.wait_entered(1);
            block.release();
            assert_eq!(recv_sync(rx).unwrap(), "gated");
            assert_idle(&queue);
        }
        {
            let block = Block::new();
            let queue = test_queue(&block);
            let stop = Arc::new(crate::llm::Stop::new());
            let rx = run_sync(queue.clone(), dummy_shot(), stop.clone());
            block.wait_entered(1);
            stop.request();
            assert_eq!(recv_sync(rx).unwrap_err().message(), "cancelado");
            drop(stop);
            block.release();
            assert_idle(&queue);
        }
        let handles_before = stable_handle_count();
        let mut rng: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next_delay = move || {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (rng >> 33) % 6
        };
        for _ in 0..200 {
            let block = Block::new();
            let queue = test_queue(&block);
            let stop = Arc::new(crate::llm::Stop::new());
            let rx = run_sync(queue.clone(), dummy_shot(), stop.clone());
            std::thread::sleep(Duration::from_millis(next_delay()));
            stop.request();
            assert_eq!(recv_sync(rx).unwrap_err().message(), "cancelado");
            drop(stop);
            block.release();
            assert_idle(&queue);
            assert_eq!(queue.sync_done_calls(), 0, "done se llamó tras una parada");
        }
        std::thread::sleep(Duration::from_millis(100));
        let handles_after = stable_handle_count();
        eprintln!("200 paradas OCR: handles {handles_before} -> {handles_after} (delta {:+})", handles_after as i64 - handles_before as i64);
        assert!(handles_after as i64 - handles_before as i64 <= 10, "handles {handles_before} -> {handles_after}");
    }

    #[test]
    fn worker_restarts_after_idle_shutdown() {
        let queue = plain_queue();
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        queue.submit(dummy_shot(), Box::new(move |r| {
            assert!(r.is_ok());
            flag.store(true, Ordering::Relaxed);
        }));
        assert_idle(&queue);
        std::thread::sleep(Duration::from_millis(200));
        let done2 = Arc::new(AtomicBool::new(false));
        let flag2 = done2.clone();
        queue.submit(dummy_shot(), Box::new(move |r| {
            assert!(r.is_ok());
            flag2.store(true, Ordering::Relaxed);
        }));
        assert_idle(&queue);
        assert!(done.load(Ordering::Relaxed) && done2.load(Ordering::Relaxed), "un trabajo tras el cierre recrea el hilo");
    }
}
