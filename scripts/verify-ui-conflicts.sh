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
export RUSTC

if [ "${CLEVIS_SKIP_BUILD:-0}" != "1" ]; then
  "$CARGO" build --release -p clevis-cli -p clevis-host -p clevis-system-nexusdb -p clevis-ui-bridge >/dev/null
fi

EXT="$ROOT/.clevis-ui-conflict"
rm -rf "$EXT"
mkdir -p "$EXT/plugins/sys/nexusdb" "$EXT/plugins/sys/cli-control" \
  "$EXT/plugins/ui/ui-bridge" "$EXT/data" "$EXT/keys"

cp plugins/sys/nexusdb/plugin.clevis "$EXT/plugins/sys/nexusdb/"
ln -sf "$ROOT/target/release/libclevis_system_nexusdb.so" "$EXT/plugins/sys/nexusdb/"
cp plugins/sys/cli-control/plugin.clevis "$EXT/plugins/sys/cli-control/"
ln -sf "$ROOT/target/release/libclevis_cli_control.so" "$EXT/plugins/sys/cli-control/"
cp plugins/ui/ui-bridge/plugin.clevis "$EXT/plugins/ui/ui-bridge/"
ln -sf "$ROOT/target/release/libclevis_ui_bridge.so" "$EXT/plugins/ui/ui-bridge/"

SOCK="$EXT/control.sock"
cat > "$EXT/clevis.conf" <<EOF
plugin_dir $EXT/plugins
data_dir $EXT/data
control_socket $SOCK
trust_policy permissive
trusted_keys $EXT/keys
EOF

./target/release/clevis-host serve --config "$EXT/clevis.conf" > "$EXT/host.log" 2>&1 &
HOST_PID=$!
trap 'kill "$HOST_PID" 2>/dev/null || true' EXIT
for _ in $(seq 1 80); do
  [ -S "$SOCK" ] && break
  sleep 0.1
done
if [ ! -S "$SOCK" ]; then
  cat "$EXT/host.log" >&2
  exit 1
fi

./target/release/clevis grant plugin-a /ui/bridge --socket "$SOCK" >/dev/null
./target/release/clevis grant plugin-b /ui/bridge --socket "$SOCK" >/dev/null

python3 - "$EXT" <<'PY'
import json
import pathlib
import subprocess
import sys

root = pathlib.Path(sys.argv[1])
cli = './target/release/clevis'
sock = str(root / 'control.sock')

def contribution(surface_id, order):
    return {
        'protocol': 1,
        'surface_id': surface_id,
        'title': surface_id,
        'window': 'main',
        'slot': 'center',
        'order': order,
        'root': {
            'type': 'text',
            'id': 'message',
            'text': surface_id,
            'style': 'body',
        },
    }

def call(method, payload, caller):
    return subprocess.run(
        [cli, 'call', '/ui/bridge', method, '--payload', json.dumps(payload), '--as', caller, '--socket', sock],
        text=True,
        capture_output=True,
    )

def inner(result):
    assert result.returncode == 0, result.stderr
    return json.loads(json.loads(result.stdout)['payload'])

first = {'contribution': contribution('alpha', 10), 'instance_token': None}
second = {'contribution': contribution('beta', 10), 'instance_token': None}

assert inner(call('publish', first, 'plugin-a'))['surface_id'] == 'alpha'
check = inner(call('check', {'contribution': second['contribution']}, 'plugin-b'))
assert check['ok'] is False, check
assert check['conflict']['owner'] == 'plugin-a', check
assert check['conflict']['surface_id'] == 'alpha', check
assert check['conflict']['slot'] == 'center', check
assert check['conflict']['order'] == 10, check

conflict = call('publish', second, 'plugin-b')
assert conflict.returncode != 0, conflict.stdout
assert 'MOUNT_CONFLICT' in conflict.stderr, conflict.stderr

second['contribution']['order'] = 11
assert inner(call('check', {'contribution': second['contribution']}, 'plugin-b'))['ok'] is True
assert inner(call('publish', second, 'plugin-b'))['surface_id'] == 'beta'

# Settings mounts are scoped by category: the same slot/order can coexist in
# different settings categories, while the same category still conflicts.
def settings_surface(surface_id, category):
    doc = contribution(surface_id, 10)
    doc['window'] = 'settings'
    if category is not None:
        doc['category'] = category
    return doc

assert inner(call('publish', {'contribution': settings_surface('settings-tools', 'tools'), 'instance_token': None}, 'plugin-a'))['surface_id'] == 'settings-tools'
plugins_doc = settings_surface('settings-plugins', 'plugins')
assert inner(call('check', {'contribution': plugins_doc}, 'plugin-b'))['ok'] is True
assert inner(call('publish', {'contribution': plugins_doc, 'instance_token': None}, 'plugin-b'))['surface_id'] == 'settings-plugins'

legacy_core = settings_surface('settings-core', 'core')
assert inner(call('publish', {'contribution': legacy_core, 'instance_token': None}, 'plugin-a'))['surface_id'] == 'settings-core'
legacy_default = settings_surface('settings-legacy', None)
assert inner(call('check', {'contribution': legacy_default}, 'plugin-b'))['ok'] is False
legacy_conflict = call('publish', {'contribution': legacy_default, 'instance_token': None}, 'plugin-b')
assert legacy_conflict.returncode != 0 and 'MOUNT_CONFLICT' in legacy_conflict.stderr, legacy_conflict.stderr

same_category = settings_surface('settings-tools-2', 'tools')
same_conflict = call('publish', {'contribution': same_category, 'instance_token': None}, 'plugin-b')
assert same_conflict.returncode != 0 and 'MOUNT_CONFLICT' in same_conflict.stderr, same_conflict.stderr

# Updating the existing owner/surface remains valid at the same mount.
first['contribution']['root']['text'] = 'alpha updated'
assert inner(call('publish', first, 'plugin-a'))['surface_id'] == 'alpha'
print('ui bridge mount conflict verification passed')
PY
