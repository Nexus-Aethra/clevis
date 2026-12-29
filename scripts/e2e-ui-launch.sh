#!/usr/bin/env bash
# LEGACY: exercises removed HostSystem control flows; not yet migrated to Kernel-only serve (not run by CI/release).
# Real GPUI acceptance for the Launch Guides settings category:
# category discovery, empty state, launch entry metadata, UI package generation
# through host control, error feedback on a disabled entry, and autostart toggle.
#
# Requires X11 display (run with xvfb-run in display-less environments):
#   xvfb-run -a -s "-screen 0 2000x1200x24" ./scripts/e2e-ui-launch.sh
#
# Artifacts land in ${OUT_DIR:-artifacts/ui-launch}: launch-empty.png, launch.png,
# launch-error.png, host.log.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ -z "${CARGO:-}" ]; then
  if [ -x /home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/cargo ]; then
    CARGO=/home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/cargo
  else
    CARGO="$(command -v cargo)"
  fi
fi
RUSTC="${RUSTC:-/home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/rustc}"
export RUSTC

TARGET="${CLEVIS_TARGET_DIR:-$ROOT/target/release}"
OUT_DIR="${OUT_DIR:-$ROOT/artifacts/ui-launch}"
RUN_DIR="${RUN_DIR:-/tmp/clevis-ui-launch-e2e-$$}"

if [ -z "${DISPLAY:-}" ]; then
  echo "DISPLAY is not set; run under xvfb-run -a -s \"2000x1200x24\" $0" >&2
  exit 1
fi
unset WAYLAND_DISPLAY

if ! command -v python3 >/dev/null 2>&1; then
  echo "python3 is required" >&2
  exit 1
fi

if [ "${CLEVIS_SKIP_BUILD:-0}" != "1" ]; then
  "$CARGO" build --release \
    -p clevis-cli -p clevis-host -p clevis-system-nexusdb \
    -p clevis-common-storage -p clevis-common-registry -p clevis-ui-renderer >/dev/null
fi

CLEVIS="$TARGET/clevis"
HOST="$TARGET/clevis-host"
for artifact in clevis clevis-host libclevis_system_nexusdb.so \
                libclevis_common_storage.so libclevis_common_registry.so \
                libclevis_ui_renderer.so; do
  if [ ! -e "$TARGET/$artifact" ]; then
    echo "missing $TARGET/$artifact; build release artifacts first" >&2
    exit 1
  fi
done

rm -rf "$RUN_DIR" "$OUT_DIR"
mkdir -p "$OUT_DIR" "$RUN_DIR/plugins/sys/nexusdb" \
  "$RUN_DIR/plugins/common/storage" "$RUN_DIR/plugins/common/registry" \
  "$RUN_DIR/plugins/ui/render/r-gpui" "$RUN_DIR/data" "$RUN_DIR/entries"

cp plugins/sys/nexusdb/plugin.clevis "$RUN_DIR/plugins/sys/nexusdb/"
ln -sf "$TARGET/libclevis_system_nexusdb.so" "$RUN_DIR/plugins/sys/nexusdb/"
cp plugins/common/storage/plugin.clevis "$RUN_DIR/plugins/common/storage/"
ln -sf "$TARGET/libclevis_common_storage.so" "$RUN_DIR/plugins/common/storage/"
cp plugins/common/registry/plugin.clevis "$RUN_DIR/plugins/common/registry/"
ln -sf "$TARGET/libclevis_common_registry.so" "$RUN_DIR/plugins/common/registry/"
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

python3 - "$CLEVIS" "$SOCK" "$HOST_PID" "$OUT_DIR" "$RUN_DIR" <<'PY'
import json
import os
import pathlib
import struct
import subprocess
import sys
import time

cli, sock, host_pid, out_dir, run_dir = (
    sys.argv[1],
    sys.argv[2],
    int(sys.argv[3]),
    sys.argv[4],
    pathlib.Path(sys.argv[5]),
)
data_dir = run_dir / "data"
autostart_dir = data_dir / "autostart"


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


def run_cli(args):
    proc = subprocess.run([cli, *args, "--socket", sock], capture_output=True, text=True)
    if proc.returncode != 0:
        raise AssertionError(f"clevis {' '.join(args)} failed: {proc.stdout} {proc.stderr}")
    return proc.stdout


def elements():
    return call("/ui/render/r-gpui", "elements", {})["elements"]


def find_element(eid):
    for element in elements():
        if element["id"] == eid:
            return element
    return None


def wait_element(predicate, label, timeout=10.0):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        current = elements()
        last = current
        for element in current:
            if predicate(element):
                return element
        time.sleep(0.15)
    raise AssertionError(f"timed out waiting for {label}; elements={json.dumps(last, ensure_ascii=False)[:4000]}")


def write_entry(name, enabled, title, localized_title, description):
    def enc_str(value):
        raw = value.encode()
        return struct.pack("<Q", len(raw)) + raw

    entry = {
        "owner": "cli",
        "id": name,
        "kind": "launch",
        "title": title,
        "description": description,
        "icon": "package-demo",
        "target_service": "/demo/storage-demo",
        "target_method": "keys",
        "payload": list(enc_str("")),
        "order": 10,
        "enabled": enabled,
        "localized": [
            {"locale": "zh-CN", "title": localized_title, "description": description},
            {"locale": "en-US", "title": title, "description": description},
        ],
        "icon_png": [],
        "package": {
            "name": "clevis-entry-package-demo" if enabled else "clevis-entry-disabled-demo",
            "version": "0.1.0",
            "vendor": "Clevis",
            "homepage": "https://github.com/Nexus-Aethra/clevis",
            "license": "LicenseRef-Proprietary",
            "categories": "Utility;",
        },
        "socket": "",
    }
    path = run_dir / "entries" / f"{name}.json"
    path.write_text(json.dumps(entry, ensure_ascii=False, indent=2), encoding="utf-8")
    return path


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
call("/ui/render/r-gpui", "activate", {})
time.sleep(0.3)

print("== open settings and discover Launch Guides category ==")
call("/ui/render/r-gpui", "click", {"id": "shell.settings.orb"})
time.sleep(0.8)
category = wait_element(lambda e: e["id"] == "shell.settings.category.launch", "launch category button")
assert category["label"] == "Launch Guides", category
assert category["action"] == "admin.settings.category", category
assert category["payload"] == {"category": "launch"}, category
call("/ui/render/r-gpui", "click", {"id": "shell.settings.category.launch"})
wait_element(lambda e: e["id"] == "local:launch.refresh", "launch refresh button")
assert not any(e["id"].startswith("local:launch.entry.") for e in elements()), "empty launch page should have no entries"
assert call("/ui/render/r-gpui", "screenshot", {"out": os.path.join(out_dir, "launch-empty.png")})["ok"]

print("== register entries and verify metadata / packaged buttons ==")
enabled_path = write_entry(
    "package.demo",
    True,
    "Package Demo",
    "打包演示",
    "Launch the storage demo keys view",
)
disabled_path = write_entry(
    "disabled.demo",
    False,
    "Disabled Demo",
    "已禁用演示",
    "A disabled launch entry",
)
run_cli(["registry", "register", "--file", str(enabled_path)])
run_cli(["registry", "register", "--file", str(disabled_path)])

summary_id = "local:launch.entry.package.demo.summary"
summary = wait_element(lambda e: e["id"] == summary_id, "enabled entry summary", timeout=10.0)
assert summary["kind"] == "list_item", summary
assert summary["label"] == "Package Demo", summary
subtitle = summary.get("subtitle", "")
for needle in ["cli/package.demo", "/demo/storage-demo keys", "clevis-entry-package-demo 0.1.0", "Enabled", "Autostart off"]:
    assert needle in subtitle, f"missing {needle!r} in {subtitle!r}"

disabled_summary = wait_element(
    lambda e: e["id"] == "local:launch.entry.disabled.demo.summary",
    "disabled entry summary",
    timeout=10.0,
)
assert disabled_summary["label"] == "Disabled Demo", disabled_summary
disabled_subtitle = disabled_summary.get("subtitle", "")
for needle in ["cli/disabled.demo", "Disabled", "Autostart off"]:
    assert needle in disabled_subtitle, f"missing {needle!r} in {disabled_subtitle!r}"

for fmt in ["portable", "deb", "rpm", "windows"]:
    button = wait_element(
        lambda e, fmt=fmt: e["id"] == f"local:launch.entry.package.demo.package.{fmt}",
        f"package {fmt} button",
    )
    assert button["action"] == "launch.package", button
    assert button["payload"] == {"id": "package.demo", "format": fmt}, button
    assert button["disabled"] is False, button
enable_button = wait_element(
    lambda e: e["id"] == "local:launch.entry.package.demo.autostart.enable",
    "enable autostart button",
)
assert enable_button["action"] == "launch.autostart.enable", enable_button
assert enable_button["payload"] == {"id": "package.demo"}, enable_button
assert call("/ui/render/r-gpui", "screenshot", {"out": os.path.join(out_dir, "launch.png")})["ok"]

print("== package portable from UI through host control ==")
call("/ui/render/r-gpui", "click", {"id": "local:launch.entry.package.demo.package.portable"})
feedback = wait_element(
    lambda e: e["id"] == "local:launch.feedback" and "Built" in e.get("subtitle", ""),
    "package success feedback",
    timeout=30.0,
)
feedback_text = feedback.get("subtitle", "")
assert "portable" in feedback_text, feedback
assert ".tar.gz" in feedback_text, feedback
package_path = None
for token in feedback_text.replace("Built ", "").split("; "):
    if ":" in token:
        candidate = token.split(":", 1)[1].strip()
        if candidate.endswith(".tar.gz"):
            package_path = pathlib.Path(candidate)
            break
assert package_path is not None, feedback_text
assert package_path.is_file() and package_path.stat().st_size > 0, package_path
audit = json.loads(run_cli(["audit", "--action", "registry.package", "--limit", "20"]))
assert any(
    event.get("target") == "package.demo" and event.get("outcome") == "ok"
    for event in audit.get("events", [])
), audit
print(f"  built {package_path}")

print("== disabled entry surfaces a clear error without breaking UI or host ==")
call("/ui/render/r-gpui", "click", {"id": "local:launch.entry.disabled.demo.package.portable"})
error_feedback = wait_element(
    lambda e: e["id"] == "local:launch.feedback" and "failed" in e.get("subtitle", "").lower(),
    "package error feedback",
    timeout=20.0,
)
error_text = error_feedback.get("subtitle", "")
assert "disabled" in error_text.lower(), error_text
info = call("/ui/render/r-gpui", "info", {})
assert info.get("ui_running") is True, info
assert call("/ui/render/r-gpui", "screenshot", {"out": os.path.join(out_dir, "launch-error.png")})["ok"]

print("== autostart enable/disable from UI updates state and persisted record ==")
call("/ui/render/r-gpui", "click", {"id": "local:launch.entry.package.demo.autostart.enable"})
summary_on = wait_element(
    lambda e: e["id"] == summary_id and "Autostart on" in e.get("subtitle", ""),
    "autostart on summary",
    timeout=10.0,
)
assert "Enabled" in summary_on.get("subtitle", ""), summary_on
record_path = autostart_dir / "package.demo.json"
assert record_path.is_file(), record_path
record = json.loads(record_path.read_text(encoding="utf-8"))
assert record["entry_id"] == "package.demo" and record["source"] == "control", record
wait_element(
    lambda e: e["id"] == "local:launch.entry.package.demo.autostart.disable",
    "disable autostart button",
)
call("/ui/render/r-gpui", "click", {"id": "local:launch.entry.package.demo.autostart.disable"})
wait_element(
    lambda e: e["id"] == summary_id and "Autostart off" in e.get("subtitle", ""),
    "autostart off summary",
    timeout=10.0,
)
assert not record_path.exists(), record_path

print("== switching back to Core keeps existing pages intact ==")
call("/ui/render/r-gpui", "click", {"id": "shell.settings.category.core"})
wait_element(lambda e: e["id"] == "local:admin.top.refresh", "core refresh button")
assert not any(e["id"].startswith("local:launch.entry.") for e in elements())

print("all UI launch guides checks passed")
PY
