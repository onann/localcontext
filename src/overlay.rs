use crate::{image::Image, util::*};
use std::{cell::RefCell, ffi::c_void, time::{Duration, Instant}};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::DwmFlush, Gdi::*},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};

pub const CLASS: PCWSTR = w!("LocalContextOverlay");

struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Dib {
    unsafe fn new(w: i32, h: i32) -> Option<Dib> {
        let bi = bitmap_info(w, h);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(HDC::default(), &bi, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0).ok()?;
        let dc = CreateCompatibleDC(HDC::default());
        let old = SelectObject(dc, bmp);
        Some(Dib { dc, bmp, old, bits: bits as *mut u8, w, h })
    }
    unsafe fn bytes(&mut self) -> &mut [u8] {
        let _ = GdiFlush();
        std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize)
    }
}
impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bmp);
        }
    }
}

const BAND_H: i32 = 128;
const TIMER_HDR: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HdrPoll {
    NoHelper,
    Frames,
    Failed,
    Pending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HdrTimerAction {
    CropNow,
    RepaintAndStop,
    Stop,
    KeepWaiting,
}

fn hdr_timer_action(poll: HdrPoll, waiting_release: bool, deadline_expired: bool) -> HdrTimerAction {
    match poll {
        HdrPoll::Frames => {
            if waiting_release {
                HdrTimerAction::CropNow
            } else {
                HdrTimerAction::RepaintAndStop
            }
        }
        HdrPoll::Failed => {
            if waiting_release {
                HdrTimerAction::CropNow
            } else {
                HdrTimerAction::Stop
            }
        }
        HdrPoll::Pending => {
            if deadline_expired {
                HdrTimerAction::CropNow
            } else {
                HdrTimerAction::KeepWaiting
            }
        }
        HdrPoll::NoHelper => HdrTimerAction::Stop,
    }
}

fn input_locked(release_deadline: Option<Instant>) -> bool {
    release_deadline.is_some()
}

struct State {
    bright: Dib,
    back: Option<Dib>,
    font: HFONT,
    origin: POINT,
    start: Option<POINT>,
    sel: RECT,
    helper: Option<crate::hdr_helper::HdrHelper>,
    release_deadline: Option<Instant>,
    capture: crate::image::CaptureInfo,
}

impl Drop for State {
    fn drop(&mut self) {
        unsafe {
            if !self.font.0.is_null() {
                let _ = DeleteObject(self.font);
            }
        }
    }
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static OWNER: RefCell<HWND> = const { RefCell::new(HWND(std::ptr::null_mut())) };
}

pub fn open(owner: HWND) {
    open_inner(owner, None);
}

/// Captura de pantalla completa: mismo congelado y vía HDR que la zona,
/// pero con el rectángulo ya decidido en coordenadas de pantalla.
pub fn open_rect(owner: HWND, rect: RECT) {
    open_inner(owner, Some(rect));
}

fn open_inner(owner: HWND, direct: Option<RECT>) {
    unsafe {
        if STATE.with_borrow(|s| s.is_some()) {
            return;
        }
        // Espera a que el compositor retire las ventanas que acabamos de ocultar.
        let _ = DwmFlush();
        let _ = DwmFlush();
        let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (w, h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
        if let Some(r) = direct {
            if r.right <= r.left || r.bottom <= r.top {
                let _ = PostMessageW(owner, WM_APP_SHOT, WPARAM(0), LPARAM(0));
                return;
            }
        }
        let Some(bright) = Dib::new(w, h) else {
            let _ = PostMessageW(owner, WM_APP_SHOT, WPARAM(0), LPARAM(0));
            return;
        };
        let screen = GetDC(None);
        let ok = BitBlt(bright.dc, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);
        ReleaseDC(None, screen);
        if ok.is_err() {
            let _ = PostMessageW(owner, WM_APP_SHOT, WPARAM(0), LPARAM(0));
            return;
        }
        let want_hdr = crate::hdr::monitor_infos().iter().any(|m| m.hdr);
        let font = make_font(15, system_dpi(), true);
        OWNER.set(owner);
        let direct_rel = direct.map(|r| RECT { left: r.left - x, top: r.top - y, right: r.right - x, bottom: r.bottom - y });
        STATE.set(Some(State {
            bright,
            back: None,
            font,
            origin: POINT { x, y },
            start: direct_rel.map(|r| POINT { x: r.left, y: r.top }),
            sel: direct_rel.unwrap_or_default(),
            helper: None,
            release_deadline: None,
            capture: if want_hdr { crate::image::CaptureInfo::normal(None) } else { crate::image::CaptureInfo::normal(Some("no_hdr_monitor")) },
        }));
        let title_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::SelectArea));
        match CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, CLASS, PCWSTR(title_w.as_ptr()), WS_POPUP, x, y, w, h, None, None, instance(), None) {
            Ok(hwnd) => {
                let affinity_ok = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok();
                if want_hdr && !affinity_ok {
                    STATE.with_borrow_mut(|s| {
                        if let Some(s) = s.as_mut() {
                            s.capture = crate::image::CaptureInfo::normal(Some("affinity_failed"));
                        }
                    });
                }
                if want_hdr && affinity_ok {
                    if let Some(helper) = crate::hdr_helper::HdrHelper::launch() {
                        STATE.with_borrow_mut(|s| {
                            if let Some(s) = s.as_mut() {
                                s.helper = Some(helper);
                            }
                        });
                    } else {
                        STATE.with_borrow_mut(|s| {
                            if let Some(s) = s.as_mut() {
                                s.capture = crate::image::CaptureInfo::normal(Some("helper_launch_failed"));
                            }
                        });
                    }
                }
                if direct.is_some() {
                    if STATE.with_borrow(|s| s.as_ref().and_then(|s| s.helper.as_ref()).is_none()) {
                        // Sin HDR: el rectángulo ya está decidido, recorta sin
                        // mostrar el overlay ni esperar al helper.
                        let shot = STATE.with_borrow_mut(|s| s.as_mut().and_then(|s| s.crop()));
                        let _ = DestroyWindow(hwnd);
                        finish(shot);
                        return;
                    }
                    // Con HDR: misma espera de 600 ms que al soltar el ratón;
                    // el temporizador recorta cuando lleguen los fotogramas.
                    STATE.with_borrow_mut(|s| {
                        if let Some(s) = s.as_mut() {
                            s.release_deadline = Some(Instant::now() + Duration::from_millis(600));
                        }
                    });
                }
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                let _ = SetFocus(hwnd);
                if STATE.with_borrow(|s| s.as_ref().and_then(|s| s.helper.as_ref()).is_some()) {
                    let _ = SetTimer(hwnd, TIMER_HDR, 25, None);
                }
            }
            Err(_) => finish(None),
        }
    }
}

fn finish(result: Option<Box<(Image, RECT, crate::image::CaptureInfo)>>) {
    STATE.set(None);
    let owner = OWNER.with_borrow(|o| *o);
    match result {
        Some(result) => {
            post_box(owner, WM_APP_SHOT, *result);
        }
        None => unsafe {
            let _ = PostMessageW(owner, WM_APP_SHOT, WPARAM(0), LPARAM(0));
        },
    }
}

fn rect_empty(r: RECT) -> bool {
    r.right <= r.left || r.bottom <= r.top
}

fn category(r: RECT, gx: i32, gy: i32) -> u8 {
    if !rect_empty(r)
        && (1..=2).any(|i| (gx == r.left - i || gx == r.right + i - 1 || gy == r.top - i || gy == r.bottom + i - 1) && gx >= r.left - i && gx < r.right + i && gy >= r.top - i && gy < r.bottom + i)
    {
        return 2;
    }
    if !rect_empty(r) && gx >= r.left && gx < r.right && gy >= r.top && gy < r.bottom {
        1
    } else {
        0
    }
}

fn dirty_strips(old: RECT, new: RECT) -> Vec<RECT> {
    if rect_empty(old) && rect_empty(new) {
        return Vec::new();
    }
    let mut xs: Vec<i32> = Vec::new();
    let mut ys: Vec<i32> = Vec::new();
    for r in [old, new] {
        if rect_empty(r) {
            continue;
        }
        xs.extend([r.left - 2, r.left, r.right, r.right + 2]);
        ys.extend([r.top - 2, r.top, r.bottom, r.bottom + 2]);
    }
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    let mut rows: Vec<RECT> = Vec::new();
    for y in ys.windows(2) {
        let mut x0: Option<i32> = None;
        for x in xs.windows(2) {
            if category(old, x[0], y[0]) != category(new, x[0], y[0]) {
                x0.get_or_insert(x[0]);
            } else if let Some(l) = x0.take() {
                rows.push(RECT { left: l, top: y[0], right: x[0], bottom: y[1] });
            }
        }
        if let Some(l) = x0 {
            rows.push(RECT { left: l, top: y[0], right: xs[xs.len() - 1], bottom: y[1] });
        }
    }
    let mut out: Vec<RECT> = Vec::new();
    for u in rows {
        if let Some(last) = out.last_mut().filter(|v| v.left == u.left && v.right == u.right && v.bottom == u.top) {
            last.bottom = u.bottom;
        } else {
            out.push(u);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn dim_band(src: &[u8], src_w: i32, dst: &mut [u8], band_left: i32, band_top: i32, band_w: i32, band_h: i32, dst_w: i32, sel: Option<RECT>) {
    for y in 0..band_h {
        let gy = band_top + y;
        let s0 = ((gy * src_w + band_left) * 4) as usize;
        let d0 = (y * dst_w * 4) as usize;
        dst[d0..d0 + (band_w * 4) as usize].copy_from_slice(&src[s0..s0 + (band_w * 4) as usize]);
        let segments: [(i32, i32); 2] = if let Some(s) = sel.filter(|s| !rect_empty(*s) && gy >= s.top && gy < s.bottom) {
            let l = s.left.clamp(band_left, band_left + band_w) - band_left;
            let r = s.right.clamp(band_left, band_left + band_w) - band_left;
            [(0, l), (r, band_w)]
        } else {
            [(0, band_w), (0, 0)]
        };
        for (a, b) in segments {
            if b <= a {
                continue;
            }
            for p in dst[d0 + (a * 4) as usize..d0 + (b * 4) as usize].as_chunks_mut::<4>().0.iter_mut() {
                for c in &mut p[..3] {
                    *c = ((*c as u16 * 115) >> 8) as u8;
                }
                p[3] = 255;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_selection_band(src: &[u8], src_w: i32, dst: &mut [u8], band_left: i32, band_top: i32, band_w: i32, band_h: i32, dst_w: i32, sel: RECT) {
    if rect_empty(sel) {
        return;
    }
    for y in 0..band_h {
        let gy = band_top + y;
        if gy < sel.top || gy >= sel.bottom {
            continue;
        }
        let (a, b) = (sel.left.clamp(band_left, band_left + band_w) - band_left, sel.right.clamp(band_left, band_left + band_w) - band_left);
        if b > a {
            let s0 = ((gy * src_w + band_left + a) * 4) as usize;
            let d0 = ((y * dst_w + a) * 4) as usize;
            dst[d0..d0 + ((b - a) * 4) as usize].copy_from_slice(&src[s0..s0 + ((b - a) * 4) as usize]);
        }
    }
    for i in 1..=2i32 {
        let (l, t, r, b) = (sel.left - i, sel.top - i, sel.right + i, sel.bottom + i);
        for gy in t..b {
            if gy < band_top || gy >= band_top + band_h {
                continue;
            }
            let y = (gy - band_top) * dst_w;
            if gy == t || gy == b - 1 {
                let (a, e) = (l.clamp(band_left, band_left + band_w) - band_left, r.clamp(band_left, band_left + band_w) - band_left);
                for x in a..e {
                    dst[((y + x) * 4) as usize..((y + x) * 4 + 3) as usize].copy_from_slice( &[(ACCENT.0 >> 16) as u8, (ACCENT.0 >> 8) as u8, ACCENT.0 as u8]);
                    dst[((y + x) * 4 + 3) as usize] = 255;
                }
            } else {
                for x in [l, r - 1] {
                    if x < band_left || x >= band_left + band_w {
                        continue;
                    }
                    let p = ((y + x - band_left) * 4) as usize;
                    dst[p..p + 3].copy_from_slice( &[(ACCENT.0 >> 16) as u8, (ACCENT.0 >> 8) as u8, ACCENT.0 as u8]);
                    dst[p + 3] = 255;
                }
            }
        }
    }
}

pub fn is_open() -> bool {
    STATE.with_borrow(|s| s.is_some())
}

#[cfg(test)]
pub const HINT_ES: &str = "Arrastra para seleccionar   ·   Esc para cancelar";

#[allow(clippy::too_many_arguments)]
unsafe fn paint_bands(dc: HDC, dirty: RECT, bright: &mut Dib, back: &mut Dib, font: HFONT, origin: POINT, sel: Option<RECT>, hint: &str) {
    let (w, h) = (dirty.right - dirty.left, dirty.bottom - dirty.top);
    if w <= 0 || h <= 0 {
        return;
    }
    let (bw, dst_w) = (bright.w, back.w);
    let dpi = system_dpi();
    let text_top = -origin.y + scale(28, dpi);
    let text = RECT { left: -origin.x, top: text_top, right: -origin.x + GetSystemMetrics(SM_CXSCREEN), bottom: text_top + scale(40, dpi) };
    let mut y0 = 0i32;
    while y0 < h {
        let band_h = (h - y0).min(BAND_H);
        let band_top = dirty.top + y0;
        let band_rect = RECT { left: dirty.left, top: band_top, right: dirty.right, bottom: band_top + band_h };
        if RectVisible(dc, &band_rect).as_bool() {
            dim_band(bright.bytes(), bw, back.bytes(), dirty.left, band_top, w, band_h, dst_w, sel);
            let mut rc = RECT { left: text.left - dirty.left, top: text.top - band_top, right: text.right - dirty.left, bottom: text.bottom - band_top };
            if rc.right > 0 && rc.bottom > 0 && rc.left < w && rc.top < band_h {
                let old = SelectObject(back.dc, font);
                SetBkMode(back.dc, TRANSPARENT);
                SetTextColor(back.dc, COLORREF(0xffffff));
                let mut t = wide(hint);
                t.pop();
                DrawTextW(back.dc, &mut t, &mut rc, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
                SelectObject(back.dc, old);
            }
            if let Some(s2) = sel {
                paint_selection_band(bright.bytes(), bw, back.bytes(), dirty.left, band_top, w, band_h, dst_w, s2);
            }
            let _ = BitBlt(dc, dirty.left, band_top, w, band_h, back.dc, 0, 0, SRCCOPY);
        }
        y0 += band_h;
    }
}

fn normalized(a: POINT, b: POINT) -> RECT {
    RECT { left: a.x.min(b.x), top: a.y.min(b.y), right: a.x.max(b.x), bottom: a.y.max(b.y) }
}

fn point(l: LPARAM) -> POINT {
    POINT { x: l.0 as i16 as i32, y: (l.0 >> 16) as i16 as i32 }
}

impl State {
    fn crop(&mut self) -> Option<Box<(Image, RECT, crate::image::CaptureInfo)>> {
        let (bw, bh) = (self.bright.w, self.bright.h);
        let r = RECT { left: self.sel.left.max(0), top: self.sel.top.max(0), right: self.sel.right.min(bw), bottom: self.sel.bottom.min(bh) };
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w < 8 || h < 8 {
            return None;
        }
        let src = unsafe { self.bright.bytes() };
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in r.top..r.bottom {
            let a = ((y * bw + r.left) * 4) as usize;
            px.extend(&src[a..a + (w * 4) as usize]);
        }
        px.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
        let o = self.origin;
        let screen = RECT { left: r.left + o.x, top: r.top + o.y, right: r.right + o.x, bottom: r.bottom + o.y };
        Some(Box::new((Image { w: w as u32, h: h as u32, px }, screen, self.capture)))
    }
}

pub extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => return LRESULT(1),
            WM_SETCURSOR => {
                SetCursor(LoadCursorW(None, IDC_CROSS).unwrap_or_default());
                return LRESULT(1);
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                STATE.with_borrow_mut(|s| {
                    let Some(s) = s else { return };
                    let r = ps.rcPaint;
                    let (w, h) = (r.right - r.left, r.bottom - r.top);
                    if w <= 0 || h <= 0 {
                        return;
                    }
                    let (start, sel, origin) = (s.start.is_some(), s.sel, s.origin);
                    let sel = if start && !rect_empty(sel) { Some(sel) } else { None };
                    let bw = s.bright.w;
                    if s.back.as_ref().is_none_or(|b| b.w != bw || b.h != BAND_H) {
                        s.back = Dib::new(bw, BAND_H);
                    }
                    let Some(back) = s.back.as_mut() else { return };
                    let bright = &mut s.bright;
                    paint_bands(dc, r, bright, back, s.font, origin, sel, crate::i18n::t_current(crate::i18n::Key::DragToSelect));
                });
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                if STATE.with_borrow(|s| s.as_ref().is_some_and(|s| input_locked(s.release_deadline))) {
                    return LRESULT(0);
                }
                SetCapture(hwnd);
                let p = point(lp);
                STATE.with_borrow_mut(|s| {
                    if let Some(s) = s {
                        s.start = Some(p);
                        s.sel = normalized(p, p);
                    }
                });
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let dirty = STATE.with_borrow_mut(|s| {
                    let s = s.as_mut()?;
                    if input_locked(s.release_deadline) {
                        return None;
                    }
                    let old = s.sel;
                    let new = normalized(s.start?, point(lp));
                    s.sel = new;
                    Some(dirty_strips(old, new))
                });
                if let Some(v) = dirty {
                    for u in &v {
                        let _ = InvalidateRect(hwnd, Some(u), false);
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                let (shot, deferred, locked) = STATE.with_borrow_mut(|s| {
                    let Some(s) = s.as_mut() else { return (None, false, false) };
                    if input_locked(s.release_deadline) {
                        return (None, false, true);
                    }
                    let Some(start) = s.start.take() else { return (None, false, false) };
                    s.sel = normalized(start, point(lp));
                    if s.helper.is_some() {
                        s.release_deadline = Some(Instant::now() + Duration::from_millis(600));
                        (None, true, false)
                    } else {
                        (s.crop(), false, false)
                    }
                });
                if locked {
                    return LRESULT(0);
                }
                if deferred {
                    return LRESULT(0);
                }
                if shot.is_some() {
                    let _ = KillTimer(hwnd, TIMER_HDR);
                    let _ = DestroyWindow(hwnd);
                    finish(shot);
                } else {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
            WM_TIMER if wp.0 == TIMER_HDR => {
                let action = STATE.with_borrow_mut(|s| {
                    let Some(s) = s.as_mut() else { return hdr_timer_action(HdrPoll::NoHelper, false, false) };
                    let Some(helper) = s.helper.as_mut() else { return hdr_timer_action(HdrPoll::NoHelper, false, false) };
                    let waiting = s.release_deadline.is_some();
                    let expired = s.release_deadline.is_some_and(|d| Instant::now() >= d);
                    match helper.poll() {
                        Some(Some(frames)) => {
                            let (bw, bh) = (s.bright.w, s.bright.h);
                            let (ox, oy) = (s.origin.x, s.origin.y);
                            crate::hdr_helper::merge_frames(&frames, s.bright.bytes(), bw, bh, ox, oy);
                            s.helper = None;
                            s.capture = crate::image::CaptureInfo::hdr();
                            hdr_timer_action(HdrPoll::Frames, waiting, expired)
                        }
                        Some(None) => {
                            s.helper = None;
                            s.capture = crate::image::CaptureInfo::normal(Some("helper_failed"));
                            hdr_timer_action(HdrPoll::Failed, waiting, expired)
                        }
                        None => {
                            if expired {
                                s.helper = None;
                                s.capture = crate::image::CaptureInfo::normal(Some("timeout"));
                            }
                            hdr_timer_action(HdrPoll::Pending, waiting, expired)
                        }
                    }
                });
                match action {
                    HdrTimerAction::CropNow => {
                        let _ = KillTimer(hwnd, TIMER_HDR);
                        let shot = STATE.with_borrow_mut(|s| s.as_mut().and_then(|s| s.crop()));
                        let _ = DestroyWindow(hwnd);
                        finish(shot);
                    }
                    HdrTimerAction::RepaintAndStop => {
                        let _ = InvalidateRect(hwnd, None, false);
                        let _ = KillTimer(hwnd, TIMER_HDR);
                    }
                    HdrTimerAction::Stop => {
                        let _ = KillTimer(hwnd, TIMER_HDR);
                    }
                    HdrTimerAction::KeepWaiting => {}
                }
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                return LRESULT(0);
            }
            WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                return LRESULT(0);
            }
            WM_CLOSE => {
                let _ = KillTimer(hwnd, TIMER_HDR);
                let _ = DestroyWindow(hwnd);
                finish(None);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::test_helpers::real_icon;
    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rr, bottom: b }
    }
    #[test]
    fn hdr_timer_action_todos_los_casos() {
        use HdrPoll::*;
        use HdrTimerAction::*;
        assert_eq!(hdr_timer_action(Frames, false, false), RepaintAndStop);
        assert_eq!(hdr_timer_action(Frames, true, false), CropNow);
        assert_eq!(hdr_timer_action(Failed, false, false), Stop);
        assert_eq!(hdr_timer_action(Failed, true, false), CropNow);
        assert_eq!(hdr_timer_action(Pending, false, false), KeepWaiting);
        assert_eq!(hdr_timer_action(Pending, true, false), KeepWaiting);
        assert_eq!(hdr_timer_action(Pending, true, true), CropNow);
        assert_eq!(hdr_timer_action(NoHelper, false, false), Stop);
        assert_eq!(hdr_timer_action(NoHelper, true, false), Stop);
    }

    #[test]
    fn input_locked_tras_soltar() {
        assert!(!input_locked(None));
        assert!(input_locked(Some(Instant::now() + Duration::from_millis(600))));
        assert!(input_locked(Some(Instant::now() - Duration::from_millis(1))));
    }

    #[test]
    fn dirty_strips_identical_is_empty() {
        assert!(dirty_strips(r(10, 10, 100, 100), r(10, 10, 100, 100)).is_empty());
    }
    #[test]
    fn dirty_strips_shift_right_covers_borders_inside_other() {
        let v = dirty_strips(r(10, 10, 100, 100), r(30, 10, 120, 100));
        assert!(v.iter().any(|u| u.left <= 100 && u.right >= 103 && u.top <= 10 && u.bottom >= 100));
        assert!(v.iter().any(|u| u.left <= 28 && u.right >= 30 && u.top <= 10 && u.bottom >= 100));
        assert!(v.iter().all(|u| u.left >= 7 && u.right <= 123 && u.top >= 7 && u.bottom <= 103));
    }
    #[test]
    fn dirty_strips_disjoint_returns_both() {
        assert_eq!(dirty_strips(r(0, 0, 10, 10), r(50, 50, 60, 60)), vec![r(-2, -2, 12, 12), r(48, 48, 62, 62)]);
    }
    #[test]
    fn dirty_strips_contained_covers_frame_and_interior() {
        let v = dirty_strips(r(10, 10, 100, 100), r(30, 30, 80, 80));
        let covers = |x: i32, y: i32| v.iter().any(|u| x >= u.left && x < u.right && y >= u.top && y < u.bottom);
        for (x, y) in [(8, 8), (50, 8), (101, 8), (50, 101), (8, 50), (101, 50), (50, 15), (15, 50), (85, 50), (28, 28), (81, 81)] {
            assert!(covers(x, y), "({x},{y}) no invalidado en {v:?}");
        }
        assert!(!covers(50, 50));
    }
    #[test]
    fn dirty_strips_edge_of_screen() {
        let v = dirty_strips(r(0, 0, 50, 50), r(0, 0, 80, 50));
        assert!(v.iter().any(|u| u.left <= 50 && u.right >= 82 && u.top <= 0 && u.bottom >= 50));
        assert!(v.iter().all(|u| u.left >= -2 && u.right <= 82 && u.top >= -2 && u.bottom <= 52));
    }

    fn pattern(w: i32, h: i32) -> Vec<u8> {
        let mut px = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let p = ((y * w + x) * 4) as usize;
                px[p..p + 4].copy_from_slice(&[((x * 7 + y * 3) % 256) as u8, ((x + y * 11) % 256) as u8, ((x * y) % 256) as u8, 255]);
            }
        }
        px
    }

    fn reference(bright: &[u8], bw: i32, rect: RECT, sel: Option<RECT>) -> Vec<u8> {
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        let mut out = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let (gx, gy) = (rect.left + x, rect.top + y);
                let mut p = [0u8; 4];
                p.copy_from_slice(&bright[((gy * bw + gx) * 4) as usize..((gy * bw + gx) * 4 + 4) as usize]);
                let inside = sel.is_some_and(|s| gx >= s.left && gx < s.right && gy >= s.top && gy < s.bottom);
                let on_border = sel.is_some_and(|s| (1..=2).any(|i| (gx == s.left - i || gx == s.right + i - 1 || gy == s.top - i || gy == s.bottom + i - 1) && gx >= s.left - i && gx < s.right + i && gy >= s.top - i && gy < s.bottom + i));
                if on_border {
                    p = [(ACCENT.0 >> 16) as u8, (ACCENT.0 >> 8) as u8, ACCENT.0 as u8, 255];
                } else if !inside {
                    for c in &mut p[..3] {
                        *c = ((*c as u16 * 115) >> 8) as u8;
                    }
                    p[3] = 255;
                }
                out[((y * w + x) * 4) as usize..((y * w + x) * 4 + 4) as usize].copy_from_slice(&p);
            }
        }
        out
    }

    fn compose_rect_via_dib(bright: &[u8], bw: i32, rect: RECT, sel: Option<RECT>) -> Vec<u8> {
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        unsafe {
            let mut band = Dib::new(w, h).expect("Dib de banda");
            dim_band(bright, bw, band.bytes(), rect.left, rect.top, w, h, w, sel);
            if let Some(s) = sel.filter(|s| !rect_empty(*s)) {
                paint_selection_band(bright, bw, band.bytes(), rect.left, rect.top, w, h, w, s);
            }
            band.bytes().to_vec()
        }
    }

    fn repaint_into(screen: &mut [u8], sw: i32, bright: &[u8], bw: i32, rect: RECT, sel: Option<RECT>) {
        let band = compose_rect_via_dib(bright, bw, rect, sel);
        for y in 0..(rect.bottom - rect.top) {
            let d0 = (((rect.top + y) * sw + rect.left) * 4) as usize;
            screen[d0..d0 + ((rect.right - rect.left) * 4) as usize].copy_from_slice(&band[(y * (rect.right - rect.left) * 4) as usize..((y + 1) * (rect.right - rect.left) * 4) as usize]);
        }
    }

    #[test]
    fn full_repaint_matches_reference() {
        unsafe {
            let (w, h) = (160i32, 100i32);
            let mut bright = Dib::new(w, h).expect("Dib");
            bright.bytes().copy_from_slice(&pattern(w, h));
            let bright_px = bright.bytes().to_vec();
            let rect = RECT { left: 0, top: 0, right: w, bottom: h };
            for sel in [None, Some(r(10, 10, 100, 60)), Some(r(0, 0, w, h)), Some(r(155, 95, w, h)), Some(r(20, 90, 40, 100))] {
                let (a, b) = (compose_rect_via_dib(&bright_px, w, rect, sel), reference(&bright_px, w, rect, sel));
                if let Some(i) = a.iter().zip(&b).position(|(x, y)| x != y) {
                    panic!("sel={sel:?} primer distinto en byte {i} (x={}, y={}): {a:?} vs {b:?}", i / 4 % w as usize, i / 4 / w as usize);
                }
                assert_eq!(a.len(), b.len());
            }
            let rect = r(13, 7, 121, 88);
            assert_eq!(compose_rect_via_dib(&bright_px, w, rect, Some(r(10, 10, 100, 60))), reference(&bright_px, w, rect, Some(r(10, 10, 100, 60))));
        }
    }

    const FG_TERM: COLORREF = COLORREF(0x00ece8e8);
    const ERROR_TERM: COLORREF = COLORREF(0x00808aff);
    const GREEN_TERM: COLORREF = COLORREF(0x006ec86e);
    const MUTED_TERM: COLORREF = COLORREF(0x009a9ba5);
    const DEMO_SEL: RECT = RECT { left: 88, top: 178, right: 800, bottom: 338 };



    fn blit_icon(dc: HDC, img: &Image, x: i32, y: i32) {
        unsafe {
            let _ = SetDIBitsToDevice(dc, x, y, img.w, img.h, 0, 0, 0, img.h, img.px.as_ptr() as _, &bitmap_info(img.w as i32, img.h as i32), DIB_RGB_COLORS);
        }
    }

    fn desktop_image(w: i32, h: i32) -> Image {
        unsafe {
            let info = bitmap_info(w, h);
            let mut bits_ptr: *mut c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(HDC::default(), &info, DIB_RGB_COLORS, &mut bits_ptr, HANDLE::default(), 0)
                .expect("sección DIB del escritorio");
            let dc = CreateCompatibleDC(HDC::default());
            let old_bmp = SelectObject(dc, bmp);
            // Degradado azul verdoso diagonal, de arriba a la izquierda
            // (ligero) a abajo a la derecha (más oscuro).
            for y in 0..h {
                for x in (0..w).step_by(8) {
                    let t = ((x as f32 + y as f32) / (w + h - 2).max(1) as f32).clamp(0.0, 1.0);
                    let (r, g, b) = (52.0 + (24.0 - 52.0) * t, 88.0 + (46.0 - 88.0) * t, 124.0 + (74.0 - 124.0) * t);
                    let brush = CreateSolidBrush(COLORREF(((b as u32) << 16) | ((g as u32) << 8) | (r as u32)));
                    let _ = FillRect(dc, &RECT { left: x, top: y, right: (x + 8).min(w), bottom: y + 1 }, brush);
                    let _ = DeleteObject(brush);
                }
            }
            // Ventana ficticia de editor tras la terminal: sombra, cuerpo,
            // barra de pestañas y líneas de código genéricas.
            let shadow = CreateSolidBrush(COLORREF(0x001c1614));
            let _ = FillRect(dc, &RECT { left: 616, top: 44, right: 986, bottom: 346 }, shadow);
            let _ = DeleteObject(shadow);
            let back = CreateSolidBrush(COLORREF(0x2e2a24));
            let _ = FillRect(dc, &RECT { left: 610, top: 38, right: 980, bottom: 340 }, back);
            let _ = DeleteObject(back);
            let header = CreateSolidBrush(COLORREF(0x3a342c));
            let _ = FillRect(dc, &RECT { left: 610, top: 38, right: 980, bottom: 74 }, header);
            let _ = DeleteObject(header);
            for (i, (x0, bw, col)) in [(622i32, 96i32, COLORREF(0x2e2a24)), (726, 84, COLORREF(0x3a342c)), (818, 84, COLORREF(0x2e2a24))].iter().enumerate() {
                let tab = CreateSolidBrush(*col);
                let _ = FillRect(dc, &RECT { left: *x0, top: 46, right: x0 + *bw, bottom: 70 }, tab);
                let _ = DeleteObject(tab);
                let font = CreateFontW(-16, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe UI"));
                let old_font = SelectObject(dc, font);
                let _ = SetBkMode(dc, TRANSPARENT);
                let _ = SetTextColor(dc, COLORREF(0x00d8c9b0));
                let mut t = wide(["main.rs", "capture.rs", "notes.md"][i]);
                t.pop();
                let _ = DrawTextW(dc, &mut t, &mut RECT { left: x0 + 10, top: 48, right: x0 + bw - 6, bottom: 70 }, DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX);
                SelectObject(dc, old_font);
                let _ = DeleteObject(font);
            }
            let code_cols = [COLORREF(0x00b0a5a5), COLORREF(0x008ec86e), COLORREF(0x00ece8e8), COLORREF(0x009a9ba5), COLORREF(0x00ff8080)];
            for (i, (x0, len)) in [(632i32, 180i32), (632, 260), (632, 140), (632, 220), (632, 190), (632, 250), (632, 120)].iter().enumerate() {
                let bar = CreateSolidBrush(code_cols[i % code_cols.len()]);
                let _ = FillRect(dc, &RECT { left: *x0, top: 94 + i as i32 * 32, right: x0 + *len, bottom: 100 + i as i32 * 32 }, bar);
                let _ = DeleteObject(bar);
            }
            // Terminal frontal con su sombra.
            let shadow = CreateSolidBrush(COLORREF(0x00141412));
            let _ = FillRect(dc, &RECT { left: 78, top: 78, right: 938, bottom: 448 }, shadow);
            let _ = DeleteObject(shadow);
            let term = RECT { left: 70, top: 70, right: 930, bottom: 440 };
            let fill = CreateSolidBrush(COLORREF(0x1a1a1a));
            let _ = FillRect(dc, &term, fill);
            let pen = CreatePen(PS_SOLID, 1, COLORREF(0x3a3a3a));
            let old_pen = SelectObject(dc, pen);
            let old_brush = SelectObject(dc, fill);
            let _ = Rectangle(dc, term.left, term.top, term.right, term.bottom);
            SelectObject(dc, old_brush);
            SelectObject(dc, old_pen);
            let _ = DeleteObject(pen);
            let _ = DeleteObject(fill);
            let title_font = CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe UI"));
            let old_font = SelectObject(dc, title_font);
            let _ = SetBkMode(dc, TRANSPARENT);
            let _ = SetTextColor(dc, COLORREF(0x00b0a5a5));
            let mut t = wide("Terminal");
            t.pop();
            let _ = DrawTextW(dc, &mut t, &mut RECT { left: 92, top: 82, right: 900, bottom: 110 }, DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(dc, old_font);
            let _ = DeleteObject(title_font);
            let font = CreateFontW(-26, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Consolas"));
            let old_font = SelectObject(dc, font);
            let lines: &[(&str, COLORREF)] = &[
                ("PS C:\\demo> cargo build", GREEN_TERM),
                ("   Compiling demo v0.1.0 (C:\\demo)", MUTED_TERM),
                ("error[E0599]: no method named `save`", ERROR_TERM),
                (" --> src\\capture.rs:42:14", FG_TERM),
                ("42 |     capture.save(path);", FG_TERM),
                ("  |            ^^^^ method not found", ERROR_TERM),
                ("error: could not compile `demo` due to", ERROR_TERM),
                ("1 previous error", ERROR_TERM),
            ];
            for (i, (line, color)) in lines.iter().enumerate() {
                let _ = SetTextColor(dc, *color);
                let mut r = RECT {
                    left: 100,
                    top: 122 + i as i32 * 34,
                    right: 900,
                    bottom: 122 + i as i32 * 34 + 34,
                };
                let mut t = wide(line);
                t.pop();
                let _ = DrawTextW(dc, &mut t, &mut r, DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX);
            }
            SelectObject(dc, old_font);
            let _ = DeleteObject(font);
            // Barra de tareas: botón de inicio genérico, iconos de
            // aplicaciones genéricos, reloj y icono de la bandeja.
            let taskbar = CreateSolidBrush(COLORREF(0x5a4c38));
            let _ = FillRect(dc, &RECT { left: 0, top: h - 40, right: w, bottom: h }, taskbar);
            let _ = DeleteObject(taskbar);
            let btn = CreateSolidBrush(COLORREF(0x7a6e54));
            let _ = FillRect(dc, &RECT { left: 10, top: h - 32, right: 46, bottom: h - 8 }, btn);
            let _ = DeleteObject(btn);
            for (i, col) in [COLORREF(0x00b0a5a5), COLORREF(0x008ec86e), COLORREF(0x00ff8080), COLORREF(0x00ece8e8)].iter().enumerate() {
                let sq = CreateSolidBrush(*col);
                let _ = FillRect(dc, &RECT { left: 60 + i as i32 * 38, top: h - 30, right: 84 + i as i32 * 38, bottom: h - 6 }, sq);
                let _ = DeleteObject(sq);
            }
            let clock_font = CreateFontW(-18, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Segoe UI"));
            let old_font = SelectObject(dc, clock_font);
            let _ = SetBkMode(dc, TRANSPARENT);
            let _ = SetTextColor(dc, COLORREF(0x00ece8e8));
            let mut t = wide("10:24 AM");
            t.pop();
            let _ = DrawTextW(dc, &mut t, &mut RECT { left: w - 170, top: h - 30, right: w - 60, bottom: h - 6 }, DT_RIGHT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(dc, old_font);
            let _ = DeleteObject(clock_font);
            blit_icon(dc, &real_icon(28, [56, 66, 76]), w - 48, h - 34);
            let px = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize).to_vec();
            SelectObject(dc, old_bmp);
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(dc);
            Image { w: w as u32, h: h as u32, px }
        }
    }

    fn render_demo_stage(bright_px: &[u8], sel: Option<RECT>, cursor: Option<POINT>, hint: &str, dim: bool) -> Image {
        unsafe {
            let (w, h) = (1000i32, 680i32);
            let mut out = Dib::new(w, h).expect("Dib de salida");
            if dim {
                let mut bright = Dib::new(w, h).expect("Dib brillante");
                bright.bytes().copy_from_slice(bright_px);
                let mut back = Dib::new(w, BAND_H).expect("Dib trasero");
                let font = make_font(15, system_dpi(), true);
                paint_bands(out.dc, RECT { left: 0, top: 0, right: w, bottom: h }, &mut bright, &mut back, font, POINT { x: 0, y: 0 }, sel, hint);
                let _ = DeleteObject(font);
            } else {
                out.bytes().copy_from_slice(bright_px);
            }
            if let Some(p) = cursor {
                let pen = CreatePen(PS_SOLID, 2, COLORREF(0xffffff));
                let old_pen = SelectObject(out.dc, pen);
                let _ = MoveToEx(out.dc, p.x - 14, p.y, None);
                let _ = LineTo(out.dc, p.x + 14, p.y);
                let _ = MoveToEx(out.dc, p.x, p.y - 14, None);
                let _ = LineTo(out.dc, p.x, p.y + 14);
                SelectObject(out.dc, old_pen);
                let _ = DeleteObject(pen);
            }
            Image { w: w as u32, h: h as u32, px: out.bytes().to_vec() }
        }
    }

    fn pixel(img: &Image, x: i32, y: i32) -> [u8; 4] {
        let p = ((y * img.w as i32 + x) * 4) as usize;
        img.px[p..p + 4].try_into().expect("píxel")
    }

    fn contrast_vs_terminal(c: COLORREF) -> f64 {
        let lum = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        let (r, g, b) = (lum((c.0 & 0xff) as u8), lum(((c.0 >> 8) & 0xff) as u8), lum(((c.0 >> 16) & 0xff) as u8));
        let l1 = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let l2 = 0.2126 * lum(0x1a) + 0.7152 * lum(0x1a) + 0.0722 * lum(0x1a);
        ((l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)) as f64
    }

    fn term_line_width(text: &str) -> i32 {
        unsafe {
            let font = CreateFontW(-26, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, w!("Consolas"));
            let dc = CreateCompatibleDC(HDC::default());
            let old = SelectObject(dc, font);
            let t = wide(text);
            let mut sz = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &t[..t.len() - 1], &mut sz);
            SelectObject(dc, old);
            let _ = DeleteObject(font);
            let _ = DeleteDC(dc);
            sz.cx
        }
    }

    #[ignore = "genera los fotogramas de escritorio de demo.gif en target/ui/demo"]
    #[test]
    fn demo_desktop_frames() {
        let dir = std::path::Path::new("target/ui/demo");
        let _ = std::fs::create_dir_all(dir);
        let bright = desktop_image(1000, 680);
        assert_eq!(&pixel(&bright, 880, 120)[..3], [0x1a, 0x1a, 0x1a]);
        let taskbar_px = pixel(&bright, 500, 660);
        assert_eq!(&taskbar_px[..3], [0x5a, 0x4c, 0x38]);
        assert!(taskbar_px[0] > taskbar_px[2], "la barra de tareas no es azulada: {taskbar_px:?}");
        let btn_px = pixel(&bright, 28, 660);
        assert_eq!(&btn_px[..3], [0x7a, 0x6e, 0x54]);
        assert!(btn_px[0] > btn_px[2], "el botón de la barra no es azulado: {btn_px:?}");
        for (x, y) in [(952i32, 646i32), (979, 646), (952, 673), (979, 673)] {
            assert_eq!(&pixel(&bright, x, y)[..3], [0x4c, 0x42, 0x38], "esquina ({x},{y}) del icono de la bandeja no es su fondo");
        }
        for c in [FG_TERM, ERROR_TERM, GREEN_TERM, MUTED_TERM] {
            assert!(contrast_vs_terminal(c) >= 4.5, "contraste de {c:?} sobre #1a1a1a");
        }
        let lines: [&str; 4] = [
            "error[E0599]: no method named `save`",
            " --> src\\capture.rs:42:14",
            "42 |     capture.save(path);",
            "  |            ^^^^ method not found",
        ];
        for line in lines {
            assert!(100 + term_line_width(line) <= DEMO_SEL.right - 12, "línea {line:?} cortada por la selección");
        }
        const {
            assert!(DEMO_SEL.left <= 88 && DEMO_SEL.top <= 190 - 12 && DEMO_SEL.bottom >= 292 + 34 + 12);
        }
        let stages: [(Option<RECT>, Option<POINT>, bool); 6] = [
            (None, None, false),
            (None, Some(POINT { x: 300, y: 150 }), true),
            (Some(RECT { left: DEMO_SEL.left, top: DEMO_SEL.top, right: 320, bottom: 260 }), Some(POINT { x: 320, y: 260 }), true),
            (Some(RECT { left: DEMO_SEL.left, top: DEMO_SEL.top, right: 540, bottom: DEMO_SEL.bottom }), Some(POINT { x: 540, y: DEMO_SEL.bottom }), true),
            (Some(DEMO_SEL), Some(POINT { x: DEMO_SEL.right, y: DEMO_SEL.bottom }), true),
            (None, None, false),
        ];
        let mut frames = Vec::new();
        for (i, (sel, cursor, dim)) in stages.into_iter().enumerate() {
            let frame = render_demo_stage(&bright.px, sel, cursor, "Drag to select   ·   Esc to cancel", dim);
            std::fs::write(dir.join(format!("desk-{i}.png")), frame.to_png()).expect("fotograma del demo");
            frames.push(frame);
        }
        assert_eq!(frames[0].px, bright.px);
        assert_eq!(frames[5].px, bright.px);
        let orig = pixel(&bright, 10, 10);
        let dimmed = pixel(&frames[1], 10, 10);
        assert_eq!(dimmed[0], ((orig[0] as u16 * 115) >> 8) as u8);
        assert_eq!(dimmed[1], ((orig[1] as u16 * 115) >> 8) as u8);
        assert_eq!(dimmed[2], ((orig[2] as u16 * 115) >> 8) as u8);
        println!("demo_desktop_frames: fondo terminal 0x1a1a1a, contraste ok, selección {}x{}", DEMO_SEL.right - DEMO_SEL.left, DEMO_SEL.bottom - DEMO_SEL.top);
    }

    #[test]
    #[ignore = "medición larga de 5120x1440"]
    fn bench_full_5120x1440_repaint() {
        unsafe {
            let (w, h) = (5120i32, 1440i32);
            let mut bright = Dib::new(w, h).expect("Dib");
            let px = bright.bytes();
            for i in 0..(w * h) {
                px[(i * 4) as usize..(i * 4 + 3) as usize].copy_from_slice(&[(i % 251) as u8, ((i / 251) % 251) as u8, ((i / 631) % 251) as u8]);
                px[(i * 4 + 3) as usize] = 255;
            }
            let mut back = Dib::new(w, BAND_H).expect("Dib trasero");
            let dst = Dib::new(w, h).expect("Dib");
            let font = make_font(15, system_dpi(), true);
            let t = std::time::Instant::now();
            paint_bands(dst.dc, RECT { left: 0, top: 0, right: w, bottom: h }, &mut bright, &mut back, font, POINT { x: 0, y: 0 }, Some(r(100, 100, 900, 700)), HINT_ES);
            println!("5120x1440 paint_bands: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
            let _ = DeleteObject(font);
        }
    }

    #[test]
    fn partial_dirty_strips_with_real_dib_match_full_repaint() {
        unsafe {
            let (w, h) = (700i32, 400i32);
            let mut bright = Dib::new(w, h).expect("Dib");
            bright.bytes().copy_from_slice(&pattern(w, h));
            let mut back = Dib::new(w, BAND_H).expect("Dib trasero");
            let mut back_expected = Dib::new(w, BAND_H).expect("Dib trasero");
            let font = make_font(15, system_dpi(), true);
            let origin = POINT { x: 0, y: 0 };
            let full = RECT { left: 0, top: 0, right: w, bottom: h };
            let mut screen = Dib::new(w, h).expect("Dib");
            paint_bands(screen.dc, full, &mut bright, &mut back, font, origin, None, HINT_ES);
            let seq = [
                r(80, 40, 260, 150),
                r(100, 50, 300, 180),
                r(120, 60, 220, 120),
                r(400, 200, 620, 340),
                r(450, 220, 650, 360),
                r(60, 30, 180, 90),
                r(350, 120, 550, 280),
            ];
            let mut prev = r(0, 0, 0, 0);
            for next in seq {
                for strip in dirty_strips(prev, next) {
                    let clipped = RECT {
                        left: strip.left.max(0),
                        top: strip.top.max(0),
                        right: strip.right.min(w),
                        bottom: strip.bottom.min(h),
                    };
                    if !rect_empty(clipped) {
                        paint_bands(screen.dc, clipped, &mut bright, &mut back, font, origin, Some(next), HINT_ES);
                    }
                }
                prev = next;
            }
            let mut expected = Dib::new(w, h).expect("Dib");
            paint_bands(expected.dc, full, &mut bright, &mut back_expected, font, origin, Some(seq[seq.len() - 1]), HINT_ES);
            let (a, b) = (screen.bytes().to_vec(), expected.bytes().to_vec());
            for p in 0..(w * h) as usize {
                if a[p * 4..p * 4 + 3] != b[p * 4..p * 4 + 3] {
                    panic!("primer distinto en píxel {p} (x={}, y={}): {:?} vs {:?}", p % w as usize, p / w as usize, &a[p * 4..p * 4 + 4], &b[p * 4..p * 4 + 4]);
                }
            }
            let _ = DeleteObject(font);
        }
    }

    #[test]
    fn incremental_dirty_strips_match_full_repaint() {
        unsafe {
            let (w, h) = (200i32, 120i32);
            let mut bright = Dib::new(w, h).expect("Dib");
            bright.bytes().copy_from_slice(&pattern(w, h));
            let bright_px = bright.bytes().to_vec();
            let full = RECT { left: 0, top: 0, right: w, bottom: h };
            let mut screen = reference(&bright_px, w, full, None);
            let mut prev = r(0, 0, 0, 0);
            let seq = [
                r(10, 10, 60, 50),
                r(10, 10, 90, 70),
                r(20, 20, 70, 55),
                r(150, 10, 190, 60),
                r(150, 10, 190, 60),
                r(0, 0, 200, 120),
                r(185, 105, 200, 120),
                r(0, 0, 5, 5),
                r(90, 40, 110, 60),
            ];
            for next in seq {
                for strip in dirty_strips(prev, next) {
                    let clipped = RECT {
                        left: strip.left.max(0),
                        top: strip.top.max(0),
                        right: strip.right.min(w),
                        bottom: strip.bottom.min(h),
                    };
                    if !rect_empty(clipped) {
                        repaint_into(&mut screen, w, &bright_px, w, clipped, Some(next));
                    }
                }
                let expected = reference(&bright_px, w, full, Some(next));
                if let Some(i) = screen.iter().zip(&expected).position(|(x, y)| x != y) {
                    panic!("tras {next:?} primer distinto en byte {i} (x={}, y={}): {screen:?} vs {expected:?}", i / 4 % w as usize, i / 4 / w as usize);
                }
                assert_eq!(screen.len(), expected.len());
                prev = next;
            }
        }
    }
}
