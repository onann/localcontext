//! OCR local de Windows, para modelos sin visión.
//! Un solo hilo de OCR para todo el proceso (cola FIFO): cada OCR abre
//! el motor y trabaja sobre una copia ampliada de la captura, así que
//! con un hilo por ventana el pico era de decenas de MiB por ventana.
//! En serie el pico es el de un solo reconocimiento, y el motor de cada
//! llamada se suelta al terminar porque `recognize` lo crea en local.
use crate::image::{Image, Shot};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, mpsc};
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

/// Estado compartido de la cola: trabajos en curso (por enviar o en
/// reconocimiento) y aviso a quien espere a que la cola quede vacía.
/// Un trabajo de la cola: la captura y qué hacer con el resultado.
type Trabajo = (Arc<Shot>, Box<dyn FnOnce(Result<String>) + Send>);

struct Cola {
    tx: mpsc::Sender<Trabajo>,
    en_curso: Arc<Mutex<usize>>,
    vacia: Arc<Condvar>,
}

static COLA: OnceLock<Cola> = OnceLock::new();

fn cola() -> &'static Cola {
    COLA.get_or_init(|| {
        let (tx, rx): (mpsc::Sender<Trabajo>, _) = mpsc::channel();
        let en_curso = Arc::new(Mutex::new(0usize));
        let vacia = Arc::new(Condvar::new());
        let en_curso_w = en_curso.clone();
        let vacia_w = vacia.clone();
        std::thread::spawn(move || {
            while let Ok((shot, done)) = rx.recv() {
                let result = recognize_shot(&shot);
                done(result);
                if let Ok(mut g) = en_curso_w.lock() {
                    *g = g.saturating_sub(1);
                    if *g == 0 {
                        vacia_w.notify_all();
                    }
                }
            }
        });
        Cola { tx, en_curso, vacia }
    })
}

fn contar(g: &mut MutexGuard<'_, usize>, delta: isize) {
    **g = (**g as isize + delta).max(0) as usize;
}

/// Encola un OCR sin esperar: `done` se ejecuta en el hilo de la cola
/// con el resultado. Los trabajos salen en orden de llegada.
pub fn submit(shot: Arc<Shot>, done: Box<dyn FnOnce(Result<String>) + Send>) {
    let cola = cola();
    if let Ok(mut g) = cola.en_curso.lock() {
        contar(&mut g, 1);
    }
    if cola.tx.send((shot, done)).is_err() {
        // El hilo de la cola no debería morir nunca; si lo hiciera, no
        // dejar el contador sin bajar.
        if let Ok(mut g) = cola.en_curso.lock() {
            contar(&mut g, -1);
            if *g == 0 {
                cola.vacia.notify_all();
            }
        }
    }
}

/// OCR por la cola, esperando su turno: para el hilo de respuesta de un
/// modelo sin visión, que no debe lanzar un segundo motor a la vez.
pub fn recognize_shot_sync(shot: Arc<Shot>) -> Result<String> {
    let (tx, rx) = mpsc::channel();
    submit(shot, Box::new(move |r| {
        let _ = tx.send(r);
    }));
    rx.recv().unwrap_or_else(|_| Err(windows::core::Error::new(windows::core::HRESULT::from_win32(87), "OCR cancelado")))
}

/// ¿Hay algún OCR en cola o en curso? La medida de memoria sondea el
/// pico mientras es cierto y el reposo cuando deja de serlo.
#[cfg(test)]
pub fn busy() -> bool {
    cola().en_curso.lock().map(|g| *g > 0).unwrap_or(false)
}

/// Espera a que no quede ningún OCR en cola ni en curso: la medida de
/// memoria lo usa para no muestrear con trabajos aún vivos.
#[cfg(test)]
pub fn wait_idle() {
    let cola = cola();
    let mut g = match cola.en_curso.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    while *g > 0 {
        g = match cola.vacia.wait(g) {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
    }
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
