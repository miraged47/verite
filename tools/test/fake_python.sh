#!/bin/sh
# VERITE_PYTHON olarak kullanılır: "-u <worker.py> --model X" argümanlarını taklit işçiye iletir.
shift 2
exec python3 "$(dirname "$0")/fake_worker.py" "$@"
