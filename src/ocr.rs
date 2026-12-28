//! OCR local de Windows, para modelos sin visión.
use crate::image::Image;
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
    let img = if k > 1 { img.resized(img.w * k, img.h * k) } else { img.fit(max, max) };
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
