#!/usr/bin/env bash
# LEGACY: exercises removed HostSystem control flows; not yet migrated to Kernel-only serve (not run by CI/release).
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
RUSTDOC="${RUSTDOC:-/home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/rustdoc}"
export RUSTC RUSTDOC

if [ "${CLEVIS_SKIP_BUILD:-0}" != "1" ]; then
  "$CARGO" build --release \
    -p clevis-cli -p clevis-host -p clevis-system-nexusdb \
    -p clevis-ui-bridge -p clevis-ui-demo >/dev/null
fi

UI="$ROOT/.clevis-ui"
rm -rf "$UI"
mkdir -p "$UI/plugins/sys/nexusdb" "$UI/plugins/ui/ui-bridge" "$UI/plugins/ui/ui-demo" "$UI/data"

cp plugins/sys/nexusdb/plugin.clevis "$UI/plugins/sys/nexusdb/"
ln -sf "$ROOT/target/release/libclevis_system_nexusdb.so" "$UI/plugins/sys/nexusdb/"
cp plugins/ui/ui-bridge/plugin.clevis "$UI/plugins/ui/ui-bridge/"
ln -sf "$ROOT/target/release/libclevis_ui_bridge.so" "$UI/plugins/ui/ui-bridge/"
cp plugins/ui/ui-demo/plugin.clevis "$UI/plugins/ui/ui-demo/"
ln -sf "$ROOT/target/release/libclevis_ui_demo.so" "$UI/plugins/ui/ui-demo/"

export CLEVIS_UI_PLUGIN_DIR="$UI/plugins"
export CLEVIS_UI_DATA_DIR="$UI/data"
export CLEVIS_UI_SOCKET="$UI/control.sock"
export SOCK="$CLEVIS_UI_SOCKET"
export UI_CLI="$ROOT/target/release/clevis"

cat > "$UI/clevis.conf" <<'EOF'
plugin_dir ${CLEVIS_UI_PLUGIN_DIR}
data_dir ${CLEVIS_UI_DATA_DIR}
control_socket ${CLEVIS_UI_SOCKET}
db_shards 1
retire_delay_ms 100
drain_timeout_ms 1000
EOF

./target/release/clevis-host serve --config "$UI/clevis.conf" > "$UI/host.log" 2>&1 &
HOST_PID=$!
cleanup() {
  kill "$HOST_PID" 2>/dev/null || true
  wait "$HOST_PID" 2>/dev/null || true
  rm -rf "$UI"
}
trap cleanup EXIT

for _ in $(seq 1 60); do
  [ -S "$SOCK" ] && break
  sleep 0.1
done
if [ ! -S "$SOCK" ]; then
  cat "$UI/host.log" >&2
  exit 1
fi

python3 - <<'PY'
import json
import os
import subprocess
import time

CLI = os.environ["UI_CLI"]
SOCK = os.environ["SOCK"]


def raw_call(service, method, payload, caller="cli"):
    return subprocess.run(
        [
            CLI,
            "call",
            service,
            method,
            "--as",
            caller,
            "--payload",
            json.dumps(payload),
            "--socket",
            SOCK,
        ],
        capture_output=True,
        text=True,
    )


def call(service, method, payload, caller="cli"):
    proc = raw_call(service, method, payload, caller)
    if proc.returncode != 0:
        raise AssertionError(
            f"{service}.{method} as {caller} failed: {proc.stdout} {proc.stderr}"
        )
    outer = json.loads(proc.stdout)
    assert outer.get("ok") is True, outer
    return json.loads(outer["payload"])


def call_fail(service, method, payload, caller="cli", needle=None):
    proc = raw_call(service, method, payload, caller)
    assert proc.returncode != 0, (
        f"{service}.{method} as {caller} unexpectedly succeeded: {proc.stdout}"
    )
    output = proc.stdout + proc.stderr
    if needle is not None:
        assert needle.lower() in output.lower(), f"expected {needle!r} in {output!r}"
    return output


def walk(node):
    yield node
    for child in node.get("children", []):
        yield from walk(child)


def field(surface, node_id, key):
    for node in walk(surface["contribution"]["root"]):
        if node.get("id") == node_id:
            return node.get(key)
    raise AssertionError(f"missing node {node_id}")


def run_cli(args):
    proc = subprocess.run(
        [CLI, *args, "--socket", SOCK], capture_output=True, text=True
    )
    if proc.returncode != 0:
        raise AssertionError(
            f"clevis {' '.join(args)} failed: {proc.stdout} {proc.stderr}"
        )
    return proc.stdout


print("== ui 1: startup before grants leaves no surfaces ==")
snap0 = call("/ui/bridge", "sync", {})
assert snap0["protocol"] == 1 and snap0["changed"] is True
assert snap0["surfaces"] == [], snap0["surfaces"]
assert isinstance(snap0["bridge_id"], str) and snap0["bridge_id"]

print("== ui 2: contributor publishes after grant and reload ==")
run_cli(["grant", "ui-bridge", "/ui"])
run_cli(["grant", "ui-demo", "/ui/bridge"])
run_cli(["grant", "plugin-b", "/ui/bridge"])
reload_output = run_cli(["plugin", "reload", "ui-demo"])
assert '"status":"committed"' in reload_output, reload_output
snap = call("/ui/bridge", "sync", {})
assert snap["changed"] is True and len(snap["surfaces"]) == 1
surface = snap["surfaces"][0]
assert surface["owner"] == "ui-demo"
assert surface["seq"] == 1
assert surface["contribution"]["surface_id"] == "demo.panel"
assert surface["contribution"]["slot"] == "right"
assert field(surface, "ui-demo.clicks", "value") == "0"
assert "Published through /ui/bridge" in field(surface, "ui-demo.status", "value")
bridge_id = snap["bridge_id"]
print(f"  bridge {bridge_id} seq {snap['seq']} owner {surface['owner']}")

print("== ui 2b: reloading a publishing contributor preserves its surface ==")
reload_output = run_cli(["plugin", "reload", "ui-demo"])
assert '"status":"committed"' in reload_output, reload_output
# Waiting past retire_delay lets the old generation's deactivate run; its
# instance token must not delete the replacement generation's surface.
time.sleep(0.5)
snap = call("/ui/bridge", "sync", {})
assert [s["owner"] for s in snap["surfaces"]] == ["ui-demo"], snap["surfaces"]
surface = snap["surfaces"][0]
assert field(surface, "ui-demo.clicks", "value") == "0"
surface_seq = surface["seq"]
bridge_seq = snap["seq"]

print("== ui 3: renderer role and contributor role separation ==")
call_fail("/ui/bridge", "sync", {}, caller="ui-demo", needle="permission")
call_fail("/ui/bridge", "publish", {}, caller="cli", needle="permission")
call_fail(
    "/ui/bridge",
    "publish",
    {"contribution": {}},
    caller="plugin-unlisted",
    needle="permission",
)
call_fail("/ui/bridge", "remove", {"surface_id": "demo.panel"}, caller="cli", needle="permission")

print("== ui 4: action callback updates the owned surface ==")
action = {
    "bridge_id": bridge_id,
    "owner": "ui-demo",
    "surface_id": "demo.panel",
    "seq": surface_seq,
    "node_id": "ui-demo.increment",
    "action": "increment",
}
response = call("/ui/bridge", "action", action)
assert response["ok"] is True and response["seq"] == bridge_seq + 1
assert response["result"] == {"clicks": 1}
changed = call(
    "/ui/bridge", "sync", {"bridge_id": bridge_id, "since_seq": bridge_seq}
)
assert changed["changed"] is True and changed["seq"] == bridge_seq + 1
updated = changed["surfaces"][0]
assert updated["seq"] == bridge_seq + 1
assert field(updated, "ui-demo.clicks", "value") == "1"
unchanged = call(
    "/ui/bridge", "sync", {"bridge_id": bridge_id, "since_seq": bridge_seq + 1}
)
assert unchanged["changed"] is False and unchanged["surfaces"] == []
stale = dict(action)
call_fail("/ui/bridge", "action", stale, needle="STALE_SURFACE")
bad_action = dict(action)
bad_action["seq"] = bridge_seq + 1
bad_action["action"] = "not_declared"
call_fail("/ui/bridge", "action", bad_action, needle="INVALID_ACTION")
reset_action = dict(bad_action)
reset_action["node_id"] = "ui-demo.reset"
reset_action["action"] = "reset"
reset = call("/ui/bridge", "action", reset_action)
assert reset["seq"] == bridge_seq + 2 and reset["result"] == {"clicks": 0}

print("== ui 5: a second contributor gets its own namespace and ownership ==")
other_doc = {
    "protocol": 1,
    "surface_id": "demo.panel",
    "title": "Plugin B",
    "window": "main",
    "slot": "left",
    "order": 5,
    "root": {
        "type": "panel",
        "id": "b.root",
        "title": "FROM PLUGIN B",
        "children": [
            {
                "type": "button",
                "id": "b.click",
                "label": "B Click",
                "action": "click",
            }
        ],
    },
}
published = call(
    "/ui/bridge", "publish", {"contribution": other_doc}, caller="plugin-b"
)
assert published["owner"] == "plugin-b"
assert published["seq"] == bridge_seq + 3
both = call("/ui/bridge", "sync", {})
owners = sorted(s["owner"] for s in both["surfaces"])
assert owners == ["plugin-b", "ui-demo"], owners
b_surface = next(s for s in both["surfaces"] if s["owner"] == "plugin-b")
assert b_surface["contribution"]["slot"] == "left"
action_b = {
    "bridge_id": bridge_id,
    "owner": "plugin-b",
    "surface_id": "demo.panel",
    "seq": b_surface["seq"],
    "node_id": "b.click",
    "action": "click",
}
call_fail("/ui/bridge", "action", action_b, needle="ACTION_UNAVAILABLE")
removed_b = call(
    "/ui/bridge", "remove", {"surface_id": "demo.panel"}, caller="plugin-b"
)
assert removed_b["removed"] is True
after_remove = call("/ui/bridge", "sync", {})
assert [s["owner"] for s in after_remove["surfaces"]] == ["ui-demo"]

print("== ui 6: invalid or spoofed contributions are rejected ==")
spoofed = dict(other_doc)
spoofed["owner"] = "ui-demo"
call_fail(
    "/ui/bridge",
    "publish",
    {"contribution": spoofed},
    caller="plugin-b",
    needle="BAD_REQUEST",
)
duplicate_ids = {
    "protocol": 1,
    "surface_id": "dup",
    "root": {
        "type": "column",
        "id": "root",
        "children": [
            {"type": "text", "id": "same", "text": "a"},
            {"type": "text", "id": "same", "text": "b"},
        ],
    },
}
call_fail(
    "/ui/bridge",
    "publish",
    {"contribution": duplicate_ids},
    caller="plugin-b",
    needle="BAD_REQUEST",
)
bad_version = dict(other_doc)
bad_version["protocol"] = 99
call_fail(
    "/ui/bridge",
    "publish",
    {"contribution": bad_version},
    caller="plugin-b",
    needle="BAD_REQUEST",
)

print("== ui 6b: text input submit and change actions update the surface ==")
snap = call("/ui/bridge", "sync", {})
bridge_id = snap["bridge_id"]
demo = next(s for s in snap["surfaces"] if s["owner"] == "ui-demo")
assert field(demo, "ui-demo.query", "type") == "text_input"
assert field(demo, "ui-demo.query", "label") == "Message"
assert field(demo, "ui-demo.query", "placeholder") == "Type and press Enter"
assert field(demo, "ui-demo.query", "value") is None
assert field(demo, "ui-demo.query", "action") == "query.submit"
assert field(demo, "ui-demo.query", "change_action") == "query.change"
assert field(demo, "ui-demo.query", "payload") == {"source": "ui-demo"}
assert field(demo, "ui-demo.query", "disabled") is False
assert field(demo, "ui-demo.input_result", "label") == "Last input"
assert field(demo, "ui-demo.input_result", "value") == "(none)"

bridge_seq = snap["seq"]
submit_action = {
    "bridge_id": bridge_id,
    "owner": "ui-demo",
    "surface_id": "demo.panel",
    "seq": demo["seq"],
    "node_id": "ui-demo.query",
    "action": "query.submit",
    "value": "hello input",
}
response = call("/ui/bridge", "action", submit_action)
assert response["ok"] is True and response["seq"] == bridge_seq + 1
assert response["result"] == {
    "action": "query.submit",
    "value": "hello input",
    "payload": {"source": "ui-demo"},
}, response["result"]
snap = call("/ui/bridge", "sync", {})
assert snap["seq"] == bridge_seq + 1
demo = next(s for s in snap["surfaces"] if s["owner"] == "ui-demo")
assert demo["seq"] == bridge_seq + 1
assert "hello input" in field(demo, "ui-demo.input_result", "value")
assert field(demo, "ui-demo.input_result", "value") == "submit: hello input"

bridge_seq = snap["seq"]
change_action = dict(submit_action)
change_action["seq"] = demo["seq"]
change_action["action"] = "query.change"
change_action["value"] = "draft text"
response = call("/ui/bridge", "action", change_action)
assert response["ok"] is True and response["seq"] == bridge_seq + 1
assert response["result"] == {"changed": "draft text"}, response["result"]
snap = call("/ui/bridge", "sync", {})
assert snap["seq"] == bridge_seq + 1
demo = next(s for s in snap["surfaces"] if s["owner"] == "ui-demo")
assert demo["seq"] == bridge_seq + 1
assert "draft text" in field(demo, "ui-demo.input_result", "value")
assert field(demo, "ui-demo.input_result", "value") == "change: draft text"

input_action = {
    "bridge_id": bridge_id,
    "owner": "ui-demo",
    "surface_id": "demo.panel",
    "seq": demo["seq"],
    "node_id": "ui-demo.query",
    "action": "query.submit",
}
missing_value = dict(input_action)
call_fail("/ui/bridge", "action", missing_value, needle="BAD_REQUEST")
number_value = dict(input_action)
number_value["value"] = 42
call_fail("/ui/bridge", "action", number_value, needle="BAD_REQUEST")
object_value = dict(input_action)
object_value["value"] = {"x": 1}
call_fail("/ui/bridge", "action", object_value, needle="BAD_REQUEST")
undeclared = dict(input_action)
undeclared["action"] = "query.delete_all"
undeclared["value"] = "hello input"
call_fail("/ui/bridge", "action", undeclared, needle="INVALID_ACTION")
stale = dict(input_action)
stale["seq"] = demo["seq"] - 1
stale["value"] = "hello input"
call_fail("/ui/bridge", "action", stale, needle="STALE_SURFACE")

after_failures = call("/ui/bridge", "sync", {})
assert after_failures["seq"] == snap["seq"]
demo = next(s for s in after_failures["surfaces"] if s["owner"] == "ui-demo")
assert demo["seq"] == snap["seq"]
assert field(demo, "ui-demo.input_result", "value") == "change: draft text"

print("== ui 7: unload removes the contributor surfaces ==")
proc = subprocess.run(
    [CLI, "plugin", "unload", "ui-demo", "--force", "--socket", SOCK],
    capture_output=True,
    text=True,
)
if proc.returncode != 0:
    raise AssertionError(f"unload ui-demo failed: {proc.stdout} {proc.stderr}")

deadline = time.time() + 3.0
remaining = None
while time.time() < deadline:
    snap = call("/ui/bridge", "sync", {})
    remaining = [s["owner"] for s in snap["surfaces"]]
    if remaining == []:
        break
    time.sleep(0.1)
assert remaining == [], remaining
print("all ui-bridge checks passed")
PY

