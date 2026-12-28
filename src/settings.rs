use crate::{config::Config, hotkey, llm, util::*};
use std::{cell::RefCell, collections::HashMap};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};

pub const CLASS: PCWSTR = w!("LocalCompanionSettings");
const ID_RELOAD: usize = 20;
const ID_CHECK: usize = 21;

#[derive(Clone, Copy)]
struct Ui {
    hwnd: HWND,
    owner: HWND,
    endpoint: HWND,
    key: HWND,
    model: HWND,
    hotkey: HWND,
    vision: HWND,
    vision_status: HWND,
    check: HWND,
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
    /// Visión declarada por el servidor, guardada al cargar la lista
    /// (`endpoint|modelo` -> lo que dice `/v1/models`). Así, cambiar de
    /// modelo no repite la petición.
    static DECLARED: RefCell<HashMap<String, Option<bool>>> = RefCell::new(HashMap::new());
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
        // Área cliente de 560 px: cabe en 1080p al 150 %.
        let mut r = RECT { left: 0, top: 0, right: s(440), bottom: s(560) };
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
        let model = child(w!("COMBOBOX"), "", tab | WS_VSCROLL.0 | (CBS_DROPDOWN | CBS_AUTOHSCROLL) as u32, 0, 0, 16, 146, 190, 240);
        set_text(model, &cfg.model);
        child(w!("BUTTON"), "Actualizar lista", tab, 0, ID_RELOAD, 212, 145, 108, 27);
        let check = child(w!("BUTTON"), "Comprobar", tab, 0, ID_CHECK, 326, 145, 98, 27);
        let vision_status = child(w!("STATIC"), "Visión: sin confirmar. Pulsa Comprobar", 0, 0, 0, 16, 178, 408, 18);
        child(w!("STATIC"), "Atajo de teclado para capturar", 0, 0, 0, 16, 204, 408, 18);
        let hot = child(w!("EDIT"), &cfg.hotkey, tab | auto, edge, 0, 16, 224, 408, 25);
        let vision = child(w!("BUTTON"), "Enviar la imagen si el modelo la admite (si no, usar OCR)", tab | BS_AUTOCHECKBOX as u32, 0, 0, 16, 258, 408, 22);
        send(vision, BM_SETCHECK, cfg.use_vision as usize, 0);
        let web_search = child(w!("BUTTON"), "Búsqueda web (buscar_web: Tavily, Firecrawl o Camofox)", tab | BS_AUTOCHECKBOX as u32, 0, 0, 16, 288, 408, 22);
        send(web_search, BM_SETCHECK, cfg.web_search as usize, 0);
        child(w!("STATIC"), "Clave de Tavily (se guarda cifrada; vacía si no se usa)", 0, 0, 0, 16, 318, 408, 18);
        let tavily_key = child(w!("EDIT"), &cfg.tavily_key(), tab | auto | ES_PASSWORD as u32, edge, 0, 16, 338, 408, 25);
        child(w!("STATIC"), "URL de Firecrawl", 0, 0, 0, 16, 372, 230, 18);
        child(w!("STATIC"), "Clave de Firecrawl", 0, 0, 0, 254, 372, 170, 18);
        let firecrawl_url = child(w!("EDIT"), &cfg.firecrawl_url, tab | auto, edge, 0, 16, 392, 230, 25);
        let firecrawl_key = child(w!("EDIT"), &cfg.firecrawl_key(), tab | auto | ES_PASSWORD as u32, edge, 0, 254, 392, 170, 25);
        child(w!("STATIC"), "URL de Camofox", 0, 0, 0, 16, 426, 230, 18);
        child(w!("STATIC"), "Clave de Camofox", 0, 0, 0, 254, 426, 170, 18);
        let camofox_url = child(w!("EDIT"), &cfg.camofox_url, tab | auto, edge, 0, 16, 446, 230, 25);
        let camofox_key = child(w!("EDIT"), &cfg.camofox_key(), tab | auto | ES_PASSWORD as u32, edge, 0, 254, 446, 170, 25);
        let note = child(w!("STATIC"), "", 0, 0, 0, 16, 482, 408, 36);
        child(w!("BUTTON"), "Guardar", tab | BS_DEFPUSHBUTTON as u32, 0, IDOK.0 as usize, 234, 526, 90, 28);
        child(w!("BUTTON"), "Cancelar", tab, 0, IDCANCEL.0 as usize, 334, 526, 90, 28);
        UI.set(Some(Ui {
            hwnd,
            owner,
            endpoint,
            key,
            model,
            hotkey: hot,
            vision,
            vision_status,
            check,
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
        update_vision_status();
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
    // Sin la validación de proveedor: `reload()` usa `read()` y no debe
    // quedarse sin hacer nada solo por haber activado la búsqueda.
    Ok(c)
}

fn save(u: Ui) {
    let cfg = match read(&u) {
        Ok(c) => c,
        Err(e) => return set_text(u.note, e),
    };
    if cfg.web_search && !cfg.any_search_provider() {
        return set_text(u.note, "La búsqueda web está activada pero no hay ningún proveedor configurado: pon una clave de Tavily, una clave o URL propia de Firecrawl, o una URL de Camofox.");
    }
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

fn reload(announce: bool) {
    let Some(u) = ui() else { return };
    let Ok(cfg) = read(&u) else { return };
    if announce {
        set_text(u.note, "Consultando modelos…");
    }
    let target = u.hwnd.0 as isize;
    std::thread::spawn(move || unsafe {
        let p = Box::into_raw(Box::new(llm::list_models_with_vision(&cfg)));
        if PostMessageW(HWND(target as *mut _), WM_APP_MODELS, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    });
}

/// Texto de la entrada seleccionada en el combobox. En `CBN_SELCHANGE` el
/// texto del control todavía es el modelo anterior, así que hay que pedir
/// la entrada por su índice con `CB_GETCURSEL`.
fn selected_model_text(h: HWND) -> String {
    let idx = send(h, CB_GETCURSEL, 0, 0);
    if idx < 0 {
        return window_text(h);
    }
    let len = send(h, CB_GETLBTEXTLEN, idx as usize, 0);
    if len < 0 {
        return window_text(h);
    }
    let mut buf = vec![0u16; len as usize + 1];
    send(h, CB_GETLBTEXT, idx as usize, buf.as_mut_ptr() as isize);
    String::from_utf16_lossy(&buf[..len as usize])
}

fn vision_status_text(u: &Ui, model: &str) -> String {
    let key = format!("{}|{}", window_text(u.endpoint).trim(), model.trim());
    if let Some(checked) = Config::load().vision_checked.get(&key) {
        return if *checked {
            "Visión: sí, se enviará la imagen (comprobado)".into()
        } else {
            "Visión: no, se usará el texto (OCR) (comprobado)".into()
        };
    }
    if let Some(Some(declared)) = DECLARED.with_borrow(|d| d.get(&key).copied()) {
        return if declared {
            "Visión: sí, se enviará la imagen (declarado por el servidor)".into()
        } else {
            "Visión: no, se usará el texto (OCR) (declarado por el servidor)".into()
        };
    }
    "Visión: sin confirmar. Pulsa Comprobar".into()
}

fn update_vision_status() {
    if let Some(u) = ui() {
        let model = window_text(u.model);
        set_text(u.vision_status, &vision_status_text(&u, &model));
    }
}

fn update_vision_status_selected() {
    if let Some(u) = ui() {
        let model = selected_model_text(u.model);
        set_text(u.vision_status, &vision_status_text(&u, &model));
    }
}

struct VisionProbe {
    endpoint: String,
    model: String,
    outcome: llm::VisionCheck,
}

fn start_vision_check(u: Ui) {
    unsafe {
        if !IsWindowEnabled(u.check).as_bool() {
            return;
        }
    }
    let Ok(cfg) = read(&u) else { return };
    if cfg.model.trim().is_empty() || cfg.endpoint.trim().is_empty() {
        return set_text(u.note, "Escribe el endpoint y el modelo antes de comprobar la visión.");
    }
    set_text(u.vision_status, "Comprobando… puede tardar si el servidor tiene que cargar el modelo");
    unsafe {
        let _ = EnableWindow(u.check, false);
    }
    let target = u.hwnd.0 as isize;
    let (endpoint, model) = (cfg.endpoint.clone(), cfg.model.clone());
    std::thread::spawn(move || unsafe {
        let probe = VisionProbe { endpoint, model, outcome: llm::probe_vision(&cfg) };
        let p = Box::into_raw(Box::new(probe));
        if PostMessageW(HWND(target as *mut _), WM_APP_VISION, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    });
}

pub extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_APP_MODELS => {
                let r = *Box::from_raw(lp.0 as *mut Result<Vec<llm::ModelInfo>, String>);
                let Some(u) = ui() else { return LRESULT(0) };
                match r {
                    Ok(list) => {
                        let current = window_text(u.model);
                        send(u.model, CB_RESETCONTENT, 0, 0);
                        for m in &list {
                            send(u.model, CB_ADDSTRING, 0, wide(&m.id).as_ptr() as isize);
                        }
                        set_text(u.model, &current);
                        let endpoint = window_text(u.endpoint).trim().to_string();
                        DECLARED.with_borrow_mut(|d| {
                            for m in &list {
                                // También los alias: comparten la visión del id.
                                for name in std::iter::once(&m.id).chain(&m.aliases) {
                                    d.insert(format!("{endpoint}|{name}"), m.vision);
                                }
                            }
                        });
                        // Que un cambio en el servidor se note sin reiniciar:
                        // lo declarado se cachea, salvo lo ya comprobado.
                        llm::cache_declared_vision(&endpoint, &Config::load().vision_checked, &list);
                        set_text(u.note, &format!("Conectado: {} modelos disponibles.", list.len()));
                        update_vision_status();
                    }
                    Err(e) => set_text(u.note, &format!("No se ha podido leer la lista de modelos: {e}")),
                }
                return LRESULT(0);
            }
            WM_APP_VISION => {
                let probe = *Box::from_raw(lp.0 as *mut VisionProbe);
                let Some(u) = ui() else { return LRESULT(0) };
                let _ = EnableWindow(u.check, true);
                // Si entretanto cambiaron endpoint o modelo, se descarta.
                if window_text(u.endpoint).trim() != probe.endpoint || window_text(u.model).trim() != probe.model {
                    return LRESULT(0);
                }
                match probe.outcome {
                    llm::VisionCheck::Error(e) => {
                        // No es un «no»: solo se muestra el motivo y el estado
                        // vuelve al que había (declarado o sin confirmar).
                        set_text(u.note, &e);
                        update_vision_status();
                    }
                    llm::VisionCheck::Yes | llm::VisionCheck::No => {
                        let yes = matches!(probe.outcome, llm::VisionCheck::Yes);
                        // Se guarda sobre lo ya guardado en disco, no sobre el
                        // formulario: no se guardan a escondidas los cambios
                        // que el usuario no ha confirmado con «Guardar».
                        let mut disk = Config::load();
                        disk.vision_checked.insert(format!("{}|{}", probe.endpoint, probe.model), yes);
                        if disk.save().is_ok() {
                            llm::vision_set(&format!("{}|{}", probe.endpoint, probe.model), yes);
                        } else {
                            set_text(u.note, "La comprobación no se ha podido guardar; el estado queda sin confirmar.");
                        }
                        update_vision_status();
                    }
                }
                return LRESULT(0);
            }
            WM_COMMAND => {
                let Some(u) = ui() else { return LRESULT(0) };
                let (notify, id) = ((wp.0 >> 16) as u32, wp.0 & 0xffff);
                if notify == BN_CLICKED {
                    match id {
                        x if x == ID_RELOAD => reload(true),
                        x if x == ID_CHECK => start_vision_check(u),
                        x if x == IDOK.0 as usize => save(u),
                        x if x == IDCANCEL.0 as usize => {
                            let _ = DestroyWindow(hwnd);
                        }
                        _ => {}
                    }
                } else if notify == CBN_SELCHANGE && lp.0 == u.model.0 as isize {
                    // Cambio de modelo: se usa lo guardado al cargar la lista,
                    // leyendo la entrada nueva por su índice (el texto del
                    // control aún es el anterior).
                    update_vision_status_selected();
                } else if (notify == CBN_EDITCHANGE && lp.0 == u.model.0 as isize)
                    || (notify == EN_CHANGE && lp.0 == u.endpoint.0 as isize)
                {
                    update_vision_status();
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
