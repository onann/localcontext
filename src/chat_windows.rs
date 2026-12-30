//! Estado por ventana: colección indexada por `HWND`, identificadores
//! únicos y no reutilizables, y fuentes compartidas por escala de
//! pantalla. No conoce el contenido de `Chat`: el registro es genérico
//! y `chat.rs` lo instancia con su estado.
//!
//! El identificador es el que distingue una ventana de otra aunque el
//! sistema reutilice su `HWND`: un aviso asíncrono solo se aplica si
//! `HWND` **e** identificador coinciden con la ventana registrada.

use std::collections::HashMap;
use windows::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{DeleteObject, HFONT, HGDIOBJ},
};

/// Identificador de ventana único en el proceso: empieza en 1 y nunca
/// se reutiliza, ni tras cerrar y abrir otra ventana con el mismo
/// `HWND`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowId(pub u64);

impl WindowId {
    /// Valor inicial sin asignar (nunca válido como aviso).
    pub const UNASSIGNED: WindowId = WindowId(0);

    pub fn is_assigned(self) -> bool {
        self.0 != 0
    }
}

struct Entry<T> {
    id: WindowId,
    value: T,
}

/// Colección de estados por `HWND`, en orden de inserción para poder
/// recuperar «la» ventana cuando solo hay una.
pub struct WindowRegistry<T> {
    entries: HashMap<usize, Entry<T>>,
    order: Vec<usize>,
    next_id: u64,
}

impl<T> WindowRegistry<T> {
    pub fn new() -> Self {
        Self { entries: HashMap::new(), order: Vec::new(), next_id: 1 }
    }

    /// Reserva el siguiente identificador; `next_id` nunca vuelve a
    /// atrás, así que dos ventanas distintas nunca comparten id.
    pub fn allocate_id(&mut self) -> WindowId {
        let id = WindowId(self.next_id);
        self.next_id = self.next_id.saturating_add(1).max(1);
        id
    }

    /// Registra `value` en `hwnd` con el id dado. Si ya había una
    /// ventana en ese `HWND` (reutilizado tras cerrarla), se sustituye
    /// y el llamante debe asignar un id nuevo: el de la anterior queda
    /// obsoleto para siempre.
    pub fn insert(&mut self, hwnd: HWND, id: WindowId, value: T) -> WindowId {
        debug_assert!(id.is_assigned());
        let key = hwnd.0 as usize;
        if !self.entries.contains_key(&key) {
            self.order.push(key);
        }
        self.entries.insert(key, Entry { id, value });
        id
    }

    /// Saca el estado de `hwnd` y devuelve su id y su valor, o `None`
    /// si no estaba registrado (ventana ya cerrada).
    pub fn remove(&mut self, hwnd: HWND) -> Option<(WindowId, T)> {
        let entry = self.entries.remove(&(hwnd.0 as usize))?;
        self.order.retain(|&k| k != hwnd.0 as usize);
        Some((entry.id, entry.value))
    }

    pub fn get_mut(&mut self, hwnd: HWND) -> Option<&mut T> {
        self.entries.get_mut(&(hwnd.0 as usize)).map(|e| &mut e.value)
    }

    /// Identificador de la ventana registrada en `hwnd`, si existe.
    pub fn id_of(&self, hwnd: HWND) -> Option<WindowId> {
        self.entries.get(&(hwnd.0 as usize)).map(|e| e.id)
    }

    /// ¿Sigue viva la ventana con este id en este `HWND`? Es la
    /// comprobación de un aviso atrasado: si el `HWND` se reutilizó
    /// para otra ventana, el id no coincide y el aviso se descarta.
    pub fn matches(&self, hwnd: HWND, id: WindowId) -> bool {
        self.id_of(hwnd) == Some(id)
    }

    /// La primera ventana registrada (con una sola ventana, esa). Con
    /// varias, los llamantes públicos de momento usan esta; la
    /// selección por ventana llega con el encargo de varias ventanas.
    pub fn current_hwnd(&self) -> Option<HWND> {
        self.order.first().map(|&k| HWND(k as *mut std::ffi::c_void))
    }
}

impl<T> Default for WindowRegistry<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// Par de fuentes de una escala: principal (14) y pequeña (12).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FontPair {
    pub main: HFONT,
    pub small: HFONT,
}

/// Fuentes compartidas por DPI: un par por escala, con recuento de
/// ventanas que lo usan. Se liberan cuando la última ventana de esa
/// escala se va, así dos ventanas a la misma escala no duplican
/// fuentes ni se liberan las de la otra.
pub struct SharedFonts {
    entries: HashMap<u32, (FontPair, u32)>,
}

impl SharedFonts {
    pub fn new() -> Self {
        Self { entries: HashMap::new() }
    }

    /// Par de la escala `dpi`, creándolo si no existe y subiendo su
    /// recuento. El llamante debe emparejar cada `acquire` con un
    /// `release` del mismo DPI.
    pub fn acquire(&mut self, dpi: u32) -> FontPair {
        if let Some((pair, refs)) = self.entries.get_mut(&dpi) {
            *refs += 1;
            return *pair;
        }
        let pair = FontPair {
            main: crate::util::make_font(14, dpi, false),
            small: crate::util::make_font(12, dpi, false),
        };
        self.entries.insert(dpi, (pair, 1));
        pair
    }

    /// Baja el recuento de `dpi` y, al llegar a cero, libera las
    /// fuentes. Liberar una escala sin adquirir es un no-op.
    pub fn release(&mut self, dpi: u32) {
        let exhausted = {
            let Some((pair, refs)) = self.entries.get_mut(&dpi) else { return };
            *refs = refs.saturating_sub(1);
            if *refs != 0 {
                return;
            }
            *pair
        };
        self.entries.remove(&dpi);
        for f in [exhausted.main, exhausted.small] {
            if !f.0.is_null() {
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(f.0));
                }
            }
        }
    }

    /// Par ya creado para `dpi`, sin subir el recuento (para pintar
    /// con las fuentes que ya aplica la ventana).
    pub fn pair(&self, dpi: u32) -> Option<FontPair> {
        self.entries.get(&dpi).map(|(p, _)| *p)
    }
}

impl Default for SharedFonts {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;

    fn hwnd(n: usize) -> HWND {
        HWND(n as *mut c_void)
    }

    #[test]
    fn dos_estados_independientes() {
        let mut reg: WindowRegistry<String> = WindowRegistry::new();
        let first = reg.allocate_id();
        let id1 = reg.insert(hwnd(1), first, "uno".to_string());
        let second = reg.allocate_id();
        let id2 = reg.insert(hwnd(2), second, "dos".to_string());
        assert_ne!(id1, id2);
        assert_eq!(reg.get_mut(hwnd(1)).map(|s: &mut String| s.as_str()), Some("uno"));
        assert_eq!(reg.get_mut(hwnd(2)).map(|s: &mut String| s.as_str()), Some("dos"));
        if let Some(s) = reg.get_mut(hwnd(1)) {
            *s = "uno editado".to_string();
        }
        assert_eq!(reg.get_mut(hwnd(1)).map(|s: &mut String| s.as_str()), Some("uno editado"));
        assert_eq!(reg.get_mut(hwnd(2)).map(|s: &mut String| s.as_str()), Some("dos"));
        assert_eq!(reg.current_hwnd(), Some(hwnd(1)));
    }

    #[test]
    fn aviso_atrasado_con_hwnd_reutilizado_y_otro_id_se_descarta() {
        let mut reg: WindowRegistry<u32> = WindowRegistry::new();
        let first = reg.allocate_id();
        let viejo = reg.insert(hwnd(7), first, 1);
        let (id, _) = reg.remove(hwnd(7)).expect("la primera ventana existía");
        assert_eq!(id, viejo);
        // El sistema reutiliza el HWND para otra ventana, con id nuevo.
        let second = reg.allocate_id();
        let nuevo = reg.insert(hwnd(7), second, 2);
        assert_ne!(viejo, nuevo);
        assert!(!reg.matches(hwnd(7), viejo), "el aviso del id viejo debe descartarse");
        assert!(reg.matches(hwnd(7), nuevo));
    }

    #[test]
    fn aviso_a_ventana_cerrada_no_encuentra_estado() {
        let mut reg: WindowRegistry<u32> = WindowRegistry::new();
        let first = reg.allocate_id();
        let id = reg.insert(hwnd(9), first, 1);
        assert!(reg.matches(hwnd(9), id));
        reg.remove(hwnd(9));
        assert!(reg.get_mut(hwnd(9)).is_none());
        assert!(!reg.matches(hwnd(9), id));
        assert!(reg.remove(hwnd(9)).is_none());
    }

    #[test]
    fn los_ids_no_se_reutilizan_tras_cerrar() {
        let mut reg: WindowRegistry<()> = WindowRegistry::new();
        let mut ids = Vec::new();
        for _ in 0..5 {
            let next = reg.allocate_id();
            let id = reg.insert(hwnd(3), next, ());
            ids.push(id);
            reg.remove(hwnd(3));
        }
        let mut ordenada = ids.clone();
        ordenada.sort_by_key(|id| id.0);
        ordenada.dedup();
        assert_eq!(ordenada.len(), ids.len(), "sin ids repetidos");
        assert!(ids.windows(2).all(|w| w[1].0 > w[0].0));
    }

    #[test]
    fn fuentes_compartidas_por_dpi_y_liberadas_al_cerrar_la_ultima() {
        let mut fonts = SharedFonts::new();
        let a = fonts.acquire(96);
        let b = fonts.acquire(96);
        assert_eq!(a, b, "misma escala: el mismo par, sin duplicar");
        assert_eq!(fonts.pair(96), Some(a), "96 ppp sigue adquirido");
        let c = fonts.acquire(144);
        assert_ne!(c, a);
        assert_eq!(fonts.pair(144), Some(c));
        fonts.release(96);
        assert_eq!(fonts.pair(96), Some(a), "queda una ventana a 96 ppp: el par sigue");
        fonts.release(96);
        assert_eq!(fonts.pair(96), None, "al cerrar la última se liberan");
        fonts.release(144);
        assert_eq!(fonts.pair(144), None);
        // Liberar sin adquirir no hace nada.
        fonts.release(96);
        assert_eq!(fonts.pair(96), None);
    }
}
