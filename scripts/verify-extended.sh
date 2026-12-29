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
  "$CARGO" build --release --workspace >/dev/null
fi

EXT="$ROOT/.clevis-ext"
rm -rf "$EXT"
mkdir -p "$EXT/plugins/sys/nexusdb" "$EXT/plugins/sys/cli-control" "$EXT/plugins/common/clevis-gateway" "$EXT/plugins/example/plugin-a" "$EXT/plugins/example/plugin-b" "$EXT/data" "$EXT/keys"

# Reuse demo packaging of system + user plugins.
cp plugins/sys/nexusdb/plugin.clevis "$EXT/plugins/sys/nexusdb/"
ln -sf "$ROOT/target/release/libclevis_system_nexusdb.so" "$EXT/plugins/sys/nexusdb/"
cp plugins/sys/cli-control/plugin.clevis "$EXT/plugins/sys/cli-control/"
ln -sf "$ROOT/target/release/libclevis_cli_control.so" "$EXT/plugins/sys/cli-control/"
cp plugins/common/clevis-gateway/plugin.clevis "$EXT/plugins/common/clevis-gateway/"
ln -sf "$ROOT/target/release/libclevis_common_gateway.so" "$EXT/plugins/common/clevis-gateway/"
cp plugins/example/plugin-a/plugin.clevis "$EXT/plugins/example/plugin-a/"
cp plugins/example/plugin-b/plugin.clevis "$EXT/plugins/example/plugin-b/"

# Build v2 bits for reload/rollback/snapshot restore.
"$CARGO" build --release -p clevis-plugin-a --features v2 >/dev/null
cp target/release/libclevis_plugin_a.so "$EXT/libclevis_plugin_a_v2_ext.so"
"$CARGO" build --release -p clevis-plugin-a >/dev/null
cp target/release/libclevis_plugin_a.so "$EXT/libclevis_plugin_a.so"
cp target/release/libclevis_plugin_b.so "$EXT/libclevis_plugin_b.so"

KEY="$EXT/demo.key"
./target/release/clevis trust keygen --out "$KEY" >/dev/null
PUB="$EXT/keys/demo.pub"
cp "$KEY.pub" "$PUB"

for lib in "$EXT/libclevis_plugin_a.so" "$EXT/libclevis_plugin_a_v2_ext.so" "$EXT/libclevis_plugin_b.so"; do
  ./target/release/clevis trust sign "$lib" --key "$KEY" >/dev/null
done
ln -sf "$EXT/libclevis_plugin_a.so" "$EXT/plugins/example/plugin-a/"
ln -sf "$EXT/libclevis_plugin_b.so" "$EXT/plugins/example/plugin-b/"

cat > "$EXT/clevis.conf" <<'EOF'
plugin_dir ${CLEVIS_EXT_PLUGIN_DIR}
data_dir ${CLEVIS_EXT_DATA_DIR}
control_socket ${CLEVIS_EXT_SOCKET}
db_shards 1
trust_policy strict
trusted_keys ./keys/demo.pub
retire_delay_ms 5000
drain_timeout_ms 2000
EOF

export CLEVIS_EXT_PLUGIN_DIR="$EXT/plugins"
export CLEVIS_EXT_DATA_DIR="$EXT/data"
export CLEVIS_EXT_SOCKET="$EXT/control.sock"
export CLEVIS_CONFIG="$EXT/clevis.conf"
SOCK="$EXT/control.sock"

assert_contains() {
  local haystack="$1" needle="$2" label="$3"
  if [[ "$haystack" != *"$needle"* ]]; then
    echo "ASSERT FAILED ($label): missing '$needle' in: $haystack" >&2
    exit 1
  fi
}
assert_not_contains() {
  local haystack="$1" needle="$2" label="$3"
  if [[ "$haystack" == *"$needle"* ]]; then
    echo "ASSERT FAILED ($label): unexpected '$needle' in: $haystack" >&2
    exit 1
  fi
}
json_get() {
  python3 -c 'import json,sys; data=json.load(sys.stdin); cur=data
for key in sys.argv[1].split("."):
    if key.isdigit(): cur=cur[int(key)]
    else: cur=cur[key]
print(cur)' "$1"
}

./target/release/clevis-host serve --config "$EXT/clevis.conf" > "$EXT/host.log" 2>&1 &
HOST_PID=$!
trap 'kill "$HOST_PID" 2>/dev/null || true' EXIT
for _ in $(seq 1 50); do
  [ -S "$SOCK" ] && break
  sleep 0.1
done
[ -S "$SOCK" ]

echo "== extended 1: socket permissions, token auth and strict trust =="
SOCK_MODE=$(stat -c '%a' "$SOCK")
TOKEN_MODE=$(stat -c '%a' "$SOCK.token")
[ "$SOCK_MODE" = "600" ] && [ "$TOKEN_MODE" = "600" ]
set +e
BAD_AUTH=$(./target/release/clevis plugin status --socket "$SOCK" --token wrong-token 2>&1)
BAD_CODE=$?
set -e
[ "$BAD_CODE" -ne 0 ]
assert_contains "$BAD_AUTH" "AUTH_FAILED" "wrong token rejected"
VERIFY=$(./target/release/clevis trust verify plugin-a --socket "$SOCK")
assert_contains "$VERIFY" '"verified":true' "trust verify plugin-a"
CONFIG_RELOAD=$(./target/release/clevis config reload --socket "$SOCK")
assert_contains "$CONFIG_RELOAD" '"reloaded":true' "config reload"
sed -i 's/^trust_policy strict$/trust_policy permissive/' "$EXT/clevis.conf"
CONFIG_RELOAD2=$(./target/release/clevis config reload --socket "$SOCK")
assert_contains "$CONFIG_RELOAD2" '"trust_policy":"permissive"' "config hot reloaded permissive"
sed -i 's/^trust_policy permissive$/trust_policy strict/' "$EXT/clevis.conf"
CONFIG_RELOAD3=$(./target/release/clevis config reload --socket "$SOCK")
assert_contains "$CONFIG_RELOAD3" '"trust_policy":"strict"' "config hot reloaded strict"

echo "== extended 2: apply dry-run, mount routing, grant and config =="
cat > "$EXT/apply-a.yaml" <<'EOF'
apiVersion: clevis/v1
kind: Plugin
metadata:
  name: plugin-a
  namespace: team-alpha
spec:
  mount: /team/alpha/a
---
apiVersion: clevis/v1
kind: Grant
metadata:
  name: plugin-a
  namespace: team-alpha
spec:
  services:
    - /demo/b
EOF
DRY=$(./target/release/clevis apply -f "$EXT/apply-a.yaml" --dry-run --socket "$SOCK")
assert_contains "$DRY" '"dryRun":true' "apply dry-run flag"
SNAP_BEFORE=$(./target/release/clevis snapshot --socket "$SOCK")
assert_contains "$SNAP_BEFORE" '"path":"/demo/a"' "dry-run did not mutate mount"
APPLY=$(./target/release/clevis apply -f "$EXT/apply-a.yaml" --namespace team-alpha --socket "$SOCK")
assert_contains "$APPLY" '"action":"updated"' "apply updated plugin"
SNAP_AFTER=$(./target/release/clevis snapshot --socket "$SOCK")
assert_contains "$SNAP_AFTER" '"path":"/team/alpha/a"' "apply moved mount"
assert_contains "$SNAP_AFTER" '"grants":["/demo/b"]' "apply grant persisted"
GRANT_CLI=$(./target/release/clevis grant cli /team/alpha/a --socket "$SOCK")
assert_contains "$GRANT_CLI" '"ok":true' "grant cli mounted service"
CALL=$(./target/release/clevis call /team/alpha/a ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong A' "mounted route reaches plugin"
CFG_SET=$(./target/release/clevis config set plugin-a --json '{"feature":"on"}' --socket "$SOCK")
assert_contains "$CFG_SET" '"applied":true' "config set hot reload"
CFG_GET=$(./target/release/clevis config get plugin-a --socket "$SOCK")
assert_contains "$CFG_GET" 'feature' "config get persisted"
CALL=$(./target/release/clevis call /team/alpha/a ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong A' "route preserved after config reload"

echo "== extended 3: hot reload, rollback and snapshot restore =="
RELOAD=$(./target/release/clevis plugin reload plugin-a --library "$EXT/libclevis_plugin_a_v2_ext.so" --manifest "$EXT/plugins/example/plugin-a/plugin.clevis" --socket "$SOCK")
assert_contains "$RELOAD" '"status":"committed"' "reload committed"
CALL=$(./target/release/clevis call /team/alpha/a ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong A v2' "v2 served on mounted route"
SNAP_V2=$(./target/release/clevis snapshot --socket "$SOCK")
SEQ_V2=$(printf '%s' "$SNAP_V2" | json_get snapshot_seq)
ROLLBACK=$(./target/release/clevis plugin rollback plugin-a --socket "$SOCK")
assert_contains "$ROLLBACK" '"plugin_id":"plugin-a"' "rollback response"
CALL=$(./target/release/clevis call /team/alpha/a ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong A' "rollback restored v1"
SNAP_RB=$(./target/release/clevis snapshot --socket "$SOCK")
assert_contains "$SNAP_RB" '"path":"/team/alpha/a"' "rollback keeps mount"
RESTORE=$(./target/release/clevis snapshot restore "$SEQ_V2" --socket "$SOCK")
assert_contains "$RESTORE" '"executed":true' "snapshot restore executed"
CALL=$(./target/release/clevis call /team/alpha/a ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong A v2' "snapshot restore reloaded v2"
SNAP_HIST=$(./target/release/clevis snapshot list --limit 20 --socket "$SOCK")
assert_contains "$SNAP_HIST" '"snapshots"' "snapshot history list"
SNAP_SHOW=$(./target/release/clevis snapshot show --seq "$SEQ_V2" --socket "$SOCK")
assert_contains "$SNAP_SHOW" '"seq":' "snapshot show by seq"

echo "== extended 4: disable, enable, prune, multi-namespace and delete =="
GRANT_CLI_B=$(./target/release/clevis grant cli /demo/b --socket "$SOCK")
assert_contains "$GRANT_CLI_B" '"ok":true' "grant cli /demo/b"
CALL=$(./target/release/clevis call /demo/b ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong B' "plugin-b reachable"
DISABLE=$(./target/release/clevis plugin disable plugin-b --socket "$SOCK")
assert_contains "$DISABLE" '"enabled":false' "disable persisted"
SNAP_DISABLED=$(./target/release/clevis snapshot --socket "$SOCK")
assert_contains "$SNAP_DISABLED" '"plugin_id":"plugin-b"' "disabled plugin remains in snapshot"
assert_contains "$SNAP_DISABLED" '"enabled":false' "snapshot shows disabled"
set +e
CALL_DENIED=$(./target/release/clevis call /demo/b ping --as cli --socket "$SOCK" 2>&1)
CALL_CODE=$?
set -e
[ "$CALL_CODE" -ne 0 ]
ENABLE=$(./target/release/clevis plugin enable plugin-b --socket "$SOCK")
assert_contains "$ENABLE" '"enabled":true' "enable plugin-b"
CALL=$(./target/release/clevis call /demo/b ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong B' "plugin-b re-enabled"

cat > "$EXT/temp-grant.yaml" <<'EOF'
apiVersion: clevis/v1
kind: Grant
metadata:
  name: plugin-b
  namespace: temp
spec:
  services:
    - /demo/temp
EOF
./target/release/clevis apply -f "$EXT/temp-grant.yaml" --socket "$SOCK" >/dev/null
cat > "$EXT/temp-prune.yaml" <<'EOF'
apiVersion: clevis/v1
kind: Grant
metadata:
  name: plugin-a
  namespace: temp
spec:
  services:
    - /demo/keep
EOF
PRUNE=$(./target/release/clevis apply -f "$EXT/temp-prune.yaml" --prune --namespace temp --socket "$SOCK")
assert_contains "$PRUNE" '"action":"pruned"' "prune removed old grant"
assert_contains "$PRUNE" '"action":"updated"' "prune kept new grant"
SNAP_PRUNE=$(./target/release/clevis snapshot --socket "$SOCK")
assert_not_contains "$SNAP_PRUNE" '/demo/temp' "pruned grant removed from runtime"
assert_contains "$SNAP_PRUNE" '/demo/keep' "new grant active"

cat > "$EXT/multi.yaml" <<'EOF'
apiVersion: clevis/v1
kind: Grant
metadata:
  name: plugin-a
  namespace: ns-one
spec:
  services:
    - /demo/n1
---
apiVersion: clevis/v1
kind: Grant
metadata:
  name: plugin-b
  namespace: ns-two
spec:
  services:
    - /demo/n2
EOF
MULTI=$(./target/release/clevis apply -f "$EXT/multi.yaml" --dry-run --socket "$SOCK")
assert_contains "$MULTI" 'ns-one' "multi namespace one"
assert_contains "$MULTI" 'ns-two' "multi namespace two"
assert_contains "$MULTI" '"dryRun":true' "multi dry run"

cat > "$EXT/delete-grant.yaml" <<'EOF'
apiVersion: clevis/v1
kind: Delete
metadata:
  name: plugin-a
  namespace: temp
spec:
  targetKind: Grant
EOF
DELETE=$(./target/release/clevis apply -f "$EXT/delete-grant.yaml" --socket "$SOCK")
assert_contains "$DELETE" '"action":"deleted"' "explicit delete grant"
SNAP_DEL=$(./target/release/clevis snapshot --socket "$SOCK")
assert_not_contains "$SNAP_DEL" '/demo/keep' "deleted grant removed"

echo "== extended 5: audit, migrate status, backend capabilities, benchmark =="
AUDIT=$(./target/release/clevis audit --limit 100 --socket "$SOCK")
for action in apply reload rollback config grant disable enable snapshot.restore auth ""; do
  if [ -n "$action" ]; then
    assert_contains "$AUDIT" "\"$action\"" "audit contains $action"
  fi
done
MIGRATE=$(./target/release/clevis migrate status --socket "$SOCK")
assert_contains "$MIGRATE" '"current_version":3' "SQL schema version 3"
assert_contains "$MIGRATE" '"latest_version":3' "SQL schema latest 3"
BACKEND_LIST=$(./target/release/clevis backend list)
assert_contains "$BACKEND_LIST" '"cargo"' "build backend cargo"
assert_contains "$BACKEND_LIST" '"npm"' "build backend npm"
assert_contains "$BACKEND_LIST" '"git"' "build backend git"
BACKEND_CAP=$(./target/release/clevis backend capabilities --socket "$SOCK")
assert_contains "$BACKEND_CAP" '"name":"process"' "process backend info"
assert_contains "$BACKEND_CAP" '"capability_token":true' "capability token advertised"
assert_contains "$BACKEND_CAP" '"available":false' "process runtime not enabled"
BENCH=$(./target/release/clevis-host bench --a "$ROOT/target/release/libclevis_plugin_a.so" --b "$ROOT/target/release/libclevis_plugin_b.so" --iterations 200)
assert_contains "$BENCH" "async/stream/event/shm checks passed" "benchmark and rpc extensions"

echo "== extended 6: build, sign and install immutable package, restart =="
BUILD_OUT=$(./target/release/clevis build plugins/example/plugin-a --out "$EXT/build")
ART_DIR=$(printf '%s' "$BUILD_OUT" | json_get artifactDir)
assert_contains "$BUILD_OUT" '"backend":"cargo"' "build backend recorded"
ART_LIB=$(find "$ART_DIR" -maxdepth 1 -name 'lib*.so' | head -1)
./target/release/clevis trust sign "$ART_LIB" --key "$KEY" >/dev/null
INSTALL=$(./target/release/clevis plugin install "$ART_DIR" --socket "$SOCK")
assert_contains "$INSTALL" '"updated":true' "install updated existing plugin"
assert_contains "$INSTALL" '"package_dir"' "install package dir reported"
CALL=$(./target/release/clevis call /team/alpha/a ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong A' "installed artifact serves v1"
UPDATE=$(./target/release/clevis update "$ART_DIR" --socket "$SOCK")
assert_contains "$UPDATE" '"updated":true' "update accepted"
SNAP_INST=$(./target/release/clevis snapshot --socket "$SOCK")
assert_contains "$SNAP_INST" '.clevis-packages' "snapshot points to immutable package"

kill "$HOST_PID"
wait "$HOST_PID" 2>/dev/null || true
trap - EXIT
rm -f "$SOCK"
./target/release/clevis-host serve --config "$EXT/clevis.conf" > "$EXT/host2.log" 2>&1 &
HOST_PID=$!
trap 'kill "$HOST_PID" 2>/dev/null || true' EXIT
for _ in $(seq 1 50); do
  [ -S "$SOCK" ] && break
  sleep 0.1
done
[ -S "$SOCK" ]
SNAP_RESTART=$(./target/release/clevis snapshot --socket "$SOCK")
assert_contains "$SNAP_RESTART" '.clevis-packages' "installed package persists restart"
./target/release/clevis grant cli /team/alpha/a --socket "$SOCK" >/dev/null
CALL=$(./target/release/clevis call /team/alpha/a ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong A' "restarted host serves installed plugin"
CFG_AFTER_RESTART=$(./target/release/clevis config get plugin-a --socket "$SOCK")
assert_contains "$CFG_AFTER_RESTART" 'feature' "plugin config persisted restart"

echo "== extended 7: plugin state schema migration 1 -> 2 =="
PAYLOAD_HEX=$(python3 -c 'import struct
def b(s):
    raw=s.encode(); return struct.pack("<Q",len(raw))+raw
print((b("migrate-key")+b("migrate-value")).hex())')
CALL=$(./target/release/clevis call /team/alpha/a remember --hex "$PAYLOAD_HEX" --as cli --socket "$SOCK")
assert_contains "$CALL" '"ok":true' "remember before migration"
CARGO_TARGET_DIR="$EXT/target-state2" "$CARGO" build --release -p clevis-plugin-a --features state_v2 >/dev/null
cp "$EXT/target-state2/release/libclevis_plugin_a.so" "$EXT/libclevis_plugin_a_state2.so"
./target/release/clevis trust sign "$EXT/libclevis_plugin_a_state2.so" --key "$KEY" >/dev/null
sed 's/^state 1$/state 2/' plugins/example/plugin-a/plugin.clevis > "$EXT/plugin-a-state2.clevis"
RELOAD_STATE=$(./target/release/clevis plugin reload plugin-a --library "$EXT/libclevis_plugin_a_state2.so" --manifest "$EXT/plugin-a-state2.clevis" --socket "$SOCK")
assert_contains "$RELOAD_STATE" '"status":"committed"' "state schema migration committed"
SNAP_STATE=$(./target/release/clevis snapshot --socket "$SOCK")
assert_contains "$SNAP_STATE" '"state_schema":2' "snapshot shows migrated schema"
CALL=$(./target/release/clevis call /team/alpha/a recall --hex "$PAYLOAD_HEX" --as cli --socket "$SOCK")
assert_contains "$CALL" '"ok":true' "recall after migration"
RECALL_OK=$(printf '%s' "$CALL" | python3 -c 'import json,sys
data=json.load(sys.stdin)
hexval=data.get("payload_hex","")
raw=bytes.fromhex(hexval)
print("migrate-value" in raw.decode("latin1"))')
[ "$RECALL_OK" = "True" ]

echo "== extended 8: delete plugin and audit log tail =="
cat > "$EXT/delete-plugin.yaml" <<'EOF'
apiVersion: clevis/v1
kind: Delete
metadata:
  name: plugin-b
  namespace: cleanup
spec:
  targetKind: Plugin
---
apiVersion: clevis/v1
kind: Delete
metadata:
  name: plugin-a
  namespace: cleanup
spec:
  targetKind: Plugin
EOF
DELETE_PLUGIN=$(./target/release/clevis apply -f "$EXT/delete-plugin.yaml" --socket "$SOCK")
assert_contains "$DELETE_PLUGIN" '"action":"deleted"' "delete plugin"
SNAP_FINAL=$(./target/release/clevis snapshot --socket "$SOCK")
assert_not_contains "$SNAP_FINAL" '"plugin_id":"plugin-b"' "deleted plugin removed from snapshot"
assert_not_contains "$SNAP_FINAL" '"plugin_id":"plugin-a"' "deleted dependent removed from snapshot"
set +e
CALL_GONE=$(./target/release/clevis call /demo/b ping --as cli --socket "$SOCK" 2>&1)
GONE_CODE=$?
set -e
[ "$GONE_CODE" -ne 0 ]
AUDIT2=$(./target/release/clevis audit --limit 20 --socket "$SOCK")
assert_contains "$AUDIT2" '"action":"snapshot.restore"' "audit snapshot restore"
assert_contains "$AUDIT2" '"action":"install"' "audit install"

kill "$HOST_PID"
wait "$HOST_PID" 2>/dev/null || true
trap - EXIT

echo "== extended 9: npm/git build backends and multi-language SDKs =="
mkdir -p "$EXT/npm-src"
cp plugins/example/plugin-a/plugin.clevis "$EXT/npm-src/plugin.clevis"
cp target/release/libclevis_plugin_a.so "$EXT/npm-src/prebuilt.so"
cat > "$EXT/npm-src/package.json" <<'EOF'
{
  "name": "clevis-plugin-a-npm-verify",
  "version": "0.1.0",
  "scripts": {
    "build": "node -e \"require('fs').copyFileSync('prebuilt.so','artifact.so')\""
  },
  "clevis": { "artifact": "artifact.so" }
}
EOF
NPM_OUT=$(./target/release/clevis build "$EXT/npm-src" --out "$EXT/npm-build")
assert_contains "$NPM_OUT" '"backend":"npm"' "npm backend build"

GIT_REPO="$EXT/git-repo"
cp -r "$EXT/npm-src" "$GIT_REPO"
git -C "$GIT_REPO" init -q
git -C "$GIT_REPO" add .
git -C "$GIT_REPO" -c user.email=clevis@example.com -c user.name=Clevis commit -qm init
REV=$(git -C "$GIT_REPO" rev-parse HEAD)
GIT_OUT=$(./target/release/clevis build "$GIT_REPO" --backend git --rev "$REV" --out "$EXT/git-build")
assert_contains "$GIT_OUT" "\"git_commit\":\"$REV\"" "git backend provenance commit"

for lang in rust c cpp typescript python go; do
  ./target/release/clevis sdk generate plugins/example/plugin-a --lang "$lang" --mode both --out "$EXT/sdk/$lang" >/dev/null
  CHECK=$(./target/release/clevis sdk check plugins/example/plugin-a --lang "$lang" --mode both --out "$EXT/sdk/$lang")
  assert_contains "$CHECK" '"ok":true' "sdk check $lang"
done
gcc -std=c11 -fsyntax-only -I "$EXT/sdk/c/include" "$EXT/sdk/c/src/plugin_a.c"
if ! command -v g++ >/dev/null 2>&1; then
  echo "g++ is required for C++ SDK verification" >&2
  exit 1
fi
g++ -std=c++17 -Wall -Wextra -Werror -I "$EXT/sdk/cpp/include" \
  -c "$EXT/sdk/cpp/src/plugin_a.cpp" -o "$EXT/sdk/cpp/plugin_a.o"
printf '#include "plugin_a.hpp"\n' > "$EXT/sdk/cpp/header_check.cpp"
g++ -std=c++17 -Wall -Wextra -Werror -I "$EXT/sdk/cpp/include" \
  -fsyntax-only "$EXT/sdk/cpp/header_check.cpp"
for cpp_mode in server types; do
  ./target/release/clevis sdk generate plugins/example/plugin-a --lang cpp \
    --mode "$cpp_mode" --out "$EXT/sdk/cpp-$cpp_mode" >/dev/null
  printf '#include "plugin_a.hpp"\n' > "$EXT/sdk/cpp-$cpp_mode/header_check.cpp"
  g++ -std=c++17 -Wall -Wextra -Werror -I "$EXT/sdk/cpp-$cpp_mode/include" \
    -fsyntax-only "$EXT/sdk/cpp-$cpp_mode/header_check.cpp"
done
cat > "$EXT/sdk/cpp/smoke.cpp" <<'CPP_SMOKE'
#include "plugin_a.hpp"

#include <cassert>
#include <cstdint>
#include <string>
#include <vector>

using namespace clevis::sdk::plugin_a;

class FakeTransport : public Transport {
 public:
  std::string last_service;
  std::string last_method;
  std::vector<std::uint8_t> last_payload;

  std::vector<std::uint8_t> call(
      const std::string& service, const std::string& method,
      const std::vector<std::uint8_t>& payload) override {
    last_service = service;
    last_method = method;
    last_payload = payload;
    return std::vector<std::uint8_t>{0x01, 0x02, 0x03};
  }
};

class FakeHandler : public ServerHandler {
 public:
  bool called = false;

  std::vector<std::uint8_t> handle(
      const std::string&, const std::string&,
      const std::vector<std::uint8_t>&) override {
    called = true;
    return {};
  }
};

int main() {
  FakeTransport transport;
  Client client(transport);
  const std::vector<std::uint8_t> payload{0xAA};
  auto reply = client.ping(payload);
  assert(reply.size() == 3);
  assert(transport.last_service == IMPORT_DEMO_B_PATH);
  assert(transport.last_method == "ping");
  assert(transport.last_payload.size() == 1);
  assert(transport.last_payload[0] == 0xAA);

  FakeHandler handler;
  ServerHandler& base = handler;
  auto handled = base.handle(PROVIDE_DEMO_A_PATH, "ping", {});
  assert(handler.called);
  assert(handled.empty());

  assert(std::string(PLUGIN_ID) == "plugin-a");
  assert(std::string(PACKAGE_NAME) == "plugin_a");
  assert(INTERFACE_HASH != 0);
  assert(STATE_SCHEMA == 1u);
  assert(!INTERFACES.empty());
  return 0;
}
CPP_SMOKE
g++ -std=c++17 -Wall -Wextra -Werror -I "$EXT/sdk/cpp/include" \
  "$EXT/sdk/cpp/smoke.cpp" "$EXT/sdk/cpp/src/plugin_a.cpp" \
  -o "$EXT/sdk/cpp/smoke"
"$EXT/sdk/cpp/smoke"
python3 -m py_compile "$EXT/sdk/python/src/plugin_a.py"
mkdir -p "$EXT/sdk/go-mod"
cp "$EXT/sdk/go/plugin_a/plugin_a.go" "$EXT/sdk/go-mod/"
(cd "$EXT/sdk/go-mod" && go mod init clevis.test/sdk >/dev/null 2>&1 && go build ./...)
./target/release/clevis idl export plugins/example/plugin-a --out "$EXT/plugin-a.idl.json" >/dev/null
assert_contains "$(cat "$EXT/plugin-a.idl.json")" '"ir_version": 1' "IDL IR export"
echo "extended verification passed"
