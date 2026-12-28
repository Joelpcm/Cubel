#!/usr/bin/env python3
"""Draws the Cubel icon (a cube that is also a server rack) and exports every size.

    python3 assets/generate_icon.py        # needs rsvg-convert (librsvg2-bin)

Original artwork, plain geometry: no Minecraft textures or assets.
"""
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
STATIC = ROOT / "web/cubel/static"
PANEL = ROOT / "web/panel/static"
DOCS = ROOT / "docs/cubel/public"

S = 512
CX = 256
W = 202          # half width of the cube
H = W * 0.5774   # 30 degree isometric slope
TOP = 27
E = 225          # vertical edge
A = (CX, TOP)                    # back corner
B = (CX + W, TOP + H)            # right
C = (CX, TOP + 2 * H)            # front, upper
D = (CX - W, TOP + H)            # left


def pt(p):
    return f"{p[0]:.1f},{p[1]:.1f}"


def poly(points, fill, stroke=None, width=0):
    s = f' stroke="{stroke}" stroke-width="{width}" stroke-linejoin="round"' if stroke else ""
    return f'<polygon points="{" ".join(pt(p) for p in points)}" fill="{fill}"{s}/>'


def left(u, v):
    """Point of the left face: u from the outer edge to the front edge, v downwards (0..1)."""
    return (D[0] + (C[0] - D[0]) * u, D[1] + (C[1] - D[1]) * u + E * v)


def slot(v0, v1, u0=0.14, u1=0.86):
    return [left(u0, v0), left(u1, v0), left(u1, v1), left(u0, v1)]


def svg(small):
    down = lambda p: (p[0], p[1] + E)
    ink = "#2b1210"
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {S} {S}" width="{S}" height="{S}">', "<title>Cubel</title>"]
    out.append(poly([A, B, down(B), down(C), down(D), D], ink, ink, 34))
    out.append(poly([A, B, C, D], "#ffc44d"))
    out.append(poly([D, C, down(C), down(D)], "#f07f3a"))
    out.append(poly([C, B, down(B), down(C)], "#b9442c"))
    if small:
        # Two thick slots survive at 16 px; three thin ones do not.
        rows = [(0.17, 0.42), (0.58, 0.83)]
    else:
        out.append(poly([(CX, TOP + 34), (CX + W - 59, TOP + H), (CX, TOP + 2 * H - 34), (CX - W + 59, TOP + H)], "#ffd980"))
        rows = [(0.12, 0.31), (0.405, 0.595), (0.69, 0.88)]
    for i, (a, b) in enumerate(rows):
        out.append(poly(slot(a, b), ink, ink, 6))
        light = "#6ff0b8" if small or i < 2 else "#ffc44d"
        pad = 0.055 if not small else 0.05
        out.append(poly(slot(a + pad, b - pad, 0.66 if not small else 0.56, 0.80), light))
    return "\n".join(out + ["</svg>", ""])


def export(src, size, dst):
    subprocess.run(["rsvg-convert", "-w", str(size), "-h", str(size), str(src), "-o", str(dst)], check=True)


def app_icon(big, size, share, back, dst):
    """The cube centred on a plain square: phones cut the corners of these."""
    inner = size * share
    off = (size - inner) / 2
    body = big.read_text().replace("<svg ", f'<svg x="{off}" y="{off}" ', 1)
    body = body.replace(f'width="{S}" height="{S}"', f'width="{inner}" height="{inner}"', 1)
    whole = f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}"><rect width="100%" height="100%" fill="{back}"/>{body}</svg>'
    subprocess.run(["rsvg-convert", "-o", str(dst)], input=whole.encode(), check=True)


def panel(big, small):
    (PANEL / "favicon.svg").write_text(svg(True))
    for size in (16, 32):
        export(small, size, PANEL / f"favicon-{size}.png")
    export(big, 64, PANEL / "favicon-64.png")
    for size in (192, 512):
        export(big, size, PANEL / f"icon-{size}.png")
        app_icon(big, size, 0.62, "#171412", PANEL / f"icon-maskable-{size}.png")
    app_icon(big, 256, 0.78, "#171412", PANEL / "apple-touch-icon.png")


def main():
    big, small = ROOT / "assets/cubel.svg", ROOT / "assets/cubel-small.svg"
    big.write_text(svg(False))
    small.write_text(svg(True))
    if PANEL.exists():
        panel(big, small)
    if not STATIC.exists():
        return
    (STATIC / "icon.svg").write_text(svg(False))
    for size in (16, 20, 24, 32):
        export(small, size, STATIC / f"icon_{size}x{size}.png")
    for size in (64, 128, 256, 512):
        export(big, size, STATIC / f"icon_{size}x{size}.png")
    export(small, 32, STATIC / "favicon.png")
    export(small, 32, DOCS / "favicon.png")
    export(big, 512, DOCS / "logo.png")


if __name__ == "__main__":
    main()
