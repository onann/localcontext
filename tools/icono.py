#!/usr/bin/env python3
"""Genera `assets/icon.ico` a partir del diseño del logo, sin leer el SVG.

El logo se dibuja en un lienzo de 64x64: fondo con esquinas redondeadas y
degradado diagonal de #4f7cff a #2f45ee, una L blanca y un guion #a9c4ff.
Cada píxel de salida se calcula por supermuestreo (8x8 muestras) y el
color final promedia solo las muestras cubiertas, para que el borde no se
oscurezca por el alfa premultiplicado. Cada tamaño usa coordenadas
enteras propias en vez de escalar el diseño de 64, salvo el de 256 px,
que es el diseño de 64 multiplicado por 4 y sí lleva las esquinas
exteriores de la L y del guion con radio 1 (4 px en ese tamaño).

El ICO resultante tiene 6 entradas (16, 20, 24, 32, 48 y 256 px), cada
una como PNG RGBA de 8 bits sin entrelazar. Solo biblioteca estándar.
"""
import struct
import zlib
from pathlib import Path

# Muestras por eje por píxel de salida (supermuestreo 8x8).
SUPER = 8

# Degradado del fondo: arriba a la izquierda y abajo a la derecha.
INICIO = (0x4F, 0x7C, 0xFF)  # #4f7cff
FIN = (0x2F, 0x45, 0xEE)  # #2f45ee
BLANCO = (0xFF, 0xFF, 0xFF)
GUION = (0xA9, 0xC4, 0xFF)  # #a9c4ff

# Por tamaño: (x0, x1, y0, y1, t, dx). La caja (x0, x1, y0, y1) es la de
# la L; t es su grosor; el guion va de dx a x1 y de y0 a y0 + t.
TAMANOS = (
    (16, (4, 12, 3, 13, 3, 8)),
    (20, (5, 15, 4, 16, 3, 9)),
    (24, (6, 18, 5, 19, 4, 12)),
    (32, (8, 24, 6, 26, 5, 15)),
    (48, (12, 36, 10, 38, 8, 23)),
    # Diseño de 64 multiplicado por 4: x0=16*4, x1=48*4, y0=13*4,
    # y1=51*4, t=10*4, dx=30*4.
    (256, (64, 192, 52, 204, 40, 120)),
)


def _redondear(num, den):
    """Redondeo al entero más cercano (mitad hacia arriba) de num/den."""
    return (2 * num + den) // (2 * den)


def _dentro_redondeado(cx, cy, x0, y0, x1, y1, radio):
    """Si el punto (cx, cy) está dentro de un rectángulo con esquinas redondeadas."""
    if not (x0 <= cx < x1 and y0 <= cy < y1):
        return False
    if radio <= 0:
        return True
    # Solo las esquinas exteriores importan: el punto solo puede caer
    # fuera del círculo en uno de los cuatro cuadrados de esquina.
    if cx < x0 + radio and cy < y0 + radio:
        centro_x, centro_y = x0 + radio, y0 + radio
    elif cx >= x1 - radio and cy < y0 + radio:
        centro_x, centro_y = x1 - radio, y0 + radio
    elif cx >= x1 - radio and cy >= y1 - radio:
        centro_x, centro_y = x1 - radio, y1 - radio
    elif cx < x0 + radio and cy >= y1 - radio:
        centro_x, centro_y = x0 + radio, y1 - radio
    else:
        return True
    dx = cx - centro_x
    dy = cy - centro_y
    return dx * dx + dy * dy <= radio * radio


def _color_fondo(cx, cy, lado):
    """Color del degradado diagonal en la posición continua (cx, cy)."""
    t = (cx + cy) / (2 * lado)
    return tuple(
        int(a + (b - a) * t + 0.5) for a, b in zip(INICIO, FIN)
    )


def _render_png(lado, especificacion):
    """Dibuja un tamaño y devuelve sus bytes PNG RGBA de 8 bits."""
    x0, x1, y0, y1, t, dx = especificacion
    radio_fondo = lado * 14 / 64
    # Radio de las esquinas exteriores de la L y del guion: solo en el
    # tamaño 256 (radio 1 del diseño de 64, multiplicado por 4).
    radio_forma = lado / 64 if lado == 256 else 0
    total = SUPER * SUPER

    crudo = bytearray()
    for py in range(lado):
        fila = bytearray()
        for px in range(lado):
            suma_r = suma_g = suma_b = 0
            cubiertas = 0
            for sy in range(SUPER):
                cy = py + (sy + 0.5) / SUPER
                for sx in range(SUPER):
                    cx = px + (sx + 0.5) / SUPER
                    # L: palo vertical más pie horizontal. La unión de
                    # dos rectángulos redondeados redondea solo las
                    # esquinas exteriores: las que quedan dentro de la
                    # otra pieza quedan cubiertas de todos modos.
                    if _dentro_redondeado(cx, cy, x0, y0, x0 + t, y1, radio_forma) or _dentro_redondeado(
                        cx, cy, x0, y1 - t, x1, y1, radio_forma
                    ):
                        color = BLANCO
                    elif _dentro_redondeado(cx, cy, dx, y0, x1, y0 + t, radio_forma):
                        color = GUION
                    elif _dentro_redondeado(cx, cy, 0, 0, lado, lado, radio_fondo):
                        color = _color_fondo(cx, cy, lado)
                    else:
                        continue
                    suma_r += color[0]
                    suma_g += color[1]
                    suma_b += color[2]
                    cubiertas += 1
            if cubiertas == 0:
                fila += b"\x00\x00\x00\x00"
            else:
                fila += bytes(
                    (
                        _redondear(suma_r, cubiertas),
                        _redondear(suma_g, cubiertas),
                        _redondear(suma_b, cubiertas),
                        _redondear(cubiertas * 255, total),
                    )
                )
        crudo += b"\x00" + bytes(fila)

    return _png_rgb(crudo, lado)


def _parte_png(etiqueta, datos):
    """Una parte PNG: longitud, etiqueta, datos y CRC32."""
    return (
        struct.pack(">I", len(datos))
        + etiqueta
        + datos
        + struct.pack(">I", zlib.crc32(etiqueta + datos) & 0xFFFFFFFF)
    )


def _png_rgb(crudo, lado):
    """Envuelve los datos de filas (con byte de filtro 0) en un PNG."""
    cabecera = struct.pack(">IIBBBBB", lado, lado, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + _parte_png(b"IHDR", cabecera)
        + _parte_png(b"IDAT", zlib.compress(bytes(crudo), 9))
        + _parte_png(b"IEND", b"")
    )


def _construir_ico():
    """Construye el ICO con las 6 entradas en orden y devuelve sus bytes."""
    imagenes = [_render_png(lado, espec) for lado, espec in TAMANOS]
    desplazamiento = 6 + 16 * len(imagenes)
    cabecera = struct.pack("<HHH", 0, 1, len(imagenes))
    entradas = bytearray()
    for (lado, _), png in zip(TAMANOS, imagenes):
        entradas += struct.pack(
            "<BBBBHHII",
            lado % 256,  # 256 se codifica como 0 en el directorio
            lado % 256,
            0,
            0,
            1,
            32,
            len(png),
            desplazamiento,
        )
        desplazamiento += len(png)
    return cabecera + bytes(entradas) + b"".join(imagenes)


def main():
    destino = Path(__file__).resolve().parent.parent / "assets" / "icon.ico"
    destino.parent.mkdir(parents=True, exist_ok=True)
    destino.write_bytes(_construir_ico())
    print(f"Icono generado: {destino}")


if __name__ == "__main__":
    main()
