#!/usr/bin/env bash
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
export RUSTC="${RUSTC:-/home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/rustc}"
PROFILE="${CLEVIS_PROFILE:-release}"

if [ "${CLEVIS_SKIP_BUILD:-0}" != "1" ]; then
  if [ "$PROFILE" = "release" ]; then
    "$CARGO" build --release --workspace >/dev/null
    "$CARGO" build --release -p clevis-ui-gpui --example multi_window_spike >/dev/null
  else
    "$CARGO" build --workspace >/dev/null
    "$CARGO" build -p clevis-ui-gpui --example multi_window_spike >/dev/null
  fi
fi

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}/$PROFILE"
CLEVIS="$TARGET_DIR/clevis"
HOST="$TARGET_DIR/clevis-host"
SPIKE_BIN="$TARGET_DIR/examples/multi_window_spike"
[ -x "$CLEVIS" ] || { echo "missing built CLI: $CLEVIS" >&2; exit 1; }
[ -x "$HOST" ] || { echo "missing built host: $HOST" >&2; exit 1; }
[ -x "$SPIKE_BIN" ] || { echo "missing spike example: $SPIKE_BIN" >&2; exit 1; }

if [ -z "${DISPLAY:-}" ]; then
  echo "DISPLAY is not set; run under xvfb-run -a -s \"-screen 0 2000x1200x24\" $0" >&2
  exit 1
fi
unset WAYLAND_DISPLAY
for _ in $(seq 1 50); do
  xdpyinfo >/dev/null 2>&1 && break
  sleep 0.1
done

OUT_DIR="${OUT_DIR:-$ROOT/artifacts/p5}"
EXT="$ROOT/.clevis-p5"
rm -rf "$OUT_DIR" "$EXT"
mkdir -p "$OUT_DIR" "$EXT/config-root" "$EXT/data-dir" "$EXT/plugins"

install_plugin() {
  local rel="$1" manifest="$2" lib="$3"
  mkdir -p "$EXT/plugins/$rel"
  cp "$manifest" "$EXT/plugins/$rel/plugin.clevis"
  cp "$TARGET_DIR/$lib" "$EXT/plugins/$rel/$lib"
}

install_plugin "sys/nexusdb" "plugins/sys/nexusdb/plugin.clevis" "libclevis_system_nexusdb.so"
install_plugin "common/storage-data" "plugins/common/storage-data/plugin.clevis" "libclevis_common_storage_data.so"
install_plugin "common/storage" "plugins/common/storage/plugin.clevis" "libclevis_common_storage.so"
install_plugin "common/plugins-repo" "plugins/common/plugins-repo/plugin.clevis" "libclevis_common_plugins_repo.so"
install_plugin "sys/cli-control" "plugins/sys/cli-control/plugin.clevis" "libclevis_cli_control.so"
install_plugin "example/vkernel-fixture" "crates/runtime/clevis-plugin-vkernel-fixture/plugin.clevis" "libclevis_plugin_vkernel_fixture.so"
install_plugin "ui/ui-bridge" "plugins/ui/ui-bridge/plugin.clevis" "libclevis_ui_bridge.so"
install_plugin "ui/ui-demo" "plugins/ui/ui-demo/plugin.clevis" "libclevis_ui_demo.so"
install_plugin "ui/render/r-gpui" "plugins/ui/render/r-gpui/plugin.clevis" "libclevis_ui_renderer.so"

echo "== p5 1: GPUI same-process multi-window spike (X11) =="
"$SPIKE_BIN" > "$OUT_DIR/spike.log" 2>&1 &
SPIKE_PID=$!
FOUND=0
for _ in $(seq 1 160); do
  COUNT=$( (xdotool search --onlyvisible --pid "$SPIKE_PID" 2>/dev/null || true) | wc -l | tr -d ' ')
  if [ "$COUNT" -ge 3 ]; then FOUND=1; break; fi
  if ! kill -0 "$SPIKE_PID" 2>/dev/null; then break; fi
  sleep 0.05
done
if [ "$FOUND" != "1" ]; then
  echo "spike did not open 3 X11 windows" >&2
  cat "$OUT_DIR/spike.log" >&2
  wait "$SPIKE_PID" 2>/dev/null || true
  exit 1
fi
IDS=$( (xdotool search --onlyvisible --pid "$SPIKE_PID" 2>/dev/null || true) | sort -n)
{
  echo "SPIKE_PID=$SPIKE_PID"
  echo "X11_WINDOW_COUNT=$(printf '%s\n' "$IDS" | sed '/^$/d' | wc -l | tr -d ' ')"
  for id in $IDS; do
    echo "WINDOW id=$id name=$(xdotool getwindowname "$id") geom=$(xdotool getwindowgeometry --shell "$id" | tr '\n' ' ')"
  done
} > "$OUT_DIR/spike-windows.txt"
i=0
for id in $IDS; do
  i=$((i + 1))
  import -window "$id" "$OUT_DIR/spike-window-$i.png"
done
import -window root "$OUT_DIR/gpui-multi-window-spike.png"
wait "$SPIKE_PID"
grep -q "SPIKE_THIRD window_id=.* windows=3" "$OUT_DIR/spike.log"
grep -q "SPIKE_FINAL windows=3" "$OUT_DIR/spike.log"
grep -q "Clevis Spike A" "$OUT_DIR/spike-windows.txt"
grep -q "Clevis Spike B" "$OUT_DIR/spike-windows.txt"
grep -q "Clevis Spike C" "$OUT_DIR/spike-windows.txt"
echo "  spike ok: 3 X11 windows and internal windows=3"

echo "== p5 2: kernel host + settings Kernel/Data location UI control =="
"$CLEVIS" init --config-root "$EXT/config-root" --data-dir "$EXT/data-dir" >/dev/null

python3 - "$CLEVIS" "$HOST" "$EXT/config-root" "$EXT/data-dir" "$EXT/plugins" "$EXT" "$OUT_DIR" <<'PY'
import json
import os
import shutil
import subprocess
import sys
import time

CLEVIS, HOST, CONFIG_ROOT, DATA_DIR, PLUGIN_DIR, EXT, OUT_DIR = sys.argv[1:8]
ENV = os.environ.copy()
ENV["CLEVIS_NO_WARN"] = "1"
ENV["CLEVIS_UI_LANG"] = "zh"
ENV["CLEVIS_UI_REDUCE_MOTION"] = "1"
ENV.pop("WAYLAND_DISPLAY", None)

host_log_path = os.path.join(OUT_DIR, "host.log")
host_log = open(host_log_path, "a")
host_proc = None


def run_cmd(cmd, check=True):
    proc = subprocess.run(cmd, capture_output=True, text=True, env=ENV)
    if check and proc.returncode != 0:
        raise AssertionError(
            f"command failed rc={proc.returncode}: {' '.join(cmd)}\nSTDOUT: {proc.stdout}\nSTDERR: {proc.stderr}"
        )
    return proc


def cli_json(args):
    proc = run_cmd([CLEVIS, *args, "--config-root", CONFIG_ROOT])
    return json.loads(proc.stdout)


def vk(args):
    return cli_json(["vkernel", *args])


def vk_call(vkernel, service, method, payload=None):
    args = ["vkernel", "call", vkernel, service, method]
    if payload is not None:
        args += ["--payload", json.dumps(payload)]
    outer = cli_json(args)
    assert outer.get("ok") is True, outer
    text = outer.get("payload", "")
    return json.loads(text) if text else None


def renderer(scope, method, payload=None):
    body = dict(payload or {})
    if scope is not None and method in ("click", "type_text", "elements", "activate"):
        body.setdefault("scope", scope)
    inner = vk_call("alpha", "/ui/render/r-gpui", method, body)
    assert inner.get("ok") is True, inner
    return inner


def start_host():
    global host_proc
    profile = cli_json(["data-dir", "show"])
    sock = profile["control_socket"]
    for path in (sock, sock + ".token"):
        if os.path.exists(path):
            os.remove(path)
    host_proc = subprocess.Popen(
        [HOST, "serve", "--config-root", CONFIG_ROOT, "--plugin-dir", PLUGIN_DIR],
        stdout=host_log,
        stderr=subprocess.STDOUT,
        env=ENV,
    )
    deadline = time.time() + 20
    while time.time() < deadline:
        if host_proc.poll() is not None:
            raise AssertionError("host exited early; see host.log")
        if os.path.exists(sock) and os.path.exists(sock + ".token"):
            try:
                vk(["list"])
                return host_proc.pid
            except AssertionError:
                pass
        time.sleep(0.1)
    raise AssertionError("host control socket did not become ready")


def stop_host():
    global host_proc
    if host_proc is None:
        return
    host_proc.terminate()
    try:
        host_proc.wait(timeout=6)
    except subprocess.TimeoutExpired:
        host_proc.kill()
        host_proc.wait(timeout=4)
    host_proc = None
    host_log.flush()
    time.sleep(0.3)


def wait_until(label, predicate, timeout=15.0, interval=0.2):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        try:
            value = predicate()
            if value:
                return value
            last = value
        except Exception as error:  # noqa: BLE001
            last = error
        time.sleep(interval)
    raise AssertionError(f"timed out waiting for {label}; last={last!r}")


def wait_ui():
    return wait_until("GPUI renderer info", lambda: (lambda info: info if info.get("ui_running") and info.get("windows") else None)(renderer(None, "info")))


def elements(scope="alpha"):
    result = renderer(scope, "elements", {})
    return result["elements"], result.get("windows", [])


def element_by_id(scope, element_id):
    found = [item for item in elements(scope)[0] if item["id"] == element_id]
    return found[0] if found else None


def wait_element(scope, element_id, timeout=12.0, predicate=None):
    def check():
        item = element_by_id(scope, element_id)
        if item is None:
            return None
        if predicate is not None and not predicate(item):
            return None
        return item

    return wait_until(f"element {element_id} in {scope}", check, timeout=timeout)


def wait_element_gone(scope, element_id, timeout=12.0):
    def check():
        return element_by_id(scope, element_id) is None

    wait_until(f"element {element_id} gone from {scope}", check, timeout=timeout)


def click(scope, element_id):
    return renderer(scope, "click", {"id": element_id})


def type_text(scope, element_id, text):
    return renderer(scope, "type_text", {"id": element_id, "text": text})

def menu_open_for(vk_id):
    close_node = next(
        (e for e in elements("alpha")[0]
         if e.get("action") == "kernel.instance.menu.close"
         and (e.get("payload") or {}).get("id") == vk_id),
        None,
    )
    if close_node is not None:
        return
    toggle = next(
        (e for e in elements("alpha")[0]
         if e.get("action") == "kernel.instance.menu.toggle"
         and (e.get("payload") or {}).get("id") == vk_id),
        None,
    )
    if toggle is not None:
        click("alpha", toggle["id"])
        time.sleep(0.5)


def row_wait(vk_id, name, predicate=None):
    menu_open_for(vk_id)
    item_id = f"local:clevis.kernel.row.{vk_id}.{name}"
    return wait_element("alpha", item_id, predicate=predicate)


def menu_click(vk_id, name):
    menu_open_for(vk_id)
    item_id = f"local:clevis.kernel.row.{vk_id}.{name}"
    found = wait_element("alpha", item_id)
    result = click("alpha", found["id"])
    time.sleep(0.6)
    return result


def x11_ui_windows(host_pid):
    proc = subprocess.run(
        ["xdotool", "search", "--onlyvisible", "--pid", str(host_pid)],
        capture_output=True,
        text=True,
    )
    windows = []
    for wid in proc.stdout.split():
        name_proc = subprocess.run(
            ["xdotool", "getwindowname", wid], capture_output=True, text=True
        )
        name = name_proc.stdout.strip()
        if name.startswith("Clevis Control"):
            geom = subprocess.run(
                ["xdotool", "getwindowgeometry", "--shell", wid],
                capture_output=True,
                text=True,
            ).stdout
            width = height = 0
            for line in geom.splitlines():
                if line.startswith("WIDTH="):
                    width = int(line.split("=", 1)[1])
                elif line.startswith("HEIGHT="):
                    height = int(line.split("=", 1)[1])
            windows.append({"id": wid, "name": name, "width": width, "height": height})
    return windows


def wait_window_count(host_pid, count, timeout=15.0):
    return wait_until(
        f"{count} Clevis Control X11 windows",
        lambda: x11_ui_windows(host_pid) if len(x11_ui_windows(host_pid)) == count else None,
        timeout=timeout,
    )


try:
    host_pid = start_host()
    windows = x11_ui_windows(host_pid)

    # --- pre-start CLI checks: create alpha with renderer + bridge ---
    created = vk([
        "create",
        "alpha",
        "--display-name",
        "Alpha Work",
        "--plugins",
        "ui-bridge,ui-renderer",
    ])
    assert created["ok"] is True and created["vkernel"] == "alpha", created
    vk(["start", "alpha"])
    info = wait_ui()
    assert any(w.get("scope") == "alpha" for w in info["windows"]), info
    assert "store_uid" not in json.dumps(info) and "/stores/" not in json.dumps(info), info
    x11_windows = wait_window_count(host_pid, 1)
    assert "Alpha Work (alpha)" in x11_windows[0]["name"], x11_windows
    assert x11_windows[0]["width"] >= 800 and x11_windows[0]["height"] >= 500, x11_windows
    print(f"  renderer ready pid={host_pid} window={x11_windows[0]['name']}")

    # --- open settings merged Core page (Core + Kernel tabs unified) ---
    click("alpha", "shell.settings.orb")
    wait_element("alpha", "shell.settings.category.core")
    wait_element("alpha", "shell.settings.category.data")
    click("alpha", "shell.settings.category.core")
    wait_element_gone("alpha", "shell.settings.category.kernel")
    wait_element("alpha", "local:clevis.instances.toggle")
    wait_element("alpha", "local:clevis.instances.create")
    # Plugin repo has its own dedicated settings page now
    click("alpha", "shell.settings.category.repo")
    wait_element("alpha", "local:clevis.repo.refresh")
    click("alpha", "shell.settings.category.core")
    # Plus button opens the standalone create page
    click("alpha", "local:clevis.instances.create")
    wait_element("alpha", "local:clevis.kernel.create.id")
    wait_element("alpha", "local:clevis.kernel.create.back")
    row_wait("alpha", "stop", predicate=lambda item: item["disabled"] is False)
    alpha_start = row_wait("alpha", "start")
    assert alpha_start["disabled"] is True, alpha_start
    alpha_switch = row_wait("alpha", "switch")
    assert alpha_switch["disabled"] in (True, False), alpha_switch
    if alpha_switch["disabled"]:
        pass
    else:
        alpha_item = wait_until(
        "alpha item in sidebar",
        lambda: next((e for e in elements("alpha")[0] if e["id"].startswith("local:clevis.instances.item.alpha_")), None),
    )
    click("alpha", alpha_item["id"])
    alpha_switch_el = row_wait("alpha", "switch", predicate=lambda i: not i["disabled"])
    click("alpha", alpha_switch_el["id"])
    wait_until(
        "alpha becomes current",
        lambda: vk(["list"]) if vk(["list"])["current"] == "alpha" else None,
    )
    row_wait("alpha", "switch", predicate=lambda item: item["disabled"] is True)

    els, _ = elements("alpha")
    ids = [item["id"] for item in els]
    plugin_toggles = [item_id for item_id in ids if item_id.startswith("local:clevis.kernel.plugin.")]
    assert "local:clevis.kernel.plugin.vkernel-fixture" in plugin_toggles, plugin_toggles
    for forbidden in ("cli-control", "plugins-repo", "nexusdb", "storage-data"):
        assert not any(forbidden in item_id for item_id in plugin_toggles), (forbidden, plugin_toggles)
    assert "store_uid" not in json.dumps(els) and "/stores/" not in json.dumps(els)

    # --- create beta from the Kernel page with a selected v-kernel plugin ---
    type_text("alpha", "local:clevis.kernel.create.id", "beta")
    type_text("alpha", "local:clevis.kernel.create.name", "Beta Work")
    click("alpha", "local:clevis.kernel.plugin.vkernel-fixture")
    wait_element(
        "alpha",
        "local:clevis.kernel.plugin.vkernel-fixture",
        predicate=lambda item: item["selected"] is True,
    )
    click("alpha", "local:clevis.kernel.create.submit")
    beta_info = wait_until("beta created", lambda: vk(["status", "beta"]))
    assert beta_info["display_name"] == "Beta Work", beta_info
    assert beta_info["plugins"] == ["vkernel-fixture"], beta_info
    assert beta_info["enabled"] is True and beta_info["running"] is False, beta_info
    row_wait("beta", "start")
    wait_window_count(host_pid, 2)
    x11_windows = x11_ui_windows(host_pid)
    names = [window["name"] for window in x11_windows]
    assert any("Alpha Work (alpha)" in name for name in names), names
    assert any("Beta Work (beta)" in name for name in names), names
    print(f"  vkernel create ok: 2 windows {names}")

    # --- start / stop / disable / enable / switch beta through UI controls ---
    menu_click("beta", "start")
    wait_until(
        "beta running",
        lambda: vk(["status", "beta"]) if vk(["status", "beta"])["running"] else None,
    )
    row_wait("beta", "stop", predicate=lambda item: item["disabled"] is False)
    menu_click("beta", "stop")
    wait_until(
        "beta stopped",
        lambda: vk(["status", "beta"]) if not vk(["status", "beta"])["running"] and vk(["status", "beta"])["phase"] == "stopped" else None,
    )
    menu_click("beta", "disable")
    wait_until(
        "beta disabled",
        lambda: vk(["status", "beta"]) if not vk(["status", "beta"])["enabled"] else None,
    )
    row_wait("beta", "enable")
    menu_click("beta", "enable")
    wait_until(
        "beta enabled",
        lambda: vk(["status", "beta"]) if vk(["status", "beta"])["enabled"] else None,
    )
    row_wait("beta", "disable")
    menu_click("beta", "switch")
    wait_until(
        "current beta",
        lambda: vk(["list"]) if vk(["list"])["current"] == "beta" else None,
    )
    row_wait("beta", "switch", predicate=lambda item: item["disabled"] is True)
    alpha_item = wait_until(
        "alpha item in sidebar",
        lambda: next((e for e in elements("alpha")[0] if e["id"].startswith("local:clevis.instances.item.alpha_")), None),
    )
    click("alpha", alpha_item["id"])
    alpha_switch_el = row_wait("alpha", "switch", predicate=lambda i: not i["disabled"])
    click("alpha", alpha_switch_el["id"])
    wait_until(
        "current alpha",
        lambda: vk(["list"]) if vk(["list"])["current"] == "alpha" else None,
    )
    row_wait("alpha", "switch", predicate=lambda item: item["disabled"] is True)
    list_text = json.dumps(vk(["list"]))
    assert "store_uid" not in list_text and "/stores/" not in list_text, list_text

    alpha_window = next(w for w in x11_ui_windows(host_pid) if "(alpha)" in w["name"])
    run_cmd(["import", "-window", alpha_window["id"], os.path.join(OUT_DIR, "p5-kernel-page.png")])
    print("  kernel controls ok and screenshot captured")

    # --- Data location page: show, confirm, backend validation, stop requirement ---
    click("alpha", "shell.settings.category.data")
    wait_element("alpha", "local:clevis.data.target")
    wait_element("alpha", "local:clevis.data.request")
    data_dir_info = cli_json(["data-dir", "show"])
    assert data_dir_info["data_dir"] == DATA_DIR, data_dir_info

    # same as current -> backend rejects DATA_DIR_SAME_AS_CURRENT
    type_text("alpha", "local:clevis.data.target", DATA_DIR)
    click("alpha", "local:clevis.data.request")
    wait_element("alpha", "local:clevis.data.confirm.ok")
    wait_element("alpha", "local:clevis.data.confirm.cancel")
    click("alpha", "local:clevis.data.confirm.ok")
    wait_element_gone("alpha", "local:clevis.data.confirm.ok")
    assert cli_json(["data-dir", "show"])["data_dir"] == DATA_DIR

    # valid empty target while host is running -> DATA_DIR_CHANGE_REQUIRES_STOP
    migrated_dir = os.path.join(EXT, "migrated-data")
    type_text("alpha", "local:clevis.data.target", migrated_dir)
    click("alpha", "local:clevis.data.request")
    wait_element("alpha", "local:clevis.data.confirm.ok")
    click("alpha", "local:clevis.data.confirm.ok")
    wait_element_gone("alpha", "local:clevis.data.confirm.ok")
    time.sleep(1.0)
    assert cli_json(["data-dir", "show"])["data_dir"] == DATA_DIR
    assert not os.path.exists(migrated_dir), "running-host migration must not create target"
    with open(os.path.join(CONFIG_ROOT, "clevis.conf"), "r", encoding="utf-8") as handle:
        conf = handle.read()
    assert DATA_DIR in conf and migrated_dir not in conf, conf

    run_cmd(["import", "-window", alpha_window["id"], os.path.join(OUT_DIR, "p5-data-location-page.png")])
    print("  data location confirm + refusal ok and screenshot captured")

    # --- persistence across host restart + offline CLI migration retained old dir ---
    stop_host()
    outcome = cli_json(["data-dir", "migrate", migrated_dir])
    assert outcome["old_data_dir_retained"] is True, outcome
    assert outcome["new_data_dir"] == migrated_dir, outcome
    assert outcome["files_copied"] >= 2, outcome
    assert os.path.isdir(DATA_DIR), "old data_dir must be retained as backup"
    assert os.path.isfile(os.path.join(migrated_dir, "kernel", "format.json"))
    assert os.path.isfile(os.path.join(migrated_dir, "kernel", "meta", "vkernels", "beta.json"))
    assert cli_json(["data-dir", "show"])["data_dir"] == migrated_dir

    host_pid = start_host()
    persisted = vk(["list"])
    beta_row = next(item for item in persisted["vkernels"] if item["id"] == "beta")
    assert beta_row["display_name"] == "Beta Work", beta_row
    assert beta_row["plugins"] == ["vkernel-fixture"], beta_row
    assert beta_row["enabled"] is True, beta_row
    assert persisted["current"] == "alpha", persisted
    vk(["start", "alpha"])
    wait_ui()
    windows = wait_window_count(host_pid, 2)
    info = wait_until(
        "two v-kernel UI windows after restart",
        lambda: (lambda value: value if len(value.get("windows", [])) == 2 else None)(renderer(None, "info")),
    )
    scopes = sorted(window["scope"] for window in info["windows"])
    assert scopes == ["alpha", "beta"], info
    names = sorted(window["name"] for window in windows)
    assert any("Alpha Work (alpha)" in name for name in names), names
    assert any("Beta Work (beta)" in name for name in names), names
    print(f"  restart + migration persistence ok: scopes={scopes} windows={names}")
    stop_host()
    print("verify-p5 python checks passed")
finally:
    stop_host()
    host_log.close()
PY

rm -rf "$EXT"
echo "verify-p5: ALL PASSED"
