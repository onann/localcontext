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
pub(crate) const BUDGET: Duration = Duration::from_millis(200);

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
    pub(crate) fn from_dxgi(rotation: DXGI_MODE_ROTATION) -> Self {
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
pub(crate) fn wide_to_string(buf: &[u16]) -> String {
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
pub(crate) unsafe fn create_dxgi_factory1<T: Interface>() -> Option<T> {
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
pub(crate) unsafe fn device_for<'a>(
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
}
