//! Vista «Seleccionar texto»: RichEdit de solo lectura con el OCR de
//! Windows primero y, debajo, la lectura de la IA. El estado es puro
//! (sin ventanas) para probarlo sin interfaz; el render conserva la
//! selección y el desplazamiento al añadir la lectura de la IA.

use crate::{i18n, llm::TextEvent, util::*};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{Controls::RichEdit::*, WindowsAndMessaging::*},
    },
};

/// Estado del OCR de la vista.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OcrState {
    Pending,
    Text(String),
    Failed,
}

/// Estado de la lectura de la IA.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AiState {
    /// Sin lectura de IA (sin visión o `use_vision` apagado).
    Idle,
    /// Comprobando si el modelo ve (declarado solo texto).
    Checking,
    Pending,
    Streaming(String),
    Done(String),
    DoneIncomplete(String),
    NoText,
    Failed,
}

#[derive(Clone, Debug)]
pub struct State {
    /// Generación de la captura: resultados de otra se descartan.
    gen: usize,
    ocr: OcrState,
    ai: AiState,
    /// Modelo que se sabe que ve con el envío apagado: se sugiere
    /// activarlo bajo el OCR. `None` si no se sabe o no ve.
    vision_off_model: Option<String>,
    /// El modelo no ve: aviso de que el texto pequeño puede no salir.
    no_vision_note: bool,
}

impl State {
    pub fn new(gen: usize, ai_requested: bool, vision_off_model: Option<String>, no_vision_note: bool) -> Self {
        Self::new_with_ai(
            gen,
            if ai_requested { AiState::Pending } else { AiState::Idle },
            vision_off_model,
            no_vision_note,
        )
    }

    pub fn new_with_ai(gen: usize, ai: AiState, vision_off_model: Option<String>, no_vision_note: bool) -> Self {
        Self { gen, ocr: OcrState::Pending, ai, vision_off_model, no_vision_note }
    }

    /// Resultado de la sonda de visión de la vista de texto:
    /// `Some(true)`/`Some(false)` si está comprobado, `None` si error o
    /// cancelada (entonces se intenta la IA). `false` solo se descarta.
    pub fn apply_vision_probe(&mut self, gen: usize, result: Option<bool>) -> bool {
        if gen != self.gen {
            return false;
        }
        match result {
            Some(true) | None => {
                self.ai = AiState::Pending;
                self.vision_off_model = None;
                self.no_vision_note = false;
            }
            Some(false) => {
                self.ai = AiState::Idle;
                self.vision_off_model = None;
                self.no_vision_note = true;
            }
        }
        true
    }

    pub fn ai_is_pending(&self) -> bool {
        matches!(self.ai, AiState::Pending)
    }

    /// Botón «Activar»: envío apagado y modelo que se sabe que ve,
    /// sin lectura de IA en curso.
    pub fn show_activate(&self) -> bool {
        self.vision_off_model.is_some() && matches!(self.ai, AiState::Idle)
    }

    /// Aplica el OCR de la captura. `false` si es de otra generación.
    pub fn apply_ocr(&mut self, gen: usize, result: Result<String, String>) -> bool {
        if gen != self.gen {
            return false;
        }
        self.ocr = match result {
            Ok(t) => OcrState::Text(t),
            Err(_) => OcrState::Failed,
        };
        true
    }

    /// Aplica un evento de la IA. `false` si es de otra generación.
    pub fn apply_event(&mut self, gen: usize, event: TextEvent) -> bool {
        if gen != self.gen {
            return false;
        }
        match event {
            TextEvent::Delta(t) => match &mut self.ai {
                AiState::Pending | AiState::Streaming(_) => {
                    if let AiState::Streaming(s) = &mut self.ai {
                        s.push_str(&t);
                    } else {
                        self.ai = AiState::Streaming(t);
                    }
                }
                _ => {}
            },
            TextEvent::Done(t) => self.ai = AiState::Done(t),
            TextEvent::Truncated(t) => self.ai = AiState::DoneIncomplete(t),
            TextEvent::NoText => self.ai = AiState::NoText,
            TextEvent::Error(_) => self.ai = AiState::Failed,
        }
        true
    }

    /// Si la lectura de la IA está terminada bien, su texto; si no, el
    /// OCR; si no, `None`. Sin rótulos ni notas.
    pub fn copy_all_text(&self) -> Option<String> {
        if let AiState::Done(t) | AiState::DoneIncomplete(t) = &self.ai {
            if !t.trim().is_empty() {
                return Some(t.trim().to_string());
            }
        }
        if let OcrState::Text(t) = &self.ocr {
            if !t.trim().is_empty() {
                return Some(t.trim().to_string());
            }
        }
        None
    }

    /// Texto plano para el RichEdit: OCR primero y lectura de la IA
    /// debajo en bloque rotulado. Nunca muestra `SIN_TEXTO`.
    pub fn render_text(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        let ocr = match &self.ocr {
            OcrState::Text(t) if !t.trim().is_empty() => Some(t.trim().to_string()),
            _ => None,
        };
        let ai = match &self.ai {
            AiState::Streaming(t) | AiState::Done(t) | AiState::DoneIncomplete(t) if !t.trim().is_empty() => Some(t.trim().to_string()),
            _ => None,
        };
        let ai_duplicate = matches!(&ai, Some(a) if ocr.as_deref().is_some_and(|o| same_text(o, a)));
        if let Some(o) = &ocr {
            out.push(i18n::t_current(i18n::Key::TextOcrLabel).to_string());
            out.push(o.clone());
        } else if !matches!(self.ocr, OcrState::Pending) && self.ai_is_terminal() && self.ai_text().is_none() {
            // Sin OCR ni lectura de IA que esperar: mensaje claro.
            if !matches!(self.ai, AiState::Failed) {
                out.push(i18n::t_current(i18n::Key::TextNoText).to_string());
            }
        }
        if self.ai_requested() && !ai_duplicate {
            match &self.ai {
                AiState::Checking => out.push(i18n::t_current(i18n::Key::CheckingVision).to_string()),
                AiState::Pending => out.push(i18n::t_current(i18n::Key::TextReadingAi).to_string()),
                AiState::Streaming(_) | AiState::Done(_) | AiState::DoneIncomplete(_) => {
                    if let Some(a) = &ai {
                        out.push(i18n::t_current(i18n::Key::TextAiLabel).to_string());
                        out.push(a.clone());
                        out.push(i18n::t_current(i18n::Key::TextAiNote).to_string());
                        if matches!(self.ai, AiState::DoneIncomplete(_)) {
                            out.push(i18n::t_current(i18n::Key::TextAiIncomplete).to_string());
                        }
                    }
                }
                AiState::Failed => out.push(i18n::t_current(i18n::Key::TextAiFailed).to_string()),
                _ => {}
            }
        }
        if out.is_empty() && matches!(self.ocr, OcrState::Pending) {
            // Aún no hay nada: si la IA ya va, su aviso; si no, vacío.
            if matches!(self.ai, AiState::Checking) {
                out.push(i18n::t_current(i18n::Key::CheckingVision).to_string());
            } else if matches!(self.ai, AiState::Pending) {
                out.push(i18n::t_current(i18n::Key::TextReadingAi).to_string());
            }
        }
        if let Some(model) = &self.vision_off_model {
            out.push(i18n::t_current(i18n::Key::VisionOffSuggestion).replace("{}", model));
        } else if self.no_vision_note && !self.ai_requested() {
            out.push(i18n::t_current(i18n::Key::TextNoVisionNote).to_string());
        }
        out.join("\n\n")
    }

    fn ai_requested(&self) -> bool {
        !matches!(self.ai, AiState::Idle)
    }

    fn ai_text(&self) -> Option<String> {
        match &self.ai {
            AiState::Streaming(t) | AiState::Done(t) | AiState::DoneIncomplete(t) if !t.trim().is_empty() => Some(t.clone()),
            _ => None,
        }
    }

    fn ai_is_terminal(&self) -> bool {
        matches!(self.ai, AiState::Idle | AiState::NoText | AiState::Failed)
            || self.ai_text().is_some_and(|_| matches!(self.ai, AiState::Done(_) | AiState::DoneIncomplete(_)))
    }
}

/// Igualdad salvo espacios: las rachas de blancos valen como uno.
fn same_text(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    norm(a) == norm(b)
}

// ---------- Disposición ----------

/// Ancho medido con la fuente pequeña de los botones owner-drawn.
pub fn button_width(text: &str, dpi: u32) -> i32 {
    unsafe {
        let dc = GetDC(None);
        if dc.0.is_null() {
            return scale(80, dpi);
        }
        let font = make_font(12, dpi, false);
        let mut t = wide(text);
        t.pop();
        let mut sz = SIZE { cx: 0, cy: 0 };
        let old = SelectObject(dc, font);
        let _ = GetTextExtentPoint32W(dc, &t, &mut sz);
        let _ = SelectObject(dc, old);
        let _ = DeleteObject(font);
        let _ = ReleaseDC(None, dc);
        sz.cx + scale(16, dpi)
    }
}

/// Vista de texto: «Volver» a la izquierda, «Activar» junto a ella
/// si hay, «Copiar todo» a la derecha; la vista ocupa el resto.
pub fn text_layout(
    client: RECT,
    dpi: u32,
    back_w: i32,
    copy_w: i32,
    activate_w: Option<i32>,
) -> (RECT, RECT, RECT, Option<RECT>) {
    let s = |v| scale(v, dpi);
    let (l, r) = (s(14), client.right - s(14));
    let row = RECT { left: l, top: s(10), right: r, bottom: s(38) };
    let view = RECT {
        left: l,
        top: s(46),
        right: r,
        bottom: (client.bottom - s(14)).max(s(47)),
    };
    let back = RECT { left: l, top: row.top, right: l + back_w.max(1), bottom: row.bottom };
    let copy = RECT { left: (r - copy_w.max(1)).max(back.right + s(8)), top: row.top, right: r, bottom: row.bottom };
    let activate = activate_w.and_then(|w| {
        let left = back.right + s(8);
        let right = left + w.max(1);
        (right + s(8) <= copy.left).then_some(RECT { left, top: row.top, right, bottom: row.bottom })
    });
    (view, back, copy, activate)
}

pub fn text_layout_measured(client: RECT, dpi: u32, activate: bool) -> (RECT, RECT, RECT, Option<RECT>) {
    let back_w = button_width(i18n::t_current(i18n::Key::TextBack), dpi);
    let copy_w = button_width(i18n::t_current(i18n::Key::TextCopyAll), dpi);
    let activate_w = activate.then(|| button_width(i18n::t_current(i18n::Key::TextActivate), dpi));
    text_layout(client, dpi, back_w, copy_w, activate_w)
}

// ---------- RichEdit plano ----------

/// Texto actual del RichEdit, con saltos `\n` (sin el `\r` de CRLF).
pub fn plain_text(view: HWND) -> String {
    let end = crate::chat::text_end_raw_pub(view);
    if end <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (end as usize) + 1];
    let tr = windows::Win32::UI::Controls::RichEdit::TEXTRANGEW {
        chrg: CHARRANGE { cpMin: 0, cpMax: end },
        lpstrText: windows::core::PWSTR(buf.as_mut_ptr()),
    };
    send(view, EM_GETTEXTRANGE, 0, &tr as *const _ as isize);
    let stop = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..stop]).replace("\r\n", "\n")
}

/// Sustituye todo el texto por texto plano sin mover la selección ni
/// el desplazamiento: se guardan antes y se restauran después, acotados
/// a la nueva longitud. Sin cambios, no toca el control.
pub fn set_plain_text_preserving(view: HWND, text: &str) {
    if plain_text(view).replace('\r', "") == text.replace('\r', "") {
        return;
    }
    unsafe {
        let mut sel = CHARRANGE::default();
        send(view, EM_EXGETSEL, 0, &mut sel as *mut _ as isize);
        let mut pos = POINT::default();
        send(view, EM_GETSCROLLPOS, 0, &mut pos as *mut _ as isize);
        send(view, WM_SETREDRAW, 0, 0);
        let w = wide(text);
        let st = SETTEXTEX { flags: ST_UNICODE, codepage: 1200 };
        send(view, EM_SETTEXTEX, &st as *const _ as usize, w.as_ptr() as isize);
        let end = crate::chat::text_end_raw_pub(view);
        let clamp = |v: i32| v.clamp(0, end.max(0));
        let range = CHARRANGE { cpMin: clamp(sel.cpMin), cpMax: clamp(sel.cpMax) };
        send(view, EM_EXSETSEL, 0, &range as *const _ as isize);
        send(view, EM_SETSCROLLPOS, 0, &mut pos as *mut _ as isize);
        send(view, WM_SETREDRAW, 1, 0);
        let _ = InvalidateRect(view, None, true);
    }
}

/// Pone el texto en el portapapeles como `CF_UNICODETEXT`.
/// `Err` con el mensaje del sistema si el portapapeles no se abre
/// o el bloque no se puede asignar, bloquear o entregar.
pub fn set_clipboard_text(text: &str) -> Result<(), String> {
    let w = wide(text);
    unsafe {
        use windows::Win32::System::DataExchange::*;
        use windows::Win32::System::Memory::*;
        if let Err(e) = OpenClipboard(HWND::default()) {
            return Err(e.message());
        }
        let _ = EmptyClipboard();
        let result = match GlobalAlloc(GMEM_MOVEABLE, (w.len() * 2).max(2)) {
            Ok(handle) => {
                let ptr = GlobalLock(handle).cast::<u16>();
                if ptr.is_null() {
                    Err("GlobalLock".into())
                } else {
                    std::ptr::copy_nonoverlapping(w.as_ptr(), ptr, w.len());
                    let _ = GlobalUnlock(handle);
                    SetClipboardData(13, HANDLE(handle.0)).map_err(|e| e.message()).map(|_| ())
                }
            }
            Err(e) => Err(e.message()),
        };
        let _ = CloseClipboard();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(ai: bool) -> State {
        State::new(1, ai, None, false)
    }

    #[test]
    fn ocr_primero_y_ia_debajo_rotulada() {
        let mut s = state(true);
        assert!(s.apply_ocr(1, Ok("Hola\nMundo".into())));
        assert!(s.apply_event(1, TextEvent::Done("Hola Mundo".into())));
        // Salvo espacios son lo mismo: solo una (la de Windows).
        let txt = s.render_text();
        assert!(txt.contains("OCR de Windows"));
        assert!(!txt.contains("Lectura de la IA"));
        assert_eq!(s.copy_all_text().as_deref(), Some("Hola Mundo"));
    }

    #[test]
    fn ia_distinta_queda_debajo_y_copia_todo_prefiere_la_ia() {
        let mut s = state(true);
        s.apply_ocr(1, Ok("OCR".into()));
        s.apply_event(1, TextEvent::Done("IA".into()));
        let txt = s.render_text();
        assert!(txt.contains("OCR de Windows"));
        assert!(txt.contains("Lectura de la IA"));
        assert!(txt.contains("IA"));
        assert_eq!(s.copy_all_text().as_deref(), Some("IA"));
    }

    #[test]
    fn error_de_la_ia_no_borra_el_ocr() {
        let mut s = state(true);
        s.apply_ocr(1, Ok("OCR".into()));
        s.apply_event(1, TextEvent::Error("boom".into()));
        assert!(s.render_text().contains("OCR"));
        assert_eq!(s.copy_all_text().as_deref(), Some("OCR"));
    }

    #[test]
    fn sin_texto_nunca_sin_texto() {
        let mut s = state(true);
        s.apply_ocr(1, Ok(String::new()));
        s.apply_event(1, TextEvent::NoText);
        let txt = s.render_text();
        assert!(!txt.contains("SIN_TEXTO"));
        assert!(txt.contains("No se encontró texto") || txt.contains("No text") || txt.contains("Non se atopou"));
        assert_eq!(s.copy_all_text(), None);
    }

    #[test]
    fn atrasada_y_cancelada_no_entran() {
        let mut s = state(true);
        assert!(!s.apply_event(2, TextEvent::Done("vieja".into())));
        assert!(!s.apply_ocr(99, Ok("viejo".into())));
        assert!(s.apply_event(1, TextEvent::Delta("nu".into())));
        assert!(s.apply_event(1, TextEvent::Delta("va".into())));
        assert!(s.render_text().contains("nuva"));
        assert_eq!(s.copy_all_text(), None);
    }

    #[test]
    fn vision_apagada_sugiere_y_sin_vision_avisa() {
        let mut s = State::new(1, false, Some("mi-modelo".into()), false);
        s.apply_ocr(1, Ok("texto".into()));
        assert!(s.render_text().contains("mi-modelo"));
        let mut s2 = State::new(1, false, None, true);
        s2.apply_ocr(1, Ok("texto".into()));
        assert!(s2.render_text().contains("pequeño") || s2.render_text().contains("Small") || s2.render_text().contains("pequeno"));
    }

    #[test]
    fn layout_sin_solapes_a_360_y_480() {
        for dpi in [96u32, 144, 192] {
            for w in [360, 480] {
                let client = RECT { left: 0, top: 0, right: scale(w, dpi), bottom: scale(420, dpi) };
                for activate in [false, true] {
                    let (view, back, copy, act) = text_layout_measured(client, dpi, activate);
                    assert!(back.right < copy.left, "dpi {dpi} w {w} act {activate}: {back:?} {copy:?}");
                    if let Some(a) = act {
                        assert!(back.right < a.left && a.right < copy.left, "dpi {dpi} w {w}: {back:?} {a:?} {copy:?}");
                    }
                    assert!(view.top >= back.bottom, "dpi {dpi}: {view:?} {back:?}");
                    assert!(view.right <= client.right - scale(14, dpi));
                }
            }
        }
    }

    #[test]
    fn truncated_avisos_y_copia() {
        let mut s = state(true);
        s.apply_ocr(1, Ok("OCR".into()));
        s.apply_event(1, TextEvent::Truncated("Texto cortado".into()));
        let txt = s.render_text();
        assert!(txt.contains("Texto cortado"));
        assert!(txt.contains("cortada") || txt.contains("cut") || txt.contains("cortada"));
        assert_eq!(s.copy_all_text().as_deref(), Some("Texto cortado"));
    }

    #[test]
    fn sonda_vision_descarta_solo_si_comprobado_no() {
        let mut s = State::new_with_ai(1, AiState::Checking, None, false);
        assert!(s.apply_vision_probe(1, Some(false)));
        assert_eq!(s.ai, AiState::Idle);
        assert!(!s.show_activate());
        assert!(s.render_text().contains("pequeño") || s.render_text().contains("Small") || s.render_text().contains("pequeno"));
        let mut s2 = State::new_with_ai(1, AiState::Checking, None, false);
        assert!(s2.apply_vision_probe(1, None));
        assert_eq!(s2.ai, AiState::Pending);
        assert!(!s2.apply_vision_probe(2, Some(false)));
    }

    #[test]
    fn activar_visible_con_envio_apagado_y_modelo_con_vision() {
        let s = State::new(1, false, Some("mi-modelo".into()), false);
        assert!(s.show_activate());
    }

    /// RichEdit oculto con datos ficticios: al añadir la lectura de la
    /// IA, la selección y el desplazamiento del usuario no se mueven.
    #[test]
    fn render_preserva_seleccion_y_desplazamiento() {
        use windows::{core::w, Win32::System::LibraryLoader::LoadLibraryW};
        // Carga `msftedit.dll` una vez, en exclusiva, como en `chat`.
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| unsafe {
            let _ = LoadLibraryW(w!("msftedit.dll"));
            if let Ok(parent) = CreateWindowExW(
                WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10,
                None, None, instance(), None,
            ) {
                if let Ok(view) = CreateWindowExW(
                    WINDOW_EX_STYLE(0), w!("RICHEDIT50W"), w!(""),
                    WINDOW_STYLE(WS_CHILD.0 | WS_VSCROLL.0 | (ES_MULTILINE | ES_READONLY) as u32),
                    0, 0, 10, 10, parent, None, instance(), None,
                ) {
                    let _ = DestroyWindow(view);
                }
                let _ = DestroyWindow(parent);
            }
        });
        let (parent, view) = unsafe {
            let parent = CreateWindowExW(
                WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP, 0, 0, 400, 200,
                None, None, instance(), None,
            )
            .expect("ventana oculta");
            // Fuera de pantalla para que el RichEdit calcule líneas.
            let _ = SetWindowPos(parent, None, -2000, -2000, 400, 200, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = ShowWindow(parent, SW_SHOWNORMAL);
            let view = CreateWindowExW(
                WINDOW_EX_STYLE(0), w!("RICHEDIT50W"), w!(""),
                WINDOW_STYLE(WS_CHILD.0 | WS_VSCROLL.0 | (ES_MULTILINE | ES_READONLY) as u32),
                0, 0, 400, 200, parent, None, instance(), None,
            )
            .expect("RichEdit oculto");
            (parent, view)
        };
        let initial: String = (0..120).map(|i| format!("Línea ficticia {i:03} (datos de prueba)")).collect::<Vec<_>>().join("\n");
        set_plain_text_preserving(view, &initial);
        // Selección en el OCR y desplazamiento hacia abajo.
        let sel = CHARRANGE { cpMin: 3, cpMax: 9 };
        send(view, EM_EXSETSEL, 0, &sel as *const _ as isize);
        for _ in 0..5 {
            send(view, WM_VSCROLL, SB_LINEDOWN.0 as usize, 0);
        }
        let read_state = |view: HWND| {
            let mut s = CHARRANGE::default();
            let mut p = POINT::default();
            send(view, EM_EXGETSEL, 0, &mut s as *mut _ as isize);
            send(view, EM_GETSCROLLPOS, 0, &mut p as *mut _ as isize);
            (s, p)
        };
        let (before_sel, before_pos) = read_state(view);
        assert_ne!(before_pos.y, 0, "el desplazamiento no se aplicó");
        // Llega la lectura de la IA debajo del OCR.
        set_plain_text_preserving(view, &format!("{initial}\n\nLectura ficticia de la IA"));
        let (after_sel, after_pos) = read_state(view);
        assert_eq!(after_sel, before_sel, "la selección se movió");
        assert_eq!(after_pos, before_pos, "el desplazamiento se movió");
        assert!(plain_text(view).contains("Lectura ficticia de la IA"));
        assert!(plain_text(view).contains("Línea ficticia 000"));
        unsafe {
            let _ = DestroyWindow(view);
            let _ = DestroyWindow(parent);
        }
    }
}
