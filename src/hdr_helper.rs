//! Proceso auxiliar de captura HDR.
//!
//! La aplicación residente nunca carga D3D11 ni DXGI: el mismo
//! ejecutable con `--hdr-helper` hace la captura y devuelve los
//! fotogramas por memoria compartida sin nombre, con el handle
//! heredado solo a través de la lista explícita de handles de
//! `STARTUPINFOEX`. Nada pasa por disco. El padre valida magia,
//! versión, generación, estado, dimensiones y rangos antes de usar
//! cualquier píxel; ante cualquier duda se queda el `BitBlt`.
//!
//! El hijo escribe primero los píxeles y las entradas y solo al
//! final pone el estado `READY` en la cabecera, para que el padre
//! nunca lea una entrada a medias.

use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};
#[cfg(feature = "hdr-probe")]
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_OBJECT_0},
    Security::SECURITY_ATTRIBUTES,
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Memory::{CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_WRITE, PAGE_READWRITE},
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList,
            InitializeProcThreadAttributeList, ResumeThread, TerminateProcess,
            UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW,
            CREATE_SUSPENDED, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, STARTUPINFOEXW,
        },
    },
    UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN},
};

// Solo con la característica `hdr-probe` (desactivada por defecto):
// el punto de prueba no entra en el ejecutable normal.
#[cfg(feature = "hdr-probe")]
use windows::Win32::{
    Foundation::HMODULE,
    System::{
        Console::AllocConsole,
        LibraryLoader::GetModuleFileNameW,
        ProcessStatus::EnumProcessModules,
    },
};

pub const ARG: &str = "--hdr-helper";
#[cfg(feature = "hdr-probe")]
pub const PROBE_ARG: &str = "--hdr-probe";

const MAGIC: u32 = 0x4844_4852;
const VERSION: u32 = 1;
const STATUS_PENDING: u32 = 0;
const STATUS_READY: u32 = 1;
const STATUS_FAILED: u32 = 2;
const MAX_FRAMES: usize = 16;
const HEADER_SIZE: usize = 24;
const ENTRY_SIZE: usize = 32;
const PIXEL_START: usize = HEADER_SIZE + MAX_FRAMES * ENTRY_SIZE;

/// Fotograma HDR de una pantalla: rectángulo en coordenadas del
/// escritorio virtual, píxeles BGRA y dimensiones.
pub type HdrFrame = (windows::Win32::Foundation::RECT, Vec<u8>, u32, u32);

static NEXT_GENERATION: AtomicU32 = AtomicU32::new(1);

/// Código de error de la última llamada fallida del lanzamiento, para
/// diagnóstico del probe; 0 si el último lanzamiento funcionó.
pub static LAST_LAUNCH_ERROR: AtomicU32 = AtomicU32::new(0);

/// Etapa del lanzamiento que falló: 1 mapeo, 2 vista, 3 tamaño de la
/// lista, 4 inicializar la lista, 5 actualizar el atributo, 6 crear
/// el proceso, 7 info del job, 8 asignar al job.
pub static LAST_LAUNCH_STAGE: AtomicU32 = AtomicU32::new(0);

fn fail<T>() -> Option<T> {
    LAST_LAUNCH_ERROR.store(unsafe { GetLastError() }.0, Ordering::Relaxed);
    None
}

fn next_generation() -> u32 {
    let g = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    if g == 0 {
        NEXT_GENERATION.store(1, Ordering::Relaxed);
        1
    } else {
        g
    }
}

fn read_u32(view: &[u8], offset: usize) -> Option<u32> {
    let b = view.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_i32(view: &[u8], offset: usize) -> Option<i32> {
    Some(read_u32(view, offset)? as i32)
}

fn write_u32(view: &mut [u8], offset: usize, value: u32) {
    if let Some(b) = view.get_mut(offset..offset + 4) {
        b.copy_from_slice(&value.to_le_bytes());
    }
}

fn write_i32(view: &mut [u8], offset: usize, value: i32) {
    write_u32(view, offset, value as u32);
}

fn status_of(view: &[u8]) -> u32 {
    read_u32(view, 8).unwrap_or(STATUS_PENDING)
}

/// Valida la vista completa y devuelve los fotogramas listos para
/// fusionar, o `None` si algo no encaja (magia, versión, estado,
/// generación, recuento, dimensiones, rectángulos o rangos).
pub fn validate_frames(
    view: &[u8],
    generation: u32,
    virtual_w: i32,
    virtual_h: i32,
    origin_x: i32,
    origin_y: i32,
) -> Option<Vec<HdrFrame>> {
    if view.len() < PIXEL_START || read_u32(view, 0)? != MAGIC || read_u32(view, 4)? != VERSION {
        return None;
    }
    if status_of(view) != STATUS_READY || read_u32(view, 12)? != generation {
        return None;
    }
    let count = read_u32(view, 16)? as usize;
    if count == 0 || count > MAX_FRAMES {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(count);
    for i in 0..count {
        let e = HEADER_SIZE + i * ENTRY_SIZE;
        let left = read_i32(view, e)?;
        let top = read_i32(view, e + 4)?;
        let right = read_i32(view, e + 8)?;
        let bottom = read_i32(view, e + 12)?;
        let w = read_u32(view, e + 16)?;
        let h = read_u32(view, e + 20)?;
        let offset = read_u32(view, e + 24)? as usize;
        let bytes = read_u32(view, e + 28)? as usize;
        if w == 0 || h == 0 || right - left != w as i32 || bottom - top != h as i32 {
            return None;
        }
        if left < origin_x || top < origin_y || right > origin_x + virtual_w || bottom > origin_y + virtual_h {
            return None;
        }
        if bytes != w.checked_mul(h)?.checked_mul(4)? as usize || offset < PIXEL_START || offset.checked_add(bytes)? > view.len() {
            return None;
        }
        if ranges.iter().any(|(a, b)| offset < *b && *a < offset + bytes) {
            return None;
        }
        ranges.push((offset, offset + bytes));
        out.push((
            windows::Win32::Foundation::RECT { left, top, right, bottom },
            view[offset..offset + bytes].to_vec(),
            w,
            h,
        ));
    }
    Some(out)
}

/// Fusiona fotogramas HDR (rectángulos en coordenadas del escritorio
/// virtual) sobre `dst`, que ya contiene el `BitBlt`. Las zonas sin
/// fotograma HDR quedan intactas.
pub fn merge_frames(
    frames: &[HdrFrame],
    dst: &mut [u8],
    dst_w: i32,
    dst_h: i32,
    origin_x: i32,
    origin_y: i32,
) {
    for (rect, buf, w, h) in frames {
        let dx = rect.left - origin_x;
        let dy = rect.top - origin_y;
        for y in 0..*h as i32 {
            let (sy, dy_) = (y as usize, dy + y);
            if dy_ < 0 || dy_ >= dst_h {
                continue;
            }
            for x in 0..*w as i32 {
                let dx_ = dx + x;
                if dx_ < 0 || dx_ >= dst_w {
                    continue;
                }
                let s = (sy * *w as usize + x as usize) * 4;
                let d = (dy_ as usize * dst_w as usize + dx_ as usize) * 4;
                dst[d..d + 4].copy_from_slice(&buf[s..s + 4]);
            }
        }
    }
}

/// Auxiliar en marcha en el lado del padre.
pub struct HdrHelper {
    process: HANDLE,
    thread: HANDLE,
    job: HANDLE,
    mapping: HANDLE,
    view_addr: usize,
    view_len: usize,
    generation: u32,
    virtual_w: i32,
    virtual_h: i32,
    origin_x: i32,
    origin_y: i32,
    /// Proceso ya terminado y reenviado: el `Drop` solo cierra handles.
    done: bool,
}

impl HdrHelper {
    pub fn launch() -> Option<Self> {
        Self::launch_with_mode(std::env::current_exe().ok()?, "normal")
    }

    pub fn launch_with_mode(exe: PathBuf, mode: &str) -> Option<Self> {
        unsafe { Self::launch_from_exe(&exe, mode) }
    }

    unsafe fn launch_from_exe(exe: &Path, mode: &str) -> Option<Self> {
        let (origin_x, origin_y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (virtual_w, virtual_h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
        if virtual_w <= 0 || virtual_h <= 0 {
            return fail();
        }
        let total = PIXEL_START.checked_add((virtual_w as usize).checked_mul(virtual_h as usize)?.checked_mul(4)?)?;
        // El handle debe ser heredable para que la lista de atributos
        // lo pase al hijo; la lista acota la herencia a este único
        // handle aunque `bInheritHandles` sea verdadero.
        let mut inherit_attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: windows::Win32::Foundation::BOOL(1),
        };
        LAST_LAUNCH_STAGE.store(1, Ordering::Relaxed);
        let mapping = match CreateFileMappingW(
            HANDLE::default(),
            Some(&mut inherit_attrs as *mut SECURITY_ATTRIBUTES as *const SECURITY_ATTRIBUTES),
            PAGE_READWRITE,
            0,
            total as u32,
            windows::core::PCWSTR::null(),
        ) {
            Ok(mapping) => mapping,
            Err(_) => return fail(),
        };
        LAST_LAUNCH_STAGE.store(2, Ordering::Relaxed);
        let mapped = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, 0);
        let view = mapped.Value as *mut u8;
        if view.is_null() {
            let _ = CloseHandle(mapping);
            return fail();
        }
        std::ptr::write_bytes(view, 0, total);
        let generation = next_generation();
        let header = unsafe { std::slice::from_raw_parts_mut(view, total) };
        write_u32(header, 0, MAGIC);
        write_u32(header, 4, VERSION);
        write_u32(header, 12, generation);
        write_u32(header, 8, STATUS_PENDING);

        let handle_value = mapping.0 as usize as u64;
        let command = format!(
            "\"{}\" {} {} {} {}",
            exe.display(),
            ARG,
            handle_value,
            generation,
            mode
        );
        let mut cmd: Vec<u16> = command.encode_utf16().collect();
        cmd.push(0);

        // Lista explícita de handles heredados: solo el mapeo.
        let mut attr_size: usize = 0;
        // La primera llamada, con lista nula, devuelve
        // ERROR_INSUFFICIENT_BUFFER y el tamaño necesario: es el
        // paso esperado para dimensionar el búfer.
        LAST_LAUNCH_STAGE.store(3, Ordering::Relaxed);
        let _ = InitializeProcThreadAttributeList(LPPROC_THREAD_ATTRIBUTE_LIST(std::ptr::null_mut()), 1, 0, &mut attr_size);
        if attr_size == 0 {
            let _ = UnmapViewOfFile(mapped);
            let _ = CloseHandle(mapping);
            return fail();
        }
        let mut attr_buf = vec![0u8; attr_size];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr() as *mut c_void);
        LAST_LAUNCH_STAGE.store(4, Ordering::Relaxed);
        if InitializeProcThreadAttributeList(list, 1, 0, &mut attr_size).is_err() {
            let _ = UnmapViewOfFile(mapped);
            let _ = CloseHandle(mapping);
            return fail();
        }
        let mut handles = [mapping];
        LAST_LAUNCH_STAGE.store(5, Ordering::Relaxed);
        let ok = UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            Some(handles.as_mut_ptr() as *mut c_void),
            std::mem::size_of::<HANDLE>(),
            None,
            None,
        );
        if ok.is_err() {
            DeleteProcThreadAttributeList(list);
            let _ = UnmapViewOfFile(mapped);
            let _ = CloseHandle(mapping);
            return fail();
        }
        let mut startup: STARTUPINFOEXW = std::mem::zeroed();
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = list;
        let mut pi = PROCESS_INFORMATION::default();
        LAST_LAUNCH_STAGE.store(6, Ordering::Relaxed);
        let created = CreateProcessW(
            None,
            windows::core::PWSTR(cmd.as_mut_ptr()),
            None,
            None,
            true,
            CREATE_SUSPENDED | CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
            None,
            None,
            &startup.StartupInfo as *const _,
            &mut pi,
        );
        DeleteProcThreadAttributeList(list);
        if created.is_err() {
            let _ = UnmapViewOfFile(mapped);
            let _ = CloseHandle(mapping);
            return fail();
        }
        // Job con cierre al cerrar el padre, antes de reanudar.
        let job = CreateJobObjectW(None, windows::core::PCWSTR::null()).unwrap_or_default();
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let assigned = if !job.0.is_null() {
            LAST_LAUNCH_STAGE.store(7, Ordering::Relaxed);
            let info_ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &mut info as *mut _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .is_ok();
            LAST_LAUNCH_STAGE.store(8, Ordering::Relaxed);
            info_ok && AssignProcessToJobObject(job, pi.hProcess).is_ok()
        } else {
            false
        };
        if !assigned {
            let error = unsafe { GetLastError() }.0;
            let _ = TerminateProcess(pi.hProcess, 1);
            let _ = WaitForSingleObject(pi.hProcess, 5000);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
            if !job.0.is_null() {
                let _ = CloseHandle(job);
            }
            let _ = UnmapViewOfFile(mapped);
            let _ = CloseHandle(mapping);
            LAST_LAUNCH_ERROR.store(error, Ordering::Relaxed);
            return None;
        }
        if ResumeThread(pi.hThread) == u32::MAX {
            let _ = TerminateProcess(pi.hProcess, 1);
        }
        Some(Self {
            process: pi.hProcess,
            thread: pi.hThread,
            job,
            mapping,
            view_addr: view as usize,
            view_len: total,
            generation,
            virtual_w,
            virtual_h,
            origin_x,
            origin_y,
            done: false,
        })
    }

    fn view_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.view_addr as *const u8, self.view_len) }
    }

    /// Fotogramas listos sin esperar al proceso.
    pub fn is_ready(&self) -> bool {
        status_of(self.view_slice()) == STATUS_READY
    }

    /// Revisa el resultado sin bloquear: `Some(Some(frames))` si ya
    /// está validado, `Some(None)` si el proceso terminó sin éxito y
    /// `None` si sigue pendiente.
    pub fn poll(&mut self) -> Option<Option<Vec<HdrFrame>>> {
        if self.is_ready() {
            return Some(validate_frames(self.view_slice(), self.generation, self.virtual_w, self.virtual_h, self.origin_x, self.origin_y));
        }
        unsafe {
            if WaitForSingleObject(self.process, 0) == WAIT_OBJECT_0 {
                self.done = true;
                return Some(None);
            }
        }
        None
    }

    /// Espera como máximo `timeout` y devuelve los fotogramas si el
    /// proceso terminó y la vista valida; en caso contrario `None`
    /// (incluye cuelgues: el `Drop` terminará el proceso). Solo lo
    /// usa el punto de prueba `hdr-probe`.
    #[cfg(feature = "hdr-probe")]
    pub fn wait_collect(&mut self, timeout: Duration) -> Option<Vec<HdrFrame>> {
        unsafe {
            let ms = timeout.as_millis().min(u128::from(u32::MAX)) as u32;
            let code = WaitForSingleObject(self.process, ms);
            if code != WAIT_OBJECT_0 {
                return None;
            }
        }
        self.done = true;
        validate_frames(self.view_slice(), self.generation, self.virtual_w, self.virtual_h, self.origin_x, self.origin_y)
    }

    /// Termina el auxiliar sin esperar a que lo haga solo.
    pub fn terminate(&mut self) {
        if !self.done {
            unsafe {
                let _ = TerminateProcess(self.process, 1);
                let _ = WaitForSingleObject(self.process, 2000);
            }
            self.done = true;
        }
    }
}

impl Drop for HdrHelper {
    fn drop(&mut self) {
        self.terminate();
        unsafe {
            let _ = CloseHandle(self.thread);
            let _ = CloseHandle(self.process);
            if !self.job.0.is_null() {
                let _ = CloseHandle(self.job);
            }
            let _ = UnmapViewOfFile(windows::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS { Value: self.view_addr as *mut c_void });
            let _ = CloseHandle(self.mapping);
        }
    }
}

/// Entrada del auxiliar: `args` son los argumentos tras `--hdr-helper`.
/// Devuelve el código de salida del proceso.
pub fn run_helper(args: &[String]) -> i32 {
    let Some(handle_value) = args.first().and_then(|v| v.parse::<u64>().ok()) else {
        return 2;
    };
    let Some(generation) = args.get(1).and_then(|v| v.parse::<u32>().ok()) else {
        return 2;
    };
    let mode = args.get(2).map(String::as_str).unwrap_or("normal");
    if mode == "hang" {
        loop {
            unsafe {
                windows::Win32::System::Threading::Sleep(60_000);
            }
        }
    }
    let handle = HANDLE(handle_value as usize as *mut c_void);
    // La longitud del mapeo no viaja en la cabecera: el padre la
    // fijó como la cota superior del escritorio virtual, así que el
    // hijo vuelve a mapear con ese mismo tamaño.
    let virtual_w = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let virtual_h = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    let total = PIXEL_START + (virtual_w.max(0) as usize) * (virtual_h.max(0) as usize) * 4;
    let mapped = unsafe { MapViewOfFile(handle, FILE_MAP_WRITE, 0, 0, total) };
    let view = mapped.Value as *mut u8;
    if view.is_null() {
        return 1;
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(view, total) };
    if mode == "badsize" {
        // Fotograma falso: un tamaño que no cuadra con `pixel_bytes`.
        let w = virtual_w.max(1) as u32;
        let h = virtual_h.max(1) as u32;
        write_i32(slice, HEADER_SIZE, 0);
        write_i32(slice, HEADER_SIZE + 4, 0);
        write_i32(slice, HEADER_SIZE + 8, w as i32);
        write_i32(slice, HEADER_SIZE + 12, h as i32);
        write_u32(slice, HEADER_SIZE + 16, w);
        write_u32(slice, HEADER_SIZE + 20, h);
        write_u32(slice, HEADER_SIZE + 24, PIXEL_START as u32);
        write_u32(slice, HEADER_SIZE + 28, (w as usize * h as usize * 4 + 4) as u32);
        write_u32(slice, 0, MAGIC);
        write_u32(slice, 4, VERSION);
        write_u32(slice, 12, generation);
        write_u32(slice, 16, 1);
        write_u32(slice, 8, STATUS_READY);
        unsafe { let _ = UnmapViewOfFile(mapped); }
        return 0;
    }
    let frames = crate::hdr::capture_hdr_frames();
    if frames.is_empty() {
        write_u32(slice, 0, MAGIC);
        write_u32(slice, 4, VERSION);
        write_u32(slice, 12, generation);
        write_u32(slice, 16, 0);
        write_u32(slice, 8, STATUS_FAILED);
        unsafe { let _ = UnmapViewOfFile(mapped); }
        return 1;
    }
    let mut offset = PIXEL_START;
    for (i, (rect, buf, w, h)) in frames.iter().enumerate() {
        if i >= MAX_FRAMES || offset.checked_add(buf.len()).is_none_or(|end| end > total) || buf.len() != (*w as usize) * (*h as usize) * 4 {
            write_u32(slice, 8, STATUS_FAILED);
            unsafe { let _ = UnmapViewOfFile(mapped); }
            return 1;
        }
        slice[offset..offset + buf.len()].copy_from_slice(buf);
        let e = HEADER_SIZE + i * ENTRY_SIZE;
        write_i32(slice, e, rect.left);
        write_i32(slice, e + 4, rect.top);
        write_i32(slice, e + 8, rect.right);
        write_i32(slice, e + 12, rect.bottom);
        write_u32(slice, e + 16, *w);
        write_u32(slice, e + 20, *h);
        write_u32(slice, e + 24, offset as u32);
        write_u32(slice, e + 28, buf.len() as u32);
        offset += buf.len();
    }
    // Cabecera al final, estado READY en último lugar.
    write_u32(slice, 0, MAGIC);
    write_u32(slice, 4, VERSION);
    write_u32(slice, 12, generation);
    write_u32(slice, 16, frames.len() as u32);
    write_u32(slice, 8, STATUS_READY);
    unsafe { let _ = UnmapViewOfFile(mapped); }
    0
}

#[cfg(feature = "hdr-probe")]
fn has_d3d11() -> Option<String> {
    unsafe {
        let process = windows::Win32::System::Threading::GetCurrentProcess();
        let mut modules: Vec<HMODULE> = Vec::with_capacity(64);
        let mut needed: u32 = 0;
        if EnumProcessModules(process, std::ptr::null_mut(), 0, &mut needed).is_err() || needed == 0 {
            return None;
        }
        modules.resize((needed / std::mem::size_of::<HMODULE>() as u32) as usize, HMODULE(std::ptr::null_mut()));
        if EnumProcessModules(process, modules.as_mut_ptr(), needed, &mut needed).is_err() {
            return None;
        }
        for module in &modules {
            if module.0.is_null() {
                continue;
            }
            let mut buf = [0u16; 512];
            let len = GetModuleFileNameW(*module, &mut buf) as usize;
            if len == 0 {
                continue;
            }
            let name = String::from_utf16_lossy(&buf[..len]).to_lowercase();
            if name.contains("d3d11") || name.contains("dxgi") {
                return Some(name);
            }
        }
        None
    }
}

/// Punto de prueba: lanza el auxiliar (modo `normal`, `hang`,
/// `badsize` o `nostart`), espera y reporta por consola sin tocar
/// la app real. Devuelve 0 si se pudo comprobar el resultado, 1
/// si no.
#[cfg(feature = "hdr-probe")]
pub fn run_probe(args: &[String]) -> i32 {
    unsafe {
        let _ = AllocConsole();
    }
    let mode = args.first().map(String::as_str).unwrap_or("normal");
    if mode == "nostart" {
        let bogus = std::env::temp_dir().join("lc-hdr-no-existe-1e.exe");
        let result = HdrHelper::launch_with_mode(bogus, "normal");
        let report = format!(
            "hdr-probe nostart: launch={} stage={} last_error={} (BitBlt would be used)\n",
            result.is_some(),
            LAST_LAUNCH_STAGE.load(Ordering::Relaxed),
            LAST_LAUNCH_ERROR.load(Ordering::Relaxed)
        );
        write_probe_report(&report);
        println!("{report}");
        return if result.is_none() { 0 } else { 1 };
    }
    let mut report = format!("hdr-probe mode={mode}\n");
    let t0 = Instant::now();
    let Some(mut helper) = HdrHelper::launch_with_mode(std::env::current_exe().unwrap_or_else(|_| PathBuf::from("localcompanion.exe")), mode) else {
        report.push_str(&format!("hdr-probe launch: failed (BitBlt would be used); stage={} last_error={}\n", LAST_LAUNCH_STAGE.load(Ordering::Relaxed), LAST_LAUNCH_ERROR.load(Ordering::Relaxed)));
        write_probe_report(&report);
        println!("{report}");
        return 1;
    };
    let frames = helper.wait_collect(Duration::from_secs(10));
    let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
    match frames {
        Some(frames) => {
            report.push_str(&format!("hdr-probe: {} frame(s) in {elapsed:.1} ms; d3d11/dxgi in parent={}\n", frames.len(), has_d3d11().unwrap_or_else(|| "none".to_string())));
            for (rect, buf, w, h) in &frames {
                report.push_str(&format!("  rect=({},{},{},{}) {}x{} {} bytes\n", rect.left, rect.top, rect.right, rect.bottom, w, h, buf.len()));
            }
        }
        None => report.push_str(&format!("hdr-probe: no valid frames in {elapsed:.1} ms (BitBlt would be used); d3d11/dxgi in parent={}\n", has_d3d11().unwrap_or_else(|| "none".to_string()))),
    }
    write_probe_report(&report);
    println!("{report}");
    0
}

#[cfg(feature = "hdr-probe")]
fn write_probe_report(report: &str) {
    let path = std::env::var_os("LOCALCOMPANION_PROBE_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("lc-hdr-probe.txt"));
    let _ = std::fs::write(path, report);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_view(generation: u32, status: u32) -> Vec<u8> {
        let mut v = vec![0u8; PIXEL_START + 16];
        write_u32(&mut v, 0, MAGIC);
        write_u32(&mut v, 4, VERSION);
        write_u32(&mut v, 8, status);
        write_u32(&mut v, 12, generation);
        write_u32(&mut v, 16, 1);
        // Un fotograma 2x2 en (0,0).
        write_i32(&mut v, HEADER_SIZE, 0);
        write_i32(&mut v, HEADER_SIZE + 4, 0);
        write_i32(&mut v, HEADER_SIZE + 8, 2);
        write_i32(&mut v, HEADER_SIZE + 12, 2);
        write_u32(&mut v, HEADER_SIZE + 16, 2);
        write_u32(&mut v, HEADER_SIZE + 20, 2);
        write_u32(&mut v, HEADER_SIZE + 24, PIXEL_START as u32);
        write_u32(&mut v, HEADER_SIZE + 28, 16);
        v[PIXEL_START..PIXEL_START + 16].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
        v
    }

    #[test]
    fn valida_un_fotograma_bueno() {
        let v = fake_view(7, STATUS_READY);
        let frames = validate_frames(&v, 7, 1920, 1080, 0, 0).expect("válido");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].2, 2);
        assert_eq!(frames[0].1, (1..=16).collect::<Vec<_>>());
    }

    #[test]
    fn rechaza_generacion_estado_y_tamano_falsos() {
        let v = fake_view(7, STATUS_READY);
        assert!(validate_frames(&v, 8, 1920, 1080, 0, 0).is_none());
        assert!(validate_frames(&fake_view(7, STATUS_PENDING), 7, 1920, 1080, 0, 0).is_none());
        let mut bad = fake_view(7, STATUS_READY);
        write_u32(&mut bad, HEADER_SIZE + 28, 12);
        assert!(validate_frames(&bad, 7, 1920, 1080, 0, 0).is_none());
        let mut bad = fake_view(7, STATUS_READY);
        write_u32(&mut bad, HEADER_SIZE + 24, PIXEL_START as u32 - 4);
        assert!(validate_frames(&bad, 7, 1920, 1080, 0, 0).is_none());
    }

    #[test]
    fn fusiona_solo_la_zona_del_fotograma() {
        let mut dst = vec![0u8; 4 * 2 * 4];
        let frames = vec![(
            windows::Win32::Foundation::RECT { left: 1, top: 0, right: 3, bottom: 2 },
            (0..16u8).collect::<Vec<_>>(),
            2,
            2,
        )];
        merge_frames(&frames, &mut dst, 4, 2, 0, 0);
        assert_eq!(&dst[4..8], &[0, 1, 2, 3]);
        assert_eq!(&dst[0..4], &[0, 0, 0, 0]);
        assert_eq!(&dst[(4 + 1) * 4..(4 + 1) * 4 + 4], &[8, 9, 10, 11]);
    }
}
