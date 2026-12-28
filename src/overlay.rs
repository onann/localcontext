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
    dim: Dib,
    back: Dib,
    origin: POINT,
    start: Option<POINT>,
    sel: RECT,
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
        let (Some(mut bright), Some(mut dim), Some(back)) = (Dib::new(w, h), Dib::new(w, h), Dib::new(w, h)) else {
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
        for (d, s) in dim.bytes().iter_mut().zip(bright.bytes().iter()) {
            *d = ((*s as u16 * 115) >> 8) as u8;
        }
        // Indicación centrada arriba en el monitor principal.
        let dpi = system_dpi();
        let font = make_font(15, dpi, true);
        let old = SelectObject(dim.dc, font);
        SetBkMode(dim.dc, TRANSPARENT);
        SetTextColor(dim.dc, COLORREF(0xffffff));
        let top = -y + scale(28, dpi);
        let mut rc = RECT { left: -x, top, right: -x + GetSystemMetrics(SM_CXSCREEN), bottom: top + scale(40, dpi) };
        let mut t = wide("Arrastra para seleccionar   ·   Esc para cancelar");
        t.pop();
        DrawTextW(dim.dc, &mut t, &mut rc, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
        SelectObject(dim.dc, old);
        let _ = DeleteObject(font);

        OWNER.set(owner);
        STATE.set(Some(State { bright, dim, back, origin: POINT { x, y }, start: None, sel: RECT::default() }));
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
                STATE.with_borrow(|s| {
                    let Some(s) = s else { return };
                    let r = ps.rcPaint;
                    let (w, h) = (r.right - r.left, r.bottom - r.top);
                    let _ = BitBlt(s.back.dc, r.left, r.top, w, h, s.dim.dc, r.left, r.top, SRCCOPY);
                    let q = s.sel;
                    if s.start.is_some() && q.right > q.left && q.bottom > q.top {
                        let _ = BitBlt(s.back.dc, q.left, q.top, q.right - q.left, q.bottom - q.top, s.bright.dc, q.left, q.top, SRCCOPY);
                        let br = CreateSolidBrush(ACCENT);
                        for i in 1..=2 {
                            FrameRect(s.back.dc, &RECT { left: q.left - i, top: q.top - i, right: q.right + i, bottom: q.bottom + i }, br);
                        }
                        let _ = DeleteObject(br);
                    }
                    let _ = BitBlt(dc, r.left, r.top, w, h, s.back.dc, r.left, r.top, SRCCOPY);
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
                    s.sel = normalized(s.start?, point(lp));
                    let mut u = RECT::default();
                    // UnionRect ignora rectángulos vacíos: se inflan antes por el borde.
                    let grow = |r: RECT| RECT { left: r.left - 3, top: r.top - 3, right: r.right + 3, bottom: r.bottom + 3 };
                    let _ = UnionRect(&mut u, &grow(old), &grow(s.sel));
                    Some(u)
                });
                if let Some(u) = dirty {
                    let _ = InvalidateRect(hwnd, Some(&u), false);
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
