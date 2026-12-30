//! Captura HDR con DXGI Desktop Duplication en scRGB.
//!
//! En pantallas con el color avanzado encendido, `BitBlt` devuelve el
//! escritorio tonemapeado a SDR: con ventanas SDR coincide con lo
//! esperado, pero con contenido scRGB ya sale demasiado claro por
//! debajo del blanco (gris 0,25x el blanco: 225 en vez de 137) y satura
//! a 255 en todos los canales desde 2x. La duplicación en
//! `R16G16B16A16_FLOAT` (scRGB), dividida por el nivel de blanco SDR
//! de esa pantalla y con mapeo de tonos solo por encima del blanco,
//! reproduce el valor esperado. Solo cuando una pantalla tiene el
//! color avanzado encendido se intenta `DuplicateOutput1`; cada
//! pantalla se empareja con su salida DXGI por nombre de dispositivo
//! GDI y se captura con un dispositivo D3D11 creado para su adaptador.
//! Ante un fallo o al agotar el presupuesto de espera del fotograma
//! (~200 ms) solo esa pantalla conserva el `BitBlt` ya hecho; las
//! demás no se ven afectadas.
//!
//! Este módulo solo lo carga el proceso auxiliar (`hdr_helper`): la
//! aplicación residente lo usa únicamente para `monitor_infos`, que
//! no carga D3D11 ni DXGI.

use std::time::{Duration, Instant};
use windows::{
    core::{s, w, Interface, Type},
    Win32::{
        Devices::Display::*,
        Foundation::*,
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Dwm::DwmFlush,
            Dxgi::{self, Common::*},
        },
        System::LibraryLoader::{GetProcAddress, LoadLibraryW},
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

/// Tabla `f16` -> valor lineal en unidades de blanco SDR: divide cada
/// valor scRGB por el blanco y lo deja en `f32`, para calcular el
/// canal máximo sin volver a decodificar el `f16` en cada píxel.
pub fn make_white_table(white_scrgb: f32) -> [f32; 65536] {
    let mut table = [0f32; 65536];
    if white_scrgb.is_finite() && white_scrgb > 0.0 {
        for (i, slot) in table.iter_mut().enumerate() {
            *slot = half_to_f32(i as u16) / white_scrgb;
        }
    }
    table
}

/// Convierte una textura scRGB como `convert_sc_rgb`, pero con mapeo
/// de tonos por encima del blanco: por debajo o en el blanco (canal
/// máximo <= 1,0 en unidades de blanco) usa la tabla de bytes y el
/// resultado es idéntico a la división por el blanco; por encima
/// comprime el exceso del canal máximo con
/// `1 + e / (1 + e / 2)` y escala los tres canales por el mismo
/// factor `t / m`, conservando el matiz. En el umbral el factor
/// tiende a 1, así que la función es continua y el blanco exacto
/// (1,0x) da 255. El umbral es 1,0 y no 0,9: comprimir a partir de
/// 0,9 tocaría valores SDR entre 0,9 y 1,0 y una ventana SDR dejaría
/// de salir idéntica a `BitBlt`.
#[allow(clippy::too_many_arguments)]
pub fn convert_sc_rgb_tone(
    src: &[u8],
    pitch: usize,
    src_w: u32,
    src_h: u32,
    rotation: Rotation,
    table: &[u8; 65536],
    white_table: &[f32; 65536],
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
            let (hr, hg, hb) = (
                u16::from_le_bytes([src[offset], src[offset + 1]]),
                u16::from_le_bytes([src[offset + 2], src[offset + 3]]),
                u16::from_le_bytes([src[offset + 4], src[offset + 5]]),
            );
            let (ur, ug, ub) = (white_table[hr as usize], white_table[hg as usize], white_table[hb as usize]);
            let m = ur.max(ug).max(ub);
            if m <= 1.0 {
                dst[o] = table[hb as usize];
                dst[o + 1] = table[hg as usize];
                dst[o + 2] = table[hr as usize];
            } else {
                let excess = m - 1.0;
                let target = 1.0 + excess / (1.0 + excess / 2.0);
                let scale = target / m;
                dst[o] = srgb_encode(ub * scale);
                dst[o + 1] = srgb_encode(ug * scale);
                dst[o + 2] = srgb_encode(ur * scale);
            }
            dst[o + 3] = 255;
        }
    }
}

/// Convierte una textura scRGB `src_w` x `src_h` (paso de fila `pitch`
/// en bytes, halfs en orden R, G, B, A) a BGRA de 8 bits en `dst`,
/// girando según `rotation`, dividiendo por el blanco con `table`.
/// Solo se lee el rectángulo útil de cada fila; el resto del paso se
/// ignora. La captura en producción usa `convert_sc_rgb_tone`.
#[allow(dead_code)] // Solo lo usan los tests de este módulo.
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

/// Codifica un `f32` como `f16` IEEE 754 para la ventana de diagnóstico
/// HDR. Solo se usan valores normales de `f16` (los escalones emitidos
/// son >= 0,15); los subnormales de `f16` y los valores por debajo de
/// `2^-14` se redondean a cero. NaN da un NaN `f16` canónico.
#[allow(dead_code)] // Solo lo usan los tests de diagnóstico de este módulo.
pub fn float_to_half(v: f32) -> u16 {
    if v.is_nan() {
        return 0x7e00;
    }
    let sign = if v.is_sign_negative() { 0x8000u16 } else { 0 };
    if v.is_infinite() {
        return sign | 0x7c00;
    }
    if v == 0.0 {
        return sign;
    }
    let exp = v.abs().log2().floor() as i32;
    if exp > 15 {
        return sign | 0x7c00;
    }
    if exp < -14 {
        return sign;
    }
    let frac = v.abs() / 2f32.powi(exp) - 1.0;
    let mut mant = (frac * 1024.0 + 0.5) as u32;
    let mut exp = exp;
    if mant >= 1024 {
        mant -= 1024;
        exp += 1;
        if exp > 15 {
            return sign | 0x7c00;
        }
    }
    sign | ((exp + 15) as u16) << 10 | mant as u16
}

/// Mapeo de tonos solo para el diagnóstico: idéntico a la conversión
/// actual (y, por tanto, al `BitBlt`, cuando ningún canal supera el
/// blanco) si el canal máximo está en o por debajo del blanco SDR.
/// Solo por encima del blanco comprime el exceso con
/// `1 + e / (1 + e / 2)` (derivada 1 en el blanco, asíntota 3) y escala
/// los tres canales por el mismo factor `t / m`, con `m` el canal
/// máximo en unidades de blanco: se conserva el matiz y ningún canal
/// por debajo del blanco se toca en píxeles que no superen el blanco.
#[allow(dead_code)] // Solo lo usan los tests de diagnóstico de este módulo.
pub fn tone_map_pixel(r: f32, g: f32, b: f32, white_scrgb: f32) -> (u8, u8, u8) {
    if !white_scrgb.is_finite() || white_scrgb <= 0.0 {
        return (0, 0, 0);
    }
    let (ur, ug, ub) = (r / white_scrgb, g / white_scrgb, b / white_scrgb);
    let m = ur.max(ug).max(ub);
    if m <= 1.0 {
        return (srgb_encode(ur), srgb_encode(ug), srgb_encode(ub));
    }
    let excess = m - 1.0;
    let target = 1.0 + excess / (1.0 + excess / 2.0);
    let scale = target / m;
    (
        srgb_encode(ur * scale),
        srgb_encode(ug * scale),
        srgb_encode(ub * scale),
    )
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

/// Firma de `D3D11CreateDevice` en `d3d11.dll`, resuelta con
/// `GetProcAddress`. Importarla estáticamente cargaría la DLL en
/// todos los procesos, también en el residente; solo el auxiliar la
/// usa.
type D3D11CreateDeviceFn = unsafe extern "system" fn(
    *mut std::ffi::c_void,
    D3D_DRIVER_TYPE,
    HMODULE,
    D3D11_CREATE_DEVICE_FLAG,
    *const D3D_FEATURE_LEVEL,
    u32,
    u32,
    *mut *mut std::ffi::c_void,
    *mut D3D_FEATURE_LEVEL,
    *mut *mut std::ffi::c_void,
) -> windows::core::HRESULT;

/// Firma de `CreateDXGIFactory1` en `dxgi.dll`, resuelta con
/// `GetProcAddress` por el mismo motivo que `D3D11CreateDeviceFn`.
type CreateDXGIFactory1Fn = unsafe extern "system" fn(
    *const windows::core::GUID,
    *mut *mut std::ffi::c_void,
) -> windows::core::HRESULT;

unsafe fn load_d3d11_create_device() -> Option<D3D11CreateDeviceFn> {
    let module = LoadLibraryW(w!("d3d11.dll")).ok()?;
    let proc = GetProcAddress(module, s!("D3D11CreateDevice"))?;
    // SAFETY: `GetProcAddress` devuelve la dirección de la exportación
    // `D3D11CreateDevice` de `d3d11.dll`; su firma coincide con
    // `D3D11CreateDeviceFn` (convención y parámetros) y un puntero a
    // función y uno a `c_void` tienen el mismo tamaño.
    Some(unsafe { std::mem::transmute::<usize, D3D11CreateDeviceFn>(proc as usize) })
}

unsafe fn load_create_dxgi_factory1() -> Option<CreateDXGIFactory1Fn> {
    let module = LoadLibraryW(w!("dxgi.dll")).ok()?;
    let proc = GetProcAddress(module, s!("CreateDXGIFactory1"))?;
    // SAFETY: como en `load_d3d11_create_device`: la exportación
    // `CreateDXGIFactory1` de `dxgi.dll` tiene la firma de
    // `CreateDXGIFactory1Fn`.
    Some(unsafe { std::mem::transmute::<usize, CreateDXGIFactory1Fn>(proc as usize) })
}

/// `CreateDXGIFactory1` sin importar `dxgi.dll` estáticamente: el
/// proceso residente nunca la carga; solo el auxiliar llega aquí.
unsafe fn create_dxgi_factory1<T: Interface>() -> Option<T> {
    let create = load_create_dxgi_factory1()?;
    let mut raw: *mut std::ffi::c_void = std::ptr::null_mut();
    let hr = create(&T::IID, &mut raw);
    if hr.0 < 0 || raw.is_null() {
        return None;
    }
    T::from_abi(raw).ok()
}

/// Crea un dispositivo D3D11 para el adaptador indicado.
///
/// Con un adaptador explícito hay que pedir `D3D_DRIVER_TYPE_UNKNOWN`:
/// `D3D_DRIVER_TYPE_HARDWARE` devuelve `E_INVALIDARG` en esta máquina.
unsafe fn create_device(adapter: &Dxgi::IDXGIAdapter) -> Option<(ID3D11Device, ID3D11DeviceContext)> {
    let create = load_d3d11_create_device()?;
    let mut dev_raw: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut ctx_raw: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut feature_level = D3D_FEATURE_LEVEL(0);
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let hr = create(
        adapter.as_raw(),
        D3D_DRIVER_TYPE_UNKNOWN,
        HMODULE(std::ptr::null_mut()),
        D3D11_CREATE_DEVICE_FLAG(0),
        levels.as_ptr(),
        levels.len() as u32,
        D3D11_SDK_VERSION,
        &mut dev_raw,
        &mut feature_level,
        &mut ctx_raw,
    );
    if hr.0 < 0 || dev_raw.is_null() || ctx_raw.is_null() {
        return None;
    }
    Some((ID3D11Device::from_abi(dev_raw).ok()?, ID3D11DeviceContext::from_abi(ctx_raw).ok()?))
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

/// Captura cada pantalla HDR como un fotograma BGRA independiente,
/// con su rectángulo en coordenadas del escritorio virtual. Solo lo
/// usa el proceso auxiliar: la aplicación residente no carga D3D11
/// ni DXGI. Un fallo en una pantalla no anula las demás.
pub fn capture_hdr_frames() -> Vec<(RECT, Vec<u8>, u32, u32)> {
    let monitors = monitor_infos();
    if monitors.is_empty() {
        return Vec::new();
    }
    unsafe {
        let Some(factory) = create_dxgi_factory1::<Dxgi::IDXGIFactory1>() else {
            return Vec::new();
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
        results
    }
}

/// Captura las pantallas HDR sobre `dst` (BGRA, ancho `dst_w`, alto
/// `dst_h`, origen `origin_x`/`origin_y` en el escritorio virtual).
/// Devuelve `true` si al menos una pantalla HDR se capturó. Las
/// pantallas que fallen conservan el `BitBlt` ya hecho en `dst` y no
/// impiden capturar las demás; si ninguna funciona, `dst` queda
/// intacto. Solo lo usan los tests de diagnóstico: en producción el
/// auxiliar devuelve los fotogramas por memoria compartida.
#[allow(dead_code)] // Solo lo usan los tests de diagnóstico de este módulo.
pub fn capture_hdr(dst: &mut [u8], dst_w: i32, dst_h: i32, origin_x: i32, origin_y: i32) -> bool {
    if dst_w <= 0 || dst_h <= 0 || dst.len() < (dst_w as usize) * (dst_h as usize) * 4 {
        return false;
    }
    let mut any = false;
    for (rect, buf, w, h) in capture_hdr_frames() {
        any = true;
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
    any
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
    let white_scrgb = monitor.white_nits / 80.0;
    let table = make_table(white_scrgb);
    let white_table = make_white_table(white_scrgb);
    convert_sc_rgb_tone(
        src,
        mapped.RowPitch as usize,
        tex_w,
        tex_h,
        rotation,
        &table,
        &white_table,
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

    #[test]
    fn float_to_half_recupera_valores_de_escalones() {
        for v in [0.0, 0.15, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 12.0, -0.25, -1.0] {
            let back = half_to_f32(float_to_half(v));
            assert!((back - v).abs() <= 0.002 * v.abs().max(1.0), "{v} -> {back}");
        }
        assert_eq!(float_to_half(0.0), 0x0000);
        assert_eq!(float_to_half(-0.0), 0x8000);
        assert_eq!(float_to_half(f32::NAN), 0x7e00);
        assert_eq!(float_to_half(f32::INFINITY), 0x7c00);
    }

    #[test]
    fn tone_map_identico_por_debajo_del_blanco() {
        // Blanco 240 nits = 3,0 en scRGB: todo en <= 1,0 en unidades
        // de blanco da exactamente la codificación de la tabla actual.
        for v in [0.0, 0.25, 0.5, 0.75, 0.85, 0.9, 1.0] {
            let (r, g, b) = tone_map_pixel(v * 3.0, 0.2 * v * 3.0, 0.2 * v * 3.0, 3.0);
            assert_eq!((r, g, b), (srgb_encode(v), srgb_encode(0.2 * v), srgb_encode(0.2 * v)), "v={v}");
        }
        // Un píxel por debajo del blanco con un canal negativo (fuera de
        // sRGB) se comporta igual que la conversión actual.
        assert_eq!(tone_map_pixel(-0.25, 0.5, 1.0, 3.0), (0, srgb_encode(0.5 / 3.0), srgb_encode(1.0 / 3.0)));
    }

    #[test]
    fn tone_map_comprime_solo_por_encima_conservando_matiz() {
        // Tinte rojo 2x y 4x el blanco (blanco 3,0): el máximo se
        // satura a 255 en ambos, pero el canal secundario distingue
        // los escalones (crece, pero menos que con la conversión
        // actual, que lo deja en srgb_encode(0,4) y srgb_encode(0,8)).
        let (_, g2, _) = tone_map_pixel(2.0 * 3.0, 0.2 * 2.0 * 3.0, 0.2 * 2.0 * 3.0, 3.0);
        let (_, g4, _) = tone_map_pixel(4.0 * 3.0, 0.2 * 4.0 * 3.0, 0.2 * 4.0 * 3.0, 3.0);
        assert!(g4 > g2, "4x {g4} debe superar a 2x {g2}");
        assert!(g2 < srgb_encode(0.4) && g4 < srgb_encode(0.8));
        // Gris 2x: los tres canales quedan escalados por el mismo
        // factor, así que coinciden entre sí.
        let (r, g, b) = tone_map_pixel(6.0, 6.0, 6.0, 3.0);
        assert_eq!((r, g, b), (255, 255, 255));
        // El canal máximo siempre supera 1 tras comprimir (la función
        // solo comprime el exceso), así que el gris queda en 255.
        let (r, g, b) = tone_map_pixel(4.5, 4.5, 4.5, 3.0);
        assert_eq!((r, g, b), (255, 255, 255));
        // El factor es común: (2,1,0,5) en unidades de blanco escala
        // como srgb_encode(unidad * t / m) en los tres canales.
        let (r, g, b) = tone_map_pixel(6.0, 3.0, 1.5, 3.0);
        let (t, s) = (1.0 + 1.0 / 1.5, (1.0 + 1.0 / 1.5) / 2.0);
        let _ = t;
        assert_eq!((r, g, b), (srgb_encode(2.0 * s), srgb_encode(1.0 * s), srgb_encode(0.5 * s)));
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

    /// Fuente RGB: cada píxel es `(r, g, b)` en `f16` y alfa `0x3c00`.
    fn rgb_src(pixels: &[(u16, u16, u16)], w: u32, h: u32) -> Vec<u8> {
        let pitch = w as usize * 8;
        let mut src = vec![0u8; pitch * h as usize];
        for (i, &(r, g, b)) in pixels.iter().enumerate() {
            let o = (i / w as usize) * pitch + (i % w as usize) * 8;
            src[o..o + 2].copy_from_slice(&r.to_le_bytes());
            src[o + 2..o + 4].copy_from_slice(&g.to_le_bytes());
            src[o + 4..o + 6].copy_from_slice(&b.to_le_bytes());
            src[o + 6..o + 8].copy_from_slice(&0x3c00u16.to_le_bytes());
        }
        src
    }

    #[test]
    fn tono_identico_a_tabla_por_debajo_del_blanco() {
        // Blanco 3,0 en scRGB: píxeles con máximo <= 1,0 de blanco
        // deben salir byte a byte como `convert_sc_rgb` y como
        // `tone_map_pixel`.
        let white = 3.0;
        let pixels: Vec<(u16, u16, u16)> = [0.0, 0.25, 0.5, 0.75, 0.9, 1.0]
            .iter()
            .map(|&v| {
                (
                    float_to_half(v * white),
                    float_to_half(0.2 * v * white),
                    float_to_half(0.1 * v * white),
                )
            })
            .collect();
        let src = rgb_src(&pixels, 6, 1);
        let table = make_table(white);
        let white_table = make_white_table(white);
        let mut plain = vec![0u8; 6 * 4];
        let mut toned = vec![0u8; 6 * 4];
        convert_sc_rgb(&src, 6 * 8, 6, 1, Rotation::Identity, &table, &mut plain, 6, 1);
        convert_sc_rgb_tone(&src, 6 * 8, 6, 1, Rotation::Identity, &table, &white_table, &mut toned, 6, 1);
        assert_eq!(toned, plain, "por debajo del blanco el tono no toca nada");
        for (i, &v) in [0.0, 0.25, 0.5, 0.75, 0.9, 1.0].iter().enumerate() {
            assert_eq!(
                (toned[i * 4 + 2], toned[i * 4 + 1], toned[i * 4]),
                tone_map_pixel(v * white, 0.2 * v * white, 0.1 * v * white, white),
                "v={v}"
            );
        }
        assert_eq!(toned[5 * 4 + 2], 255, "blanco exacto 1,0x da 255");
    }

    #[test]
    fn tono_continuo_y_monotonico_en_el_umbral() {
        let white = 1.0;
        let values = [0.98, 0.99, 1.0, 1.01, 1.02];
        let pixels: Vec<(u16, u16, u16)> = values
            .iter()
            .map(|&v| {
                let h = float_to_half(v);
                (h, h, h)
            })
            .collect();
        let src = rgb_src(&pixels, 5, 1);
        let table = make_table(white);
        let white_table = make_white_table(white);
        let mut dst = vec![0u8; 5 * 4];
        convert_sc_rgb_tone(&src, 5 * 8, 5, 1, Rotation::Identity, &table, &white_table, &mut dst, 5, 1);
        let grays: Vec<u8> = dst.chunks(4).map(|p| p[0]).collect();
        assert_eq!(grays[2], 255, "blanco 1,0x");
        for w in grays.windows(2) {
            assert!(w[1] >= w[0], "monótono: {grays:?}");
            assert!(u16::from(w[1]) <= u16::from(w[0]) + 3, "continuo en el umbral: {grays:?}");
        }
    }

    #[test]
    fn tono_por_encima_conserva_matiz_y_coincide_con_tone_map_pixel() {
        let white = 3.0;
        let pixels = [
            (float_to_half(6.0), float_to_half(3.0), float_to_half(1.5)),
            (float_to_half(12.0), float_to_half(6.0), float_to_half(3.0)),
        ];
        let src = rgb_src(&pixels, 2, 1);
        let table = make_table(white);
        let white_table = make_white_table(white);
        let mut dst = vec![0u8; 2 * 4];
        convert_sc_rgb_tone(&src, 2 * 8, 2, 1, Rotation::Identity, &table, &white_table, &mut dst, 2, 1);
        assert_eq!(
            (dst[2], dst[1], dst[0]),
            tone_map_pixel(6.0, 3.0, 1.5, white)
        );
        assert_eq!(
            (dst[6], dst[5], dst[4]),
            tone_map_pixel(12.0, 6.0, 3.0, white)
        );
        // Matiz rojo dominante: el orden de canales se mantiene y el
        // secundario crece con el nivel sin saturar igual que el primario.
        assert!(dst[2] > dst[1] && dst[1] > dst[0]);
        assert!(dst[5] > dst[1]);
    }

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
    fn hdr_etapas_tiempos() {
        eprintln!(
            "1c etapas: debug_assertions={} (release si false)",
            cfg!(debug_assertions)
        );
        let monitors = monitor_infos();
        let outputs = enum_outputs_diag();
        for diag in &outputs {
            let Some(monitor) = monitors.iter().find(|m| m.name == diag.name) else {
                continue;
            };
            if !monitor.hdr || monitor.white_nits <= 0.0 {
                eprintln!("etapa pantalla={}: no HDR, se omite", monitor.name);
                continue;
            }
            let adapter_base = match diag.adapter.cast::<Dxgi::IDXGIAdapter>() {
                Ok(a) => a,
                Err(_) => {
                    eprintln!("etapa pantalla={}: sin IDXGIAdapter", monitor.name);
                    continue;
                }
            };
            let (first_ms, first_pair) = {
                let t = Instant::now();
                let pair = unsafe { create_device(&adapter_base) };
                (t.elapsed().as_secs_f64() * 1000.0, pair)
            };
            let Some((first_dev, _first_ctx)) = first_pair else {
                eprintln!("etapa pantalla={}: no se pudo crear el primer dispositivo", monitor.name);
                continue;
            };
            let (second_ms, second_pair) = {
                let t = Instant::now();
                let pair = unsafe { create_device(&adapter_base) };
                (t.elapsed().as_secs_f64() * 1000.0, pair)
            };
            let Some((dev, ctx)) = second_pair else {
                eprintln!("etapa pantalla={}: no se pudo crear el segundo dispositivo", monitor.name);
                continue;
            };
            drop(first_dev);
            drop(_first_ctx);
            for ronda in 0..2 {
                unsafe {
                    let t_dup = Instant::now();
                    let Ok(output5) = diag.output.cast::<Dxgi::IDXGIOutput5>() else {
                        eprintln!("etapa pantalla={} ronda={ronda}: sin IDXGIOutput5", monitor.name);
                        continue;
                    };
                    let Ok(duplication) = output5.DuplicateOutput1(
                        &dev,
                        0,
                        &[DXGI_FORMAT_R16G16B16A16_FLOAT],
                    ) else {
                        eprintln!("etapa pantalla={} ronda={ronda}: DuplicateOutput1 falló", monitor.name);
                        continue;
                    };
                    let dup_ms = t_dup.elapsed().as_secs_f64() * 1000.0;
                    let desc = duplication.GetDesc();
                    let (tex_w, tex_h) = (desc.ModeDesc.Width, desc.ModeDesc.Height);
                    let t_stage = Instant::now();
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
                    if dev.CreateTexture2D(&staging_desc, None, Some(&mut staging)).is_err() {
                        eprintln!("etapa pantalla={} ronda={ronda}: CreateTexture2D de staging falló", monitor.name);
                        continue;
                    }
                    let staging_ms = t_stage.elapsed().as_secs_f64() * 1000.0;
                    let staging = staging.unwrap();
                    let t_flush = Instant::now();
                    let _ = DwmFlush();
                    let flush_ms = t_flush.elapsed().as_secs_f64() * 1000.0;
                    let mut resource: Option<Dxgi::IDXGIResource> = None;
                    let mut frame_info = Dxgi::DXGI_OUTDUPL_FRAME_INFO::default();
                    let mut attempts = 0u32;
                    let mut acquire_ms = f64::NAN;
                    let mut last_present: i64 = 0;
                    for attempt in 0..3 {
                        attempts = attempt + 1;
                        let t = Instant::now();
                        match duplication.AcquireNextFrame(200, &mut frame_info, &mut resource) {
                            Ok(()) => {
                                acquire_ms = t.elapsed().as_secs_f64() * 1000.0;
                                last_present = frame_info.LastPresentTime;
                                if last_present == 0 && attempt == 0 {
                                    let _ = duplication.ReleaseFrame();
                                    resource = None;
                                    let _ = DwmFlush();
                                    continue;
                                }
                                break;
                            }
                            Err(e) => {
                                acquire_ms = t.elapsed().as_secs_f64() * 1000.0;
                                eprintln!("etapa pantalla={} ronda={ronda}: AcquireNextFrame falló ({e})", monitor.name);
                                break;
                            }
                        }
                    }
                    let Some(texture) = resource.and_then(|r| r.cast::<ID3D11Texture2D>().ok()) else {
                        let _ = duplication.ReleaseFrame();
                        continue;
                    };
                    let t_copy = Instant::now();
                    ctx.CopyResource(&staging, &texture);
                    let copy_ms = t_copy.elapsed().as_secs_f64() * 1000.0;
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    let t_map = Instant::now();
                    let map_ok = ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_ok();
                    let map_ms = t_map.elapsed().as_secs_f64() * 1000.0;
                    if !map_ok {
                        let _ = duplication.ReleaseFrame();
                        continue;
                    }
                    let (dst_w, dst_h) = Rotation::from_dxgi(desc.Rotation).out_dims(tex_w, tex_h);
                    let mut buf = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
                    let src = std::slice::from_raw_parts(
                        mapped.pData as *const u8,
                        mapped.RowPitch as usize * tex_h as usize,
                    );
                    let t_table = Instant::now();
                    let white_scrgb = monitor.white_nits / 80.0;
                    let table = make_table(white_scrgb);
                    let white_table = make_white_table(white_scrgb);
                    let table_ms = t_table.elapsed().as_secs_f64() * 1000.0;
                    let t_conv = Instant::now();
                    convert_sc_rgb_tone(
                        src,
                        mapped.RowPitch as usize,
                        tex_w,
                        tex_h,
                        Rotation::from_dxgi(desc.Rotation),
                        &table,
                        &white_table,
                        &mut buf,
                        dst_w,
                        dst_h,
                    );
                    let conv_ms = t_conv.elapsed().as_secs_f64() * 1000.0;
                    ctx.Unmap(&staging, 0);
                    let _ = duplication.ReleaseFrame();
                    eprintln!(
                        "etapa pantalla={} ronda={ronda} dispositivo_primero={first_ms:.1} ms dispositivo_segundo={second_ms:.1} ms duplicar={dup_ms:.1} ms staging={staging_ms:.1} ms DwmFlush={flush_ms:.1} ms adquirir={acquire_ms:.1} ms (intentos={attempts}, LastPresentTime={last_present}) copiar={copy_ms:.1} ms Map={map_ms:.1} ms tabla={table_ms:.1} ms convertir={conv_ms:.1} ms duplicar_a_convertir={:.1} ms",
                        monitor.name,
                        dup_ms + staging_ms + flush_ms + acquire_ms + copy_ms + map_ms + table_ms + conv_ms
                    );
                }
            }
            drop((dev, ctx));
        }
        // BitBlt de referencia sobre el escritorio virtual completo.
        use windows::Win32::{
            Graphics::Gdi::*,
            UI::WindowsAndMessaging::*,
        };
        let (x, y) = (
            unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) },
            unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) },
        );
        let (w, h) = (
            unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) },
            unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) },
        );
        unsafe {
            let t = Instant::now();
            let bi = crate::util::bitmap_info(w, h);
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            if let Ok(dib) = CreateDIBSection(
                HDC::default(),
                &bi,
                DIB_RGB_COLORS,
                &mut bits,
                HANDLE::default(),
                0,
            ) {
                let dc = CreateCompatibleDC(HDC::default());
                let old = SelectObject(dc, dib);
                let screen = GetDC(None);
                let _ = BitBlt(dc, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);
                let _ = ReleaseDC(None, screen);
                let _ = SelectObject(dc, old);
                let _ = DeleteDC(dc);
                let _ = DeleteObject(dib);
            }
            eprintln!("etapa BitBlt completo virtual {w}x{h}: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    #[test]
    #[ignore = "requiere pantallas reales; ejecutar a mano con -- --ignored --nocapture"]
    fn hdr_memoria_tras_soltar() {
        let (vx, vy) = (
            unsafe { windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_XVIRTUALSCREEN) },
            unsafe { windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_YVIRTUALSCREEN) },
        );
        let (vw, vh) = (
            unsafe { windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXVIRTUALSCREEN) },
            unsafe { windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CYVIRTUALSCREEN) },
        );
        eprintln!("1c memoria: {}", mem_line("antes de cualquier captura"));
        let mut buf = vec![0u8; (vw * vh * 4) as usize];
        let t = Instant::now();
        let ok1 = capture_hdr(&mut buf, vw, vh, vx, vy);
        eprintln!(
            "1c memoria: captura 1 ok={ok1} en {:.1} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
        eprintln!("1c memoria: {}", mem_line("tras 1 captura"));
        std::thread::sleep(Duration::from_millis(300));
        eprintln!("1c memoria: {}", mem_line("tras 1 captura +300 ms"));
        let mut times: Vec<f64> = Vec::new();
        for i in 0..20 {
            let t = Instant::now();
            let ok = capture_hdr(&mut buf, vw, vh, vx, vy);
            times.push(t.elapsed().as_secs_f64() * 1000.0);
            if (i + 1) % 5 == 0 {
                eprintln!(
                    "1c memoria: tras {} capturas (ultima ok={ok}, {:.1} ms): {}",
                    i + 1,
                    times[i],
                    mem_line(&format!("tras {} capturas", i + 1))
                );
            }
        }
        std::thread::sleep(Duration::from_millis(500));
        eprintln!("1c memoria: {}", mem_line("tras 20 capturas +500 ms"));
        // Recorte como el de la aplicación: copiar una zona y soltar
        // el buffer completo.
        let crop_w = 200.min(vw);
        let crop_h = 200.min(vh);
        let t = Instant::now();
        let mut cropped = vec![0u8; (crop_w * crop_h * 4) as usize];
        for cy in 0..crop_h {
            let src_off = (cy as usize * vw as usize) * 4;
            let dst_off = (cy as usize * crop_w as usize) * 4;
            cropped[dst_off..dst_off + (crop_w * 4) as usize]
                .copy_from_slice(&buf[src_off..src_off + (crop_w * 4) as usize]);
        }
        let crop_ms = t.elapsed().as_secs_f64() * 1000.0;
        drop(buf);
        std::thread::sleep(Duration::from_millis(300));
        eprintln!(
            "1c memoria: recorte a {crop_w}x{crop_h} en {crop_ms:.1} ms y buffer completo soltado: {}",
            mem_line("tras recorte y soltar el completo")
        );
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
