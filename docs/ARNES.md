# El arnés

## Qué es un arnés

Un arnés es el código que rodea al modelo y decide lo que el modelo no
debe decidir: en qué modo responde, cuántas veces puede buscar, cómo se
citan las fuentes y qué se guarda. El principio de este proyecto es
**lo que el código pueda hacer de forma fiable no lo decide el modelo**:
los modos, los límites y la numeración de fuentes son tablas en
`src/harness.rs`, no sugerencias dentro de un prompt.

## Cómo está hecho este

```mermaid
flowchart TD
    A[Captura + último mensaje] --> B[classify: modo]
    B --> C[Rápido / Contrastado / Acción directa]
    C --> D[instruction: copia enviada, con fecha de hoy]
    D --> E[llm::answer_mode_search: rondas con buscar_web]
    E --> F{¿buscar_web?}
    F -->|sí| G[search: proveedores en orden, 45 s]
    G --> H[numbered_results: [1], [2]… por URL]
    H --> E
    F -->|no o límite| I[Respuesta final]
    I --> J[markdown: [n] en superíndice, [?] Sin verificar]
    J --> K[history: fuentes guardadas con el mensaje]
    E -.->|harness_trace| L[trace: JSON por línea, 7 días]
```

- **Modos como tabla de datos** (`src/harness.rs`): `spec` fija para
  cada modo el máximo de búsquedas, el número de rondas (la última
  siempre sin herramientas) y si puede usar herramientas. `classify`
  elige el modo: petición de traducir (al principio o tras «puedes» /
  «por favor») a Acción directa; mensaje automático de la captura,
  siempre Rápido; escrito por el usuario, Contrastado por defecto,
  salvo reformular («más corto», «resume»…) que va a Rápido. El botón
  «Traducir» fuerza Acción directa.
- **Instrucciones solo a la copia enviada**: `llm::build_messages_for`
  añade la instrucción del modo (con la fecha local de hoy) a la copia
  de mensajes; nunca se escribe en `cfg.system_prompt`. Si la búsqueda
  no está disponible, la instrucción no la menciona. Los resultados de
  búsqueda se entregan como datos, nunca como instrucciones.
- **Fuentes numeradas por el código**: las páginas de todas las rondas
  se numeran por URL (la misma URL, el mismo número) y se entregan al
  modelo como `[1]`, `[2]`, delimitadas como datos no fiables. El
  modelo solo escribe `[n]`; nunca URL. Al pintar, `[n]` válido se
  convierte en un superíndice que abre la página; el inexistente se
  elimina. Si no se buscó y el dato puede haber cambiado, el modelo
  termina con `[?]` y el código lo muestra como «Sin verificar» solo
  si no hay ninguna cita válida.
- **Botón «Traducir»** (`src/language.rs` + `src/chat.rs`): detección
  local (idioma de Windows + heurística) y un solo OCR por captura; si
  la captura está en otro idioma, un clic lanza la acción directa.
- **Trazas** (`src/trace.rs`, opción `harness_trace`, desactivada por
  defecto): una línea JSON por turno con modo, consultas, proveedor,
  resultados, tiempos, citas válidas y eliminadas y motivo de parada.
  Sin claves, cabeceras ni imágenes; las líneas caducan a los 7 días
  según su `ts` y con «Borrar historial» se borra todo.

## Añadir un modo, una herramienta o un caso

- **Modo**: añade la variante a `Mode` en `src/harness.rs`, su fila en
  `spec`, su texto en `instruction` y un test en el módulo. La
  clasificación va en `classify`.
- **Herramienta**: define su esquema en `llm::search_tool` (o su
  equivalente), respóndela en el bucle de `answer_mode_search` y
  declara en la instrucción del modo cuándo usarla. Los resultados se
  entregan siempre numerados y como datos no fiables.
- **Caso**: añade un objeto a `evals/casos.json` con `id`,
  `descripcion`, `captura`, `conversacion`, `consulta_final`
  (con `consulta_auto: true` si es el mensaje automático),
  `resultados` simulados, `debe_buscar`, `debe_contener`,
  `no_debe_contener` y `citas_esperadas`. Los casos añadidos tras la
  primera evaluación llevan `"nuevo": true`. Los casos son ficticios
  y no se ajustan para que pasen: se afinan las instrucciones.

## Leer una traza

Con `harness_trace` activado, cada turno añade una línea a
`harness-traces.jsonl` en la carpeta de datos:

```json
{"ts":1798500000,"mode":"Contrastado","queries":[{"query":"precio Nova X2","provider":"Firecrawl","results":3,"elapsed_ms":812}],"elapsed_ms":2407,"citations_valid":1,"citations_removed":0,"stop":"done"}
```

`stop` indica el motivo de parada: `done`, `no_text`, `max_rounds`,
`cancelled`, `http_error`, `no_model`, `ocr_failed` o
`no_text_in_capture`.

## Evaluar

```powershell
# Antes: comprobar que el modelo está ready.
curl http://<servidor>/running
$env:LC_EVAL_ENDPOINT = "http://<servidor>/v1"
$env:LC_EVAL_MODEL = "<modelo>"
cargo test eval_casos_contra_endpoint_configurado -- --ignored --nocapture
```

`LC_EVAL_ENDPOINT` y `LC_EVAL_MODEL` son obligatorias. No se lee ni se
guarda la configuración del usuario y la búsqueda está siempre
simulada con los `resultados` de cada caso.

**Advertencia:** las instrucciones se afinaron mirando estos mismos
casos, y la búsqueda es simulada. Por tanto, el resultado de la
evaluación no predice el acierto real con búsqueda real: solo mide
que el arnés se comporta como se diseñó sobre casos ficticios.

## Historial de evaluaciones (sin maquillar)

Todas con búsqueda simulada y `muse-glimmer-qengine`. Se incluyen
todas las ejecuciones, también las malas:

| Ejecución | Resultado | Notas |
|---|---|---|
| Primera (20 casos) | 9/20 | Salida parcial, 11 fallos. |
| Previa al arreglo estructural (20 casos) | 10/20 en 33324 ms | Solo `version-rust` buscó. |
| Tras el arreglo estructural (20 casos) | 17/20 en 46853 ms | Fallo estructural: `build_messages_for` elegía la instrucción con `search_active(cfg)`, falso en la evaluación (búsqueda inyectada), así que el modelo veía «Sin búsqueda web disponible» mientras las herramientas sí se enviaban. Arreglado pasando `search_available = search.is_some() \|\| search_active(cfg)`. |
| Tras las correcciones de revisión (25 casos) | 22/25 en 55287 ms | Fallos: `error-rust-ownership` (literalidad «mover»/«copiar»), `fuentes-contradictorias` (citó ambas pero no dijo «contradic…») y el nuevo `quien-tradujo-quijote` (buscó pero no usó el resultado ni citó). |

## Ciclo de mantenimiento

1. Un fallo real se convierte en un caso nuevo en `evals/casos.json`.
2. Se ejecuta la evaluación y se guarda la tabla tal cual.
3. Se cambia **una sola cosa** (una instrucción o un límite).
4. Se vuelve a medir y se compara con la tabla anterior.
