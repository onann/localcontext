use crate::{config::Config, history::Conversation, theme, util::*};
use std::cell::RefCell;

type MenuFonts = (u32, (HFONT, HFONT, HFONT));
use windows::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::*, HiDpi::*, WindowsAndMessaging::*},
};

pub use crate::monitors::ID_FULLSCREEN;
pub const ID_CAPTURE: usize = 1;
pub const ID_SETTINGS: usize = 2;
pub const ID_AUTOSTART: usize = 3;
pub const ID_CLEAR: usize = 4;
pub const ID_EXIT: usize = 5;
pub const ID_CLOSE_ALL: usize = 6;
pub const ID_FIND: usize = 7;
pub const ID_HISTORY: usize = 100;
pub const ID_OPEN: usize = 200;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VisionState {
    Yes,
    No,
    Unknown,
    DeclaredTextOnly,
    Off,
}

impl VisionState {
    pub fn from_config(cfg: &Config) -> Self {
        Self::from_knowledge(cfg.use_vision, &crate::llm::knowledge(cfg))
    }

    pub fn from_knowledge(use_vision: bool, knowledge: &crate::llm::VisionKnowledge) -> Self {
        if !use_vision {
            return Self::Off;
        }
        match knowledge {
            crate::llm::VisionKnowledge::Checked(true) | crate::llm::VisionKnowledge::Declared(true) => Self::Yes,
            crate::llm::VisionKnowledge::Checked(false) => Self::No,
            crate::llm::VisionKnowledge::Declared(false) => Self::DeclaredTextOnly,
            crate::llm::VisionKnowledge::Unknown => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Yes => crate::i18n::t_current(crate::i18n::Key::VisionWith),
            Self::No => crate::i18n::t_current(crate::i18n::Key::VisionWithout),
            Self::Unknown | Self::DeclaredTextOnly => crate::i18n::t_current(crate::i18n::Key::VisionUnconfirmed),
            Self::Off => crate::i18n::t_current(crate::i18n::Key::VisionOffMenu),
        }
    }

    pub fn color(self) -> COLORREF {
        match self {
            Self::Yes => theme::SUCCESS,
            Self::No => theme::WARN,
            Self::Unknown | Self::DeclaredTextOnly | Self::Off => theme::MUTED,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Row {
    Header { model: String, vision: VisionState },
    Capture { hotkey: String },
    FullScreenPopup,
    FullScreenSingle,
    FullScreenMonitor { number: usize, rect: RECT, primary: bool },
    AllScreens { count: usize },
    HistoryPopup,
    Find,
    History { title: String, time: String },
    HistoryEmpty,
    OpenPopup,
    Open { title: String, time: String },
    OpenEmpty,
    CloseAll,
    Separator,
    Settings,
    Autostart { on: bool },
    Clear,
    Exit,
}

thread_local! {
    static ROWS: RefCell<Vec<Row>> = const { RefCell::new(Vec::new()) };
    static BACK: std::cell::Cell<HBRUSH> = const { std::cell::Cell::new(HBRUSH(std::ptr::null_mut())) };
    static MENU_DPI: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static FONTS: RefCell<Option<MenuFonts>> = const { RefCell::new(None) };
    /// Rangos `(menú, inicio, fin)` dentro de `ROWS` para `menu_char`.
    static RANGES: RefCell<Vec<(HMENU, usize, usize)>> = const { RefCell::new(Vec::new()) };
    static MENU_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CURRENT_MENU: std::cell::Cell<HMENU> = const { std::cell::Cell::new(HMENU(std::ptr::null_mut())) };
    static PENDING_CAPTURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FULLSCREEN_MONITORS: RefCell<Vec<crate::monitors::Monitor>> = const { RefCell::new(Vec::new()) };
    static PENDING_FULLSCREEN: RefCell<Option<crate::monitors::FullscreenChoice>> = const { RefCell::new(None) };
}

pub fn is_open() -> bool {
    MENU_OPEN.with(|c| c.get())
}

pub fn end_for_capture() -> bool {
    if !is_open() {
        return false;
    }
    PENDING_CAPTURE.with(|c| c.set(true));
    let m = CURRENT_MENU.with(|c| c.get());
    if !m.0.is_null() {
        unsafe {
            let _ = EndMenu();
        }
    }
    true
}

pub fn take_pending_capture() -> bool {
    PENDING_CAPTURE.with(|c| {
        let pending = c.get();
        c.set(false);
        pending
    })
}

pub fn take_pending_fullscreen() -> Option<crate::monitors::FullscreenChoice> {
    PENDING_FULLSCREEN.with_borrow_mut(|p| p.take())
}

fn rows() -> Vec<Row> {
    ROWS.with_borrow(|r| r.clone())
}

fn menu_dpi() -> u32 {
    let d = MENU_DPI.get();
    if d != 0 {
        d
    } else {
        system_dpi()
    }
}

fn cursor_dpi() -> u32 {
    unsafe {
        let mut p = POINT::default();
        if GetCursorPos(&mut p).is_err() {
            return system_dpi();
        }
        let mon = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        if mon.0.is_null() {
            return system_dpi();
        }
        let (mut x, mut y) = (0u32, 0u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_ok() && x != 0 {
            return x;
        }
        system_dpi()
    }
}

fn fonts(dpi: u32) -> (HFONT, HFONT, HFONT) {
    if let Some((d, f)) = FONTS.with_borrow(|f| *f) {
        if d == dpi {
            return f;
        }
        clear_fonts();
    }
    let f = unsafe {
        (
            make_font(13, dpi, true),
            make_font(12, dpi, false),
            theme::icon_font(dpi),
        )
    };
    FONTS.with_borrow_mut(|slot| *slot = Some((dpi, f)));
    f
}

fn clear_fonts() {
    if let Some((_, (a, b, c))) = FONTS.with_borrow_mut(|slot| slot.take()) {
        unsafe {
            let _ = DeleteObject(a);
            let _ = DeleteObject(b);
            let _ = DeleteObject(c);
        }
    }
}

#[cfg(test)]
pub fn test_rows() -> Vec<Row> {
    vec![
        Row::Header { model: "modelo-ficticio".into(), vision: VisionState::Yes },
        Row::Capture { hotkey: "Ctrl+Shift+Space".into() },
        Row::FullScreenSingle,
        Row::HistoryPopup,
        Row::OpenPopup,
        Row::Separator,
        Row::Settings,
        Row::Autostart { on: true },
        Row::Separator,
        Row::Exit,
    ]
}

#[cfg(test)]
pub fn test_history_rows() -> Vec<Row> {
    vec![
        Row::History { title: "Conversación ficticia con un título bastante largo".into(), time: "28/12 19:40".into() },
        Row::History { title: "Segunda captura de prueba".into(), time: "27/12 10:15".into() },
        Row::Separator,
        Row::Find,
        Row::Clear,
    ]
}

#[cfg(test)]
pub fn test_open_rows() -> Vec<Row> {
    vec![
        Row::Open { title: "Conversación ficticia con un título bastante largo".into(), time: "28/12 19:40".into() },
        Row::Open { title: "Segunda captura de prueba".into(), time: "27/12 10:15".into() },
        Row::Separator,
        Row::CloseAll,
    ]
}

fn row_id(row: &Row) -> usize {
    match row {
        Row::Capture { .. } => ID_CAPTURE,
        Row::Find => ID_FIND,
        Row::FullScreenSingle => ID_FULLSCREEN,
        Row::History { .. } => 0,
        Row::Settings => ID_SETTINGS,
        Row::Autostart { .. } => ID_AUTOSTART,
        Row::Clear => ID_CLEAR,
        Row::CloseAll => ID_CLOSE_ALL,
        Row::Exit => ID_EXIT,
        _ => 0,
    }
}

fn is_disabled(row: &Row) -> bool {
    matches!(row, Row::Header { .. } | Row::HistoryEmpty | Row::OpenEmpty)
}

unsafe fn insert(menu: HMENU, row: &Row, index: usize, id: usize, submenu: Option<HMENU>) {
    let mut mi = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_TYPE | MIIM_ID | MIIM_DATA | MIIM_STATE,
        fType: if matches!(row, Row::Separator) { MFT_SEPARATOR | MFT_OWNERDRAW } else { MFT_OWNERDRAW },
        wID: id as u32,
        dwItemData: index + 1,
        fState: if is_disabled(row) {
            MFS_DISABLED | MFS_GRAYED
        } else if matches!(row, Row::Autostart { on: true }) {
            MFS_CHECKED
        } else {
            MENU_ITEM_STATE(0)
        },
        ..Default::default()
    };
    if let Some(sub) = submenu {
        mi.fMask |= MIIM_SUBMENU;
        mi.hSubMenu = sub;
    }
    let _ = InsertMenuItemW(menu, u32::MAX, true, &mi);
}

fn apply_dark(menu: HMENU) {
    unsafe {
        let brush = BACK.get();
        let brush = if brush.0.is_null() {
            let b = CreateSolidBrush(theme::PANEL);
            BACK.set(b);
            b
        } else {
            brush
        };
        let info = MENUINFO {
            cbSize: size_of::<MENUINFO>() as u32,
            fMask: MIM_BACKGROUND | MIM_APPLYTOSUBMENUS,
            hbrBack: brush,
            ..Default::default()
        };
        let _ = SetMenuInfo(menu, &info);
    }
}

pub fn build(owner: HWND, convs: &[Conversation], open_convs: &[Conversation], autostart: bool, hotkey: &str) -> (HMENU, HMENU, HMENU, HMENU) {
    unsafe {
        MENU_DPI.set(cursor_dpi());
        let cfg = Config::load();
        // Pantallas en cada apertura: una sola usa un renglón directo y dos
        // o más abren un submenú, con la fila «todas» al final.
        let monitors = crate::monitors::enumerate_monitors();
        FULLSCREEN_MONITORS.with_borrow_mut(|v| *v = monitors.clone());
        let mut full_rows: Vec<Row> = Vec::new();
        if monitors.len() >= 2 {
            for (i, mon) in monitors.iter().enumerate() {
                full_rows.push(Row::FullScreenMonitor { number: i + 1, rect: mon.rect, primary: mon.primary });
            }
            full_rows.push(Row::AllScreens { count: monitors.len() });
        }
        let main_rows = vec![
            Row::Header { model: cfg.model.clone(), vision: VisionState::from_config(&cfg) },
            Row::Capture { hotkey: hotkey.to_string() },
            if monitors.len() >= 2 { Row::FullScreenPopup } else { Row::FullScreenSingle },
            Row::HistoryPopup,
            Row::OpenPopup,
            Row::Separator,
            Row::Settings,
            Row::Autostart { on: autostart },
            Row::Separator,
            Row::Exit,
        ];
        let mut sub_rows: Vec<Row> = Vec::new();
        for c in convs {
            sub_rows.push(Row::History { title: c.title(), time: crate::main_time(c.updated) });
        }
        if convs.is_empty() {
            sub_rows.push(Row::HistoryEmpty);
        } else {
            sub_rows.push(Row::Separator);
            sub_rows.push(Row::Find);
            sub_rows.push(Row::Clear);
        }
        let mut open_rows: Vec<Row> = Vec::new();
        for c in open_convs {
            open_rows.push(Row::Open { title: c.title(), time: crate::main_time(c.updated) });
        }
        if open_convs.is_empty() {
            open_rows.push(Row::OpenEmpty);
        } else {
            open_rows.push(Row::Separator);
            open_rows.push(Row::CloseAll);
        }
        ROWS.with_borrow_mut(|r| {
            *r = main_rows.clone();
            r.extend_from_slice(&full_rows);
            r.extend_from_slice(&sub_rows);
            r.extend_from_slice(&open_rows);
        });
        let (Ok(m), Ok(full), Ok(sub), Ok(open)) = (CreatePopupMenu(), CreatePopupMenu(), CreatePopupMenu(), CreatePopupMenu()) else {
            clear();
            return (HMENU::default(), HMENU::default(), HMENU::default(), HMENU::default());
        };
        apply_dark(m);
        apply_dark(full);
        apply_dark(sub);
        apply_dark(open);
        let base = main_rows.len();
        for (i, row) in main_rows.iter().enumerate() {
            let sub_h = match row {
                Row::FullScreenPopup => Some(full),
                Row::HistoryPopup => Some(sub),
                Row::OpenPopup => Some(open),
                _ => None,
            };
            insert(m, row, i, row_id(row), sub_h);
        }
        for (j, row) in full_rows.iter().enumerate() {
            let id = match row {
                Row::FullScreenMonitor { .. } => crate::monitors::fullscreen_id_for_monitor(monitors.len(), j).unwrap_or(0),
                Row::AllScreens { .. } => crate::monitors::all_screens_id(monitors.len()).unwrap_or(0),
                _ => row_id(row),
            };
            insert(full, row, base + j, id, None);
        }
        let sub_base = base + full_rows.len();
        for (j, row) in sub_rows.iter().enumerate() {
            let id = if matches!(row, Row::History { .. }) { ID_HISTORY + j } else { row_id(row) };
            insert(sub, row, sub_base + j, id, None);
        }
        let open_base = sub_base + sub_rows.len();
        for (j, row) in open_rows.iter().enumerate() {
            let id = if matches!(row, Row::Open { .. }) { ID_OPEN + j } else { row_id(row) };
            insert(open, row, open_base + j, id, None);
        }
        RANGES.with_borrow_mut(|r| {
            *r = vec![
                (m, 0, base),
                (full, base, sub_base),
                (sub, sub_base, open_base),
                (open, open_base, base + full_rows.len() + sub_rows.len() + open_rows.len()),
            ];
        });
        let _ = owner;
        (m, full, sub, open)
    }
}

pub fn clear() {
    ROWS.with_borrow_mut(|r| r.clear());
    RANGES.with_borrow_mut(|r| r.clear());
    FULLSCREEN_MONITORS.with_borrow_mut(|v| v.clear());
    MENU_DPI.set(0);
    clear_fonts();
    let b = BACK.get();
    if !b.0.is_null() {
        unsafe {
            let _ = DeleteObject(b);
        }
        BACK.set(HBRUSH(std::ptr::null_mut()));
    }
}

pub fn show(owner: HWND, convs: &[Conversation], open_convs: &[Conversation], autostart: bool, hotkey: &str) -> usize {
    unsafe {
        let (m, full, sub, open) = build(owner, convs, open_convs, autostart, hotkey);
        if m.0.is_null() {
            return 0;
        }
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(owner);
        CURRENT_MENU.with(|c| c.set(m));
        MENU_OPEN.with(|c| c.set(true));
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, owner, None).0 as usize;
        MENU_OPEN.with(|c| c.set(false));
        CURRENT_MENU.with(|c| c.set(HMENU::default()));
        // Se resuelve antes de `clear()`, que borra la lista de pantallas.
        let choice = if id != 0 {
            FULLSCREEN_MONITORS.with_borrow(|v| crate::monitors::resolve_fullscreen_id(id, v))
        } else {
            None
        };
        let _ = DestroyMenu(m);
        let _ = DestroyMenu(full);
        let _ = DestroyMenu(sub);
        let _ = DestroyMenu(open);
        clear();
        if let Some(choice) = choice {
            PENDING_FULLSCREEN.with_borrow_mut(|p| *p = Some(choice));
        }
        id
    }
}

fn measure_text(dc: HDC, font: HFONT, s: &str) -> i32 {
    unsafe { theme::measure_text(dc, font, s) }
}

#[cfg(test)]
fn measure_text_height(dc: HDC, font: HFONT, s: &str) -> i32 {
    unsafe { theme::measure_size(dc, font, s).cy }
}

fn right_rect(rc: &RECT, text_w: i32, dpi: u32) -> RECT {
    RECT { left: rc.right - text_w - scale(12, dpi), top: rc.top, right: rc.right - scale(12, dpi), bottom: rc.bottom }
}

fn left_rect(rc: &RECT, right: &RECT, dpi: u32) -> RECT {
    RECT { left: rc.left + scale(36, dpi), top: rc.top, right: right.left - scale(12, dpi), bottom: rc.bottom }
}

pub fn measure(row: &Row, dpi: u32) -> (i32, i32) {
    let s = |v| scale(v, dpi);
    let h = match row {
        Row::Header { .. } => s(58),
        Row::Separator => s(9),
        Row::History { .. } => s(34),
        Row::Open { .. } => s(34),
        _ => s(38),
    };
    let dc = unsafe { CreateCompatibleDC(None) };
    let (font, small, _) = fonts(dpi);
    let mut total: i32 = s(220);
    match row {
        Row::Header { model, vision } => {
            let model_text = if model.is_empty() { crate::i18n::t_current(crate::i18n::Key::NoModelConfigured) } else { model.as_str() };
            total = s(36) + measure_text(dc, small, model_text) + s(4) + measure_text(dc, small, &format!("· {}", vision.label())) + s(12);
            total = total.max(s(280));
        }
        Row::Capture { hotkey } => {
            total = s(36) + measure_text(dc, font, crate::i18n::t_current(crate::i18n::Key::SelectAreaRow)) + s(12) + measure_text(dc, small, hotkey) + s(12);
        }
        Row::FullScreenPopup | Row::FullScreenSingle => {
            total = (s(36) + measure_text(dc, font, crate::i18n::t_current(crate::i18n::Key::FullScreen)) + s(34)).max(s(220));
        }
        Row::FullScreenMonitor { number, rect, primary } => {
            let mon = crate::monitors::Monitor { rect: *rect, primary: *primary };
            total = s(36) + measure_text(dc, font, &crate::monitors::screen_label(*number, *primary)) + s(12) + measure_text(dc, small, &crate::monitors::resolution_text(&mon)) + s(12);
        }
        Row::AllScreens { count } => {
            let key = if *count == 2 { crate::i18n::Key::BothScreens } else { crate::i18n::Key::AllScreens };
            total = (s(36) + measure_text(dc, font, crate::i18n::t_current(key)) + s(12)).max(s(220));
        }
        Row::HistoryPopup => {
            total = (s(36) + measure_text(dc, font, crate::i18n::t_current(crate::i18n::Key::HistoryTitle)) + s(34)).max(s(220));
        }
        Row::OpenPopup => {
            total = (s(36) + measure_text(dc, font, crate::i18n::t_current(crate::i18n::Key::OpenTitle)) + s(34)).max(s(220));
        }
        Row::Find => {
            total = (s(36) + measure_text(dc, font, crate::i18n::t_current(crate::i18n::Key::FindEllipsis)) + s(12)).max(s(220));
        }
        Row::History { title, time } | Row::Open { title, time } => {
            total = s(36) + measure_text(dc, font, title) + s(12) + measure_text(dc, small, time) + s(12);
            total = total.min(s(420)).max(s(220));
        }
        Row::HistoryEmpty => {
            total = (measure_text(dc, small, crate::i18n::t_current(crate::i18n::Key::NoConversations)) + s(24)).max(s(220));
        }
        Row::OpenEmpty => {
            total = (measure_text(dc, small, crate::i18n::t_current(crate::i18n::Key::NoOpenConsultations)) + s(24)).max(s(220));
        }
        Row::Settings => {
            total = (s(36) + measure_text(dc, font, crate::i18n::t_current(crate::i18n::Key::SettingsEllipsis)) + s(12)).max(s(220));
        }
        Row::Autostart { .. } => {
            total = (s(36) + measure_text(dc, font, crate::i18n::t_current(crate::i18n::Key::Autostart)) + s(34)).max(s(220));
        }
        Row::Clear => {
            total = (s(36) + measure_text(dc, font, crate::i18n::t_current(crate::i18n::Key::ClearHistoryEllipsis)) + s(12)).max(s(220));
        }
        Row::CloseAll => {
            total = (s(36) + measure_text(dc, font, crate::i18n::t_current(crate::i18n::Key::CloseAll)) + s(12)).max(s(220));
        }
        Row::Exit => {
            total = (s(36) + measure_text(dc, font, crate::i18n::t_current(crate::i18n::Key::Exit)) + s(12)).max(s(220));
        }
        Row::Separator => {}
    }
    unsafe {
        let _ = DeleteDC(dc);
    }
    (total, h)
}

fn icon_for(row: &Row) -> char {
    match row {
        Row::Capture { .. } => '\u{e722}',
        Row::FullScreenPopup | Row::FullScreenSingle | Row::FullScreenMonitor { .. } | Row::AllScreens { .. } => '\u{e722}',
        Row::HistoryPopup => '\u{e823}',
        Row::Find => '\u{e721}',
        Row::OpenPopup => '\u{e916}',
        Row::Settings => '\u{e713}',
        Row::Autostart { .. } => '\u{e895}',
        Row::Clear => '\u{e74d}',
        Row::CloseAll => '\u{e74d}',
        Row::Exit => '\u{e7e8}',
        _ => '\u{e8bd}',
    }
}

fn access_key(row: &Row) -> Option<char> {
    use crate::i18n::LanguageCode;
    let lang = crate::i18n::current();
    match row {
        Row::Capture { .. } => Some('S'),
        Row::FullScreenPopup | Row::FullScreenSingle => Some('P'),
        Row::HistoryPopup => Some('H'),
        Row::Find => Some(if lang == LanguageCode::En { 'R' } else { 'B' }),
        Row::OpenPopup => Some(if lang == LanguageCode::En { 'O' } else { 'C' }),
        Row::CloseAll => Some(if lang == LanguageCode::Gl { 'P' } else { 'C' }),
        Row::Settings => Some(if lang == LanguageCode::En { 'T' } else { 'A' }),
        Row::Autostart { .. } => Some(if lang == LanguageCode::En { 'W' } else { 'I' }),
        Row::Clear => Some(if lang == LanguageCode::En { 'D' } else { 'O' }),
        Row::Exit => Some(match lang {
            LanguageCode::En => 'E',
            LanguageCode::Gl => 'r',
            LanguageCode::Es => 'L',
        }),
        _ => None,
    }
}

fn mnemonic(text: &str, key: Option<char>, underline: bool) -> String {
    if !underline {
        return text.to_string();
    }
    let Some(key) = key else { return text.to_string() };
    for (i, c) in text.char_indices() {
        if c.eq_ignore_ascii_case(&key) {
            return format!("{}&{}{}", &text[..i], c, &text[i + c.len_utf8()..]);
        }
    }
    text.to_string()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FontKind {
    Bold13,
    Small12,
}

#[derive(Debug)]
struct Spec {
    rc: RECT,
    text: String,
    font: FontKind,
    color: COLORREF,
    right: bool,
    underline: bool,
    ellipsis: bool,
}

fn layout(dc: HDC, rc: &RECT, row: &Row, active: bool, dpi: u32, underline: bool) -> Vec<Spec> {
    let s = |v| scale(v, dpi);
    let (_font, small, _) = fonts(dpi);
    let _ = active;
    match row {
        Row::Header { model, vision } => {
            let model_text = if model.is_empty() { crate::i18n::t_current(crate::i18n::Key::NoModelConfigured).to_string() } else { model.clone() };
            let title = RECT { left: rc.left + s(36), top: rc.top + s(4), right: rc.right - s(12), bottom: rc.top + s(22) };
            let mw = measure_text(dc, small, &model_text);
            let sub_top = rc.top + s(26);
            let label = RECT { left: rc.left + s(36) + mw + s(8), top: sub_top, right: rc.right - s(12), bottom: rc.bottom - s(4) };
            let model_rect = RECT { left: rc.left + s(36), top: sub_top, right: label.left - s(4), bottom: rc.bottom - s(4) };
            vec![
                Spec { rc: title, text: "LocalContext".into(), font: FontKind::Bold13, color: theme::FG, right: false, underline: false, ellipsis: false },
                Spec { rc: model_rect, text: model_text, font: FontKind::Small12, color: theme::FG, right: false, underline: false, ellipsis: false },
                Spec { rc: label, text: format!("· {}", vision.label()), font: FontKind::Small12, color: vision.color(), right: false, underline: false, ellipsis: false },
            ]
        }
        Row::HistoryEmpty | Row::OpenEmpty => {
            let text = if matches!(row, Row::HistoryEmpty) {
                crate::i18n::t_current(crate::i18n::Key::NoConversations)
            } else {
                crate::i18n::t_current(crate::i18n::Key::NoOpenConsultations)
            };
            vec![Spec {
                rc: RECT { left: rc.left + s(12), top: rc.top, right: rc.right - s(12), bottom: rc.bottom },
                text: text.into(),
                font: FontKind::Small12,
                color: theme::DISABLED,
                right: false,
                underline: false,
                ellipsis: false,
            }]
        }
        Row::History { title, time } | Row::Open { title, time } => {
            let rr = right_rect(rc, measure_text(dc, small, time), dpi);
            vec![
                Spec { rc: left_rect(rc, &rr, dpi), text: title.clone(), font: FontKind::Bold13, color: theme::FG, right: false, underline: false, ellipsis: true },
                Spec { rc: rr, text: time.clone(), font: FontKind::Small12, color: theme::MUTED, right: true, underline: false, ellipsis: false },
            ]
        }
        Row::Capture { hotkey } => {
            let rr = right_rect(rc, measure_text(dc, small, hotkey), dpi);
            vec![
                Spec { rc: left_rect(rc, &rr, dpi), text: mnemonic(crate::i18n::t_current(crate::i18n::Key::SelectAreaRow), access_key(row), underline), font: FontKind::Bold13, color: theme::FG, right: false, underline, ellipsis: false },
                Spec { rc: rr, text: hotkey.clone(), font: FontKind::Small12, color: theme::MUTED, right: true, underline: false, ellipsis: false },
            ]
        }
        Row::FullScreenMonitor { number, rect, primary } => {
            let mon = crate::monitors::Monitor { rect: *rect, primary: *primary };
            let rr = right_rect(rc, measure_text(dc, small, &crate::monitors::resolution_text(&mon)), dpi);
            vec![
                Spec { rc: left_rect(rc, &rr, dpi), text: crate::monitors::screen_label(*number, *primary), font: FontKind::Bold13, color: theme::FG, right: false, underline: false, ellipsis: false },
                Spec { rc: rr, text: crate::monitors::resolution_text(&mon), font: FontKind::Small12, color: theme::MUTED, right: true, underline: false, ellipsis: false },
            ]
        }
        Row::FullScreenPopup | Row::FullScreenSingle | Row::AllScreens { .. } => {
            let key = match row {
                Row::AllScreens { count } if *count == 2 => crate::i18n::Key::BothScreens,
                Row::AllScreens { .. } => crate::i18n::Key::AllScreens,
                _ => crate::i18n::Key::FullScreen,
            };
            let right = if matches!(row, Row::FullScreenPopup) { rc.right - s(34) } else { rc.right - s(12) };
            vec![Spec {
                rc: RECT { left: rc.left + s(36), top: rc.top, right, bottom: rc.bottom },
                text: mnemonic(crate::i18n::t_current(key), access_key(row), underline),
                font: FontKind::Bold13,
                color: theme::FG,
                right: false,
                underline,
                ellipsis: false,
            }]
        }
        _ => {
            let label = match row {
                Row::HistoryPopup => crate::i18n::t_current(crate::i18n::Key::HistoryTitle),
                Row::Find => crate::i18n::t_current(crate::i18n::Key::FindEllipsis),
                Row::OpenPopup => crate::i18n::t_current(crate::i18n::Key::OpenTitle),
                Row::Settings => crate::i18n::t_current(crate::i18n::Key::SettingsEllipsis),
                Row::Autostart { .. } => crate::i18n::t_current(crate::i18n::Key::Autostart),
                Row::Clear => crate::i18n::t_current(crate::i18n::Key::ClearHistoryEllipsis),
                Row::CloseAll => crate::i18n::t_current(crate::i18n::Key::CloseAll),
                Row::Exit => crate::i18n::t_current(crate::i18n::Key::Exit),
                _ => "",
            };
            let right = if matches!(row, Row::HistoryPopup | Row::OpenPopup | Row::Autostart { .. }) {
                rc.right - s(34)
            } else {
                rc.right - s(12)
            };
            vec![Spec {
                rc: RECT { left: rc.left + s(36), top: rc.top, right, bottom: rc.bottom },
                text: mnemonic(label, access_key(row), underline),
                font: FontKind::Bold13,
                color: theme::FG,
                right: false,
                underline,
                ellipsis: false,
            }]
        }
    }
}

pub unsafe fn draw(dc: HDC, rc: &RECT, row: &Row, active: bool, dpi: u32, underline: bool) {
    let s = |v| scale(v, dpi);
    let (font, small, ifont) = fonts(dpi);
    if let Row::Separator = row {
        let y = rc.top + (rc.bottom - rc.top) / 2;
        let line = RECT { left: rc.left + s(28), top: y, right: rc.right - s(12), bottom: y + 1 };
        theme::fill_rect_color(dc, &line, theme::BORDER);
        return;
    }
    theme::fill_rect_color(dc, rc, theme::PANEL);
    let active = active && !is_disabled(row);
    if active {
        let inset = RECT { left: rc.left + s(4), top: rc.top + s(2), right: rc.right - s(4), bottom: rc.bottom - s(2) };
        theme::round_rect_fill(dc, &inset, theme::SELECTED, s(6));
    }
    match row {
        Row::Header { .. } => {
            let icon_r = RECT { left: rc.left + s(12), top: rc.top + s(6), right: rc.left + s(30), bottom: rc.top + s(26) };
            theme::glyph(dc, ifont, '\u{e8b4}', &icon_r, theme::ACCENT);
        }
        Row::HistoryEmpty | Row::OpenEmpty => {}
        _ => {
            let icon_r = RECT { left: rc.left + s(12), top: rc.top, right: rc.left + s(32), bottom: rc.bottom };
            theme::glyph(dc, ifont, icon_for(row), &icon_r, if active { theme::ACCENT } else { theme::MUTED });
        }
    }
    for spec in layout(dc, rc, row, active, dpi, underline) {
        let f = match spec.font {
            FontKind::Bold13 => font,
            FontKind::Small12 => small,
        };
        let mut flags = if spec.right { DT_RIGHT } else { DT_LEFT };
        flags |= DT_SINGLELINE | DT_VCENTER;
        if !spec.underline {
            flags |= DT_NOPREFIX;
        }
        if spec.ellipsis {
            flags |= DT_END_ELLIPSIS;
        }
        theme::text(dc, f, &spec.text, &spec.rc, spec.color, flags);
    }
    if matches!(row, Row::HistoryPopup | Row::OpenPopup | Row::FullScreenPopup) {
        let tr = RECT { left: rc.right - s(22), top: rc.top, right: rc.right - s(10), bottom: rc.bottom };
        theme::text(dc, small, "▸", &tr, theme::MUTED, DT_SINGLELINE | DT_RIGHT | DT_VCENTER | DT_NOPREFIX);
        // Zona de la flecha: que nada más (ni la flecha del sistema) se
        // vuelva a dibujar encima y salga doble.
        let _ = ExcludeClipRect(dc, tr.left - 2, rc.top, tr.right + 2, rc.bottom);
    }
    if let Row::Autostart { on } = row {
        if *on {
            let tr = RECT { left: rc.right - s(22), top: rc.top, right: rc.right - s(10), bottom: rc.bottom };
            theme::glyph(dc, ifont, '\u{e73e}', &tr, theme::SUCCESS);
        }
    }
}

pub unsafe fn measure_item(mi: &mut MEASUREITEMSTRUCT) {
    if let Some(row) = mi.itemData.checked_sub(1).and_then(|i| rows().get(i).cloned()) {
        let (w, h) = measure(&row, menu_dpi());
        mi.itemWidth = w as u32;
        mi.itemHeight = h as u32;
    }
}

pub unsafe fn draw_item(di: &DRAWITEMSTRUCT) {
    if let Some(row) = di.itemData.checked_sub(1).and_then(|i| rows().get(i).cloned()) {
        let active = theme::item_active(di);
        let underline = di.itemState.0 & ODS_NOACCEL.0 == 0;
        draw(di.hDC, &di.rcItem, &row, active, menu_dpi(), underline);
    }
}

/// El carácter va en LOWORD(wParam) y `lParam` es el `HMENU` donde se ha
/// pulsado. `MNC_EXECUTE`/`MNC_SELECT` devuelven la POSICIÓN del elemento
/// en ese menú, no su id.
pub fn menu_char(wp: WPARAM, lp: LPARAM) -> LRESULT {
    if lp.0 == 0 {
        return LRESULT(0);
    }
    let Some(ch) = char::from_u32((wp.0 & 0xffff) as u32) else { return LRESULT(0) };
    let all = rows();
    let Some((base, end)) = RANGES.with_borrow(|r| r.iter().find(|(h, _, _)| h.0 as isize == lp.0).map(|(_, b, e)| (*b, *e))) else {
        return LRESULT(0);
    };
    for (offset, row) in all.iter().enumerate().skip(base).take(end.saturating_sub(base)) {
        if access_key(row).is_some_and(|key| key.eq_ignore_ascii_case(&ch)) {
            return LRESULT(((MNC_EXECUTE << 16) | (offset - base) as u32) as isize);
        }
    }
    LRESULT(0)
}

#[cfg(test)]
pub(crate) fn render_image(rows: &[Row], dpi: u32, highlight: Option<usize>) -> crate::image::Image {
    let s = |v| scale(v, dpi);
    let mut w = 0;
    let mut h = s(12);
    for r in rows {
        let (rw, rh) = measure(r, dpi);
        w = w.max(rw);
        h += rh;
    }
    let info = crate::util::bitmap_info(w, h);
    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let bmp = unsafe { CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0).expect("sección DIB del menú") };
    let dc = unsafe { CreateCompatibleDC(HDC::default()) };
    let old = unsafe { SelectObject(dc, bmp) };
    unsafe { FillRect(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, CreateSolidBrush(theme::PANEL)) };
    let mut y = s(6);
    for (i, r) in rows.iter().enumerate() {
        let (_rw, rh) = measure(r, dpi);
        let rc = RECT { left: 0, top: y, right: w, bottom: y + rh };
        unsafe { draw(dc, &rc, r, highlight == Some(i), dpi, true) };
        y += rh;
    }
    let bits = unsafe { std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize).to_vec() };
    unsafe {
        SelectObject(dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(dc);
    }
    crate::image::Image { w: w as u32, h: h as u32, px: bits }
}

#[cfg(test)]
fn row_top(rows: &[Row], dpi: u32, index: usize) -> i32 {
    let mut y = scale(6, dpi);
    for r in &rows[..index] {
        y += measure(r, dpi).1;
    }
    y
}

#[cfg(test)]
pub(crate) fn render_png(rows: &[Row], dpi: u32, path: &std::path::Path, highlight: Option<usize>) {
    let img = render_image(rows, dpi, highlight);
    let mut bits = img.px.clone();
    for px in bits.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut f = std::fs::File::create(path).expect("PNG de menú");
    let mut enc = png::Encoder::new(&mut f, img.w, img.h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().expect("cabecera PNG");
    wr.write_image_data(&bits).expect("datos PNG");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vision_label_no_hace_red() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_from_config_value("es");
        assert_eq!(VisionState::Yes.label(), "Con visión");
        assert_eq!(VisionState::No.label(), "Sin visión · OCR");
        assert_eq!(VisionState::Unknown.label(), "Visión sin confirmar");
        assert_eq!(VisionState::DeclaredTextOnly.label(), "Visión sin confirmar");
        assert_eq!(VisionState::Off.label(), "Envío de imagen desactivado");
        assert_eq!(VisionState::Yes.color(), theme::SUCCESS);
        assert_eq!(VisionState::No.color(), theme::WARN);
        assert_eq!(VisionState::Unknown.color(), theme::MUTED);
        assert_eq!(VisionState::DeclaredTextOnly.color(), theme::MUTED);
        assert_eq!(VisionState::Off.color(), theme::MUTED);
        let mut cfg = Config { use_vision: false, endpoint: "http://127.0.0.1:9931/v1".into(), model: "m".into(), ..Default::default() };
        cfg.vision_checked.insert("http://127.0.0.1:9931/v1|m".into(), true);
        assert_eq!(VisionState::from_config(&cfg), VisionState::Off);
        cfg.use_vision = true;
        assert_eq!(VisionState::from_config(&cfg), VisionState::Yes);
    }

    #[test]
    fn vision_state_tabla_interruptor_y_conocimiento() {
        use crate::llm::VisionKnowledge as K;
        let rows: &[(bool, K, VisionState)] = &[
            (false, K::Checked(true), VisionState::Off),
            (false, K::Checked(false), VisionState::Off),
            (false, K::Declared(true), VisionState::Off),
            (false, K::Declared(false), VisionState::Off),
            (false, K::Unknown, VisionState::Off),
            (true, K::Checked(true), VisionState::Yes),
            (true, K::Checked(false), VisionState::No),
            (true, K::Declared(true), VisionState::Yes),
            (true, K::Declared(false), VisionState::DeclaredTextOnly),
            (true, K::Unknown, VisionState::Unknown),
        ];
        for (use_vision, knowledge, expected) in rows {
            assert_eq!(VisionState::from_knowledge(*use_vision, knowledge), *expected, "{use_vision}/{knowledge:?}");
        }
    }

    #[test]
    fn menu_char_devuelve_posicion_no_id() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_from_config_value("es");
        ROWS.with_borrow_mut(|r| {
            *r = test_rows();
            r.extend_from_slice(&test_history_rows());
        });
        RANGES.with_borrow_mut(|r| {
            *r = vec![
                (HMENU(0x1111 as *mut _), 0, test_rows().len()),
                (HMENU(0x2222 as *mut _), test_rows().len(), test_rows().len() + test_history_rows().len()),
            ];
        });
        let main = HMENU(0x1111 as *mut _);
        let sub = HMENU(0x2222 as *mut _);
        assert_eq!(menu_char(WPARAM('s' as usize), LPARAM(main.0 as isize)), LRESULT(((MNC_EXECUTE << 16) | 1) as isize));
        assert_eq!(menu_char(WPARAM('p' as usize), LPARAM(main.0 as isize)), LRESULT(((MNC_EXECUTE << 16) | 2) as isize));
        assert_eq!(menu_char(WPARAM('h' as usize), LPARAM(main.0 as isize)), LRESULT(((MNC_EXECUTE << 16) | 3) as isize));
        assert_eq!(menu_char(WPARAM('b' as usize), LPARAM(main.0 as isize)), LRESULT(0));
        assert_eq!(menu_char(WPARAM('c' as usize), LPARAM(main.0 as isize)), LRESULT(((MNC_EXECUTE << 16) | 4) as isize));
        assert_eq!(menu_char(WPARAM('a' as usize), LPARAM(main.0 as isize)), LRESULT(((MNC_EXECUTE << 16) | 6) as isize));
        assert_eq!(menu_char(WPARAM('i' as usize), LPARAM(main.0 as isize)), LRESULT(((MNC_EXECUTE << 16) | 7) as isize));
        assert_eq!(menu_char(WPARAM('l' as usize), LPARAM(main.0 as isize)), LRESULT(((MNC_EXECUTE << 16) | 9) as isize));
        assert_eq!(menu_char(WPARAM('b' as usize), LPARAM(sub.0 as isize)), LRESULT(((MNC_EXECUTE << 16) | 3) as isize));
        assert_eq!(menu_char(WPARAM('o' as usize), LPARAM(sub.0 as isize)), LRESULT(((MNC_EXECUTE << 16) | 4) as isize));
        assert_eq!(menu_char(WPARAM('z' as usize), LPARAM(main.0 as isize)), LRESULT(0));
        assert_eq!(menu_char(WPARAM('h' as usize), LPARAM(0)), LRESULT(0));
        clear();
    }

    #[test]
    fn menu_char_atiende_toda_tecla_de_acceso_en_cada_idioma() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        ROWS.with_borrow_mut(|r| *r = test_rows());
        RANGES.with_borrow_mut(|r| *r = vec![(HMENU(0x1111 as *mut _), 0, test_rows().len())]);
        for lang in ["es", "en", "gl"] {
            crate::i18n::set_from_config_value(lang);
            for row in test_rows() {
                let Some(key) = access_key(&row) else { continue };
                for ch in [key.to_ascii_lowercase(), key.to_ascii_uppercase()] {
                    let result = menu_char(WPARAM(ch as usize), LPARAM(0x1111));
                    assert_eq!((result.0 as u32) >> 16, MNC_EXECUTE, "{lang}/{ch}");
                }
            }
        }
        crate::i18n::set_from_config_value("es");
        clear();
    }

    #[test]
    fn atajo_con_menu_abierto_cierra_y_marca_captura_pendiente() {
        MENU_OPEN.set(true);
        CURRENT_MENU.set(HMENU(0x4444 as *mut _));
        assert!(end_for_capture(), "con el menú abierto se cierra para capturar");
        assert!(take_pending_capture(), "la captura queda pendiente tras TrackPopupMenu");
        assert!(!take_pending_capture(), "la captura pendiente solo se toma una vez");
        MENU_OPEN.set(false);
        CURRENT_MENU.set(HMENU::default());
    }

    #[test]
    fn sin_menu_abierto_no_se_marca_captura_pendiente() {
        MENU_OPEN.set(false);
        assert!(!end_for_capture(), "sin menú no hay nada que cerrar");
        assert!(!take_pending_capture(), "sin menú no queda captura pendiente");
    }

    #[test]
    fn draw_item_con_drawitemstruct_de_windows() {
        ROWS.with_borrow_mut(|r| *r = test_rows());
        MENU_DPI.set(96);
        let (_w, h) = measure(&test_rows()[1], 96);
        let info = crate::util::bitmap_info(320, h);
        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let (bmp, dc) = unsafe {
            let b = CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0).expect("DIB");
            let d = CreateCompatibleDC(HDC::default());
            SelectObject(d, b);
            (b, d)
        };
        let di = DRAWITEMSTRUCT {
            CtlType: ODT_MENU,
            hwndItem: HWND(0x3333 as *mut _),
            hDC: dc,
            rcItem: RECT { left: 0, top: 0, right: 320, bottom: h },
            itemID: 0,
            itemAction: ODA_DRAWENTIRE,
            itemState: ODS_SELECTED,
            itemData: 2,
            ..Default::default()
        };
        unsafe { draw_item(&di) };
        let center = unsafe { std::slice::from_raw_parts(bits_ptr as *const u8, (320 * h * 4) as usize) }[((h / 2 * 320 + 160) * 4) as usize..((h / 2 * 320 + 160) * 4 + 3) as usize].to_vec();
        assert_eq!(center, vec![0x35, 0x31, 0x30], "draw_item no pintó el resaltado");
        unsafe {
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
        }
        clear();
    }

    #[test]
    fn geometria_textos_menu_sin_solapes() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for lang in ["es", "en", "gl"] {
            crate::i18n::set_from_config_value(lang);
            for dpi in [96u32, 120, 144, 192] {
                geometria_un_idioma_dpi(dpi);
            }
        }
        crate::i18n::set_from_config_value("es");
        clear();
    }

    fn geometria_un_idioma_dpi(dpi: u32) {
            let s = |v| scale(v, dpi);
            let mut rows = test_rows();
            rows.extend(test_history_rows());
            for row in &rows {
                let (w, h) = measure(row, dpi);
                let rc = RECT { left: 0, top: 0, right: w, bottom: h };
                let dc = unsafe { CreateCompatibleDC(None) };
                let (_font, small, _) = fonts(dpi);
                let specs = layout(dc, &rc, row, false, dpi, true);
                for (i, a) in specs.iter().enumerate() {
                    let text = a.text.replace('&', "");
                    let f = match a.font {
                        FontKind::Bold13 => _font,
                        FontKind::Small12 => small,
                    };
                    let tw = measure_text(dc, f, &text);
                    let th = measure_text_height(dc, f, &text);
                    if !a.ellipsis {
                        assert!(tw <= a.rc.right - a.rc.left, "dpi {dpi} {row:?}: «{text}» {tw} > rect {} (w={w}, h={h})", a.rc.right - a.rc.left);
                    }
                    assert!(th <= a.rc.bottom - a.rc.top, "dpi {dpi} {row:?}: alto {th} > rect {} en {a:?}", a.rc.bottom - a.rc.top);
                    for b in &specs[i + 1..] {
                        let overlap = a.rc.left < b.rc.right && b.rc.left < a.rc.right && a.rc.top < b.rc.bottom && b.rc.top < a.rc.bottom;
                        assert!(!overlap, "dpi {dpi} {row:?}: textos solapados {a:?} y {b:?}");
                    }
                }
                if let [left, right] = specs.as_slice() {
                    assert!(left.rc.right <= right.rc.left - s(12), "dpi {dpi} {row:?}: izquierdo {} > derecho {} - 12", left.rc.right, right.rc.left);
                }
                unsafe {
                    let _ = DeleteDC(dc);
                }
            }
            let (w, _) = measure(&test_history_rows()[0], dpi);
            assert!(w <= s(420), "dpi {dpi}: historial {w} > 420 lógicos");
    }

    #[test]
    fn find_row_tiene_id_find_y_texto_en_tres_idiomas() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(row_id(&Row::Find), ID_FIND);
        for (lang, key) in [("es", 'B'), ("en", 'R'), ("gl", 'B')] {
            crate::i18n::set_from_config_value(lang);
            assert_eq!(access_key(&Row::Find), Some(key), "{lang}");
            assert!(!crate::i18n::t_current(crate::i18n::Key::FindEllipsis).is_empty(), "{lang}");
            let (w, h) = measure(&Row::Find, 96);
            assert!(w >= 220 && h > 0, "{lang}: {w}x{h}");
        }
        crate::i18n::set_from_config_value("es");
    }

    #[test]
    fn build_pone_buscar_en_el_submenu_historial() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_from_config_value("es");
        let conv = Conversation {
            id: "1".into(),
            updated: 1_700_000_000,
            ocr: None,
            messages: vec![crate::history::Message {
                role: "assistant".into(),
                text: "Conversación ficticia".into(),
                auto: false,
                sources: vec![],
                direct: false,
            }],
        };
        let menus = build(HWND::default(), &[conv], &[], true, "Ctrl+Shift+Space");
        assert!(!menus.0.0.is_null(), "build no creó el menú principal");
        assert!(!menus.2.0.is_null(), "build no creó el submenú de historial");
        let all = rows();
        let ranges = RANGES.with_borrow(|r| r.clone());
        assert_eq!(ranges.len(), 4);
        let main = &all[ranges[0].1..ranges[0].2];
        assert!(main.iter().any(|r| matches!(r, Row::HistoryPopup)));
        assert!(!main.iter().any(|r| matches!(r, Row::Find | Row::Clear)), "Buscar y Borrar no van en el menú principal: {main:?}");
        let sub = &all[ranges[2].1..ranges[2].2];
        assert!(matches!(sub.first(), Some(Row::History { .. })), "el submenú empieza por la conversación: {sub:?}");
        let (Some(find_pos), Some(clear_pos)) = (
            sub.iter().position(|r| matches!(r, Row::Find)),
            sub.iter().position(|r| matches!(r, Row::Clear)),
        ) else {
            panic!("Buscar o Borrar ausentes en el submenú: {sub:?}");
        };
        assert!(matches!(find_pos.checked_sub(1).and_then(|i| sub.get(i)), Some(Row::Separator)), "Buscar va tras el separador: {sub:?}");
        assert_eq!(find_pos + 1, clear_pos, "Buscar debe ir justo antes de Borrar: {sub:?}");
        unsafe {
            for m in [menus.0, menus.1, menus.2, menus.3] {
                if !m.0.is_null() {
                    let _ = DestroyMenu(m);
                }
            }
        }
        let empty = build(HWND::default(), &[], &[], false, "Ctrl+Shift+Space");
        let all = rows();
        let ranges = RANGES.with_borrow(|r| r.clone());
        let sub = &all[ranges[2].1..ranges[2].2];
        assert_eq!(sub.len(), 1, "con historial vacío el submenú solo enseña HistoryEmpty: {sub:?}");
        assert!(matches!(sub[0], Row::HistoryEmpty));
        assert!(!sub.iter().any(|r| matches!(r, Row::Find | Row::Clear)));
        unsafe {
            for m in [empty.0, empty.1, empty.2, empty.3] {
                if !m.0.is_null() {
                    let _ = DestroyMenu(m);
                }
            }
        }
        crate::i18n::set_from_config_value("es");
        clear();
    }

    #[test]
    fn find_y_clear_no_comparten_letra_de_acceso() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for lang in ["es", "en", "gl"] {
            crate::i18n::set_from_config_value(lang);
            let find = access_key(&Row::Find).expect("Buscar sin letra de acceso");
            let clear = access_key(&Row::Clear).expect("Borrar sin letra de acceso");
            assert_ne!(
                find.to_ascii_lowercase(),
                clear.to_ascii_lowercase(),
                "{lang}: Buscar «{find}» y Borrar «{clear}» comparten letra de acceso"
            );
        }
        crate::i18n::set_from_config_value("es");
    }

    #[test]
    fn mnemonicos_unicos_por_menu_e_idioma() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use crate::i18n::Key;
        let main: [(Row, Key); 7] = [
            (Row::Capture { hotkey: String::new() }, Key::SelectAreaRow),
            (Row::FullScreenSingle, Key::FullScreen),
            (Row::HistoryPopup, Key::HistoryTitle),
            (Row::OpenPopup, Key::OpenTitle),
            (Row::Settings, Key::SettingsEllipsis),
            (Row::Autostart { on: false }, Key::Autostart),
            (Row::Exit, Key::Exit),
        ];
        let sub: [(Row, Key); 3] = [
            (Row::Find, Key::FindEllipsis),
            (Row::Clear, Key::ClearHistoryEllipsis),
            (Row::CloseAll, Key::CloseAll),
        ];
        for lang in ["es", "en", "gl"] {
            crate::i18n::set_from_config_value(lang);
            for menu in [&main[..], &sub[..]] {
                let mut seen: Vec<char> = Vec::new();
                for (row, key) in menu {
                    let text = crate::i18n::t_current(*key);
                    let k = access_key(row).unwrap_or_else(|| panic!("{lang}: {row:?} sin letra de acceso"));
                    assert!(
                        text.to_lowercase().contains(&k.to_lowercase().to_string()),
                        "{lang}: «{text}» no contiene la letra de acceso «{k}» de {row:?}"
                    );
                    assert!(!seen.contains(&k.to_ascii_lowercase()), "{lang}: letra de acceso «{k}» repetida en un menú");
                    seen.push(k.to_ascii_lowercase());
                }
            }
        }
        crate::i18n::set_from_config_value("es");
    }

    #[ignore = "genera PNG de las capturas de interfaz en target/ui/<idioma>"]
    #[test]
    fn menu_screenshots() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for lang in ["es", "en", "gl"] {
            crate::i18n::set_from_config_value(lang);
            let dir = std::path::Path::new("target/ui").join(lang);
            for (name, dpi) in [("96", 96), ("144", 144)] {
                render_png(&test_rows(), dpi, &dir.join(format!("menu-{name}dpi.png")), None);
                render_png(&test_history_rows(), dpi, &dir.join(format!("menu-historial-{name}dpi.png")), None);
                render_png(&test_open_rows(), dpi, &dir.join(format!("menu-abiertas-{name}dpi.png")), None);
                render_png(&test_rows(), dpi, &dir.join(format!("menu-resaltado-{name}dpi.png")), Some(1));
            }
        }
    }

    #[ignore = "genera docs/img/tray-history.png en inglés a 144 ppp"]
    #[test]
    fn tray_history_screenshot() {
        let _lock = crate::config::TEST_DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::i18n::set_from_config_value("en");
        let dpi = 144;
        let main_rows = vec![
            Row::Header { model: "qwen3-vl-8b".into(), vision: VisionState::Yes },
            Row::Capture { hotkey: "Ctrl+Shift+Space".into() },
            Row::FullScreenSingle,
            Row::HistoryPopup,
            Row::OpenPopup,
            Row::Separator,
            Row::Settings,
            Row::Autostart { on: true },
            Row::Separator,
            Row::Exit,
        ];
        let history_rows = vec![
            Row::History { title: "Invoice from the main supplier".into(), time: "28 Dec, 7:40 PM".into() },
            Row::History { title: "What does this chart show?".into(), time: "27 Dec, 10:15 AM".into() },
            Row::History { title: "Opening hours sign, in English".into(), time: "26 Dec, 6:02 PM".into() },
            Row::Separator,
            Row::Find,
            Row::Clear,
        ];
        let main = render_image(&main_rows, dpi, Some(3));
        let sub = render_image(&history_rows, dpi, None);
        // El submenú se alinea con la fila History: su primera fila
        // queda al mismo alto que la fila resaltada del menú principal.
        let hist_top = row_top(&main_rows, dpi, 3);
        let sub_x = main.w as i32 + 8;
        let sub_y = hist_top - scale(6, dpi);
        assert!(sub_y >= 0, "el submenú sale por arriba: {sub_y}");
        let canvas_w = sub_x + sub.w as i32;
        let canvas_h = (main.h as i32).max(sub_y + sub.h as i32);
        let mut canvas = crate::image::Image { w: canvas_w as u32, h: canvas_h as u32, px: vec![0u8; (canvas_w as usize) * (canvas_h as usize) * 4] };
        for px in canvas.px.as_chunks_mut::<4>().0 {
            *px = [0x20, 0x1c, 0x1b, 255];
        }
        let blit = |canvas: &mut crate::image::Image, src: &crate::image::Image, ox: i32, oy: i32| {
            for sy in 0..src.h {
                let dy = oy + sy as i32;
                if dy < 0 || dy >= canvas.h as i32 { continue; }
                for sx in 0..src.w {
                    let dx = ox + sx as i32;
                    if dx < 0 || dx >= canvas.w as i32 { continue; }
                    let si = ((sy * src.w + sx) * 4) as usize;
                    let di = ((dy * canvas.w as i32 + dx) * 4) as usize;
                    canvas.px[di..di + 4].copy_from_slice(&src.px[si..si + 4]);
                }
            }
        };
        blit(&mut canvas, &main, 0, 0);
        blit(&mut canvas, &sub, sub_x, sub_y);
        let out = std::path::Path::new("docs/img/tray-history.png");
        if let Some(parent) = out.parent() { let _ = std::fs::create_dir_all(parent); }
        std::fs::write(out, canvas.to_png()).expect("tray-history.png");
    }
}
