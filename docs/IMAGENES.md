# Imágenes de demo y del README

Las imágenes del README se dibujan con el código real de la app (chat,
captura y overlay) mediante tests `#[ignore]`, sin ventanas visibles ni
red. Los textos ficticios de la demostración cambian con el idioma; los
botones y las etiquetas salen de la app, no se dibujan a mano.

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

Un solo comando genera las dos versiones, español e inglés:

```powershell
python tools\demo.py --todo
```

Requiere `cargo`, `ffmpeg`/`ffprobe` y Python (solo biblioteca estándar).
En el orden de `GENERATION_TESTS` de `tools/demo.py`:

1. Fotogramas de escritorio (`overlay::tests::demo_desktop_frames`).
2. Estados del chat del demo (`chat::tests::demo_chat_frames`).
3. Portada (`chat::tests::readme_chat_screenshot`).
4. Galería de casos de uso (`chat::tests::gallery_screenshots`).
5. Social preview (`chat::tests::social_preview`).

El idioma de cada pasada se pasa con `LC_DEMO_LANG=es|en` y la
configuración ficticia fija `ui_language` a ese idioma, así que los
botones y las etiquetas salen en la lengua de cada pasada y no en la
del sistema. Antes de esas pasadas, `generate_ui()` ejecuta una sola
vez `settings::tests::settings_screenshots` y
`menu::tests::menu_screenshots`, que recorren los tres idiomas y dejan
las capturas en `target/ui/<idioma>/`; el script copia las de 144 dpi
de `es` y `en` a `docs/img` con sufijo de idioma. Después, el script
monta cada `demo.gif` (1000×680, 10 fps) con `ffmpeg` en dos pasadas
de paleta y deja seis fotogramas clave en `target/ui/`.

## Salidas

| Salida | Idioma |
| --- | --- |
| `docs/img/demo.gif` | español |
| `docs/img/demo-en.gif` | inglés |
| `docs/img/readme-chat.png` | español |
| `docs/img/readme-chat-en.png` | inglés |
| `docs/img/caso-error.png`, `caso-traduccion.png`, `caso-grafico.png` | español |
| `docs/img/caso-error-en.png`, `caso-traduccion-en.png`, `caso-grafico-en.png` | inglés |
| `docs/img/social-preview.png` | inglés (por defecto) |
| `target/ui/social-preview-es.png` | español |
| `docs/img/ajustes-modelo-vision-es-144dpi.png`, `ajustes-busqueda-es-144dpi.png`, `menu-resaltado-es-144dpi.png` | español |
| `docs/img/ajustes-modelo-vision-en-144dpi.png`, `ajustes-busqueda-en-144dpi.png`, `menu-resaltado-en-144dpi.png` | inglés |

Los fotogramas intermedios quedan en `target/ui/demo/` (español) y
`target/ui/demo-en/` (inglés); los clave, con nombres
`demo-1-escritorio` a `demo-6-final` (con sufijo `-en` en inglés).

## Un solo idioma

```powershell
python tools\demo.py --lang=es
python tools\demo.py --lang=en
python tools\demo.py --lang=es --sin-generar
```

`--sin-generar` salta los tests y solo monta el GIF desde los
fotogramas ya generados en `target/ui/`.

## Cuando la interfaz cambie

Repetir `python tools\demo.py --todo` basta: las capturas se toman de
la ventana real, así que Ajustes, el menú y los botones saldrán en el
idioma correspondiente sin tocar el script ni las tablas de textos.
Cada README solo enlaza imágenes con el sufijo de su idioma, y todas
usan datos ficticios (modelo ficticio configurado, sin endpoint ni
datos personales).
