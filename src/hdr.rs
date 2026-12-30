//! Captura HDR con DXGI Desktop Duplication en scRGB.
//!
//! Con HDR activo, `BitBlt` devuelve el escritorio tonemapeado a SDR
//! (tonos lavados). Solo cuando una pantalla tiene el color avanzado
//! encendido se intenta `DuplicateOutput1` en `R16G16B16A16_FLOAT`
//! (scRGB), se divide por el nivel de blanco SDR de esa pantalla y se
//! codifica a sRGB de 8 bits. Cada pantalla se empareja con su salida
//! DXGI por nombre de dispositivo GDI y se captura con un dispositivo
//! D3D11 creado para su adaptador. Ante un fallo o al agotar el
//! presupuesto de espera del fotograma (~200 ms) solo esa pantalla
//! conserva el `BitBlt` ya hecho; las demás no se ven afectadas.

use std::time::{Duration, Instant};
use windows::{
    core::Interface,
    Win32::{
        Devices::Display::*,
        Foundation::*,
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Dwm::DwmFlush,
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

/// Pantalla por su nombre de dispositivo GDI (`\\.\DISPLAYn`).
///
/// El nombre es la única clave fiable para emparejarla con una salida
/// DXGI: `DesktopImageRegion` es relativa a la imagen de cada pantalla
/// y dos pantallas iguales dan la misma región.
#[derive(Clone)]
pub struct HdrMonitor {
    /// Nombre de `DISPLAYCONFIG_SOURCE_DEVICE_NAME.viewGdiDeviceName`.
    pub name: String,
    /// Color avanzado (HDR) encendido en esta pantalla.
    pub hdr: bool,
    /// Nivel de blanco SDR en nits; 0 si no se pudo consultar.
    pub white_nits: f32,
}

/// Pantalla por nombre que se puede capturar en HDR: existe, tiene el
/// color avanzado encendido y su nivel de blanco SDR es conocido.
/// Una SDR, aunque igual en tamaño a otra HDR, no entra aquí.
fn hdr_monitor<'a>(monitors: &'a [HdrMonitor], device_name: &str) -> Option<&'a HdrMonitor> {
    monitors
        .iter()
        .find(|m| m.name == device_name && m.hdr && m.white_nits > 0.0)
}

/// Convierte un nombre UTF-16 de 32 unidades a `String`, cortando en
/// la primera unidad nula.
fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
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

/// Pantallas activas con su nombre, estado HDR y nivel de blanco SDR,
/// sin cargar D3D11 ni DXGI. Incluye las SDR: el filtrado por HDR se
/// hace al emparejar por nombre, no antes.
pub fn monitor_infos() -> Vec<HdrMonitor> {
    unsafe {
        let mut num_paths: u32 = 0;
        let mut num_modes: u32 = 0;
        let flags = QDC_ONLY_ACTIVE_PATHS;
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
            let source = &path.sourceInfo;
            let target = &path.targetInfo;
            // Varios caminos pueden partir de la misma fuente: una
            // pantalla no se cuenta dos veces.
            if seen.contains(&(source.adapterId, source.id)) {
                continue;
            }
            seen.push((source.adapterId, source.id));
            // El nombre GDI de la fuente es la clave de emparejamiento
            // con `DXGI_OUTPUT_DESC.DeviceName`.
            let Some(name_info) = device_info::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(
                DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                source.adapterId,
                source.id,
            ) else {
                continue;
            };
            let name = wide_to_string(&name_info.viewGdiDeviceName);
            if name.is_empty() {
                continue;
            }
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
            out.push(HdrMonitor {
                name,
                hdr,
                white_nits,
            });
        }
        out
    }
}

/// Crea un dispositivo D3D11 para el adaptador indicado.
///
/// Con un adaptador explícito hay que pedir `D3D_DRIVER_TYPE_UNKNOWN`:
/// `D3D_DRIVER_TYPE_HARDWARE` devuelve `E_INVALIDARG` en esta máquina.
unsafe fn create_device(adapter: &Dxgi::IDXGIAdapter) -> Option<(ID3D11Device, ID3D11DeviceContext)> {
    let mut dev: Option<ID3D11Device> = None;
    let mut ctx: Option<ID3D11DeviceContext> = None;
    let mut feature_level = D3D_FEATURE_LEVEL(0);
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    D3D11CreateDevice(
        Some(adapter),
        D3D_DRIVER_TYPE_UNKNOWN,
        None,
        D3D11_CREATE_DEVICE_FLAG(0),
        Some(&levels),
        D3D11_SDK_VERSION,
        Some(&mut dev),
        Some(&mut feature_level),
        Some(&mut ctx),
    )
    .ok()?;
    dev.zip(ctx)
}

/// Dispositivo del adaptador, reutilizado mientras dure la captura.
/// Un adaptador por entrada: una salida de otra GPU no debe intentar
/// duplicarse con el dispositivo de la primera.
unsafe fn device_for<'a>(
    cache: &'a mut Vec<((u32, i32), ID3D11Device, ID3D11DeviceContext)>,
    adapter: &Dxgi::IDXGIAdapter1,
) -> Option<(&'a ID3D11Device, &'a ID3D11DeviceContext)> {
    let desc = adapter.GetDesc1().ok()?;
    let key = (desc.AdapterLuid.LowPart, desc.AdapterLuid.HighPart);
    if let Some(pos) = cache.iter().position(|(k, _, _)| *k == key) {
        let entry = &cache[pos];
        return Some((&entry.1, &entry.2));
    }
    let adapter_base = adapter.cast::<Dxgi::IDXGIAdapter>().ok()?;
    let (dev, ctx) = create_device(&adapter_base)?;
    cache.push((key, dev, ctx));
    let entry = cache.last()?;
    Some((&entry.1, &entry.2))
}

/// Captura las pantallas HDR sobre `dst` (BGRA, ancho `dst_w`, alto
/// `dst_h`, origen `origin_x`/`origin_y` en el escritorio virtual).
/// Devuelve `true` si al menos una pantalla HDR se capturó. Las
/// pantallas que fallen conservan el `BitBlt` ya hecho en `dst` y no
/// impiden capturar las demás; si ninguna funciona, `dst` queda
/// intacto.
pub fn capture_hdr(dst: &mut [u8], dst_w: i32, dst_h: i32, origin_x: i32, origin_y: i32) -> bool {
    if dst_w <= 0 || dst_h <= 0 || dst.len() < (dst_w as usize) * (dst_h as usize) * 4 {
        return false;
    }
    let monitors = monitor_infos();
    if monitors.is_empty() {
        return false;
    }
    unsafe {
        let factory: Dxgi::IDXGIFactory1 = match Dxgi::CreateDXGIFactory1() {
            Ok(f) => f,
            Err(_) => return false,
        };
        let mut results: Vec<(RECT, Vec<u8>, u32, u32)> = Vec::new();
        // Varios adaptadores pueden enumerar la misma salida: un
        // nombre de dispositivo no se captura dos veces.
        let mut seen_names: Vec<String> = Vec::new();
        let mut devices: Vec<((u32, i32), ID3D11Device, ID3D11DeviceContext)> = Vec::new();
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
                let name = wide_to_string(&desc.DeviceName);
                if name.is_empty() || seen_names.contains(&name) {
                    continue;
                }
                seen_names.push(name.clone());
                // Empareja por nombre; una SDR o sin blanco conocido
                // se queda con el BitBlt sin tocar otras pantallas.
                let Some(monitor) = hdr_monitor(&monitors, &name) else {
                    continue;
                };
                let Some((dev, ctx)) = device_for(&mut devices, &adapter) else {
                    continue;
                };
                // Un fallo en esta pantalla no anula las demás.
                if let Some((rect, buf, w, h)) =
                    capture_output(output, dev, ctx, monitor, desc.DesktopCoordinates)
                {
                    results.push((rect, buf, w, h));
                }
            }
        }
        if results.is_empty() {
            return false;
        }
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
    // Con la pantalla quieta el compositor no presenta nada nuevo y el
    // primer fotograma puede llegar con `LastPresentTime` 0. Se fuerza
    // una composición para que haya un fotograma presentable.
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
                // El primer fotograma puede venir sin presentación: se
                // fuerza otra composición y se pide uno nuevo. Si el
                // segundo también llega con `LastPresentTime` 0 se
                // acepta: es la imagen actual del escritorio, y con la
                // pantalla quieta puede no haber otro fotograma.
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
    fn empareja_por_nombre_con_dos_pantallas_iguales() {
        // Dos pantallas del mismo tamaño (el tamaño no se consulta
        // aquí): solo el nombre distingue la HDR de la SDR.
        let monitors = vec![
            HdrMonitor {
                name: "\\\\.\\DISPLAY1".to_string(),
                hdr: true,
                white_nits: 240.0,
            },
            HdrMonitor {
                name: "\\\\.\\DISPLAY2".to_string(),
                hdr: false,
                white_nits: 240.0,
            },
        ];
        let hdr = hdr_monitor(&monitors, "\\\\.\\DISPLAY1").expect("DISPLAY1 es HDR");
        assert_eq!(hdr.white_nits, 240.0);
        assert!(
            hdr_monitor(&monitors, "\\\\.\\DISPLAY2").is_none(),
            "DISPLAY2 es SDR: se queda con BitBlt aunque sea igual en tamaño"
        );
        assert!(hdr_monitor(&monitors, "\\\\.\\DISPLAY3").is_none(), "nombre desconocido");
    }

    #[test]
    fn empareja_blancos_distintos_por_nombre() {
        let monitors = vec![
            HdrMonitor {
                name: "\\\\.\\DISPLAY1".to_string(),
                hdr: true,
                white_nits: 160.0,
            },
            HdrMonitor {
                name: "\\\\.\\DISPLAY2".to_string(),
                hdr: true,
                white_nits: 400.0,
            },
        ];
        assert_eq!(hdr_monitor(&monitors, "\\\\.\\DISPLAY1").unwrap().white_nits, 160.0);
        assert_eq!(hdr_monitor(&monitors, "\\\\.\\DISPLAY2").unwrap().white_nits, 400.0);
        // Una HDR sin blanco conocido no se captura por HDR.
        let mut sin_blanco = monitors.clone();
        sin_blanco[0].white_nits = 0.0;
        assert!(hdr_monitor(&sin_blanco, "\\\\.\\DISPLAY1").is_none());
        assert!(hdr_monitor(&sin_blanco, "\\\\.\\DISPLAY2").is_some());
    }

    #[test]
    fn nombre_utf16_se_corta_en_la_primera_nula() {
        let mut buf = [0u16; 32];
        for (i, u) in r"\\.\DISPLAY1".encode_utf16().enumerate() {
            buf[i] = u;
        }
        assert_eq!(wide_to_string(&buf), r"\\.\DISPLAY1");
        assert_eq!(wide_to_string(&[0, 0]), "");
        assert_eq!(wide_to_string(&['A' as u16]), "A");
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
            if let Ok(factory) = Dxgi::CreateDXGIFactory1::<Dxgi::IDXGIFactory1>() {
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
