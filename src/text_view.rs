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
    /// Parado por el usuario: se conserva lo escrito.
    Stopped(String),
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

/// Tipo de un segmento: cuerpo leído, rótulo de origen o nota.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentKind {
    Body,
    Label,
    Note,
}

/// Fragmento del render con su tipo, para darle formato en el RichEdit
/// sin interpretar el texto leído: solo se le aplica color y negrita.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub kind: SegmentKind,
    pub text: String,
}

impl Segment {
    fn new(kind: SegmentKind, text: impl Into<String>) -> Self {
        Self { kind, text: text.into() }
    }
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

    /// Lectura de la IA en curso: mientras tanto se ofrece «Parar».
    pub fn is_busy(&self) -> bool {
        matches!(self.ai, AiState::Checking | AiState::Pending | AiState::Streaming(_))
    }

    /// Detiene la lectura conservando lo escrito y descarta el resto.
    pub fn stop_ai(&mut self) {
        match &self.ai {
            AiState::Streaming(t) => self.ai = AiState::Stopped(t.clone()),
            AiState::Pending | AiState::Checking => self.ai = AiState::Stopped(String::new()),
            _ => {}
        }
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
        if let AiState::Done(t) | AiState::DoneIncomplete(t) | AiState::Stopped(t) = &self.ai {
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

    /// Texto plano unido por `\n\n`, solo para las aserciones de
    /// los tests (la producción formatea los segmentos).
    #[cfg(test)]
    pub fn render_text(&self) -> String {
        self.render_segments().iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n\n")
    }

    /// Segmentos con su tipo para el formato del RichEdit: cuerpo en el
    /// color del tema, rótulos en acento y negrita, notas en `MUTED`.
    /// El texto leído se inserta tal cual: solo se le aplica formato.
    pub fn render_segments(&self) -> Vec<Segment> {
        let mut out: Vec<Segment> = Vec::new();
        let ocr = match &self.ocr {
            OcrState::Text(t) if !t.trim().is_empty() => Some(t.trim().to_string()),
            _ => None,
        };
        let ai = match &self.ai {
            AiState::Streaming(t) | AiState::Done(t) | AiState::DoneIncomplete(t) | AiState::Stopped(t) if !t.trim().is_empty() => Some(t.trim().to_string()),
            _ => None,
        };
        let ai_duplicate = matches!(&ai, Some(a) if ocr.as_deref().is_some_and(|o| same_text(o, a)));
        if let Some(o) = &ocr {
            out.push(Segment::new(SegmentKind::Label, i18n::t_current(i18n::Key::TextOcrLabel)));
            out.push(Segment::new(SegmentKind::Body, o));
        } else if !matches!(self.ocr, OcrState::Pending) && self.ai_is_terminal() && self.ai_text().is_none() {
            // Sin OCR ni lectura de IA que esperar: mensaje claro.
            if !matches!(self.ai, AiState::Failed) {
                out.push(Segment::new(SegmentKind::Note, i18n::t_current(i18n::Key::TextNoText)));
            }
        }
        if self.ai_requested() && !ai_duplicate {
            match &self.ai {
                AiState::Checking => out.push(Segment::new(SegmentKind::Note, i18n::t_current(i18n::Key::CheckingVision))),
                AiState::Pending => out.push(Segment::new(SegmentKind::Note, i18n::t_current(i18n::Key::TextReadingAi))),
                AiState::Streaming(_) | AiState::Done(_) | AiState::DoneIncomplete(_) | AiState::Stopped(_) => {
                    if let Some(a) = &ai {
                        out.push(Segment::new(SegmentKind::Label, i18n::t_current(i18n::Key::TextAiLabel)));
                        out.push(Segment::new(SegmentKind::Body, a));
                        out.push(Segment::new(SegmentKind::Note, i18n::t_current(i18n::Key::TextAiNote)));
                        if matches!(self.ai, AiState::DoneIncomplete(_)) {
                            out.push(Segment::new(SegmentKind::Note, i18n::t_current(i18n::Key::TextAiIncomplete)));
                        }
                        if matches!(self.ai, AiState::Stopped(_)) {
                            out.push(Segment::new(SegmentKind::Note, i18n::t_current(i18n::Key::AnswerStopped)));
                        }
                    } else if matches!(self.ai, AiState::Stopped(_)) {
                        out.push(Segment::new(SegmentKind::Note, i18n::t_current(i18n::Key::AnswerStopped)));
                    }
                }
                AiState::Failed => out.push(Segment::new(SegmentKind::Note, i18n::t_current(i18n::Key::TextAiFailed))),
                _ => {}
            }
        }
        if out.is_empty() && matches!(self.ocr, OcrState::Pending) {
            // Aún no hay nada: si la IA ya va, su aviso; si no, vacío.
            if matches!(self.ai, AiState::Checking) {
                out.push(Segment::new(SegmentKind::Note, i18n::t_current(i18n::Key::CheckingVision)));
            } else if matches!(self.ai, AiState::Pending) {
                out.push(Segment::new(SegmentKind::Note, i18n::t_current(i18n::Key::TextReadingAi)));
            }
        }
        if let Some(model) = &self.vision_off_model {
            // Con «Activar» visible no se manda a Ajustes: se pulsa ahí.
            let text = if self.show_activate() {
                i18n::t_current(i18n::Key::TextVisionOffActivate).replace("{}", model)
            } else {
                i18n::t_current(i18n::Key::VisionOffSuggestion).replace("{}", model)
            };
            out.push(Segment::new(SegmentKind::Note, &text));
        } else if self.no_vision_note && !self.ai_requested() {
            out.push(Segment::new(SegmentKind::Note, i18n::t_current(i18n::Key::TextNoVisionNote)));
        }
        out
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
            || self.ai_text().is_some_and(|_| matches!(self.ai, AiState::Done(_) | AiState::DoneIncomplete(_) | AiState::Stopped(_)))
    }
}

/// Igualdad salvo espacios: las rachas de blancos valen como uno.
fn same_text(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    norm(a) == norm(b)
}

// ---------- Disposición ----------

/// Ancho del texto solo, con la fuente pequeña de los botones
/// owner-drawn. `None` si no se pudo medir (sin DC).
fn text_width_measured(text: &str, dpi: u32) -> Option<i32> {
    unsafe {
        let dc = GetDC(None);
        if dc.0.is_null() {
            return None;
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
        Some(sz.cx)
    }
}

/// Ancho medido con la fuente pequeña de los botones owner-drawn.
pub fn button_width(text: &str, dpi: u32) -> i32 {
    text_width_measured(text, dpi).map_or_else(|| scale(80, dpi), |w| w + scale(16, dpi))
}

/// Ancho del grupo «texto + hueco + icono» de «Parar»: hueco `s(8)`
/// y cuadrado de `s(10)`. El botón entero mide el grupo más `s(8)`
/// de relleno a cada lado.
pub fn stop_content_width(text_w: i32, dpi: u32) -> i32 {
    text_w + scale(8, dpi) + scale(10, dpi)
}

pub fn stop_button_width(text: &str, dpi: u32) -> i32 {
    text_width_measured(text, dpi).map_or_else(|| scale(80, dpi), |w| stop_content_width(w, dpi) + 2 * scale(8, dpi))
}

/// Rectángulos del grupo de «Parar» centrado juntos en `r`: el texto
/// y, tras el hueco, el cuadrado. Sin solape: el texto acaba `s(8)`
/// antes de que empiece el icono.
pub fn stop_group_rect(r: RECT, text_w: i32, dpi: u32) -> (RECT, RECT) {
    let content = stop_content_width(text_w, dpi);
    let left = r.left + ((r.right - r.left - content) / 2).max(0);
    let sq = scale(10, dpi);
    let icon = RECT {
        left: left + text_w + scale(8, dpi),
        top: (r.top + r.bottom - sq) / 2,
        right: left + text_w + scale(8, dpi) + sq,
        bottom: (r.top + r.bottom + sq) / 2,
    };
    (RECT { left, top: r.top, right: left + text_w, bottom: r.bottom }, icon)
}

/// Vista de texto: «Volver» a la izquierda, «Activar» junto a ella
/// si hay, «Copiar todo» a la derecha; la vista ocupa el resto. Con
/// error en curso, la vista baja para dejar una línea fuera del texto.
pub fn text_layout(
    client: RECT,
    dpi: u32,
    back_w: i32,
    copy_w: i32,
    activate_w: Option<i32>,
    show_error: bool,
) -> (RECT, RECT, RECT, Option<RECT>, Option<RECT>) {
    let s = |v| scale(v, dpi);
    let (l, r) = (s(14), client.right - s(14));
    let row = RECT { left: l, top: s(10), right: r, bottom: s(38) };
    let (view_top, error) = if show_error {
        (s(70), Some(RECT { left: l, top: s(40), right: r, bottom: s(64) }))
    } else {
        (s(46), None)
    };
    let view = RECT {
        left: l,
        top: view_top,
        right: r,
        bottom: (client.bottom - s(14)).max(view_top + 1),
    };
    let back = RECT { left: l, top: row.top, right: l + back_w.max(1), bottom: row.bottom };
    let copy = RECT { left: (r - copy_w.max(1)).max(back.right + s(8)), top: row.top, right: r, bottom: row.bottom };
    let activate = activate_w.and_then(|w| {
        let left = back.right + s(8);
        let right = left + w.max(1);
        (right + s(8) <= copy.left).then_some(RECT { left, top: row.top, right, bottom: row.bottom })
    });
    (view, back, copy, activate, error)
}

pub fn text_layout_measured(client: RECT, dpi: u32, activate: bool, show_error: bool) -> (RECT, RECT, RECT, Option<RECT>, Option<RECT>) {
    let back_w = button_width(i18n::t_current(i18n::Key::TextBack), dpi);
    let copy_w = button_width(i18n::t_current(i18n::Key::TextCopyAll), dpi);
    let activate_w = activate.then(|| button_width(i18n::t_current(i18n::Key::TextActivate), dpi));
    text_layout(client, dpi, back_w, copy_w, activate_w, show_error)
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

/// Formato de un segmento: fuente del tema (`Segoe UI`) a 200 twips
/// (10 pt, como el cuerpo de la conversación en `\fs20`), cuerpo en
/// `FG`, rótulos en acento y negrita, notas en `MUTED`. Sin fondo
/// propio: el fondo de selección del control queda intacto.
fn charformat(kind: SegmentKind) -> CHARFORMAT2W {
    let mut cf = CHARFORMAT2W::default();
    cf.Base.cbSize = std::mem::size_of::<CHARFORMAT2W>() as u32;
    cf.Base.dwMask = CFM_FACE | CFM_SIZE | CFM_COLOR | CFM_BOLD;
    cf.Base.dwEffects = if kind == SegmentKind::Label { CFE_BOLD } else { CFE_EFFECTS(0) };
    cf.Base.yHeight = 200;
    cf.Base.crTextColor = match kind {
        SegmentKind::Body => FG,
        SegmentKind::Label => ACCENT,
        SegmentKind::Note => MUTED,
    };
    cf.Base.bCharSet = DEFAULT_CHARSET;
    let face = wide("Segoe UI");
    cf.Base.szFaceName[..face.len() - 1].copy_from_slice(&face[..face.len() - 1]);
    cf
}

/// Texto de un segmento en las unidades del control: cada salto
/// (`\r\n`, `\r` o `\n`) es un único carácter, no dos.
fn normalized_segment_text(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Segmentos con los saltos normalizados, como los escribe el
/// RichEdit: sin esto, un `\r\n` del texto leído contaría dos
/// unidades en el rango pero una en el control.
fn normalized_segments(segments: &[Segment]) -> Vec<Segment> {
    segments
        .iter()
        .map(|s| Segment { kind: s.kind, text: normalized_segment_text(&s.text) })
        .collect()
}

/// Rangos de caracteres del texto unido con `\n\n`: en UTF-16, un
/// salto vale una unidad dentro de los segmentos y el separador
/// vale dos. Contar el salto como dos desplazaba cada segmento
/// siguiente y el formato caía sobre los caracteres vecinos.
fn segment_ranges(segments: &[Segment]) -> Vec<(SegmentKind, CHARRANGE)> {
    let mut out = Vec::with_capacity(segments.len());
    let mut start = 0;
    for (i, seg) in normalized_segments(segments).iter().enumerate() {
        let len = seg.text.encode_utf16().count() as i32;
        out.push((seg.kind, CHARRANGE { cpMin: start, cpMax: start + len }));
        start += len + if i + 1 < segments.len() { 2 } else { 0 };
    }
    out
}

/// Aplica el formato por defecto (cuerpo) a todo el contenido, sin
/// tocar el texto: al crear la vista y tras cada sustitución.
pub fn apply_default_charformat(view: HWND) {
    let cf = charformat(SegmentKind::Body);
    send(view, EM_SETCHARFORMAT, SCF_DEFAULT as usize, &cf as *const _ as isize);
    send(view, EM_SETCHARFORMAT, SCF_ALL as usize, &cf as *const _ as isize);
}

/// Sustituye todo el texto por segmentos con su formato sin mover la
/// selección ni el desplazamiento: se guardan antes y se restauran
/// después, acotados a la nueva longitud. Sin cambios, no toca el
/// control (el formato ya aplicado se mantiene).
pub fn set_segments_preserving(view: HWND, segments: &[Segment]) {
    let normalized = normalized_segments(segments);
    let text = normalized.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n\n");
    if plain_text(view) == text {
        return;
    }
    unsafe {
        let mut sel = CHARRANGE::default();
        send(view, EM_EXGETSEL, 0, &mut sel as *mut _ as isize);
        let mut pos = POINT::default();
        send(view, EM_GETSCROLLPOS, 0, &mut pos as *mut _ as isize);
        send(view, WM_SETREDRAW, 0, 0);
        let w = wide(&text);
        let st = SETTEXTEX { flags: ST_UNICODE, codepage: 1200 };
        send(view, EM_SETTEXTEX, &st as *const _ as usize, w.as_ptr() as isize);
        apply_default_charformat(view);
        for (kind, range) in segment_ranges(segments) {
            if kind == SegmentKind::Body {
                continue;
            }
            send(view, EM_EXSETSEL, 0, &range as *const _ as isize);
            let cf = charformat(kind);
            send(view, EM_SETCHARFORMAT, SCF_SELECTION as usize, &cf as *const _ as isize);
        }
        let end = crate::chat::text_end_raw_pub(view);
        let clamp = |v: i32| v.clamp(0, end.max(0));
        let range = CHARRANGE { cpMin: clamp(sel.cpMin), cpMax: clamp(sel.cpMax) };
        send(view, EM_EXSETSEL, 0, &range as *const _ as isize);
        send(view, EM_SETSCROLLPOS, 0, &mut pos as *mut _ as isize);
        send(view, WM_SETREDRAW, 1, 0);
        let _ = InvalidateRect(view, None, true);
    }
}

/// Formato efectivo del primer carácter del rango, con `SCF_SELECTION`:
/// solo para el test de contraste.
#[cfg(test)]
pub(crate) fn charformat_at(view: HWND, range: CHARRANGE) -> CHARFORMAT2W {
    let mut cf = CHARFORMAT2W::default();
    cf.Base.cbSize = std::mem::size_of::<CHARFORMAT2W>() as u32;
    send(view, EM_EXSETSEL, 0, &range as *const _ as isize);
    send(view, EM_GETCHARFORMAT, SCF_SELECTION as usize, &mut cf as *mut _ as isize);
    cf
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
    fn parar_texto_e_icono_centrados_juntos_sin_solape() {
        for lang in [i18n::LanguageCode::En, i18n::LanguageCode::Es, i18n::LanguageCode::Gl] {
            let text = i18n::t(lang, i18n::Key::Stop);
            for dpi in [96u32, 144, 192] {
                let text_w = text_width_measured(text, dpi).unwrap_or_else(|| panic!("{lang:?} dpi {dpi}: no se midió «{text}»"));
                let w = stop_button_width(text, dpi);
                assert_eq!(w, stop_content_width(text_w, dpi) + 2 * scale(8, dpi), "{lang:?} dpi {dpi}");
                assert!(w > button_width(text, dpi), "{lang:?} dpi {dpi}: el ancho debe incluir el icono");
                let r = RECT { left: 0, top: 0, right: w, bottom: scale(28, dpi) };
                let (text_r, icon) = stop_group_rect(r, text_w, dpi);
                assert_eq!(icon.left, text_r.right + scale(8, dpi), "{lang:?} dpi {dpi}: hueco texto-icono");
                assert_eq!(icon.right - icon.left, scale(10, dpi));
                assert!(text_r.right <= icon.left, "{lang:?} dpi {dpi}: solape texto/icono");
                assert!(text_r.left >= r.left && icon.right <= r.right);
                // Centrados juntos: huecos izquierdo y derecho casi iguales.
                let (margin_l, margin_r) = (text_r.left - r.left, r.right - icon.right);
                assert!((margin_l - margin_r).abs() <= 1, "{lang:?} dpi {dpi}: grupo no centrado ({margin_l} vs {margin_r})");
                // Icono centrado verticalmente.
                assert!(((icon.top + icon.bottom) - (r.top + r.bottom)).abs() <= 1);
            }
        }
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
    fn stop_ai_conserva_lo_escrito_y_marca_detenida() {
        let mut s = State::new(1, true, None, false);
        s.apply_ocr(1, Ok("ocr".into()));
        assert!(s.apply_event(1, TextEvent::Delta("par".into())));
        assert!(s.apply_event(1, TextEvent::Delta("cial".into())));
        assert!(s.is_busy());
        s.stop_ai();
        assert!(!s.is_busy());
        assert!(s.render_text().contains("parcial"), "{}", s.render_text());
        assert!(s.render_text().contains("ocr"), "{}", s.render_text());
        // Marcada como detenida, sin «Lendo…» ni «Lendo coa IA…».
        assert!(s.render_text().to_lowercase().contains("deten") || s.render_text().contains("stopped"), "{}", s.render_text());
        assert_eq!(s.copy_all_text(), Some("parcial".to_string()));
        // Un evento tardío de la generación vieja no revive la lectura.
        assert!(s.apply_event(1, TextEvent::Delta("viejo".into())));
        assert!(!s.render_text().contains("viejo"));
    }

    #[test]
    fn vision_apagada_sugiere_y_sin_vision_avisa() {
        let mut s = State::new(1, false, Some("mi-modelo".into()), false);
        s.apply_ocr(1, Ok("texto".into()));
        assert!(s.render_text().contains("mi-modelo"));
        // Con «Activar» visible se pulsa ahí, no se va a Ajustes.
        assert!(s.render_text().contains("«Activar»"), "{}", s.render_text());
        assert!(!s.render_text().contains("Ajustes"));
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
                    for show_error in [false, true] {
                        let (view, back, copy, act, error) = text_layout_measured(client, dpi, activate, show_error);
                        assert!(back.right < copy.left, "dpi {dpi} w {w} act {activate}: {back:?} {copy:?}");
                        if let Some(a) = act {
                            assert!(back.right < a.left && a.right < copy.left, "dpi {dpi} w {w}: {back:?} {a:?} {copy:?}");
                        }
                        assert_eq!(error.is_some(), show_error, "dpi {dpi} err {show_error}");
                        if let Some(e) = error {
                            assert!(e.top > back.bottom && e.bottom <= view.top, "dpi {dpi}: {e:?} {view:?}");
                        }
                        assert!(view.top >= back.bottom, "dpi {dpi}: {view:?} {back:?}");
                        assert!(view.right <= client.right - scale(14, dpi));
                    }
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

    /// Rangos en UTF-16: un salto vale una unidad dentro del
    /// segmento y el separador `\n\n` vale dos; `\r\n` y `\r` se
    /// normalizan a un solo salto y el emoji ocupa dos unidades.
    #[test]
    fn rangos_utf16_un_salto_es_una_unidad() {
        let segments = vec![
            Segment::new(SegmentKind::Label, "AB\nCD"),
            Segment::new(SegmentKind::Body, "😀\r\nx\ry"),
            Segment::new(SegmentKind::Note, "fin"),
        ];
        assert_eq!(
            segment_ranges(&segments),
            vec![
                (SegmentKind::Label, CHARRANGE { cpMin: 0, cpMax: 5 }),
                (SegmentKind::Body, CHARRANGE { cpMin: 7, cpMax: 13 }),
                (SegmentKind::Note, CHARRANGE { cpMin: 15, cpMax: 18 }),
            ]
        );
    }

    /// Sin segmentos, sin rango; un segmento vacío no desplaza al
    /// siguiente salvo el separador.
    #[test]
    fn rangos_segmento_vacio_solo_cuenta_separador() {
        assert!(segment_ranges(&[]).is_empty());
        assert_eq!(
            segment_ranges(&[Segment::new(SegmentKind::Label, ""), Segment::new(SegmentKind::Note, "x")]),
            vec![
                (SegmentKind::Label, CHARRANGE { cpMin: 0, cpMax: 0 }),
                (SegmentKind::Note, CHARRANGE { cpMin: 2, cpMax: 3 }),
            ]
        );
    }

    /// Contraste WCAG de un `COLORREF` (0x00BBGGRR) contra otro.
    fn contrast(a: COLORREF, b: COLORREF) -> f64 {
        let lum = |c: COLORREF| {
            let f = |v: u8| {
                let v = v as f64 / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * f(c.0 as u8) + 0.7152 * f((c.0 >> 8) as u8) + 0.0722 * f((c.0 >> 16) as u8)
        };
        let (l1, l2) = (lum(a), lum(b));
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    /// El formato aplicado se lee con `EM_GETCHARFORMAT`: cuerpo en
    /// `FG`, rótulo en acento y negrita, nota en `MUTED`, todos a
    /// 200 twips y con contraste ≥ 4,5:1 contra el fondo.
    #[test]
    fn formato_por_segmentos_contraste_sobre_fondo() {
        use windows::{core::w, Win32::System::LibraryLoader::LoadLibraryW};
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
        let segments = vec![
            Segment::new(SegmentKind::Label, "OCR de Windows"),
            Segment::new(SegmentKind::Body, "Hola\nmundo"),
            Segment::new(SegmentKind::Note, "Una nota atenuada"),
        ];
        set_segments_preserving(view, &segments);
        let ranges = segment_ranges(&segments);
        let checks: [(&str, usize, COLORREF, bool); 3] = [
            ("rótulo", 0, ACCENT, true),
            ("cuerpo", 1, FG, false),
            ("nota", 2, MUTED, false),
        ];
        for (name, i, expected, bold) in checks {
            let (kind, range) = ranges[i];
            let cf = charformat_at(view, range);
            assert_eq!(cf.Base.crTextColor, expected, "{name}: color {kind:?}");
            assert_eq!(cf.Base.yHeight, 200, "{name}: tamaño");
            assert_eq!(cf.Base.dwEffects.0 & CFE_BOLD.0 != 0, bold, "{name}: negrita");
            assert!(contrast(cf.Base.crTextColor, BG) >= 4.5, "{name}: contraste");
        }
        // Sin cambios, no se reescribe: el formato se conserva.
        set_segments_preserving(view, &segments);
        assert_eq!(charformat_at(view, ranges[1].1).Base.crTextColor, FG);
        unsafe {
            let _ = DestroyWindow(view);
            let _ = DestroyWindow(parent);
        }
    }

    /// Formato del primer y del último carácter de cada segmento
    /// con varias líneas, `\r\n` y emoji: si los rangos contaran
    /// un salto como dos, el formato caería fuera del segmento.
    #[test]
    fn formato_primer_y_ultimo_caracter_con_saltos_y_emoji() {
        use windows::{core::w, Win32::System::LibraryLoader::LoadLibraryW};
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
        let segments = vec![
            Segment::new(SegmentKind::Label, "Lectura de la IA\nsegunda línea"),
            Segment::new(SegmentKind::Body, "Primera línea\r\nSegunda 😀 línea\nTercera"),
            Segment::new(SegmentKind::Label, "Otra lectura\r\n😀 fin"),
            Segment::new(SegmentKind::Note, "Nota final\r\n😀"),
        ];
        set_segments_preserving(view, &segments);
        let ranges = segment_ranges(&segments);
        assert_eq!(ranges.len(), segments.len());
        for ((kind, range), seg) in ranges.iter().zip(segments.iter()) {
            assert_eq!(kind, &seg.kind);
            assert!(range.cpMax > range.cpMin, "{seg:?} sin caracteres");
            let (expected, bold) = match kind {
                SegmentKind::Label => (ACCENT, true),
                SegmentKind::Body => (FG, false),
                SegmentKind::Note => (MUTED, false),
            };
            for pos in [range.cpMin, range.cpMax - 1] {
                let cf = charformat_at(view, CHARRANGE { cpMin: pos, cpMax: pos + 1 });
                assert_eq!(cf.Base.crTextColor, expected, "{seg:?} pos {pos}: {kind:?}");
                assert_eq!(cf.Base.yHeight, 200, "{seg:?} pos {pos}: tamaño");
                assert_eq!(cf.Base.dwEffects.0 & CFE_BOLD.0 != 0, bold, "{seg:?} pos {pos}: negrita");
            }
        }
        unsafe {
            let _ = DestroyWindow(view);
            let _ = DestroyWindow(parent);
        }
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
        let body = |t: &str| vec![Segment::new(SegmentKind::Body, t.to_string())];
        set_segments_preserving(view, &body(&initial));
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
        set_segments_preserving(view, &body(&format!("{initial}\n\nLectura ficticia de la IA")));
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
