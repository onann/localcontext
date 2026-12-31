#![cfg_attr(not(test), windows_subsystem = "windows")]

mod capture_io;
mod chat;
mod chat_windows;
mod config;
mod diag;
#[cfg(test)]
mod eval;
mod find;
mod find_window;
mod harness;
mod hdr;
#[cfg(feature = "hdr-probe")]
mod hdr_probe;
mod hdr_helper;
mod history;
mod hotkey;
mod i18n;
mod image;
mod language;
mod links;
mod llm;
mod markdown;
mod menu;
mod monitors;
mod ocr;
mod overlay;
mod search;
mod settings;
mod theme;
mod text_view;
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
        UI::{Controls::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};

const CLASS: PCWSTR = w!("LocalCompanionMain");
const TIMER_PURGE: usize = 1;
const TIMER_CAPTURE: usize = 2;
const MAX_HISTORY: usize = 25;
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

thread_local! {
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    static TRAY_ICON: Cell<HICON> = const { Cell::new(HICON(std::ptr::null_mut())) };
    static PENDING_FULLSCREEN: std::cell::RefCell<Option<monitors::FullscreenChoice>> = const { std::cell::RefCell::new(None) };
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pos) = args.iter().position(|a| a == hdr_helper::ARG) {
        std::process::exit(hdr_helper::run_helper(&args[pos + 1..]));
    }
    #[cfg(feature = "hdr-probe")]
    if let Some(pos) = args.iter().position(|a| a == hdr_helper::PROBE_ARG) {
        std::process::exit(hdr_helper::run_probe(&args[pos + 1..]));
    }
    unsafe {
        let test = std::env::var_os("LOCALCOMPANION_DATA").is_some();
        let title = if test { w!("LocalCompanion-test") } else { w!("LocalCompanion") };
        let _mutex = CreateMutexW(None, false, title);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(h) = FindWindowW(CLASS, title) {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(h, WM_APP_CAPTURE, WPARAM(0), LPARAM(0));
            }
            return;
        }
        history::purge();
        i18n::set_from_config_value(&Config::load().ui_language);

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
        register(settings::CLASS, Some(settings::wndproc), 0);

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
    copy_to(&mut d.szTip, crate::i18n::t_current(crate::i18n::Key::TrayTip));
    let _ = Shell_NotifyIconW(NIM_ADD, &d);
}

unsafe fn update_tray_tip(hwnd: HWND) {
    let mut d = tray_data(hwnd);
    d.uFlags = NIF_TIP;
    copy_to(&mut d.szTip, crate::i18n::t_current(crate::i18n::Key::TrayTip));
    let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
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
        notify(hwnd, &crate::i18n::t_current(crate::i18n::Key::HotkeyInvalid).replace("{hk}", &hk));
    }
}

unsafe fn capture(hwnd: HWND) {
    if menu::is_open() {
        let _ = menu::end_for_capture();
        return;
    }
    if !chat::can_open_new() {
        notify(hwnd, crate::i18n::t_current(crate::i18n::Key::MaxWindows));
        return;
    }
    chat::hide_for_capture();
    overlay::open(hwnd);
}

fn clear_pending_fullscreen() {
    PENDING_FULLSCREEN.with_borrow_mut(|p| *p = None);
}

/// Captura de pantalla completa: valida el rectángulo guardado contra la
/// enumeración actual y solo entonces oculta las ventanas y abre el overlay.
unsafe fn capture_fullscreen(hwnd: HWND, choice: monitors::FullscreenChoice) {
    // Si el atajo abrió ya la selección de zona durante los 200 ms, no
    // se vuelve a ocultar ni se abre otro overlay: la captura pendiente
    // se consume y se descarta.
    if overlay::is_open() {
        return;
    }
    if !chat::can_open_new() {
        notify(hwnd, crate::i18n::t_current(crate::i18n::Key::MaxWindows));
        return;
    }
    match choice {
        monitors::FullscreenChoice::Monitor(rect) => {
            if !monitors::rect_still_present(&monitors::enumerate_monitors(), &rect) {
                notify(hwnd, crate::i18n::t_current(crate::i18n::Key::MonitorGone));
                return;
            }
            chat::hide_for_capture();
            overlay::open_rect(hwnd, rect);
        }
        monitors::FullscreenChoice::All => {
            let rect = monitors::virtual_desktop_rect(&monitors::enumerate_monitors()).unwrap_or_else(monitors::virtual_desktop_now);
            if rect.right <= rect.left || rect.bottom <= rect.top {
                return;
            }
            chat::hide_for_capture();
            overlay::open_rect(hwnd, rect);
        }
    }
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

pub(crate) fn main_time(unix: u64) -> String {
    local_time(unix)
}

unsafe fn menu(hwnd: HWND) {
    history::purge();
    let mut convs = history::list();
    convs.truncate(MAX_HISTORY);
    let open_convs = chat::open_consultations();
    let cfg = Config::load();
    let id = menu::show(hwnd, &convs, &open_convs, autostart_enabled(), &cfg.hotkey);
    if let Some(choice) = menu::take_pending_fullscreen() {
        PENDING_FULLSCREEN.with_borrow_mut(|p| *p = Some(choice));
        SetTimer(hwnd, TIMER_CAPTURE, 200, None);
        return;
    }
    if menu::take_pending_capture() {
        SetTimer(hwnd, TIMER_CAPTURE, 200, None);
        return;
    }
    match id {
        menu::ID_CAPTURE => {
            SetTimer(hwnd, TIMER_CAPTURE, 200, None);
        }
        menu::ID_SETTINGS => settings::open(hwnd),
        menu::ID_FIND => find_window::open(hwnd),
        menu::ID_AUTOSTART => toggle_autostart(),
        menu::ID_CLEAR => {
            let q = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::ClearHistoryQuestion));
            if MessageBoxW(hwnd, PCWSTR(q.as_ptr()), w!("LocalCompanion"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES {
                // `forget` restaura lo ocultado para capturar; la búsqueda
                // se cierra después, ya visible, para no dejar nada en memoria.
                chat::forget();
                find_window::close();
                history::clear();
                trace::clear();
                crate::diag::clear();
            }
        }
        menu::ID_EXIT => {
            let _ = DestroyWindow(hwnd);
        }
        menu::ID_CLOSE_ALL => chat::close_all(),
        _ if id >= menu::ID_OPEN => {
            if let Some(c) = open_convs.into_iter().nth(id - menu::ID_OPEN) {
                chat::focus_conv(&c.id);
            }
        }
        _ if id >= menu::ID_HISTORY => {
            if let Some(c) = convs.into_iter().nth(id - menu::ID_HISTORY) {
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
                    WM_LBUTTONUP => {
                        if overlay::is_open() {
                            return LRESULT(0);
                        }
                        // Un clic izquierdo pide siempre zona: cancela una
                        // pantalla completa elegida en los 200 ms previos.
                        clear_pending_fullscreen();
                        let _ = SetForegroundWindow(hwnd);
                        SetTimer(hwnd, TIMER_CAPTURE, 200, None);
                    }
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
                if lp.0 != 0 {
                    let (img, rect, capture) = take_box::<(image::Image, RECT, image::CaptureInfo)>(lp);
                    if chat::start(hwnd, img, rect, capture) {
                        chat::restore_after_capture(true);
                        return LRESULT(0);
                    }
                    if !chat::restore_after_capture(false) {
                        trim_working_set();
                    }
                } else if !chat::restore_after_capture(false) {
                    trim_working_set();
                }
                return LRESULT(0);
            }
            WM_APP_CONFIG => {
                register_hotkey(hwnd);
                chat::config_changed();
                // Tras `chat::config_changed`: fija el idioma.
                find_window::config_changed();
                update_tray_tip(hwnd);
                return LRESULT(0);
            }
            WM_TIMER => {
                match wp.0 {
                    TIMER_PURGE => history::purge(),
                    TIMER_CAPTURE => {
                        let _ = KillTimer(hwnd, TIMER_CAPTURE);
                        if let Some(choice) = PENDING_FULLSCREEN.with_borrow_mut(|p| p.take()) {
                            capture_fullscreen(hwnd, choice);
                        } else {
                            capture(hwnd);
                        }
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_MEASUREITEM => {
                menu::measure_item(&mut *(lp.0 as *mut MEASUREITEMSTRUCT));
                return LRESULT(0);
            }
            WM_DRAWITEM => {
                menu::draw_item(&*(lp.0 as *const DRAWITEMSTRUCT));
                return LRESULT(1);
            }
            WM_MENUCHAR => {
                let r = menu::menu_char(wp, lp);
                if r.0 != 0 {
                    return r;
                }
            }
            WM_DESTROY => {
                find_window::close();
                chat::stop_all();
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
