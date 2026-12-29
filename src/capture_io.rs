//! Guardar y copiar la captura a tamaño original, fuera del hilo de
//! interfaz. La imagen que va al modelo no cambia: siempre es el PNG
//! reducido de `Shot::png`.

use crate::{
    config::{data_dir, Config},
    history,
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
                IModalWindow, IShellItem, KNOWN_FOLDER_FLAG, SHCreateItemFromParsingName,
                SHGetKnownFolderPath,
            },
        },
    },
};

/// Original localizado: la imagen viva si aún se conserva, si no el
/// PNG completo (`-full.png`) o el reducido (`<id>.png`).
pub enum Original {
    Live(Image),
    Stored(PathBuf),
}

pub fn resolve_original_in(shot: &Shot, id: &str, dir: &Path) -> io::Result<Original> {
    if let Some(img) = shot.with_img(|i| i.clone()) {
        return Ok(Original::Live(img));
    }
    let full = dir.join(format!("{id}-full.png"));
    if full.is_file() {
        return Ok(Original::Stored(full));
    }
    let reduced = dir.join(format!("{id}.png"));
    if reduced.is_file() {
        return Ok(Original::Stored(reduced));
    }
    Err(io::Error::new(io::ErrorKind::NotFound, "la captura ya no está guardada"))
}

/// PNG a tamaño original de la conversación `id`.
pub fn original_png(shot: &Shot, id: &str) -> io::Result<Vec<u8>> {
    match resolve_original_in(shot, id, &history::history_dir())? {
        Original::Live(img) => Ok(img.to_png()),
        Original::Stored(p) => fs::read(p),
    }
}

/// Guarda en `dir` con nombre de hora local, sin sobrescribir nunca.
pub fn save_to_dir(shot: &Shot, id: &str, dir: &Path) -> io::Result<PathBuf> {
    let png = original_png(shot, id)?;
    write_unique_png(dir, &capture_file_name(), &png)
}

pub fn copy_original(shot: &Shot, id: &str) -> io::Result<()> {
    match resolve_original_in(shot, id, &history::history_dir())? {
        Original::Live(img) => copy_image(&img),
        Original::Stored(p) => copy_image(&Image::from_png(&fs::read(p)?)?),
    }
}

/// Carpeta configurada, o la de Imágenes de Windows + `LocalCompanion`.
pub fn effective_save_dir(cfg: &Config) -> PathBuf {
    if !cfg.save_dir.trim().is_empty() {
        PathBuf::from(&cfg.save_dir)
    } else {
        default_save_dir()
    }
}

/// `FOLDERID_Pictures` vía `SHGetKnownFolderPath`: respeta la
/// redirección a OneDrive, no es `%USERPROFILE%\Pictures`.
pub fn default_save_dir() -> PathBuf {
    unsafe {
        SHGetKnownFolderPath(&FOLDERID_Pictures, KNOWN_FOLDER_FLAG(0), None)
            .map(pwstr_to_string)
            .map(|s| PathBuf::from(s).join("LocalCompanion"))
            .unwrap_or_else(|_| data_dir().join("LocalCompanion"))
    }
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
        "Captura {:04}-{:02}-{:02} {:02}.{:02}.{:02}.png",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

pub fn capture_file_name() -> String {
    unsafe { format_capture_name(&GetLocalTime()) }
}

/// Escribe sin sobrescribir: el primero va tal cual y los siguientes
/// añaden « (2)», « (3)»… con creación exclusiva. Si la escritura
/// falla, no queda el fichero a medias.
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

/// `BITMAPV5HEADER` con altura negativa: filas de arriba abajo, alfa
/// opaco y máscaras RGB/A con espacio sRGB (`bV5CSType = 8`).
pub fn dibv5_bytes(img: &Image) -> Vec<u8> {
    let header = BITMAPV5HEADER {
        bV5Size: size_of::<BITMAPV5HEADER>() as u32,
        bV5Width: img.w as i32,
        bV5Height: -(img.h as i32),
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: img.w * img.h * 4,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        bV5CSType: 8,
        ..Default::default()
    };
    let mut out = Vec::with_capacity(size_of::<BITMAPV5HEADER>() + (img.w * img.h * 4) as usize);
    out.extend_from_slice(unsafe {
        std::slice::from_raw_parts(&header as *const _ as *const u8, size_of::<BITMAPV5HEADER>())
    });
    for y in 0..img.h {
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
            return Err(io::Error::other("no se pudo bloquear el portapapeles"));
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

pub fn copy_image(img: &Image) -> io::Result<()> {
    unsafe {
        OpenClipboard(None).map_err(|e| io::Error::other(e.message()))?;
        let result = (|| -> io::Result<()> {
            EmptyClipboard().map_err(|e| io::Error::other(e.message()))?;
            set_clipboard_data(CF_DIB.0 as u32, &dib_bytes(img))?;
            set_clipboard_data(CF_DIBV5.0 as u32, &dibv5_bytes(img))?;
            let png_format = RegisterClipboardFormatW(w!("PNG"));
            if png_format != 0 {
                set_clipboard_data(png_format, &img.to_png())?;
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

/// Diálogo nativo «Guardar como…» con filtro PNG, extensión por
/// defecto, nombre propuesto y casilla de carpeta por defecto.
/// El llamante debe abrirlo sin ningún préstamo `RefCell` activo.
pub fn save_as_dialog(owner: HWND, initial_dir: &Path, suggested: &str) -> SaveAsOutcome {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if hr != S_OK && hr != S_FALSE {
            return SaveAsOutcome::Error(format!("No se pudo inicializar COM: {}", hr.0));
        }
        let initialized = hr == S_OK;
        let outcome = save_as_dialog_inner(owner, initial_dir, suggested);
        if initialized {
            CoUninitialize();
        }
        outcome
    }
}

fn save_as_dialog_inner(owner: HWND, initial_dir: &Path, suggested: &str) -> SaveAsOutcome {
    unsafe {
        let dialog: IFileSaveDialog = match CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER) {
            Ok(d) => d,
            Err(e) => return SaveAsOutcome::Error(format!("No se pudo abrir el diálogo: {}", e.message())),
        };
        if let Err(e) = dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("PNG"),
            pszSpec: w!("*.png"),
        }]) {
            return SaveAsOutcome::Error(format!("No se pudo abrir el diálogo: {}", e.message()));
        }
        let _ = dialog.SetDefaultExtension(w!("png"));
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(FILEOPENDIALOGOPTIONS(opts.0 | FOS_OVERWRITEPROMPT.0));
        }
        let dir_w = wide(&initial_dir.to_string_lossy());
        let item: IShellItem = match SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(dir_w.as_ptr()), None) {
            Ok(i) => i,
            Err(_) => return SaveAsOutcome::Error("La carpeta inicial no existe".into()),
        };
        if let Err(e) = dialog.SetSaveAsItem(&item) {
            return SaveAsOutcome::Error(format!("No se pudo abrir el diálogo: {}", e.message()));
        }
        let name_w = wide(suggested);
        let _ = dialog.SetFileName(PCWSTR(name_w.as_ptr()));
        if let Ok(customize) = dialog.cast::<IFileDialogCustomize>() {
            let _ = customize.AddCheckButton(1, w!("Usar esta carpeta por defecto al guardar"), BOOL(0));
        }
        let modal: IModalWindow = match dialog.cast() {
            Ok(m) => m,
            Err(e) => return SaveAsOutcome::Error(format!("No se pudo abrir el diálogo: {}", e.message())),
        };
        match modal.Show(owner) {
            Ok(()) => {}
            Err(e) if e.code() == HRESULT::from_win32(1223) => return SaveAsOutcome::Cancelled,
            Err(e) => return SaveAsOutcome::Error(format!("No se pudo abrir el diálogo: {}", e.message())),
        }
        let path = match dialog.GetFileName() {
            Ok(p) => pwstr_to_string(p),
            Err(e) => return SaveAsOutcome::Error(format!("No se pudo leer el destino: {}", e.message())),
        };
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
    use std::sync::Arc;

    fn img_2x2() -> Image {
        // Filas de arriba abajo: rojo, verde / azul, amarillo (BGRA).
        Image {
            w: 2,
            h: 2,
            px: vec![
                0, 0, 255, 255, 0, 255, 0, 255, // arriba
                255, 0, 0, 255, 0, 255, 255, 255, // abajo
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
    fn dibv5_es_top_down_con_mascaras_y_alfa() {
        let b = dibv5_bytes(&img_2x2());
        assert_eq!(b.len(), 124 + 16);
        let get = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        assert_eq!(get(0), 124);
        assert_eq!(get(8), (-2i32) as u32, "altura negativa: filas de arriba abajo");
        assert_eq!(get(16), 3, "BI_BITFIELDS");
        assert_eq!(get(40), 0x00FF_0000);
        assert_eq!(get(44), 0x0000_FF00);
        assert_eq!(get(48), 0x0000_00FF);
        assert_eq!(get(52), 0xFF00_0000);
        assert_eq!(get(56), 8, "sRGB");
        assert_eq!(&b[124..128], &[0, 0, 255, 255], "primera fila: la de arriba");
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
    fn formato_nombre_con_hora_local() {
        let st = SYSTEMTIME { wYear: 2026, wMonth: 12, wDay: 29, wHour: 9, wMinute: 5, wSecond: 3, ..Default::default() };
        assert_eq!(format_capture_name(&st), "Captura 2026-12-29 09.05.03.png");
    }

    #[test]
    fn resolve_prefiere_viva_luego_full_luego_reducido() {
        let d = std::env::temp_dir().join(format!("lc-resolve-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let shot = Arc::new(Shot::new(img_2x2()));
        assert!(matches!(resolve_original_in(&shot, "1", &d).unwrap(), Original::Live(_)));
        drop(shot);
        let shot = Arc::new(Shot::new(img_2x2()));
        shot.release_img();
        fs::write(d.join("1-full.png"), Image { w: 9, h: 9, px: vec![1; 9 * 9 * 4] }.to_png()).unwrap();
        fs::write(d.join("1.png"), Image { w: 2, h: 2, px: vec![2; 2 * 2 * 4] }.to_png()).unwrap();
        // Tras liberar una imagen pequeña el `-full.png` manda: es el original.
        match resolve_original_in(&shot, "1", &d).unwrap() {
            Original::Stored(p) => assert_eq!(p.file_name().unwrap().to_string_lossy(), "1-full.png"),
            Original::Live(_) => panic!("no debería quedar viva"),
        }
        let _ = fs::remove_dir_all(&d);
    }
}
