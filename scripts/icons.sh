#!/bin/bash
# Renders assets/icon/postden.svg, the app icon's source, into the files packaging ships:
# assets/macos/AppIcon.icns, assets/linux/icons/<size>.png and assets/windows/postden.ico. Run it
# after changing the SVG and commit the results. Needs macOS (iconutil), resvg and python (mise).
set -euo pipefail
cd "$(dirname "$0")/.."

[[ "$(uname -s)" == Darwin ]] || { echo 'Building the .icns needs macOS.' >&2; exit 1; }

source=assets/icon/postden.svg
render() { resvg --width "$1" --height "$1" "$source" "$2"; }

iconset="$(mktemp -d)/AppIcon.iconset"
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
  render "$size" "$iconset/icon_${size}x${size}.png"
  render "$((size * 2))" "$iconset/icon_${size}x${size}@2x.png"
done
iconutil --convert icns --output assets/macos/AppIcon.icns "$iconset"
rm -rf "$(dirname "$iconset")"

mkdir -p assets/linux/icons
for size in 32 48 64 128 256 512; do
  render "$size" "assets/linux/icons/$size.png"
done
# Windows: one .ico holding a PNG per size the shell asks for (PNG entries need Vista or later).
ico_dir="$(mktemp -d)"
sizes=(16 20 24 32 40 48 64 256)
for size in "${sizes[@]}"; do
  render "$size" "$ico_dir/$size.png"
done
mkdir -p assets/windows
python3 - assets/windows/postden.ico "$ico_dir" "${sizes[@]}" <<'PY'
import struct, sys
out, src, sizes = sys.argv[1], sys.argv[2], [int(s) for s in sys.argv[3:]]
images = [open(f"{src}/{s}.png", "rb").read() for s in sizes]
header = struct.pack("<HHH", 0, 1, len(images))
offset = len(header) + 16 * len(images)
entries = b""
for size, data in zip(sizes, images):
    # Width and height 0 mean 256.
    entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
    offset += len(data)
with open(out, "wb") as f:
    f.write(header + entries + b"".join(images))
PY
rm -rf "$ico_dir"
echo 'Ready: assets/macos/AppIcon.icns, assets/linux/icons/, assets/windows/postden.ico'
