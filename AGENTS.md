# AGENTS.md

## Propósito

LocalContext para Windows que vive en la bandeja: se selecciona una zona de la
pantalla y un modelo local compatible con OpenAI responde y conversa sobre
ella. Prioridad: rápida y liviana, sin webview ni runtime asíncrono.
Rust y Win32 nativo (crate `windows` 0.58).

## Módulos

- `src/main.rs`: ventana oculta, bandeja, mensajes, hotkey, temporizadores e inicio con Windows.
- `src/menu.rs`: menú de la bandeja owner-drawn (`MF_OWNERDRAW`/`WM_DRAWITEM`), cabecera con visión desde datos ya guardados, submenú de pantalla completa por pantalla y submenú de historial (conversaciones, buscar y borrar).
- `src/monitors.rs`: enumeración de pantallas (`EnumDisplayMonitors`), orden de izquierda a derecha y de arriba abajo, ids y resolución de la captura de pantalla completa; si la pantalla elegida desaparece antes de capturar, no se captura nada.
- `src/theme.rs`: paleta oscura compartida y dibujo (rectángulos redondeados, iconos Fluent) de chat, ajustes y menú.
- `src/chat.rs`: ventana de conversación, envío de peticiones al modelo, fila Guardar/Guardar como…/Copiar sobre la foto y menú contextual sobre la miniatura.
- `src/capture_io.rs`: guardar y copiar la captura a tamaño original (la precedencia BGRA vivo → `<id>-full.png` → reducido vive en `Shot`; carpeta por defecto vía `SHGetKnownFolderPath`, diálogo `IFileSaveDialog` y portapapeles `CF_DIB`/`CF_DIBV5`/`PNG`).
- `src/config.rs`: ajustes, carpeta de datos, `save_dir` y clave cifrada con DPAPI.
- `src/history.rs`: conversaciones guardadas y retención de 7 días; `<id>-full.png` con el original cuando supera `MAX_SEND`; `store_ocr` añade el OCR sin cambiar `updated`.
- `src/find.rs`: lógica pura de búsqueda en el historial (documentos, consulta normalizada, coincidencia y fragmento).
- `src/find_window.rs`: ventana de búsqueda en el historial (caja, estado y lista; carga en hilo aparte).
- `src/hotkey.rs`: interpretación de atajos como `Ctrl+Shift+Space`.
- `src/harness.rs`: modos del arnés como tabla de datos (Rápido, Contrastado, Acción directa) e instrucciones con fecha local.
- `src/image.rs`: captura, reescalado y guardado de imágenes PNG; `preserve_full` conserva el original completo antes de soltar el BGRA.
- `src/language.rs`: idioma de Windows y detección heurística local para el botón «Traducir».
- `src/links.rs`: cálculo de destinos de enlace (búsqueda o URL directa) y validación http/https, sin abrir nada.
- `src/llm/`: cliente OpenAI sobre WinHTTP con streaming y tool calling (`buscar_web`, máx. 3 rondas) y comprobación real de visión (`probe_vision`). `transport.rs` (sesión WinHTTP compartida, `Stop`/`Waiter`, `request_ext`), `protocol.rs` (mensajes, cuerpos, SSE y llamadas de herramienta) y `vision.rs` (cachés comprobado/declarado, lista de modelos y sonda); `mod.rs` conserva la transcripción y la conversación.
- `src/markdown.rs`: conversión de Markdown a RTF para RichEdit.
- `src/search.rs`: búsqueda web con fallback configurable (Tavily, Firecrawl, Camofox); search_providers decide orden y activación (solo sale la consulta, máx. 300 caracteres).
- `src/ocr.rs`: OCR local de Windows para modelos sin visión.
- `src/overlay.rs`: congela la pantalla para elegir un rectángulo.
- `src/settings/`: ventana de ajustes con navegación lateral (Modelo, Captura y chat, Búsqueda web), tarjeta de visión con «Comprobar», tarjetas de proveedores en el orden de `search_providers` y botones owner-drawn. `vision.rs` (tarjeta, estados y sonda) y `draw.rs` (dibujo owner-drawn de interruptores y botones); `mod.rs` conserva la ventana, el guardado y el `wndproc`.
- `src/trace.rs`: trazas JSON por línea del arnés (opción `harness_trace`, retención de 7 días).
- `src/eval.rs`: evaluación `#[ignore]` de `evals/casos.json` contra `LC_EVAL_ENDPOINT`/`LC_EVAL_MODEL`, con búsqueda siempre simulada.
- `docs/ARNES.md`: qué es el arnés, cómo está hecho, cómo añadir modo/herramienta/caso, trazas y ciclo de mantenimiento.
- `docs/BUSQUEDA-HISTORIAL.md`: qué busca, teclas, texto de la imagen (OCR) y privacidad de la búsqueda en el historial.
- `src/util.rs`: constantes, mensajes `WM_APP_*` y helpers de Win32.
- `build.rs`: incrusta icono, manifiesto y `VS_VERSIONINFO` (versión de `CARGO_PKG_VERSION`) sin `rc.exe` ni `windres`.
- `installer/localcontext.iss`: instalador de Inno Setup 6 (solo usuario, x64, inglés/español/gallego), con `AppId` fijo y versión leída del `.exe`; `installer/Galician.isl`: traducción gallega descargada de la rama `is-6_7_3` de Inno Setup.
- `tools/empaquetar.ps1`: compila en release con `--target-dir target\paquete`, genera el instalador, el ZIP portable y `SHA256SUMS.txt` en `target\paquete\salida`.
- `tools/probar-instalador.ps1` y `tools/probar-instalador-dentro.ps1`: prueba del instalador en Windows Sandbox (genera el `.wsb` y espera `resultados\fin.txt`; el script interior solo corre en el Sandbox).
- `tools/icono.py`: genera `assets/icon.ico` desde el diseño del logo (lienzo de 64, sin leer el SVG) por supermuestreo 8x8, con las 6 entradas 16, 20, 24, 32, 48 y 256 px como PNG RGBA; si el diseño cambia, regenerar después las imágenes con `python tools\demo.py --todo`.
- `docs/EMPAQUETAR.md`: requisitos, comando de empaquetado, cómo subir la versión y pruebas manuales de instalación.
- `THIRD-PARTY-NOTICES.txt`: avisos de licencia de las dependencias que quedan en el binario de Windows, de Rust y de MinGW-w64 (se regenera al cambiar dependencias; ver `docs/EMPAQUETAR.md`).
- `tools/demo.py`: genera el conjunto de imágenes del README solo en inglés (`python tools\demo.py --todo`): primero las capturas de tres idiomas para `target/ui` y después las pruebas inglesas a 144 ppp en `docs/img`, montando `demo.gif` (1000×680) con `ffmpeg`.

## Compilar y probar

Con `rustup` y el target `x86_64-pc-windows-gnu`; no hace falta el SDK de
Windows. `Cargo.lock` se versiona.

```powershell
cargo test
cargo clippy
cargo build --release
```

Para empaquetar (instalador + ZIP portable + hashes, solo en
`target\paquete`; no ejecuta el instalador):

```powershell
pwsh -ExecutionPolicy Bypass -File tools\empaquetar.ps1
```

La prueba de interfaz, `python tools\e2e.py target\release\localcontext.exe`,
solo con permiso explícito del usuario: abre ventanas y toma el foco.

## Reglas

- Mantener `windows` 0.58: trae las import libs y las versiones posteriores necesitan `dlltool`.
- No hacer llamadas que envíen mensajes a la ventana dentro de los préstamos del `RefCell` (`with` en `chat.rs`).
- Liberar los `Box` enviados por `PostMessage` si falla el envío.
- No guardar claves en claro: cifrar con DPAPI.
- Para pruebas usar `LOCALCONTEXT_DATA`, sin tocar `%LOCALAPPDATA%\LocalContext`.
- No añadir dependencias sin justificarlo.
- Comentarios en español; textos visibles en `src/i18n.rs`, en español, inglés y gallego.
