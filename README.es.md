<p align="center">
  <img src="assets/icon.svg" width="64" height="64" alt="Icono de LocalCompanion">
</p>

<h1 align="center">LocalCompanion</h1>

<p align="center">
  <img src="assets/badges/windows-10-plus.svg" alt="Windows 10 o posterior">
  <img src="assets/badges/rust-nativo.svg" alt="Rust nativo">
  <img src="assets/badges/sin-webview.svg" alt="Sin webview">
  <img src="assets/badges/mit.svg" alt="Licencia MIT">
</p>

<p align="center">
  <a href="README.md">English</a> &middot; <strong>Espa&ntilde;ol</strong>
</p>

<p align="center">
  Se&ntilde;ala cualquier cosa de tu pantalla. Tu IA local te dice qu&eacute; es.
</p>

<p align="center">
  Interfaz en ingl&eacute;s, espa&ntilde;ol y galego. Licencia <a href="LICENSE">MIT</a>.
</p>

![Demostraci&oacute;n: se selecciona un error de terminal y se pregunta por &eacute;l](docs/img/demo.gif)

*Demostraci&oacute;n con datos ficticios y un modelo ficticio. Todas las capturas de esta p&aacute;gina usan datos inventados.*

- **Local por defecto**: las peticiones van al endpoint compatible con OpenAI que configures. «Local» depende de que ese endpoint lo sea.
- **Ligera**: unos 1,1 MB de ejecutable y unos 12 MB en reposo (conjunto de trabajo, medido en un equipo).
- **Conversa, no solo describe**: haz una pregunta de seguimiento en la misma conversaci&oacute;n.
- **Funciona sin visi&oacute;n**: los modelos de solo texto reciben el texto extra&iacute;do con el OCR de Windows, en local.

## Inicio r&aacute;pido

A&uacute;n no hay binario compilado listo: se compila desde el c&oacute;digo.

1. **Compilar y ejecutar.** Requiere Windows 10 o posterior y `rustup` con el target `x86_64-pc-windows-gnu` (no hace falta el SDK de Windows).

   ```powershell
   cargo build --release
   .\target\release\localcompanion.exe
   ```

2. **Arrancar un servidor de modelo.** Vale cualquier servidor compatible con OpenAI, por ejemplo `llama-server` con visi&oacute;n:

   ```powershell
   llama-server -m modelo.gguf --mmproj mmproj.gguf --port 9931
   ```

   Sin `--mmproj`, el modelo es de solo texto y se usa el OCR. En Ajustes &rarr; Modelo, indica la direcci&oacute;n (por defecto `http://127.0.0.1:9931/v1`) y el nombre del modelo.

3. **Capturar.** Pulsa `Ctrl+Shift+Space`, arrastra un rect&aacute;ngulo y suelta. La app aparece en la bandeja de Windows.

## Casos de uso

- **Explicar un error de compilaci&oacute;n** de una terminal, un editor o un registro.
- **Traducir** texto seleccionado al momento.
- **Identificar un objeto** de una foto o una captura (necesita un modelo con visi&oacute;n).
- **Preguntar por un gr&aacute;fico** o un diagrama: qu&eacute; muestran los ejes, qu&eacute; ha cambiado, qu&eacute; destaca.

## Capturas

| Ajustes: modelo y visi&oacute;n | Ajustes: b&uacute;squeda web |
| --- | --- |
| ![Ajustes: modelo y visi&oacute;n](docs/img/ajustes-modelo-vision-144dpi.png) | ![Ajustes: b&uacute;squeda web](docs/img/ajustes-busqueda-144dpi.png) |

<p align="center">
  <img src="docs/img/menu-resaltado-144dpi.png" alt="Men&uacute; de la bandeja con una entrada resaltada" width="420">
</p>

<p align="center"><em>Capturas reales de la interfaz. La conversaci&oacute;n de portada usa datos ficticios.</em></p>

## Privacidad

| Qu&eacute; | D&oacute;nde va | Cu&aacute;ndo |
| --- | --- | --- |
| Pregunta y captura | El endpoint que configures (imagen o texto de OCR) | Al enviar |
| Consulta de b&uacute;squeda web (m&aacute;x. 300 caracteres) | El proveedor de b&uacute;squeda elegido | Solo si el modelo llama a `buscar_web` |
| Imagen o texto OCR completo | Nunca a un proveedor de b&uacute;squeda | &mdash; |
| Enlaces del modelo | Tu navegador predeterminado | Solo al pulsar |
| Historial y capturas | Localmente, en `%LOCALAPPDATA%\LocalCompanion` (o `LOCALCOMPANION_DATA`) | Se borran a los 7 d&iacute;as |
| Claves de API | Guardadas cifradas con DPAPI, solo descifrables por tu usuario de Windows | &mdash; |

Guardar y copiar siempre usan el tama&ntilde;o original, no la versi&oacute;n reducida para el modelo. La imagen que se env&iacute;a al modelo se reduce a un m&aacute;ximo de 1568 px de lado.

## Arn&eacute;s y desarrollo

<details>
<summary>Arn&eacute;s</summary>

El arn&eacute;s decide lo que el modelo no debe decidir: el modo de respuesta, cu&aacute;ntas veces puede buscar y c&oacute;mo se citan las fuentes. En detalle, en [`docs/ARNES.md`](docs/ARNES.md).

| Modo | B&uacute;squedas m&aacute;x. | Rondas m&aacute;x. |
| --- | --- | --- |
| R&aacute;pido | 1 | 2 |
| Contrastado | 3 | 4 |
| Acci&oacute;n directa (traducci&oacute;n) | 0 | 1 |

</details>

<details>
<summary>Desarrollo</summary>

```powershell
cargo test
cargo clippy --all-targets
cargo build --release
```

`Cargo.lock` se versiona. El target es `x86_64-pc-windows-gnu` y `windows` 0.58 trae las import libs precompiladas.

Referencia completa de configuraci&oacute;n: [`docs/CONFIGURACION.md`](docs/CONFIGURACION.md). Mapa del c&oacute;digo: [`AGENTS.md`](AGENTS.md).

La prueba de interfaz `python tools\e2e.py target\release\localcompanion.exe` abre ventanas y toma el foco: solo con permiso expl&iacute;cito. Las capturas de esta p&aacute;gina se generan con tests `#[ignore]` que no abren ventanas visibles.

</details>

## Limitaciones

- Solo Windows.
- El OCR de solo texto lee texto; no identifica objetos ni entiende im&aacute;genes.
- Sin endpoint ni modelo configurado no hay respuesta; la b&uacute;squeda web necesita al menos un proveedor configurado.
- El tama&ntilde;o y la memoria indicados arriba son de un equipo concreto, no una garant&iacute;a.

## Contribuir

Abre un issue o un pull request. Mant&eacute;n los cambios en consonancia con el c&oacute;digo de alrededor y ejecuta `cargo test` y `cargo clippy --all-targets` antes de enviarlos.
