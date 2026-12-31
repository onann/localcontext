<p align="center">
  <img src="assets/icon.svg" width="96" height="96" alt="Icono de LocalContext">
</p>

<h1 align="center">LocalContext</h1>

<h3 align="center">Señala cualquier cosa de tu pantalla. Tu IA local te dice qué es.</h3>

<p align="center">
  <img src="assets/badges/windows-10-plus.svg" alt="Windows 10 o posterior">
  <img src="assets/badges/rust-nativo.svg" alt="Rust nativo">
  <img src="assets/badges/sin-webview.svg" alt="Sin webview">
  <img src="assets/badges/mit.svg" alt="Licencia MIT">
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>Español</strong>
</p>

<p align="center">
  Interfaz en inglés, español y galego — sigue el sistema por defecto; cámbiala en Ajustes sin reiniciar.
</p>

<p align="center">
  <a href="#inicio-rápido">Inicio rápido</a> · <a href="#casos-de-uso">Casos de uso</a> · <a href="#privacidad">Privacidad</a> · <a href="#configuración">Configuración</a>
</p>

![Demostración: se selecciona un error de terminal y se pregunta por él](docs/img/demo.gif)

*Demostración con datos ficticios y un modelo ficticio.*

- **Tus capturas van solo al servidor que tú configures.** Si está en tu equipo, no salen de él. La búsqueda web es opcional y está desactivada por defecto; cuando se activa, solo envía la consulta.
- **Ligera**: unos 1,13 MB de ejecutable en esta compilación de lanzamiento.
- **Conversa, no solo describe**: haz una pregunta de seguimiento en la misma conversación.
- **Buscar en el historial**: encuentra cualquier conversación guardada por una palabra de sus respuestas, de su imagen o de tus preguntas, y vuelve a abrirla.
- **Funciona sin visión**: los modelos de solo texto reciben el texto extraído con el OCR de Windows, en local. La primera captura comprueba por sí sola si el modelo ve imágenes y recuerda el resultado para ese endpoint y modelo, en lugar de fiarse de lo que declara el servidor; si no ve, se usa el OCR.
- **Seleccionar texto**: con una captura abierta, el botón «Seleccionar texto» muestra el texto leído en local con el OCR de Windows primero, y debajo la lectura de la IA cuando el modelo ve imágenes. Es de solo lectura, con «Copiar todo» y «Volver»; nada entra en el chat ni en el historial.
- **Capturas HDR**: en un monitor con HDR activado, la captura fusiona imágenes de un proceso auxiliar para que el contenido scRGB conserve sus tonos. Si el proceso auxiliar no arranca o falla, si el selector no se puede excluir de la captura o si se agota el plazo, se usa una captura `BitBlt` sencilla. Sin un monitor HDR, `BitBlt` se usa directamente.

## Inicio rápido

Aún no hay binario compilado listo: se compila desde el código.

1. **Compilar y ejecutar.** Requiere Windows 10 o posterior y `rustup` con el target `x86_64-pc-windows-gnu` (no hace falta el SDK de Windows).

   ```powershell
   cargo build --release
   .\target\release\localcontext.exe
   ```

2. **Arrancar un servidor de modelo.** Vale cualquier servidor compatible con OpenAI, por ejemplo `llama-server` con visión:

   ```powershell
   llama-server -m model.gguf --mmproj mmproj.gguf --port 9931
   ```

   Sin `--mmproj`, el modelo es de solo texto y se usa el OCR. En Ajustes → Modelo, indica la dirección (por defecto `http://127.0.0.1:9931/v1`) y el nombre del modelo. La visión no se da por hecha según lo que declare el servidor: la primera captura la comprueba y recuerda el resultado, y si el modelo no ve imágenes se usa el OCR.

3. **Capturar.** Pulsa `Ctrl+Shift+Space`, arrastra un rectángulo y suelta. La app aparece en la bandeja de Windows. Desde el menú de la bandeja, «Capturar pantalla completa» captura una pantalla entera sin arrastrar: elige una pantalla, o todas cuando hay varias.

## Varias consultas

Cada captura abre su propia ventana, desplazada en diagonal para no tapar la barra de título de la anterior. Mientras seleccionas la siguiente zona, las ventanas abiertas (y Ajustes) se ocultan para que no salgan en la captura; si la captura es correcta vuelven detrás de la nueva, en el orden que tenían y sin tomar el foco, y si cancelas vuelven como estaban. Pueden estar abiertas como máximo **20 consultas**: con 20 abiertas, una captura nueva se rechaza hasta que cierres una.

En el menú de la bandeja, «Consultas abiertas» lista las abiertas para traer cualquiera al frente, y «Cerrar todas» cierra todas; el historial se conserva y como mucho queda una ventana oculta reutilizable. Un clic izquierdo en el icono de la bandeja siempre empieza una captura nueva, haya o no consultas abiertas; un clic derecho abre el menú. «Parar» detiene solo la respuesta (o la lectura de texto) de la ventana en la que se pulsa, conservando lo ya escrito; las demás consultas siguen.

## Buscar en el historial

En el submenú «Historial» del menú de la bandeja, «Buscar en el historial…», justo encima de «Borrar historial…», abre una búsqueda en todas las conversaciones guardadas de los últimos 7 días. Mira en las respuestas de la IA, en el texto leído de la imagen y en tus preguntas escritas. No importan mayúsculas ni tildes, `ñ` vale por `n`, y con varias palabras tienen que estar todas, en cualquier orden. Las flechas mueven la selección sin salir de la caja, Intro (o doble clic) abre la conversación, Tab pasa entre la caja y la lista, y Esc cierra la búsqueda.

## Casos de uso

El chat de abajo usa capturas ficticias dibujadas por código, con respuestas cortas. Para traducir, el botón «Traducir» traduce el texto de la captura, leído con OCR.

<table>
  <tr>
    <th align="center">Error de compilación</th>
    <th align="center">Cartel en otro idioma</th>
    <th align="center">Gráfico</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/caso-error.png" width="280" alt="Chat respondiendo sobre un error de terminal: E0599, falta el método guardar"></td>
    <td align="center"><img src="docs/img/caso-traduccion.png" width="280" alt="Chat traduciendo un cartel en francés"></td>
    <td align="center"><img src="docs/img/caso-grafico.png" width="280" alt="Chat leyendo un gráfico de barras: enero 42, febrero 58, marzo 51"></td>
  </tr>
  <tr>
    <td align="center">Nombra el método que falta y la corrección.</td>
    <td align="center">Traduce el cartel: abierto, de lunes a domingo, de 9:00 a 18:00.</td>
    <td align="center">Lee los valores y dice que febrero es el mayor, con 58.</td>
  </tr>
</table>

## Capturas

<table>
  <tr>
    <th align="center">Ajustes: modelo y visión</th>
    <th align="center">Ajustes: búsqueda web</th>
    <th align="center">Menú de la bandeja</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/ajustes-modelo-vision-es-144dpi.png" width="320" alt="Ajustes: modelo y visión"></td>
    <td align="center"><img src="docs/img/ajustes-busqueda-es-144dpi.png" width="320" alt="Ajustes: búsqueda web"></td>
    <td align="center"><img src="docs/img/menu-resaltado-es-144dpi.png" width="320" alt="Menú de la bandeja con una entrada resaltada"></td>
  </tr>
</table>

<p align="center"><em>Capturas reales de la interfaz. La galería y la conversación de la demostración usan datos ficticios.</em></p>

## Privacidad

| Qué | Dónde va | Cuándo |
| --- | --- | --- |
| Pregunta y captura | El endpoint que configures (imagen o texto de OCR) | Al enviar |
| Consulta de búsqueda web (máx. 300 caracteres) | El proveedor de búsqueda elegido | Solo si la búsqueda web está activada y el modelo llama a `buscar_web` |
| Texto buscado en el historial | Nunca sale del equipo ni se guarda | — |
| Imagen o texto OCR completo | Nunca a un proveedor de búsqueda | — |
| Enlaces del modelo | Tu navegador predeterminado | Solo al pulsar |
| Historial y capturas | Localmente, en `%LOCALAPPDATA%\LocalContext` (o `LOCALCONTEXT_DATA`) | Se borran a los 7 días |
| Claves de API | Guardadas cifradas con DPAPI, solo descifrables por tu usuario de Windows | — |
| Registro de diagnóstico (`diagnostics_log`, Ajustes > Captura, apagado por defecto) | Localmente, en la carpeta de datos (`diagnostico.log`): una línea JSON por turno con metadatos — modelo, si se envió imagen y su tamaño, método de captura, código HTTP y tiempos. Nunca capturas, textos reconocidos, preguntas, respuestas, consultas, títulos de ventana, claves ni cabeceras. Rota a 1 MB, caduca a los 7 días y se borra con el historial | Solo si está activado |

Guardar y copiar siempre usan el tamaño original, no la versión reducida para el modelo. La imagen que se envía al modelo se reduce a un máximo de 1568 px de lado.

## Configuración

Referencia completa: [`docs/CONFIGURACION.md`](docs/CONFIGURACION.md). Detalle del arnés: [`docs/ARNES.md`](docs/ARNES.md).

<details>
<summary>Arnés</summary>

El arnés decide lo que el modelo no debe decidir: el modo de respuesta, cuántas veces puede buscar y cómo se citan las fuentes.

| Modo | Búsquedas máx. | Rondas máx. |
| --- | --- | --- |
| Rápido | 1 | 2 |
| Contrastado | 3 | 4 |
| Acción directa (traducción) | 0 | 1 |

</details>

<details>
<summary>Desarrollo</summary>

```powershell
cargo test
cargo clippy --all-targets
cargo build --release
```

`Cargo.lock` se versiona. El target es `x86_64-pc-windows-gnu` y `windows` 0.58 trae las import libs precompiladas.

La prueba de interfaz `python tools\e2e.py target\release\localcontext.exe` abre ventanas y toma el foco: solo con permiso explícito. Las capturas de esta página se generan con tests `#[ignore]` que no abren ventanas visibles.

Para regenerar todas las imágenes de demo y del README en los dos idiomas con un solo comando, ver [`docs/IMAGENES.md`](docs/IMAGENES.md): `python tools\demo.py --todo`.

</details>

## Limitaciones

- Solo Windows.
- El OCR de solo texto lee texto; no identifica objetos ni entiende imágenes.
- Sin endpoint ni modelo configurado no hay respuesta; la búsqueda web necesita al menos un proveedor configurado.

## Contribuir

Abre un issue o un pull request. Ejecuta `cargo test` y `cargo clippy --all-targets` antes de enviarlo, y mantén los cambios en consonancia con el código de alrededor.
