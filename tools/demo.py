#!/usr/bin/env python3
"""Genera docs/img/demo.gif (1000x563, 10 fps) y 6 fotogramas clave en
target/ui/: inicio, oscurecido, arrastre a medias, chat recién abierto,
respuesta a medias y final.

Los fotogramas se dibujan con el código real de la app, sin ventanas
visibles ni red: el escritorio con el overlay (paint_bands) y el chat con
open() del RichEdit. Después ffmpeg los monta: el chat escalado a 520 px
de ancho sobre el escritorio limpio de tras soltar (desk-5), y el GIF se
codifica con paleta en dos pasadas (palettegen y paletteuse). La duración
total se calcula de la línea de tiempo, sin un `-t` fijo. Sin dependencias
de Python más allá de la biblioteca estándar.
"""
import os
import shutil
import struct
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Idioma de la demostración: `--lang es|en` (por defecto es). Solo cambia
# el texto ficticio; las etiquetas de la app salen de la interfaz real.
LANG = "en" if "--lang=en" in sys.argv else "es"
DEMO = ROOT / "target" / "ui" / (f"demo-{LANG}" if LANG != "es" else "demo")
OUT = ROOT / "docs" / "img" / "demo.gif" if LANG == "es" else ROOT / "target" / "ui" / "demo-en.gif"
CHAT_W, CHAT_X, CHAT_Y = 520, 1000 - 520 - 24, 0


def run(cmd):
    print("+", " ".join(str(c) for c in cmd))
    subprocess.run(cmd, check=True, cwd=ROOT)


def png_size(path):
    with open(path, "rb") as f:
        return struct.unpack(">II", f.read(24)[16:24])


def composite_chat(index):
    # Tras soltar, velo y selección desaparecen: el chat se abre sobre el
    # escritorio limpio (desk-5), no sobre el estado oscurecido.
    base = DEMO / "desk-5.png"
    chat = DEMO / f"chat-{index}.png"
    out = DEMO / f"comp-{index}.png"
    cw, ch = png_size(chat)
    h = round(ch * CHAT_W / cw)
    vf = (
        f"[1:v]scale={CHAT_W}:{h}[chat];"
        f"[0:v][chat]overlay={CHAT_X}:{CHAT_Y}[with];"
        f"[with]drawbox=x={CHAT_X}:y={CHAT_Y}:w={CHAT_W}:h={h}:color=0x3a3f44:t=2"
    )
    run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
         "-i", str(base), "-i", str(chat),
         "-filter_complex", vf, str(out)])
    return out


def main():
    skip = "--sin-generar" in sys.argv
    if not skip:
        env = dict(os.environ, LC_DEMO_LANG=LANG)
        for test in ("overlay::tests::demo_desktop_frames",
                     "chat::tests::demo_chat_frames"):
            print(f"+ cargo test -- --ignored --exact {test}")
            subprocess.run(["cargo", "test", "--", "--ignored", "--exact", test],
                           check=True, cwd=ROOT, env=env)
    comps = [composite_chat(i) for i in range(8)]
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
    listing = DEMO / "lista.txt"
    with open(listing, "w", encoding="utf-8") as f:
        for name, seconds in timeline:
            for _ in range(round(seconds * 10)):
                f.write(f"file '{name}'\nduration 0.1\n")
        f.write(f"file '{timeline[-1][0]}'\n")
    palette = DEMO / "paleta.png"
    run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
         "-f", "concat", "-safe", "0", "-i", str(listing),
         "-vf", "fps=10,scale=1000:563,palettegen=stats_mode=diff:max_colors=256",
         str(palette)])
    OUT.parent.mkdir(parents=True, exist_ok=True)
    run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
         "-f", "concat", "-safe", "0", "-i", str(listing),
         "-loop", "1", "-i", str(palette),
         "-filter_complex", "[0:v]fps=10,scale=1000:563[v];[v][1:v]paletteuse=dither=bayer:bayer_scale=5",
         "-t", str(total), "-loop", "0", str(OUT)])
    # Seis fotogramas clave, en target/ui/ para revisarlos sin el GIF.
    suffix = "" if LANG == "es" else f"-{LANG}"
    keyframes = [
        (DEMO / "desk-0.png", ROOT / "target" / "ui" / f"demo-1-escritorio{suffix}.png"),
        (DEMO / "desk-1.png", ROOT / "target" / "ui" / f"demo-2-oscurecido{suffix}.png"),
        (DEMO / "desk-3.png", ROOT / "target" / "ui" / f"demo-3-arrastre{suffix}.png"),
        (comps[0], ROOT / "target" / "ui" / f"demo-4-chat{suffix}.png"),
        (comps[3], ROOT / "target" / "ui" / f"demo-5-respuesta-parcial{suffix}.png"),
        (comps[7], ROOT / "target" / "ui" / f"demo-6-final{suffix}.png"),
    ]
    for src, dst in keyframes:
        shutil.copyfile(src, dst)
    print(f"GIF: {OUT} ({total:.1f} s, {OUT.stat().st_size / 1024:.0f} KiB)")
    subprocess.run(["ffprobe", "-v", "error", "-count_frames",
                    "-select_streams", "v:0",
                    "-show_entries", "stream=nb_read_frames,width,height,duration",
                    "-of", "default=noprint_wrappers=1", str(OUT)], cwd=ROOT)


if __name__ == "__main__":
    main()
