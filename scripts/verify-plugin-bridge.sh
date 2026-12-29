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

if [ "${CLEVIS_SKIP_BUILD:-0}" != "1" ]; then
  "$CARGO" build --release \
    -p clevis-cli -p clevis-host -p clevis-bridge-plugin \
    -p clevis-plugin-bridge-probe -p clevis-plugin-a -p clevis-plugin-b \
    -p clevis-system-nexusdb -p clevis-cli-control >/dev/null
fi

EXT="$ROOT/.clevis-bridge"
rm -rf "$EXT"
mkdir -p "$EXT/plugins/sys/nexusdb" "$EXT/plugins/sys/cli-control" \
  "$EXT/plugins/sys/plugin-bridge" "$EXT/plugins/example/plugin-a" \
  "$EXT/plugins/example/plugin-b" "$EXT/data" "$EXT/keys"

CLEVIS="./target/release/clevis"
HOST="./target/release/clevis-host"
SOCK="$EXT/control.sock"
BRIDGE_SOCK="$EXT/data/plugin-bridge.sock"
HOST_PID=""

cleanup() {
  if [ -n "$HOST_PID" ]; then
    kill "$HOST_PID" 2>/dev/null || true
    wait "$HOST_PID" 2>/dev/null || true
  fi
  pkill -f "plugin-process.*--socket $BRIDGE_SOCK" 2>/dev/null || true
}
trap cleanup EXIT

install_system_plugin() {
  local id="$1" lib="$2"
  # System plugins must live under the host-managed sys/common tree: a
  # symlink resolving outside it is rejected as an unverified system artifact.
  cp "$ROOT/target/release/$lib" "$EXT/plugins/sys/$id/"
  cp "plugins/sys/$id/plugin.clevis" "$EXT/plugins/sys/$id/"
}

install_system_plugin nexusdb libclevis_system_nexusdb.so
install_system_plugin cli-control libclevis_cli_control.so
install_system_plugin plugin-bridge libclevis_bridge_plugin.so

KEY="$EXT/demo.key"
"$CLEVIS" trust keygen --out "$KEY" >/dev/null
cp "$KEY.pub" "$EXT/keys/demo.pub"

install_ordinary_signed() {
  local dir="$1" id="$2" lib="$3"
  cp "plugins/example/$dir/plugin.clevis" "$EXT/plugins/example/$id/"
  cp "$ROOT/target/release/$lib" "$EXT/$lib"
  "$CLEVIS" trust sign "$EXT/$lib" --key "$KEY" >/dev/null
  ln -sf "$EXT/$lib" "$EXT/plugins/example/$id/"
}

install_ordinary_signed plugin-a plugin-a libclevis_plugin_a.so
install_ordinary_signed plugin-b plugin-b libclevis_plugin_b.so

cat > "$EXT/clevis.conf" <<EOF
plugin_dir $EXT/plugins
data_dir $EXT/data
control_socket $SOCK
db_shards 1
trust_policy strict
trusted_keys ./keys/demo.pub
retire_delay_ms 100
drain_timeout_ms 1000
EOF

assert_contains() {
  local haystack="$1" needle="$2" label="$3"
  if [[ "$haystack" != *"$needle"* ]]; then
    echo "ASSERT FAILED ($label): missing '$needle' in: $haystack" >&2
    exit 1
  fi
}

assert_eq() {
  local actual="$1" expected="$2" label="$3"
  if [ "$actual" != "$expected" ]; then
    echo "ASSERT FAILED ($label): expected '$expected' got '$actual'" >&2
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
  "$HOST" serve --config "$EXT/clevis.conf" >> "$EXT/host.log" 2>&1 &
  HOST_PID=$!
  for _ in $(seq 1 100); do
    if [ -S "$SOCK" ]; then
      return 0
    fi
    if ! kill -0 "$HOST_PID" 2>/dev/null; then
      echo "host exited during startup" >&2
      cat "$EXT/host.log" >&2
      exit 1
    fi
    sleep 0.1
  done
  echo "host did not create control socket" >&2
  cat "$EXT/host.log" >&2
  exit 1
}

stop_host() {
  if [ -n "$HOST_PID" ]; then
    kill "$HOST_PID" 2>/dev/null || true
    wait "$HOST_PID" 2>/dev/null || true
    HOST_PID=""
  fi
  sleep 0.2
}

unwrap_payload() {
  python3 -c 'import json,sys
d=json.loads(sys.argv[1])
print(d.get("payload", ""))' "$1"
}

control() {
  local method="$1" payload="${2:-}" raw
  if [ -n "$payload" ]; then
    raw=$("$CLEVIS" call /system/plugin-bridge/control "$method" --payload "$payload" --as cli --socket "$SOCK")
  else
    raw=$("$CLEVIS" call /system/plugin-bridge/control "$method" --as cli --socket "$SOCK")
  fi
  unwrap_payload "$raw"
}

call_probe() {
  local method="$1" payload="${2:-}" raw
  if [ -n "$payload" ]; then
    raw=$("$CLEVIS" call /demo/probe "$method" --payload "$payload" --as cli --socket "$SOCK")
  else
    raw=$("$CLEVIS" call /demo/probe "$method" --as cli --socket "$SOCK")
  fi
  unwrap_payload "$raw"
}

echo "== plugin-bridge 1: preload, eager local default and policy persistence =="
start_host
PING=$(control ping)
assert_contains "$PING" '"ok":true' "plugin-bridge control ping"
STATUS=$(control status)
assert_contains "$STATUS" '"default_target":"local"' "default policy local"
GRANT_CLI=$("$CLEVIS" grant cli /demo/a --socket "$SOCK")
GRANT_CLI=$("$CLEVIS" grant cli /demo/b --socket "$SOCK")
# plugin-a and plugin-b stay local with the default policy.
CALL_A=$("$CLEVIS" call /demo/a ping --as cli --socket "$SOCK")
assert_contains "$CALL_A" 'pong A' "plugin-a local call"
CALL_B=$("$CLEVIS" call /demo/b ping --as cli --socket "$SOCK")
assert_contains "$CALL_B" 'pong B' "plugin-b local call"
expect_fail "probe not installed yet" "$CLEVIS" call /demo/probe ping --as cli --socket "$SOCK"
POLICY=$(control set_policy '{"path":"/demo/probe","target":"group:g1"}')
assert_contains "$POLICY" '"epoch":2' "policy set bumps epoch"
STATUS=$(control status)
assert_contains "$STATUS" '"/demo/probe":"group:g1"' "status reports path rule"
stop_host

echo "== plugin-bridge 2: install probe, remote load and transparent RPC =="
mkdir -p "$EXT/plugins/example/plugin-bridge-probe"
install_ordinary_signed plugin-bridge-probe plugin-bridge-probe libclevis_plugin_bridge_probe.so
start_host
STATUS=$(control status)
assert_contains "$STATUS" '"default_target":"local"' "policy default survives restart"
assert_contains "$STATUS" '"/demo/probe":"group:g1"' "path policy survives restart"
GRANT_CLI=$("$CLEVIS" grant cli /demo/a --socket "$SOCK")
GRANT_CLI=$("$CLEVIS" grant cli /demo/b --socket "$SOCK")
GRANT_PROBE_A=$("$CLEVIS" grant plugin-bridge-probe /demo/a --socket "$SOCK")
GRANT_PROBE_B=$("$CLEVIS" grant plugin-bridge-probe /demo/b --socket "$SOCK")
GRANT_PROBE_E=$("$CLEVIS" grant plugin-bridge-probe /demo/probe/events --socket "$SOCK")
GRANT_CLI=$("$CLEVIS" grant cli /demo/probe --socket "$SOCK")
SNAP=$("$CLEVIS" snapshot --socket "$SOCK")
python3 -c 'import json,sys
d=json.loads(sys.argv[1])
p={x["plugin_id"]:x for x in d["plugins"]}
probe=p["plugin-bridge-probe"]
assert probe["state"] == "accepting", probe
' "$SNAP"
PING=$(call_probe ping 'from-e2e')
assert_eq "$PING" 'pong probe: from-e2e' "remote probe ping"
LARGE=$(call_probe large)
assert_eq "${#LARGE}" '8192' "remote probe large payload"
HEALTH_MARKER=$(call_probe state_get 'probe:health')
assert_eq "$HEALTH_MARKER" 'ok' "probe health HostApi callback during load"
HOST_LARGE=$(call_probe host_large 'payload')
# 900 KiB crosses both the worker HostApi (512 KiB) and bridge SDK (4 KiB)
# retry buffers while staying below the local plugin buffer, so only bridge
# retry deduplication can keep the side-effect counter at 1.
assert_eq "$HOST_LARGE" 'counter:1;len=921610' "large host response retried without duplicate side effect"
STATE_SET=$(call_probe state_set 'k1=v1')
assert_contains "$STATE_SET" 'ok' "remote state_set"
STATE_GET=$(call_probe state_get 'k1')
assert_eq "$STATE_GET" 'v1' "remote state_get"
HOST_CALL=$(call_probe host_call 'hi')
assert_eq "$HOST_CALL" 'probe->B:pong B' "remote host invoke to local plugin B"
ASYNC_CALL=$(call_probe async_call 'go')
assert_eq "$ASYNC_CALL" 'probe-async->B:pong B' "remote host invoke_async to local plugin B"
STREAM_CALL=$(call_probe stream_via_host 'tag')
assert_eq "$STREAM_CALL" 'chunk-1:tag|chunk-2|chunk-3' "remote host stream to local plugin A"
EVENT_CALL=$(call_probe event_roundtrip 'evt-1')
assert_eq "$EVENT_CALL" 'evt-1' "remote event roundtrip"
STATUS=$(control status)
assert_contains "$STATUS" '"groups"' "status groups present"
GROUP_INFO=$(control list_groups)
assert_contains "$GROUP_INFO" 'probe' "group has probe desired"
python3 - "$BRIDGE_SOCK" <<'PY'
import socket, struct, sys
path = sys.argv[1]
def enc_str(value):
    raw = value.encode()
    return struct.pack("<Q", len(raw)) + raw
def rejected(payload):
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(2.0)
    sock.connect(path)
    try:
        sock.sendall(struct.pack(">I", len(payload)) + payload)
        try:
            data = sock.recv(4)
        except (socket.timeout, ConnectionResetError, BrokenPipeError):
            return True
        return data == b""
    finally:
        sock.close()
host_hello = struct.pack("<I", 0) + struct.pack("<I", 1) + enc_str("forged-host-token")
assert rejected(host_hello), "bridge accepted unauthenticated HostHello"
worker_hello = (
    struct.pack("<I", 2)
    + struct.pack("<I", 1)
    + enc_str("g1")
    + enc_str("forged-worker")
    + struct.pack("<I", 1)
    + enc_str("forged-worker-token")
)
assert rejected(worker_hello), "bridge accepted impersonated WorkerHello"
print("unauthorized bridge sockets rejected")
PY

echo "== plugin-bridge 2b: remote state migration callback 1 -> 2 =="
CARGO_TARGET_DIR="$EXT/target-state2" "$CARGO" build --release -p clevis-plugin-bridge-probe --features state_v2 >/dev/null
cp "$EXT/target-state2/release/libclevis_plugin_bridge_probe.so" "$EXT/libclevis_plugin_bridge_probe_state2.so"
"$CLEVIS" trust sign "$EXT/libclevis_plugin_bridge_probe_state2.so" --key "$KEY" >/dev/null
sed 's/^state 1$/state 2/' plugins/example/plugin-bridge-probe/plugin.clevis > "$EXT/plugin-bridge-probe-state2.clevis"
RELOAD_STATE=$("$CLEVIS" plugin reload plugin-bridge-probe \
  --library "$EXT/libclevis_plugin_bridge_probe_state2.so" \
  --manifest "$EXT/plugin-bridge-probe-state2.clevis" --socket "$SOCK")
assert_contains "$RELOAD_STATE" '"status":"committed"' "remote state schema migration committed"
SNAP_STATE=$("$CLEVIS" snapshot --socket "$SOCK")
assert_contains "$SNAP_STATE" '"state_schema":2' "snapshot shows migrated remote schema"
MIGRATED=$(call_probe state_get 'probe:migrated')
assert_eq "$MIGRATED" 'yes' "probe migration HostApi callback"

echo "== plugin-bridge 3: worker crash isolation and automatic restart =="
set +e
call_probe crash >/dev/null 2>&1
set -e
RECOVERED=0
for _ in $(seq 1 60); do
  set +e
  PING=$(call_probe ping 'after-crash' 2>/dev/null)
  code=$?
  set -e
  if [ "$code" -eq 0 ] && [[ "$PING" == *"after-crash"* ]]; then
    RECOVERED=1
    break
  fi
  sleep 0.25
done
if [ "$RECOVERED" != "1" ]; then
  echo "ASSERT FAILED: worker did not recover after crash" >&2
  tail -100 "$EXT/host.log" >&2
  exit 1
fi
STREAM_CALL=$(call_probe stream_via_host 'again')
assert_eq "$STREAM_CALL" 'chunk-1:again|chunk-2|chunk-3' "stream works after restart"
GROUP_AFTER_CRASH=$(control list_groups)
python3 - "$GROUP_AFTER_CRASH" <<'PY'
import json, sys
groups = {g["group_id"]: g for g in json.loads(sys.argv[1])["groups"]}
g1 = groups["g1"]
assert g1["state"] == "running", g1
assert g1["worker_generation"] >= 2, g1
assert "plugin-bridge-probe" in g1["plugins"], g1
PY

echo "== plugin-bridge 4: path switch back to local and dynamic group changes =="
POLICY=$(control set_policy '{"path":"/demo/probe","target":"local"}')
assert_contains "$POLICY" '"epoch":3' "switch policy epoch"
"$CLEVIS" plugin reload plugin-bridge-probe --socket "$SOCK" >/dev/null
PING=$(call_probe ping 'local-now')
assert_eq "$PING" 'pong probe: local-now' "probe call after switch local"
STATUS=$(control status)
assert_contains "$STATUS" '"/demo/probe":"local"' "status shows local rule"
POLICY=$(control set_policy '{"path":"/demo/probe","target":"group:g2"}')
assert_contains "$POLICY" '"epoch":4' "switch policy to group:g2"
"$CLEVIS" plugin reload plugin-bridge-probe --socket "$SOCK" >/dev/null
PING=$(call_probe ping 'g2')
assert_eq "$PING" 'pong probe: g2' "probe call on group g2"
GROUP_INFO=$(control list_groups)
assert_contains "$GROUP_INFO" 'g2' "g2 group exists"
RESTART=$(control restart_group '{"group_id":"g2"}')
assert_contains "$RESTART" '"worker_generation":2' "restart_group response"
assert_contains "$RESTART" '"state":"running"' "restart_group running"
PING=$(call_probe ping 'restarted')
assert_eq "$PING" 'pong probe: restarted' "probe works after group restart"
STOP=$(control stop_group '{"group_id":"g2"}')
assert_contains "$STOP" '"state":"stopped"' "stop_group response"
RESTART_STOPPED=$(control restart_group '{"group_id":"g2"}')
assert_contains "$RESTART_STOPPED" '"state":"running"' "restart_group after stop succeeds"
"$CLEVIS" plugin reload plugin-bridge-probe --socket "$SOCK" >/dev/null
PING=$(call_probe ping 'after-stop-restart')
assert_eq "$PING" 'pong probe: after-stop-restart' "probe works after stop then restart"
POLICY=$(control set_policy '{"path":"/demo/probe","target":"group:g1"}')
assert_contains "$POLICY" '"epoch":5' "switch policy to group:g1"
"$CLEVIS" plugin reload plugin-bridge-probe --socket "$SOCK" >/dev/null
PING=$(call_probe ping 'direct-g1')
assert_eq "$PING" 'pong probe: direct-g1' "probe call on group g1"
POLICY=$(control set_policy '{"path":"/demo/probe","target":"group:g2"}')
assert_contains "$POLICY" '"epoch":6' "direct switch policy to group:g2"
"$CLEVIS" plugin reload plugin-bridge-probe --socket "$SOCK" >/dev/null
PING=$(call_probe ping 'direct-g2')
assert_eq "$PING" 'pong probe: direct-g2' "probe call after direct g1 -> g2 switch"
GROUP_DIRECT=$(control list_groups)
python3 - "$GROUP_DIRECT" <<'PY'
import json, sys
groups = {g["group_id"]: g for g in json.loads(sys.argv[1])["groups"]}
assert "plugin-bridge-probe" in groups["g2"]["plugins"], groups["g2"]
assert "plugin-bridge-probe" not in groups["g1"]["plugins"], groups["g1"]
PY

echo "== plugin-bridge 5: invalid policy, default local unchanged and shutdown =="
expect_fail "default target must be local" control set_policy '{"default_target":"group:g9"}'
expect_fail "invalid group id rejected" control set_policy '{"path":"/demo/probe","target":"group:bad id"}'
CALL_A=$("$CLEVIS" call /demo/a ping --as cli --socket "$SOCK")
assert_contains "$CALL_A" 'pong A' "plugin-a still local after policy changes"
CALL_B=$("$CLEVIS" call /demo/b ping --as cli --socket "$SOCK")
assert_contains "$CALL_B" 'pong B' "plugin-b still local after policy changes"
SHUTDOWN=$(control shutdown)
assert_contains "$SHUTDOWN" '"ok":true' "shutdown response"
stop_host
if pgrep -f "plugin-process.*--socket $BRIDGE_SOCK" >/dev/null 2>&1; then
  echo "ASSERT FAILED: worker process still running after shutdown" >&2
  pgrep -af "plugin-process.*--socket $BRIDGE_SOCK" >&2
  exit 1
fi
echo "plugin-bridge e2e verification passed"