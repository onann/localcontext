use std::{io, sync::OnceLock};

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

    /// Ajusta a una caja sin deformar y sin ampliar.
    pub fn fit(&self, mw: u32, mh: u32) -> Image {
        let k = (mw as f64 / self.w as f64).min(mh as f64 / self.h as f64);
        if k >= 1.0 {
            return self.clone();
        }
        self.resized((self.w as f64 * k).round() as u32, (self.h as f64 * k).round() as u32)
    }

    pub fn to_png(&self) -> Vec<u8> {
        let rgb: Vec<u8> = self.px.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, self.w, self.h);
        e.set_color(png::ColorType::Rgb);
        e.set_compression(png::Compression::Fast);
        e.set_adaptive_filter(png::AdaptiveFilterType::Adaptive);
        e.write_header().and_then(|mut w| w.write_image_data(&rgb)).expect("PNG en memoria");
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
pub struct Shot {
    pub img: Image,
    png: OnceLock<Vec<u8>>,
}

impl Shot {
    pub fn new(img: Image) -> Self {
        Self { img, png: OnceLock::new() }
    }
    pub fn png(&self) -> &[u8] {
        self.png.get_or_init(|| self.img.fit(MAX_SEND, MAX_SEND).to_png())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn downscale_huge_white_stays_white() {
        // 4200x4100 son más de 16,8 Mpx: la suma de una zona en blanco
        // desbordaría un acumulador de 32 bits al reducir a 1x1.
        let img = Image { w: 4200, h: 4100, px: vec![255; 4200 * 4100 * 4] };
        let r = img.resized(1, 1);
        assert_eq!((r.w, r.h), (1, 1));
        assert_eq!(r.px, [255, 255, 255, 255]);
    }
}
