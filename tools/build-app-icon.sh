#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

caller_pwd="$PWD"
repo_root="$(cd "$(dirname "$0")/.." && pwd)"
icon_bundle="$repo_root/apps/macos/Resources/AppIcon/Anulus.icon"

verify_renditions=0
destination=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --verify-renditions)
      verify_renditions=1
      shift
      ;;
    --*)
      echo "Unknown option: $1" >&2
      echo "Usage: $0 [--verify-renditions] [destination-dir]" >&2
      exit 2
      ;;
    *)
      if [[ -n "$destination" ]]; then
        echo "Usage: $0 [--verify-renditions] [destination-dir]" >&2
        exit 2
      fi
      case "$1" in
        /*) destination="$1" ;;
        *) destination="$caller_pwd/$1" ;;
      esac
      shift
      ;;
  esac
done

if [[ -z "$destination" ]]; then
  destination="$repo_root/build/Anulus.app/Contents/Resources"
fi

# 1. Static compliance validation for Anulus.icon (icon.json + closed-fill SVGs).
python3 -B - "$icon_bundle" <<'PY'
import json
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

bundle = Path(sys.argv[1])
icon_json_path = bundle / "icon.json"
if not icon_json_path.is_file():
    sys.exit(f"FAIL: missing icon.json at {icon_json_path}")

data = json.loads(icon_json_path.read_text(encoding="utf-8"))

def check_mutually_exclusive_fills(obj, path="$"):
    if isinstance(obj, dict):
        if "fill" in obj and "fill-specializations" in obj:
            sys.exit(f"FAIL: {path} defines both 'fill' and 'fill-specializations'")
        for key, value in obj.items():
            check_mutually_exclusive_fills(value, f"{path}.{key}")
    elif isinstance(obj, list):
        for idx, item in enumerate(obj):
            check_mutually_exclusive_fills(item, f"{path}[{idx}]")

check_mutually_exclusive_fills(data)

top_specs = data.get("fill-specializations")
if not isinstance(top_specs, list) or not any(
    isinstance(entry, dict)
    and entry.get("appearance") == "dark"
    and entry.get("value") == "system-dark"
    for entry in top_specs
):
    sys.exit("FAIL: top-level 'fill-specializations' must include dark -> 'system-dark'")

assets_dir = bundle / "Assets"
svg_files = sorted(assets_dir.glob("*.svg"))
if not svg_files:
    sys.exit(f"FAIL: no SVG assets found in {assets_dir}")

none_fill_re = re.compile(r"fill\s*:\s*none\b", re.IGNORECASE)
for svg_path in svg_files:
    raw = svg_path.read_text(encoding="utf-8")
    try:
        root = ET.fromstring(raw)
    except ET.ParseError as exc:
        sys.exit(f"FAIL: invalid SVG XML in {svg_path.name}: {exc}")
    for elem in root.iter():
        fill_attr = (elem.attrib.get("fill") or "").strip().lower()
        style_attr = elem.attrib.get("style") or ""
        if fill_attr == "none" or none_fill_re.search(style_attr):
            sys.exit(f"FAIL: open stroke / fill='none' found in {svg_path.name}")

# Verify every layer image-name resolves to an existing SVG asset.
for group in data.get("groups", []):
    for layer in group.get("layers", []):
        image_name = layer.get("image-name")
        if not image_name or not (assets_dir / image_name).is_file():
            sys.exit(f"FAIL: missing referenced icon asset '{image_name}'")

print(f"PASS: static icon check verified icon.json and {len(svg_files)} closed-fill SVG assets")
PY

mkdir -p "$destination" "$repo_root/build/app-icon"
destination="$(cd "$destination" && pwd)"

# 2. Compile with xcrun actool and enforce zero warnings / zero errors.
actool_log="$(mktemp "${TMPDIR:-/tmp}/anulus-actool.XXXXXX")"
rendition_tmp=""
cleanup() {
  rm -f -- "$actool_log"
  if [[ -n "$rendition_tmp" ]]; then
    rm -rf -- "$rendition_tmp"
  fi
}
trap cleanup EXIT

xcrun actool "$icon_bundle" \
  --compile "$destination" \
  --platform macosx \
  --minimum-deployment-target 26.0 \
  --app-icon Anulus \
  --output-partial-info-plist "$repo_root/build/app-icon/Info.plist" \
  --warnings \
  --errors \
  --output-format human-readable-text >"$actool_log" 2>&1 || {
    cat "$actool_log" >&2
    exit 1
  }

cat "$actool_log"

python3 -B - "$actool_log" <<'PY'
import re
import sys
from pathlib import Path

log_text = Path(sys.argv[1]).read_text(encoding="utf-8", errors="replace")
bad_patterns = [
    r"(?m)^\s*(?:warning|error):",
    r":\s*(?:warning|error):\s",
    r"/\*\s*com\.apple\.actool\.(?:document\.)?(?:warnings|errors)\s*\*/",
]
for pat in bad_patterns:
    if re.search(pat, log_text, re.IGNORECASE):
        sys.exit(f"FAIL: actool reported warnings or errors matching {pat!r}")
if "com.apple.actool.compilation-results" not in log_text and log_text.strip():
    # Still allow clean empty output when actool emits nothing extra.
    pass
print("PASS: actool emitted 0 warnings and 0 errors")
PY

test -s "$destination/Assets.car"
test -s "$destination/Anulus.icns"

# 3. Optional dual-generation (26/27) × 6-rendition export gate via ictool.
if [[ "$verify_renditions" -eq 1 ]]; then
  dev_dir="$(xcode-select -p)"
  ictool_bin=""
  for candidate in \
    "$dev_dir/../Applications/Icon Composer.app/Contents/Executables/ictool" \
    "$dev_dir/../../Applications/Icon Composer.app/Contents/Executables/ictool" \
    "/Applications/Xcode.app/Contents/Applications/Icon Composer.app/Contents/Executables/ictool"; do
    if [[ -x "$candidate" ]]; then
      ictool_bin="$candidate"
      break
    fi
  done
  if [[ -z "$ictool_bin" ]]; then
    echo "FAIL: ictool not found inside Xcode Icon Composer.app" >&2
    exit 1
  fi

  rendition_tmp="$(mktemp -d "${TMPDIR:-/tmp}/anulus-icon-verify.XXXXXX")"
  generations=(26 27)
  renditions=(Default Dark ClearLight ClearDark TintedLight TintedDark)
  exported_paths=()

  for gen in "${generations[@]}"; do
    for rendition in "${renditions[@]}"; do
      out_png="$rendition_tmp/anulus-g${gen}-${rendition}.png"
      "$ictool_bin" "$icon_bundle" \
        --export-image \
        --output-file "$out_png" \
        --platform macOS \
        --rendition "$rendition" \
        --width 128 \
        --height 128 \
        --scale 2 \
        --design-generation "$gen" >/dev/null
      exported_paths+=("$out_png")
    done
  done

  python3 -B - "${exported_paths[@]}" <<'PY'
import struct
import sys
import zlib
from pathlib import Path

PNG_MAGIC = b"\x89PNG\r\n\x1a\n"

def paeth(a, b, c):
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c

def decode_has_visible_pixel(path: Path) -> None:
    raw = path.read_bytes()
    if len(raw) < 33 or raw[:8] != PNG_MAGIC:
        raise ValueError(f"{path.name}: invalid PNG magic or truncated file")

    pos = 8
    width = height = bit_depth = color_type = None
    idat_parts = []
    trns = b""
    while pos + 8 <= len(raw):
        length = struct.unpack(">I", raw[pos : pos + 4])[0]
        ctype = raw[pos + 4 : pos + 8]
        chunk_data = raw[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack(">IIBBBBB", chunk_data)
            if (width, height) != (256, 256):
                raise ValueError(f"{path.name}: expected 256x256, got {width}x{height}")
            if comp != 0 or filt != 0 or interlace != 0:
                raise ValueError(f"{path.name}: unsupported PNG encoding flags")
        elif ctype == b"IDAT":
            idat_parts.append(chunk_data)
        elif ctype == b"tRNS":
            trns = chunk_data
        elif ctype == b"IEND":
            break

    if width != 256 or height != 256 or not idat_parts:
        raise ValueError(f"{path.name}: incomplete PNG structure")
    if bit_depth not in (8, 16):
        raise ValueError(f"{path.name}: unexpected bit depth {bit_depth}")

    channels_map = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}
    if color_type not in channels_map:
        raise ValueError(f"{path.name}: unsupported color type {color_type}")
    sample_bytes = bit_depth // 8
    bpp = channels_map[color_type] * sample_bytes
    stride = width * bpp
    inflated = zlib.decompress(b"".join(idat_parts))
    expected_len = height * (1 + stride)
    if len(inflated) != expected_len:
        raise ValueError(f"{path.name}: decompressed length mismatch")

    prev = bytearray(stride)
    has_visible = False
    offset = 0
    for _ in range(height):
        ftype = inflated[offset]
        offset += 1
        row = bytearray(inflated[offset : offset + stride])
        offset += stride
        if ftype == 1:
            for i in range(bpp, stride):
                row[i] = (row[i] + row[i - bpp]) & 0xFF
        elif ftype == 2:
            for i in range(stride):
                row[i] = (row[i] + prev[i]) & 0xFF
        elif ftype == 3:
            for i in range(stride):
                left = row[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + ((left + prev[i]) >> 1)) & 0xFF
        elif ftype == 4:
            for i in range(stride):
                left = row[i - bpp] if i >= bpp else 0
                up = prev[i]
                up_left = prev[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + paeth(left, up, up_left)) & 0xFF
        elif ftype != 0:
            raise ValueError(f"{path.name}: invalid filter type {ftype}")

        if color_type == 6:
            alpha_start = 3 * sample_bytes
            if any(
                any(row[i + b] > 0 for b in range(sample_bytes))
                for i in range(alpha_start, stride, bpp)
            ):
                has_visible = True
                break
        elif color_type == 4:
            alpha_start = sample_bytes
            if any(
                any(row[i + b] > 0 for b in range(sample_bytes))
                for i in range(alpha_start, stride, bpp)
            ):
                has_visible = True
                break
        elif color_type == 3 and trns:
            if any((trns[px] if px < len(trns) else 255) > 0 for px in row):
                has_visible = True
                break
        else:
            has_visible = True
            break
        prev = row

    if not has_visible:
        raise ValueError(f"{path.name}: image is completely transparent")

paths = [Path(p) for p in sys.argv[1:]]
if len(paths) != 12:
    sys.exit(f"FAIL: expected 12 rendition PNGs, got {len(paths)}")

for path in paths:
    decode_has_visible_pixel(path)

print(f"PASS: verified {len(paths)} ictool renditions (gen 26/27 × 6 appearances, 256×256 non-transparent PNG)")
PY
fi
