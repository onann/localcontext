<img src="assets/icon.svg" width="64" height="64" alt="">

# LocalCompanion

Companion para Windows que vive en la bandeja: seleccionas una zona de la pantalla y un modelo **local** te dice qué es y conversa sobre ella. Rust y Win32 nativo, sin webview ni runtime.

## Uso

- **Clic en el icono** (o `Ctrl+Shift+Space`): congela la pantalla para arrastrar un rectángulo. `Esc` cancela.
- La captura se analiza sola; después puedes seguir preguntando (`Intro` envía, `Mayús+Intro` salto de línea, `Esc` oculta).
- **Clic derecho**: historial, ajustes, iniciar con Windows y salir.
- **Guardar o copiar la captura**: sobre la foto hay «Guardar», «Guardar como…» y «Copiar» (también con el clic derecho sobre la miniatura). Siempre a tamaño original, no a la versión reducida que se envía al modelo. «Guardar» escribe en la carpeta configurada (`save_dir` en `config.json`; si está vacía, Imágenes de Windows + `LocalCompanion`) con nombre `Captura AAAA-MM-DD HH.MM.SS.png` y sin sobrescribir. «Guardar como…» abre el diálogo nativo y puede fijar esa carpeta por defecto.
- En las respuestas, las palabras en **negrita** o en `código` son enlaces: un clic busca el término en el navegador predeterminado. Las URL sueltas y los enlaces Markdown abren su dirección. Al seleccionar texto aparece «Buscar en el navegador» (o «Abrir enlace» si la selección es una URL); el clic derecho sobre una selección también ofrece buscarla, copiarla o preguntar sobre ella. El buscador se elige en Ajustes → «Captura y chat» (vacío usa Google).

## Modelo

Cualquier servidor compatible con OpenAI (`/v1/chat/completions` con streaming), como llama-swap, llama-server o vLLM. Se elige en Ajustes.

- Con modelos **con visión** se envía la imagen. En `llama-server` hay que arrancar el modelo con `--mmproj <fichero>`.
- Con modelos **de solo texto** se envía el texto extraído con el OCR de Windows, en local. Sirve para errores, documentos o código, pero no para identificar objetos.
- En Ajustes se indica si el modelo tiene visión (lo declarado por el servidor o, con el botón «Comprobar», una prueba real con una imagen de dos colores). Si el servidor declara solo texto, la primera captura hace esa prueba sola y guarda el resultado; lo comprobado se guarda por endpoint y modelo y manda sobre lo declarado.

## Búsqueda web

Opcional, en Ajustes (sección «Búsqueda web»). Si se activa, el modelo puede llamar a la herramienta `buscar_web` para datos actuales o para verificar hechos, y cita las URLs de los resultados. El orden y qué proveedores usar se elige en Ajustes; se prueban solo los activados y configurados, en ese orden, y se pasa al siguiente si uno falla. **Tavily**, **Firecrawl** y **Camofox** (servidor local, con resultados separados de título, URL y fragmento). Se necesita al menos uno activado y configurado.

Privacidad: a internet solo sale el texto de la consulta (máximo 300 caracteres), nunca la imagen ni el OCR completo. Cada clave se envía únicamente a su propio proveedor y se guarda cifrada con DPAPI.

## Datos

En `%LOCALAPPDATA%\LocalCompanion`:

- `config.json`: ajustes, incluidos `auto_prompt` y `system_prompt`. La API key y las claves de búsqueda web van cifradas con DPAPI.
- `history\`: conversaciones y capturas, sin cifrar. Se borran a los 7 días de la última actividad.

`LOCALCOMPANION_DATA` cambia esa carpeta (útil para pruebas).

## Compilar

Con `rustup` y el target `x86_64-pc-windows-gnu`; no hace falta el SDK de Windows.

```
cargo test
cargo build --release
```
