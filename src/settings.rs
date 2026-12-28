use crate::{config::Config, hotkey, llm, util::*};
use std::cell::RefCell;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
};

pub const CLASS: PCWSTR = w!("LocalCompanionSettings");
const ID_RELOAD: usize = 20;

#[derive(Clone, Copy)]
struct Ui {
    hwnd: HWND,
    owner: HWND,
    endpoint: HWND,
    key: HWND,
    model: HWND,
    hotkey: HWND,
    vision: HWND,
    web_search: HWND,
    tavily_key: HWND,
    firecrawl_url: HWND,
    firecrawl_key: HWND,
    camofox_url: HWND,
    camofox_key: HWND,
    note: HWND,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn ui() -> Option<Ui> {
    UI.with_borrow(|u| *u)
}

pub fn window() -> HWND {
    ui().map(|u| u.hwnd).unwrap_or_default()
}

pub fn open(owner: HWND) {
    unsafe {
        if let Some(u) = ui() {
            let _ = SetForegroundWindow(u.hwnd);
            return;
        }
        let dpi = system_dpi();
        let s = |v| scale(v, dpi);
        let style = WS_CAPTION | WS_SYSMENU;
        let mut r = RECT { left: 0, top: 0, right: s(440), bottom: s(706) };
        let _ = AdjustWindowRect(&mut r, style, false);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let (x, y) = ((GetSystemMetrics(SM_CXSCREEN) - w) / 2, (GetSystemMetrics(SM_CYSCREEN) - h) / 2);
        let Ok(hwnd) = CreateWindowExW(WS_EX_CONTROLPARENT, CLASS, w!("Ajustes de LocalCompanion"), style, x, y, w, h, None, None, instance(), None) else {
            return;
        };
        send(hwnd, WM_SETICON, ICON_SMALL as usize, icon(s(16)).0 as isize);
        let font = make_font(13, GetDpiForWindow(hwnd), false);
        let child = |class: PCWSTR, text: &str, style: u32, ex: u32, id: usize, x: i32, y: i32, w: i32, h: i32| {
            let t = wide(text);
            let c = CreateWindowExW(WINDOW_EX_STYLE(ex), class, PCWSTR(t.as_ptr()), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), s(x), s(y), s(w), s(h), hwnd, HMENU(id as *mut _), instance(), None).unwrap_or_default();
            send(c, WM_SETFONT, font.0 as usize, 1);
            c
        };
        let cfg = Config::load();
        let (tab, edge, auto) = (WS_TABSTOP.0, WS_EX_CLIENTEDGE.0, ES_AUTOHSCROLL as u32);
        child(w!("STATIC"), "Endpoint (compatible con OpenAI, termina en /v1)", 0, 0, 0, 16, 14, 408, 18);
        let endpoint = child(w!("EDIT"), &cfg.endpoint, tab | auto, edge, 0, 16, 34, 408, 25);
        child(w!("STATIC"), "API key (se guarda cifrada; vacía si no hace falta)", 0, 0, 0, 16, 70, 408, 18);
        let key = child(w!("EDIT"), &cfg.api_key(), tab | auto | ES_PASSWORD as u32, edge, 0, 16, 90, 408, 25);
        child(w!("STATIC"), "Modelo", 0, 0, 0, 16, 126, 408, 18);
        let model = child(w!("COMBOBOX"), "", tab | WS_VSCROLL.0 | (CBS_DROPDOWN | CBS_AUTOHSCROLL) as u32, 0, 0, 16, 146, 298, 240);
        set_text(model, &cfg.model);
        child(w!("BUTTON"), "Actualizar lista", tab, 0, ID_RELOAD, 322, 145, 102, 27);
        child(w!("STATIC"), "Atajo de teclado para capturar", 0, 0, 0, 16, 182, 408, 18);
        let hot = child(w!("EDIT"), &cfg.hotkey, tab | auto, edge, 0, 16, 202, 408, 25);
        let vision = child(w!("BUTTON"), "Enviar la imagen si el modelo la admite (si no, usar OCR)", tab | BS_AUTOCHECKBOX as u32, 0, 0, 16, 240, 408, 22);
        send(vision, BM_SETCHECK, cfg.use_vision as usize, 0);
        let web_search = child(w!("BUTTON"), "Búsqueda web (buscar_web: Tavily, Firecrawl o Camofox)", tab | BS_AUTOCHECKBOX as u32, 0, 0, 16, 276, 408, 22);
        send(web_search, BM_SETCHECK, cfg.web_search as usize, 0);
        child(w!("STATIC"), "Clave de Tavily (se guarda cifrada; vacía si no se usa)", 0, 0, 0, 16, 306, 408, 18);
        let tavily_key = child(w!("EDIT"), &cfg.tavily_key(), tab | auto | ES_PASSWORD as u32, edge, 0, 16, 326, 408, 25);
        child(w!("STATIC"), "URL base de Firecrawl (por defecto, la nube oficial)", 0, 0, 0, 16, 364, 408, 18);
        let firecrawl_url = child(w!("EDIT"), &cfg.firecrawl_url, tab | auto, edge, 0, 16, 384, 408, 25);
        child(w!("STATIC"), "Clave de Firecrawl (se guarda cifrada; vacía si no se usa)", 0, 0, 0, 16, 422, 408, 18);
        let firecrawl_key = child(w!("EDIT"), &cfg.firecrawl_key(), tab | auto | ES_PASSWORD as u32, edge, 0, 16, 442, 408, 25);
        child(w!("STATIC"), "URL base de Camofox (servidor local; vacía si no se usa)", 0, 0, 0, 16, 480, 408, 18);
        let camofox_url = child(w!("EDIT"), &cfg.camofox_url, tab | auto, edge, 0, 16, 500, 408, 25);
        child(w!("STATIC"), "Clave de Camofox (se guarda cifrada; vacía si no se usa)", 0, 0, 0, 16, 538, 408, 18);
        let camofox_key = child(w!("EDIT"), &cfg.camofox_key(), tab | auto | ES_PASSWORD as u32, edge, 0, 16, 558, 408, 25);
        let note = child(w!("STATIC"), "", 0, 0, 0, 16, 596, 408, 50);
        child(w!("BUTTON"), "Guardar", tab | BS_DEFPUSHBUTTON as u32, 0, IDOK.0 as usize, 234, 656, 90, 28);
        child(w!("BUTTON"), "Cancelar", tab, 0, IDCANCEL.0 as usize, 334, 656, 90, 28);
        UI.set(Some(Ui {
            hwnd,
            owner,
            endpoint,
            key,
            model,
            hotkey: hot,
            vision,
            web_search,
            tavily_key,
            firecrawl_url,
            firecrawl_key,
            camofox_url,
            camofox_key,
            note,
        }));
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        reload(false);
    }
}

fn read(u: &Ui) -> Result<Config, &'static str> {
    let mut c = Config::load();
    c.endpoint = window_text(u.endpoint).trim().into();
    c.model = window_text(u.model).trim().into();
    c.hotkey = window_text(u.hotkey).trim().into();
    c.use_vision = send(u.vision, BM_GETCHECK, 0, 0) == 1;
    c.web_search = send(u.web_search, BM_GETCHECK, 0, 0) == 1;
    c.firecrawl_url = window_text(u.firecrawl_url).trim().into();
    c.camofox_url = window_text(u.camofox_url).trim().into();
    if !c.set_api_key(window_text(u.key).trim()) {
        return Err("Windows no ha podido cifrar la API key; no se ha guardado nada.");
    }
    if !c.set_tavily_key(window_text(u.tavily_key).trim())
        || !c.set_firecrawl_key(window_text(u.firecrawl_key).trim())
        || !c.set_camofox_key(window_text(u.camofox_key).trim())
    {
        return Err("Windows no ha podido cifrar una clave de búsqueda; no se ha guardado nada.");
    }
    if c.web_search && !c.any_search_provider() {
        return Err("La búsqueda web está activada pero no hay ningún proveedor configurado: pon una clave de Tavily, una clave o URL propia de Firecrawl, o una URL de Camofox.");
    }
    Ok(c)
}

fn reload(announce: bool) {
    let Some(u) = ui() else { return };
    let Ok(cfg) = read(&u) else { return };
    if announce {
        set_text(u.note, "Consultando modelos…");
    }
    let target = u.hwnd.0 as isize;
    std::thread::spawn(move || unsafe {
        let p = Box::into_raw(Box::new(llm::list_models(&cfg)));
        if PostMessageW(HWND(target as *mut _), WM_APP_MODELS, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    });
}

fn save(u: Ui) {
    let cfg = match read(&u) {
        Ok(c) => c,
        Err(e) => return set_text(u.note, e),
    };
    if !cfg.hotkey.is_empty() && hotkey::parse(&cfg.hotkey).is_none() {
        return set_text(u.note, "Atajo no válido. Ejemplo: Ctrl+Shift+Space");
    }
    if let Err(e) = cfg.save() {
        return set_text(u.note, &format!("No se ha podido guardar: {e}"));
    }
    unsafe {
        let _ = PostMessageW(u.owner, WM_APP_CONFIG, WPARAM(0), LPARAM(0));
        let _ = DestroyWindow(u.hwnd);
    }
}

pub extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_APP_MODELS => {
                let r = *Box::from_raw(lp.0 as *mut Result<Vec<String>, String>);
                let Some(u) = ui() else { return LRESULT(0) };
                match r {
                    Ok(list) => {
                        let current = window_text(u.model);
                        send(u.model, CB_RESETCONTENT, 0, 0);
                        for m in &list {
                            send(u.model, CB_ADDSTRING, 0, wide(m).as_ptr() as isize);
                        }
                        set_text(u.model, &current);
                        set_text(u.note, &format!("Conectado: {} modelos disponibles.", list.len()));
                    }
                    Err(e) => set_text(u.note, &format!("No se ha podido leer la lista de modelos: {e}")),
                }
                return LRESULT(0);
            }
            WM_COMMAND if (wp.0 >> 16) as u32 == BN_CLICKED => {
                let Some(u) = ui() else { return LRESULT(0) };
                match wp.0 & 0xffff {
                    ID_RELOAD => reload(true),
                    x if x == IDOK.0 as usize => save(u),
                    x if x == IDCANCEL.0 as usize => {
                        let _ = DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_CTLCOLORSTATIC => {
                SetBkMode(HDC(wp.0 as *mut _), TRANSPARENT);
                return LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize);
            }
            WM_DESTROY => {
                if let Some(u) = ui() {
                    let _ = DeleteObject(HGDIOBJ(send(u.note, WM_GETFONT, 0, 0) as *mut _));
                }
                UI.set(None);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}
