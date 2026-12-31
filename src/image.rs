use std::{borrow::Cow, fs, io, path::{Path, PathBuf}, sync::{Arc, Mutex, OnceLock}};

/// Lado máximo de la imagen que se envía al modelo y se guarda.
const MAX_SEND: u32 = 1568;

/// Píxeles BGRA (el formato nativo de GDI), de arriba abajo.
#[derive(Clone)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

impl Image {
    /// Reescala: media de área al reducir, vecino más próximo al ampliar.
    pub fn resized(&self, w: u32, h: u32) -> Image {
        let (w, h) = (w.max(1), h.max(1));
        let span = |i: u32, n: u32, src: u32| {
            let a = (i as u64 * src as u64 / n as u64) as usize;
            let b = ((i as u64 + 1) * src as u64 / n as u64) as usize;
            (a, b.max(a + 1))
        };
        let mut px = Vec::with_capacity(w as usize * h as usize * 4);
        for y in 0..h {
            let (y0, y1) = span(y, h, self.h);
            for x in 0..w {
                let (x0, x1) = span(x, w, self.w);
                let mut s = [0u64; 3];
                for yy in y0..y1 {
                    let row = &self.px[(yy * self.w as usize + x0) * 4..(yy * self.w as usize + x1) * 4];
                    for p in row.as_chunks::<4>().0 {
                        s[0] += p[0] as u64;
                        s[1] += p[1] as u64;
                        s[2] += p[2] as u64;
                    }
                }
                let n = ((y1 - y0) * (x1 - x0)) as u64;
                px.extend([(s[0] / n) as u8, (s[1] / n) as u8, (s[2] / n) as u8, 255]);
            }
        }
        Image { w, h, px }
    }

    /// Ampliación bicúbica (Catmull-Rom) por canal: para el texto pequeño
    /// de una captura, el vecino más próximo de `resized` produce
    /// bloques que el modelo lee peor. Los bordes se acotan al píxel
    /// válido en lugar de rellenar con negro.
    pub fn upscaled_bicubic(&self, w: u32, h: u32) -> Image {
        let (w, h) = (w.max(1), h.max(1));
        let weight = |d: f32| {
            let d = d.abs();
            if d < 1.0 {
                1.5 * d * d * d - 2.5 * d * d + 1.0
            } else if d < 2.0 {
                -0.5 * d * d * d + 2.5 * d * d - 4.0 * d + 2.0
            } else {
                0.0
            }
        };
        let sample = |x: i32, y: i32| -> [f32; 3] {
            let x = x.clamp(0, self.w as i32 - 1) as usize;
            let y = y.clamp(0, self.h as i32 - 1) as usize;
            let p = &self.px[(y * self.w as usize + x) * 4..][..3];
            [p[0] as f32, p[1] as f32, p[2] as f32]
        };
        let mut px = Vec::with_capacity(w as usize * h as usize * 4);
        for dy in 0..h {
            let src_y = (dy as f32 + 0.5) * self.h as f32 / h as f32 - 0.5;
            let y0 = src_y.floor() as i32;
            let wy: [f32; 4] = std::array::from_fn(|i| weight(src_y - (y0 + i as i32 - 1) as f32));
            for dx in 0..w {
                let src_x = (dx as f32 + 0.5) * self.w as f32 / w as f32 - 0.5;
                let x0 = src_x.floor() as i32;
                let wx: [f32; 4] = std::array::from_fn(|i| weight(src_x - (x0 + i as i32 - 1) as f32));
                let mut acc = [0f32; 3];
                for (j, &wyj) in wy.iter().enumerate() {
                    for (i, &wxi) in wx.iter().enumerate() {
                        let k = wyj * wxi;
                        let s = sample(x0 + i as i32 - 1, y0 + j as i32 - 1);
                        acc[0] += k * s[0];
                        acc[1] += k * s[1];
                        acc[2] += k * s[2];
                    }
                }
                let clamp = |v: f32| v.clamp(0.0, 255.0).round() as u8;
                px.extend([clamp(acc[0]), clamp(acc[1]), clamp(acc[2]), 255]);
            }
        }
        Image { w, h, px }
    }

    /// Ajusta a una caja sin deformar y sin ampliar. Sin reducción devuelve
    /// la propia imagen prestada, sin copiar un solo píxel.
    pub fn fit<'a>(&'a self, mw: u32, mh: u32) -> Cow<'a, Image> {
        let k = (mw as f64 / self.w as f64).min(mh as f64 / self.h as f64);
        if k >= 1.0 {
            return Cow::Borrowed(self);
        }
        Cow::Owned(self.resized((self.w as f64 * k).round() as u32, (self.h as f64 * k).round() as u32))
    }

    /// PNG escribiendo una fila RGB cada vez: no se materializa la copia
    /// RGB completa de la imagen.
    pub fn to_png(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, self.w, self.h);
        e.set_color(png::ColorType::Rgb);
        e.set_compression(png::Compression::Fast);
        e.set_adaptive_filter(png::AdaptiveFilterType::Adaptive);
        let mut header = e.write_header().expect("PNG en memoria");
        let mut w = header.stream_writer().expect("PNG en memoria");
        let mut row = vec![0u8; (self.w * 3) as usize];
        for y in 0..self.h {
            let src = &self.px[(y * self.w * 4) as usize..((y + 1) * self.w * 4) as usize];
            for (d, p) in row.as_chunks_mut::<3>().0.iter_mut().zip(src.as_chunks::<4>().0) {
                d[0] = p[2];
                d[1] = p[1];
                d[2] = p[0];
            }
            use std::io::Write as _;
            w.write_all(&row).expect("PNG en memoria");
        }
        w.finish().expect("PNG en memoria");
        drop(header);
        out
    }

    pub fn from_png(data: &[u8]) -> io::Result<Image> {
        let mut r = png::Decoder::new(data).read_info()?;
        let mut buf = vec![0; r.output_buffer_size()];
        let i = r.next_frame(&mut buf)?;
        if i.color_type != png::ColorType::Rgb || i.bit_depth != png::BitDepth::Eight {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let px = buf[..i.buffer_size()].as_chunks::<3>().0.iter().flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        Ok(Image { w: i.width, h: i.height, px })
    }
}

/// Factor entero de ampliación para leer el texto: hasta que el lado
/// mayor ronde `TEXT_TARGET` px (600–1200), sin superar `MAX_SEND` en
/// ningún lado ni el tope de 8×. Las capturas ya grandes no se amplían
/// (factor 1).
pub fn text_upscale_factor(w: u32, h: u32) -> u32 {
    const TEXT_TARGET: u32 = 800;
    const MAX_UPSCALE: u32 = 8;
    let longest = w.max(h);
    if longest == 0 || longest >= TEXT_TARGET {
        return 1;
    }
    let mut f = TEXT_TARGET.div_ceil(longest).min(MAX_UPSCALE);
    while f > 1 && (w * f > MAX_SEND || h * f > MAX_SEND) {
        f -= 1;
    }
    f.max(1)
}

/// Captura con su PNG calculado una sola vez, fuera del hilo de interfaz.
/// La imagen sin comprimir solo se guarda mientras puede hacer falta a
/// tamaño completo: en cuanto existe el PNG (y el OCR, si hizo falta) se
/// libera y todo lo demás trabaja desde el PNG.
/// Método con el que se tomó la captura: `hdr` si el auxiliar HDR
/// fusionó los tonos altos, `normal` si se quedó el `BitBlt`. Solo
/// metadatos para el registro de diagnóstico.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CaptureInfo {
    pub method: &'static str,
    pub fallback_reason: Option<&'static str>,
}

impl CaptureInfo {
    pub fn hdr() -> Self {
        Self { method: "hdr", fallback_reason: None }
    }

    pub fn normal(reason: Option<&'static str>) -> Self {
        Self { method: "normal", fallback_reason: reason }
    }

    pub(crate) fn unknown() -> Self {
        Self { method: "normal", fallback_reason: Some("unknown") }
    }
}

pub struct Shot {
    /// En `Arc` para que el hilo de `preserve_full_async` suelte la
    /// imagen (deje `None`) en cuanto el `-full.png` está escrito, sin
    /// esperar a la respuesta del modelo.
    img: Arc<Mutex<Option<Arc<Image>>>>,
    /// En `Arc` para que el hilo de `preserve_full_async` calcule el
    /// reducido antes de soltar el BGRA, sin tocar el `Shot`.
    png: Arc<OnceLock<Vec<u8>>>,
    /// Si el original a tamaño completo ya quedó en disco (`-full.png`)
    /// o si no hizo falta porque cabe en `MAX_SEND`. En `Arc` para que el
    /// hilo de `preserve_full_async` actualice el estado sin el `Shot`.
    full: Arc<Mutex<FullState>>,
    /// Destino que se le pidió a `preserve_full`/`preserve_full_async`
    /// para el original, si lo hubo. `with_best` lo lee desde ahí sin
    /// depender de quien guarde ni de la conversación.
    full_path: Mutex<Option<PathBuf>>,
    /// Guardado en curso lanzado por `preserve_full_async`; `None` si no
    /// hay ninguno. Solo se une una vez, desde `wait_preserve`.
    pending: Mutex<Option<std::thread::JoinHandle<()>>>,
    capture: CaptureInfo,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FullState {
    Unknown,
    NotNeeded,
    Saved,
    Failed,
}

impl Shot {
    pub fn new(img: Image) -> Self {
        Self::new_with_capture(img, CaptureInfo::unknown())
    }

    pub fn new_with_capture(img: Image, capture: CaptureInfo) -> Self {
        Self {
            img: Arc::new(Mutex::new(Some(Arc::new(img)))),
            png: Arc::new(OnceLock::new()),
            full: Arc::new(Mutex::new(FullState::Unknown)),
            full_path: Mutex::new(None),
            pending: Mutex::new(None),
            capture,
        }
    }

    /// `Shot` reabierto del historial: `reduced_png` son los bytes de
    /// `<id>.png` tal cual están en disco y `full_path` es dónde está
    /// `<id>-full.png`, si lo hubo. El reducido queda solo en `png`
    /// (sin decodificarlo a BGRA) y sin imagen viva: la precedencia
    /// original vivo → `-full.png` → reducido se resuelve en cada uso,
    /// decodificando el `-full.png` solo cuando hace falta y soltándolo
    /// después. `preserve_*` no escribe nada aquí (no hay BGRA vivo),
    /// así que un `-full.png` existente nunca se sobrescribe con el
    /// reducido.
    pub fn from_reopened(reduced_png: Vec<u8>, full_path: Option<PathBuf>) -> Self {
        let png = Arc::new(OnceLock::new());
        let _ = png.set(reduced_png);
        Self {
            img: Arc::new(Mutex::new(None)),
            png,
            full: Arc::new(Mutex::new(FullState::Unknown)),
            full_path: Mutex::new(full_path),
            pending: Mutex::new(None),
            capture: CaptureInfo::unknown(),
        }
    }

    pub fn capture(&self) -> CaptureInfo {
        self.capture
    }

    /// Conserva el original a tamaño completo en `dest` si supera
    /// `MAX_SEND`. El PNG se genera y escribe fuera del hilo de interfaz
    /// y se suelta enseguida; solo queda el fichero. Si ya está guardado
    /// (o no hizo falta), no reescribe nada. Si hay un guardado en curso
    /// de `preserve_full_async`, lo espera antes de decidir.
    fn full_state(&self) -> FullState {
        self.full.lock().map(|g| *g).unwrap_or(FullState::Unknown)
    }

    fn set_full(&self, state: FullState) {
        if let Ok(mut g) = self.full.lock() {
            *g = state;
        }
    }

    fn remember_full_path(&self, dest: &Path) {
        if let Ok(mut g) = self.full_path.lock() {
            *g = Some(dest.to_path_buf());
        }
    }

    /// Ruta pedida para el `-full.png`, si se le pidió alguna vez.
    pub fn full_path(&self) -> Option<PathBuf> {
        self.full_path.lock().ok().and_then(|g| g.clone())
    }

    /// Ejecuta `f` sobre la mejor imagen disponible, en este orden:
    /// el BGRA vivo, el `-full.png` guardado y, por último, el PNG
    /// reducido. El `Arc` del BGRA se clona antes de trabajar, así que
    /// soltarlo en otro hilo a mitad de camino no cambia la imagen;
    /// la leída de disco se suelta al volver de `f`. Si el fichero
    /// falta o no decodifica, cae al reducido sin error. Devuelve
    /// `None` solo si ni el reducido decodifica.
    pub fn with_best<R>(&self, f: impl FnOnce(&Image) -> R) -> Option<R> {
        if let Some(img) = self.img_arc() {
            return Some(f(&img));
        }
        if let Some(path) = self.full_path() {
            if let Ok(bytes) = fs::read(&path) {
                if let Ok(img) = Image::from_png(&bytes) {
                    return Some(f(&img));
                }
            }
        }
        Image::from_png(self.png()).ok().map(|img| f(&img))
    }

    /// PNG a tamaño original con la misma precedencia que `with_best`:
    /// BGRA vivo, `-full.png` (solo si decodifica) y, por último, el
    /// PNG reducido ya en memoria. Si el original está en disco se
    /// devuelven sus bytes tal cual, sin recodificar; la imagen
    /// decodificada para comprobarlo se suelta al volver. `None` si no
    /// hay nada utilizable (ni vivo, ni `-full.png` válido, ni
    /// reducido en memoria).
    pub fn original_png_bytes(&self) -> Option<Vec<u8>> {
        if let Some(img) = self.img_arc() {
            return Some(img.to_png());
        }
        if let Some(path) = self.full_path().filter(|p| p.is_file()) {
            if let Ok(bytes) = fs::read(&path) {
                if Image::from_png(&bytes).is_ok() {
                    return Some(bytes);
                }
            }
        }
        let png = self.png();
        if png.is_empty() { None } else { Some(png.to_vec()) }
    }

    /// El `Arc` de la captura sin comprimir, sin clonar los píxeles.
    pub fn img_arc(&self) -> Option<Arc<Image>> {
        self.img.lock().ok()?.clone()
    }

    /// Suelta la captura sin comprimir. La usa el hilo de
    /// `preserve_full_async` tras escribir el original y `release_img`.
    fn clear_img(&self) {
        if let Ok(mut g) = self.img.lock() {
            *g = None;
        }
    }

    /// Une el guardado en curso de `preserve_full_async`, si lo hay. Sin
    /// esto `release_img` podría soltar el BGRA antes de que el original
    /// quede en disco. Es idempotente: la segunda llamada no hace nada.
    pub fn wait_preserve(&self) {
        let handle = match self.pending.lock() {
            Ok(mut g) => g.take(),
            Err(_) => None,
        };
        if let Some(h) = handle {
            let _ = h.join();
        }
    }

    pub fn preserve_full(&self, dest: &Path) -> bool {
        self.wait_preserve();
        self.remember_full_path(dest);
        if matches!(self.full_state(), FullState::Saved | FullState::NotNeeded) {
            return true;
        }
        let Some(img) = self.img_arc() else { return true };
        if img.w.max(img.h) <= MAX_SEND {
            self.set_full(FullState::NotNeeded);
            return true;
        }
        let bytes = img.to_png();
        let ok = crate::config::write_atomic(dest, &bytes).is_ok();
        drop(bytes);
        self.set_full(if ok { FullState::Saved } else { FullState::Failed });
        ok
    }

    /// Como `preserve_full`, pero en un hilo propio: la petición no espera
    /// a codificar ni a escribir el original. Devuelve `true` si ya está
    /// guardado o no hizo falta; `false` si queda guardado en curso (o si
    /// ya había uno y no se lanza otro). El PNG reducido lo calcula el
    /// propio hilo, siempre antes de soltar el BGRA, y el propio hilo
    /// suelta el BGRA en cuanto el `-full.png` está escrito (si la
    /// escritura falla, se conserva).
    /// Quien lo lance debe llamar a `wait_preserve` antes de soltar el
    /// BGRA por su cuenta (`release_img` también lo hace).
    pub fn preserve_full_async(&self, dest: &Path) -> bool {
        self.remember_full_path(dest);
        if matches!(self.full_state(), FullState::Saved | FullState::NotNeeded) {
            return true;
        }
        if self.pending.lock().is_ok_and(|g| g.is_some()) {
            return false;
        }
        let Some(img) = self.img_arc() else { return true };
        if img.w.max(img.h) <= MAX_SEND {
            self.set_full(FullState::NotNeeded);
            return true;
        }
        let dest = dest.to_path_buf();
        let full = Arc::clone(&self.full);
        let img_slot = Arc::clone(&self.img);
        let png_slot = Arc::clone(&self.png);
        let handle = std::thread::spawn(move || {
            // El reducido debe existir antes de que este hilo pueda
            // soltar el BGRA: Guardar/Copiar ya pueden trabajar desde
            // el PNG o desde el `-full.png` en cuanto se libera la
            // imagen viva. `get_or_init` lo calcula una sola vez: si
            // otro hilo ya lo está haciendo, espera a que acabe.
            let _ = png_slot.get_or_init(|| img.fit(MAX_SEND, MAX_SEND).to_png());
            let bytes = img.to_png();
            let ok = crate::config::write_atomic(&dest, &bytes).is_ok();
            drop(bytes);
            if let Ok(mut g) = full.lock() {
                *g = if ok { FullState::Saved } else { FullState::Failed };
            }
            if ok {
                // El original ya está en disco: se suelta el BGRA sin
                // esperar a la respuesta. Si falló, se conserva para
                // reintentar y para Guardar/Copiar.
                if let Ok(mut slot) = img_slot.lock() {
                    *slot = None;
                }
            }
        });
        if let Ok(mut g) = self.pending.lock() {
            *g = Some(handle);
            false
        } else {
            false
        }
    }
    /// Ejecuta `f` sobre la captura si aún se conserva a tamaño completo.
    /// Clona el `Arc` y suelta el candado antes de trabajar: el OCR o un
    /// redimensionado no bloquean al hilo de interfaz.
    pub fn with_img<R>(&self, f: impl FnOnce(&Image) -> R) -> Option<R> {
        let img = { self.img.lock().ok()?.clone()? };
        Some(f(&img))
    }
    pub fn png(&self) -> &[u8] {
        // `get_or_init` lo calcula una sola vez y hace esperar a un
        // llamante concurrente (p. ej. el hilo de `preserve_full_async`)
        // en vez de calcularlo dos veces. Sin imagen viva solo puede
        // ser que el PNG ya se calculó antes de liberarla; si no, no
        // hay de dónde generarlo y se deja vacío.
        self.png.get_or_init(|| self.with_img(|i| i.fit(MAX_SEND, MAX_SEND).to_png()).unwrap_or_default())
    }
    /// Libera la captura sin comprimir. Si el PNG aún no existe, se
    /// calcula primero desde la imagen completa.
    pub fn release_img(&self) {
        // Un guardado en curso debe terminar antes de decidir si se
        // suelta el BGRA: si falló, `full_state` queda `Failed` y se
        // conserva la imagen para reintentar.
        self.wait_preserve();
        if self.png.get().is_none() {
            let _ = self.png();
        }
        // Si el original supera `MAX_SEND` y aún no está guardado (o la
        // escritura falló), se conserva para poder reintentarlo: liberar
        // el BGRA aquí perdería el tamaño original para siempre.
        let keep = self.with_img(|i| i.w.max(i.h) > MAX_SEND).unwrap_or(false)
            && matches!(self.full_state(), FullState::Unknown | FullState::Failed);
        if keep {
            return;
        }
        if let Ok(mut g) = self.full.lock() {
            if matches!(*g, FullState::Unknown) && self.with_img(|i| i.w.max(i.h) <= MAX_SEND) == Some(true) {
                *g = FullState::NotNeeded;
            }
        }
        self.clear_img();
    }
    /// PNG ampliado bicúbicamente para leer el texto con el modelo:
    /// la mejor imagen (`with_best`: BGRA vivo, `-full.png`, reducido).
    /// Solo amplía las pequeñas (`text_upscale_factor`); las grandes se
    /// ajustan a `MAX_SEND` igual que `png()`, sin ampliación bicúbica.
    #[cfg(test)]
    pub fn text_png(&self) -> Vec<u8> {
        self.with_best(|img| self.upscaled_from(img)).unwrap_or_else(|| self.png().to_vec())
    }

    fn upscaled_from(&self, img: &Image) -> Vec<u8> {
        let f = text_upscale_factor(img.w, img.h);
        if f <= 1 {
            return img.fit(MAX_SEND, MAX_SEND).to_png();
        }
        img.upscaled_bicubic(img.w * f, img.h * f).to_png()
    }

    /// Como `text_png`, pero devuelve también el tamaño resultante y si
    /// se amplió, para el registro de diagnóstico.
    pub fn text_png_info(&self) -> (Vec<u8>, u32, u32, bool) {
        let from = |img: &Image| {
            let f = text_upscale_factor(img.w, img.h);
            let (w, h) = if f <= 1 {
                let fitted = img.fit(MAX_SEND, MAX_SEND);
                (fitted.w, fitted.h)
            } else {
                (img.w * f, img.h * f)
            };
            (self.upscaled_from(img), w, h, f > 1)
        };
        self.with_best(from).unwrap_or_else(|| {
            let png = self.png().to_vec();
            let (w, h) = Image::from_png(&png).map(|i| (i.w, i.h)).unwrap_or((0, 0));
            (png, w, h, false)
        })
    }

    /// Imagen ajustada para miniatura: desde la captura si existe, desde
    /// el PNG si ya se liberó. Nunca obliga a conservar el original.
    pub fn fitted(&self, mw: u32, mh: u32) -> Image {
        if let Some(i) = self.with_img(|i| i.fit(mw, mh).into_owned()) {
            return i;
        }
        Image::from_png(self.png())
            .map(|i| i.fit(mw, mh).into_owned())
            .unwrap_or_else(|_| Image { w: 1, h: 1, px: vec![0, 0, 0, 255] })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn png_roundtrip_and_fit() {
        let mut px = Vec::new();
        for i in 0..200u32 * 100 {
            px.extend([(i % 251) as u8, (i % 7) as u8, (i % 13) as u8, 255]);
        }
        let img = Image { w: 200, h: 100, px };
        let back = Image::from_png(&img.to_png()).unwrap();
        assert!(back.w == 200 && back.h == 100 && back.px == img.px);
        let f = img.fit(50, 50);
        assert_eq!((f.w, f.h, f.px.len()), (50, 25, 50 * 25 * 4));
        assert_eq!(img.fit(500, 500).w, 200);
    }
    #[test]
    fn fit_without_resize_borrows() {
        let img = Image { w: 200, h: 100, px: vec![0; 200 * 100 * 4] };
        assert!(matches!(img.fit(500, 500), Cow::Borrowed(_)));
        assert!(matches!(img.fit(50, 50), Cow::Owned(_)));
    }
    #[test]
    fn png_roundtrip_is_pixel_identical() {
        let mut px = Vec::new();
        for y in 0..37u32 {
            for x in 0..53u32 {
                px.extend([((x * 3 + y) % 256) as u8, ((x + y * 5) % 256) as u8, ((x * y) % 256) as u8, 255]);
            }
        }
        let img = Image { w: 53, h: 37, px };
        let back = Image::from_png(&img.to_png()).unwrap();
        assert_eq!((back.w, back.h, back.px), (53, 37, img.px));
    }
    #[test]
    fn shot_releases_full_image_after_png() {
        let shot = Shot::new(Image { w: 200, h: 100, px: vec![7; 200 * 100 * 4] });
        assert!(shot.with_img(|_| ()).is_some());
        shot.release_img();
        assert!(shot.with_img(|_| ()).is_none());
        assert!(!shot.png().is_empty());
        assert_eq!((shot.fitted(50, 25).w, shot.fitted(50, 25).h), (50, 25));
    }
    /// Medición larga para comparar `opt-level`: redimensionar y generar el
    /// PNG de un escritorio virtual de 5120x1440. Solo con `-- --ignored`.
    #[test]
    #[ignore = "medición larga de 5120x1440"]
    fn bench_full_5120x1440_resize_and_png() {
        let (w, h) = (5120u32, 1440u32);
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for i in 0..(w * h) {
            px.extend([(i % 251) as u8, ((i / 251) % 251) as u8, ((i / 631) % 251) as u8, 255]);
        }
        let img = Image { w, h, px };
        let t = std::time::Instant::now();
        let png = img.fit(MAX_SEND, MAX_SEND).to_png();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        assert!(!png.is_empty());
        println!("5120x1440 fit+to_png: {ms:.1} ms, PNG {len} bytes", len = png.len());
    }
    /// Medición de `preserve_full` en release con contenido realista
    /// (barras de texto sobre fondo claro con ruido por píxel, no liso).
    /// Solo con `-- --ignored`.
    #[test]
    #[ignore = "medición de preserve_full 5120x1440"]
    fn bench_preserve_full_5120x1440() {
        let (w, h) = (5120u32, 1440u32);
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                // Filas de «texto»: barras oscuras sobre fondo claro.
                let text = y % 48 < 6 && x % 32 < 20;
                let noise = ((x.wrapping_mul(374761393) ^ y.wrapping_mul(668265263) ^ (x.wrapping_mul(y) >> 3)) >> 13) as u8 & 0x1f;
                let base = if text { 30u8 } else { 235u8 };
                px.extend([base.wrapping_sub(noise / 2), base.wrapping_add(noise / 3), base.wrapping_sub(noise / 4), 255]);
            }
        }
        let shot = Shot::new(Image { w, h, px });
        let d = std::env::temp_dir().join(format!("lc-bench-full-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let t = std::time::Instant::now();
        assert!(shot.preserve_full(&d.join("bench-full.png")));
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let len = fs::metadata(d.join("bench-full.png")).unwrap().len();
        println!("preserve_full 5120x1440 realista: {ms:.1} ms, PNG {len} bytes");
        let _ = fs::remove_dir_all(&d);
    }
    #[test]
    fn preserve_full_guarda_original_y_release_lo_suelta() {
        let d = std::env::temp_dir().join(format!("lc-full-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let mut px = Vec::new();
        for y in 0..2000u32 {
            for x in 0..2000u32 {
                px.extend([((x + y) % 256) as u8, (x % 256) as u8, (y % 256) as u8, 255]);
            }
        }
        let orig = Image { w: 2000, h: 2000, px };
        let shot = Shot::new(orig.clone());
        let dest = d.join("123-full.png");
        assert!(shot.preserve_full(&dest));
        let back = Image::from_png(&fs::read(&dest).unwrap()).unwrap();
        assert_eq!((back.w, back.h, back.px), (2000, 2000, orig.px));
        // El PNG que va al modelo sigue reducido.
        assert_eq!(Image::from_png(shot.png()).unwrap().w, MAX_SEND);
        shot.release_img();
        assert!(shot.with_img(|_| ()).is_none(), "el BGRA completo debe soltarse");
        assert_eq!(Image::from_png(shot.png()).unwrap().w, MAX_SEND);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn preserve_full_async_suelta_el_bgra_al_terminar_el_guardado() {
        let d = std::env::temp_dir().join(format!("lc-full-async-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let mut px = Vec::new();
        for y in 0..2000u32 {
            for x in 0..2000u32 {
                px.extend([((x + y) % 256) as u8, (x % 256) as u8, (y % 256) as u8, 255]);
            }
        }
        let orig = Image { w: 2000, h: 2000, px };
        let shot = Shot::new(orig.clone());
        let dest = d.join("123-full.png");
        assert!(!shot.preserve_full_async(&dest), "queda en curso");
        // El PNG reducido ya existe antes de que el hilo pueda soltar
        // el BGRA. (Una segunda llamada mientras el hilo corre no
        // lanza otro guardado; una vez terminado, devuelve `true`.)
        assert_eq!(Image::from_png(shot.png()).unwrap().w, MAX_SEND);
        // El hilo suelta el BGRA al terminar de escribir, sin esperar
        // a `wait_preserve` ni a `release_img`.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while shot.with_img(|_| ()).is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(shot.with_img(|_| ()).is_none(), "el BGRA debe soltarse al terminar el guardado");
        shot.wait_preserve();
        assert_eq!(Image::from_png(&fs::read(&dest).unwrap()).unwrap().px, orig.px);
        assert!(shot.preserve_full_async(&dest), "ya guardado: no se reescribe");
        // Una captura pequeña no lanza hilo y marca NotNeeded; al
        // liberar, el BGRA se suelta de inmediato.
        let small = Shot::new(Image { w: 100, h: 100, px: vec![1; 100 * 100 * 4] });
        assert!(small.preserve_full_async(&d.join("small-full.png")));
        small.release_img();
        assert!(small.with_img(|_| ()).is_none());
        assert!(!d.join("small-full.png").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn with_best_devuelve_el_original_guardado_tras_soltar_el_bgra() {
        let d = std::env::temp_dir().join(format!("lc-best-full-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let orig = Image { w: 2000, h: 100, px: [9, 9, 9, 255].repeat(2000 * 100) };
        let shot = Shot::new(orig.clone());
        let dest = d.join("best-full.png");
        assert!(!shot.preserve_full_async(&dest), "queda en curso");
        shot.wait_preserve();
        assert!(shot.with_img(|_| ()).is_none(), "el BGRA ya se soltó");
        assert_eq!(shot.with_best(|i| (i.w, i.h, i.px == orig.px)), Some((2000, 100, true)), "la mejor imagen es el `-full.png`, no el reducido");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reabierto_usa_el_full_y_no_el_reducido_como_vivo() {
        let d = std::env::temp_dir().join(format!("lc-reabierto-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let orig = Image { w: 2000, h: 100, px: [9, 9, 9, 255].repeat(2000 * 100) };
        let reduced = orig.fit(MAX_SEND, MAX_SEND).into_owned();
        assert_eq!(reduced.w, MAX_SEND, "el reducido cabe en MAX_SEND");
        fs::write(d.join("42-full.png"), orig.to_png()).unwrap();
        let shot = Shot::from_reopened(reduced.to_png(), Some(d.join("42-full.png")));
        // El modelo sigue recibiendo el reducido...
        assert_eq!(Image::from_png(shot.png()).unwrap().w, MAX_SEND);
        // ...pero no hay BGRA vivo: al reabrir no se decodifica el
        // original ni se retiene el reducido como si fuera vivo.
        assert!(shot.with_img(|_| ()).is_none(), "reabierto no retiene BGRA vivo");
        // OCR / «Seleccionar texto» deben ver el original guardado.
        assert_eq!(shot.with_best(|i| (i.w, i.h, i.px == orig.px)), Some((2000, 100, true)), "el reabierto debe usar el `-full.png`, no el reducido");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reabierto_sin_full_cae_al_reducido() {
        let d = std::env::temp_dir().join(format!("lc-reabierto-sin-full-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let orig = Image { w: 2000, h: 100, px: [9, 9, 9, 255].repeat(2000 * 100) };
        let reduced = orig.fit(MAX_SEND, MAX_SEND).into_owned();
        // No se escribe ningún `-full.png`: la ruta se conoce, el fichero no existe.
        let shot = Shot::from_reopened(reduced.to_png(), Some(d.join("43-full.png")));
        assert_eq!(Image::from_png(shot.png()).unwrap().w, MAX_SEND);
        assert_eq!(shot.with_best(|i| i.w), Some(MAX_SEND));
        assert_eq!(Image::from_png(&shot.original_png_bytes().unwrap()).unwrap().w, MAX_SEND);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reabierto_con_full_corrupto_cae_al_reducido() {
        let d = std::env::temp_dir().join(format!("lc-reabierto-corrupto-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let orig = Image { w: 2000, h: 100, px: [9, 9, 9, 255].repeat(2000 * 100) };
        let reduced = orig.fit(MAX_SEND, MAX_SEND).into_owned();
        fs::write(d.join("44-full.png"), b"no es un png").unwrap();
        let shot = Shot::from_reopened(reduced.to_png(), Some(d.join("44-full.png")));
        assert_eq!(shot.with_best(|i| i.w), Some(MAX_SEND), "el `-full.png` corrupto no debe tapar el reducido");
        assert_eq!(Image::from_png(&shot.original_png_bytes().unwrap()).unwrap().w, MAX_SEND);
        // Tampoco se sobrescribe el fichero corrupto con el reducido.
        shot.preserve_full_async(&d.join("44-full.png"));
        assert_eq!(fs::read(d.join("44-full.png")).unwrap(), b"no es un png");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reabierto_con_historial_borrado_usa_el_reducido_en_memoria() {
        let d = std::env::temp_dir().join(format!("lc-reabierto-borrado-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let orig = Image { w: 2000, h: 100, px: [9, 9, 9, 255].repeat(2000 * 100) };
        let reduced = orig.fit(MAX_SEND, MAX_SEND).into_owned();
        fs::write(d.join("45-full.png"), orig.to_png()).unwrap();
        let shot = Shot::from_reopened(reduced.to_png(), Some(d.join("45-full.png")));
        // El historial se borra con el chat abierto: ya no queda fichero.
        fs::remove_file(d.join("45-full.png")).unwrap();
        assert_eq!(shot.with_best(|i| i.w), Some(MAX_SEND));
        assert_eq!(Image::from_png(&shot.original_png_bytes().unwrap()).unwrap().w, MAX_SEND);
        // Sin BGRA vivo, `preserve_*` no puede recrear el original: no
        // debe escribir el reducido como `-full.png`.
        shot.preserve_full_async(&d.join("45-full.png"));
        assert!(!d.join("45-full.png").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reabierto_pequeno_no_crea_full() {
        let d = std::env::temp_dir().join(format!("lc-reabierto-pequeno-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let small = Image { w: 100, h: 50, px: [7, 7, 7, 255].repeat(100 * 50) };
        let shot = Shot::from_reopened(small.to_png(), Some(d.join("46-full.png")));
        assert_eq!(shot.with_best(|i| (i.w, i.h)), Some((100, 50)));
        assert_eq!(Image::from_png(&shot.original_png_bytes().unwrap()).unwrap().w, 100);
        assert!(shot.preserve_full_async(&d.join("46-full.png")));
        assert!(!d.join("46-full.png").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reabierto_no_sobrescribe_un_full_existente() {
        let d = std::env::temp_dir().join(format!("lc-reabierto-no-sobrescribe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        // El `-full.png` en disco guarda un original distinto del reducido.
        let en_disco = Image { w: 2000, h: 100, px: [3, 3, 3, 255].repeat(2000 * 100) };
        fs::write(d.join("47-full.png"), en_disco.to_png()).unwrap();
        let reduced = Image { w: 1568, h: 78, px: [9, 9, 9, 255].repeat(1568 * 78) };
        let shot = Shot::from_reopened(reduced.to_png(), Some(d.join("47-full.png")));
        assert!(shot.preserve_full(&d.join("47-full.png")));
        assert!(shot.preserve_full_async(&d.join("47-full.png")));
        assert_eq!(Image::from_png(&fs::read(d.join("47-full.png")).unwrap()).unwrap().px, en_disco.px);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn with_best_cae_al_reducido_si_se_borra_el_full_guardado() {
        let d = std::env::temp_dir().join(format!("lc-best-borrado-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let shot = Shot::new(Image { w: 2000, h: 100, px: vec![9; 2000 * 100 * 4] });
        let dest = d.join("best-borrado-full.png");
        assert!(!shot.preserve_full_async(&dest), "queda en curso");
        shot.wait_preserve();
        assert!(dest.is_file());
        fs::remove_file(&dest).unwrap();
        assert_eq!(shot.with_best(|i| i.w), Some(MAX_SEND), "sin fichero cae al PNG reducido, sin error");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn preserve_full_async_conserva_si_la_escritura_falla() {
        let d = std::env::temp_dir().join(format!("lc-full-fallo-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        // Destino imposible: el «directorio» padre es un fichero.
        let blocker = d.join("blocker");
        fs::write(&blocker, b"x").unwrap();
        let shot = Shot::new(Image { w: 2000, h: 100, px: vec![9; 2000 * 100 * 4] });
        assert!(!shot.preserve_full_async(&blocker.join("123-full.png")));
        shot.wait_preserve();
        assert!(shot.with_img(|_| ()).is_some(), "si la escritura falla, el original se conserva");
        shot.release_img();
        assert!(shot.with_img(|_| ()).is_some(), "release_img tampoco lo pierde");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn release_img_conserva_si_el_original_no_se_guardo() {
        let shot = Shot::new(Image { w: 2000, h: 100, px: vec![9; 2000 * 100 * 4] });
        shot.release_img();
        assert!(shot.with_img(|_| ()).is_some(), "sin `-full.png` no se pierde el original");
        let small = Shot::new(Image { w: 200, h: 100, px: vec![9; 200 * 100 * 4] });
        small.release_img();
        assert!(small.with_img(|_| ()).is_none());
    }

    #[test]
    fn text_upscale_factor_targets_800_without_passing_max_send() {
        assert_eq!(text_upscale_factor(300, 165), 3);
        assert_eq!(text_upscale_factor(200, 100), 4);
        assert_eq!(text_upscale_factor(100, 100), 8);
        assert_eq!(text_upscale_factor(800, 400), 1);
        assert_eq!(text_upscale_factor(1568, 100), 1);
        // El factor se recorta para no pasar de MAX_SEND en ningún lado.
        assert_eq!(text_upscale_factor(700, 700), 2);
        assert_eq!(text_upscale_factor(1, 1), 8);
        assert!(700 * text_upscale_factor(700, 700) <= MAX_SEND);
    }

    #[test]
    fn bicubic_upscale_keeps_uniform_colors_and_shape() {
        let img = Image { w: 2, h: 2, px: [200, 100, 50, 255].repeat(4) };
        let up = img.upscaled_bicubic(4, 4);
        assert_eq!((up.w, up.h), (4, 4));
        assert!(up.px.as_chunks::<4>().0.iter().all(|p| *p == [200, 100, 50, 255]), "{:?}", &up.px[..16]);
        // Un escalón 0->255 se interpola: el centro no es ni 0 ni 255.
        let step = Image { w: 2, h: 1, px: vec![0, 0, 0, 255, 255, 255, 255, 255] };
        let up = step.upscaled_bicubic(4, 1);
        assert!(up.px[4] > 0 && up.px[4] < 255, "centro: {:?}", &up.px[..8]);
    }

    #[test]
    fn text_png_upscales_a_small_shot_and_keeps_a_large_one() {
        let small = Shot::new(Image { w: 100, h: 50, px: [128, 128, 128, 255].repeat(100 * 50) });
        let back = Image::from_png(&small.text_png()).unwrap();
        assert_eq!((back.w, back.h), (800, 400));
        let large = Shot::new(Image { w: 1600, h: 900, px: vec![9; 1600 * 900 * 4] });
        // El PNG reducido de `png()` ya está en MAX_SEND: sin ampliación.
        let back = Image::from_png(&large.text_png()).unwrap();
        assert_eq!((back.w, back.h), (1568, 882));
    }

    #[test]
    fn downscale_huge_white_stays_white() {
        // 4200x4100 son más de 16,8 Mpx: la suma de una zona en blanco
        // desbordaría un acumulador de 32 bits al reducir a 1x1.
        let img = Image { w: 4200, h: 4100, px: vec![255; 4200 * 4100 * 4] };
        let r = img.resized(1, 1);
        assert_eq!((r.w, r.h), (1, 1));
        assert_eq!(r.px, [255, 255, 255, 255]);
    }
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::Image;

    /// Mezcla una imagen BGRA con alfa sobre `bg` (RGB) antes de
    /// reescalar: `resized` promedia solo RGB e ignora el alfa, y
    /// `SetDIBitsToDevice` con `DIB_RGB_COLORS` también lo ignora, así
    /// que sin esta mezcla las zonas transparentes saldrían negras.
    pub(crate) fn blend_over(src: &Image, bg: [u8; 3]) -> Image {
        let mut px = Vec::with_capacity(src.px.len());
        for p in src.px.as_chunks::<4>().0 {
            let a = p[3] as u32;
            let mix = |c: u8, bg_c: u8| ((c as u32 * a + bg_c as u32 * (255 - a) + 127) / 255) as u8;
            px.extend_from_slice(&[mix(p[0], bg[2]), mix(p[1], bg[1]), mix(p[2], bg[0]), 255]);
        }
        Image { w: src.w, h: src.h, px }
    }

    /// Icono real de la app (PNG dentro de `assets/icon.ico`): se usa
    /// la entrada mayor (256 px), no la primera (16 px), para no
    /// pixelar al redimensionar. Se mezcla con alfa sobre `bg` (RGB)
    /// antes de reescalar.
    pub(crate) fn real_icon(size: u32, bg: [u8; 3]) -> Image {
        let ico = std::fs::read("assets/icon.ico").expect("assets/icon.ico");
        let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
        let mut best: Option<Image> = None;
        for i in 0..count {
            let e = 6 + i * 16;
            let (sz, off) = (u32::from_le_bytes([ico[e + 8], ico[e + 9], ico[e + 10], ico[e + 11]]) as usize,
                            u32::from_le_bytes([ico[e + 12], ico[e + 13], ico[e + 14], ico[e + 15]]) as usize);
            if ico[off..].starts_with(&[0x89, b'P', b'N', b'G']) {
                let mut reader = png::Decoder::new(&ico[off..off + sz]).read_info().expect("cabecera del icono");
                let mut buf = vec![0u8; reader.output_buffer_size()];
                let info = reader.next_frame(&mut buf).expect("datos del icono");
                let mut px = Vec::with_capacity((info.width * info.height * 4) as usize);
                for p in buf[..(info.width * info.height * 4) as usize].as_chunks::<4>().0 {
                    px.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
                }
                let img = Image { w: info.width, h: info.height, px };
                if best.as_ref().is_none_or(|b: &Image| img.w * img.h > b.w * b.h) {
                    best = Some(img);
                }
            }
        }
        let best = best.expect("sin PNG en assets/icon.ico");
        blend_over(&best, bg).resized(size, size)
    }
}
