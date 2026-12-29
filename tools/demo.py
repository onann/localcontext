#!/usr/bin/env python3
"""Genera todas las imágenes de demo y README en los dos idiomas.

Comando único (documentado en docs/IMAGENES.md):

    python tools\\demo.py --todo

Regenera, para `es` y para `en`: fotogramas de escritorio y de chat,
portada, galería de casos de uso y social preview, y luego monta el
`demo.gif` de cada idioma (`docs/img/demo.gif` y
`docs/img/demo-en.gif`, 1000x680 a 10 fps) con 6 fotogramas clave en
`target/ui/`. Las capturas de Ajustes y de la bandeja las generan dos
tests que recorren los tres idiomas una sola vez; `demo.py` copia a
`docs/img` las de 144 dpi de `es` y `en` con sufijo de idioma, para
que cada README solo use imágenes de su idioma. El `ui_language` de
las configuraciones ficticias es el del idioma que se está generando
(`es` o `en`), no el del sistema. Los fotogramas se dibujan con el
código real de la app, sin ventanas visibles ni red. El chat va a 520 px de ancho, centrado
verticalmente sobre el escritorio limpio de tras soltar (`desk-5`):
todo el chat dentro del lienzo y con margen, y por encima de la barra
de tareas para que se vea el icono de la bandeja. El GIF se codifica
con paleta en dos pasadas (palettegen y paletteuse); la duración total
se calcula de la línea de tiempo, sin un `-t` fijo. Sin dependencias
de Python más allá de la biblioteca estándar.

También: `--lang es|en` genera un solo idioma y `--sin-generar` salta
los tests `#[ignore]` y solo monta el GIF desde `target/ui/`.
"""
import os
import shutil
import struct
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CANVAS_W, CANVAS_H = 1000, 680
CHAT_W, CHAT_X = 520, 1000 - 520 - 24
# Pruebas `#[ignore]` en orden: la social preview reutiliza la portada
# ya generada y la galería escribe directamente en docs/img.
GENERATION_TESTS = (
    "overlay::tests::demo_desktop_frames",
    "chat::tests::demo_chat_frames",
    "chat::tests::readme_chat_screenshot",
    "chat::tests::gallery_screenshots",
    "chat::tests::social_preview",
)
# Una sola vez: recorren los tres idiomas (es/en/gl) y dejan las
# capturas en target/ui/<idioma>/.
UI_TESTS = (
    "settings::tests::settings_screenshots",
    "menu::tests::menu_screenshots",
)
# Capturas de 144 dpi que usan los README, por base: se copian a
# docs/img con el sufijo del idioma.
UI_IMAGES = ("ajustes-modelo-vision", "ajustes-busqueda", "menu-resaltado")


def generate_ui():
    """Capturas de Ajustes y bandeja en los tres idiomas (una vez)."""
    for test in UI_TESTS:
        run(["cargo", "test", "--", "--ignored", "--exact", test])
    for lang in ("es", "en"):
        for base in UI_IMAGES:
            src = ROOT / "target" / "ui" / lang / f"{base}-144dpi.png"
            shutil.copyfile(src, ROOT / "docs" / "img" / f"{base}-{lang}-144dpi.png")


def run(cmd, env=None):
    print("+", " ".join(str(c) for c in cmd))
    subprocess.run(cmd, check=True, cwd=ROOT, env=env)


def png_size(path):
    with open(path, "rb") as f:
        return struct.unpack(">II", f.read(24)[16:24])


def generate(lang, skip=False):
    """Genera todo el material de un idioma y monta su demo.gif."""
    demo_dir = ROOT / "target" / "ui" / (f"demo-{lang}" if lang != "es" else "demo")
    out = ROOT / "docs" / "img" / ("demo.gif" if lang == "es" else "demo-en.gif")
    if not skip:
        env = dict(os.environ, LC_DEMO_LANG=lang)
        for test in GENERATION_TESTS:
            run(["cargo", "test", "--", "--ignored", "--exact", test], env=env)
        # La portada va a docs/img con el sufijo del idioma; el test la
        # deja en target/ui/.
        if lang == "es":
            shutil.copyfile(demo_dir.parent / "readme-chat.png",
                            ROOT / "docs" / "img" / "readme-chat.png")
        else:
            shutil.copyfile(demo_dir.parent / "readme-chat-en.png",
                            ROOT / "docs" / "img" / "readme-chat-en.png")
    comps = [composite_chat(demo_dir, i) for i in range(8)]
    # (archivo, duración en segundos). Seis estados de escritorio: ~1 s
    # normal, oscurecido y arrastre crecientes, y tras soltar sin velo.
    # Luego los ocho estados del chat; la última pausa es >= 2,5 s.
    timeline = [
        ("desk-0.png", 1.0), ("desk-1.png", 0.7), ("desk-2.png", 0.5),
        ("desk-3.png", 0.5), ("desk-4.png", 0.7), ("desk-5.png", 0.5),
    ] + [(f"comp-{i}.png", d) for i, d in enumerate(
        [1.0, 0.9, 0.9, 0.9, 1.2, 0.8, 0.9, 2.8])]
    total = sum(d for _, d in timeline)
    # Lista expandida a pasos de 0,1 s: el demuxer concat con duraciones
    # largas fusionaba fotogramas idénticos al pasar por un filtro. La
    # paleta en una sola pasada (split + palettegen) perdía los primeros
    # fotogramas, así que se generan en dos: primero la paleta, luego la
    # codificación con la paleta en bucle y salida limitada a la duración
    # calculada de la línea de tiempo.
    listing = demo_dir / "lista.txt"
    with open(listing, "w", encoding="utf-8") as f:
        for name, seconds in timeline:
            for _ in range(round(seconds * 10)):
                f.write(f"file '{name}'\nduration 0.1\n")
        f.write(f"file '{timeline[-1][0]}'\n")
    palette = demo_dir / "paleta.png"
    run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
         "-f", "concat", "-safe", "0", "-i", str(listing),
         "-vf", f"fps=10,scale={CANVAS_W}:{CANVAS_H},palettegen=stats_mode=diff:max_colors=256",
         str(palette)])
    out.parent.mkdir(parents=True, exist_ok=True)
    run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
         "-f", "concat", "-safe", "0", "-i", str(listing),
         "-loop", "1", "-i", str(palette),
         "-filter_complex",
         f"[0:v]fps=10,scale={CANVAS_W}:{CANVAS_H}[v];[v][1:v]paletteuse=dither=bayer:bayer_scale=5",
         "-t", str(total), "-loop", "0", str(out)])
    # Seis fotogramas clave, en target/ui/ para revisarlos sin el GIF.
    suffix = "" if lang == "es" else f"-{lang}"
    keyframes = [
        (demo_dir / "desk-0.png", ROOT / "target" / "ui" / f"demo-1-escritorio{suffix}.png"),
        (demo_dir / "desk-1.png", ROOT / "target" / "ui" / f"demo-2-oscurecido{suffix}.png"),
        (demo_dir / "desk-3.png", ROOT / "target" / "ui" / f"demo-3-arrastre{suffix}.png"),
        (comps[0], ROOT / "target" / "ui" / f"demo-4-chat{suffix}.png"),
        (comps[3], ROOT / "target" / "ui" / f"demo-5-respuesta-parcial{suffix}.png"),
        (comps[7], ROOT / "target" / "ui" / f"demo-6-final{suffix}.png"),
    ]
    for src, dst in keyframes:
        shutil.copyfile(src, dst)
    print(f"GIF: {out} ({total:.1f} s, {out.stat().st_size / 1024:.0f} KiB)")
    subprocess.run(["ffprobe", "-v", "error", "-count_frames",
                    "-select_streams", "v:0",
                    "-show_entries", "stream=nb_read_frames,width,height,duration",
                    "-of", "default=noprint_wrappers=1", str(out)], cwd=ROOT)


def composite_chat(demo_dir, index):
    # Tras soltar, velo y selección desaparecen: el chat se abre sobre el
    # escritorio limpio (desk-5), no sobre el estado oscurecido.
    base = demo_dir / "desk-5.png"
    chat = demo_dir / f"chat-{index}.png"
    out = demo_dir / f"comp-{index}.png"
    cw, ch = png_size(chat)
    h = round(ch * CHAT_W / cw)
    y = (CANVAS_H - h) // 2
    # El rectángulo del chat cabe entero en el lienzo, con margen, y
    # queda por encima de la barra de tareas (CANVAS_H - 40) para que
    # se vea el icono de la bandeja.
    assert CHAT_X >= 20 and CHAT_X + CHAT_W <= CANVAS_W - 20, (CHAT_X, CHAT_W)
    assert y >= 20 and y + h <= CANVAS_H - 20, (y, h)
    assert y + h <= CANVAS_H - 40, f"el chat tapa la barra de tareas: y+h={y + h}"
    vf = (
        f"[1:v]scale={CHAT_W}:{h}[chat];"
        f"[0:v][chat]overlay={CHAT_X}:{y}[with];"
        f"[with]drawbox=x={CHAT_X}:y={y}:w={CHAT_W}:h={h}:color=0x3a3f44:t=2"
    )
    run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
         "-i", str(base), "-i", str(chat),
         "-filter_complex", vf, str(out)])
    return out


def main():
    if "--todo" in sys.argv:
        generate_ui()
        for lang in ("es", "en"):
            generate(lang)
        return
    lang = "en" if "--lang=en" in sys.argv else "es"
    if "--sin-generar" not in sys.argv:
        generate_ui()
    generate(lang, skip="--sin-generar" in sys.argv)


if __name__ == "__main__":
    main()
