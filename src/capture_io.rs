use crate::{
    config::{data_dir, Config},
    image::{Image, Shot},
    util::wide,
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use windows::{
    core::{w, HRESULT, Interface, PCWSTR, PWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            Com::*,
            DataExchange::*,
            Memory::*,
            Ole::*,
            SystemInformation::GetLocalTime,
        },
        UI::{
            Shell::{
                Common::COMDLG_FILTERSPEC, FILEOPENDIALOGOPTIONS, FileSaveDialog,
                FOLDERID_Pictures, FOS_OVERWRITEPROMPT, IFileDialogCustomize, IFileSaveDialog,
                IShellItem, KNOWN_FOLDER_FLAG, SHCreateItemFromParsingName,
                SHGetKnownFolderPath, SIGDN_FILESYSPATH,
            },
        },
    },
};

pub fn original_png(shot: &Shot) -> io::Result<Vec<u8>> {
    shot.original_png_bytes().ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, crate::i18n::t_current(crate::i18n::Key::CaptureNotSaved))
    })
}

pub fn save_to_dir(shot: &Shot, dir: &Path) -> io::Result<PathBuf> {
    let png = original_png(shot)?;
    write_unique_png(dir, &capture_file_name(), &png)
}

pub fn copy_original(shot: &Shot, owner: HWND) -> io::Result<()> {
    match shot.with_best(|img| copy_image(img, owner)) {
        Some(Ok(())) => Ok(()),
        Some(Err(e)) => Err(e),
        None => Err(io::Error::new(io::ErrorKind::NotFound, crate::i18n::t_current(crate::i18n::Key::CaptureNotSaved))),
    }
}

pub fn effective_save_dir(cfg: &Config) -> PathBuf {
    if !cfg.save_dir.trim().is_empty() {
        PathBuf::from(&cfg.save_dir)
    } else {
        default_save_dir()
    }
}

pub fn default_save_dir() -> PathBuf {
    unsafe {
        match SHGetKnownFolderPath(&FOLDERID_Pictures, KNOWN_FOLDER_FLAG(0), None) {
            Ok(p) => {
                let pictures = pwstr_to_string(p);
                choose_default_save_dir(Some(Path::new(&pictures)))
            }
            Err(_) => choose_default_save_dir(None),
        }
    }
}

/// Carpeta por defecto de capturas: si ya existía `Imágenes\LocalCompanion`
/// se sigue usando (sin mover fotos); en instalaciones nuevas se crea
/// `Imágenes\LocalContext`. Sin carpeta de Imágenes, se usa la de datos.
pub fn choose_default_save_dir(pictures: Option<&Path>) -> PathBuf {
    if let Some(pictures) = pictures {
        let legacy = pictures.join("LocalCompanion");
        if legacy.is_dir() {
            return legacy;
        }
        return pictures.join("LocalContext");
    }
    data_dir().join("LocalContext")
}

fn pwstr_to_string(p: PWSTR) -> String {
    let mut v = Vec::new();
    unsafe {
        let mut i = 0;
        while *p.0.add(i) != 0 {
            v.push(*p.0.add(i));
            i += 1;
        }
        CoTaskMemFree(Some(p.0 as *const core::ffi::c_void));
    }
    String::from_utf16_lossy(&v)
}

pub fn format_capture_name(st: &SYSTEMTIME) -> String {
    format!(
        "{} {:04}-{:02}-{:02} {:02}.{:02}.{:02}.png",
        crate::i18n::t_current(crate::i18n::Key::CapturePrefix),
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

pub fn capture_file_name() -> String {
    unsafe { format_capture_name(&GetLocalTime()) }
}

pub fn write_unique_png(dir: &Path, file_name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let (stem, ext) = match file_name.rsplit_once('.') {
        Some((s, e)) => (s, e),
        None => (file_name, ""),
    };
    let mut n = 1u32;
    loop {
        let candidate = if n == 1 {
            dir.join(file_name)
        } else if ext.is_empty() {
            dir.join(format!("{stem} ({n})"))
        } else {
            dir.join(format!("{stem} ({n}).{ext}"))
        };
        match fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                n += 1;
            }
            Err(e) => return Err(e),
            Ok(mut f) => match f.write_all(bytes) {
                Ok(()) => return Ok(candidate),
                Err(e) => {
                    drop(f);
                    let _ = fs::remove_file(&candidate);
                    return Err(e);
                }
            },
        }
    }
}

/// `BITMAPINFOHEADER` con altura positiva: filas de abajo arriba.
pub fn dib_bytes(img: &Image) -> Vec<u8> {
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: img.w as i32,
        biHeight: img.h as i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: img.w * img.h * 4,
        ..Default::default()
    };
    let mut out = Vec::with_capacity(size_of::<BITMAPINFOHEADER>() + (img.w * img.h * 4) as usize);
    out.extend_from_slice(unsafe {
        std::slice::from_raw_parts(&header as *const _ as *const u8, size_of::<BITMAPINFOHEADER>())
    });
    for y in (0..img.h).rev() {
        let row = &img.px[(y * img.w * 4) as usize..((y + 1) * img.w * 4) as usize];
        out.extend_from_slice(row);
    }
    out
}

fn set_clipboard_data(format: u32, bytes: &[u8]) -> io::Result<()> {
    unsafe {
        let h = GlobalAlloc(GHND, bytes.len())
            .map_err(|e| io::Error::other(e.message()))?;
        let ptr = GlobalLock(h);
        if ptr.is_null() {
            let _ = GlobalFree(h);
            return Err(io::Error::other(crate::i18n::t_current(crate::i18n::Key::ClipboardLockFailed)));
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
        let _ = GlobalUnlock(h);
        match SetClipboardData(format, HANDLE(h.0)) {
            Ok(_) => Ok(()),
            Err(e) => {
                let _ = GlobalFree(h);
                Err(io::Error::other(e.message()))
            }
        }
    }
}

pub fn copy_image(img: &Image, owner: HWND) -> io::Result<()> {
    let dib = dib_bytes(img);
    let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    let png = if png_format != 0 { Some(img.to_png()) } else { None };
    unsafe {
        let mut opened = false;
        let mut last_err = None;
        for intento in 0..5 {
            match OpenClipboard(owner) {
                Ok(()) => {
                    opened = true;
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    if intento < 4 {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
            }
        }
        if !opened {
            return Err(io::Error::other(last_err.map(|e| e.message()).unwrap_or_default()));
        }
        let result = (|| -> io::Result<()> {
            EmptyClipboard().map_err(|e| io::Error::other(e.message()))?;
            set_clipboard_data(CF_DIB.0 as u32, &dib)?;
            if let Some(png) = &png {
                set_clipboard_data(png_format, png)?;
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

pub struct SaveAsChoice {
    pub path: PathBuf,
    pub use_as_default: bool,
}

pub enum SaveAsOutcome {
    Cancelled,
    Chosen(SaveAsChoice),
    Error(String),
}

pub fn save_as_dialog(owner: HWND, initial_dir: &Path, suggested: &str) -> SaveAsOutcome {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr != S_OK && hr != S_FALSE {
            return SaveAsOutcome::Error(crate::i18n::t_current(crate::i18n::Key::ComInitFailed).replace("{}", &hr.0.to_string()));
        }
        // S_FALSE también inicializó (en un apartamento ya existente):
        // exige CoUninitialize.
        let outcome = save_as_dialog_inner(owner, initial_dir, suggested);
        CoUninitialize();
        outcome
    }
}

fn save_as_dialog_inner(owner: HWND, initial_dir: &Path, suggested: &str) -> SaveAsOutcome {
    unsafe {
        let dialog: IFileSaveDialog = match CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER) {
            Ok(d) => d,
            Err(e) => return SaveAsOutcome::Error(crate::i18n::t_current(crate::i18n::Key::DialogFailed).replace("{}", &e.message())),
        };
        if let Err(e) = dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("PNG"),
            pszSpec: w!("*.png"),
        }]) {
            return SaveAsOutcome::Error(crate::i18n::t_current(crate::i18n::Key::DialogFailed).replace("{}", &e.message()));
        }
        let _ = dialog.SetDefaultExtension(w!("png"));
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(FILEOPENDIALOGOPTIONS(opts.0 | FOS_OVERWRITEPROMPT.0));
        }
        let dir_w = wide(&initial_dir.to_string_lossy());
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(dir_w.as_ptr()), None) {
            let _ = dialog.SetFolder(&item);
        }
        let name_w = wide(suggested);
        let _ = dialog.SetFileName(PCWSTR(name_w.as_ptr()));
        if let Ok(customize) = dialog.cast::<IFileDialogCustomize>() {
            let check_w = crate::util::wide(crate::i18n::t_current(crate::i18n::Key::SaveAsDialogDefault));
            let _ = customize.AddCheckButton(1, PCWSTR(check_w.as_ptr()), BOOL(0));
        }
        if let Err(e) = dialog.Show(owner) {
            if e.code() == HRESULT::from_win32(1223) {
                return SaveAsOutcome::Cancelled;
            }
            return SaveAsOutcome::Error(crate::i18n::t_current(crate::i18n::Key::DialogFailed).replace("{}", &e.message()));
        }
        let item: IShellItem = match dialog.GetResult() {
            Ok(i) => i,
            Err(e) => return SaveAsOutcome::Error(crate::i18n::t_current(crate::i18n::Key::DestinationReadFailed).replace("{}", &e.message())),
        };
        let path = match item.GetDisplayName(SIGDN_FILESYSPATH) {
            Ok(p) => pwstr_to_string(p),
            Err(e) => return SaveAsOutcome::Error(crate::i18n::t_current(crate::i18n::Key::DestinationReadFailed).replace("{}", &e.message())),
        };
        if !Path::new(&path).is_absolute() {
            return SaveAsOutcome::Error(crate::i18n::t_current(crate::i18n::Key::DestinationNotAbsolute).into());
        }
        let use_as_default = dialog
            .cast::<IFileDialogCustomize>()
            .and_then(|c| c.GetCheckButtonState(1))
            .map(|b| b.as_bool())
            .unwrap_or(false);
        SaveAsOutcome::Chosen(SaveAsChoice { path: PathBuf::from(path), use_as_default })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Shot;

    fn img_2x2() -> Image {
        Image {
            w: 2,
            h: 2,
            px: vec![
                0, 0, 255, 255, 0, 255, 0, 255,
                255, 0, 0, 255, 0, 255, 255, 255,
            ],
        }
    }

    #[test]
    fn dib_es_bottom_up_con_cabecera_40() {
        let b = dib_bytes(&img_2x2());
        assert_eq!(b.len(), 40 + 16);
        let get = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        assert_eq!(get(0), 40);
        assert_eq!(get(4), 2);
        assert_eq!(get(8), 2, "altura positiva: filas de abajo arriba");
        assert_eq!(&b[40..44], &[255, 0, 0, 255], "primera fila: la de abajo");
        assert_eq!(&b[48..52], &[0, 0, 255, 255], "última fila: la de arriba");
    }

    #[test]
    fn write_unique_no_sobrescribe_y_anade_contador() {
        let d = std::env::temp_dir().join(format!("lc-write-unique-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let p1 = write_unique_png(&d, "Captura 2026-12-29 10.00.00.png", b"1").unwrap();
        let p2 = write_unique_png(&d, "Captura 2026-12-29 10.00.00.png", b"2").unwrap();
        let p3 = write_unique_png(&d, "Captura 2026-12-29 10.00.00.png", b"3").unwrap();
        assert_eq!(p1.file_name().unwrap().to_string_lossy(), "Captura 2026-12-29 10.00.00.png");
        assert_eq!(p2.file_name().unwrap().to_string_lossy(), "Captura 2026-12-29 10.00.00 (2).png");
        assert_eq!(p3.file_name().unwrap().to_string_lossy(), "Captura 2026-12-29 10.00.00 (3).png");
        assert_eq!(fs::read(&p1).unwrap(), b"1");
        assert_eq!(fs::read(&p2).unwrap(), b"2");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn write_unique_carpeta_inaccesible_falla_sin_fichero() {
        let file = std::env::temp_dir().join(format!("lc-bloqueante-{}.txt", std::process::id()));
        fs::write(&file, b"x").unwrap();
        assert!(write_unique_png(&file, "Captura.png", b"1").is_err());
        let _ = fs::remove_file(&file);
    }

    #[test]
    fn choose_default_save_dir_hereda_la_carpeta_vieja_si_existe() {
        let root = std::env::temp_dir().join(format!("lc-pics-vieja-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("LocalCompanion")).unwrap();
        assert_eq!(choose_default_save_dir(Some(&root)), root.join("LocalCompanion"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn choose_default_save_dir_usa_localcontext_sin_carpeta_vieja() {
        let root = std::env::temp_dir().join(format!("lc-pics-nueva-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        assert_eq!(choose_default_save_dir(Some(&root)), root.join("LocalContext"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn formato_nombre_con_hora_local() {
        let st = SYSTEMTIME { wYear: 2026, wMonth: 12, wDay: 29, wHour: 9, wMinute: 5, wSecond: 3, ..Default::default() };
        assert_eq!(format_capture_name(&st), "Captura 2026-12-29 09.05.03.png");
    }

    #[test]
    fn original_durante_el_guardado_asincrono_siempre_es_el_original() {
        let d = std::env::temp_dir().join(format!("lc-orig-async-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let dest = d.join("async-full.png");
        let mut px = Vec::new();
        for y in 0..2000u32 {
            for x in 0..2000u32 {
                px.extend([((x + y) % 256) as u8, (x % 256) as u8, (y % 256) as u8, 255]);
            }
        }
        let shot = Shot::new(Image { w: 2000, h: 2000, px });
        assert!(!shot.preserve_full_async(&dest), "guardado en curso");
        for _ in 0..5 {
            let back = Image::from_png(&original_png(&shot).unwrap()).unwrap();
            assert_eq!((back.w, back.h), (2000, 2000));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        shot.wait_preserve();
        assert_eq!(original_png(&shot).unwrap(), fs::read(&dest).unwrap(), "tras el guardado, el original es el `-full.png`");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn original_prefiere_vivo_luego_full_luego_reducido() {
        let d = std::env::temp_dir().join(format!("lc-orig-prioridad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let shot = Shot::new(Image { w: 2000, h: 100, px: vec![9; 2000 * 100 * 4] });
        assert_eq!(Image::from_png(&original_png(&shot).unwrap()).unwrap().w, 2000, "viva manda");
        assert!(!shot.preserve_full_async(&d.join("1-full.png")));
        shot.wait_preserve();
        assert_eq!(Image::from_png(&original_png(&shot).unwrap()).unwrap().w, 2000, "`-full.png` manda tras soltar la viva");
        fs::remove_file(d.join("1-full.png")).unwrap();
        assert_eq!(Image::from_png(&original_png(&shot).unwrap()).unwrap().w, 1568);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn original_reabierto_usa_full_y_cae_al_reducido() {
        let d = std::env::temp_dir().join(format!("lc-orig-reabierto-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let orig = Image { w: 2000, h: 100, px: [9, 9, 9, 255].repeat(2000 * 100) };
        let reduced = orig.fit(1568, 1568).into_owned();
        fs::write(d.join("2-full.png"), orig.to_png()).unwrap();
        let shot = Shot::from_reopened(reduced.to_png(), Some(d.join("2-full.png")));
        assert_eq!(Image::from_png(&original_png(&shot).unwrap()).unwrap().w, 2000, "Guardar tras reabrir devuelve el original");
        fs::remove_file(d.join("2-full.png")).unwrap();
        assert_eq!(Image::from_png(&original_png(&shot).unwrap()).unwrap().w, 1568, "sin `-full.png`, el reducido en memoria");
        fs::write(d.join("3-full.png"), b"roto").unwrap();
        let shot = Shot::from_reopened(reduced.to_png(), Some(d.join("3-full.png")));
        assert_eq!(Image::from_png(&original_png(&shot).unwrap()).unwrap().w, 1568);
        let _ = fs::remove_dir_all(&d);
    }
}
