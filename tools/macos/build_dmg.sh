#!/usr/bin/env bash
# Linux'ta Apple Silicon için Verite.app ve Verite.dmg üretir.
# Gerekenler: rustup hedefi aarch64-apple-darwin, cargo-zigbuild + zig, bir macOS SDK'sı (SDKROOT),
# xorriso, rcodesign, python3 (udif.py için), paketlenecek uv ikilisi (UV_MAC).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SDKROOT="${SDKROOT:-/home/claude/sdk/MacOSX14.5.sdk}"
UV_MAC="${UV_MAC:-$ROOT/dist/dl/uvx/uv-aarch64-apple-darwin/uv}"
RCODESIGN="${RCODESIGN:-$(find "$ROOT/dist/dl/rcs" -name rcodesign -type f | head -1)}"
VERSION="$(grep -m1 '^version' "$ROOT/Cargo.toml" | cut -d'"' -f2)"
OUT="$ROOT/dist"
APP="$OUT/stage/Verite.app"

echo "== derleme (aarch64-apple-darwin)"
cd "$ROOT"
SDKROOT="$SDKROOT" MACOSX_DEPLOYMENT_TARGET=12.0 cargo zigbuild --release --target aarch64-apple-darwin -p verite
BIN="$ROOT/target/aarch64-apple-darwin/release/verite"

echo "== paket"
mkdir -p "$OUT"
# Önceki paketin yerine yenisi yazılır (dosyalar tek tek üzerine kopyalanır).
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/bin"
cp "$BIN" "$APP/Contents/MacOS/verite"
cp "$UV_MAC" "$APP/Contents/Resources/bin/uv"
cp "$ROOT/assets/Verite.icns" "$APP/Contents/Resources/Verite.icns"
rm -f "$APP/Contents/Resources/LISANSLAR.txt"
cp "$ROOT/assets/LICENSES.txt" "$APP/Contents/Resources/LICENSES.txt"
cp "$ROOT/assets/fonts/Inter-LICENSE.txt" "$ROOT/assets/fonts/Lucide-LICENSE.txt" "$APP/Contents/Resources/"
sed "s|<string>1.0.0</string>|<string>$VERSION</string>|" "$ROOT/tools/macos/Info.plist" > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
chmod -R u=rwX,go=rX "$APP"
chmod 755 "$APP/Contents/MacOS/verite" "$APP/Contents/Resources/bin/uv"
ln -sfn /Applications "$OUT/stage/Applications"

echo "== imza (geliştirici kimliği olmadan, ad-hoc)"
"$RCODESIGN" sign "$APP" 2>&1 | tail -3
"$RCODESIGN" verify "$APP/Contents/MacOS/verite" 2>&1 | tail -2 || true

echo "== disk görüntüsü"
RAW="$OUT/Verite-raw.img"
xorriso -as mkisofs -quiet -V "Verite" -hfsplus -R -o "$RAW" "$OUT/stage" 2>&1 | grep -v -i "^xorriso : UPDATE" | tail -3 || true
python3 "$ROOT/tools/macos/udif.py" "$RAW" "$OUT/Verite.dmg"
ls -la "$OUT/Verite.dmg"
