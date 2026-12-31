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
    Foundation::{HWND, RECT},
    Graphics::Gdi::{DeleteObject, HFONT, HGDIOBJ},
};

/// Máximo de ventanas de consulta abiertas a la vez. Las ocultas para
/// capturar cuentan: siguen abiertas. La ventana cerrada en memoria
/// (oculta reutilizable) no cuenta: está cerrada.
pub const MAX_WINDOWS: usize = 20;

/// ¿Cabe abrir otra ventana con `visible` ya visibles?
pub fn can_open_new(visible: usize) -> bool {
    visible < MAX_WINDOWS
}

/// Estado explícito de una ventana de consulta: no se deduce de si su
/// `HWND` está visible, porque una ventana puede estar oculta para
/// capturar y seguir abierta.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WindowState {
    Open,
    HiddenForCapture,
    Closed,
}

impl WindowState {
    /// Cuenta como abierta para el límite y para las consultas abiertas.
    pub fn counts_as_open(self) -> bool {
        self != WindowState::Closed
    }
}

/// Número de ventanas abiertas según su estado explícito.
pub fn count_open(states: &[WindowState]) -> usize {
    states.iter().filter(|s| s.counts_as_open()).count()
}

/// Título distinguible para Alt+Tab: inicio de la conversación y hora.
/// El llamante elige la base («Captura» si aún no hay mensajes).
pub fn make_title(base: &str, time: &str) -> String {
    format!("{base} · {time}")
}

fn clamp_into_work(r: RECT, work: RECT) -> RECT {
    let w = (r.right - r.left).min(work.right - work.left).max(0);
    let h = (r.bottom - r.top).min(work.bottom - work.top).max(0);
    let left = r.left.clamp(work.left, (work.right - w).max(work.left));
    let top = r.top.clamp(work.top, (work.bottom - h).max(work.top));
    RECT { left, top, right: left + w, bottom: top + h }
}

/// ¿La esquina superior izquierda de `r` queda a menos de un paso de
/// la de alguna ventana de `existing`? A un paso exacto no hay choque.
fn corner_too_close(r: RECT, existing: &[RECT], step: (i32, i32)) -> bool {
    existing.iter().any(|e| (r.left - e.left).abs() < step.0 && (r.top - e.top).abs() < step.1)
}

/// Posición en cascada: respeta la posición junto a la zona capturada y
/// solo desplaza si la esquina superior izquierda queda a menos de un
/// paso de la de otra ventana abierta. Avanza en diagonal (derecha y
/// abajo a la vez) un paso; si el paso no cabe en un eje, ese eje vuelve
/// al inicio del área útil y el otro sigue avanzando. Nunca dos ventanas
/// en el mismo sitio y siempre dentro de `work`.
pub fn cascade_position(candidate: RECT, work: RECT, existing: &[RECT], step: (i32, i32)) -> RECT {
    let (w, h) = {
        let start = clamp_into_work(candidate, work);
        ((start.right - start.left).max(1), (start.bottom - start.top).max(1))
    };
    if step.0 <= 0 || step.1 <= 0 {
        return clamp_into_work(candidate, work);
    }
    let mut x = clamp_into_work(candidate, work).left;
    let mut y = clamp_into_work(candidate, work).top;
    let mut last = RECT { left: x, top: y, right: x + w, bottom: y + h };
    for _ in 0..512 {
        last = RECT { left: x, top: y, right: x + w, bottom: y + h };
        if !corner_too_close(last, existing, step) {
            return last;
        }
        // Paso diagonal: derecha y abajo a la vez. El eje que no cabe
        // vuelve al inicio del área útil; el otro sigue avanzando.
        let mut nx = x + step.0;
        let mut ny = y + step.1;
        if nx + w > work.right {
            nx = work.left;
        }
        if ny + h > work.bottom {
            ny = work.top;
        }
        if nx == x && ny == y {
            // Ambos ejes se han reiniciado al mismo sitio: avanza un
            // eje para no repetir la esquina.
            nx = x + step.0;
            if nx + w > work.right {
                nx = work.left;
                ny = y + step.1;
            }
        }
        x = nx;
        y = ny;
    }
    last
}

/// Borradores sin enviar guardados en memoria al cerrar: `(id, texto)`,
/// de más antiguo a más reciente.
pub const MAX_DRAFTS: usize = 20;
/// Tope de caracteres de un borrador guardado.
pub const MAX_DRAFT_CHARS: usize = 2000;

/// Recorta un borrador a `MAX_DRAFT_CHARS` caracteres.
pub fn truncate_draft(text: &str) -> String {
    text.chars().take(MAX_DRAFT_CHARS).collect()
}

/// Guarda el borrador de `id`, sustituyendo el anterior si lo había.
/// Con más de `MAX_DRAFTS` se descarta el más antiguo.
pub fn drafts_insert(drafts: &mut Vec<(String, String)>, id: &str, text: String) {
    drafts.retain(|(k, _)| k != id);
    drafts.push((id.to_string(), truncate_draft(&text)));
    while drafts.len() > MAX_DRAFTS {
        drafts.remove(0);
    }
}

/// Recupera y quita el borrador de `id`, si lo había.
pub fn drafts_take(drafts: &mut Vec<(String, String)>, id: &str) -> Option<String> {
    let pos = drafts.iter().position(|(k, _)| k == id)?;
    Some(drafts.remove(pos).1)
}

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
    /// Las mismas claves en orden de uso: el primero es la más reciente.
    mru: Vec<usize>,
    next_id: u64,
}

impl<T> WindowRegistry<T> {
    pub fn new() -> Self {
        Self { entries: HashMap::new(), order: Vec::new(), mru: Vec::new(), next_id: 1 }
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
        self.touch_key(key);
        id
    }

    /// Saca el estado de `hwnd` y devuelve su id y su valor, o `None`
    /// si no estaba registrado (ventana ya cerrada).
    pub fn remove(&mut self, hwnd: HWND) -> Option<(WindowId, T)> {
        let entry = self.entries.remove(&(hwnd.0 as usize))?;
        let key = hwnd.0 as usize;
        self.order.retain(|&k| k != key);
        self.mru.retain(|&k| k != key);
        Some((entry.id, entry.value))
    }

    fn touch_key(&mut self, key: usize) {
        self.mru.retain(|&k| k != key);
        self.mru.insert(0, key);
    }

    /// Marca `hwnd` como la ventana usada más recientemente.
    pub fn touch(&mut self, hwnd: HWND) {
        if self.entries.contains_key(&(hwnd.0 as usize)) {
            self.touch_key(hwnd.0 as usize);
        }
    }

    /// HWNDs en orden de inserción.
    pub fn hwnds(&self) -> Vec<HWND> {
        self.order.iter().map(|&k| HWND(k as *mut std::ffi::c_void)).collect()
    }

    /// HWNDs de más reciente a menos reciente.
    pub fn hwnds_mru(&self) -> Vec<HWND> {
        self.mru.iter().map(|&k| HWND(k as *mut std::ffi::c_void)).collect()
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
        assert_eq!(reg.hwnds(), vec![hwnd(1), hwnd(2)]);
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

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn limite_veinte_visibles() {
        assert!(can_open_new(0));
        assert!(can_open_new(MAX_WINDOWS - 1));
        assert!(!can_open_new(MAX_WINDOWS));
        assert!(!can_open_new(MAX_WINDOWS + 1));
    }

    #[test]
    fn estado_explicito_cuenta_ocultas_para_capturar() {
        use WindowState::{Closed, HiddenForCapture, Open};
        assert_eq!(count_open(&[Open, HiddenForCapture, Closed, Open]), 3);
        assert!(!can_open_new(count_open(&[HiddenForCapture; MAX_WINDOWS])));
        assert!(can_open_new(count_open(&[Closed; MAX_WINDOWS])));
        assert!(!WindowState::Closed.counts_as_open());
        assert!(WindowState::HiddenForCapture.counts_as_open());
    }

    #[test]
    fn borradores_maximo_veinte_y_recuperacion() {
        let mut drafts: Vec<(String, String)> = Vec::new();
        for i in 0..21 {
            drafts_insert(&mut drafts, &format!("c{i}"), format!("texto {i}"));
        }
        assert_eq!(drafts.len(), MAX_DRAFTS);
        assert_eq!(drafts.first().map(|(k, _)| k.as_str()), Some("c1"), "el más antiguo se descarta");
        assert_eq!(drafts_take(&mut drafts, "c3").as_deref(), Some("texto 3"));
        assert_eq!(drafts_take(&mut drafts, "c3"), None, "recuperado una sola vez");
        drafts_insert(&mut drafts, "c4", "editado".into());
        assert_eq!(drafts_take(&mut drafts, "c4").as_deref(), Some("editado"));
        let long = "a".repeat(MAX_DRAFT_CHARS + 10);
        drafts_insert(&mut drafts, "larga", long);
        assert_eq!(drafts_take(&mut drafts, "larga").map(|t| t.chars().count()), Some(MAX_DRAFT_CHARS));
    }

    #[test]
    fn titulo_distinguible_con_hora() {
        assert_eq!(make_title("Captura", "28/12 19:40"), "Captura · 28/12 19:40");
        assert_eq!(make_title("Hola mundo", "29/12 09:05"), "Hola mundo · 29/12 09:05");
        assert_ne!(make_title("A", "01/01 01:01"), make_title("A", "01/01 01:02"));
    }

    #[test]
    fn cascada_sin_solape_no_mueve() {
        let work = rect(0, 0, 1920, 1040);
        let cand = rect(100, 100, 580, 780);
        assert_eq!(cascade_position(cand, work, &[rect(900, 900, 1200, 1000)], (28, 28)), cand);
    }

    #[test]
    fn cascada_desplaza_si_taparia_exactamente_otra() {
        let work = rect(0, 0, 1920, 1040);
        let cand = rect(100, 100, 580, 780);
        // Misma esquina: un paso diagonal (derecha y abajo) basta para
        // quedar a un paso de distancia en ambos ejes.
        let got = cascade_position(cand, work, &[rect(100, 100, 120, 120)], (28, 28));
        assert_eq!(got, rect(128, 128, 608, 808));
    }

    #[test]
    fn cascada_veinte_misma_zona_1920_dentro_y_sin_cerca() {
        let work = rect(0, 0, 1920, 1040);
        let cand = rect(100, 100, 580, 780);
        let mut existing: Vec<RECT> = Vec::new();
        for _ in 0..MAX_WINDOWS {
            let got = cascade_position(cand, work, &existing, (28, 28));
            assert!(got.left >= 0 && got.top >= 0 && got.right <= 1920 && got.bottom <= 1040, "fuera: {got:?}");
            assert!(!corner_too_close(got, &existing, (28, 28)), "esquina a menos de un paso de otra: {got:?} en {existing:?}");
            existing.push(got);
        }
    }

    #[test]
    fn cascada_veinte_misma_zona_1366_dentro_y_sin_cerca() {
        let work = rect(0, 0, 1366, 728);
        let cand = rect(100, 100, 580, 780);
        let mut existing: Vec<RECT> = Vec::new();
        for _ in 0..MAX_WINDOWS {
            let got = cascade_position(cand, work, &existing, (28, 28));
            assert!(got.left >= 0 && got.top >= 0 && got.right <= 1366 && got.bottom <= 728, "fuera: {got:?}");
            assert!(!corner_too_close(got, &existing, (28, 28)), "esquina a menos de un paso de otra: {got:?} en {existing:?}");
            existing.push(got);
        }
    }

    #[test]
    fn cascada_no_desplaza_si_la_esquina_esta_a_un_paso_o_mas() {
        let work = rect(0, 0, 1920, 1040);
        let cand = rect(100, 100, 580, 780);
        // Esquina vecina a un paso exacto: no hay que moverse.
        assert_eq!(cascade_position(cand, work, &[rect(128, 128, 608, 808)], (28, 28)), cand);
    }

    #[test]
    fn cascada_desplaza_varias_veces_si_sigue_solapando() {
        let work = rect(0, 0, 1920, 1040);
        let cand = rect(100, 100, 580, 780);
        // Con la misma esquina ocupada, un paso diagonal deja la
        // esquina a un paso de distancia: ya no hay choque de esquina.
        let got = cascade_position(cand, work, &[cand], (28, 28));
        assert_eq!(got, rect(128, 128, 608, 808));
        assert!(got.right <= 1920 && got.bottom <= 1040);
    }

    #[test]
    fn cascada_queda_dentro_del_area_util() {
        let work = rect(0, 0, 1920, 1040);
        let cand = rect(1400, 300, 1880, 980);
        let got = cascade_position(cand, work, &[cand], (28, 28));
        assert!(got.left >= 0 && got.top >= 0 && got.right <= 1920 && got.bottom <= 1040);
        assert!(got.left > 1400 || got.top > 300);
    }

    #[test]
    fn orden_de_uso_marca_la_mas_reciente_al_frente() {
        let mut reg: WindowRegistry<u32> = WindowRegistry::new();
        let a = reg.allocate_id();
        reg.insert(hwnd(1), a, 1);
        let b = reg.allocate_id();
        reg.insert(hwnd(2), b, 2);
        let c = reg.allocate_id();
        reg.insert(hwnd(3), c, 3);
        assert_eq!(reg.hwnds_mru(), vec![hwnd(3), hwnd(2), hwnd(1)]);
        reg.touch(hwnd(1));
        assert_eq!(reg.hwnds_mru(), vec![hwnd(1), hwnd(3), hwnd(2)]);
        reg.touch(hwnd(99));
        assert_eq!(reg.hwnds_mru().first(), Some(&hwnd(1)));
        reg.remove(hwnd(1));
        assert_eq!(reg.hwnds_mru(), vec![hwnd(3), hwnd(2)]);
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
