//! Captura HDR con DXGI Desktop Duplication en scRGB.
//!
//! Con HDR activo, `BitBlt` devuelve el escritorio tonemapeado a SDR
//! (tonos lavados). Solo cuando una pantalla tiene el color avanzado
//! encendido se intenta `DuplicateOutput1` en `R16G16B16A16_FLOAT`
//! (scRGB), se divide por el nivel de blanco SDR de esa pantalla y se
//! codifica a sRGB de 8 bits. Ante cualquier fallo o al agotar el
//! presupuesto de espera del fotograma (~200 ms) se conserva el
//! `BitBlt` ya hecho.

use std::time::{Duration, Instant};
use windows::{
    core::Interface,
    Win32::{
        Devices::Display::*,
        Foundation::*,
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Dxgi::{self, Common::*},
        },
    },
};

/// Presupuesto de espera de un fotograma HDR; vencido, se usa el `BitBlt`.
const BUDGET: Duration = Duration::from_millis(200);

/// Giro de la superficie capturada respecto al escritorio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rotation {
    Identity,
    /// 90º en sentido horario.
    Rotate90,
    Rotate180,
    /// 270º en sentido horario.
    Rotate270,
}

impl Rotation {
    fn from_dxgi(rotation: DXGI_MODE_ROTATION) -> Self {
        match rotation {
            DXGI_MODE_ROTATION_ROTATE90 => Rotation::Rotate90,
            DXGI_MODE_ROTATION_ROTATE180 => Rotation::Rotate180,
            DXGI_MODE_ROTATION_ROTATE270 => Rotation::Rotate270,
            _ => Rotation::Identity,
        }
    }

    /// Dimensiones del búfer de destino para una textura `src_w` x `src_h`.
    fn out_dims(self, src_w: u32, src_h: u32) -> (u32, u32) {
        match self {
            Rotation::Rotate90 | Rotation::Rotate270 => (src_h, src_w),
            Rotation::Identity | Rotation::Rotate180 => (src_w, src_h),
        }
    }
}

/// Pantalla con su región en coordenadas del escritorio virtual.
pub struct HdrMonitor {
    pub region: RECT,
    /// Color avanzado (HDR) encendido en esta pantalla.
    pub hdr: bool,
    /// Nivel de blanco SDR en nits; 0 si no se pudo consultar.
    pub white_nits: f32,
}

/// Decodifica un `f16` IEEE 754 a `f32`. NaN se deja como NaN y los
/// infinitos como infinitos: la codificación sRGB los recorta a 0/255.
pub fn half_to_f32(bits: u16) -> f32 {
    let negative = bits & 0x8000 != 0;
    let exp = ((bits >> 10) & 0x1f) as i32;
    let mant = (bits & 0x3ff) as f32;
    let value = if exp == 0 {
        if mant == 0.0 {
            0.0
        } else {
            mant / 1024.0 * 2f32.powi(-14)
        }
    } else if exp == 31 {
        if mant == 0.0 {
            if negative {
                f32::NEG_INFINITY
            } else {
                f32::INFINITY
            }
        } else {
            f32::NAN
        }
    } else {
        (1.0 + mant / 1024.0) * 2f32.powi(exp - 15)
    };
    if negative {
        -value
    } else {
        value
    }
}

/// Codifica un valor lineal 0..=1 a sRGB de 8 bits. Fuera de rango se
/// recorta; NaN da 0 y +inf da 255.
pub fn srgb_encode(v: f32) -> u8 {
    if v.is_nan() {
        return 0;
    }
    if v <= 0.0 {
        return 0;
    }
    if v >= 1.0 {
        return 255;
    }
    let s = if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5) as u8
}

/// Tabla `f16` -> sRGB para un nivel de blanco SDR en nits: divide
/// cada valor lineal por el blanco y codifica. El blanco SDR da 255.
pub fn make_table(white_nits: f32) -> [u8; 65536] {
    let mut table = [0u8; 65536];
    for (i, slot) in table.iter_mut().enumerate() {
        *slot = srgb_encode(half_to_f32(i as u16) / white_nits);
    }
    table
}

/// Convierte una textura scRGB `src_w` x `src_h` (paso de fila `pitch`
/// en bytes, halfs en orden R, G, B, A) a BGRA de 8 bits en `dst`,
/// girando según `rotation`. Solo se lee el rectángulo útil de cada
/// fila; el resto del paso se ignora.
#[allow(clippy::too_many_arguments)]
pub fn convert_sc_rgb(
    src: &[u8],
    pitch: usize,
    src_w: u32,
    src_h: u32,
    rotation: Rotation,
    table: &[u8; 65536],
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
) {
    if src_w == 0
        || src_h == 0
        || pitch < src_w as usize * 8
        || dst.len() < (dst_w as usize) * (dst_h as usize) * 4
    {
        return;
    }
    let read_half = |offset: usize| -> u8 {
        table[u16::from_le_bytes([src[offset], src[offset + 1]]) as usize]
    };
    for y in 0..dst_h {
        for x in 0..dst_w {
            let (sx, sy) = match rotation {
                Rotation::Identity => (x, y),
                Rotation::Rotate90 => (y, src_h - 1 - x),
                Rotation::Rotate180 => (src_w - 1 - x, src_h - 1 - y),
                Rotation::Rotate270 => (src_w - 1 - y, x),
            };
            let offset = sy as usize * pitch + sx as usize * 8;
            let o = ((y * dst_w + x) * 4) as usize;
            dst[o] = read_half(offset + 4);
            dst[o + 1] = read_half(offset + 2);
            dst[o + 2] = read_half(offset);
            dst[o + 3] = 255;
        }
    }
}

/// Lee una estructura de `DisplayConfigGetDeviceInfo` para un destino.
unsafe fn device_info<T>(
    kind: DISPLAYCONFIG_DEVICE_INFO_TYPE,
    adapter_id: LUID,
    id: u32,
) -> Option<T>
where
    T: Default + Copy,
{
    let mut packet = T::default();
    let header = &mut *(&mut packet as *mut T as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER);
    header.r#type = kind;
    header.size = std::mem::size_of::<T>() as u32;
    header.adapterId = adapter_id;
    header.id = id;
    if DisplayConfigGetDeviceInfo(header as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER) != 0 {
        return None;
    }
    Some(packet)
}

/// Pantallas activas con HDR y nivel de blanco SDR, sin cargar
/// D3D11 ni DXGI.
pub fn monitor_infos() -> Vec<HdrMonitor> {
    unsafe {
        let mut num_paths: u32 = 0;
        let mut num_modes: u32 = 0;
        // QDC_VIRTUAL_MODE_AWARE hace que se devuelvan también los
        // modos DISPLAYCONFIG_MODE_INFO_TYPE_DESKTOP_IMAGE.
        let flags = QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE;
        if GetDisplayConfigBufferSizes(flags, &mut num_paths, &mut num_modes).0 != 0 {
            return Vec::new();
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); num_paths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); num_modes as usize];
        let mut np = num_paths;
        let mut nm = num_modes;
        if QueryDisplayConfig(flags, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).0 != 0 {
            return Vec::new();
        }
        let mut out: Vec<HdrMonitor> = Vec::new();
        let mut seen = Vec::new();
        for path in &paths {
            let target = &path.targetInfo;
            if seen.contains(&(target.adapterId, target.id)) {
                continue;
            }
            seen.push((target.adapterId, target.id));
            // El modo de imagen de escritorio lleva el id del destino.
            let Some(mode) = modes
                .iter()
                .find(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_DESKTOP_IMAGE && m.id == target.id)
            else {
                continue;
            };
            let r = mode.Anonymous.desktopImageInfo.DesktopImageRegion;
            let region = RECT {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            };
            let hdr = device_info::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(
                DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                target.adapterId,
                target.id,
            )
            .map(|info| info.Anonymous.Anonymous._bitfield & 2 != 0)
            .unwrap_or(false);
            let white_raw = device_info::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(
                DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                target.adapterId,
                target.id,
            )
            .map(|info| info.SDRWhiteLevel);
            // `SDRWhiteLevel` es un múltiplo de 80 nits por 1000:
            // 3000 -> 240 nits. En scRGB 1,0 vale 80 nits, así que
            // la tabla divide por `white_nits / 80.0`.
            let white_nits = white_raw.map(|v| v as f32 * 80.0 / 1000.0).unwrap_or(0.0);
            // Varios caminos pueden describir la misma región: una
            // pantalla no se cuenta dos veces.
            if out.iter().any(|m| m.region.left == region.left && m.region.top == region.top && m.region.right == region.right && m.region.bottom == region.bottom) {
                continue;
            }
            out.push(HdrMonitor {
                region,
                hdr,
                white_nits,
            });
        }
        out
    }
}

/// Solapa dos rectángulos: área de intersección en píxeles.
fn overlap(a: &RECT, b: &RECT) -> i64 {
    let w = (a.right.min(b.right) - a.left.max(b.left)) as i64;
    let h = (a.bottom.min(b.bottom) - a.top.max(b.top)) as i64;
    if w > 0 && h > 0 {
        w * h
    } else {
        0
    }
}

/// Pantalla HDR correspondiente a una salida DXGI: la de mayor
/// solape con sus coordenadas de escritorio; si ninguna solapa, la de
/// tamaño coincidente.
fn match_monitor<'a>(monitors: &'a [HdrMonitor], coords: &RECT) -> Option<&'a HdrMonitor> {
    let mut best: Option<(&HdrMonitor, i64)> = None;
    for m in monitors {
        let area = overlap(&m.region, coords);
        if area > 0 && best.is_none_or(|(_, a)| area > a) {
            best = Some((m, area));
        }
    }
    if let Some((m, _)) = best {
        return Some(m);
    }
    let (w, h) = (
        (coords.right - coords.left) as i64,
        (coords.bottom - coords.top) as i64,
    );
    monitors.iter().find(|m| {
        let (rw, rh) = (
            (m.region.right - m.region.left) as i64,
            (m.region.bottom - m.region.top) as i64,
        );
        (rw == w && rh == h) || (rw == h && rh == w)
    })
}

/// Captura las pantallas HDR sobre `dst` (BGRA, ancho `dst_w`, alto
/// `dst_h`, origen `origin_x`/`origin_y` en el escritorio virtual).
/// Devuelve `true` solo si todas las pantallas HDR se capturaron;
/// si algo falla, `dst` queda intacto y se debe usar el `BitBlt`.
pub fn capture_hdr(dst: &mut [u8], dst_w: i32, dst_h: i32, origin_x: i32, origin_y: i32) -> bool {
    if dst_w <= 0 || dst_h <= 0 || dst.len() < (dst_w as usize) * (dst_h as usize) * 4 {
        return false;
    }
    let monitors: Vec<HdrMonitor> = monitor_infos()
        .into_iter()
        .filter(|m| m.hdr && m.white_nits > 0.0)
        .collect();
    if monitors.is_empty() {
        return false;
    }
    unsafe {
        let factory: Dxgi::IDXGIFactory1 = match Dxgi::CreateDXGIFactory1() {
            Ok(f) => f,
            Err(_) => return false,
        };
        let mut results: Vec<(RECT, Vec<u8>, u32, u32)> = Vec::new();
        // Varios adaptadores pueden enumerar la misma salida: una
        // región de escritorio no se captura dos veces.
        let mut seen_coords: Vec<RECT> = Vec::new();
        // Un solo dispositivo, perezoso: se crea en la primera salida
        // HDR. Con adaptador explícito `D3D11CreateDevice` devuelve
        // E_INVALIDARG en esta máquina (también por la API cruda), así
        // que se pide el adaptador por defecto; una salida de otra
        // GPU fallaría en `DuplicateOutput1` y quedaría el `BitBlt`.
        let mut device: Option<(ID3D11Device, ID3D11DeviceContext)> = None;
        let mut adapter_index = 0u32;
        loop {
            let adapter = match factory.EnumAdapters1(adapter_index) {
                Ok(a) => a,
                Err(_) => break,
            };
            adapter_index += 1;
            let mut output_index = 0u32;
            loop {
                let output = match adapter.EnumOutputs(output_index) {
                    Ok(o) => o,
                    Err(_) => break,
                };
                output_index += 1;
                let Ok(desc) = output.GetDesc() else {
                    continue;
                };
                if desc.AttachedToDesktop.0 == 0 {
                    continue;
                }
                if seen_coords.iter().any(|c| {
                    c.left == desc.DesktopCoordinates.left
                        && c.top == desc.DesktopCoordinates.top
                        && c.right == desc.DesktopCoordinates.right
                        && c.bottom == desc.DesktopCoordinates.bottom
                }) {
                    continue;
                }
                seen_coords.push(desc.DesktopCoordinates);
                let Some(monitor) = match_monitor(&monitors, &desc.DesktopCoordinates) else {
                    continue;
                };
                if device.is_none() {
                    let mut dev: Option<ID3D11Device> = None;
                    let mut ctx: Option<ID3D11DeviceContext> = None;
                    let mut feature_level = D3D_FEATURE_LEVEL(0);
                    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
                    let Ok(()) = D3D11CreateDevice(
                        Option::<&Dxgi::IDXGIAdapter>::None,
                        D3D_DRIVER_TYPE_HARDWARE,
                        None,
                        D3D11_CREATE_DEVICE_FLAG(0),
                        Some(&levels),
                        D3D11_SDK_VERSION,
                        Some(&mut dev),
                        Some(&mut feature_level),
                        Some(&mut ctx),
                    ) else {
                        return false;
                    };
                    device = dev.zip(ctx);
                }
                let Some((dev, ctx)) = device.as_ref() else {
                    return false;
                };
                let Some((rect, buf, w, h)) = capture_output(
                    output,
                    dev,
                    ctx,
                    monitor,
                    desc.DesktopCoordinates,
                ) else {
                    return false;
                };
                results.push((rect, buf, w, h));
            }
        }
        if results.is_empty() {
            return false;
        }
        // Todas las pantallas HDR capturadas: solo ahora se toca `dst`.
        for (rect, buf, w, h) in results {
            let dx = rect.left - origin_x;
            let dy = rect.top - origin_y;
            for y in 0..h as i32 {
                let (sy, dy_) = (y as usize, dy + y);
                if dy_ < 0 || dy_ >= dst_h {
                    continue;
                }
                for x in 0..w as i32 {
                    let dx_ = dx + x;
                    if dx_ < 0 || dx_ >= dst_w {
                        continue;
                    }
                    let s = (sy * w as usize + x as usize) * 4;
                    let d = (dy_ as usize * dst_w as usize + dx_ as usize) * 4;
                    dst[d..d + 4].copy_from_slice(&buf[s..s + 4]);
                }
            }
        }
        true
    }
}

/// Captura una salida DXGI en scRGB y la convierte a BGRA con la
/// orientación del escritorio. `None` ante cualquier fallo.
unsafe fn capture_output(
    output: Dxgi::IDXGIOutput,
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    monitor: &HdrMonitor,
    coords: RECT,
) -> Option<(RECT, Vec<u8>, u32, u32)> {
    // El presupuesto acota la espera del fotograma, no la creación
    // del dispositivo: la primera carga del driver ya supera los
    // 200 ms en esta máquina y no debe dejar el HDR sin probar.
    let frame_start = Instant::now();
    let remaining = || BUDGET.saturating_sub(frame_start.elapsed());
    let output5 = output.cast::<Dxgi::IDXGIOutput5>().ok()?;
    let duplication = output5.DuplicateOutput1(device, 0, &[DXGI_FORMAT_R16G16B16A16_FLOAT]).ok()?;
    let desc = duplication.GetDesc();
    let (tex_w, tex_h) = (desc.ModeDesc.Width, desc.ModeDesc.Height);
    if tex_w == 0 || tex_h == 0 {
        return None;
    }
    let rotation = Rotation::from_dxgi(desc.Rotation);
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: tex_w,
        Height: tex_h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging: Option<ID3D11Texture2D> = None;
    device.CreateTexture2D(&staging_desc, None, Some(&mut staging)).ok()?;
    let staging = staging?;
    let mut resource: Option<Dxgi::IDXGIResource> = None;
    let mut frame_info = Dxgi::DXGI_OUTDUPL_FRAME_INFO::default();
    let mut acquired = false;
    for _ in 0..3 {
        let timeout = remaining().as_millis() as u32;
        if timeout == 0 {
            break;
        }
        match duplication.AcquireNextFrame(timeout, &mut frame_info, &mut resource) {
            Ok(()) => {
                // El primer fotograma puede venir vacío: se descarta
                // y se pide otro mientras quede presupuesto.
                if frame_info.LastPresentTime == 0 && remaining() > Duration::from_millis(1) {
                    let _ = duplication.ReleaseFrame();
                    resource = None;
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
    if context
        .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        .is_err()
    {
        let _ = duplication.ReleaseFrame();
        return None;
    }
    let (dst_w, dst_h) = rotation.out_dims(tex_w, tex_h);
    let mut buf = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    let src = std::slice::from_raw_parts(
        mapped.pData as *const u8,
        mapped.RowPitch as usize * tex_h as usize,
    );
    let table = make_table(monitor.white_nits / 80.0);
    convert_sc_rgb(
        src,
        mapped.RowPitch as usize,
        tex_w,
        tex_h,
        rotation,
        &table,
        &mut buf,
        dst_w,
        dst_h,
    );
    context.Unmap(&staging, 0);
    let _ = duplication.ReleaseFrame();
    Some((coords, buf, dst_w, dst_h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn half_bits(value: u16) -> u16 {
        value
    }

    #[test]
    fn half_decodifica_valores_conocidos() {
        assert_eq!(half_to_f32(0x3c00), 1.0);
        assert_eq!(half_to_f32(0xbc00), -1.0);
        assert_eq!(half_to_f32(0x0000), 0.0);
        assert!(half_to_f32(0x8000).is_sign_negative() && half_to_f32(0x8000) == 0.0);
        assert_eq!(half_to_f32(0x3800), 0.5);
        assert_eq!(half_to_f32(0x3400), 0.25);
        assert_eq!(half_to_f32(0x3a00), 0.75);
        assert!(half_to_f32(0x0001) > 0.0 && half_to_f32(0x0001) < 0.001);
        assert!(half_to_f32(0x7c00).is_infinite());
        assert!(half_to_f32(0x7e00).is_nan());
    }

    #[test]
    fn srgb_recorta_y_codifica() {
        assert_eq!(srgb_encode(0.0), 0);
        assert_eq!(srgb_encode(1.0), 255);
        assert_eq!(srgb_encode(0.5), 188);
        assert_eq!(srgb_encode(0.25), 137);
        assert!((224..=225).contains(&srgb_encode(0.75)));
        assert_eq!(srgb_encode(2.0), 255);
        assert_eq!(srgb_encode(-1.0), 0);
        assert_eq!(srgb_encode(f32::NAN), 0);
        assert_eq!(srgb_encode(f32::INFINITY), 255);
        assert_eq!(srgb_encode(0.0031308), 10);
    }

    #[test]
    fn tabla_el_blanco_sdr_da_255_y_el_negro_0() {
        let table = make_table(0.5);
        assert_eq!(table[half_bits(0x3800) as usize], 255, "0,5 con blanco 0,5");
        assert_eq!(
            table[half_bits(0x3c00) as usize],
            255,
            "por encima del blanco"
        );
        assert_eq!(
            table[half_bits(0x3400) as usize],
            188,
            "0,25 con blanco 0,5"
        );
        assert_eq!(table[0], 0);
        assert_eq!(table[half_bits(0xbc00) as usize], 0, "negativo");
        assert_eq!(table[half_bits(0x7e00) as usize], 0, "NaN");
        assert_eq!(table[half_bits(0x7c00) as usize], 255, "infinito");
        let table400 = make_table(400.0);
        assert_eq!(table400[0], 0);
        assert_eq!(
            table400[half_bits(0x3c00) as usize],
            8,
            "1 nits con blanco 400 nits: rama lineal 12,92/400"
        );
    }

    fn gray_src(pixels: &[u16], w: u32, h: u32, pitch_extra: usize) -> Vec<u8> {
        let pitch = w as usize * 8 + pitch_extra;
        let mut src = vec![0xFFu8; pitch * h as usize];
        for (i, &half) in pixels.iter().enumerate() {
            let o = (i / w as usize) * pitch + (i % w as usize) * 8;
            for channel in 0..4 {
                src[o + channel * 2..o + channel * 2 + 2].copy_from_slice(&half.to_le_bytes());
            }
        }
        src
    }

    #[test]
    fn conversion_sin_giro_respeta_pitch() {
        let pixels = [0x3c00u16, 0x3800, 0x3400, 0x0000];
        let src = gray_src(&pixels, 2, 2, 16);
        let table = make_table(1.0);
        let mut dst = vec![0u8; 2 * 2 * 4];
        convert_sc_rgb(
            &src,
            2 * 8 + 16,
            2,
            2,
            Rotation::Identity,
            &table,
            &mut dst,
            2,
            2,
        );
        let expected: Vec<u8> = pixels
            .iter()
            .flat_map(|&h| {
                [
                    table[h as usize],
                    table[h as usize],
                    table[h as usize],
                    255u8,
                ]
            })
            .collect();
        assert_eq!(dst, expected);
    }

    #[test]
    fn conversion_gira_90_180_270() {
        // 2 columnas x 3 filas: [a b; c d; e f]
        let pixels = [0x3c00u16, 0x3800, 0x3400, 0x0000, 0x3a00, 0x3000];
        let src = gray_src(&pixels, 2, 3, 0);
        let table = make_table(1.0);
        let read =
            |dst: &[u8], w: u32, x: u32, y: u32| -> u8 { dst[((y * w + x) * 4) as usize + 2] };
        // 90 horario: destino (x,y) <- origen (y, H-1-x)
        let mut dst = vec![0u8; 3 * 2 * 4];
        convert_sc_rgb(&src, 16, 2, 3, Rotation::Rotate90, &table, &mut dst, 3, 2);
        assert_eq!(read(&dst, 3, 0, 0), table[0x3a00_usize], "e");
        assert_eq!(read(&dst, 3, 1, 0), table[0x3400_usize], "c");
        assert_eq!(read(&dst, 3, 2, 0), table[0x3c00_usize], "a");
        assert_eq!(read(&dst, 3, 0, 1), table[0x3000_usize], "f");
        assert_eq!(read(&dst, 3, 1, 1), table[0x0000_usize], "d");
        assert_eq!(read(&dst, 3, 2, 1), table[0x3800_usize], "b");
        // 180: destino (x,y) <- origen (W-1-x, H-1-y)
        let mut dst = vec![0u8; 2 * 3 * 4];
        convert_sc_rgb(&src, 16, 2, 3, Rotation::Rotate180, &table, &mut dst, 2, 3);
        assert_eq!(read(&dst, 2, 0, 0), table[0x3000_usize], "f");
        assert_eq!(read(&dst, 2, 1, 2), table[0x3c00_usize], "a");
        // 270 horario: destino (x,y) <- origen (W-1-y, x)
        let mut dst = vec![0u8; 3 * 2 * 4];
        convert_sc_rgb(&src, 16, 2, 3, Rotation::Rotate270, &table, &mut dst, 3, 2);
        assert_eq!(read(&dst, 3, 0, 0), table[0x3800_usize], "b");
        assert_eq!(read(&dst, 3, 2, 0), table[0x3000_usize], "f");
        assert_eq!(read(&dst, 3, 0, 1), table[0x3c00_usize], "a");
    }

    #[test]
    #[ignore = "requiere HDR activo; ejecutar a mano con -- --ignored --nocapture"]
    fn colores_conocidos_en_pantalla_hdr() {
        use windows::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};
        let monitors = monitor_infos();
        for m in &monitors {
            eprintln!(
                "pantalla: región ({},{})-({},{}) hdr={} blanco={} nits",
                m.region.left, m.region.top, m.region.right, m.region.bottom, m.hdr, m.white_nits
            );
        }
        let Some(mon) = monitors.iter().find(|m| m.hdr && m.white_nits > 0.0) else {
            eprintln!("sin pantallas con HDR activo: prueba omitida");
            return;
        };
        let (ww, wh) = (600i32, 200i32);
        let wx = (mon.region.left + mon.region.right - ww) / 2;
        let wy = (mon.region.top + mon.region.bottom - wh) / 2;
        unsafe extern "system" fn wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        let class_name = windows::core::w!("LocalCompanionHdrTest");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: crate::util::instance(),
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
            let Ok(hwnd) = CreateWindowExW(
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
            ) else {
                eprintln!("no se pudo crear la ventana de prueba");
                return;
            };
            // Seis franjas verticales de 100 px: blanco, gris 128, rojo,
            // verde, azul y #336699 (0x00BBGGRR).
            let bands: [(i32, COLORREF); 6] = [
                (0, COLORREF(0x00FF_FFFF)),
                (100, COLORREF(0x0080_8080)),
                (200, COLORREF(0x0000_00FF)),
                (300, COLORREF(0x0000_FF00)),
                (400, COLORREF(0x00FF_0000)),
                (500, COLORREF(0x0099_6633)),
            ];
            let hdc = GetDC(hwnd);
            if !hdc.0.is_null() {
                for (x, color) in bands {
                    let brush = CreateSolidBrush(color);
                    let _ = FillRect(
                        hdc,
                        &RECT {
                            left: x,
                            top: 0,
                            right: x + 100,
                            bottom: wh,
                        },
                        brush,
                    );
                    let _ = DeleteObject(brush);
                }
                let _ = ReleaseDC(hwnd, hdc);
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            std::thread::sleep(std::time::Duration::from_millis(250));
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
                return;
            };
            let dc = CreateCompatibleDC(HDC::default());
            let old = SelectObject(dc, dib);
            let screen = GetDC(hwnd);
            let ok = BitBlt(dc, 0, 0, ww, wh, screen, 0, 0, SRCCOPY);
            let _ = ReleaseDC(hwnd, screen);
            let bitblt_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let bb: Vec<u8> = std::slice::from_raw_parts(bits as *const u8, (ww * wh * 4) as usize).to_vec();
            // Captura HDR del escritorio virtual completo.
            let (vx, vy) = (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
            );
            let (vw, vh) = (
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            );
            let mut hdr_buf = vec![0u8; (vw * vh * 4) as usize];
            let t1 = Instant::now();
            let hdr_ok = capture_hdr(&mut hdr_buf, vw, vh, vx, vy);
            let hdr_ms = t1.elapsed().as_secs_f64() * 1000.0;
            eprintln!(
                "BitBlt: {bitblt_ms:.1} ms; HDR: {hdr_ms:.1} ms (ok={hdr_ok}); búfer HDR: {} bytes",
                hdr_buf.len()
            );
            let _ = SelectObject(dc, old);
            let _ = DeleteDC(dc);
            let _ = DeleteObject(dib);
            let _ = DestroyWindow(hwnd);
            assert!(
                hdr_ok,
                "capture_hdr no devolvió true en una pantalla con HDR"
            );
            // Centro de cada franja: diferencia máx. 2 por canal.
            for (i, _) in bands.iter().enumerate() {
                let px = i as i32 * 100 + 50;
                let bb_idx = ((100 * ww + px) * 4) as usize;
                let hdr_idx = (((sy - vy) * vw + (sx - vx + px)) * 4) as usize;
                let b = &bb[bb_idx..bb_idx + 3];
                let h = &hdr_buf[hdr_idx..hdr_idx + 3];
                eprintln!("franja {i}: BitBlt BGR={:?} HDR BGR={:?}", b, h);
                for c in 0..3 {
                    assert!(
                        (b[c] as i32 - h[c] as i32).abs() <= 2,
                        "franja {i} canal {c}: BitBlt {} frente a HDR {}",
                        b[c],
                        h[c]
                    );
                }
            }
            let _ = ok;
        }
    }
}
