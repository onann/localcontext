use std::{borrow::Cow, io, path::Path, sync::{Arc, Mutex, OnceLock}};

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
                    for p in row.chunks_exact(4) {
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
        let px = buf[..i.buffer_size()].chunks_exact(3).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        Ok(Image { w: i.width, h: i.height, px })
    }
}

/// Captura con su PNG calculado una sola vez, fuera del hilo de interfaz.
/// La imagen sin comprimir solo se guarda mientras puede hacer falta a
/// tamaño completo: en cuanto existe el PNG (y el OCR, si hizo falta) se
/// libera y todo lo demás trabaja desde el PNG.
pub struct Shot {
    img: Mutex<Option<Arc<Image>>>,
    png: OnceLock<Vec<u8>>,
    /// Si el original a tamaño completo ya quedó en disco (`-full.png`)
    /// o si no hizo falta porque cabe en `MAX_SEND`.
    full: Mutex<FullState>,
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
        Self { img: Mutex::new(Some(Arc::new(img))), png: OnceLock::new(), full: Mutex::new(FullState::Unknown) }
    }

    /// Conserva el original a tamaño completo en `dest` si supera
    /// `MAX_SEND`. El PNG se genera y escribe fuera del hilo de interfaz
    /// y se suelta enseguida; solo queda el fichero. Si ya está guardado
    /// (o no hizo falta), no reescribe nada.
    fn full_state(&self) -> FullState {
        self.full.lock().map(|g| *g).unwrap_or(FullState::Unknown)
    }

    /// El `Arc` de la captura sin comprimir, sin clonar los píxeles.
    pub fn img_arc(&self) -> Option<Arc<Image>> {
        self.img.lock().ok()?.clone()
    }

    pub fn preserve_full(&self, dest: &Path) -> bool {
        if matches!(self.full_state(), FullState::Saved | FullState::NotNeeded) {
            return true;
        }
        let Some(img) = self.img_arc() else { return true };
        if img.w.max(img.h) <= MAX_SEND {
            if let Ok(mut g) = self.full.lock() { *g = FullState::NotNeeded; }
            return true;
        }
        let bytes = img.to_png();
        let ok = crate::config::write_atomic(dest, &bytes).is_ok();
        drop(bytes);
        if let Ok(mut g) = self.full.lock() { *g = if ok { FullState::Saved } else { FullState::Failed }; }
        ok
    }
    /// Ejecuta `f` sobre la captura si aún se conserva a tamaño completo.
    /// Clona el `Arc` y suelta el candado antes de trabajar: el OCR o un
    /// redimensionado no bloquean al hilo de interfaz.
    pub fn with_img<R>(&self, f: impl FnOnce(&Image) -> R) -> Option<R> {
        let img = { self.img.lock().ok()?.clone()? };
        Some(f(&img))
    }
    pub fn png(&self) -> &[u8] {
        if let Some(p) = self.png.get() {
            return p;
        }
        let computed = self.with_img(|i| i.fit(MAX_SEND, MAX_SEND).to_png());
        // Sin imagen a tamaño completo solo puede ser que el PNG ya se
        // calculó antes de liberarla; si no, no hay de dónde generarlo.
        let _ = self.png.set(computed.unwrap_or_default());
        self.png.get().expect("PNG calculado")
    }
    /// Libera la captura sin comprimir. Si el PNG aún no existe, se
    /// calcula primero desde la imagen completa.
    pub fn release_img(&self) {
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
        if let Ok(mut g) = self.img.lock() {
            *g = None;
        }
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
    fn release_img_conserva_si_el_original_no_se_guardo() {
        let shot = Shot::new(Image { w: 2000, h: 100, px: vec![9; 2000 * 100 * 4] });
        shot.release_img();
        assert!(shot.with_img(|_| ()).is_some(), "sin `-full.png` no se pierde el original");
        let small = Shot::new(Image { w: 200, h: 100, px: vec![9; 200 * 100 * 4] });
        small.release_img();
        assert!(small.with_img(|_| ()).is_none());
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
