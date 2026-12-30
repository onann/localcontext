//! OCR local de Windows, para modelos sin visión.
use crate::image::{Image, Shot};
use windows::{
    core::Result,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Security::Cryptography::CryptographicBuffer,
};

pub fn recognize(img: &Image) -> Result<String> {
    let max = OcrEngine::MaxImageDimension()?;
    // El texto de pantalla es pequeño para este motor: ampliarlo mejora mucho el acierto.
    let k = (max / img.w.max(img.h).max(1)).clamp(1, 2);
    let img = if k > 1 { std::borrow::Cow::Owned(img.resized(img.w * k, img.h * k)) } else { img.fit(max, max) };
    let buf = CryptographicBuffer::CreateFromByteArray(&img.px)?;
    let bmp = SoftwareBitmap::CreateCopyFromBuffer(&buf, BitmapPixelFormat::Bgra8, img.w as i32, img.h as i32)?;
    let res = OcrEngine::TryCreateFromUserProfileLanguages()?.RecognizeAsync(&bmp)?.get()?;
    let mut out = String::new();
    for l in res.Lines()? {
        out.push_str(&l.Text()?.to_string_lossy());
        out.push('\n');
    }
    Ok(out.trim().to_string())
}

/// OCR sobre la mejor imagen (`with_best`: BGRA vivo, `-full.png` y
/// por último el PNG reducido), para no perder el texto pequeño al
/// leer una captura que se abrió unos segundos antes.
pub fn recognize_shot(shot: &Shot) -> Result<String> {
    shot.with_best(recognize).unwrap_or_else(|| {
        Err(windows::core::Error::new(windows::core::HRESULT::from_win32(87), "El PNG de la captura no se pudo decodificar"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recognize_shot_usa_el_full_guardado_tras_soltar_el_bgra() {
        // Tras `preserve_full_async` + `wait_preserve` el BGRA ya se
        // soltó: la imagen que recibe el OCR debe ser el `-full.png`
        // a tamaño original, no el PNG reducido de `png()`.
        let d = std::env::temp_dir().join(format!("lc-ocr-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let shot = Shot::new(Image { w: 2000, h: 100, px: vec![9; 2000 * 100 * 4] });
        let dest = d.join("ocr-full.png");
        assert!(!shot.preserve_full_async(&dest), "queda en curso");
        shot.wait_preserve();
        assert!(shot.with_img(|_| ()).is_none(), "el BGRA ya se soltó");
        assert_eq!(shot.with_best(|i| (i.w, i.h)), Some((2000, 100)), "el OCR lee el original guardado");
        assert!(recognize_shot(&shot).is_ok(), "el OCR funciona desde el `-full.png`");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn recognize_shot_decodes_png_after_release() {
        // Sin la imagen a tamaño completo, el OCR debe seguir funcionando
        // decodificando el PNG guardado (no un error de decodificación).
        let mut px = Vec::new();
        for i in 0..16u32 {
            px.extend([(i % 5) as u8, (i % 7) as u8, 0, 255]);
        }
        let shot = Shot::new(Image { w: 4, h: 4, px: px.clone() });
        shot.release_img();
        assert!(shot.with_img(|_| ()).is_none());
        let back = Image::from_png(shot.png()).unwrap();
        assert_eq!((back.w, back.h, back.px), (4, 4, px));
        assert_eq!(recognize_shot(&shot).map_err(|e| e.message()).unwrap(), "");
    }
}
