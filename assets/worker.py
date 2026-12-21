#!/usr/bin/env python3
"""Verite model işçisi.

Z-Image Turbo'yu (mlx-gen) bir kez yükler, sonra standart girdiden satır satır gelen JSON
işlerini çalıştırır ve standart çıktıya JSON olayları yazar. Böylece her karo için model
yeniden yüklenmez. Modelin kurulumu `mlxgen generate` komutunun yaptığının aynısıdır;
argümanlar mlx-gen'in kendi ayrıştırıcısından geçirilir.

Girdi satırı:
  {"cmd":"gen","id":1,"image":"/yol/karo.png","out":"/yol/sonuc.png","prompt":"...",
   "width":1024,"height":1024,"steps":20,"strength":0.175,"seed":7}
  {"cmd":"quit"}
Çıktı satırı:
  {"event":"loading"} · {"event":"ready"} · {"event":"step","id":1,"step":1,"total":3}
  {"event":"done","id":1,"out":"...","seconds":12.3} · {"event":"error","id":1,"message":"..."}
  {"event":"fatal","message":"..."}
"""
import argparse
import json
import os
import sys
import threading
import time
import traceback

PROTOCOL = 1


def emit(**kw):
    sys.stdout.write(json.dumps(kw, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def log(msg):
    sys.stderr.write(str(msg) + "\n")
    sys.stderr.flush()


# MLX keeps freed buffers in a cache that by default may grow as large as its memory limit,
# which is most of the machine. A small cache keeps the process near the size of the weights.
CACHE_LIMIT_BYTES = 1024**3


def limit_cache():
    """Caps MLX's buffer cache. Must run before the model loads."""
    try:
        import mlx.core as mx

        mx.set_cache_limit(CACHE_LIMIT_BYTES)
        mx.clear_cache()
        mx.reset_peak_memory()
        return True
    except Exception as exc:  # noqa: BLE001 - bellek ayarı işi asla durdurmamalı
        log(f"cache limit not applied: {exc}")
        return False


def release_cache():
    """Returns unused buffers to the system; reports (active, peak) memory in MB."""
    try:
        import mlx.core as mx

        peak = int(mx.get_peak_memory() // (1024 * 1024))
        mx.clear_cache()
        mx.reset_peak_memory()
        active = int(mx.get_active_memory() // (1024 * 1024))
        return active, peak
    except Exception:  # noqa: BLE001
        return None, None


def load_model(a):
    from mflux.callbacks.callback_manager import CallbackManager
    from mflux.cli.parser.parsers import CommandLineParser
    from mflux.models.common.config import ModelConfig
    from mflux.models.z_image.latent_creator import ZImageLatentCreator
    from mflux.models.z_image.variants.z_image import ZImage

    # mlxgen'in Z-Image Turbo komutuyla aynı ayrıştırıcı: model yolu, LoRA ve bellek
    # seçenekleri orada nasıl çözülüyorsa burada da öyle çözülür.
    parser = CommandLineParser(description="verite worker")
    parser.add_general_arguments()
    parser.add_model_arguments(require_model_arg=False)
    parser.add_lora_arguments()
    parser.add_image_generator_arguments(supports_metadata_config=True, supports_dimension_scale_factor=True)
    parser.add_image_to_image_arguments(required=False)
    parser.add_resize_mode_argument()
    parser.add_output_arguments()
    argv = ["--model", a.model, "--prompt", "x", "--no-progress"]
    if a.low_ram:
        argv.append("--low-ram")
    if a.lora:
        argv += ["--lora-paths", *a.lora]
        argv += ["--lora-scales", *[str(s) for s in (a.lora_scale or [1.0] * len(a.lora))]]
    # mlx-gen'in ayrıştırıcısı argümanları yalnızca sys.argv'den okur.
    saved_argv = sys.argv
    try:
        sys.argv = ["verite-worker", *argv]
        args = parser.parse_args()
    finally:
        sys.argv = saved_argv

    model_config = ModelConfig.from_name(args.model or "z-image-turbo", base_model=args.base_model)
    CallbackManager.apply_runtime_memory_options(args)
    model = ZImage(
        model_config=model_config,
        quantize=args.quantize,
        model_path=args.model_path,
        lora_paths=args.lora_paths,
        lora_scales=args.lora_scales,
    )
    CallbackManager.register_callbacks(args=args, model=model, latent_creator=ZImageLatentCreator)
    return model


def run_job(model, job):
    jid = job.get("id")
    t0 = time.time()

    def on_progress(ev):
        try:
            phase = getattr(ev, "phase", "")
            step = int(getattr(ev, "step", 0) or 0)
            total = int(getattr(ev, "total_steps", 0) or 0)
            if total > 0:
                emit(event="step", id=jid, step=step, total=total, phase=phase)
        except Exception:  # ilerleme bildirimi işi asla bozmamalı
            pass

    unsubscribe = None
    callbacks = getattr(model, "callbacks", None)
    if callbacks is not None and hasattr(callbacks, "subscribe_progress"):
        try:
            unsubscribe = callbacks.subscribe_progress(on_progress)
        except Exception:
            unsubscribe = None
    try:
        image = model.generate_image(
            seed=int(job.get("seed", 7)),
            prompt=str(job["prompt"]),
            width=int(job["width"]),
            height=int(job["height"]),
            guidance=None,
            image_path=str(job["image"]),
            num_inference_steps=int(job["steps"]),
            image_strength=float(job["strength"]),
            canvas_policy="exact-resize",
            resize_mode="resize",
        )
        image.save(path=str(job["out"]), overwrite=True)
        del image
        active, peak = release_cache()
        emit(event="done", id=jid, out=str(job["out"]), seconds=round(time.time() - t0, 2), active_mb=active, peak_mb=peak)
    finally:
        if unsubscribe is not None:
            try:
                unsubscribe()
            except Exception:
                pass


def watch_parent():
    """Uygulama kapanırsa (ya da çökerse) işçi de hemen kapanır; bellekte model kalmaz."""
    parent = os.getppid()

    def loop():
        while True:
            time.sleep(1.0)
            if os.getppid() != parent:
                os._exit(0)

    threading.Thread(target=loop, daemon=True).start()


def main():
    watch_parent()
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--low-ram", action="store_true")
    ap.add_argument("--lora", action="append", default=[])
    ap.add_argument("--lora-scale", action="append", type=float, default=[])
    a = ap.parse_args()

    emit(event="loading", model=a.model, protocol=PROTOCOL)
    try:
        t0 = time.time()
        capped = limit_cache()
        model = load_model(a)
        # mlx-gen may set its own, machine-sized cache while loading: ours is the one that stays.
        capped = limit_cache() and capped
        active, _ = release_cache()
        emit(event="ready", seconds=round(time.time() - t0, 2), cache_capped=capped, active_mb=active)
    except BaseException as exc:  # noqa: BLE001 - kurulum hatası arayüze olduğu gibi iletilir
        emit(event="fatal", message=f"{type(exc).__name__}: {exc}", trace=traceback.format_exc()[-4000:])
        return 2

    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            job = json.loads(line)
        except Exception as exc:  # noqa: BLE001
            emit(event="error", id=None, message=f"geçersiz iş satırı: {exc}")
            continue
        if job.get("cmd") == "quit":
            break
        if job.get("cmd") == "ping":
            emit(event="pong")
            continue
        try:
            run_job(model, job)
        except KeyboardInterrupt:
            emit(event="error", id=job.get("id"), message="durduruldu")
            break
        except BaseException as exc:  # noqa: BLE001
            release_cache()
            emit(event="error", id=job.get("id"), message=f"{type(exc).__name__}: {exc}", trace=traceback.format_exc()[-4000:])
            if isinstance(exc, (MemoryError, SystemExit)):
                break
    emit(event="bye")
    return 0


if __name__ == "__main__":
    sys.exit(main())
