use super::*;
use super::{layout::*, render::*, request::*, textview::*, proc::*};

pub(super) fn window_title(conv: &Conversation) -> String {
    let base = if conv.messages.is_empty() {
        crate::i18n::t_current(crate::i18n::Key::CapturePrefix).into()
    } else {
        conv.title()
    };
    crate::chat_windows::make_title(&base, &crate::main_time(conv.updated))
}

pub(super) fn update_window_title(hwnd: HWND) {
    if let Some(t) = with(hwnd, |c| window_title(&c.conv)) {
        set_text(hwnd, &t);
    }
}

pub(super) fn is_reusable_hidden(hwnd: HWND) -> bool {
    if unsafe { IsWindowVisible(hwnd).as_bool() } {
        return false;
    }
    // Fuera del préstamo: `window_text` envía `WM_GETTEXT`. Solo se lee
    // el texto si ya cumplieron las demás condiciones; sin ventana
    // registrada o si alguna falla, se devuelve `false` sin leerlo.
    let Some(input) = with(hwnd, |c| {
        (c.window_state == WindowState::Closed && c.cancel.is_none()).then_some(c.input)
    })
    .flatten() else {
        return false;
    };
    window_text(input).is_empty()
}

pub(super) fn reusable_hidden() -> Option<HWND> {
    mru_hwnds().into_iter().find(|h| is_reusable_hidden(*h))
}

/// ¿Sigue registrada la ventana `id` en `hwnd`? Descarta avisos de
/// una ventana ya cerrada aunque el sistema reutilice su `HWND`.
pub(super) fn is_current(hwnd: HWND, id: WindowId) -> bool {
    CHATS.with(|c| c.borrow().matches(hwnd, id))
}

/// Ventana raíz (de nivel superior) de un control hijo: la de chat
/// de la que forma parte, sin pasar por «la ventana actual».
pub(super) fn root(hwnd: HWND) -> HWND {
    unsafe {
        let r = GetAncestor(hwnd, GA_ROOT);
        if r.0.is_null() { hwnd } else { r }
    }
}

/// Par de fuentes compartidas de la escala `dpi`, sin adquirirlas.
pub(super) fn shared_pair(dpi: u32) -> FontPair {
    SHARED_FONTS.with(|f| f.borrow().pair(dpi)).unwrap_or_default()
}

/// Orden Z real de `hwnds` de arriba a abajo, recorriendo con
/// `GetWindow(..., GW_HWNDNEXT)` desde cada ventana hacia abajo.
pub(super) fn z_order_top_to_bottom(hwnds: &[HWND]) -> Vec<HWND> {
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

/// Oculta chats y ventanas auxiliares (Ajustes y búsqueda) para
/// capturar, sin tocar su estado: sin temporizadores ni limpieza.
/// Guarda `HWND` + id, posición, si estaba maximizada y el foco previo.
/// Minimizadas o ya ocultas no se tocan; si ya hay una foto, no se
/// vuelve a ocultar (el selector ya está abierto).
pub fn hide_for_capture() {
    if CAPTURE_SNAPSHOT.with(|s| s.borrow().is_some()) {
        return;
    }
    let mut chats: Vec<ChatSnapshot> = Vec::new();
    unsafe {
        for h in all_hwnds() {
            let info = with(h, |c| {
                (c.window_state == WindowState::Open && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool())
                    .then_some((c.id, c.hwnd))
            }).flatten();
            if let Some((id, hwnd)) = info {
                let mut rect = RECT::default();
                if GetWindowRect(hwnd, &mut rect).is_ok() {
                    chats.push(ChatSnapshot { hwnd, id, rect, maximized: IsZoomed(hwnd).as_bool() });
                }
            }
        }
        let mut tools: Vec<ToolSnapshot> = Vec::new();
        for candidate in [crate::settings::window(), crate::find_window::window()] {
            if !candidate.0.is_null() && IsWindowVisible(candidate).as_bool() && !IsIconic(candidate).as_bool() {
                let mut rect = RECT::default();
                if GetWindowRect(candidate, &mut rect).is_ok() {
                    tools.push(ToolSnapshot { hwnd: candidate, rect, maximized: IsZoomed(candidate).as_bool() });
                }
            }
        }
        let foreground = GetForegroundWindow();
        if chats.is_empty() && tools.is_empty() {
            // Nada que ocultar: no se crea foto; el foco no se toca.
            // (Si había una foto previa ya se habría salido arriba.)
            return;
        }
        let mut hidden: Vec<HWND> = chats.iter().map(|c| c.hwnd).collect();
        hidden.extend(tools.iter().map(|t| t.hwnd));
        let z = z_order_top_to_bottom(&hidden);
        CAPTURE_SNAPSHOT.with(|s| {
            *s.borrow_mut() = Some(CaptureSnapshot { chats: chats.clone(), tools: tools.clone(), foreground, z });
        });
        for snap in &chats {
            let _ = SetWindowDisplayAffinity(snap.hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(snap.hwnd, SW_HIDE);
            with(snap.hwnd, |c| {
                if c.id == snap.id {
                    c.window_state = WindowState::HiddenForCapture;
                }
            });
        }
        for tool in &tools {
            let _ = SetWindowDisplayAffinity(tool.hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = ShowWindow(tool.hwnd, SW_HIDE);
        }
    }
}

/// Muestra una ventana restaurada justo detrás de `insert_after`,
/// sin activarla: con su rectángulo si no estaba maximizada y con
/// `NOMOVE|NOSIZE` si lo estaba, para conservar el maximizado.
pub(super) unsafe fn show_restored(hwnd: HWND, rect: RECT, maximized: bool, insert_after: HWND) {
    let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
    if maximized {
        let _ = SetWindowPos(hwnd, insert_after, 0, 0, 0, 0, SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
    } else {
        let _ = SetWindowPos(hwnd, insert_after, rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top, SWP_SHOWWINDOW | SWP_NOACTIVATE);
    }
}

/// Restaura lo ocultado por `hide_for_capture`, siempre: captura
/// correcta, cancelación, fallo o límite. Con `success`, las ventanas
/// vuelven detrás de la nueva sin activarse y sin tocar el foco; en
/// cancelación/fallo el foco vuelve al previo. El orden Z se guarda en
/// la foto y se restaura en ese orden, con `SetWindowPos` encadenando
/// cada ventana detrás de la anterior, y con las auxiliares en su sitio.
/// Devuelve si había foto.
pub fn restore_after_capture(success: bool) -> bool {
    let Some(snap) = CAPTURE_SNAPSHOT.with(|s| s.borrow_mut().take()) else {
        return false;
    };
    unsafe {
        // En éxito la ventana nueva (la abierta más reciente, no en la
        // foto) queda arriba de todas las restauradas; sin ella, o en
        // cancelación, la primera restaurada va al frente.
        let mut insert_after: Option<HWND> = None;
        if success {
            insert_after = mru_hwnds().into_iter().find(|h| {
                !snap.chats.iter().any(|c| c.hwnd == *h)
                    && with(*h, |c| c.window_state == WindowState::Open).unwrap_or(false)
            });
        }
        let insert_after = insert_after.unwrap_or(HWND_TOP);
        // Sin orden Z guardado (foto creada a mano en pruebas): chats
        // y luego ventanas auxiliares.
        let order = if snap.z.is_empty() {
            let mut v: Vec<HWND> = snap.chats.iter().map(|c| c.hwnd).collect();
            v.extend(snap.tools.iter().map(|t| t.hwnd));
            v
        } else {
            snap.z.clone()
        };
        let mut behind: HWND = insert_after;
        for hwnd in order {
            if let Some(tool) = snap.tools.iter().find(|t| t.hwnd == hwnd) {
                // Solo si sigue viva y es la ventana actual de su
                // módulo: la búsqueda puede haberse cerrado oculta.
                if IsWindow(hwnd).as_bool()
                    && (crate::settings::window() == hwnd || crate::find_window::window() == hwnd)
                {
                    show_restored(hwnd, tool.rect, tool.maximized, behind);
                    behind = hwnd;
                }
            } else if let Some(snap_chat) = snap.chats.iter().find(|c| c.hwnd == hwnd) {
                // Solo restaurar la ventana que se ocultó: descarta si
                // el HWND se reutilizó o la conversación cambió.
                let still = with(hwnd, |c| (c.id == snap_chat.id && c.window_state == WindowState::HiddenForCapture).then_some(c.hwnd));
                if let Some(hwnd) = still.flatten() {
                    with(hwnd, |c| c.window_state = WindowState::Open);
                    show_restored(hwnd, snap_chat.rect, snap_chat.maximized, behind);
                    behind = hwnd;
                    make_thumb(hwnd);
                }
            }
        }
        if !success && !snap.foreground.0.is_null() && IsWindow(snap.foreground).as_bool() {
            let _ = SetForegroundWindow(snap.foreground);
        }
    }
    true
}

pub(super) fn show_chat(hwnd: HWND) {
    if let Some(h) = with(hwnd, |c| { c.window_state = WindowState::Open; c.hwnd }) {
        touch(hwnd);
        unsafe {
            let _ = KillTimer(h, TIMER_HIDE);
            let _ = KillTimer(h, TIMER_TRIM);
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            } else {
                let _ = ShowWindow(h, SW_SHOW);
            }
        }
        make_thumb(hwnd);
    }
    // Sin ventana (destruida tras 60 s oculta) no hay nada que mostrar:
    // la próxima captura o historial abrirá una nueva con `open`.
}

/// Cancela el OCR en espera de la ventana (si lo hay) sin tocar el
/// estado de la vista de texto.
pub(super) fn cancel_ocr(hwnd: HWND) {
    with(hwnd, |c| {
        if let Some(f) = &c.ocr_cancel {
            f.request();
        }
        c.ocr_cancel = None;
    });
}

/// Cancela el OCR en espera de la vista de texto (si lo hay).
pub(super) fn cancel_text_ocr(hwnd: HWND) {
    with(hwnd, |c| {
        if let Some(f) = &c.text_ocr_cancel {
            f.request();
        }
        c.text_ocr_cancel = None;
    });
}

/// Cierra una ventana: para respuesta y lectura de texto, re-lee el
/// borrador tras parar y lo guarda en memoria por conversación si
/// queda texto; con borrador se destruye al momento (y antes la
/// cerrada reutilizable anterior), sin texto queda oculta como la
/// única cerrada reutilizable. X, Alt+F4, Esc y «Cerrar todas»
/// pasan por aquí.
pub(super) fn close_window(hwnd: HWND) {
    cancel_ocr(hwnd);
    if with(hwnd, |c| c.text_active).unwrap_or(false) {
        close_text_view(hwnd);
    }
    stop_text_reading(hwnd);
    stop(hwnd);
    let Some((hwnd, conv_id, input)) = with(hwnd, |c| (c.hwnd, c.conv.id.clone(), c.input)) else { return };
    let draft = window_text(input);
    let has_draft = !draft.is_empty();
    if has_draft {
        DRAFTS.with(|d| crate::chat_windows::drafts_insert(&mut d.borrow_mut(), &conv_id, draft));
    }
    // Como mucho una cerrada en memoria: al cerrar otra, la anterior
    // se destruye al momento, no a los 60 s.
    for h in all_hwnds() {
        if h != hwnd && with(h, |c| c.window_state == WindowState::Closed).unwrap_or(false) {
            destroy_chat(h);
        }
    }
    if has_draft {
        destroy_chat(hwnd);
        return;
    }
    // Sin borrador queda oculta reutilizable, pero como `hide_chat`:
    // suelta la captura sin comprimir y la miniatura, y programa el
    // trim a 2 s y la destrucción a 60 s si sigue oculta e inactiva.
    if let Some(shot) = with(hwnd, |c| c.shot.clone()).flatten() {
        shot.release_img();
    }
    with(hwnd, |c| {
        c.window_state = WindowState::Closed;
        c.thumb = None;
    });
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        let _ = SetTimer(hwnd, TIMER_TRIM, 2000, None);
        let _ = SetTimer(hwnd, TIMER_HIDE, 60_000, None);
    }
}

/// Si la ventana está oculta y no hay respuesta ni texto sin enviar,
/// programa su destrucción.
pub(super) fn schedule_destroy_if_idle(hwnd: HWND) {
    let Some((hwnd, busy, input)) = with(hwnd, |c| (c.hwnd, c.cancel.is_some(), c.input)) else { return };
    if unsafe { IsWindowVisible(hwnd).as_bool() } || busy || !window_text(input).is_empty() {
        return;
    }
    unsafe {
        let _ = SetTimer(hwnd, TIMER_HIDE, 60_000, None);
    }
}

pub(super) fn hide_still_idle(hwnd: HWND) -> bool {
    let Some((hwnd, busy, input)) = with(hwnd, |c| (c.hwnd, c.cancel.is_some(), c.input)) else { return false };
    !unsafe { IsWindowVisible(hwnd).as_bool() } && !busy && window_text(input).is_empty()
}

pub(super) fn destroy_chat(hwnd: HWND) {
    let Some((_id, chat)) = CHATS.with(|c| c.borrow_mut().remove(hwnd)) else { return };
    if let Some(f) = &chat.text_cancel {
        f.request();
    }
    if let Some(f) = &chat.ocr_cancel {
        f.request();
    }
    if let Some(f) = &chat.text_ocr_cancel {
        f.request();
    }
    let font_dpi = chat.font_dpi;
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() && rect.right > rect.left && rect.bottom > rect.top {
            SAVED_RECT.with(|s| *s.borrow_mut() = Some(rect));
        }
        let _ = KillTimer(hwnd, TIMER_HIDE);
        let _ = KillTimer(hwnd, TIMER_TRIM);
        let _ = KillTimer(hwnd, TIMER_FLUSH);
        let _ = KillTimer(hwnd, TIMER_STATUS);
        // Vaciar todos los WM_APP_* en cola, liberando sus Box: cada
        // uno lleva su tipo de aviso en el LPARAM.
        let mut m = MSG::default();
        for msg in [WM_APP_EVENT, WM_APP_OCR_DETECTED, WM_APP_CAPTURE_RESULT, WM_APP_TEXT_EVENT, WM_APP_TEXT_OCR, WM_APP_TEXT_VISION] {
            while PeekMessageW(&mut m, hwnd, msg, msg, PM_REMOVE).as_bool() {
                match m.message {
                    WM_APP_EVENT => { let _ = take_box::<(WindowId, usize, Event)>(m.lParam); },
                    WM_APP_OCR_DETECTED => { let _ = take_box::<(WindowId, String, String)>(m.lParam); },
                    WM_APP_CAPTURE_RESULT => { let _ = take_box::<(WindowId, String)>(m.lParam); },
                    WM_APP_TEXT_EVENT => { let _ = take_box::<(WindowId, usize, TextEvent)>(m.lParam); },
                    WM_APP_TEXT_OCR => { let _ = take_box::<(WindowId, usize, Result<String, String>)>(m.lParam); },
                    _ => { let _ = take_box::<(WindowId, usize, Option<bool>)>(m.lParam); },
                }
            }
        }
        let _ = DestroyWindow(hwnd);
    }
    if font_dpi != 0 {
        SHARED_FONTS.with(|f| f.borrow_mut().release(font_dpi));
    }
    trim_working_set();
}

/// Conversación nueva a partir de una captura, colocada junto a la selección.
pub fn start(owner: HWND, img: Image, rect: RECT, capture: crate::image::CaptureInfo) -> bool {
    let cfg = Config::load();
    let Some(hwnd) = open(owner, Conversation::new(), Arc::new(Shot::new_with_capture(img, capture)), Some(rect)) else { return false };
    let auto = crate::i18n::effective_auto_prompt(&cfg);
    if !auto.trim().is_empty() {
        ask(hwnd, auto, true);
    }
    true
}

pub fn resume(owner: HWND, conv: Conversation) {
    // Solo se leen los bytes de `<id>.png` (reducido): se comprueba
    // que decodifica sin retener el BGRA, y el `Shot` reabierto sabe
    // dónde está `<id>-full.png` sin decodificarlo hasta usarlo.
    let reduced = std::fs::read(image_path(&conv.id))
        .ok()
        .filter(|b| Image::from_png(b).is_ok());
    // Sin imagen (borrada a mano) la conversación se puede leer, pero no continuar.
    match reduced {
        Some(bytes) => {
            let full = crate::history::full_path(&conv.id);
            let _ = open(owner, conv, Arc::new(Shot::from_reopened(bytes, Some(full))), None);
        }
        None => {
            let blank = Image { w: 1, h: 1, px: vec![0, 0, 0, 255] };
            let Some(hwnd) = open(owner, conv, Arc::new(Shot::new(blank)), None) else { return };
            with(hwnd, |c| {
                c.shot = None;
                c.thumb = None;
            });
            // Sin imagen ni miniatura: botones y menú contextual fuera
            // (open() ya los había habilitado con el blanco).
            refresh_capture_buttons(hwnd);
        }
    }
}

pub(super) fn open(owner: HWND, conv: Conversation, shot: Arc<Shot>, near: Option<RECT>) -> Option<HWND> {
    // Conversación ya abierta: traer su ventana al frente sin tocar su
    // estado. Dos ventanas nunca editan la misma conversación.
    if let Some(hwnd) = find_by_conv(&conv.id) {
        focus_window(hwnd);
        return Some(hwnd);
    }
    if !crate::chat_windows::can_open_new(count_open()) {
        return None;
    }
    let reused = reusable_hidden();
    let hwnd = match reused {
        Some(h) => h,
        None => create(owner, &conv)?,
    };
    if reused.is_some() {
        cancel_ocr(hwnd);
        cancel_text_reading(hwnd);
        stop(hwnd);
    }
    unsafe {
        let _ = KillTimer(hwnd, TIMER_HIDE);
        let _ = KillTimer(hwnd, TIMER_TRIM);
        let _ = KillTimer(hwnd, TIMER_STATUS);
    }
    let cfg = Config::load();
    let template = cfg.browser_search_url.clone();
    let mut body = String::new();
    for m in conv.messages.iter().filter(|m| !m.auto) {
        body += &message_rtf(m, &template, true);
    }
    let conv_id = conv.id.clone();
    let (view, input) = with(hwnd, |c| {
        c.conv = conv;
        c.shot = Some(shot.clone());
        c.status = idle_status();
        c.search_template = template.clone();
        c.translate_visible = false;
        c.translate_used = false;
        c.translate_text.clear();
        c.enable_visible = false;
        c.pending_vision_off = None;
        c.pending_vision_off_suggestion = None;
        c.last_forced = None;
        c.stashed_prev = None;
        // Sin datos de la conversación anterior: la reutilizable se vacía.
        c.text_active = false;
        c.text_state = None;
        c.text_cancel = None;
        c.ocr_cancel = None;
        c.text_ocr_cancel = None;
        c.text_gen += 1;
        c.text_cache = None;
        c.text_copied = false;
        c.text_error = None;
        c.dialog_open = false;
        c.partial.clear();
        c.dirty = false;
        c.thumb = None;
        c.window_state = WindowState::Open;
        c.pending_sources.clear();
        c.pending_direct = false;
        c.start = 0;
        c.sel_range = CHARRANGE::default();
        c.sel_text.clear();
        (c.view, c.input)
    })?;
    update_window_title(hwnd);
    // El botón «Traducir» no debe esperar al OCR ni retrasar la primera
    // petición. Con un modelo sin visión el OCR lo hace la petición y
    // llega por `Event::Ocr`: un solo OCR por captura. Con visión, se
    // hace en otro hilo y sin retrasar la primera respuesta.
    if let Some(t) = with(hwnd, |c| c.conv.ocr.clone()).flatten().filter(|t| !t.trim().is_empty()) {
        refresh_translate_button(hwnd, &t);
    } else if crate::llm::initial(&cfg, false) {
        let window_id = with(hwnd, |c| c.id).unwrap_or(WindowId::UNASSIGNED);
        let target = hwnd.0 as isize;
        // Por la cola única de OCR: con un hilo por ventana el pico era
        // de decenas de MiB por ventana. El manejador valida que el
        // `conv_id` siga siendo el actual, así que el retraso en cola
        // no contamina otra captura.
        let conv_id_ocr = conv_id.clone();
        let ocr_cancel = crate::ocr::submit(shot, Box::new(move |result| {
            if let Ok(t) = result {
                if !t.trim().is_empty() {
                    post_box(HWND(target as *mut _), WM_APP_OCR_DETECTED, (window_id, conv_id_ocr, t));
                }
            }
        }));
        with(hwnd, |c| c.ocr_cancel = Some(ocr_cancel));
    }
    refresh_capture_buttons(hwnd);
    make_thumb(hwnd);
    // Con la miniatura hecha, el original a tamaño completo se guarda
    // en `-full.png` en un hilo propio: al terminar, el propio hilo
    // suelta el BGRA, así que la ventana no lo retiene hasta enviar.
    // Guardar/Copiar caen al fichero, y si la escritura falla se
    // conserva la imagen viva para reintentar. Si cabe en `MAX_SEND`
    // no hace nada. El envío lo vuelve a pedir: si ya está guardado
    // (o en curso) no reescribe nada.
    if let Some(shot) = with(hwnd, |c| c.shot.clone()).flatten() {
        let _ = shot.preserve_full_async(&crate::history::full_path(&conv_id));
    }
    set_text(input, "");
    if let Some(draft) = DRAFTS.with(|d| crate::chat_windows::drafts_take(&mut d.borrow_mut(), &conv_id)) {
        if !draft.is_empty() {
            set_text(input, &draft);
        }
    }
    set_text(view, "");
    replace_from(hwnd, view, 0, &body, true);
    unsafe {
        if let Some(r) = near {
            place(hwnd, r);
        }
        layout(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(input);
        let _ = InvalidateRect(hwnd, None, true);
    }
    Some(hwnd)
}

pub(super) fn idle_status() -> String {
    let m = Config::load().model;
    if m.is_empty() { crate::i18n::t_current(crate::i18n::Key::IdleNoModel).into() } else { m }
}

pub(super) fn message_rtf(m: &Message, template: &str, final_text: bool) -> String {
    if m.role == "user" {
        // En los mensajes del usuario no hay enlaces de palabras clave.
        md::label(crate::i18n::t_current(crate::i18n::Key::You)) + &md::plain(&m.text, md::TEXT)
    } else {
        let body = if m.direct {
            md::render_with_literal(&m.text, template, final_text, &m.sources)
        } else {
            md::render_with(&m.text, template, final_text, &m.sources)
        };
        md::label(crate::i18n::t_current(crate::i18n::Key::Companion)) + &body
    }
}

pub(super) fn create(owner: HWND, conv: &Conversation) -> Option<HWND> {
    unsafe {
        ensure_richedit();
        let dpi = create_dpi();
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW, CLASS, w!("LocalCompanion"), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT, CW_USEDEFAULT, scale(480, dpi), scale(680, dpi), None, None, instance(), None,
        ).ok()?;
        let on = BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &on as *const _ as _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &BG as *const _ as _, 4);
        send(hwnd, WM_SETICON, ICON_SMALL as usize, icon(scale(16, dpi)).0 as isize);
        send(hwnd, WM_SETICON, ICON_BIG as usize, icon(scale(32, dpi)).0 as isize);

        let child = |class: PCWSTR, text: PCWSTR, style: u32, id: usize| {
            CreateWindowExW(WINDOW_EX_STYLE(0), class, text, WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), 0, 0, 10, 10, hwnd, HMENU(id as *mut _), instance(), None)
        };
        let view = child(w!("RICHEDIT50W"), w!(""), WS_VSCROLL.0 | (ES_MULTILINE | ES_READONLY) as u32, 0).ok()?;
        let input = child(w!("EDIT"), w!(""), WS_TABSTOP.0 | (ES_MULTILINE | ES_AUTOVSCROLL) as u32, ID_INPUT).ok()?;
        // Títulos iniciales en el idioma actual; `retext_buttons(hwnd)` los
        // vuelve a fijar (y los actualiza al cambiar el idioma).
        let send_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Send));
        let again_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::NewCapture));
        let translate_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Translate));
        let sel_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::SearchInBrowser));
        let save_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Save));
        let save_as_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::SaveAs));
        let copy_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Copy));
        let enable_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::EnableAndRetry));
        let send_b = child(w!("BUTTON"), PCWSTR(send_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_SEND).ok()?;
        let again = child(w!("BUTTON"), PCWSTR(again_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_NEW).ok()?;
        let translate_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(translate_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_TRANSLATE as *mut _), instance(), None,
        ).ok()?;
        // Botón flotante de selección: sin WS_VISIBLE ni tabulación, para no
        // robar el foco; se muestra con SWP_NOACTIVATE.
        let sel_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(sel_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_SEL as *mut _), instance(), None,
        ).ok()?;
        let enable_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(enable_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_ENABLE_VISION as *mut _), instance(), None,
        ).ok()?;
        let save_btn = child(w!("BUTTON"), PCWSTR(save_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_SAVE).ok()?;
        let save_as_btn = child(w!("BUTTON"), PCWSTR(save_as_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_SAVE_AS).ok()?;
        let copy_btn = child(w!("BUTTON"), PCWSTR(copy_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_COPY_CAPTURE).ok()?;
        // Ocultos hasta abrir la vista de texto: sin WS_VISIBLE.
        let text_view = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("RICHEDIT50W"), w!(""),
            WINDOW_STYLE(WS_CHILD.0 | WS_VSCROLL.0 | (ES_MULTILINE | ES_READONLY) as u32), 0, 0, 10, 10, hwnd, None, instance(), None,
        ).ok()?;
        let back_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::TextBack));
        let copy_all_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::TextCopyAll));
        let activate_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::TextActivate));
        let text_back_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(back_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_TEXT_BACK as *mut _), instance(), None,
        ).ok()?;
        let text_copy_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(copy_all_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_TEXT_COPY_ALL as *mut _), instance(), None,
        ).ok()?;
        let text_activate_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(activate_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_TEXT_ACTIVATE as *mut _), instance(), None,
        ).ok()?;
        let stop_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::Stop));
        let text_stop_btn = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("BUTTON"), PCWSTR(stop_w.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_TABSTOP.0 | BS_OWNERDRAW as u32), 0, 0, 10, 10, hwnd, HMENU(ID_TEXT_STOP as *mut _), instance(), None,
        ).ok()?;
        let select_text_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::SelectText));
        let select_text_btn = child(w!("BUTTON"), PCWSTR(select_text_w.as_ptr()), WS_TABSTOP.0 | BS_OWNERDRAW as u32, ID_SELECT_TEXT).ok()?;
        let _ = SetWindowTheme(view, w!("DarkMode_Explorer"), None);
        let _ = SetWindowTheme(text_view, w!("DarkMode_Explorer"), None);
        let _ = SetWindowSubclass(input, Some(input_proc), 1, 0);
        let _ = SetWindowSubclass(view, Some(view_proc), 1, 0);
        let _ = SetWindowSubclass(text_view, Some(text_view_proc), 1, 0);
        let _ = SetWindowSubclass(text_back_btn, Some(text_button_proc), 1, 0);
        let _ = SetWindowSubclass(text_copy_btn, Some(text_button_proc), 1, 0);
        let _ = SetWindowSubclass(text_activate_btn, Some(text_button_proc), 1, 0);
        let _ = SetWindowSubclass(text_stop_btn, Some(text_button_proc), 1, 0);
        send(view, EM_SETBKGNDCOLOR, 0, BG.0 as isize);
        send(view, EM_EXLIMITTEXT, 0, 16 << 20);
        // Sin detección automática: los enlaces son solo los campos propios.
        send(view, EM_AUTOURLDETECT, 0, 0);
        send(view, EM_SETEVENTMASK, 0, (ENM_LINK | ENM_SELCHANGE | ENM_SCROLL) as isize);
        send(text_view, EM_SETBKGNDCOLOR, 0, BG.0 as isize);
        send(text_view, EM_EXLIMITTEXT, 0, 16 << 20);
        send(text_view, EM_AUTOURLDETECT, 0, 0);
        // Formato del tema desde el primer carácter, no el negro por
        // defecto del RichEdit: `render_text_view` lo reaplica.
        text_view::apply_default_charformat(text_view);

        let window_id = CHATS.with(|c| c.borrow_mut().allocate_id());
        CHATS.with(|c| {
            c.borrow_mut().insert(
                hwnd,
                window_id,
                Chat {
                    hwnd, owner, view, input, send: send_b, again, sel_btn, translate_btn, enable_btn,
                    save_btn, save_as_btn, copy_btn, select_text_btn, text_view, text_back_btn, text_copy_btn, text_activate_btn, text_stop_btn,
                    text_state: None, text_gen: 0, text_cancel: None, text_active: false, ocr_cancel: None, text_ocr_cancel: None,
                    text_cache: None, text_copied: false, text_error: None, dialog_open: false,
                    translate_visible: false, translate_used: false, translate_text: String::new(),
                    enable_visible: false, pending_vision_off: None, pending_vision_off_suggestion: None,
                    id: window_id, font_dpi: 0,
                    conv: conv.clone(), shot: None, thumb: None, status: String::new(),
                    gen: next_gen(), cancel: None, partial: String::new(), pending_sources: Vec::new(), pending_direct: false,
                    last_forced: None, stashed_prev: None, start: 0, dirty: false,
                    search_template: Config::load().browser_search_url,
                    sel_range: CHARRANGE::default(), sel_text: String::new(), window_state: WindowState::Open,
                },
            );
        });
        retext_buttons(hwnd);
        fonts(hwnd);
        if let Some(r) = SAVED_RECT.with(|s| s.borrow_mut().take()) {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool()
                && r.left >= mi.rcWork.left && r.top >= mi.rcWork.top
                && r.right <= mi.rcWork.right && r.bottom <= mi.rcWork.bottom
            {
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        Some(hwnd)
    }
}

pub(super) fn fonts(hwnd: HWND) {
    let Some((input, text_view, text_active, old_dpi)) =
        with(hwnd, |c| (c.input, c.text_view, c.text_active, c.font_dpi))
    else { return };
    let dpi = dpi_of(hwnd);
    if old_dpi == dpi && old_dpi != 0 {
        return;
    }
    // Se adquiere el nuevo par antes de soltar el anterior: si la
    // escala no cambia de fondo, las dos ventanas comparten el par.
    let pair = SHARED_FONTS.with(|f| f.borrow_mut().acquire(dpi));
    with(hwnd, |c| c.font_dpi = dpi);
    send(input, WM_SETFONT, pair.main.0 as usize, 1);
    if text_active {
        send(text_view, WM_SETFONT, pair.main.0 as usize, 1);
    }
    if old_dpi != 0 {
        SHARED_FONTS.with(|f| f.borrow_mut().release(old_dpi));
    }
    // Tras un cambio de escala, el formato de la vista se reaplica
    // (con el texto intacto, `set_segments_preserving` no reescribe).
    if text_active {
        render_text_view(hwnd);
    }
}
