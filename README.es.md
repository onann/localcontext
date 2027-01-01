<p align="center">
  <img src="assets/icon.svg" width="96" height="96" alt="Icono de LocalContext">
</p>

<h1 align="center">LocalContext</h1>

<h3 align="center">Selecciona cualquier cosa de tu pantalla. Pregúntale a tu IA local.</h3>

<p align="center">Una app de Windows diminuta y de código abierto que funciona con <strong>Ollama, LM Studio, llama.cpp, Unsloth</strong> y cualquier endpoint compatible con OpenAI.</p>

<p align="center">
  <img src="assets/badges/windows-10-plus.svg" alt="Windows 10 o posterior">
  <img src="assets/badges/rust-native.svg" alt="Rust nativo">
  <img src="assets/badges/no-webview.svg" alt="Sin webview">
  <img src="assets/badges/mit.svg" alt="Licencia MIT">
</p>

<p align="center">
  <a href="README.md">English</a> · <strong>Español</strong>
</p>

<p align="center">Disponible en inglés, español y gallego.</p>

<p align="center">
  <a href="https://github.com/onann/localcontext/releases/latest"><strong>Descargar para Windows</strong></a>
</p>

<p align="center">
  <a href="#inicio-rápido">Inicio rápido</a> · <a href="#descarga-y-verificación">Descarga y verificación</a> · <a href="#funciones">Funciones</a> · <a href="#privacidad">Privacidad</a> · <a href="#licencia">Licencia</a>
</p>

![Demostración: se selecciona una zona de la pantalla y se pregunta por ella](docs/img/demo.gif)

*Los datos de la demostración son ficticios.*

- **Privada.** Con un modelo local, tus capturas no salen de tu PC. Sin cuenta, sin telemetría.
- **Ligera.** Una app de unos 1,5 MB que en reposo usa unos 3 MB de RAM. Sin Electron, sin webview. (El servidor del modelo corre aparte.)
- **Sencilla.** Pulsa `Ctrl+Shift+Space`, arrastra y pregunta.

## Inicio rápido

1. **Descargar.** Instala `LocalContext-Setup-<version>.exe`: solo se instala para tu usuario, sin derechos de administrador. O descomprime el ZIP portable. Los dos están en [la última versión](https://github.com/onann/localcontext/releases/latest).

2. **Conectar un modelo.** LocalContext habla con cualquier servidor con una API compatible con OpenAI. Elige el servidor que uses:

   <details>
   <summary>Ollama</summary>

   Endpoint: `http://localhost:11434/v1`

   </details>

   <details>
   <summary>LM Studio</summary>

   Endpoint: `http://localhost:1234/v1`

   </details>

   <details>
   <summary>llama.cpp</summary>

   Arranca el servidor con visión:

   ```powershell
   llama-server -m model.gguf --mmproj mmproj.gguf --port 9931
   ```

   Endpoint: `http://127.0.0.1:9931/v1`

   </details>

   <details>
   <summary>Unsloth</summary>

   Copia la dirección y la clave desde la interfaz de Unsloth, en Ajustes → API. Usa la dirección que termina en `/v1`.

   </details>

   <details>
   <summary>Otros servidores compatibles con OpenAI</summary>

   Vale cualquier servidor que ofrezca la API `/chat/completions` de OpenAI. La clave de API es opcional: déjala vacía si el servidor no pide una.

   </details>

   En Ajustes → Modelo, indica el endpoint y la clave de API si hace falta, y elige un modelo de la lista. La lista viene de tu servidor. Si el modelo no ve imágenes, LocalContext usa OCR.

3. **Capturar.** Pulsa `Ctrl+Shift+Space`, arrastra un rectángulo y suelta. La app vive en la bandeja de Windows. Desde el menú de la bandeja, «Capturar pantalla completa» captura una pantalla entera sin arrastrar: elige una pantalla, o todas.

## Descarga y verificación

Descarga solo desde la página oficial de GitHub Releases: [github.com/onann/localcontext/releases](https://github.com/onann/localcontext/releases). Cada versión incluye el instalador, el ZIP portable y SHA256SUMS.txt.

Antes de instalar, comprueba el hash SHA-256:

```powershell
Get-FileHash .\LocalContext-Setup-<version>.exe -Algorithm SHA256
```

El resultado debe coincidir con la entrada de ese archivo en SHA256SUMS.txt.

## Aviso de SmartScreen

La versión v0.1.0 no está firmada, por lo que Windows puede mostrar un aviso de SmartScreen al ejecutarla por primera vez. El aviso no significa por sí solo que el archivo sea inseguro, pero no desactives la protección de Windows para evitarlo. Comprueba primero el hash y continúa solo si descargaste el archivo desde la página oficial de GitHub Releases y el hash coincide.

## Casos de uso

Las imágenes de abajo usan datos ficticios.

<table>
  <tr>
    <th align="center">Un error de compilación</th>
    <th align="center">Un cartel en otro idioma</th>
    <th align="center">Un gráfico</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/case-error.png" width="280" alt="Chat respondiendo a una pregunta sobre un error de compilación en una terminal"></td>
    <td align="center"><img src="docs/img/case-translate.png" width="280" alt="Chat traduciendo un cartel que aparece en la captura"></td>
    <td align="center"><img src="docs/img/case-chart.png" width="280" alt="Chat leyendo los valores de un gráfico"></td>
  </tr>
</table>

El botón «Traducir» traduce el texto de la captura, leído con OCR.

## Funciones

### Capturar

- Arrastra un rectángulo, o captura una pantalla completa: una pantalla, o todas cuando hay varias.
- Cambia el atajo en Ajustes. El predeterminado es `Ctrl+Shift+Space`.
- Monitores HDR: la captura conserva los tonos HDR y vuelve a una captura sencilla cuando la vía HDR no está disponible. Sin HDR, se usa directamente la vía sencilla.
- Las ventanas abiertas se ocultan mientras arrastras, para que no salgan en la captura. Detalle en [docs/CONFIGURACION.md](docs/CONFIGURACION.md).

### Preguntar

- Cada captura abre su propia ventana de chat. Haz preguntas de seguimiento en la misma ventana.
- Cada captura empieza con una pregunta automática. Cámbiala o quítala con `auto_prompt` en [config.json](docs/CONFIGURACION.md).
- El botón «Traducir» traduce el texto de la captura.
- Pueden estar abiertas hasta 20 consultas a la vez.
- «Parar» detiene solo la ventana en la que se pulsa, y conserva lo ya escrito.
- Selecciona un término en una respuesta y búscalo en tu navegador.

### Leer texto sin visión

- «Seleccionar texto» muestra primero el texto leído en local con el OCR de Windows, y debajo la lectura de la IA cuando el modelo ve imágenes. Es de solo lectura, con «Copiar todo» y «Volver». No añade nada al chat.
- La visión se comprueba, no se da por supuesta: Ajustes tiene un botón «Comprobar», y la primera captura comprueba el modelo y recuerda el resultado para ese endpoint y modelo. Si el modelo no ve imágenes, se envía el texto de OCR.

![Seleccionar texto: primero el OCR local, debajo la lectura de la IA](docs/img/select-text.png)

### Guardar y copiar

- «Guardar», «Guardar como…» y «Copiar» usan el tamaño original, no la versión reducida para el modelo. La versión que se envía al modelo se reduce a un máximo de 1568 px de lado.
- «Guardar» escribe en tu carpeta de Imágenes, dentro de `LocalContext`, salvo que fijes otra carpeta predeterminada en «Guardar como…».

### Historial y búsqueda

- Las conversaciones se conservan 7 días y luego se borran.
- El menú de la bandeja muestra las conversaciones recientes y tiene «Borrar historial…» y «Buscar en el historial…».
- La búsqueda en el historial mira en las respuestas, en el texto leído de la imagen y en tus preguntas. No importan mayúsculas ni tildes, `ñ` vale por `n`, y con varias palabras tienen que estar todas, en cualquier orden.

<table>
  <tr>
    <th align="center">Historial en el menú de la bandeja</th>
    <th align="center">Búsqueda en el historial</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/tray-history.png" width="320" alt="Menú de la bandeja con el submenú de Historial abierto"></td>
    <td align="center"><img src="docs/img/search-history.png" width="320" alt="Ventana de búsqueda en el historial con resultados"></td>
  </tr>
</table>

### Búsqueda web

- Apagada por defecto. Cuando la activas, el modelo puede buscar con Tavily, Firecrawl o Camofox, en el orden que elijas. Si un proveedor falla, se prueba el siguiente.
- Solo sale la consulta, de un máximo de 300 caracteres. Nunca la imagen, nunca el texto OCR completo.
- La búsqueda web necesita al menos un proveedor configurado.

### Inicio con Windows e idiomas

- «Iniciar con Windows», en el menú de la bandeja, arranca la app al iniciar sesión.
- Interfaz en inglés, español y gallego. Sigue el idioma de Windows por defecto; cámbiala en Ajustes sin reiniciar.

<details>
<summary>Ajustes</summary>

<table>
  <tr>
    <th align="center">Modelo</th>
    <th align="center">Captura y chat</th>
    <th align="center">Búsqueda web</th>
  </tr>
  <tr>
    <td align="center"><img src="docs/img/settings-model.png" width="320" alt="Ajustes: endpoint, clave de API, lista de modelos y comprobación de visión"></td>
    <td align="center"><img src="docs/img/settings-capture.png" width="320" alt="Ajustes: atajo, envío de la imagen, buscador para los enlaces, idioma y registro de diagnóstico"></td>
    <td align="center"><img src="docs/img/settings-search.png" width="320" alt="Ajustes: proveedores de búsqueda web, orden y claves"></td>
  </tr>
</table>

- **Modelo:** endpoint, clave de API, lista de modelos y comprobación de visión.
- **Captura y chat:** atajo, si enviar la imagen cuando el modelo la admite, buscador para los enlaces, idioma y registro de diagnóstico (apagado por defecto).
- **Búsqueda web:** proveedores, su orden y sus claves o direcciones.

Referencia completa: [docs/CONFIGURACION.md](docs/CONFIGURACION.md). Detalle del arnés: [docs/ARNES.md](docs/ARNES.md).

</details>

## Privacidad

| Qué | Dónde va | Cuándo |
| --- | --- | --- |
| Pregunta y captura | El endpoint que configures (imagen o texto de OCR) | Al enviar. Si el endpoint es remoto, la captura va a ese servidor |
| Consulta de búsqueda web (máx. 300 caracteres) | El proveedor de búsqueda elegido | Solo si la búsqueda web está activada y el modelo pide una búsqueda |
| Texto buscado en el historial | Nunca sale del equipo, y no se guarda | — |
| Imagen o texto OCR completo | Nunca a un proveedor de búsqueda | — |
| Enlaces del modelo | Tu navegador predeterminado | Solo al pulsar |
| Historial y capturas | Localmente, en `%LOCALAPPDATA%\LocalContext`, sin cifrar | Se borran a los 7 días |
| Claves de API | Guardadas cifradas con DPAPI, solo descifrables por tu usuario de Windows | — |
| Registro de diagnóstico | Localmente, en la carpeta de datos (`diagnostico.log`), solo metadatos | Solo si está activado en Ajustes |

La app no envía telemetría. Solo se conecta al endpoint que configures y, si activas la búsqueda web, a tus proveedores de búsqueda. Los enlaces se abren en tu navegador al pulsarlos. Detalle del registro de diagnóstico, las capturas HDR y el comportamiento de las ventanas: [docs/CONFIGURACION.md](docs/CONFIGURACION.md).

## Consumo

Medido en Windows 11, en reposo en la bandeja: unos 3 MB residentes, 5 MB privados y 0 % de CPU. El ejecutable tiene unos 1,5 MB.

El consumo sube mientras captura y mientras el modelo responde. Estas cifras no incluyen tu servidor del modelo, que corre aparte.

## Preguntas frecuentes

- **¿Funciona sin conexión?** Sí, con un servidor de modelo local. La búsqueda web necesita conexión, y solo cuando la activas.
- **¿Necesito GPU?** No. La app en sí no necesita GPU; tu servidor del modelo decide lo que necesita.
- **¿Puedo usar una API en la nube?** Sí, si ofrece la API `/chat/completions` de OpenAI y tienes una clave de API. En ese caso, tus capturas se envían a ese servicio. Una suscripción de chat no es lo mismo que una clave de API.
- **¿Funciona en Mac o Linux?** No. Solo Windows 10 o posterior.

## Limitaciones

- Solo Windows 10 o posterior.
- El OCR lee texto. No identifica objetos ni entiende imágenes.
- Sin endpoint y modelo configurados no hay respuesta. La búsqueda web necesita al menos un proveedor configurado.

## Compilar desde el código

Requiere `rustup` con el target `x86_64-pc-windows-gnu`. No hace falta el SDK de Windows.

```powershell
cargo test
cargo clippy --all-targets
cargo build --release
.\target\release\localcontext.exe
```

`Cargo.lock` se versiona. El crate `windows` 0.58 trae las import libs precompiladas.

## Contribuir

Abre un issue o un pull request. Ejecuta `cargo test` y `cargo clippy --all-targets` antes de enviarlo, y mantén los cambios en consonancia con el código de alrededor.

## Licencia

MIT. Consulta [LICENSE](LICENSE) y [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).

El nombre y el logo de LocalContext identifican este proyecto. Los forks deben usar otro nombre y otro logo.

Ollama, LM Studio, llama.cpp y Unsloth son marcas de sus respectivos titulares. LocalContext no tiene afiliación con ellos.
