#!/usr/bin/env bash
# LEGACY: exercises removed HostSystem control flows; not yet migrated to Kernel-only serve (not run by CI/release).
# Real GPUI acceptance for the media fixture: three-column home layout, embedded
# PNG/SVG rasterization, scroll container, overlay pet anchoring/motion and
# real X11 mouse interaction with the overlay.
#
# Requires an X11 DISPLAY (use Xvfb in display-less environments), xdotool, python3
# and built release binaries:
#   cargo build --release -p clevis-cli -p clevis-host -p clevis-system-nexusdb \
#     -p clevis-ui-bridge -p clevis-ui-demo -p clevis-ui-renderer
#
#   xvfb-run -a -s "-screen 0 2000x1200x24" ./scripts/e2e-ui-media.sh
#
# Artifacts land in ${OUT_DIR:-artifacts/ui-media}:
#   codex.png, pet-a.png, pet-b.png, host.log
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

TARGET="${CLEVIS_TARGET_DIR:-$ROOT/target/release}"
OUT_DIR="${OUT_DIR:-$ROOT/artifacts/ui-media}"
RUN_DIR="${RUN_DIR:-$ROOT/.clevis-ui-media-e2e}"

CLEVIS="$TARGET/clevis"
HOST="$TARGET/clevis-host"

if [ -z "${DISPLAY:-}" ]; then
  echo "DISPLAY is not set; run under xvfb-run -a -s \"-screen 0 2000x1200x24\" $0" >&2
  exit 1
fi
unset WAYLAND_DISPLAY

if ! command -v python3 >/dev/null 2>&1; then
  echo "python3 is required" >&2
  exit 1
fi
if ! command -v xdotool >/dev/null 2>&1; then
  echo "xdotool is required for real mouse input" >&2
  exit 1
fi

for artifact in clevis clevis-host libclevis_system_nexusdb.so \
                libclevis_ui_bridge.so libclevis_ui_demo.so libclevis_ui_renderer.so; do
  if [ ! -e "$TARGET/$artifact" ]; then
    echo "missing $TARGET/$artifact; build with cargo build --release -p clevis-cli -p clevis-host -p clevis-system-nexusdb -p clevis-ui-bridge -p clevis-ui-demo -p clevis-ui-renderer" >&2
    exit 1
  fi
done

rm -rf "$RUN_DIR" "$OUT_DIR"
mkdir -p "$OUT_DIR" "$RUN_DIR/plugins/sys/nexusdb" \
  "$RUN_DIR/plugins/ui/ui-bridge" "$RUN_DIR/plugins/ui/ui-demo" \
  "$RUN_DIR/plugins/ui/render/r-gpui" "$RUN_DIR/data"

cp plugins/sys/nexusdb/plugin.clevis "$RUN_DIR/plugins/sys/nexusdb/"
ln -sf "$TARGET/libclevis_system_nexusdb.so" "$RUN_DIR/plugins/sys/nexusdb/"
cp plugins/ui/ui-bridge/plugin.clevis "$RUN_DIR/plugins/ui/ui-bridge/"
ln -sf "$TARGET/libclevis_ui_bridge.so" "$RUN_DIR/plugins/ui/ui-bridge/"
cp plugins/ui/ui-demo/plugin.clevis "$RUN_DIR/plugins/ui/ui-demo/"
ln -sf "$TARGET/libclevis_ui_demo.so" "$RUN_DIR/plugins/ui/ui-demo/"
cp plugins/ui/render/r-gpui/plugin.clevis "$RUN_DIR/plugins/ui/render/r-gpui/"
ln -sf "$TARGET/libclevis_ui_renderer.so" "$RUN_DIR/plugins/ui/render/r-gpui/"

SOCK="$RUN_DIR/control.sock"
cat > "$RUN_DIR/clevis.conf" <<EOF
plugin_dir $RUN_DIR/plugins
data_dir $RUN_DIR/data
control_socket $SOCK
db_shards 1
retire_delay_ms 100
drain_timeout_ms 1000
EOF

export CLEVIS_UI_DEMO_FIXTURE=media
export CLEVIS_UI_THEME=black
export CLEVIS_UI_LANG=en
unset CLEVIS_UI_REDUCE_MOTION

"$HOST" serve --config "$RUN_DIR/clevis.conf" > "$OUT_DIR/host.log" 2>&1 &
HOST_PID=$!
cleanup() {
  kill "$HOST_PID" 2>/dev/null || true
  wait "$HOST_PID" 2>/dev/null || true
  rm -rf "$RUN_DIR"
}
trap cleanup EXIT

for _ in $(seq 1 800); do
  [ -S "$SOCK" ] && break
  if ! kill -0 "$HOST_PID" 2>/dev/null; then
    echo "host exited during startup" >&2
    tail -80 "$OUT_DIR/host.log" >&2
    exit 1
  fi
  sleep 0.1
done
if [ ! -S "$SOCK" ]; then
  echo "host did not open $SOCK" >&2
  tail -80 "$OUT_DIR/host.log" >&2
  exit 1
fi

"$CLEVIS" grant ui-bridge /ui --socket "$SOCK" >/dev/null
"$CLEVIS" grant ui-demo /ui/bridge --socket "$SOCK" >/dev/null
"$CLEVIS" plugin reload ui-demo --socket "$SOCK" >/dev/null

python3 - "$CLEVIS" "$SOCK" "$HOST_PID" "$OUT_DIR" <<'PY'
import json
import math
import os
import struct
import subprocess
import sys
import time
import zlib

cli, sock, host_pid, out_dir = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]

LEFT_SESSION_ID = "remote:ui-demo/demo.codex.left:codex.session.1"
COMPOSER_ID = "remote:ui-demo/demo.codex.center:codex.composer"
PNG_ID = "remote:ui-demo/demo.codex.right:codex.png"
SVG_ID = "remote:ui-demo/demo.codex.right:codex.svg"
OVERLAY_ID = "remote:ui-demo/demo.pet:demo.pet.overlay"

CODEX_COLORS = [
    ("png_red", "#e85d4a", (0xE8, 0x5D, 0x4A)),
    ("png_blue", "#3b82f6", (0x3B, 0x82, 0xF6)),
    ("png_green", "#22c55e", (0x22, 0xC5, 0x5E)),
    ("png_orange", "#f59e0b", (0xF5, 0x9E, 0x0B)),
    ("svg_purple", "#8b5cf6", (0x8B, 0x5C, 0xF6)),
    ("svg_teal", "#14b8a6", (0x14, 0xB8, 0xA6)),
]
CODEX_TOLERANCE = 24
MAGENTA = (0xFF, 0x2B, 0xD6)
MAGENTA_TOLERANCE = 30


def raw_call(service, method, payload):
    return subprocess.run(
        [cli, "call", service, method, "--socket", sock, "--payload", json.dumps(payload)],
        capture_output=True,
        text=True,
    )


def call(service, method, payload):
    proc = raw_call(service, method, payload)
    if proc.returncode != 0:
        raise AssertionError(f"{service}.{method} failed: {proc.stdout} {proc.stderr}")
    outer = json.loads(proc.stdout)
    assert outer.get("ok") is True, outer
    return json.loads(outer["payload"])


def elements():
    return call("/ui/render/r-gpui", "elements", {})["elements"]


def find_element(element_id):
    all_elements = elements()
    for element in all_elements:
        if element["id"] == element_id:
            return element
    ids = [element["id"] for element in all_elements]
    raise AssertionError(f"missing element {element_id}; present ids: {ids}")


def walk(node):
    yield node
    for child in node.get("children", []):
        yield from walk(child)


def bridge_surfaces():
    snap = call("/ui/bridge", "sync", {})
    return [
        surface
        for surface in snap["surfaces"]
        if surface["owner"] == "ui-demo"
    ]


def surface_node_value(surface_id, node_id):
    surfaces = bridge_surfaces()
    for surface in surfaces:
        if surface["contribution"]["surface_id"] != surface_id:
            continue
        for node in walk(surface["contribution"]["root"]):
            if node.get("id") == node_id:
                if "value" in node:
                    return node["value"]
                if "text" in node:
                    return node["text"]
                return None
    seen = [
        (surface["contribution"]["surface_id"], surface["seq"]) for surface in surfaces
    ]
    raise AssertionError(f"missing {surface_id}:{node_id}; ui-demo surfaces {seen}")


def surface_seq(surface_id):
    for surface in bridge_surfaces():
        if surface["contribution"]["surface_id"] == surface_id:
            return surface["seq"]
    raise AssertionError(f"missing ui-demo surface {surface_id}")


def wait_element_seq(element_id, expected_seq, timeout=2.0):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        element = find_element(element_id)
        last = element.get("seq")
        if last == expected_seq:
            return element
        time.sleep(0.05)
    raise AssertionError(
        f"{element_id} element seq did not reach {expected_seq}, last={last}"
    )


def run(*args, delay=0.2):
    subprocess.run(args, check=True, text=True, capture_output=True)
    time.sleep(delay)


def screenshot(path):
    result = call("/ui/render/r-gpui", "screenshot", {"out": path})
    assert result.get("ok") is True, result
    return result


# --- Pure standard-library PNG decoder (8-bit RGB/RGBA, filters 0..4) ---


def decode_png(path):
    with open(path, "rb") as handle:
        data = handle.read()
    if not data.startswith(b"\x89PNG\r\n\x1a\n"):
        raise AssertionError(f"{path}: not a PNG file")
    pos = 8
    width = height = bit_depth = color_type = None
    idat = bytearray()
    while pos + 8 <= len(data):
        length, chunk = struct.unpack(">I4s", data[pos : pos + 8])
        body = data[pos + 8 : pos + 8 + length]
        if len(body) != length:
            raise AssertionError(f"{path}: truncated {chunk!r} chunk")
        if chunk == b"IHDR":
            (
                width,
                height,
                bit_depth,
                color_type,
                compression,
                filter_method,
                interlace,
            ) = struct.unpack(">IIBBBBB", body)
            if bit_depth != 8:
                raise AssertionError(f"{path}: unsupported bit depth {bit_depth}")
            if compression != 0 or filter_method != 0:
                raise AssertionError(f"{path}: unsupported PNG compression method")
            if interlace != 0:
                raise AssertionError(f"{path}: interlaced PNG is not supported")
        elif chunk == b"IDAT":
            idat.extend(body)
        elif chunk == b"IEND":
            break
        pos += 12 + length
    if width is None or height is None:
        raise AssertionError(f"{path}: missing IHDR chunk")
    if color_type == 2:
        channels = 3
    elif color_type == 6:
        channels = 4
    else:
        raise AssertionError(f"{path}: unsupported PNG color type {color_type}")

    raw = zlib.decompress(bytes(idat))
    bpp = channels
    stride = width * bpp
    expected = (stride + 1) * height
    if len(raw) != expected:
        raise AssertionError(
            f"{path}: decompressed size {len(raw)} != expected {expected}"
        )

    pixels = bytearray(width * height * bpp)
    prev = bytearray(stride)
    offset = 0
    for y in range(height):
        filter_type = raw[offset]
        offset += 1
        row = bytearray(raw[offset : offset + stride])
        offset += stride
        if filter_type == 0:
            pass
        elif filter_type == 1:
            for i in range(bpp, stride):
                row[i] = (row[i] + row[i - bpp]) & 0xFF
        elif filter_type == 2:
            for i in range(stride):
                row[i] = (row[i] + prev[i]) & 0xFF
        elif filter_type == 3:
            for i in range(stride):
                left = row[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + ((left + prev[i]) >> 1)) & 0xFF
        elif filter_type == 4:
            for i in range(stride):
                left = row[i - bpp] if i >= bpp else 0
                up = prev[i]
                up_left = prev[i - bpp] if i >= bpp else 0
                p = left + up - up_left
                pa = abs(p - left)
                pb = abs(p - up)
                pc = abs(p - up_left)
                if pa <= pb and pa <= pc:
                    predictor = left
                elif pb <= pc:
                    predictor = up
                else:
                    predictor = up_left
                row[i] = (row[i] + predictor) & 0xFF
        else:
            raise AssertionError(f"{path}: unsupported PNG filter {filter_type} at row {y}")
        start = y * stride
        pixels[start : start + stride] = row
        prev = row
    return width, height, channels, bytes(pixels)


def count_near_colors(width, height, channels, pixels, targets, tolerance):
    counts = [0] * len(targets)
    idx = 0
    for _ in range(width * height):
        r = pixels[idx]
        g = pixels[idx + 1]
        b = pixels[idx + 2]
        idx += channels
        for i, (tr, tg, tb) in enumerate(targets):
            if (
                abs(r - tr) <= tolerance
                and abs(g - tg) <= tolerance
                and abs(b - tb) <= tolerance
            ):
                counts[i] += 1
    return counts


def color_bbox_stats(width, height, channels, pixels, target, tolerance):
    tr, tg, tb = target
    count = 0
    min_x, min_y = width, height
    max_x, max_y = -1, -1
    idx = 0
    for y in range(height):
        for x in range(width):
            r = pixels[idx]
            g = pixels[idx + 1]
            b = pixels[idx + 2]
            idx += channels
            if (
                abs(r - tr) <= tolerance
                and abs(g - tg) <= tolerance
                and abs(b - tb) <= tolerance
            ):
                count += 1
                if x < min_x:
                    min_x = x
                if x > max_x:
                    max_x = x
                if y < min_y:
                    min_y = y
                if y > max_y:
                    max_y = y
    if count == 0:
        return {"count": 0, "bbox": None, "center": None}
    return {
        "count": count,
        "bbox": (min_x, min_y, max_x, max_y),
        "center": ((min_x + max_x) / 2.0, (min_y + max_y) / 2.0),
    }


def pet_magenta_stats(path):
    width, height, channels, pixels = decode_png(path)
    stats = color_bbox_stats(width, height, channels, pixels, MAGENTA, MAGENTA_TOLERANCE)
    print(
        f"  {os.path.basename(path)}: size={width}x{height} channels={channels} "
        f"magenta={stats}"
    )
    if stats["count"] <= 150:
        raise AssertionError(
            f"{path}: expected >150 pixels near #ff2bd6 (tol {MAGENTA_TOLERANCE}), "
            f"got {stats['count']} (size {width}x{height})"
        )
    cx, cy = stats["center"]
    if not (cx > width * 0.5 and cy > height * 0.5):
        raise AssertionError(
            f"{path}: pet not bottom-right anchored: center=({cx:.1f},{cy:.1f}) "
            f"size={width}x{height} bbox={stats['bbox']}"
        )
    return stats, width, height


def validate_pet_pair(a_path, b_path):
    a_stats, a_w, a_h = pet_magenta_stats(a_path)
    b_stats, b_w, b_h = pet_magenta_stats(b_path)
    if (a_w, a_h) != (b_w, b_h):
        raise AssertionError(
            f"pet screenshots differ in size: {a_w}x{a_h} vs {b_w}x{b_h}"
        )
    ax, ay = a_stats["center"]
    bx, by = b_stats["center"]
    distance = math.hypot(bx - ax, by - ay)
    print(
        f"  pet bbox centers a=({ax:.2f},{ay:.2f}) b=({bx:.2f},{by:.2f}) "
        f"distance={distance:.2f}px"
    )
    return distance, a_stats, b_stats, a_w, a_h


print("== wait for embedded GPUI renderer ==")
deadline = time.time() + 20.0
while time.time() < deadline:
    try:
        info = call("/ui/render/r-gpui", "info", {})
        if info.get("ui_running") is True and info.get("width") is not None:
            break
    except AssertionError:
        pass
    time.sleep(0.1)
else:
    raise AssertionError("embedded GPUI renderer never became ready")
print(f"  renderer ready pid={info.get('pid')} size={info.get('width')}x{info.get('height')}")
call("/ui/render/r-gpui", "activate", {})
time.sleep(0.3)

print("== wait for media decode and fixture surfaces ==")
time.sleep(1.5)

print("== fixture element snapshot across left/center/right slots and overlay ==")
left = find_element(LEFT_SESSION_ID)
assert left["kind"] == "list_item", left
assert left["slot"] == "left", left
assert left["action"] == "codex.select", left
assert left["payload"] == {"session": "1"}, left
assert left["selected"] is True, left

composer = find_element(COMPOSER_ID)
assert composer["kind"] == "text_input", composer
assert composer["slot"] == "center", composer
assert composer["action"] == "codex.send", composer
assert composer.get("change_action") is None, composer
assert composer["editable"] is True and composer["disabled"] is False, composer

png_el = find_element(PNG_ID)
assert png_el["kind"] == "image", png_el
assert png_el["action"] == "media.png", png_el
assert png_el["slot"] == "right", png_el
assert png_el["label"] == "PNG test fixture", png_el

svg_el = find_element(SVG_ID)
assert svg_el["kind"] == "svg", svg_el
assert svg_el["action"] == "media.svg", svg_el
assert svg_el["slot"] == "right", svg_el

overlay_el = find_element(OVERLAY_ID)
assert overlay_el["kind"] == "overlay", overlay_el
assert overlay_el["action"] == "pet.click", overlay_el
assert overlay_el["slot"] == "center", overlay_el
assert overlay_el["label"] == "demo.pet.overlay", overlay_el
print("  elements ok: left list_item, center text_input, right image+svg, overlay pet")

print("== design-system component elements ==")
search = find_element("remote:ui-demo/demo.codex.left:codex.toolbar.search")
assert search["kind"] == "icon_button", search
assert search["action"] == "codex.search", search
assert search["slot"] == "left", search

avatar = find_element("remote:ui-demo/demo.codex.left:codex.avatar.workspace")
assert avatar["kind"] == "avatar", avatar
assert avatar["slot"] == "left", avatar

send = find_element("remote:ui-demo/demo.codex.center:codex.send")
assert send["kind"] == "icon_button", send
assert send["action"] == "codex.send", send
assert send["slot"] == "center", send

tab = find_element("remote:ui-demo/demo.codex.right:codex.tabs.assets")
assert tab["kind"] == "tab", tab
assert tab["action"] == "codex.tab.assets", tab
assert tab["selected"] is False, tab
assert tab["slot"] == "right", tab

tool_card = find_element("remote:ui-demo/demo.codex.center:codex.tool.call")
assert tool_card["kind"] == "tool_call_card", tool_card
assert tool_card["action"] == "codex.tool.open", tool_card
print("  icon_button/avatar/tab/tool_call_card elements exposed")

print("== type_text into center composer ==")
result = call("/ui/render/r-gpui", "type_text", {"id": COMPOSER_ID, "text": "hello"})
assert result.get("ok") is True, result
assert result["typed"]["value"] == "hello", result
assert find_element(COMPOSER_ID)["value"] == "hello", find_element(COMPOSER_ID)
print("  composer value=hello")

print("== media fixture clicks update right context ==")
clicked = call("/ui/render/r-gpui", "click", {"id": PNG_ID})
assert clicked.get("clicked", {}).get("kind") == "image", clicked
time.sleep(0.4)
value = surface_node_value("demo.codex.right", "codex.kv.last_media")
assert value == "png", f"expected last_media 'png', got {value!r}"
print("  last_media=png")

wait_element_seq(SVG_ID, surface_seq("demo.codex.right"))
clicked = call("/ui/render/r-gpui", "click", {"id": SVG_ID})
assert clicked.get("clicked", {}).get("kind") == "svg", clicked
time.sleep(0.4)
value = surface_node_value("demo.codex.right", "codex.kv.last_media")
assert value == "svg", f"expected last_media 'svg', got {value!r}"
print("  last_media=svg")

print("== overlay click increments pet counter ==")
wait_element_seq(OVERLAY_ID, surface_seq("demo.pet"))
clicked = call("/ui/render/r-gpui", "click", {"id": OVERLAY_ID})
assert clicked.get("clicked", {}).get("kind") == "overlay", clicked
time.sleep(0.4)
value = surface_node_value("demo.pet", "demo.pet.clicks")
assert value == "clicks: 1", f"expected demo.pet.clicks 'clicks: 1', got {value!r}"
print("  demo.pet.clicks=clicks: 1")

print("== screenshots for media and overlay motion ==")
codex_path = os.path.join(out_dir, "codex.png")
pet_a_path = os.path.join(out_dir, "pet-a.png")
pet_b_path = os.path.join(out_dir, "pet-b.png")

shot = screenshot(codex_path)
print(f"  codex.png {shot.get('width')}x{shot.get('height')}")
time.sleep(0.55)
shot = screenshot(pet_a_path)
print(f"  pet-a.png {shot.get('width')}x{shot.get('height')}")
time.sleep(0.55)
shot = screenshot(pet_b_path)
print(f"  pet-b.png {shot.get('width')}x{shot.get('height')}")

print("== dark palette and accent token assertions ==")
width, height, channels, pixels = decode_png(codex_path)


def pixel_at(x, y):
    offset = (y * width + x) * channels
    return pixels[offset], pixels[offset + 1], pixels[offset + 2]


corner = pixel_at(2, 2)
assert sum(corner) < 90, f"expected a dark canvas corner, got {corner}"

accent_count = count_near_colors(
    width, height, channels, pixels, [(0x8E, 0xA2, 0xFF)], 26
)[0]
assert accent_count > 200, (
    f"expected the default blue accent on the send button/selection, got {accent_count} px"
)
print(f"  corner={corner} accent_px={accent_count}")

print("== PNG pixel assertions (stdlib decoder) ==")
width, height, channels, pixels = decode_png(codex_path)
targets = [rgb for _, _, rgb in CODEX_COLORS]
counts = count_near_colors(width, height, channels, pixels, targets, CODEX_TOLERANCE)
count_map = {
    name: {"hex": color_hex, "count": count}
    for (name, color_hex, _), count in zip(CODEX_COLORS, counts)
}
print(f"  codex.png size={width}x{height} channels={channels} colors={count_map}")
for name, color_hex, _ in CODEX_COLORS:
    count = count_map[name]["count"]
    if count <= 150:
        raise AssertionError(
            f"codex.png: expected >150 pixels near {name} {color_hex} "
            f"(tol {CODEX_TOLERANCE}), got {count}; all counts={count_map}"
        )

distance, pet_a_stats, pet_b_stats, pet_w, pet_h = validate_pet_pair(pet_a_path, pet_b_path)
if distance <= 1.0:
    # The easing curve plateaus near its turnaround; resample the pair so a slow
    # motion phase does not masquerade as a frozen animation.
    for attempt in range(1, 5):
        print(
            f"  overlay motion sample landed near easing turnaround "
            f"(distance {distance:.2f}px); resampling pair ({attempt}/4)"
        )
        time.sleep(0.55)
        screenshot(pet_a_path)
        time.sleep(0.55)
        screenshot(pet_b_path)
        distance, pet_a_stats, pet_b_stats, pet_w, pet_h = validate_pet_pair(
            pet_a_path, pet_b_path
        )
        if distance > 1.0:
            break
assert distance > 1.0, (
    f"overlay motion did not advance: bbox center distance {distance:.2f}px <= 1.0px; "
    f"pet-a={pet_a_stats} pet-b={pet_b_stats} size={pet_w}x{pet_h}"
)
print(f"  overlay motion distance {distance:.2f}px > 1.0px")

print("== real X11 mouse click on overlay ==")
found = subprocess.run(
    ["xdotool", "search", "--onlyvisible", "--pid", str(host_pid)],
    check=True,
    text=True,
    capture_output=True,
).stdout.split()
best = None
for wid in found:
    geometry = subprocess.run(
        ["xdotool", "getwindowgeometry", "--shell", wid],
        check=True,
        text=True,
        capture_output=True,
    ).stdout
    values = dict(line.split("=", 1) for line in geometry.strip().splitlines())
    win_w, win_h = int(values["WIDTH"]), int(values["HEIGHT"])
    if win_w > 0 and win_h > 0 and (best is None or win_w * win_h > best[0]):
        best = (win_w * win_h, wid, win_w, win_h)
if best is None or best[2] < 800 or best[3] < 500:
    raise AssertionError(f"GPUI window not found: {best} from xdotool search {found}")
_, window, win_w, win_h = best
print(f"  window {window} {win_w}x{win_h}")

# Make sure the GPUI element snapshot carries the latest pet surface seq before
# the real click dispatches a remote action.
wait_element_seq(OVERLAY_ID, surface_seq("demo.pet"))

center_x, center_y = pet_b_stats["center"]
click_x = center_x * win_w / pet_w
click_y = center_y * win_h / pet_h
if (pet_w, pet_h) != (win_w, win_h):
    print(
        f"  diagnostic: screenshot size {pet_w}x{pet_h} differs from window "
        f"{win_w}x{win_h}; scaled click target"
    )
click_x = max(1, min(win_w - 2, int(round(click_x))))
click_y = max(1, min(win_h - 2, int(round(click_y))))
print(
    f"  pet-b bbox={pet_b_stats['bbox']} center=({center_x:.1f},{center_y:.1f}); "
    f"clicking window coordinates ({click_x},{click_y})"
)

run("xdotool", "windowfocus", "--sync", window, delay=0.1)
subprocess.run(
    ["xdotool", "windowactivate", "--sync", window],
    capture_output=True,
    text=True,
)  # best effort; harmless when no window manager is running
time.sleep(0.1)
run("xdotool", "mousemove", "--window", window, str(click_x), str(click_y), delay=0.15)
run("xdotool", "click", "1", delay=0.1)
time.sleep(0.5)

value = surface_node_value("demo.pet", "demo.pet.clicks")
if value != "clicks: 2":
    deadline = time.time() + 1.5
    while time.time() < deadline:
        value = surface_node_value("demo.pet", "demo.pet.clicks")
        if value == "clicks: 2":
            break
        time.sleep(0.1)
if value != "clicks: 2":
    current_overlay = next(
        (element for element in elements() if element["id"] == OVERLAY_ID), None
    )
    raise AssertionError(
        f"real mouse click did not reach overlay: demo.pet.clicks={value!r}, "
        f"window={window} geometry={win_w}x{win_h}, screenshot={pet_w}x{pet_h}, "
        f"pet-b bbox={pet_b_stats['bbox']} center=({center_x:.1f},{center_y:.1f}), "
        f"click=({click_x},{click_y}), overlay_element={current_overlay}"
    )
print("  demo.pet.clicks=clicks: 2 after real mouse click")

print("all media/overlay GPUI checks passed")
PY
