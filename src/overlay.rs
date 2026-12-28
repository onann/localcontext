//! Congela la pantalla y deja elegir un rectángulo.
use crate::{image::Image, util::*};
use std::{cell::RefCell, ffi::c_void};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::DwmFlush, Gdi::*},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};

pub const CLASS: PCWSTR = w!("LocalCompanionOverlay");

/// Mapa de bits de 32 bpp con su propio DC.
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

struct State {
    bright: Dib,
    /// Búfer trasero reutilizable, del tamaño del último rectángulo pintado
    /// (no del escritorio completo): se agranda solo si hace falta.
    back: Option<Dib>,
    font: HFONT,
    origin: POINT,
    start: Option<POINT>,
    sel: RECT,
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

/// Abre el selector. Al terminar manda `WM_APP_SHOT` a `owner` (LPARAM nulo si se cancela).
pub fn open(owner: HWND) {
    unsafe {
        if STATE.with_borrow(|s| s.is_some()) {
            return;
        }
        // Espera a que el compositor retire las ventanas que acabamos de ocultar.
        let _ = DwmFlush();
        let _ = DwmFlush();
        let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (w, h) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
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
        // El oscurecimiento y el texto se pintan sobre el búfer trasero,
        // solo en el rectángulo que cambia.
        let font = make_font(15, system_dpi(), true);
        OWNER.set(owner);
        STATE.set(Some(State { bright, back: None, font, origin: POINT { x, y }, start: None, sel: RECT::default() }));
        match CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, CLASS, w!("Selecciona una zona"), WS_POPUP, x, y, w, h, None, None, instance(), None) {
            Ok(hwnd) => {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                let _ = SetFocus(hwnd);
            }
            Err(_) => finish(None),
        }
    }
}

fn finish(result: Option<Box<(Image, RECT)>>) {
    STATE.set(None);
    let p = result.map_or(std::ptr::null_mut(), Box::into_raw);
    unsafe {
        if PostMessageW(OWNER.with_borrow(|o| *o), WM_APP_SHOT, WPARAM(0), LPARAM(p as isize)).is_err() && !p.is_null() {
            drop(Box::from_raw(p));
        }
    }
    // El selector ya está cerrado: una sola vez se devuelven las páginas.
    trim_working_set();
}

/// Franjas que cambian entre la selección anterior y la nueva, infladas
/// por el borde. Es la diferencia simétrica partida en franjas: un
/// desplazamiento solo invalida los dos extremos, no la unión entera.
fn dirty_strips(old: RECT, new: RECT) -> Vec<RECT> {
    let grow = |r: RECT| RECT { left: r.left - 3, top: r.top - 3, right: r.right + 3, bottom: r.bottom + 3 };
    let (a, b) = (grow(old), grow(new));
    let empty = |r: RECT| r.right <= r.left || r.bottom <= r.top;
    if empty(a) {
        return if empty(b) { Vec::new() } else { vec![b] };
    }
    if empty(b) {
        return vec![a];
    }
    let inter = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    if empty(inter) {
        return vec![a, b];
    }
    let (mut out, min_l, max_r) = (Vec::new(), a.left.min(b.left), a.right.max(b.right));
    if inter.top > a.top.min(b.top) {
        out.push(RECT { left: min_l, top: a.top.min(b.top), right: max_r, bottom: inter.top });
    }
    if inter.bottom < a.bottom.max(b.bottom) {
        out.push(RECT { left: min_l, top: inter.bottom, right: max_r, bottom: a.bottom.max(b.bottom) });
    }
    if inter.left > min_l {
        out.push(RECT { left: min_l, top: inter.top, right: inter.left, bottom: inter.bottom });
    }
    if inter.right < max_r {
        out.push(RECT { left: inter.right, top: inter.top, right: max_r, bottom: inter.bottom });
    }
    out
}

fn normalized(a: POINT, b: POINT) -> RECT {
    RECT { left: a.x.min(b.x), top: a.y.min(b.y), right: a.x.max(b.x), bottom: a.y.max(b.y) }
}

fn point(l: LPARAM) -> POINT {
    POINT { x: l.0 as i16 as i32, y: (l.0 >> 16) as i16 as i32 }
}

impl State {
    fn crop(&mut self) -> Option<Box<(Image, RECT)>> {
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
        Some(Box::new((Image { w: w as u32, h: h as u32, px }, screen)))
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
                    let bw = s.bright.w;
                    if s.back.as_ref().is_none_or(|b| b.w < w || b.h < h) {
                        s.back = Dib::new(w, h);
                    }
                    let Some(back) = s.back.as_mut() else { return };
                    {
                        // Copia de la captura y oscurecimiento (*115>>8, el
                        // mismo que antes) fuera de la selección, por filas.
                        let src = s.bright.bytes();
                        let dst = back.bytes();
                        for y in 0..h {
                            let a = ((r.top + y) * bw + r.left) * 4;
                            dst[(y * w * 4) as usize..((y + 1) * w * 4) as usize].copy_from_slice(&src[a as usize..a as usize + (w * 4) as usize]);
                        }
                        for y in 0..h {
                            for x in 0..w {
                                let inside = start
                                    && sel.right > sel.left
                                    && sel.bottom > sel.top
                                    && r.left + x >= sel.left
                                    && r.left + x < sel.right
                                    && r.top + y >= sel.top
                                    && r.top + y < sel.bottom;
                                if !inside {
                                    let p = &mut dst[((y * w + x) * 4) as usize..((y * w + x) * 4 + 3) as usize];
                                    for c in p.iter_mut() {
                                        *c = ((*c as u16 * 115) >> 8) as u8;
                                    }
                                    dst[((y * w + x) * 4 + 3) as usize] = 255;
                                }
                            }
                        }
                    }
                    if start && sel.right > sel.left && sel.bottom > sel.top {
                        let br = CreateSolidBrush(ACCENT);
                        for i in 1..=2 {
                            FrameRect(
                                back.dc,
                                &RECT { left: sel.left - i - r.left, top: sel.top - i - r.top, right: sel.right + i - r.left, bottom: sel.bottom + i - r.top },
                                br,
                            );
                        }
                        let _ = DeleteObject(br);
                    }
                    // Texto de ayuda: misma posición que antes, relativa al búfer.
                    let dpi = system_dpi();
                    let top = -origin.y + scale(28, dpi);
                    let mut rc = RECT { left: -origin.x - r.left, top: top - r.top, right: -origin.x + GetSystemMetrics(SM_CXSCREEN) - r.left, bottom: top + scale(40, dpi) - r.top };
                    if rc.right > 0 && rc.bottom > 0 && rc.left < w && rc.top < h {
                        let old = SelectObject(back.dc, s.font);
                        SetBkMode(back.dc, TRANSPARENT);
                        SetTextColor(back.dc, COLORREF(0xffffff));
                        let mut t = wide("Arrastra para seleccionar   ·   Esc para cancelar");
                        t.pop();
                        DrawTextW(back.dc, &mut t, &mut rc, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
                        SelectObject(back.dc, old);
                    }
                    let _ = BitBlt(dc, r.left, r.top, w, h, back.dc, 0, 0, SRCCOPY);
                });
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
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
                let shot = STATE.with_borrow_mut(|s| {
                    let s = s.as_mut()?;
                    s.sel = normalized(s.start.take()?, point(lp));
                    s.crop()
                });
                if shot.is_some() {
                    let _ = DestroyWindow(hwnd);
                    finish(shot);
                } else {
                    let _ = InvalidateRect(hwnd, None, false);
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
    fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rr, bottom: b }
    }
    #[test]
    fn dirty_strips_identical_is_empty() {
        assert!(dirty_strips(r(10, 10, 100, 100), r(10, 10, 100, 100)).is_empty());
    }
    #[test]
    fn dirty_strips_shift_right_only_ends() {
        let v = dirty_strips(r(10, 10, 100, 100), r(30, 10, 120, 100));
        assert_eq!(v, vec![r(7, 7, 27, 103), r(103, 7, 123, 103)]);
    }
    #[test]
    fn dirty_strips_disjoint_returns_both() {
        assert_eq!(dirty_strips(r(0, 0, 10, 10), r(50, 50, 60, 60)), vec![r(-3, -3, 13, 13), r(47, 47, 63, 63)]);
    }
    #[test]
    fn dirty_strips_contained_is_a_frame() {
        let v = dirty_strips(r(10, 10, 100, 100), r(30, 30, 80, 80));
        assert_eq!(v.len(), 4);
        assert!(v.contains(&r(7, 7, 103, 27)));
        assert!(v.contains(&r(7, 83, 103, 103)));
    }
}
