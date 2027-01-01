# Configuración

Los ajustes se guardan en `config.json`, dentro de la carpeta de datos.
Por defecto es `%LOCALAPPDATA%\LocalContext`; la variable de entorno
`LOCALCONTEXT_DATA` la cambia (por ejemplo, para pruebas, sin tocar los
datos reales). Al arrancar, si la carpeta nueva no existe y sí existía
`%LOCALAPPDATA%\LocalCompanion`, se mueve a la nueva antes de leer la
configuración (sin sobrescribir ni borrar nada); si ya existía la nueva,
se usa sin tocar la vieja, y si el movimiento falla se sigue usando la
vieja en esa sesión. Con `LOCALCONTEXT_DATA` definida no se migra nada,
y tampoco se migra si una LocalCompanion sigue en marcha: se avisa y se
sale. El inicio con Windows se migra igual: si existía el valor Run
`LocalCompanion`, se crea `LocalContext` con el exe actual y solo
entonces se borra el viejo. La escritura es atómica: el contenido se escribe en un
temporal de la misma carpeta y se renombra al destino, así que un corte a
medias no deja un `config.json` corrupto.

Los campos con `*_protected` no contienen la clave en claro: guardan el
valor cifrado con DPAPI y en base64, y solo lo descifra el mismo usuario
de Windows. Si Windows no puede cifrar una clave, no se guarda. Los campos
que no están en un `config.json` antiguo se rellenan con los valores por
defecto de la tabla.

| Campo | Significado | Valor por defecto |
| --- | --- | --- |
| `endpoint` | URL base compatible con OpenAI, incluido `/v1` | `http://127.0.0.1:9931/v1` |
| `model` | Nombre del modelo | (vacío) |
| `api_key_protected` | Clave del endpoint, cifrada con DPAPI | (vacía) |
| `use_vision` | Enviar la imagen si el modelo la admite; si no, OCR | `true` |
| `hotkey` | Atajo para capturar, por ejemplo `Ctrl+Shift+Space` | `Ctrl+Shift+Space` |
| `auto_prompt` | Primera pregunta automática al capturar; vacía espera al usuario | «Identifica lo que aparece en la captura y dame la información más útil sobre ello.» |
| `system_prompt` | Instrucción base enviada al modelo | Ver el texto completo en `src/config.rs` |
| `web_search` | Activar la herramienta `buscar_web` | `false` |
| `tavily_key_protected` | Clave de Tavily, cifrada con DPAPI | (vacía) |
| `firecrawl_url` | URL base de Firecrawl; la nube oficial por defecto. Sin clave sirve un servidor propio | `https://api.firecrawl.dev` |
| `firecrawl_key_protected` | Clave de Firecrawl, cifrada con DPAPI | (vacía) |
| `camofox_url` | URL base de Camofox (servidor local). Vacía = sin Camofox | (vacía) |
| `camofox_key_protected` | Clave de Camofox, cifrada con DPAPI | (vacía) |
| `vision_checked` | Resultado de «Comprobar visión» por `endpoint\|modelo`; manda sobre `/v1/models` | `{}` |
| `browser_search_url` | Plantilla del buscador con `{q}` para la consulta codificada. Sin `{q}` o sin `http`/`https`, se usa la por defecto | `https://www.google.com/search?q={q}` |
| `search_providers` | Proveedores de búsqueda (`tavily`, `firecrawl`, `camofox`), con `enabled` y en el orden elegido | Los tres activados, en ese orden |
| `harness_trace` | Trazas JSON por línea de cada turno (arnés 4), sin claves ni imágenes | `false` |
| `diagnostics_log` | Registro de diagnóstico `diagnostico.log` en la carpeta de datos: una línea JSON por turno con metadatos (modelo, si se envió imagen y su tamaño, método de captura, código HTTP y tiempos), sin capturas, textos reconocidos, preguntas, respuestas ni consultas | `false` |
| `save_dir` | Carpeta por defecto de «Guardar»; vacía usa Imágenes de Windows + `LocalContext` (si ya existía Imágenes + `LocalCompanion`, se sigue usando esa sin mover fotos) | (vacía) |
| `ui_language` | Idioma de la interfaz: `system` (sigue el de Windows), `es`, `en` o `gl`. Se cambia en Ajustes sin reiniciar | `system` |

## Notas

- `search_providers` se normaliza al cargar: se descartan ids desconocidos
  y repetidos (queda el primero) y los que falten se añaden al final
  desactivados. Una lista vacía equivale a la por defecto.
- El historial y las capturas se guardan sin cifrar en la carpeta de
  datos y se borran a los 7 días de la última actividad. Las trazas del
  arnés siguen la misma retención. El registro de diagnóstico
  (`diagnostico.log`) también caduca a los 7 días, rota a 1 MB conservando
  una copia anterior y se borra al vaciar el historial; apagado, no crea
  ningún archivo. Es independiente de `harness_trace`.
- Con la búsqueda web activada, a internet solo sale el texto de la
  consulta (máximo 300 caracteres), nunca la imagen ni el OCR completo.
- La visión no se toma de lo que declare el servidor: la primera
  captura la comprueba con una imagen de prueba y guarda el resultado
  en `vision_checked` por `endpoint|modelo`; ese resultado manda sobre
  lo declarado y se puede re-comprobar en Ajustes con «Comprobar». Si
  el modelo no ve, se envía el texto del OCR.
- «Seleccionar texto» muestra, para la captura actual, primero el OCR
  de Windows en local y, si el modelo ve imágenes y `use_vision` está
  activo, la lectura de la IA debajo; se puede copiar todo sin abrir
  el chat ni tocar el historial. No se guarda nada en disco.
- El texto OCR de la captura se guarda con la conversación aunque el
  OCR termine después de la respuesta, sin cambiar su fecha.
- La búsqueda en el historial está definida en
  [`docs/BUSQUEDA-HISTORIAL.md`](BUSQUEDA-HISTORIAL.md).
- Cada captura abre su propia ventana (máximo 20 abiertas a la vez):
  las abiertas y Ajustes se ocultan mientras se selecciona la zona
  para no salir en la captura y vuelven al terminar, detrás de la
  nueva y en su orden anterior. «Consultas abiertas» (menú de la
  bandeja) trae al frente cualquiera de ellas; «Cerrar todas» cierra
  todas conservando el historial. Un clic izquierdo en la bandeja
  siempre inicia una captura nueva, haya o no consultas abiertas.
  «Parar» solo detiene la respuesta o lectura de su ventana.
- Si algún monitor tiene HDR activado, la captura fusiona imágenes
  de un proceso auxiliar; si ese proceso falla o se agota el plazo,
  o el selector no se puede excluir, se usa `BitBlt` como antes.
- «Guardar» escribe con nombre `Captura AAAA-MM-DD HH.MM.SS.png` y sin
  sobrescribir nunca; «Guardar como…» abre el diálogo nativo y puede fijar
  `save_dir` como carpeta por defecto.

## Detalle técnico (README)

### Registro de diagnóstico

Con `diagnostics_log` activado, `src/diag.rs` escribe una línea JSON por
turno en `diagnostico.log` (carpeta de datos). Los campos son `ts`,
`version`, `kind`, `model`, `origin`, `use_vision`, `vision_checked`,
`vision_declared`, `image_sent`, `image_w`, `image_h`, `upscaled`,
`capture_method`, `capture_fallback_reason`, `ocr_chars`, `http_status`,
`first_text_ms`, `total_ms`, `end` y `error`. `origin` solo guarda el
esquema y la autoridad del endpoint (esquema, host y puerto, sin ruta,
consulta ni credenciales). El registro no incluye capturas, textos
reconocidos, preguntas, respuestas, consultas, títulos de ventana,
claves ni cabeceras. Al superar 1 MB, el archivo actual pasa a
`diagnostico.log.1` (reemplazando al anterior) y se sigue escribiendo en
un nuevo `diagnostico.log`. Las líneas caducan a los 7 días y al borrar
el historial se borran ambos archivos. Apagado, no crea ningún archivo.

`harness_trace` es independiente: escribe `harness-traces.jsonl` con el
modo, las consultas, proveedor, resultados, tiempos, citas válidas y
eliminadas y motivo de parada, también a los 7 días y borrado con el
historial. Ver [`docs/ARNES.md`](ARNES.md).

### Capturas HDR y BitBlt

Sin monitor HDR se usa `BitBlt`. Con un monitor HDR, el selector pide
fotogramas a un proceso auxiliar (`--hdr-helper`, la misma aplicación);
si el proceso no arranca o falla, si no se puede excluir la ventana del
selector de la captura o se agota el plazo, la captura vuelve a
`BitBlt` y queda registrado el motivo (`helper_launch_failed`,
`helper_failed`, `affinity_failed` o `timeout`). La imagen que se envía
al modelo se reduce a un máximo de 1568 px de lado; la versión completa
se conserva en `<id>-full.png` cuando supera ese límite, para guardar
y copiar siempre a tamaño original.

### Ventanas durante la captura

Al abrir el selector, las consultas abiertas, Ajustes y la búsqueda de
historial visibles se ocultan con `SW_HIDE` y se excluyen de la
captura con `WDA_EXCLUDEFROMCAPTURE`, guardando posición, maximizado,
orden de apilamiento y ventana en primer plano. Si la captura tiene
éxito, vuelven detrás de la nueva ventana, en su orden anterior y sin
tomar el foco; si se cancela, vuelven y se restaura el primer plano
anterior. Cada captura abre su propia ventana (máximo 20 abiertas):
una captura nueva se rechaza con 20 abiertas hasta cerrar una.
