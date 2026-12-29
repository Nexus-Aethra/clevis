#!/usr/bin/env bash
# LEGACY: exercises removed HostSystem control flows; not yet migrated to Kernel-only serve (not run by CI/release).
# Real GPUI acceptance for text_input rendering, keyboard/IME input, Enter submit,
# blur change_action and /ui/render/r-gpui type_text.
#
# Requires an X11 DISPLAY (use Xvfb in display-less environments), xdotool, python3 and
# built release binaries:
#   cargo build --release -p clevis-cli -p clevis-host -p clevis-system-nexusdb \
#     -p clevis-ui-bridge -p clevis-ui-demo -p clevis-ui-renderer
#
#   xvfb-run -a -s "-screen 0 2000x1200x24" ./scripts/e2e-ui-input.sh
#
# Artifacts land in ${OUT_DIR:-artifacts/ui-input}:
#   settings.png, typed.png, type_text.png, host.log
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

TARGET="${CLEVIS_TARGET_DIR:-$ROOT/target/release}"
OUT_DIR="${OUT_DIR:-$ROOT/artifacts/ui-input}"
RUN_DIR="${RUN_DIR:-$ROOT/.clevis-ui-input-e2e}"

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
  echo "xdotool is required for real keyboard input" >&2
  exit 1
fi

for artifact in clevis clevis-host libclevis_system_nexusdb.so \
                libclevis_ui_bridge.so libclevis_ui_demo.so libclevis_ui_renderer.so; do
  if [ ! -e "$TARGET/$artifact" ]; then
    echo "missing $TARGET/$artifact; build with cargo build --release ..." >&2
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

export CLEVIS_UI_THEME="${CLEVIS_UI_THEME:-black}"
export CLEVIS_UI_LANG="${CLEVIS_UI_LANG:-en}"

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
import os
import subprocess
import sys
import time

cli, sock, host_pid, out_dir = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]
input_id = "remote:ui-demo/demo.panel:ui-demo.query"
button_id = "remote:ui-demo/demo.panel:ui-demo.increment"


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


def fail(service, method, payload, needle):
    proc = raw_call(service, method, payload)
    text = proc.stdout + proc.stderr
    assert proc.returncode != 0, f"{service}.{method} unexpectedly succeeded: {text}"
    assert needle in text, f"expected {needle!r} in {text!r}"
    print(f"  error ok: {needle}")


def elements():
    return call("/ui/render/r-gpui", "elements", {})["elements"]


def input_element():
    for element in elements():
        if element["id"] == input_id:
            return element
    raise AssertionError(f"missing {input_id}")


def walk(node):
    yield node
    for child in node.get("children", []):
        yield from walk(child)


def input_result():
    snap = call("/ui/bridge", "sync", {})
    for surface in snap["surfaces"]:
        if surface["owner"] != "ui-demo":
            continue
        for node in walk(surface["contribution"]["root"]):
            if node.get("id") == "ui-demo.input_result":
                return node["value"]
    raise AssertionError("missing ui-demo.input_result")


def run(*args, delay=0.2):
    subprocess.run(args, check=True, text=True, capture_output=True)
    time.sleep(delay)


def type_text(text, delay=60):
    run("xdotool", "type", "--delay", str(delay), text, delay=0.3)


def key(name, delay=60):
    run("xdotool", "key", "--delay", str(delay), name, delay=0.3)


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

print("== open settings and check text_input snapshot ==")
call("/ui/render/r-gpui", "click", {"id": "shell.settings.orb"})
time.sleep(0.8)
input_el = input_element()
assert input_el["kind"] == "text_input", input_el
assert input_el["label"] == "Message", input_el
assert input_el["action"] == "query.submit", input_el
assert input_el["change_action"] == "query.change", input_el
assert input_el["payload"] == {"source": "ui-demo"}, input_el
assert input_el["editable"] is True and input_el["disabled"] is False, input_el
assert input_el["value"] == "", input_el
button = next(e for e in elements() if e["id"] == button_id)
assert button["kind"] == "button", button
assert "value" not in button and "editable" not in button and "change_action" not in button, button
assert call("/ui/render/r-gpui", "screenshot", {"out": os.path.join(out_dir, "settings.png")})["ok"]

# Locate the X11 window; click the ui-demo text field at its fixed layout
# position in the 1640x920 window (right slot, no notice banner yet).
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
    width, height = int(values["WIDTH"]), int(values["HEIGHT"])
    if width > 0 and height > 0 and (best is None or width * height > best[0]):
        best = (width * height, wid, width, height)
if best is None or best[2] < 800 or best[3] < 500:
    raise AssertionError(f"GPUI window not found: {best}")
window = best[1]
print(f"  window {window} {best[2]}x{best[3]}")
run("xdotool", "windowfocus", "--sync", window, delay=0.1)
# The ui-demo Markdown fixture sits above the Message field, so the field is
# now in the lower half of the right-hand remote surface panel.
run("xdotool", "mousemove", "--window", window, "1450", "630", delay=0.15)
run("xdotool", "click", "1", delay=0.25)
run("xdotool", "click", "1", delay=0.35)

print("== real keyboard input, backspace and CJK ==")
type_text("hello")
assert input_element()["value"] == "hello", input_element()["value"]
key("BackSpace")
type_text("o")
assert input_element()["value"] == "hello", input_element()["value"]
type_text("中文", delay=100)
assert input_element()["value"] == "hello中文", input_element()["value"]
assert call("/ui/render/r-gpui", "screenshot", {"out": os.path.join(out_dir, "typed.png")})["ok"]

print("== Enter submit action callback ==")
key("Return")
time.sleep(0.5)
assert input_result() == "submit: hello中文", input_result()
assert input_element()["value"] == "hello中文", input_element()["value"]

print("== Escape blur change_action callback ==")
type_text("!")
key("Escape")
time.sleep(0.5)
assert input_result() == "change: hello中文!", input_result()
assert input_element()["value"] == "hello中文!", input_element()["value"]

print("== r-gpui type_text success, alias and clear ==")
result = call("/ui/render/r-gpui", "type_text", {"id": input_id, "text": "via RPC 文本"})
assert result["ok"] is True and result["typed"]["value"] == "via RPC 文本", result
assert input_element()["value"] == "via RPC 文本"
result = call("/ui/render/r-gpui", "type_text", {"element": input_id, "text": "alias works"})
assert result["typed"]["value"] == "alias works", result
assert input_element()["value"] == "alias works"
assert call("/ui/render/r-gpui", "screenshot", {"out": os.path.join(out_dir, "type_text.png")})["ok"]
result = call("/ui/render/r-gpui", "type_text", {"id": input_id, "text": ""})
assert result["typed"]["value"] == "", result
assert input_element()["value"] == ""

print("== r-gpui type_text error codes ==")
fail("/ui/render/r-gpui", "type_text", {"id": "remote:ui-demo/demo.panel:missing", "text": "x"}, "ELEMENT_NOT_FOUND")
fail("/ui/render/r-gpui", "type_text", {"id": button_id, "text": "x"}, "ELEMENT_NOT_EDITABLE")
fail("/ui/render/r-gpui", "type_text", {"id": input_id, "text": "line1\nline2"}, "UNSUPPORTED")
fail("/ui/render/r-gpui", "type_text", {"id": "", "text": "x"}, "BAD_REQUEST")
fail("/ui/render/r-gpui", "type_text", {"id": input_id, "text": "a\tb"}, "BAD_REQUEST")
fail("/ui/render/r-gpui", "click", {"id": input_id}, "CLICK_FAILED")

print("== clipboard select all / copy / cut / paste via real keys ==")
# Escape above blurred the input; click it again so real key events below
# exercise selection and clipboard shortcuts on a focused field.
run("xdotool", "mousemove", "--window", window, "1450", "630", delay=0.15)
run("xdotool", "click", "1", delay=0.35)
call("/ui/render/r-gpui", "type_text", {"id": input_id, "text": "abc 中文 def"})
# Shift+Left extends a real selection; typing replaces it.
key("shift+Left")
key("shift+Left")
key("shift+Left")
type_text("X")
assert input_element()["value"] == "abc 中文 X", input_element()["value"]
# Ctrl+A selects all, typing replaces the selection.
key("ctrl+a")
type_text("替换")
assert input_element()["value"] == "替换", input_element()["value"]
# Ctrl+C copies the selection; BackSpace clears; Ctrl+V pastes the clipboard text.
key("ctrl+a")
key("ctrl+c")
key("BackSpace")
assert input_element()["value"] == "", input_element()["value"]
key("ctrl+v")
time.sleep(0.3)
assert input_element()["value"] == "替换", input_element()["value"]
# Ctrl+X cuts the selection; Ctrl+V restores it.
key("ctrl+a")
key("ctrl+x")
time.sleep(0.3)
assert input_element()["value"] == "", input_element()["value"]
key("ctrl+v")
time.sleep(0.3)
assert input_element()["value"] == "替换", input_element()["value"]
print("  selection + Ctrl+A/C/V/X verified")

print("== settings close/reopen clears live input state ==")
call("/ui/render/r-gpui", "type_text", {"id": input_id, "text": "temporary"})
call("/ui/render/r-gpui", "click", {"id": "shell.settings.orb"})
time.sleep(0.5)
assert all(element["id"] != input_id for element in elements())
call("/ui/render/r-gpui", "click", {"id": "shell.settings.orb"})
time.sleep(0.6)
assert input_element()["value"] == ""

print("all text input GPUI checks passed")
PY
