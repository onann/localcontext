# Imágenes de demo y del README

Las imágenes del README se dibujan con el código real de la app (chat,
captura, overlay, menú, ajustes y búsqueda en el historial) mediante
tests `#[ignore]`, sin ventanas visibles ni red. Los textos visibles
salien de la app, no se dibujan a mano; los datos son ficticios y el
idioma de las imágenes del README es siempre inglés, con el modelo de
ejemplo `qwen3-vl-8b` y el endpoint `http://127.0.0.1:11434/v1`.

## El icono

`assets/icon.ico` se genera con:

```powershell
python tools\icono.py
```

`tools/icono.py` dibuja el logo (lienzo de 64x64) por supermuestreo 8x8
sin leer el SVG y escribe las 6 entradas (16, 20, 24, 32, 48 y 256 px)
como PNG RGBA. Si cambia el diseño del logo, regenera primero el icono
con ese comando y después las imágenes que lo llevan (social preview y
los GIF de demo) con `python tools\demo.py --todo`, revisando con
`git status` qué otras imágenes hayan cambiado.

## Regenerar todo

Un solo comando genera el conjunto completo en inglés:

```powershell
python tools\demo.py --todo
```

Requiere `cargo`, `ffmpeg`/`ffprobe` y Python (solo biblioteca estándar).

Primero, `generate_ui()` ejecuta una sola vez las tres pruebas que
recorren los tres idiomas (`es`, `en` y `gl`) y dejan las capturas en
`target/ui/<idioma>/`: `settings::tests::settings_screenshots`,
`menu::tests::menu_screenshots` y
`find_window::tests::find_screenshots`. Después, en el orden de
`GENERATION_TESTS` de `tools/demo.py`, las pruebas inglesas dedicadas a
144 ppp escriben directamente en `docs/img/`:

1. Fotogramas de escritorio (`overlay::tests::demo_desktop_frames`).
2. Estados del chat del demo (`chat::tests::demo_chat_frames`).
3. Portada intermedia (`chat::tests::readme_chat_screenshot`, en
   `target/ui/readme-chat.png`).
4. Galería de casos de uso (`chat::tests::gallery_screenshots`).
5. Vista «Select text» (`chat::tests::select_text_readme_screenshot`).
6. Social preview (`chat::tests::social_preview`).
7. Las tres páginas de Ajustes (`settings::tests::settings_readme_screenshots`).
8. Menú de bandeja con submenú de historial (`menu::tests::tray_history_screenshot`).
9. Búsqueda en el historial (`find_window::tests::search_history_readme_screenshot`).

Por último, el script monta `demo.gif` (1000×680, 10 fps) con `ffmpeg`
en dos pasadas de paleta y deja seis fotogramas clave en `target/ui/`
(`demo-1-desktop` a `demo-6-final`). Las configuraciones ficticias de
las capturas del README fijan `ui_language` a `en`, así que los botones
y las etiquetas salen en inglés y no en el idioma del sistema.

## Salidas

| Salida | Contenido |
| --- | --- |
| `docs/img/demo.gif` | Demo animado: selección de un error de terminal, respuesta y repregunta (1000×680). |
| `docs/img/case-error.png` | Galería: error de terminal explicado. |
| `docs/img/case-translate.png` | Galería: cartel en francés traducido al inglés. |
| `docs/img/case-chart.png` | Galería: gráfico de barras descrito. |
| `docs/img/select-text.png` | Vista «Select text» con «Windows OCR» y «AI reading». |
| `docs/img/tray-history.png` | Menú de bandeja con «History» resaltado y su submenú. |
| `docs/img/search-history.png` | Ventana de búsqueda en el historial. |
| `docs/img/settings-model.png` | Ajustes, página Modelo, con estado «Has vision». |
| `docs/img/settings-capture.png` | Ajustes, página Captura y chat. |
| `docs/img/settings-search.png` | Ajustes, página Búsqueda web. |
| `docs/img/social-preview.png` | Portada 1280×640. |

Las tres capturas de la galería y las de Ajustes van a 144 ppp; las de
la galería comparten tamaño entre sí. Los fotogramas intermedios quedan
en `target/ui/demo/`.

## Un solo idioma

```powershell
python tools\demo.py --sin-generar
```

`--sin-generar` salta los tests y solo monta el GIF desde los
fotogramas ya generados en `target/ui/`.

## Cuando la interfaz cambie

Repetir `python tools\demo.py --todo` basta: las capturas se toman de
la ventana real, así que Ajustes, el menú y los botones saldrán en el
idioma correspondiente sin tocar el script ni las tablas de textos.
Todas las imágenes usan datos ficticios (modelo de ejemplo
`qwen3-vl-8b`, sin datos personales).
