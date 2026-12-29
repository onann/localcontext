<p align="center">
  <img src="assets/icon.svg" width="64" height="64" alt="Icono de LocalCompanion">
</p>

<h1 align="center">LocalCompanion</h1>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-10%2B-blue" alt="Windows 10 o posterior">
  <img src="https://img.shields.io/badge/Rust-0.1.0-orange" alt="Rust">
  <img src="https://img.shields.io/badge/webview-sin%20webview-green" alt="Sin webview">
</p>

<p align="center">
  Seleccionas una zona de la pantalla y un modelo local te dice qué es y conversa sobre ella.
</p>

![Chat con una captura de demostración](docs/img/readme-chat.png)

*Captura de demostración con datos ficticios: un error de compilación, su explicación y una pregunta de seguimiento. Todas las capturas de esta página usan datos inventados y un modelo ficticio (`modelo-ficticio`).*

Vive en la bandeja de Windows, sin webview ni runtime asíncrono: un solo ejecutable en Rust y Win32 nativo que captura, conversa con un servidor compatible con OpenAI y guarda lo que quieras a tamaño original. El ejecutable ocupa alrededor de 1,1 MB y en reposo usa unos 12 MB de memoria (conjunto de trabajo, medido en un equipo).

## Características

### Captura y conversación
- Congela la pantalla y arrastras un rectángulo; la captura se analiza sola y puedes seguir preguntando en la misma conversación.
- Las respuestas admiten Markdown: negritas, código, listas y enlaces.
- Las palabras en **negrita** o en `código` son enlaces de búsqueda: al pulsarlas se abre el término en el navegador predeterminado. Las URL sueltas y los enlaces Markdown abren su dirección.
- Guardar, guardar como… o copiar la captura siempre a tamaño original, no a la versión reducida que se envía al modelo.

### Modelo y visión
- Cualquier servidor compatible con OpenAI (`/v1/chat/completions` con streaming), como llama-server, llama-swap o vLLM.
- Con modelos con visión se envía la imagen; con modelos de solo texto, el texto extraído con el OCR de Windows, en local.
- El botón «Comprobar» hace una prueba real de visión con una imagen de dos colores y lo comprobado manda sobre lo declarado por el servidor.

### Búsqueda web (opcional)
- El modelo puede llamar a `buscar_web` para datos actuales o para verificar hechos, y cita las URLs de los resultados.
- Proveedores en el orden que elijas: Tavily, Firecrawl y Camofox (servidor local). Se prueban solo los activados y configurados, y se pasa al siguiente si uno falla.

## Inicio rápido

Requisitos: Windows 10 o posterior y `rustup` con el target `x86_64-pc-windows-gnu` (no hace falta el SDK de Windows).

```powershell
cargo build --release
.\target\release\localcompanion.exe
```

Al arrancar aparece en la bandeja. Para la primera captura, pulsa `Ctrl+Shift+Space`, arrastra un rectángulo y suelta.

Para que haya modelo, arranca primero un servidor compatible con OpenAI. Con visión en `llama-server`, por ejemplo:

```powershell
llama-server -m modelo.gguf --mmproj mmproj.gguf --port 9931
```

Y en Ajustes → Modelo indica la dirección (por defecto `http://127.0.0.1:9931/v1`) y el nombre del modelo. Sin `--mmproj`, el modelo es de solo texto y se usa el OCR.

## Ajustes y menú

![Ajustes: modelo y visión](docs/img/ajustes-modelo-vision-144dpi.png)

![Ajustes: búsqueda web](docs/img/ajustes-busqueda-144dpi.png)

![Menú de la bandeja con una entrada resaltada](docs/img/menu-resaltado-144dpi.png)

## Uso

| Acción | Cómo |
| --- | --- |
| Nueva captura | `Ctrl+Shift+Space` o clic en el icono de la bandeja |
| Cancelar la selección | `Esc` |
| Enviar la pregunta | `Intro` |
| Salto de línea en la pregunta | `Mayús+Intro` |
| Ocultar el chat | `Esc` |
| Historial, ajustes e inicio con Windows | Clic derecho en el icono de la bandeja |
| Guardar o copiar la captura | «Guardar», «Guardar como…» o «Copiar» sobre la foto, o clic derecho sobre la miniatura |

«Guardar» escribe en la carpeta configurada (`save_dir` en `config.json`; si está vacía, Imágenes de Windows + `LocalCompanion`) con nombre `Captura AAAA-MM-DD HH.MM.SS.png` y sin sobrescribir nunca. «Guardar como…» abre el diálogo nativo y puede fijar esa carpeta por defecto. Al seleccionar texto aparece «Buscar en el navegador» (o «Abrir enlace» si la selección es una URL); el clic derecho sobre una selección también ofrece buscarla, copiarla o preguntar sobre ella.

## Modelo

Cualquier servidor compatible con OpenAI. La elección y la comprobación de visión se hacen en Ajustes → Modelo:

- **Con visión**: se envía la imagen (reducida a un máximo de 1568 px de lado; si el original es mayor, se conserva para guardar y copiar a tamaño completo).
- **Solo texto**: se envía el texto del OCR de Windows. Sirve para errores, documentos o código, pero no para identificar objetos.
- Lo comprobado con «Comprobar» se guarda por endpoint y modelo y tiene prioridad sobre lo declarado en `/v1/models`.

## Búsqueda web

Opcional, en Ajustes → Búsqueda web. Si está activada, el modelo puede llamar a `buscar_web` y citar las URLs de los resultados. Se necesita al menos un proveedor activado y configurado:

- **Tavily** y **Firecrawl**: claves propias, enviadas solo a su proveedor.
- **Camofox**: servidor local, con resultados separados de título, URL y fragmento.

A internet solo sale el texto de la consulta (máximo 300 caracteres), nunca la imagen ni el OCR completo.

## Privacidad y datos

- Las peticiones al modelo van al endpoint que configures; el resto de la actividad es local.
- Con la búsqueda activada, solo la consulta (máximo 300 caracteres) sale a internet, nunca la imagen ni el OCR completo.
- Historial y capturas se guardan sin cifrar en `%LOCALAPPDATA%\LocalCompanion` y se borran a los 7 días de la última actividad.
- Las claves (API y de búsqueda) se guardan cifradas con DPAPI, solo descifrables por tu usuario de Windows.
- Las palabras enlazadas abren el buscador solo al pulsarlas: nada se envía al seleccionar texto.

## Configuración

Los ajustes se guardan en `config.json` dentro de la carpeta de datos (`%LOCALAPPDATA%\LocalCompanion` por defecto; `LOCALCOMPANION_DATA` la cambia):

| Campo | Significado | Valor por defecto |
| --- | --- | --- |
| `endpoint` | URL base compatible con OpenAI, incluido `/v1` | `http://127.0.0.1:9931/v1` |
| `model` | Nombre del modelo | (vacío) |
| `hotkey` | Atajo para capturar | `Ctrl+Shift+Space` |
| `auto_prompt` | Primera pregunta automática al capturar; vacía espera al usuario | «Identifica lo que aparece en la captura…» |
| `system_prompt` | Instrucción base para el modelo | Ver `config.json` |
| `use_vision` | Enviar la imagen si el modelo la admite | `true` |
| `web_search` | Activar la herramienta `buscar_web` | `false` |
| `browser_search_url` | Plantilla del buscador (`{q}` es la consulta) | `https://www.google.com/search?q={q}` |
| `search_providers` | Proveedores de búsqueda y orden | Tavily, Firecrawl, Camofox |
| `save_dir` | Carpeta de «Guardar»; vacía usa Imágenes + `LocalCompanion` | (vacía) |
| `harness_trace` | Trazas JSON por línea de cada turno | `false` |

## Cómo funciona

El arnés decide lo que el modelo no debe decidir: en qué modo responde, cuántas veces puede buscar y cómo se citan las fuentes. En detalle, en [`docs/ARNES.md`](docs/ARNES.md); el mapa del código, en [`AGENTS.md`](AGENTS.md).

| Modo | Búsquedas máx. | Rondas máx. |
| --- | --- | --- |
| Rápido | 1 | 2 |
| Contrastado | 3 | 4 |
| Acción directa (traducción) | 0 | 1 |

## Desarrollo y pruebas

```powershell
cargo test
cargo clippy --all-targets
cargo build --release
```

`Cargo.lock` se versiona. El target es `x86_64-pc-windows-gnu` y `windows` 0.58 trae las import libs precompiladas.

La prueba de interfaz `python tools\e2e.py target\release\localcompanion.exe` abre ventanas y toma el foco: solo con permiso explícito. `--portapapeles` sustituye el portapapeles del sistema durante la prueba. Las capturas de esta página se generan con tests `#[ignore]` que no abren ventanas visibles.

## Limitaciones

- Solo Windows.
- La interfaz está en español.
- El OCR de solo texto no identifica objetos ni entiende imágenes: solo lee texto.
- Sin endpoint ni modelo configurado no hay respuesta; la búsqueda web necesita al menos un proveedor configurado.
- La memoria y el tamaño indicados arriba son de un equipo concreto, no una garantía.
