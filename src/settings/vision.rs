//! Tarjeta de visión: estados comprobado/declarado, geometría y
//! la sonda real del botón «Comprobar».

use super::*;
use crate::{config::Config, llm};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum VisionUi {
    Yes,
    No,
    Unknown,
    /// Declarado solo texto pero sin comprobar: no se afirma que no
    /// vea imágenes; la primera captura lo comprobará.
    DeclaredTextOnly,
    Checking,
    /// Envío de la imagen desactivado, con el modelo comprobado o
    /// declarado como con visión.
    OffSees,
    /// Envío de la imagen desactivado sin saber si el modelo ve.
    Off,
}

impl VisionUi {
    fn title(self) -> String {
        match self {
            Self::Yes => crate::i18n::t_current(crate::i18n::Key::VisionHas).to_string(),
            Self::No => crate::i18n::t_current(crate::i18n::Key::VisionNo).to_string(),
            Self::Unknown => crate::i18n::t_current(crate::i18n::Key::VisionUnconfirmedCard).to_string(),
            Self::DeclaredTextOnly => crate::i18n::t_current(crate::i18n::Key::VisionUnconfirmedCard).to_string(),
            Self::Checking => crate::i18n::t_current(crate::i18n::Key::CheckingCard).to_string(),
            Self::OffSees | Self::Off => crate::i18n::t_current(crate::i18n::Key::VisionOffTitle).to_string(),
        }
    }
    fn subtitle(self) -> String {
        match self {
            Self::Yes => crate::i18n::t_current(crate::i18n::Key::SendImageSubtitle).to_string(),
            Self::No => crate::i18n::t_current(crate::i18n::Key::ReadOcrSubtitle).to_string(),
            Self::Unknown => crate::i18n::t_current(crate::i18n::Key::PressCheckSubtitle).to_string(),
            Self::DeclaredTextOnly => crate::i18n::t_current(crate::i18n::Key::FirstCaptureSubtitle).to_string(),
            Self::Checking => crate::i18n::t_current(crate::i18n::Key::ConsultingSubtitle).to_string(),
            Self::OffSees => crate::i18n::t_current(crate::i18n::Key::VisionOffSeesSubtitle).to_string(),
            Self::Off => crate::i18n::t_current(crate::i18n::Key::VisionOffSubtitle).to_string(),
        }
    }
    /// Verde = sí, ámbar = no (no es un error), gris = sin confirmar, acento = comprobando.
    fn color(self) -> COLORREF {
        match self {
            Self::Yes => theme::SUCCESS,
            Self::No => theme::WARN,
            Self::Unknown | Self::DeclaredTextOnly | Self::Off | Self::OffSees => theme::MUTED,
            Self::Checking => theme::ACCENT,
        }
    }
    fn bg(self) -> COLORREF {
        match self {
            Self::Yes => theme::VISION_YES_BG,
            Self::No => theme::VISION_NO_BG,
            _ => theme::VISION_UNKNOWN_BG,
        }
    }
    fn glyph(self) -> char {
        match self {
            Self::Yes => '\u{e73a}',
            Self::No => '\u{e8b1}',
            Self::Unknown | Self::DeclaredTextOnly | Self::Off | Self::OffSees => '\u{e78b}',
            Self::Checking => '\u{e838}',
        }
    }
}

/// Estado de visión para un endpoint y un modelo explícitos: el llamante
/// decide qué modelo mirar (en `CBN_SELCHANGE`, el seleccionado). Con el
/// envío desactivado manda el interruptor de la ventana: `Off` (o
/// `OffSees` si se sabe que el modelo ve), sin guardar nada.
pub(super) fn vision_state_for(endpoint: &str, model: &str, use_vision: bool) -> (VisionUi, Option<String>) {
    if CHECKING.get() {
        return (VisionUi::Checking, None);
    }
    if !use_vision {
        return (
            if matches!(vision_state_underlying(endpoint, model).0, VisionUi::Yes) {
                VisionUi::OffSees
            } else {
                VisionUi::Off
            },
            None,
        );
    }
    vision_state_underlying(endpoint, model)
}

/// Estado comprobado o declarado, sin mirar el interruptor.
pub(super) fn vision_state_underlying(endpoint: &str, model: &str) -> (VisionUi, Option<String>) {
    let key = format!("{}|{}", endpoint.trim(), model.trim());
    if let Some(checked) = Config::load().vision_checked.get(&key) {
        return if *checked { (VisionUi::Yes, Some(crate::i18n::t_current(crate::i18n::Key::CheckedOrigin).to_string())) } else { (VisionUi::No, Some(crate::i18n::t_current(crate::i18n::Key::CheckedOrigin).to_string())) };
    }
    if let Some(Some(declared)) = DECLARED.with_borrow(|d| d.get(&key).copied()) {
        return if declared {
            (VisionUi::Yes, Some(crate::i18n::t_current(crate::i18n::Key::DeclaredOrigin).to_string()))
        } else {
            // Declarado solo texto sin comprobar: no se afirma «sin
            // visión»; la primera captura lo comprobará.
            (VisionUi::DeclaredTextOnly, Some(crate::i18n::t_current(crate::i18n::Key::ServerTextOnlyOrigin).to_string()))
        };
    }
    (VisionUi::Unknown, None)
}

pub(super) fn vision_state(u: &Ui) -> (VisionUi, Option<String>) {
    vision_state_for(&window_text(u.endpoint), &window_text(u.model), u.vision_state)
}

pub(super) struct CardLayout {
    pub(super) icon: RECT,
    pub(super) title: RECT,
    pub(super) subtitle: RECT,
    pub(super) origin: RECT,
    pub(super) check: RECT,
}

/// Geometría de la tarjeta de visión (500×84 lógicos): icono de 32 px
/// centrado en vertical, título a y=14, subtítulo a y=38, origen a y=58
/// y «Comprobar» dentro, a la derecha y centrado; su ancho (en píxeles
/// físicos) se mide según su texto al crear la ventana.
pub(super) fn card_layout(rc: &RECT, dpi: u32, check_w: i32) -> CardLayout {
    let s = |v| scale(v, dpi);
    let h = rc.bottom - rc.top;
    let icon = RECT { left: rc.left + s(12), top: rc.top + (h - s(32)) / 2, right: rc.left + s(12) + s(32), bottom: rc.top + (h - s(32)) / 2 + s(32) };
    let check = RECT { left: rc.right - check_w - s(12), top: rc.top + (h - s(32)) / 2, right: rc.right - s(12), bottom: rc.top + (h - s(32)) / 2 + s(32) };
    let text_right = check.left - s(12);
    let x = rc.left + s(50);
    CardLayout {
        icon,
        title: RECT { left: x, top: rc.top + s(14), right: text_right, bottom: rc.top + s(34) },
        subtitle: RECT { left: x, top: rc.top + s(38), right: text_right, bottom: rc.top + s(56) },
        origin: RECT { left: x, top: rc.top + s(58), right: text_right, bottom: rc.top + s(76) },
        check,
    }
}

pub(super) extern "system" fn card_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_PAINT {
            let Some(u) = ui() else {
                return DefWindowProcW(h, msg, wp, lp);
            };
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            let (state, origin) = vision_state(&u);
            let lay = card_layout(&rc, u.dpi, scale(104, u.dpi));
            // Todo el rectángulo antes del redondeado: sin esto las
            // esquinas salen blancas (el rectángulo redondeado no las
            // rellena y WM_ERASEBKGND no pinta nada).
            theme::fill_rect_color(dc, &rc, theme::BG);
            theme::round_rect_bordered(dc, &rc, state.bg(), state.color(), scale(6, u.dpi));
            theme::round_rect_fill(dc, &lay.icon, state.color(), lay.icon.bottom - lay.icon.top);
            let ifont = theme::icon_font(u.dpi);
            theme::glyph(dc, ifont, state.glyph(), &lay.icon, COLORREF(0xffffff));
            let _ = DeleteObject(ifont);
            let title = state.title();
            theme::text(dc, u.title_font, &title, &lay.title, theme::FG, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            let subtitle = state.subtitle();
            theme::text(dc, u.small, &subtitle, &lay.subtitle, theme::MUTED, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            if let Some(o) = origin {
                theme::text(dc, u.origin_font, &o, &lay.origin, theme::MUTED, DT_SINGLELINE | DT_LEFT | DT_VCENTER | DT_NOPREFIX);
            }
            let _ = EndPaint(h, &ps);
            return LRESULT(1);
        }
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}

pub(super) fn update_vision_status() {
    if let Some(u) = ui() {
        let (state, _) = vision_state(&u);
        let title = state.title();
        set_text(u.card, &title);
        unsafe {
            let _ = InvalidateRect(u.card, None, true);
        }
    }
}

/// El chat activó el envío (guardándolo ya en disco): si Ajustes está
/// abierto, su interruptor y su tarjeta reflejan el cambio, para que un
/// «Guardar» posterior no lo vuelva a apagar.
pub(crate) fn vision_enabled_from_chat() {
    let Some(u) = ui() else { return };
    UI.with_borrow_mut(|state| {
        if let Some(s) = state.as_mut() {
            s.vision_state = true;
        }
    });
    unsafe {
        let _ = InvalidateRect(u.vision_on, None, true);
    }
    update_vision_status();
}

/// Actualiza la tarjeta con un endpoint y un modelo dados (sin releer los
/// controles, para que el seleccionado mande sobre el texto anterior).
pub(super) fn update_vision_for(u: &Ui, endpoint: &str, model: &str) {
    let (state, _) = vision_state_for(endpoint, model, u.vision_state);
    let title = state.title();
    set_text(u.card, &title);
    unsafe {
        let _ = InvalidateRect(u.card, None, true);
    }
}

pub(super) struct VisionProbe {
    pub(super) endpoint: String,
    pub(super) model: String,
    pub(super) outcome: llm::VisionCheck,
    pub(super) gen: u32,
}

pub(super) fn start_vision_check(u: Ui) {
    unsafe {
        if !IsWindowEnabled(u.check).as_bool() || CHECKING.get() {
            return;
        }
    }
    let Ok(cfg) = read(&u) else { return };
    if cfg.model.trim().is_empty() || cfg.endpoint.trim().is_empty() {
        set_note(&u, crate::i18n::t_current(crate::i18n::Key::EnterEndpointModelFirst), true);
        return;
    }
    CHECKING.set(true);
    let gen = CHECK_GEN.get().wrapping_add(1);
    CHECK_GEN.set(gen);
    update_vision_status();
    unsafe {
        let _ = EnableWindow(u.check, false);
    }
    let target = u.hwnd.0 as isize;
    let (endpoint, model) = (cfg.endpoint.clone(), cfg.model.clone());
    std::thread::spawn(move || {
        let probe = VisionProbe { endpoint, model, outcome: llm::probe_vision(&cfg), gen };
        post_box(HWND(target as *mut _), WM_APP_VISION, probe);
    });
}

