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
export RUSTC="${RUSTC:-/home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/rustc}"

if [ "${CLEVIS_SKIP_BUILD:-0}" != "1" ]; then
  "$CARGO" build --release --workspace >/dev/null
fi

EXT="$ROOT/.clevis-perm"
rm -rf "$EXT"
mkdir -p "$EXT/plugins/sys/nexusdb" "$EXT/plugins/sys/cli-control" "$EXT/plugins/example/plugin-a" "$EXT/plugins/example/plugin-b" "$EXT/data" "$EXT/keys"

ln -sf "$ROOT/target/release/libclevis_system_nexusdb.so" "$EXT/plugins/sys/nexusdb/"
cp plugins/sys/nexusdb/plugin.clevis "$EXT/plugins/sys/nexusdb/"
ln -sf "$ROOT/target/release/libclevis_cli_control.so" "$EXT/plugins/sys/cli-control/"
cp plugins/sys/cli-control/plugin.clevis "$EXT/plugins/sys/cli-control/"
cp plugins/example/plugin-a/plugin.clevis "$EXT/plugins/example/plugin-a/"
cp plugins/example/plugin-b/plugin.clevis "$EXT/plugins/example/plugin-b/"
cp "$ROOT/target/release/libclevis_plugin_a.so" "$EXT/libclevis_plugin_a.so"
cp "$ROOT/target/release/libclevis_plugin_b.so" "$EXT/libclevis_plugin_b.so"
ln -sf "$EXT/libclevis_plugin_a.so" "$EXT/plugins/example/plugin-a/"
ln -sf "$EXT/libclevis_plugin_b.so" "$EXT/plugins/example/plugin-b/"

KEY="$EXT/demo.key"
./target/release/clevis trust keygen --out "$KEY" >/dev/null
cp "$KEY.pub" "$EXT/keys/demo.pub"
for lib in "$EXT/libclevis_plugin_a.so" "$EXT/libclevis_plugin_b.so"; do
  ./target/release/clevis trust sign "$lib" --key "$KEY" >/dev/null
done

cat > "$EXT/clevis.conf" <<'EOF'
plugin_dir ${CLEVIS_PERM_PLUGIN_DIR}
data_dir ${CLEVIS_PERM_DATA_DIR}
control_socket ${CLEVIS_PERM_SOCKET}
db_shards 1
trust_policy strict
trusted_keys ./keys/demo.pub
retire_delay_ms 2000
drain_timeout_ms 1000
EOF

export CLEVIS_PERM_PLUGIN_DIR="$EXT/plugins"
export CLEVIS_PERM_DATA_DIR="$EXT/data"
export CLEVIS_PERM_SOCKET="$EXT/control.sock"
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
expect_fail() {
  local label="$1"
  shift
  set +e
  OUT="$("$@" 2>&1)"
  local code=$?
  set -e
  if [ "$code" -eq 0 ]; then
    echo "EXPECTED FAILURE ($label): $OUT" >&2
    exit 1
  fi
}

start_host() {
  rm -f "$SOCK"
  ./target/release/clevis-host serve --config "$EXT/clevis.conf" >> "$EXT/host.log" 2>&1 &
  HOST_PID=$!
  for _ in $(seq 1 80); do
    [ -S "$SOCK" ] && return 0
    sleep 0.1
  done
  echo "host did not create control socket" >&2
  cat "$EXT/host.log" >&2
  exit 1
}

HOST_PID=""
cleanup() {
  if [ -n "$HOST_PID" ]; then
    kill "$HOST_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT

start_host

echo "== permissions 1: explicit trust classes and seeded system scope =="
SNAP=$(./target/release/clevis snapshot --socket "$SOCK")
python3 -c 'import json,sys
d=json.loads(sys.argv[1])
p={x["plugin_id"]:x for x in d["plugins"]}
assert p["nexusdb"]["trust_class"]=="system", p["nexusdb"]["trust_class"]
assert p["cli-control"]["trust_class"]=="system"
assert p["plugin-a"]["trust_class"]=="ordinary"
assert p["plugin-b"]["trust_class"]=="ordinary"
assert any(x["scope"]=="/system" and x["required_trust"]=="system" for x in d["scope_policies"])' "$SNAP"

echo "== permissions 2: aggregate node grant, segment boundary and revoke =="
cat > "$EXT/remount.yaml" <<'EOF'
apiVersion: clevis/v1
kind: Plugin
metadata:
  name: plugin-a
spec:
  mount: /team/alpha/a
---
apiVersion: clevis/v1
kind: Plugin
metadata:
  name: plugin-b
spec:
  mount: /team/alpha/b
EOF
APPLY=$(./target/release/clevis apply -f "$EXT/remount.yaml" --socket "$SOCK")
assert_contains "$APPLY" '"dryRun":false' "remount apply"
expect_fail "plugin-b denied before grant" ./target/release/clevis call /team/alpha/a ping --as plugin-b --socket "$SOCK"
assert_contains "$OUT" 'permission denied' "initial denial"
GRANT=$(./target/release/clevis grant plugin-b /team/alpha --socket "$SOCK")
assert_contains "$GRANT" '"service":"/team/alpha"' "aggregate grant normalized"
assert_contains "$GRANT" '"effective":true' "aggregate grant effective"
CALL=$(./target/release/clevis call /team/alpha/a ping --as plugin-b --socket "$SOCK")
assert_contains "$CALL" 'pong A' "aggregate grant reaches descendant"
REVOKE=$(./target/release/clevis revoke plugin-b /team/alpha --socket "$SOCK")
assert_contains "$REVOKE" '"removed":true' "aggregate revoke"
assert_contains "$REVOKE" '"effective":false' "aggregate revoke effective false"
expect_fail "plugin-b denied after revoke" ./target/release/clevis call /team/alpha/a ping --as plugin-b --socket "$SOCK"
assert_contains "$OUT" 'permission denied' "revoked denial"
expect_fail "ordinary system grant denied" ./target/release/clevis grant plugin-b /system/nexusdb/kv --socket "$SOCK"
assert_contains "$OUT" 'PERMISSION_DENIED' "system grant denial"
expect_fail "root grant denied" ./target/release/clevis grant plugin-b / --socket "$SOCK"
assert_contains "$OUT" 'invalid service grant path' "root grant denial"

cat > "$EXT/apply-system-mount.yaml" <<'EOF'
apiVersion: clevis/v1
kind: Plugin
metadata:
  name: plugin-a
spec:
  mount: /system/forbidden-a
EOF
expect_fail "apply cannot move ordinary plugin into system" ./target/release/clevis apply -f "$EXT/apply-system-mount.yaml" --socket "$SOCK"
assert_contains "$OUT" 'reserved for system plugins' "apply system mount denied"

echo "== permissions 3: scope default grants inherit and removal takes effect =="
SCOPE_SET=$(./target/release/clevis scope set /team/alpha --default-grants /team/alpha/a --socket "$SOCK")
assert_contains "$SCOPE_SET" '"scope":"/team/alpha"' "scope set response"
assert_contains "$SCOPE_SET" 'required_trust":"ordinary"' "ordinary scope trust"
SNAP=$(./target/release/clevis snapshot --socket "$SOCK")
python3 -c 'import json,sys
d=json.loads(sys.argv[1])
p={x["plugin_id"]:x for x in d["plugins"]}
assert "/team/alpha/a" in p["plugin-b"]["inherited_grants"], p["plugin-b"]["inherited_grants"]
assert "/team/alpha/a" in p["plugin-b"]["effective_grants"]
assert any(x["scope"]=="/team/alpha" and x["default_grants"]==["/team/alpha/a"] for x in d["scope_policies"])' "$SNAP"
CALL=$(./target/release/clevis call /team/alpha/a ping --as plugin-b --socket "$SOCK")
assert_contains "$CALL" 'pong A' "scope inheritance grants call access"
expect_fail "ordinary scope rejects system default grant" ./target/release/clevis scope set /team/alpha --default-grants /system/nexusdb/kv --socket "$SOCK"
assert_contains "$OUT" 'cannot grant system services' "scope system-grant rejection"
SCOPE_RM=$(./target/release/clevis scope remove /team/alpha --socket "$SOCK")
assert_contains "$SCOPE_RM" '"removed":true' "scope removal"
expect_fail "scope removal revokes inherited access" ./target/release/clevis call /team/alpha/a ping --as plugin-b --socket "$SOCK"
assert_contains "$OUT" 'permission denied' "inherited access revoked"

echo "== permissions 4: system admission requires signature and admin control =="
cp "$EXT/libclevis_plugin_b.so" "$EXT/unsigned_b.so"
rm -f "$EXT/unsigned_b.so.sig"
expect_fail "unsigned system admission rejected" ./target/release/clevis plugin admit plugin-b --mount /system/agent-b --library "$EXT/unsigned_b.so" --socket "$SOCK"
assert_contains "$OUT" 'requires a verified signature' "unsigned admission message"
ADMIT=$(./target/release/clevis plugin admit plugin-b --mount /system/agent-b --library "$EXT/libclevis_plugin_b.so" --socket "$SOCK")
assert_contains "$ADMIT" '"trust_class":"system"' "admit response trust class"
assert_contains "$ADMIT" '"mount":"/system/agent-b"' "admit response mount"
assert_contains "$ADMIT" '"verified":true' "admit response signature verified"
SNAP=$(./target/release/clevis snapshot --socket "$SOCK")
python3 -c 'import json,sys
d=json.loads(sys.argv[1])
p={x["plugin_id"]:x for x in d["plugins"]}
b=p["plugin-b"]
assert b["path"]=="/system/agent-b", b["path"]
assert b["trust_class"]=="system"
assert b["services"]==["/system/agent-b"], b["services"]
assert p["plugin-a"]["trust_class"]=="ordinary"' "$SNAP"
expect_fail "ordinary caller denied system route" ./target/release/clevis call /system/agent-b ping --as plugin-a --socket "$SOCK"
assert_contains "$OUT" 'permission denied' "ordinary caller system denial"
expect_fail "ordinary plugin cannot be granted system route" ./target/release/clevis grant plugin-a /system/agent-b --socket "$SOCK"
assert_contains "$OUT" 'PERMISSION_DENIED' "ordinary system grant denial"
GRANT_CLI=$(./target/release/clevis grant cli /system/agent-b --socket "$SOCK")
assert_contains "$GRANT_CLI" '"effective":true' "internal cli system grant"
CALL=$(./target/release/clevis call /system/agent-b ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong B' "admitted system plugin callable"
RELOAD_PAYLOAD=$(python3 -c 'import json,sys; print(json.dumps({"plugin_id":"plugin-b","library_path":sys.argv[1],"manifest_path":sys.argv[2]}))' "$EXT/unsigned_b.so" "$EXT/plugins/example/plugin-b/plugin.clevis")
expect_fail "legacy plugin reload callback disabled" ./target/release/clevis call /system/cli/reload reload --as cli --payload "$RELOAD_PAYLOAD" --socket "$SOCK"
assert_contains "$OUT" 'HOST_ERROR' "legacy reload blocked before runtime switch"
expect_fail "system plugin rollback rejected" ./target/release/clevis plugin rollback plugin-b --socket "$SOCK"
assert_contains "$OUT" 'cannot be rolled back' "system rollback rejection"
CALL=$(./target/release/clevis call /system/agent-b ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong B' "system plugin unchanged after blocked reload and rollback"

echo "== permissions 5: system scope defaults and control-path protection =="
expect_fail "system scope rejects broad /system default" ./target/release/clevis scope set /system --default-grants /system --socket "$SOCK"
assert_contains "$OUT" 'control-plane mutation paths' "system scope broad default rejection"
SCOPE_SYS=$(./target/release/clevis scope set /system --default-grants /system/agent-b --socket "$SOCK")
assert_contains "$SCOPE_SYS" '"required_trust":"system"' "system scope trust"
SNAP=$(./target/release/clevis snapshot --socket "$SOCK")
python3 -c 'import json,sys
d=json.loads(sys.argv[1])
p={x["plugin_id"]:x for x in d["plugins"]}
assert "/system/agent-b" in p["plugin-b"]["inherited_grants"]
assert "/system/agent-b" in p["cli-control"]["inherited_grants"]
assert p["plugin-a"]["inherited_grants"]==[]
assert any(x["scope"]=="/system" and "/system/agent-b" in x["default_grants"] for x in d["scope_policies"])' "$SNAP"

echo "== permissions 6: audit trail and restart persistence =="
AUDIT=$(./target/release/clevis audit --limit 100 --socket "$SOCK")
for action in grant revoke scope.set scope.remove plugin.admit; do
  assert_contains "$AUDIT" "\"$action\"" "audit contains $action"
done
sleep 0.5
kill "$HOST_PID"
wait "$HOST_PID" 2>/dev/null || true
HOST_PID=""
cp -r "$EXT/data" "$EXT/data-tamper"
start_host
SNAP=$(./target/release/clevis snapshot --socket "$SOCK")
python3 -c 'import json,sys
d=json.loads(sys.argv[1])
p={x["plugin_id"]:x for x in d["plugins"]}
assert p["plugin-b"]["path"]=="/system/agent-b"
assert p["plugin-b"]["trust_class"]=="system"
assert p["plugin-a"]["trust_class"]=="ordinary"
assert any(x["scope"]=="/system" and "/system/agent-b" in x["default_grants"] for x in d["scope_policies"]), d["scope_policies"]
assert not any(x["scope"]=="/team/alpha" for x in d["scope_policies"])' "$SNAP"
expect_fail "internal grant not persisted across restart" ./target/release/clevis call /system/agent-b ping --as cli --socket "$SOCK"
assert_contains "$OUT" 'permission denied' "internal grant reset on restart"
./target/release/clevis grant cli /system/agent-b --socket "$SOCK" >/dev/null
CALL=$(./target/release/clevis call /system/agent-b ping --as cli --socket "$SOCK")
assert_contains "$CALL" 'pong B' "admitted system plugin survives restart"

echo "== permissions 7: tampered system artifact fails closed =="
printf 'tamper' >> "$EXT/libclevis_plugin_b.so"
set +e
TAMPER_OUT=$(CLEVIS_PERM_DATA_DIR="$EXT/data-tamper" CLEVIS_PERM_SOCKET="$EXT/tamper.sock" timeout 15 ./target/release/clevis-host serve --config "$EXT/clevis.conf" 2>&1)
TAMPER_CODE=$?
set -e
if [ "$TAMPER_CODE" -eq 0 ]; then
  echo "tampered system plugin unexpectedly started" >&2
  exit 1
fi
assert_contains "$TAMPER_OUT" 'artifact hash' "tampered system plugin fails closed"
echo "permissions verification passed"
