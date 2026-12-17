#!/bin/bash
# 由 assets/icon.svg(24px 及以下用 icon-small.svg)重新生成入库的图标:
# Windows 的 icon.ico 与插件的 logo.png。改了 SVG 之后跑一次(macOS,要 Python 的 Pillow)。
# macOS 的 icns 由 make-app.sh 现做,官网的由 web/scripts/sync-assets.mjs 现做,都不入库。
set -euo pipefail
cd "$(dirname "$0")/.."
ASSETS=crates/wake/assets
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
swift scripts/render-icon.swift "$ASSETS/icon.svg" "$TMP/icon.png" 1024
swift scripts/render-icon.swift "$ASSETS/icon-small.svg" "$TMP/small.png" 1024
python3 - "$TMP" "$ASSETS/icon.ico" plugins/wake/assets/logo.png <<'PY'
import sys
from PIL import Image
tmp, ico, logo = sys.argv[1:]
full, small = (Image.open(f"{tmp}/{n}.png").convert("RGBA") for n in ("icon", "small"))
at = lambda s: (small if s <= 24 else full).resize((s, s), Image.LANCZOS)
sizes = [16, 24, 32, 48, 64, 128, 256]
at(256).save(ico, sizes=[(s, s) for s in sizes], append_images=[at(s) for s in sizes])
at(256).save(logo, optimize=True)
PY
echo "updated $ASSETS/icon.ico and plugins/wake/assets/logo.png"
