#!/usr/bin/env python3
"""Test için model işçisi taklidi: aynı protokolü konuşur, gerçek model yerine karoya ince
bantlı sahte doku ekler. Yalnızca Rust tarafındaki akışı (süreç yönetimi, karolar,
birleştirme, durdurma) hızlıca sınamak içindir; uygulamaya girmez."""
import argparse, json, os, sys, time
import numpy as np
from PIL import Image, ImageFilter

def emit(**kw):
    sys.stdout.write(json.dumps(kw) + "\n"); sys.stdout.flush()

ap = argparse.ArgumentParser(); ap.add_argument("worker", nargs="?"); ap.add_argument("--model", required=True)
ap.add_argument("-u", action="store_true"); a = ap.parse_args()
emit(event="loading", model=a.model, protocol=1)
time.sleep(0.3)
emit(event="ready", seconds=0.3)
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    job = json.loads(line)
    if job.get("cmd") == "quit": break
    try:
        steps = max(1, int(int(job["steps"]) * float(job["strength"])))
        emit(event="step", id=job["id"], step=0, total=steps, phase="start")
        im = Image.open(job["image"]).convert("RGB")
        assert im.size == (job["width"], job["height"]), f"boyut {im.size} != {(job['width'], job['height'])}"
        x = np.asarray(im).astype(np.float32) / 255.0
        rng = np.random.default_rng(int(job["seed"]))
        n = rng.normal(0, 1, x.shape[:2]).astype(np.float32)
        n = np.asarray(Image.fromarray(((n * 40) + 128).clip(0, 255).astype(np.uint8)).filter(ImageFilter.GaussianBlur(0.9))).astype(np.float32) / 255 - 0.5
        for s in range(steps):
            time.sleep(float(os.environ.get("VERITE_FAKE_SLEEP", job.get("sleep", 0.15))))
            emit(event="step", id=job["id"], step=s + 1, total=steps, phase="denoise")
        # Kayıttan oynatma: daha önce gerçek modelle üretilmiş karo çıktıları varsa onlar döndürülür.
        replay = os.environ.get("VERITE_FAKE_REPLAY_DIR")
        rp = os.path.join(replay, f"tile_out_{int(job['id']) - 1}.png") if replay else None
        if rp and os.path.exists(rp) and Image.open(rp).size == im.size:
            Image.open(rp).convert("RGB").save(job["out"])
            emit(event="step", id=job["id"], step=steps, total=steps, phase="complete")
            emit(event="done", id=job["id"], out=job["out"], seconds=0.1)
            continue
        # hafif yumuşat + doku ekle + çok az renk kaydır (model davranışına benzer)
        base = np.asarray(im.filter(ImageFilter.GaussianBlur(1.2))).astype(np.float32) / 255.0
        y = base * 0.985 + 0.01 + n[..., None] * 0.22 * (0.35 + base.mean(-1, keepdims=True))
        Image.fromarray((y.clip(0, 1) * 255 + 0.5).astype(np.uint8)).save(job["out"])
        emit(event="step", id=job["id"], step=steps, total=steps, phase="complete")
        emit(event="done", id=job["id"], out=job["out"], seconds=0.1)
    except Exception as e:
        emit(event="error", id=job.get("id"), message=f"{type(e).__name__}: {e}")
emit(event="bye")
