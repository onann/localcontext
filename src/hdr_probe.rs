//! Sondas HDR de desarrollo, solo con la característica `hdr-probe` y
//! solo en tests: miden y comprueban la captura HDR contra pantallas
//! reales. Se ejecutan a mano con
//! `cargo test --features hdr-probe -- --ignored --nocapture`.
//!
//! Las cuatro conservadas protegen un comportamiento (tono contra
//! BitBlt, ventana SDR, afinidad que excluye la ventana, colores
//! conocidos en pantallas HDR); las de tiempos y memoria de la fase 1c,
//! que solo imprimían, se han retirado.

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};
    use windows::{
        core::Interface,
        Win32::{
            Foundation::*,
            Graphics::{
                Direct3D11::*,
                Dwm::DwmFlush,
                Dxgi::{self, Common::*},
            },
        },
    };
    use crate::hdr::*;

    // --- Diagnóstico 1c: helpers solo para tests #[ignore] ---

    fn mem_ex() -> Option<(usize, usize, usize)> {
        use windows::Win32::System::{ProcessStatus::*, Threading::GetCurrentProcess};
        unsafe {
            let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut counters as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            )
            .ok()?;
            Some((counters.WorkingSetSize, counters.PrivateUsage, counters.PagefileUsage))
        }
    }

    fn mib(bytes: usize) -> String {
        format!("{bytes} bytes ({:.2} MiB)", bytes as f64 / 1048576.0)
    }

    fn mem_line(contexto: &str) -> String {
        match mem_ex() {
            Some((ws, priv_, pf)) => format!(
                "{contexto}: conjunto de trabajo {} ; privada {} ; archivo de paginación {}",
                mib(ws),
                mib(priv_),
                mib(pf)
            ),
            None => format!("{contexto}: no se pudo medir la memoria"),
        }
    }

    struct DiagOutput {
        name: String,
        coords: RECT,
        output: Dxgi::IDXGIOutput,
        adapter: Dxgi::IDXGIAdapter1,
    }

    fn enum_outputs_diag() -> Vec<DiagOutput> {
        let mut out = Vec::new();
        unsafe {
            let Some(factory) = create_dxgi_factory1::<Dxgi::IDXGIFactory1>() else {
                return out;
            };
            let mut adapter_index = 0u32;
            loop {
                let Ok(adapter) = factory.EnumAdapters1(adapter_index) else { break };
                adapter_index += 1;
                let mut output_index = 0u32;
                loop {
                    let Ok(output) = adapter.EnumOutputs(output_index) else { break };
                    output_index += 1;
                    if let Ok(desc) = output.GetDesc() {
                        if desc.AttachedToDesktop.0 != 0 {
                            out.push(DiagOutput {
                                name: wide_to_string(&desc.DeviceName),
                                coords: desc.DesktopCoordinates,
                                output,
                                adapter: adapter.clone(),
                            });
                        }
                    }
                }
            }
        }
        out
    }

    fn rgb_from_bgra(buf: &[u8], idx: usize) -> (u8, u8, u8) {
        (buf[idx + 2], buf[idx + 1], buf[idx])
    }

    #[allow(dead_code)]
    struct RawFrame {
        data: Vec<u8>,
        pitch: usize,
        w: u32,
        h: u32,
        rotation: Rotation,
    }

    /// Duplica una salida y devuelve los valores `f16` crudos mapeados,
    /// sin la conversión de la tabla actual. Espejo de `capture_output`
    /// para que la columna con mapeo de tonos parta de lo mismo.
    unsafe fn capture_raw_once(
        output: Dxgi::IDXGIOutput,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
    ) -> Option<RawFrame> {
        let frame_start = Instant::now();
        let remaining = || BUDGET.saturating_sub(frame_start.elapsed());
        let output5 = output.cast::<Dxgi::IDXGIOutput5>().ok()?;
        let duplication = output5.DuplicateOutput1(device, 0, &[DXGI_FORMAT_R16G16B16A16_FLOAT]).ok()?;
        let desc = duplication.GetDesc();
        let (tex_w, tex_h) = (desc.ModeDesc.Width, desc.ModeDesc.Height);
        if tex_w == 0 || tex_h == 0 {
            return None;
        }
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: tex_w,
            Height: tex_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&staging_desc, None, Some(&mut staging)).ok()?;
        let staging = staging?;
        let _ = DwmFlush();
        let mut resource: Option<Dxgi::IDXGIResource> = None;
        let mut frame_info = Dxgi::DXGI_OUTDUPL_FRAME_INFO::default();
        let mut acquired = false;
        for attempt in 0..3 {
            let timeout = remaining().as_millis() as u32;
            if timeout == 0 {
                break;
            }
            match duplication.AcquireNextFrame(timeout, &mut frame_info, &mut resource) {
                Ok(()) => {
                    if frame_info.LastPresentTime == 0 && attempt == 0 && remaining() > Duration::from_millis(1) {
                        let _ = duplication.ReleaseFrame();
                        resource = None;
                        let _ = DwmFlush();
                        continue;
                    }
                    acquired = true;
                    break;
                }
                Err(e) => {
                    if e.code() == Dxgi::DXGI_ERROR_WAS_STILL_DRAWING
                        || e.code() == Dxgi::DXGI_ERROR_NOT_CURRENTLY_AVAILABLE
                    {
                        continue;
                    }
                    return None;
                }
            }
        }
        if !acquired {
            return None;
        }
        let Some(texture) = resource.and_then(|r| r.cast::<ID3D11Texture2D>().ok()) else {
            let _ = duplication.ReleaseFrame();
            return None;
        };
        context.CopyResource(&staging, &texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_err() {
            let _ = duplication.ReleaseFrame();
            return None;
        }
        let data = std::slice::from_raw_parts(
            mapped.pData as *const u8,
            mapped.RowPitch as usize * tex_h as usize,
        )
        .to_vec();
        let pitch = mapped.RowPitch as usize;
        context.Unmap(&staging, 0);
        let _ = duplication.ReleaseFrame();
        Some(RawFrame { data, pitch, w: tex_w, h: tex_h, rotation: Rotation::from_dxgi(desc.Rotation) })
    }

    #[test]
    #[ignore = "requiere pantallas reales; ejecutar a mano con -- --ignored --nocapture"]
    fn hdr_escalones_bitblt_actual_tono() {
        use windows::Win32::{
            Foundation::*,
            Graphics::Gdi::*,
            UI::WindowsAndMessaging::*,
        };
        eprintln!("1c escalones: {}", mem_line("antes"));
        let monitors = monitor_infos();
        for m in &monitors {
            eprintln!("pantalla: nombre={} hdr={} blanco={} nits", m.name, m.hdr, m.white_nits);
        }
        let outputs = enum_outputs_diag();
        let (vx, vy) = (
            unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) },
            unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) },
        );
        let (vw, vh) = (
            unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) },
            unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) },
        );
        let class_name = windows::core::w!("LocalCompanionHdrDiag1c");
        unsafe extern "system" fn wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: crate::util::instance(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }
        let (ww, wh) = (512i32, 256i32);
        let cell = 64i32;
        let steps = [0.25f32, 0.5, 1.0, 1.5, 2.0, 3.0, 4.0];
        type Hue = (&'static str, fn(f32) -> (f32, f32, f32));
        let hues: [Hue; 4] = [
            ("gris", |v| (v, v, v)),
            ("rojo", |v| (v, 0.2 * v, 0.2 * v)),
            ("verde", |v| (0.2 * v, v, 0.2 * v)),
            ("azul", |v| (0.2 * v, 0.2 * v, v)),
        ];
        let mut devices: Vec<((u32, i32), ID3D11Device, ID3D11DeviceContext)> = Vec::new();
        for diag in &outputs {
            let Some(monitor) = monitors.iter().find(|m| m.name == diag.name) else {
                continue;
            };
            if !monitor.hdr || monitor.white_nits <= 0.0 {
                eprintln!("pantalla {}: no HDR (hdr={} blanco={} nits): se omite", monitor.name, monitor.hdr, monitor.white_nits);
                continue;
            }
            if diag.coords.right - diag.coords.left < ww || diag.coords.bottom - diag.coords.top < wh {
                eprintln!("pantalla {}: demasiado pequeña para la ventana de diagnóstico, se omite", monitor.name);
                continue;
            }
            let white_scrgb = monitor.white_nits / 80.0;
            // Celdas: filas por matiz, columnas por escalón, más una
            // fuera de sRGB (-0,25; 0,5; 1,0) en la primera fila.
            let mut cells: Vec<(String, i32, i32, f32, f32, f32)> = Vec::new();
            for (row, (hue, make)) in hues.iter().enumerate() {
                for (col, &step) in steps.iter().enumerate() {
                    let (r, g, b) = make(step * white_scrgb);
                    cells.push((format!("{hue} {step}x"), col as i32, row as i32, r, g, b));
                }
            }
            cells.push(("fuera de sRGB".to_string(), 7, 0, -0.25, 0.5, 1.0));
            let mut px: Vec<u8> = Vec::with_capacity((ww * wh * 8) as usize);
            for y in 0..wh {
                for x in 0..ww {
                    let (r, g, b) = cells
                        .iter()
                        .find(|(_, cx, cy, _, _, _)| x / cell == *cx && y / cell == *cy)
                        .map(|(_, _, _, r, g, b)| (*r, *g, *b))
                        .unwrap_or((0.0, 0.0, 0.0));
                    for v in [r, g, b, 1.0] {
                        px.extend_from_slice(&float_to_half(v).to_le_bytes());
                    }
                }
            }
            let wx = (diag.coords.left + diag.coords.right - ww) / 2;
            let wy = (diag.coords.top + diag.coords.bottom - wh) / 2;
            let Ok(hwnd) = (unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST,
                    class_name,
                    class_name,
                    WS_POPUP | WS_VISIBLE,
                    wx,
                    wy,
                    ww,
                    wh,
                    None,
                    None,
                    crate::util::instance(),
                    None,
                )
            }) else {
                eprintln!("pantalla {}: no se pudo crear la ventana de diagnóstico", monitor.name);
                continue;
            };
            let Some((device, context)) = (unsafe { device_for(&mut devices, &diag.adapter) }) else {
                eprintln!("pantalla {}: no se pudo crear el dispositivo", monitor.name);
                let _ = unsafe { DestroyWindow(hwnd) };
                continue;
            };
            // Swapchain HDR scRGB; sin activar la ventana.
            let desc = Dxgi::DXGI_SWAP_CHAIN_DESC1 {
                Width: ww as u32,
                Height: wh as u32,
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                Stereo: BOOL(0),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: Dxgi::DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: Dxgi::DXGI_SCALING_STRETCH,
                SwapEffect: Dxgi::DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: 0,
            };
            let swapchain = unsafe {
                let Some(factory) = create_dxgi_factory1::<Dxgi::IDXGIFactory1>() else {
                    eprintln!("pantalla {}: sin fábrica DXGI", monitor.name);
                    let _ = DestroyWindow(hwnd);
                    continue;
                };
                let Ok(factory2) = factory.cast::<Dxgi::IDXGIFactory2>() else {
                    eprintln!("pantalla {}: sin IDXGIFactory2", monitor.name);
                    let _ = DestroyWindow(hwnd);
                    continue;
                };
                match factory2.CreateSwapChainForHwnd(device, hwnd, &desc, None, &diag.output) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("pantalla {}: CreateSwapChainForHwnd falló: {e}", monitor.name);
                        let _ = DestroyWindow(hwnd);
                        continue;
                    }
                }
            };
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                if let Ok(chain3) = swapchain.cast::<Dxgi::IDXGISwapChain3>() {
                    if let Err(e) = chain3.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709) {
                        eprintln!("pantalla {}: SetColorSpace1 falló: {e}", monitor.name);
                    }
                } else {
                    eprintln!("pantalla {}: sin IDXGISwapChain3 (color space no fijado)", monitor.name);
                }
                let Ok(texture) = swapchain.GetBuffer::<ID3D11Texture2D>(0) else {
                    eprintln!("pantalla {}: sin back buffer", monitor.name);
                    let _ = DestroyWindow(hwnd);
                    continue;
                };
                context.UpdateSubresource(
                    &texture,
                    0,
                    None,
                    px.as_ptr() as *const std::ffi::c_void,
                    (ww * 8) as u32,
                    0,
                );
                let present_hr = swapchain.Present(0, Dxgi::DXGI_PRESENT(0));
                if present_hr != windows::core::HRESULT(0) {
                    eprintln!("pantalla {}: Present devolvió {present_hr}", monitor.name);
                }
                std::thread::sleep(Duration::from_millis(150));
                let mut pt = POINT { x: 0, y: 0 };
                let _ = ClientToScreen(hwnd, &mut pt);
                let (sx, sy) = (pt.x, pt.y);
                // BitBlt de referencia.
                let t0 = Instant::now();
                let bi = crate::util::bitmap_info(ww, wh);
                let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                let Some(dib) = CreateDIBSection(
                    HDC::default(),
                    &bi,
                    DIB_RGB_COLORS,
                    &mut bits,
                    HANDLE::default(),
                    0,
                )
                .ok() else {
                    let _ = DestroyWindow(hwnd);
                    continue;
                };
                let dc = CreateCompatibleDC(HDC::default());
                let old = SelectObject(dc, dib);
                let screen = GetDC(hwnd);
                let _ = BitBlt(dc, 0, 0, ww, wh, screen, 0, 0, SRCCOPY);
                let _ = ReleaseDC(hwnd, screen);
                let bitblt_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let bb: Vec<u8> =
                    std::slice::from_raw_parts(bits as *const u8, (ww * wh * 4) as usize).to_vec();
                let _ = SelectObject(dc, old);
                let _ = DeleteDC(dc);
                let _ = DeleteObject(dib);
                // Captura actual sobre el escritorio virtual completo.
                let mut hdr_buf = vec![0u8; (vw * vh * 4) as usize];
                let t1 = Instant::now();
                let hdr_ok = capture_hdr(&mut hdr_buf, vw, vh, vx, vy);
                let hdr_ms = t1.elapsed().as_secs_f64() * 1000.0;
                // Captura cruda para el mapeo de tonos.
                let raw = capture_raw_once(diag.output.clone(), device, context);
                eprintln!(
                    "pantalla {} blanco={} nits (scRGB {}): BitBlt ventana {} ms; capture_hdr {} ms (ok={hdr_ok}); cruda={}",
                    monitor.name,
                    monitor.white_nits,
                    white_scrgb,
                    bitblt_ms,
                    hdr_ms,
                    raw.is_some()
                );
                let mut sub_white_bitblt_ok = 0usize;
                let mut sub_white_hdr_ok = 0usize;
                let mut sub_white_tone_ok = 0usize;
                let mut sub_white = 0usize;
                for (label, cx, cy, r, g, b) in &cells {
                    let (px_x, px_y) = (cx * cell + cell / 2, cy * cell + cell / 2);
                    let bb_idx = ((px_y * ww + px_x) * 4) as usize;
                    // La cruda y capture_hdr son de pantalla completa:
                    // la celda se localiza con el origen de la ventana.
                    let hdr_idx = (((sy - vy + px_y) * vw + (sx - vx + px_x)) * 4) as usize;
                    let bitblt = if bb_idx + 2 < bb.len() { rgb_from_bgra(&bb, bb_idx) } else { (0, 0, 0) };
                    let hdr = if hdr_idx + 2 < hdr_buf.len() { rgb_from_bgra(&hdr_buf, hdr_idx) } else { (0, 0, 0) };
                    let tone = match &raw {
                        Some(frame) if frame.rotation == Rotation::Identity => {
                            let off = ((sy - vy + px_y) as usize) * frame.pitch + ((sx - vx + px_x) as usize) * 8;
                            let half = |k: usize| -> f32 {
                                half_to_f32(u16::from_le_bytes([frame.data[off + k], frame.data[off + k + 1]]))
                            };
                            tone_map_pixel(half(0), half(2), half(4), white_scrgb)
                        }
                        Some(_) => (0, 0, 0),
                        None => (0, 0, 0),
                    };
                    let expected = (
                        srgb_encode(r / white_scrgb),
                        srgb_encode(g / white_scrgb),
                        srgb_encode(b / white_scrgb),
                    );
                    let within = |a: (u8, u8, u8), e: (u8, u8, u8)| {
                        (a.0 as i32 - e.0 as i32).abs() <= 2
                            && (a.1 as i32 - e.1 as i32).abs() <= 2
                            && (a.2 as i32 - e.2 as i32).abs() <= 2
                    };
                    if r / white_scrgb <= 1.0 && g / white_scrgb <= 1.0 && b / white_scrgb <= 1.0 {
                        sub_white += 1;
                        if within(bitblt, expected) { sub_white_bitblt_ok += 1; }
                        if within(hdr, expected) { sub_white_hdr_ok += 1; }
                        if within(tone, expected) { sub_white_tone_ok += 1; }
                    }
                    eprintln!(
                        "escalon pantalla={} celda={} emitido_scRGB=({r:.3},{g:.3},{b:.3}) en_blanco=({:.3},{:.3},{:.3}) esperado={:?} BitBlt={:?} HDR_actual={:?} tono={:?}",
                        monitor.name,
                        label,
                        r / white_scrgb,
                        g / white_scrgb,
                        b / white_scrgb,
                        expected,
                        bitblt,
                        hdr,
                        tone,
                    );
                }
                eprintln!(
                    "escalon pantalla={} resumen <=blanco: {sub_white_bitblt_ok}/{sub_white} BitBlt dentro de 2, {sub_white_hdr_ok}/{sub_white} HDR actual, {sub_white_tone_ok}/{sub_white} tono (de {sub_white} celdas)",
                    monitor.name
                );
                drop(swapchain);
                let _ = DestroyWindow(hwnd);
            }
        }
        eprintln!("1c escalones: {}", mem_line("después"));
    }

    #[test]
    #[ignore = "requiere pantallas reales; ejecutar a mano con -- --ignored --nocapture"]
    fn hdr_ventana_sdr_coincide_bitblt_y_final() {
        use windows::Win32::{
            Foundation::*,
            Graphics::Gdi::*,
            UI::WindowsAndMessaging::*,
        };
        eprintln!("1e ventana SDR: {}", mem_line("antes"));
        let monitors = monitor_infos();
        let outputs = enum_outputs_diag();
        unsafe extern "system" fn wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        let class_name = windows::core::w!("LocalCompanionHdrSdr1e");
        unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: crate::util::instance(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }
        // Colores SDR: (nombre, RGB esperado, COLORREF 0x00BBGGRR).
        let colorref = |r: u8, g: u8, b: u8| COLORREF(((b as u32) << 16) | ((g as u32) << 8) | r as u32);
        let colors: [(&str, (u8, u8, u8), COLORREF); 12] = [
            ("negro", (0, 0, 0), colorref(0, 0, 0)),
            ("blanco", (255, 255, 255), colorref(255, 255, 255)),
            ("gris 128", (128, 128, 128), colorref(128, 128, 128)),
            ("gris 32", (32, 32, 32), colorref(32, 32, 32)),
            ("rojo", (255, 0, 0), colorref(255, 0, 0)),
            ("verde", (0, 255, 0), colorref(0, 255, 0)),
            ("azul", (0, 0, 255), colorref(0, 0, 255)),
            ("amarillo", (255, 255, 0), colorref(255, 255, 0)),
            ("cian", (0, 255, 255), colorref(0, 255, 255)),
            ("magenta", (255, 0, 255), colorref(255, 0, 255)),
            ("naranja", (255, 128, 0), colorref(255, 128, 0)),
            ("#336699", (51, 102, 153), colorref(51, 102, 153)),
        ];
        let (ww, wh) = (256i32, 256i32);
        let within1 = |a: (u8, u8, u8), e: (u8, u8, u8)| {
            (a.0 as i32 - e.0 as i32).abs() <= 1
                && (a.1 as i32 - e.1 as i32).abs() <= 1
                && (a.2 as i32 - e.2 as i32).abs() <= 1
        };
        for diag in &outputs {
            let monitor = monitors.iter().find(|m| m.name == diag.name);
            let (hdr, white_nits) = match monitor {
                Some(m) => (m.hdr, m.white_nits),
                None => (false, 0.0),
            };
            if diag.coords.right - diag.coords.left < ww || diag.coords.bottom - diag.coords.top < wh {
                eprintln!("sdr pantalla={} hdr={} blanco={} nits: demasiado pequeña, se omite", diag.name, hdr, white_nits);
                continue;
            }
            let wx = (diag.coords.left + diag.coords.right - ww) / 2;
            let wy = (diag.coords.top + diag.coords.bottom - wh) / 2;
            let Ok(hwnd) = (unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST,
                    class_name,
                    class_name,
                    WS_POPUP | WS_VISIBLE,
                    wx,
                    wy,
                    ww,
                    wh,
                    None,
                    None,
                    crate::util::instance(),
                    None,
                )
            }) else {
                eprintln!("sdr pantalla={}: no se pudo crear la ventana", diag.name);
                continue;
            };
            let mut pt = POINT { x: 0, y: 0 };
            let _ = unsafe { ClientToScreen(hwnd, &mut pt) };
            let (sx, sy) = (pt.x, pt.y);
            let mut bitblt_ok = 0usize;
            let mut final_ok = 0usize;
            let mut frames_seen = 0usize;
            for (label, expected, ref_color) in &colors {
                // Rellena toda la ventana con el color SDR y deja que
                // el escritorio publique el nuevo fotograma.
                unsafe {
                    let hdc = GetDC(hwnd);
                    if !hdc.0.is_null() {
                        let brush = CreateSolidBrush(*ref_color);
                        let _ = FillRect(
                            hdc,
                            &RECT { left: 0, top: 0, right: ww, bottom: wh },
                            brush,
                        );
                        let _ = DeleteObject(brush);
                        let _ = ReleaseDC(hwnd, hdc);
                    }
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                std::thread::sleep(Duration::from_millis(60));
                // BitBlt de la ventana (referencia).
                let bi = crate::util::bitmap_info(ww, wh);
                let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                let Some(dib) = (unsafe {
                    CreateDIBSection(HDC::default(), &bi, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0)
                })
                .ok() else {
                    let _ = unsafe { DestroyWindow(hwnd) };
                    break;
                };
                let dc = unsafe { CreateCompatibleDC(HDC::default()) };
                let old = unsafe { SelectObject(dc, dib) };
                let screen = unsafe { GetDC(hwnd) };
                let _ = unsafe { BitBlt(dc, 0, 0, ww, wh, screen, 0, 0, SRCCOPY) };
                let _ = unsafe { ReleaseDC(hwnd, screen) };
                let bb: Vec<u8> = unsafe {
                    std::slice::from_raw_parts(bits as *const u8, (ww * wh * 4) as usize).to_vec()
                };
                let _ = unsafe { SelectObject(dc, old) };
                let _ = unsafe { DeleteDC(dc) };
                let _ = unsafe { DeleteObject(dib) };
                let center = ((wh / 2 * ww + ww / 2) * 4) as usize;
                let bitblt = rgb_from_bgra(&bb, center);
                // Fotograma final del auxiliar: `capture_hdr_frames`
                // devuelve cada pantalla HDR con su rectángulo en
                // coordenadas del escritorio virtual.
                let t1 = Instant::now();
                let frames = capture_hdr_frames();
                let final_ms = t1.elapsed().as_secs_f64() * 1000.0;
                let (px, py) = (sx + ww / 2, sy + wh / 2);
                let mut final_px: Option<(u8, u8, u8)> = None;
                for (rect, buf, w, _h) in &frames {
                    if px >= rect.left && px < rect.right && py >= rect.top && py < rect.bottom {
                        frames_seen += 1;
                        let idx = (((py - rect.top) * (*w as i32) + (px - rect.left)) * 4) as usize;
                        if idx + 2 < buf.len() {
                            final_px = Some(rgb_from_bgra(buf, idx));
                        }
                        break;
                    }
                }
                let bb_ok = within1(bitblt, *expected);
                let f_ok = final_px.is_some_and(|f| within1(f, *expected));
                if bb_ok {
                    bitblt_ok += 1;
                }
                if f_ok {
                    final_ok += 1;
                }
                eprintln!(
                    "sdr pantalla={} hdr={} blanco={} nits color={} esperado={:?} BitBlt={:?} final={:?} final_ms={:.1} bitblt_dentro1={} final_dentro1={}",
                    diag.name,
                    hdr,
                    white_nits,
                    label,
                    expected,
                    bitblt,
                    final_px,
                    final_ms,
                    bb_ok,
                    f_ok
                );
            }
            eprintln!(
                "sdr pantalla={} hdr={} resumen: BitBlt {}/{} dentro de 1, final HDR {}/{} dentro de 1, muestras con fotograma HDR {}/{}",
                diag.name,
                hdr,
                bitblt_ok,
                colors.len(),
                final_ok,
                colors.len(),
                frames_seen,
                colors.len()
            );
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        eprintln!("1e ventana SDR: {}", mem_line("después"));
    }

    #[test]
    #[ignore = "requiere pantallas reales; ejecutar a mano con -- --ignored --nocapture"]
    fn hdr_affinity_excluye_ventana_de_duplicacion() {
        use windows::Win32::{
            Foundation::*,
            Graphics::Gdi::*,
            UI::WindowsAndMessaging::*,
        };
        let monitors = monitor_infos();
        let outputs = enum_outputs_diag();
        unsafe extern "system" fn wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        let class_name = windows::core::w!("LocalCompanionHdrAffinity1e");
        unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: crate::util::instance(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }
        let (ww, wh) = (256i32, 256i32);
        // Magenta (255, 0, 255) en COLORREF 0x00BBGGRR.
        let magenta = COLORREF(0x00FF_00FF);
        let expected = (255u8, 0u8, 255u8);
        for diag in &outputs {
            let Some(monitor) = monitors.iter().find(|m| m.name == diag.name) else {
                continue;
            };
            if !monitor.hdr {
                eprintln!("affinity pantalla={}: sin HDR, se omite", diag.name);
                continue;
            }
            if diag.coords.right - diag.coords.left < ww || diag.coords.bottom - diag.coords.top < wh {
                eprintln!("affinity pantalla={}: demasiado pequeña, se omite", diag.name);
                continue;
            }
            let wx = (diag.coords.left + diag.coords.right - ww) / 2;
            let wy = (diag.coords.top + diag.coords.bottom - wh) / 2;
            let Ok(hwnd) = (unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST,
                    class_name,
                    class_name,
                    WS_POPUP | WS_VISIBLE,
                    wx,
                    wy,
                    ww,
                    wh,
                    None,
                    None,
                    crate::util::instance(),
                    None,
                )
            }) else {
                eprintln!("affinity pantalla={}: no se pudo crear la ventana", diag.name);
                continue;
            };
            unsafe {
                let hdc = GetDC(hwnd);
                if !hdc.0.is_null() {
                    let brush = CreateSolidBrush(magenta);
                    let _ = FillRect(
                        hdc,
                        &RECT { left: 0, top: 0, right: ww, bottom: wh },
                        brush,
                    );
                    let _ = DeleteObject(brush);
                    let _ = ReleaseDC(hwnd, hdc);
                }
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            std::thread::sleep(Duration::from_millis(100));
            let mut pt = POINT { x: 0, y: 0 };
            let _ = unsafe { ClientToScreen(hwnd, &mut pt) };
            let (px, py) = (pt.x + ww / 2, pt.y + wh / 2);
            let sample = |frames: &Vec<(RECT, Vec<u8>, u32, u32)>| -> Option<(u8, u8, u8)> {
                for (rect, buf, w, _h) in frames {
                    if px >= rect.left && px < rect.right && py >= rect.top && py < rect.bottom {
                        let idx = (((py - rect.top) * (*w as i32) + (px - rect.left)) * 4) as usize;
                        if idx + 2 < buf.len() {
                            return Some(rgb_from_bgra(buf, idx));
                        }
                        return None;
                    }
                }
                None
            };
            let before = sample(&capture_hdr_frames());
            let affinity_ok = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok() };
            std::thread::sleep(Duration::from_millis(150));
            let after = sample(&capture_hdr_frames());
            eprintln!(
                "affinity pantalla={} esperado={:?} antes={:?} despues={:?} afinidad_ok={} excluida={}",
                diag.name,
                expected,
                before,
                after,
                affinity_ok,
                before == Some(expected) && after.is_some_and(|a| a != expected)
            );
            let _ = unsafe { DestroyWindow(hwnd) };
        }
    }

    #[test]
    #[ignore = "requiere pantallas reales; ejecutar a mano con -- --ignored --nocapture"]
    fn colores_conocidos_en_todas_las_pantallas() {
        use windows::Win32::{
            Foundation::*,
            Graphics::Gdi::*,
            System::{ProcessStatus::*, Threading::GetCurrentProcess},
            UI::WindowsAndMessaging::*,
        };
        fn working_set() -> Option<usize> {
            unsafe {
                let mut counters = PROCESS_MEMORY_COUNTERS::default();
                GetProcessMemoryInfo(
                    GetCurrentProcess(),
                    &mut counters,
                    std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                )
                .ok()?;
                Some(counters.WorkingSetSize)
            }
        }
        let mem_before = working_set();
        eprintln!(
            "debug_assertions={} (release si false); memoria en reposo antes: {}",
            cfg!(debug_assertions),
            mem_before.map_or("no se pudo medir".to_string(), |b| format!("{b} bytes ({:.2} MiB)", b as f64 / 1048576.0))
        );
        let monitors = monitor_infos();
        for m in &monitors {
            eprintln!(
                "pantalla: nombre={} hdr={} blanco={} nits",
                m.name, m.hdr, m.white_nits
            );
        }
        // Salidas DXGI con sus coordenadas del escritorio virtual:
        // el emparejamiento con `monitor_infos` es por nombre.
        let mut outputs: Vec<(String, RECT)> = Vec::new();
        unsafe {
            if let Some(factory) = create_dxgi_factory1::<Dxgi::IDXGIFactory1>() {
                let mut adapter_index = 0u32;
                loop {
                    let Ok(adapter) = factory.EnumAdapters1(adapter_index) else {
                        break;
                    };
                    adapter_index += 1;
                    let mut output_index = 0u32;
                    loop {
                        let Ok(output) = adapter.EnumOutputs(output_index) else {
                            break;
                        };
                        output_index += 1;
                        if let Ok(desc) = output.GetDesc() {
                            if desc.AttachedToDesktop.0 != 0 {
                                outputs.push((wide_to_string(&desc.DeviceName), desc.DesktopCoordinates));
                            }
                        }
                    }
                }
            }
        }
        for (name, coords) in &outputs {
            eprintln!(
                "salida DXGI: nombre={} coordenadas=({},{})-({},{})",
                name, coords.left, coords.top, coords.right, coords.bottom
            );
        }
        let matched: Vec<(&HdrMonitor, RECT)> = outputs
            .iter()
            .filter_map(|(name, coords)| monitors.iter().find(|m| &m.name == name).map(|m| (m, *coords)))
            .collect();
        if matched.is_empty() {
            eprintln!("sin salidas DXGI emparejadas por nombre: prueba omitida");
            return;
        }
        unsafe extern "system" fn wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        let class_name = windows::core::w!("LocalCompanionHdrTest");
        unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: crate::util::instance(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        }
        // Seis franjas verticales de 100 px: (nombre, RGB, COLORREF
        // 0x00BBGGRR).
        let bands: [(&str, (u8, u8, u8), COLORREF); 6] = [
            ("blanco", (255, 255, 255), COLORREF(0x00FF_FFFF)),
            ("gris 128", (128, 128, 128), COLORREF(0x0080_8080)),
            ("rojo", (255, 0, 0), COLORREF(0x0000_00FF)),
            ("verde", (0, 255, 0), COLORREF(0x0000_FF00)),
            ("azul", (0, 0, 255), COLORREF(0x00FF_0000)),
            ("#336699", (51, 102, 153), COLORREF(0x0099_6633)),
        ];
        let (ww, wh) = (600i32, 200i32);
        let (vx, vy) = (
            unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) },
            unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) },
        );
        let (vw, vh) = (
            unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) },
            unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) },
        );
        let mut hdr_results: Vec<(&str, bool, usize)> = Vec::new();
        for (mon, coords) in &matched {
            if coords.right - coords.left < ww || coords.bottom - coords.top < wh {
                eprintln!("pantalla {}: demasiado pequeña para la ventana, se omite", mon.name);
                continue;
            }
            let wx = (coords.left + coords.right - ww) / 2;
            let wy = (coords.top + coords.bottom - wh) / 2;
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST,
                    class_name,
                    class_name,
                    WS_POPUP | WS_VISIBLE,
                    wx,
                    wy,
                    ww,
                    wh,
                    None,
                    None,
                    crate::util::instance(),
                    None,
                )
            };
            let Ok(hwnd) = hwnd else {
                eprintln!("pantalla {}: no se pudo crear la ventana de prueba", mon.name);
                continue;
            };
            unsafe {
                let hdc = GetDC(hwnd);
                if !hdc.0.is_null() {
                    for (i, (_, _, color)) in bands.iter().enumerate() {
                        let brush = CreateSolidBrush(*color);
                        let _ = FillRect(
                            hdc,
                            &RECT {
                                left: i as i32 * 100,
                                top: 0,
                                right: i as i32 * 100 + 100,
                                bottom: wh,
                            },
                            brush,
                        );
                        let _ = DeleteObject(brush);
                    }
                    let _ = ReleaseDC(hwnd, hdc);
                }
                // Sin activar: un instante visible y se captura.
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                std::thread::sleep(std::time::Duration::from_millis(250));
                let mut pt = POINT { x: 0, y: 0 };
                let _ = ClientToScreen(hwnd, &mut pt);
                let (sx, sy) = (pt.x, pt.y);
                // BitBlt de referencia, una vez por pantalla.
                let t0 = Instant::now();
                let bi = crate::util::bitmap_info(ww, wh);
                let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                let Some(dib) = CreateDIBSection(
                    HDC::default(),
                    &bi,
                    DIB_RGB_COLORS,
                    &mut bits,
                    HANDLE::default(),
                    0,
                )
                .ok() else {
                    let _ = DestroyWindow(hwnd);
                    continue;
                };
                let dc = CreateCompatibleDC(HDC::default());
                let old = SelectObject(dc, dib);
                let screen = GetDC(hwnd);
                let _ = BitBlt(dc, 0, 0, ww, wh, screen, 0, 0, SRCCOPY);
                let _ = ReleaseDC(hwnd, screen);
                let bitblt_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let bb: Vec<u8> =
                    std::slice::from_raw_parts(bits as *const u8, (ww * wh * 4) as usize).to_vec();
                let _ = SelectObject(dc, old);
                let _ = DeleteDC(dc);
                let _ = DeleteObject(dib);
                // 20 capturas HDR seguidas con la pantalla quieta.
                let mut times: Vec<f64> = Vec::new();
                let mut hits = 0usize;
                let mut first_hdr: Vec<u8> = Vec::new();
                for i in 0..20 {
                    let mut hdr_buf = vec![0u8; (vw * vh * 4) as usize];
                    let t = Instant::now();
                    let ok = capture_hdr(&mut hdr_buf, vw, vh, vx, vy);
                    times.push(t.elapsed().as_secs_f64() * 1000.0);
                    if i == 0 {
                        first_hdr = hdr_buf.clone();
                    }
                    let mut hit = ok;
                    if hit {
                        for (bi, (_, (er, eg, eb), _)) in bands.iter().enumerate() {
                            let px = bi as i32 * 100 + 50;
                            let idx = (((sy - vy) * vw + (sx - vx + px)) * 4) as usize;
                            if idx + 2 >= hdr_buf.len()
                                || (hdr_buf[idx] as i32 - *eb as i32).abs() > 2
                                || (hdr_buf[idx + 1] as i32 - *eg as i32).abs() > 2
                                || (hdr_buf[idx + 2] as i32 - *er as i32).abs() > 2
                            {
                                hit = false;
                                break;
                            }
                        }
                    }
                    if hit {
                        hits += 1;
                    }
                }
                // Tabla de colores de la primera captura.
                for (bi, (label, expected, _)) in bands.iter().enumerate() {
                    let px = bi as i32 * 100 + 50;
                    let bb_idx = ((100 * ww + px) * 4) as usize;
                    let hdr_idx = (((sy - vy) * vw + (sx - vx + px)) * 4) as usize;
                    let rgb = |buf: &[u8], idx: usize| -> (u8, u8, u8) {
                        (buf[idx + 2], buf[idx + 1], buf[idx])
                    };
                    eprintln!(
                        "pantalla {} franja {}: esperado RGB={:?} BitBlt RGB={:?} HDR RGB={:?}",
                        mon.name,
                        label,
                        expected,
                        rgb(&bb, bb_idx),
                        if hdr_idx + 2 < first_hdr.len() {
                            rgb(&first_hdr, hdr_idx)
                        } else {
                            (0, 0, 0)
                        }
                    );
                }
                let following: Vec<f64> = times.iter().skip(1).copied().collect();
                let following_summary = if following.is_empty() {
                    "sin capturas siguientes".to_string()
                } else {
                    let min = following.iter().copied().fold(f64::INFINITY, f64::min);
                    let max = following.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                    let mean = following.iter().sum::<f64>() / following.len() as f64;
                    format!("min={min:.1} media={mean:.1} max={max:.1} ms; valores={:?}", following.iter().map(|v| format!("{v:.1}")).collect::<Vec<_>>())
                };
                eprintln!(
                    "pantalla {} hdr={} blanco={} nits: aciertos HDR {hits}/20; BitBlt {bitblt_ms:.1} ms; primera captura {} ms; siguientes {following_summary}",
                    mon.name,
                    mon.hdr,
                    mon.white_nits,
                    times.first().copied().unwrap_or(f64::NAN),
                );
                let _ = DestroyWindow(hwnd);
                hdr_results.push((&mon.name, mon.hdr && mon.white_nits > 0.0, hits));
            }
        }
        let mem_after = working_set();
        eprintln!(
            "memoria en reposo después de capturar: {}",
            mem_after.map_or("no se pudo medir".to_string(), |b| format!("{b} bytes ({:.2} MiB)", b as f64 / 1048576.0))
        );
        for (name, is_hdr, hits) in &hdr_results {
            if *is_hdr {
                assert!(*hits > 0, "pantalla HDR {name}: 0 aciertos HDR sobre 20; resultados: {hdr_results:?}");
            }
        }
    }
}
