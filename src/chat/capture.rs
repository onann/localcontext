use super::*;
use super::{render::*, selection::*};

pub(super) fn post_capture_result(target: isize, window_id: WindowId, msg: String) {
    let p = Box::into_raw(Box::new((window_id, msg)));
    unsafe {
        if PostMessageW(HWND(target as *mut _), WM_APP_CAPTURE_RESULT, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

pub(super) fn on_save_click(hwnd: HWND) {
    let Some((window_id, shot, id)) = with(hwnd, |c| (c.id, c.shot.clone(), c.conv.id.clone())) else { return };
    let Some(shot) = shot else { return };
    let dir = capture_io::effective_save_dir(&Config::load());
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let msg = match capture_io::save_to_dir(&shot, &id, &dir) {
            Ok(p) => crate::i18n::t_current(crate::i18n::Key::SavedIn).replace("{}", &p.display().to_string()),
            Err(e) => crate::i18n::t_current(crate::i18n::Key::SaveFailed).replace("{}", &e.to_string()),
        };
        post_capture_result(target, window_id, msg);
    });
}

pub(super) fn on_save_as_click(hwnd: HWND) {
    if with(hwnd, |c| c.dialog_open).unwrap_or(false) {
        return;
    }
    let Some((hwnd, window_id, shot, id)) = with(hwnd, |c| {
        c.dialog_open = true;
        (c.hwnd, c.id, c.shot.clone(), c.conv.id.clone())
    }) else { return };
    let Some(shot) = shot else {
        with(hwnd, |c| c.dialog_open = false);
        return;
    };
    // Sin ningún préstamo activo: el diálogo bombea mensajes.
    let dir = capture_io::effective_save_dir(&Config::load());
    let _ = std::fs::create_dir_all(&dir);
    let outcome = capture_io::save_as_dialog(hwnd, &dir, &capture_io::capture_file_name());
    with(hwnd, |c| c.dialog_open = false);
    match outcome {
        capture_io::SaveAsOutcome::Cancelled => {}
        capture_io::SaveAsOutcome::Error(e) => {
            if with(hwnd, |c| c.cancel.is_none()) == Some(true) {
                set_status(hwnd, &crate::i18n::t_current(crate::i18n::Key::SaveFailedShort).replace("{}", &e.to_string()));
            }
        }
        capture_io::SaveAsOutcome::Chosen(choice) => {
            // Siempre: `read()` de Ajustes carga `Config::load()` fresco
            // y no toca `save_dir`, así que al guardar conserva el que
            // haya en disco en ese momento (esta elección incluida).
            let persist_default = choice.use_as_default
                && choice.path.parent().is_some_and(|p| !p.as_os_str().is_empty());
            let target = hwnd.0 as isize;
            std::thread::spawn(move || {
                let png = match capture_io::original_png(&shot, &id) {
                    Ok(p) => p,
                    Err(e) => return post_capture_result(target, window_id, crate::i18n::t_current(crate::i18n::Key::SaveFailed).replace("{}", &e.to_string())),
                };
                if let Err(e) = crate::config::write_atomic(&choice.path, &png) {
                    return post_capture_result(target, window_id, crate::i18n::t_current(crate::i18n::Key::SaveFailed).replace("{}", &e.to_string()));
                }
                if persist_default {
                    if let Some(dir) = choice.path.parent() {
                        let mut cfg = Config::load();
                        if cfg.save_dir != dir.to_string_lossy() {
                            cfg.save_dir = dir.to_string_lossy().into();
                            let _ = cfg.save();
                        }
                    }
                }
                post_capture_result(target, window_id, crate::i18n::t_current(crate::i18n::Key::SavedIn).replace("{}", &choice.path.display().to_string()));
            });
        }
    }
}

pub(super) fn on_copy_click(hwnd: HWND) {
    let Some((window_id, shot, id)) = with(hwnd, |c| (c.id, c.shot.clone(), c.conv.id.clone())) else { return };
    let Some(shot) = shot else { return };
    let target = hwnd.0 as isize;
    std::thread::spawn(move || {
        let msg = match capture_io::copy_original(&shot, &id, HWND(target as *mut _)) {
            Ok(()) => crate::i18n::t_current(crate::i18n::Key::ImageCopied).into(),
            Err(e) => crate::i18n::t_current(crate::i18n::Key::CopyImageFailed).replace("{}", &e.to_string()),
        };
        post_capture_result(target, window_id, msg);
    });
}

pub(super) fn show_capture_menu(hwnd: HWND, screen_pt: POINT) {
    let menu = unsafe { CreatePopupMenu() }.unwrap_or_default();
    if menu.0.is_null() {
        return;
    }
    append_menu(menu, MENU_ITEM_FLAGS(MF_STRING.0), ID_MENU_COPY_CAPTURE, crate::i18n::t_current(crate::i18n::Key::Copy));
    let id = unsafe { TrackPopupMenu(menu, TPM_RETURNCMD, screen_pt.x, screen_pt.y, 0, hwnd, None).0 };
    unsafe {
        let _ = DestroyMenu(menu);
    }
    if id == ID_MENU_COPY_CAPTURE as i32 {
        on_copy_click(hwnd);
    }
}
