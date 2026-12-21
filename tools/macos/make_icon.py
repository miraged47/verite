#!/usr/bin/env python3
"""Verite uygulama simgesi: solda pürüzsüz (işlenmemiş AI), sağda grenli (ham) yarım daire."""
import sys
import numpy as np
from PIL import Image, ImageDraw, ImageFilter

S = 1024
rng = np.random.default_rng(7)

def squircle_mask(size, box, radius):
    m = Image.new("L", (size * 2, size * 2), 0)
    d = ImageDraw.Draw(m)
    d.rounded_rectangle([box[0] * 2, box[1] * 2, box[2] * 2, box[3] * 2], radius=radius * 2, fill=255)
    return m.resize((size, size), Image.LANCZOS)

# zemin
yy, xx = np.mgrid[0:S, 0:S].astype(np.float32) / S
bg = np.zeros((S, S, 3), np.float32)
base = np.array([0.105, 0.10, 0.098])
bg[:] = base + (0.5 - yy)[..., None] * 0.05
# daire
cx, cy, r = 0.5, 0.5, 0.265
dist = np.sqrt((xx - cx) ** 2 + (yy - cy) ** 2)
circle = np.clip((r - dist) * S / 1.5, 0, 1)
# sol yarı: pürüzsüz, parlak, doygun (AI görünümü); sağ yarı: düz ton + gren (ham)
light = np.clip(1.15 - 1.6 * np.sqrt((xx - 0.40) ** 2 + (yy - 0.38) ** 2), 0, 1.2)
left = np.stack([0.97 * light, 0.66 * light, 0.42 * light], -1)
grain = rng.normal(0, 1, (S, S)).astype(np.float32)
grain = np.asarray(Image.fromarray(((grain * 40) + 128).clip(0, 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(1.6))).astype(np.float32) / 255 - 0.5
flat = 0.60 + 0.10 * (0.5 - yy) + grain * 0.55
right = np.stack([flat * 0.93, flat * 0.80, flat * 0.68], -1)
half = np.clip((xx - 0.5) * S / 1.5 + 0.5, 0, 1)[..., None]
disc = left * (1 - half) + right * half
img = bg * (1 - circle[..., None]) + disc * circle[..., None]
# bölme çizgisi
line = np.clip(1 - np.abs(xx - 0.5) * S / 5.0, 0, 1) * (np.abs(yy - 0.5) < 0.33)
img = img * (1 - line[..., None]) + np.array([0.98, 0.96, 0.92]) * line[..., None]
im = Image.fromarray((img.clip(0, 1) * 255).astype(np.uint8), "RGB").convert("RGBA")
# tutamaç
d = ImageDraw.Draw(im)
d.ellipse([S * 0.5 - 30, S * 0.5 - 30, S * 0.5 + 30, S * 0.5 + 30], fill=(250, 246, 238, 255))
d.ellipse([S * 0.5 - 11, S * 0.5 - 11, S * 0.5 + 11, S * 0.5 + 11], fill=(232, 168, 92, 255))
# macOS simge kalıbı: 1024 tuvalde 824'lük yuvarlatılmış kare
mask = squircle_mask(S, (100, 100, 924, 924), 185)
out = Image.new("RGBA", (S, S), (0, 0, 0, 0))
out.paste(im, (0, 0), mask)
out.save(sys.argv[1] + ".png")
out.save(sys.argv[1] + ".icns", format="ICNS", sizes=[(16, 16), (32, 32), (64, 64), (128, 128), (256, 256), (512, 512), (1024, 1024)])
print("simge yazıldı")
