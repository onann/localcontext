#![cfg_attr(not(test), windows_subsystem = "windows")]

mod chat;
mod config;
#[cfg(test)]
mod eval;
mod harness;
mod history;
mod hotkey;
mod image;
mod language;
mod links;
mod llm;
mod markdown;
mod ocr;
mod overlay;
mod search;
mod settings;
mod trace;
mod util;

use config::Config;
use std::cell::Cell;
use util::*;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        System::{Registry::*, Threading::CreateMutexW, Time::*},
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};

const CLASS: PCWSTR = w!("LocalCompanionMain");
const TIMER_PURGE: usize = 1;
const TIMER_CAPTURE: usize = 2;
const ID_CAPTURE: usize = 1;
const ID_SETTINGS: usize = 2;
const ID_AUTOSTART: usize = 3;
const ID_CLEAR: usize = 4;
const ID_EXIT: usize = 5;
const ID_HISTORY: usize = 100;
const MAX_HISTORY: usize = 25;
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

thread_local! {
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    /// La conversación estaba a la vista al empezar a capturar: se restaura si se cancela.
    static CHAT_WAS_VISIBLE: Cell<bool> = const { Cell::new(false) };
    /// Icono de la bandeja, cargado una sola vez y reutilizado en cada TaskbarCreated.
    static TRAY_ICON: Cell<HICON> = const { Cell::new(HICON(std::ptr::null_mut())) };
}

fn main() {
    unsafe {
        // Con datos aparte (pruebas) puede convivir con la instancia normal.
        let test = std::env::var_os("LOCALCOMPANION_DATA").is_some();
        let title = if test { w!("LocalCompanion-test") } else { w!("LocalCompanion") };
        let _mutex = CreateMutexW(None, false, title);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Abrir la app otra vez equivale a pedir una captura.
            if let Ok(h) = FindWindowW(CLASS, title) {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(h, WM_APP_CAPTURE, WPARAM(0), LPARAM(0));
            }
            return;
        }
        history::purge();

        let register = |name: PCWSTR, proc: WNDPROC, brush: isize| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: proc,
                hInstance: instance(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(brush as *mut _),
                lpszClassName: name,
                ..Default::default()
            })
        };
        register(CLASS, Some(wndproc), 0);
        register(overlay::CLASS, Some(overlay::wndproc), 0);
        register(chat::CLASS, Some(chat::wndproc), 0);
        register(settings::CLASS, Some(settings::wndproc), 6);

        // Ventana normal oculta (no message-only) para recibir el aviso TaskbarCreated.
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, title, WS_POPUP, 0, 0, 0, 0, None, None, instance(), None) else {
            return;
        };
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        add_tray(hwnd);
        register_hotkey(hwnd);
        SetTimer(hwnd, TIMER_PURGE, 3_600_000, None);
        if Config::load().model.is_empty() {
            settings::open(hwnd);
        }

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let s = settings::window();
            if !s.is_invalid() && IsDialogMessageW(s, &m).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() }
}

fn copy_to(dst: &mut [u16], s: &str) {
    let max = dst.len() - 1;
    for (d, c) in dst[..max].iter_mut().zip(s.encode_utf16()) {
        *d = c;
    }
}

unsafe fn add_tray(hwnd: HWND) {
    let mut d = tray_data(hwnd);
    d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    d.uCallbackMessage = WM_APP_TRAY;
    let mut hicon = TRAY_ICON.get();
    if hicon.0.is_null() {
        hicon = icon(GetSystemMetrics(SM_CXSMICON));
        if !hicon.0.is_null() {
            TRAY_ICON.set(hicon);
        }
    }
    d.hIcon = hicon;
    copy_to(&mut d.szTip, "LocalCompanion: pulsa para seleccionar una zona");
    let _ = Shell_NotifyIconW(NIM_ADD, &d);
}

unsafe fn notify(hwnd: HWND, text: &str) {
    let mut d = tray_data(hwnd);
    d.uFlags = NIF_INFO;
    d.dwInfoFlags = NIIF_WARNING;
    copy_to(&mut d.szInfoTitle, "LocalCompanion");
    copy_to(&mut d.szInfo, text);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
}

unsafe fn register_hotkey(hwnd: HWND) {
    let _ = UnregisterHotKey(hwnd, 1);
    let hk = Config::load().hotkey;
    if hk.is_empty() {
        return;
    }
    let ok = hotkey::parse(&hk).is_some_and(|(m, k)| RegisterHotKey(hwnd, 1, m, k).is_ok());
    if !ok {
        notify(hwnd, &format!("El atajo {hk} no es válido o lo usa otra aplicación. Cámbialo en Ajustes."));
    }
}

unsafe fn capture(hwnd: HWND) {
    // Si la conversación ya está oculta por una captura en curso, conserva lo anotado.
    if chat::is_visible() {
        CHAT_WAS_VISIBLE.set(true);
        chat::show(false);
    }
    overlay::open(hwnd);
}

fn autostart_enabled() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, w!("LocalCompanion"), RRF_RT_REG_SZ, None, None, None).is_ok() }
}

unsafe fn toggle_autostart() {
    if autostart_enabled() {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("LocalCompanion"));
    } else if let Ok(exe) = std::env::current_exe() {
        let v = wide(&format!("\"{}\"", exe.display()));
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("LocalCompanion"), REG_SZ.0, Some(v.as_ptr() as _), (v.len() * 2) as u32);
    }
}

/// "28/12 19:40" en hora local.
fn local_time(unix: u64) -> String {
    let t = (unix + 11_644_473_600) * 10_000_000;
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let (mut utc, mut l) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&ft, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut l);
    }
    format!("{:02}/{:02} {:02}:{:02}", l.wDay, l.wMonth, l.wHour, l.wMinute)
}

unsafe fn menu(hwnd: HWND) {
    history::purge();
    let mut convs = history::list();
    convs.truncate(MAX_HISTORY);
    let (Ok(m), Ok(sub)) = (CreatePopupMenu(), CreatePopupMenu()) else { return };
    let add = |menu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: &str| {
        let _ = AppendMenuW(menu, flags, id, PCWSTR(wide(text).as_ptr()));
    };
    add(m, MF_STRING, ID_CAPTURE, "Seleccionar zona");
    let _ = SetMenuDefaultItem(m, ID_CAPTURE as u32, 0);
    for (i, c) in convs.iter().enumerate() {
        add(sub, MF_STRING, ID_HISTORY + i, &format!("{}\t{}", c.title().replace('&', "&&"), local_time(c.updated)));
    }
    if convs.is_empty() {
        add(sub, MF_STRING | MF_GRAYED, 0, "Sin conversaciones en los últimos 7 días");
    } else {
        add(sub, MF_SEPARATOR, 0, "");
        add(sub, MF_STRING, ID_CLEAR, "Borrar historial…");
    }
    add(m, MF_POPUP, sub.0 as usize, "Historial");
    add(m, MF_SEPARATOR, 0, "");
    add(m, MF_STRING, ID_SETTINGS, "Ajustes…");
    add(m, if autostart_enabled() { MF_CHECKED } else { MF_STRING }, ID_AUTOSTART, "Iniciar con Windows");
    add(m, MF_SEPARATOR, 0, "");
    add(m, MF_STRING, ID_EXIT, "Salir");

    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    // Necesario para que el menú se cierre al pulsar fuera.
    let _ = SetForegroundWindow(hwnd);
    let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, hwnd, None).0 as usize;
    let _ = DestroyMenu(m);
    match id {
        // Da tiempo a que el menú termine de desvanecerse y no salga en la captura.
        ID_CAPTURE => {
            SetTimer(hwnd, TIMER_CAPTURE, 200, None);
        }
        ID_SETTINGS => settings::open(hwnd),
        ID_AUTOSTART => toggle_autostart(),
        ID_CLEAR => {
            let q = w!("¿Borrar todas las conversaciones guardadas y sus capturas?");
            if MessageBoxW(hwnd, q, w!("LocalCompanion"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES {
                chat::forget();
                history::clear();
                trace::clear();
            }
        }
        ID_EXIT => {
            let _ = DestroyWindow(hwnd);
        }
        _ if id >= ID_HISTORY => {
            if let Some(c) = convs.into_iter().nth(id - ID_HISTORY) {
                chat::resume(hwnd, c);
            }
        }
        _ => {}
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_APP_TRAY => {
                match lp.0 as u32 {
                    WM_LBUTTONUP => capture(hwnd),
                    WM_RBUTTONUP => menu(hwnd),
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_HOTKEY | WM_APP_CAPTURE => {
                capture(hwnd);
                return LRESULT(0);
            }
            WM_APP_SHOT => {
                let restore = CHAT_WAS_VISIBLE.replace(false);
                if lp.0 != 0 {
                    let (img, rect) = *Box::from_raw(lp.0 as *mut (image::Image, RECT));
                    chat::start(hwnd, img, rect);
                } else if restore {
                    chat::show(true);
                } else {
                    // Cancelada y sin chat que restaurar: aquí sí se
                    // devuelve el working set, una sola vez.
                    trim_working_set();
                }
                return LRESULT(0);
            }
            WM_APP_CONFIG => {
                register_hotkey(hwnd);
                chat::config_changed();
                return LRESULT(0);
            }
            WM_TIMER => {
                match wp.0 {
                    TIMER_PURGE => history::purge(),
                    TIMER_CAPTURE => {
                        let _ = KillTimer(hwnd, TIMER_CAPTURE);
                        capture(hwnd);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                let _ = Shell_NotifyIconW(NIM_DELETE, &tray_data(hwnd));
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ if msg != 0 && msg == TASKBAR_CREATED.get() => add_tray(hwnd),
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}
