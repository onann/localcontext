use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Memory::*, Threading::*},
        UI::{HiDpi::GetDpiForSystem, WindowsAndMessaging::*},
    },
};

pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_CAPTURE: u32 = WM_APP + 2;
pub const WM_APP_SHOT: u32 = WM_APP + 3;
pub const WM_APP_EVENT: u32 = WM_APP + 4;
pub const WM_APP_CONFIG: u32 = WM_APP + 5;
pub const WM_APP_MODELS: u32 = WM_APP + 6;
pub const WM_APP_VISION: u32 = WM_APP + 7;
pub const WM_APP_CAPTURE_RESULT: u32 = WM_APP + 9;
/// Lectura de texto de la vista «Seleccionar texto» (LPARAM: `Box<(usize, TextEvent)>`).
pub const WM_APP_TEXT_EVENT: u32 = WM_APP + 10;
/// OCR de fondo de la vista de texto (LPARAM: `Box<(usize, Result<String, String>)>`).
pub const WM_APP_TEXT_OCR: u32 = WM_APP + 11;
/// Sonda de visión de la vista de texto (LPARAM: `Box<(usize, Option<bool>)>`).
pub const WM_APP_TEXT_VISION: u32 = WM_APP + 12;
/// Historial cargado en segundo plano (LPARAM: `Box<(usize, Vec<crate::find::Doc>)>`).
pub const WM_APP_FIND: u32 = WM_APP + 13;

// COLORREF es 0x00BBGGRR.
pub const BG: COLORREF = COLORREF(0x201c1b);
pub const PANEL: COLORREF = COLORREF(0x302a29);
pub const MUTED: COLORREF = COLORREF(0xa59b9a);
pub const FG: COLORREF = COLORREF(0xece8e8);
/// Azul #4f7cff en COLORREF (0x00BBGGRR: BB=ff, GG=7c, RR=4f).
pub const ACCENT: COLORREF = COLORREF(0xff7c4f);

pub fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).unwrap_or_default().into() }
}

/// UTF-16 terminado en nulo.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn scale(v: i32, dpi: u32) -> i32 {
    v * dpi as i32 / 96
}

pub fn system_dpi() -> u32 {
    unsafe { GetDpiForSystem() }
}

pub fn make_font(px: i32, dpi: u32, semibold: bool) -> HFONT {
    unsafe {
        CreateFontW(-scale(px, dpi), 0, 0, 0, if semibold { 600 } else { 400 }, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe UI"))
    }
}

pub fn bitmap_info(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    }
}

pub fn window_text(h: HWND) -> String {
    unsafe {
        let mut b = vec![0u16; GetWindowTextLengthW(h) as usize + 1];
        let n = GetWindowTextW(h, &mut b) as usize;
        String::from_utf16_lossy(&b[..n])
    }
}

pub fn set_text(h: HWND, s: &str) {
    unsafe {
        let _ = SetWindowTextW(h, PCWSTR(wide(s).as_ptr()));
    }
}

pub fn send(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(h, msg, WPARAM(w), LPARAM(l)).0 }
}

/// Envía `value` en un `Box` como `LPARAM` de `msg`: el receptor lo
/// recupera con `take_box`. Si `PostMessageW` falla, el `Box` se libera
/// aquí mismo, sin que nadie lo reciba.
pub fn post_box<T>(hwnd: HWND, msg: u32, value: T) -> bool {
    let p = Box::into_raw(Box::new(value));
    unsafe {
        if PostMessageW(hwnd, msg, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
            false
        } else {
            true
        }
    }
}

/// Recupera el `Box<T>` que `post_box` envió como `LPARAM`.
pub unsafe fn take_box<T>(lp: LPARAM) -> T {
    *Box::from_raw(lp.0 as *mut T)
}

/// Devuelve al sistema las páginas que ya no se usan. Solo al cancelar la
/// captura sin restaurar el chat, al destruir su ventana o con un
/// temporizador de ~2 s tras ocultarla (si sigue oculta, sin respuesta en
/// curso ni selector abierto): nunca en bucle ni con la ventana visible.
pub fn trim_working_set() {
    unsafe {
        if let Ok(heap) = GetProcessHeap() {
            let _ = HeapCompact(heap, HEAP_FLAGS(0));
        }
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Identificador del recurso de icono (`MAKEINTRESOURCE(1)`): el grupo
/// de iconos se incrusta con id 1 en `build.rs`.
const ICON_ID: usize = 1;

pub fn icon(size: i32) -> HICON {
    // Una carga por tamaño: LoadImageW crea objetos GDI y Windows no los
    // libera al destruir la ventana que lleva el icono; reutilizar el
    // tamaño equivocado además saldría borroso.
    thread_local! {
        static CACHED: std::cell::RefCell<std::collections::HashMap<i32, HICON>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    if let Some(h) = CACHED.with_borrow(|c| c.get(&size).copied()) {
        return h;
    }
    let h = unsafe {
        // El 1 es el identificador del recurso, no una dirección:
        // `without_provenance` lo deja como entero crudo sin la
        // alineación que impondría `dangling::<u16>()` (2).
        LoadImageW(instance(), PCWSTR(std::ptr::without_provenance(ICON_ID)), IMAGE_ICON, size, size, LR_DEFAULTCOLOR)
            .map(|h| HICON(h.0))
            .unwrap_or_default()
    };
    CACHED.with_borrow_mut(|c| c.insert(size, h));
    h
}

/// ¿Ejecutó el hijo al menos un test? El harness sale con éxito
/// también cuando `--exact` no casa con nada (`0 passed`), así que
/// sin mirar el resumen un renombre del test pasaría en vacío. Se
/// toma el último `test result:` de stdout/stderr combinados.
#[cfg(test)]
pub(crate) fn child_ran_tests(stdout: &str, stderr: &str) -> bool {
    let mut passed: Option<usize> = None;
    for line in stdout.lines().chain(stderr.lines()) {
        if let Some(rest) = line.strip_prefix("test result:") {
            let toks: Vec<&str> = rest.split_whitespace().collect();
            for pair in toks.windows(2) {
                if pair[1] == "passed;" || pair[1] == "passed" {
                    if let Ok(v) = pair[0].parse::<usize>() {
                        passed = Some(v);
                    }
                }
            }
        }
    }
    passed.is_some_and(|n| n > 0)
}

/// En la batería, otros tests en paralelo abren y cierran handles
/// del mismo proceso y contaminan el conteo. Por eso el test se
/// relanza como proceso hijo con solo este test: ahí el conteo es
/// de la operación medida. Devuelve `true` si ya se ejecutó en el
/// hijo (y este test puede volver); en el hijo, marcado por la
/// variable, devuelve `false` y corre el cuerpo sin relanzar. Un
/// fallo del hijo es un fallo aquí, con su salida, y no se sube el
/// tope ni se quitan iteraciones.
#[cfg(test)]
pub(crate) fn relaunch_alone(test_name: &str) -> bool {
    if std::env::var_os("LC_HANDLE_TEST_CHILD").is_some() {
        return false;
    }
    let out = std::process::Command::new(std::env::current_exe().expect("binario de tests"))
        .arg("--exact")
        .arg(test_name)
        .arg("--nocapture")
        .env("LC_HANDLE_TEST_CHILD", "1")
        .output()
        .expect("relanzar el test de handles en un proceso hijo");
    if !out.status.success() {
        panic!(
            "el test de handles falló en el proceso aislado ({}):\n--- stdout ---\n{}\n--- stderr ---\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    if !child_ran_tests(&String::from_utf8_lossy(&out.stdout), &String::from_utf8_lossy(&out.stderr)) {
        panic!(
            "el test de handles no ejecutó ningún test en el proceso aislado (¿renombrado?)\n--- stdout ---\n{}\n--- stderr ---\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    eprintln!("{}", String::from_utf8_lossy(&out.stderr));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hijo_sin_tests_no_cuenta_como_ejecutado() {
        assert!(child_ran_tests("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 358 filtered out", ""));
        assert!(!child_ran_tests("test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 359 filtered out", ""));
        assert!(!child_ran_tests("", ""));
        assert!(child_ran_tests("", "test result: ok. 2 passed; 0 failed"));
        // Sin resumen no hay evidencia de que se haya ejecutado nada.
        assert!(!child_ran_tests("running 1 test\ntest x ... ok\n", ""));
    }

    #[test]
    fn icono_usa_el_identificador_1() {
        // Sin provenance: el entero crudo debe valer 1 (el id del
        // recurso), no 2 como daría `dangling::<u16>()`.
        assert_eq!(ICON_ID, 1);
        assert_eq!(std::ptr::without_provenance::<u16>(ICON_ID) as usize, 1);
        // Si el ejecutable lleva el grupo de iconos, la carga debe
        // devolver un icono real, no el valor por defecto.
        let present = unsafe { !windows::Win32::System::LibraryLoader::FindResourceW(instance(), PCWSTR(std::ptr::without_provenance(ICON_ID)), RT_GROUP_ICON).0.is_null() };
        if present {
            assert!(!icon(32).0.is_null(), "el recurso de icono está pero LoadImageW no lo carga");
        }
    }
}
