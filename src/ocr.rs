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

/// OCR de la captura a tamaño completo si aún se conserva; si se liberó,
/// decodifica el PNG guardado. La primera respuesta, con la imagen
/// presente, usa siempre la captura completa.
pub fn recognize_shot(shot: &Shot) -> Result<String> {
    if let Some(r) = shot.with_img(recognize) {
        return r;
    }
    let img = Image::from_png(shot.png())
        .map_err(|_| windows::core::Error::new(windows::core::HRESULT::from_win32(87), "El PNG de la captura no se pudo decodificar"))?;
    recognize(&img)
}

#[cfg(test)]
mod tests {
    use super::*;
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
