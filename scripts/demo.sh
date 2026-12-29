#!/usr/bin/env bash
# LEGACY: exercises removed HostSystem control flows; not yet migrated to Kernel-only serve (not run by CI/release).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

CARGO="${CARGO:-/home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/cargo}"
RUSTC="${RUSTC:-/home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/rustc}"
export RUSTC

"$CARGO" build --release -p clevis-cli

./target/release/clevis rpc generate plugins/example/plugin-a
./target/release/clevis rpc generate plugins/example/plugin-b
./target/release/clevis rpc generate plugins/example/storage-demo
./target/release/clevis rpc generate plugins/common/storage
./target/release/clevis rpc generate plugins/common/registry
./target/release/clevis rpc generate plugins/common/clevis-gateway
./target/release/clevis rpc generate plugins/example/gateway-client
./target/release/clevis rpc generate plugins/sys/cli-control
./target/release/clevis rpc generate plugins/sys/nexusdb
./target/release/clevis rpc generate plugins/ui/ui-bridge
./target/release/clevis rpc generate plugins/ui/ui-demo
./target/release/clevis rpc check plugins/example/plugin-a
./target/release/clevis rpc check plugins/example/plugin-b
./target/release/clevis rpc check plugins/example/storage-demo
./target/release/clevis rpc check plugins/common/storage
./target/release/clevis rpc check plugins/common/registry
./target/release/clevis rpc check plugins/common/clevis-gateway
./target/release/clevis rpc check plugins/example/gateway-client
./target/release/clevis rpc check plugins/sys/cli-control
./target/release/clevis rpc check plugins/sys/nexusdb
./target/release/clevis rpc check plugins/ui/ui-bridge
./target/release/clevis rpc check plugins/ui/ui-demo

"$CARGO" build --release --workspace

cp target/release/libclevis_plugin_a.so target/release/libclevis_plugin_a_v1.so
"$CARGO" build --release -p clevis-plugin-a --features v2
cp target/release/libclevis_plugin_a.so target/release/libclevis_plugin_a_v2.so

CLEVIS_ROOT="$ROOT/.clevis"
PLUGIN_ROOT="$CLEVIS_ROOT/plugins"
DATA_DIR="$CLEVIS_ROOT/data"
SOCKET="$CLEVIS_ROOT/control.sock"
CONFIG="$CLEVIS_ROOT/clevis.conf"
rm -rf "$CLEVIS_ROOT"
mkdir -p "$PLUGIN_ROOT/sys/nexusdb" "$PLUGIN_ROOT/sys/cli-control" "$PLUGIN_ROOT/example/plugin-a" "$PLUGIN_ROOT/example/plugin-b"

cp plugins/sys/nexusdb/plugin.clevis "$PLUGIN_ROOT/sys/nexusdb/"
ln -sf "$ROOT/target/release/libclevis_system_nexusdb.so" "$PLUGIN_ROOT/sys/nexusdb/"
cp plugins/sys/cli-control/plugin.clevis "$PLUGIN_ROOT/sys/cli-control/"
ln -sf "$ROOT/target/release/libclevis_cli_control.so" "$PLUGIN_ROOT/sys/cli-control/"
cp plugins/example/plugin-a/plugin.clevis "$PLUGIN_ROOT/example/plugin-a/"
ln -sf "$ROOT/target/release/libclevis_plugin_a_v1.so" "$PLUGIN_ROOT/example/plugin-a/"
cp plugins/example/plugin-b/plugin.clevis "$PLUGIN_ROOT/example/plugin-b/"
ln -sf "$ROOT/target/release/libclevis_plugin_b.so" "$PLUGIN_ROOT/example/plugin-b/"

cat > "$CONFIG" <<'EOF'
# demo host config: paths come from environment variables
plugin_dir ${CLEVIS_PLUGIN_DIR}
data_dir ${CLEVIS_DATA_DIR}
control_socket ${CLEVIS_CONTROL_SOCKET}
db_shards 1
EOF

export CLEVIS_PLUGIN_DIR="$PLUGIN_ROOT"
export CLEVIS_DATA_DIR="$DATA_DIR"
export CLEVIS_CONTROL_SOCKET="$SOCKET"

echo "== stage 1: dual plugin RPC =="
./target/release/clevis-host demo \
  --a "$ROOT/target/release/libclevis_plugin_a_v1.so" \
  --b "$ROOT/target/release/libclevis_plugin_b.so" \
  --a-manifest "$ROOT/plugins/example/plugin-a/plugin.clevis" \
  --b-manifest "$ROOT/plugins/example/plugin-b/plugin.clevis"

echo "== stage 2: in-flight reload and rollback =="
./target/release/clevis-host reload-demo \
  --a-v1 "$ROOT/target/release/libclevis_plugin_a_v1.so" \
  --a-v2 "$ROOT/target/release/libclevis_plugin_a_v2.so" \
  --b "$ROOT/target/release/libclevis_plugin_b.so"

echo "== stage 2: retire old generation =="
./target/release/clevis-host retire-demo \
  --a-v1 "$ROOT/target/release/libclevis_plugin_a_v1.so" \
  --a-v2 "$ROOT/target/release/libclevis_plugin_a_v2.so" \
  --b "$ROOT/target/release/libclevis_plugin_b.so"

echo "== stage 3: default-mounted nexusdb SQL+KV persistence =="
./target/release/clevis-host state-demo \
  --config "$CONFIG" \
  --a-v2 "$ROOT/target/release/libclevis_plugin_a_v2.so"

echo "== stage 3: serve + online grant/revoke/reload =="
./target/release/clevis-host serve --config "$CONFIG" &
HOST_PID=$!
trap 'kill "$HOST_PID" 2>/dev/null || true' EXIT
sleep 1

STATUS1=$(./target/release/clevis plugin status --socket "$SOCKET")
printf '%s\n' "$STATUS1"
[[ "$STATUS1" == *"plugin-a"* ]]
[[ "$STATUS1" == *"nexusdb"* ]]

SNAPSHOT=$(./target/release/clevis snapshot --socket "$SOCKET")
printf '%s\n' "$SNAPSHOT"
[[ "$SNAPSHOT" == *'"plugin_id":"plugin-a"'* ]]
[[ "$SNAPSHOT" == *'"path":"/system/nexusdb"'* ]]

echo "== stage 3: system service grants are denied for ordinary plugins =="
set +e
DENIED=$(./target/release/clevis grant plugin-a /system/nexusdb/kv --socket "$SOCKET" 2>&1)
DENIED_CODE=$?
set -e
printf '%s\n' "$DENIED"
if [ "$DENIED_CODE" -eq 0 ] || [[ "$DENIED" != *"PERMISSION_DENIED"* ]]; then
  echo "expected system service grant denial"
  exit 1
fi

GRANT=$(./target/release/clevis grant plugin-a /demo/c --socket "$SOCKET")
printf '%s\n' "$GRANT"
[[ "$GRANT" == *'"ok":true'* ]]

REVOKE=$(./target/release/clevis revoke plugin-a /demo/c --socket "$SOCKET")
printf '%s\n' "$REVOKE"
[[ "$REVOKE" == *'"removed":true'* ]]

echo "== stage 3: declarative apply =="
cat > "$CLEVIS_ROOT/apply.yaml" <<'EOF'
apiVersion: clevis/v1
kind: Plugin
metadata:
  name: plugin-a
spec:
  mount: /team/alpha/a
---
apiVersion: clevis/v1
kind: Grant
metadata:
  name: plugin-a
spec:
  services:
    - /demo/b
EOF

APPLY=$(./target/release/clevis apply -f "$CLEVIS_ROOT/apply.yaml" --socket "$SOCKET")
printf '%s\n' "$APPLY"
[[ "$APPLY" == *'"kind":"Plugin"'* ]]
[[ "$APPLY" == *'"action":"updated"'* ]]

APPLIED_SNAPSHOT=$(./target/release/clevis snapshot --socket "$SOCKET")
printf '%s\n' "$APPLIED_SNAPSHOT"
[[ "$APPLIED_SNAPSHOT" == *'"path":"/team/alpha/a"'* ]]
[[ "$APPLIED_SNAPSHOT" == *'"grants":["/demo/b"]'* ]]

cat > "$CLEVIS_ROOT/apply-deny.yaml" <<'EOF'
apiVersion: clevis/v1
kind: Grant
metadata:
  name: plugin-a
spec:
  services:
    - /system/nexusdb/kv
EOF
set +e
APPLY_DENIED=$(./target/release/clevis apply -f "$CLEVIS_ROOT/apply-deny.yaml" --socket "$SOCKET" 2>&1)
APPLY_DENIED_CODE=$?
set -e
printf '%s\n' "$APPLY_DENIED"
if [ "$APPLY_DENIED_CODE" -eq 0 ] || [[ "$APPLY_DENIED" != *"system services cannot be granted"* ]]; then
  echo "expected apply system grant denial"
  exit 1
fi

RELOAD=$(./target/release/clevis plugin reload plugin-a \
  --library "$ROOT/target/release/libclevis_plugin_a_v2.so" \
  --manifest "$ROOT/.clevis/plugins/example/plugin-a/plugin.clevis" \
  --socket "$SOCKET")
printf '%s\n' "$RELOAD"
[[ "$RELOAD" == *"committed"* ]]

RELOAD_SNAPSHOT=$(./target/release/clevis snapshot --socket "$SOCKET")
[[ "$RELOAD_SNAPSHOT" == *'"path":"/team/alpha/a"'* ]]

STATUS2=$(./target/release/clevis plugin status --socket "$SOCKET")
printf '%s\n' "$STATUS2"
[[ "$STATUS2" == *"plugin-a"* ]]

kill "$HOST_PID"
wait "$HOST_PID" || true
trap - EXIT
rm -f "$SOCKET"

echo "== stage 3: apply results survive restart =="
./target/release/clevis-host serve --config "$CONFIG" > /dev/null 2>&1 &
HOST_PID=$!
trap 'kill "$HOST_PID" 2>/dev/null || true' EXIT
sleep 1
PERSISTED_SNAPSHOT=$(./target/release/clevis snapshot --socket "$SOCKET")
printf '%s\n' "$PERSISTED_SNAPSHOT"
[[ "$PERSISTED_SNAPSHOT" == *'"path":"/team/alpha/a"'* ]]
[[ "$PERSISTED_SNAPSHOT" == *'"grants":["/demo/b"]'* ]]
kill "$HOST_PID"
wait "$HOST_PID" || true
trap - EXIT
rm -f "$SOCKET"

echo "all stage 1, stage 2 and stage 3 checks passed"
