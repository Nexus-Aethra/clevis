#!/usr/bin/env bash
# End-to-end coexistence check for one clevis-host process running two
# v-kernels (alpha/beta) together with per-v-kernel plugin-bridge worker
# hosts.
#
#   * alpha loads plugin-bridge, routes /demo/probe to worker group g1 and
#     executes plugin-bridge-probe inside a real plugin-owned worker child
#     (`clevis-host plugin-process <plugin-bridge-library> ...`);
#     ping/state/host_call RPCs cross the bridge and the worker HostApi.
#   * beta gets its own isolated bridge socket/token but keeps everything
#     local; no beta worker is ever spawned.
#   * v-kernel control plane (list/status/start/stop) and data plane
#     (vk data TablePut/TableGet) stay isolated between alpha and beta.
#   * stopping a v-kernel / the host leaves no worker child or clevis-host
#     process behind.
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
    "$CARGO" build --release \
      -p clevis-cli -p clevis-host \
      -p clevis-bridge-plugin -p clevis-plugin-bridge-probe \
      -p clevis-plugin-a -p clevis-plugin-b >/dev/null
  else
    "$CARGO" build \
      -p clevis-cli -p clevis-host \
      -p clevis-bridge-plugin -p clevis-plugin-bridge-probe \
      -p clevis-plugin-a -p clevis-plugin-b >/dev/null
  fi
fi

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}/$PROFILE"
CLEVIS="$TARGET_DIR/clevis"
HOST="$TARGET_DIR/clevis-host"
[ -x "$CLEVIS" ] || { echo "missing built CLI: $CLEVIS" >&2; exit 1; }
[ -x "$HOST" ] || { echo "missing built host: $HOST" >&2; exit 1; }

# Unique per-run directory (mktemp creates it 0700) so concurrent or aborted
# runs never collide and one run can never delete another's sockets/plugins.
EXT="$(mktemp -d "$ROOT/.clevis-vkernel-bridge.XXXXXX")"
# Best-effort cleanup even before the full teardown helpers are defined.
trap 'rm -rf "$EXT"' EXIT
CONFIG_ROOT="$EXT/config-root"
DATA_DIR="$EXT/user-data"
PLUGIN_DIR="$EXT/plugins"
mkdir -p "$CONFIG_ROOT" "$DATA_DIR" \
  "$PLUGIN_DIR/sys/plugin-bridge" \
  "$PLUGIN_DIR/plugin-a" \
  "$PLUGIN_DIR/plugin-b" \
  "$PLUGIN_DIR/plugin-bridge-probe"

# System plugin under sys/ so the kernel catalog classifies it as system.
cp plugins/sys/plugin-bridge/plugin.clevis "$PLUGIN_DIR/sys/plugin-bridge/"
cp "$TARGET_DIR/libclevis_bridge_plugin.so" "$PLUGIN_DIR/sys/plugin-bridge/"

# Ordinary v-kernel plugins (flat layout, matching verify-vkernel.sh).
cp plugins/example/plugin-a/plugin.clevis "$PLUGIN_DIR/plugin-a/"
cp "$TARGET_DIR/libclevis_plugin_a.so" "$PLUGIN_DIR/plugin-a/"
cp plugins/example/plugin-b/plugin.clevis "$PLUGIN_DIR/plugin-b/"
cp "$TARGET_DIR/libclevis_plugin_b.so" "$PLUGIN_DIR/plugin-b/"
cp plugins/example/plugin-bridge-probe/plugin.clevis "$PLUGIN_DIR/plugin-bridge-probe/"
cp "$TARGET_DIR/libclevis_plugin_bridge_probe.so" "$PLUGIN_DIR/plugin-bridge-probe/"

SOCK="$DATA_DIR/run/clevis-host.sock"
ALPHA_BRIDGE_SOCK="$DATA_DIR/run/bridge-alpha.sock"
BETA_BRIDGE_SOCK="$DATA_DIR/run/bridge-beta.sock"
HOST_PID=""

# Linux sun_path is 108 bytes including the NUL terminator (107 usable). Fail
# fast with the offending path instead of a confusing bind/connect error.
for _sock_path in "$SOCK" "$ALPHA_BRIDGE_SOCK" "$BETA_BRIDGE_SOCK"; do
  if [ "${#_sock_path}" -gt 107 ]; then
    echo "socket path too long (${#_sock_path} > 107 bytes): $_sock_path" >&2
    exit 1
  fi
done

# Workers spawned for THIS run only, matched by the plugin-process mode plus
# the EXT-specific bridge socket prefix, so an unrelated clevis-host process
# on a shared machine cannot cause false failures or be killed by this script.
bridge_workers() {
  ps -eo pid=,args= 2>/dev/null \
    | grep -F "plugin-process" \
    | grep -F -- "--socket $DATA_DIR/run/bridge-" \
    | grep -v grep || true
}
bridge_worker_pids() {
  bridge_workers | awk '{print $1}'
}
bridge_worker_for() {
  bridge_workers | grep -F "$1" || true
}

# Decoy worker: same `plugin-process` worker shape but its socket lives outside
# the $DATA_DIR/run/bridge- prefix, so the scoped matcher must never select or
# kill it. It proves teardown is prefix-scoped rather than a global pkill.
DECOY_PID=""
DECOY_SOCK="$EXT/decoy/bridge-decoy.sock"
DECOY_PIDFILE="$EXT/decoy/decoy.pid"
start_decoy_worker() {
  mkdir -p "$EXT/decoy"
  cat > "$EXT/decoy/clevis-host" <<SH
#!/usr/bin/env bash
echo "\$\$" > "$DECOY_PIDFILE"
trap 'exit 0' TERM INT
sleep 300 &
wait \$!
SH
  chmod +x "$EXT/decoy/clevis-host"
  setsid "$EXT/decoy/clevis-host" plugin-process decoy-worker --socket "$DECOY_SOCK" \
    </dev/null >/dev/null 2>&1 &
  for _ in $(seq 1 30); do
    [ -s "$DECOY_PIDFILE" ] && break
    sleep 0.1
  done
  DECOY_PID="$(cat "$DECOY_PIDFILE" 2>/dev/null || true)"
}
kill_decoy_worker() {
  [ -n "$DECOY_PID" ] || return 0
  if kill -0 "$DECOY_PID" 2>/dev/null; then
    # setsid made the wrapper a process-group leader; signal the whole group so
    # the `sleep` child is reaped too.
    kill -TERM "-$DECOY_PID" 2>/dev/null || kill -TERM "$DECOY_PID" 2>/dev/null || true
    sleep 0.2
    kill -KILL "-$DECOY_PID" 2>/dev/null || kill -KILL "$DECOY_PID" 2>/dev/null || true
  fi
  DECOY_PID=""
}
decoy_is_scoped_match() {
  bridge_worker_pids | awk -v p="$DECOY_PID" '$1 == p { found = 1 } END { exit found ? 0 : 1 }'
}
wait_for_host_exit() {
  local pid="$1" i
  for i in $(seq 1 80); do
    kill -0 "$pid" 2>/dev/null || return 0
    sleep 0.1
  done
  return 1
}
wait_for_scoped_workers_gone() {
  local i
  for i in $(seq 1 50); do
    [ -z "$(bridge_worker_pids)" ] && return 0
    sleep 0.1
  done
  return 1
}
teardown() {
  # Ask the host to terminate; an in-band bridge shutdown normally reaps the
  # workers first. Poll for real exit instead of a fixed sleep.
  if [ -n "$HOST_PID" ] && kill -0 "$HOST_PID" 2>/dev/null; then
    kill -TERM "$HOST_PID" 2>/dev/null || true
    if ! wait_for_host_exit "$HOST_PID"; then
      kill -KILL "$HOST_PID" 2>/dev/null || true
    fi
    wait "$HOST_PID" 2>/dev/null || true
  fi
  # Scoped fallback for any worker whose bridge shutdown did not reap it.
  local pids
  pids="$(bridge_worker_pids)"
  if [ -n "$pids" ]; then
    # shellcheck disable=SC2086
    kill -TERM $pids 2>/dev/null || true
    if ! wait_for_scoped_workers_gone; then
      pids="$(bridge_worker_pids)"
      # shellcheck disable=SC2086
      kill -KILL $pids 2>/dev/null || true
    fi
  fi
}
cleanup() {
  teardown || true
  kill_decoy_worker || true
  rm -rf "$EXT"
}
trap cleanup EXIT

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
assert_eq() {
  local actual="$1" expected="$2" label="$3"
  if [ "$actual" != "$expected" ]; then
    echo "ASSERT FAILED ($label): '$actual' != '$expected'" >&2
    exit 1
  fi
}
assert_json() {
  local payload="$1" expression="$2" label="$3"
  python3 -c 'import json,sys
payload=json.loads(sys.argv[1]); expression=sys.argv[2]
if not eval(expression, {}, {"d": payload}):
    raise SystemExit(f"assertion failed: {expression}: {payload}")' "$payload" "$expression"
}
assert_mode() {
  local path="$1" expected="$2" label="$3" mode
  mode="$(stat -c '%a' "$path" 2>/dev/null || echo missing)"
  assert_eq "$mode" "$expected" "$label ($path)"
}
expect_fail() {
  # usage: expect_fail LABEL ERE_PATTERN -- command...
  # Requires both a non-zero exit and a real error code/message matching
  # PATTERN, so an unrelated failure (usage/transport/timeout) cannot fake pass.
  local label="$1" pattern="$2"; shift 2
  [ "${1:-}" = "--" ] && shift
  set +e
  local OUT code
  OUT="$("$@" 2>&1)"
  code=$?
  set -e
  if [ "$code" -eq 0 ]; then
    echo "EXPECTED FAILURE ($label): command unexpectedly succeeded: $OUT" >&2
    exit 1
  fi
  # Flatten multi-line JSON/pretty-printed payloads before matching so a
  # structured error spread across lines cannot evade the pattern check.
  local FLAT
  FLAT="$(printf '%s' "$OUT" | tr '\r\n' '  ')"
  if ! grep -Eqi -- "$pattern" <<<"$FLAT"; then
    echo "EXPECTED FAILURE ($label): exited $code but output did not match /$pattern/; output: $OUT" >&2
    exit 1
  fi
}

"$CLEVIS" init --config-root "$CONFIG_ROOT" --data-dir "$DATA_DIR" >/dev/null

echo "== vk-bridge 1: headless host + alpha/beta v-kernels =="
start_decoy_worker
[ -n "$DECOY_PID" ] || { echo "failed to start out-of-scope decoy worker" >&2; exit 1; }
if decoy_is_scoped_match; then
  echo "ASSERT FAILED: decoy worker was matched by the scoped worker selector" >&2
  exit 1
fi
"$HOST" serve --headless --config-root "$CONFIG_ROOT" --plugin-dir "$PLUGIN_DIR" \
  > "$EXT/host.log" 2>&1 &
HOST_PID=$!
for _ in $(seq 1 100); do
  [ -S "$SOCK" ] && [ -f "$SOCK.token" ] && break
  if ! kill -0 "$HOST_PID" 2>/dev/null; then
    echo "headless host exited early" >&2
    cat "$EXT/host.log" >&2
    exit 1
  fi
  sleep 0.1
done
[ -S "$SOCK" ] || { echo "headless control socket missing" >&2; cat "$EXT/host.log" >&2; exit 1; }

# Main control endpoint hardening: a real socket (never a symlink), a non-empty
# regular token file that is not a symlink, and owner-only modes.
[ ! -L "$SOCK" ] || { echo "ASSERT FAILED: control socket is a symlink" >&2; exit 1; }
[ -f "$SOCK.token" ] && [ ! -L "$SOCK.token" ] && [ -s "$SOCK.token" ] \
  || { echo "ASSERT FAILED: control token missing/empty/symlink" >&2; exit 1; }
assert_mode "$SOCK" 600 "control socket mode"
assert_mode "$SOCK.token" 600 "control token mode"

vk() { timeout --kill-after=5 60 "$CLEVIS" vkernel "$@" --config-root "$CONFIG_ROOT"; }

# Runs `vk call` and prints the decoded inner plugin payload string.
vk_payload() {
  local raw
  raw="$(vk call "$@")"
  python3 -c 'import json,sys
d=json.loads(sys.argv[1])
assert d.get("ok") is True, d
sys.stdout.write(d.get("payload") or "")' "$raw"
}

CREATE_ALPHA="$(vk create alpha --display-name Alpha \
  --kernel-services nexusdb,storage-data \
  --plugins plugin-a,plugin-b,plugin-bridge-probe)"
assert_json "$CREATE_ALPHA" 'd["ok"] is True and d["vkernel"] == "alpha"' "create alpha"
# beta explicitly lists plugin-bridge too: the bootstrap auto-preload plus
# the explicit --plugins entry must dedupe to a single load (no already-loaded
# error, no duplicate mounts/grants).
CREATE_BETA="$(vk create beta --display-name Beta \
  --kernel-services nexusdb,storage-data \
  --plugins plugin-a,plugin-b,plugin-bridge)"
assert_json "$CREATE_BETA" 'd["ok"] is True and d["vkernel"] == "beta"' "create beta"

vk start alpha >/dev/null
vk start beta >/dev/null
LIST_OUT="$(vk list)"
assert_json "$LIST_OUT" \
  'len([v for v in d["vkernels"] if v["running"]]) == 2 and any(v["id"]=="alpha" for v in d["vkernels"]) and any(v["id"]=="beta" for v in d["vkernels"])' \
  "list shows alpha+beta running"
STATUS_ALPHA="$(vk status alpha)"
assert_json "$STATUS_ALPHA" '(d.get("info") or d).get("running") is True' "status alpha running"

# Each v-kernel bootstraps its own bridge plugin + socket.
[ -S "$ALPHA_BRIDGE_SOCK" ] || { echo "alpha bridge socket missing" >&2; cat "$EXT/host.log" >&2; exit 1; }
[ -S "$BETA_BRIDGE_SOCK" ] || { echo "beta bridge socket missing" >&2; cat "$EXT/host.log" >&2; exit 1; }

# Socket hardening: bridge sockets 0600, private run directory 0700.
assert_mode "$ALPHA_BRIDGE_SOCK" 600 "alpha bridge socket mode"
assert_mode "$BETA_BRIDGE_SOCK" 600 "beta bridge socket mode"
assert_mode "$DATA_DIR/run" 700 "bridge run directory mode"

# Negative frame/auth matrix on BOTH bridge sockets. Every malformed or
# unauthenticated connection must be closed by the server with zero response
# bytes and without a timeout; afterwards both bridges must still serve
# control requests (one independent accept thread per connection).
bridge_negative_matrix() {
  local sock="$1" label="$2"
  timeout 30 python3 - "$sock" "$label" <<'PY'
import socket, struct, sys
path, label = sys.argv[1], sys.argv[2]

def enc_str(value: str) -> bytes:
    raw = value.encode()
    return struct.pack("<Q", len(raw)) + raw

def frame(payload: bytes) -> bytes:
    return struct.pack(">I", len(payload)) + payload

def expect_closed(sock, case):
    sock.settimeout(2.0)
    try:
        sock.shutdown(socket.SHUT_WR)
    except OSError:
        pass
    received = b""
    try:
        while True:
            data = sock.recv(4096)
            if not data:
                break
            received += data
            if len(received) > 64:
                break
    except (ConnectionResetError, BrokenPipeError):
        pass
    except socket.timeout:
        raise SystemExit(f"[{label}/{case}] bridge did not close (timeout)")
    assert received == b"", f"[{label}/{case}] bridge sent bytes before close: {received!r}"

def connect():
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(2.0)
    s.connect(path)
    return s

def send_raw(case, raw):
    s = connect()
    try:
        s.sendall(raw)
    except (BrokenPipeError, ConnectionResetError):
        pass
    expect_closed(s, case)
    s.close()
    print(f"[{label}] {case}: closed without response")

# 1. Well-formed frame with a wrong token (also fails the SO_PEERCRED host check).
bad_hello = struct.pack("<I", 0) + struct.pack("<I", 1) + enc_str("forged-host-token")
send_raw("wrong-token", frame(bad_hello))

# 2. Truncated 4-byte length header (only 2 bytes delivered before EOF).
send_raw("truncated-length-header", b"\x00\x00")

# 3. Declared huge body length then EOF without any body bytes.
send_raw("huge-length-then-eof", struct.pack(">I", 10_000_000))

# 4. Valid length prefix followed by garbage bincode.
send_raw("garbage-bincode", frame(b"\xde\xad\xbe\xef\x00\x01\x02"))

# 5. Zero-length frame (illegal empty body).
send_raw("zero-length-frame", struct.pack(">I", 0))

# 6. Unsupported protocol version with a syntactically valid token string.
proto999 = struct.pack("<I", 0) + struct.pack("<I", 999) + enc_str("anything")
send_raw("protocol-999", frame(proto999))
PY
}
bridge_negative_matrix "$ALPHA_BRIDGE_SOCK" alpha
bridge_negative_matrix "$BETA_BRIDGE_SOCK" beta
# Malformed connections must not crash the listener / accept threads. The
# control ping payload carries an inner "ok"; the status payload is the status
# object itself (no inner ok), so assert a stable status field there.
assert_contains "$(vk_payload alpha /system/plugin-bridge/control ping)" \
  '"ok":true' "alpha bridge healthy after negative matrix"
assert_contains "$(vk_payload beta /system/plugin-bridge/control status)" \
  '"protocol":1' "beta bridge healthy after negative matrix"

ALPHA_PING="$(vk_payload alpha /system/plugin-bridge/control ping)"
assert_contains "$ALPHA_PING" '"ok":true' "alpha bridge control ping"
BETA_STATUS="$(vk_payload beta /system/plugin-bridge/control status)"
assert_contains "$BETA_STATUS" '"default_target":"local"' "beta bridge defaults to local"
assert_not_contains "$BETA_STATUS" "/demo/probe" "beta has no probe policy"

# Default policy keeps plugin-a/b local in both v-kernels.
assert_contains "$(vk_payload alpha /demo/a ping --payload local-a)" 'pong A' "alpha plugin-a local before policy"
assert_contains "$(vk_payload beta /demo/a ping --payload beta-local)" 'pong A' "beta plugin-a local"

echo "== vk-bridge 2: alpha policy -> group:g1, restart to load probe remotely =="
POLICY="$(vk_payload alpha /system/plugin-bridge/control set_policy \
  --payload '{"path":"/demo/probe","target":"group:g1"}')"
assert_contains "$POLICY" '"epoch":2' "alpha policy set bumps epoch"
assert_contains "$POLICY" '"/demo/probe":"group:g1"' "alpha policy rule recorded"

# Probe runs in a worker and calls plugin-b (and plugin-a streams) over HostApi.
vk grant alpha plugin-bridge-probe /demo/a >/dev/null
vk grant alpha plugin-bridge-probe /demo/b >/dev/null

# Stop/re-start rebuilds the runtime: bridge reloads persisted policy and the
# probe generation resolves to the remote group.
vk stop alpha >/dev/null
for _ in $(seq 1 50); do [ ! -e "$ALPHA_BRIDGE_SOCK" ] && break; sleep 0.1; done
[ ! -e "$ALPHA_BRIDGE_SOCK" ] || { echo "alpha bridge socket left after stop" >&2; exit 1; }
vk start alpha >/dev/null
# Grants are persisted per v-kernel and re-applied; re-grant for the live runtime.
vk grant alpha plugin-bridge-probe /demo/a >/dev/null
vk grant alpha plugin-bridge-probe /demo/b >/dev/null

echo "== vk-bridge 3: real plugin-process worker child executes probe over the bridge =="
PROBE_PING="$(vk_payload alpha /demo/probe ping --payload from-alpha)"
assert_eq "$PROBE_PING" 'pong probe: from-alpha' "remote probe ping via worker"

# Binary-safe / shell-metacharacter payload round-trip. The value travels as a
# single argv element and must be echoed verbatim (including quotes, newline,
# UTF-8 and shell metacharacters). The embedded $(...), backticks and ';'
# canaries must never be evaluated by a shell: any such evaluation would touch
# the canary files below.
INJECT="$(EXT="$EXT" python3 - <<'PY'
import os, sys
ext = os.environ["EXT"]
can1 = "$(touch " + ext + "/SHELL_INJECTED)"
can2 = "`touch " + ext + "/SHELL_INJECTED2`"
can3 = "; touch " + ext + "/SHELL_INJECTED3"
payload = ("q='single' \"double\" " + can1 + " " + can2 + " " + can3
           + " a&b|c<>d e\né☃\nline2")
sys.stdout.write(payload)
PY
)"
PROBE_INJECT="$(vk_payload alpha /demo/probe ping --payload "$INJECT")"
assert_eq "$PROBE_INJECT" "pong probe: $INJECT" \
  "special-character payload round-trips verbatim"
for canary in SHELL_INJECTED SHELL_INJECTED2 SHELL_INJECTED3; do
  if [ -e "$EXT/$canary" ]; then
    echo "ASSERT FAILED: shell injection canary was created: $canary" >&2
    exit 1
  fi
done
echo "special-character payload preserved without shell evaluation"

WORKER_PID="$(bridge_worker_for bridge-alpha.sock | awk '{print $1}' | head -1)"
[ -n "$WORKER_PID" ] || { echo "no worker child for alpha bridge socket" >&2; cat "$EXT/host.log" >&2; exit 1; }
WORKER_PPID="$(ps -o ppid= -p "$WORKER_PID" | tr -d ' ')"
assert_eq "$WORKER_PPID" "$HOST_PID" "worker is a child of the clevis-host process"
WORKER_COUNT="$(bridge_worker_pids | wc -l | tr -d ' ')"
assert_eq "$WORKER_COUNT" "1" "exactly one scoped worker process (alpha g1)"
# The selector must not emit duplicate PIDs, and the child re-execs the host
# binary in its generic plugin-process mode (no standalone worker binary).
DUP_PIDS="$(bridge_worker_pids | sort | uniq -d)"
assert_eq "$DUP_PIDS" "" "scoped worker PIDs are unique"
WORKER_COMM="$(ps -o comm= -p "$WORKER_PID" 2>/dev/null | tr -d '[:space:]')"
assert_eq "$WORKER_COMM" "clevis-host" "worker process re-execs clevis-host"

PROBE_STATE_SET="$(vk_payload alpha /demo/probe state_set --payload 'k1=v1')"
assert_contains "$PROBE_STATE_SET" 'ok' "remote probe state_set"
PROBE_STATE_GET="$(vk_payload alpha /demo/probe state_get --payload k1)"
assert_eq "$PROBE_STATE_GET" 'v1' "remote probe state_get through worker HostApi"

PROBE_HOST_CALL="$(vk_payload alpha /demo/probe host_call --payload hi)"
assert_eq "$PROBE_HOST_CALL" 'probe->B:pong B' "worker host_call reaches local plugin-b"

PROBE_STREAM="$(vk_payload alpha /demo/probe stream_via_host --payload tag)"
assert_eq "$PROBE_STREAM" 'chunk-1:tag|chunk-2|chunk-3' "worker host stream reaches plugin-a"

GROUP_INFO="$(vk_payload alpha /system/plugin-bridge/control list_groups)"
assert_contains "$GROUP_INFO" 'g1' "alpha group g1 registered"
assert_contains "$GROUP_INFO" 'plugin-bridge-probe' "g1 owns the probe"
ALPHA_STATUS="$(vk_payload alpha /system/plugin-bridge/control status)"
assert_contains "$ALPHA_STATUS" '"/demo/probe":"group:g1"' "alpha status keeps probe rule"

echo "== vk-bridge 4: beta stays local and isolated; no beta worker =="
BETA_A="$(vk_payload beta /demo/a ping --payload beta-still-local)"
assert_contains "$BETA_A" 'pong A' "beta plugin-a still local"
BETA_B="$(vk_payload beta /demo/b ping --payload beta-b)"
assert_contains "$BETA_B" 'pong B' "beta plugin-b still local"
BETA_STATUS_2="$(vk_payload beta /system/plugin-bridge/control status)"
assert_contains "$BETA_STATUS_2" '"default_target":"local"' "beta policy remains local"
assert_not_contains "$BETA_STATUS_2" "/demo/probe" "beta never received alpha policy"
BETA_WORKER="$(bridge_worker_for bridge-beta.sock)"
assert_eq "$BETA_WORKER" "" "no worker spawned for beta"
WORKER_COUNT_2="$(bridge_worker_pids | wc -l | tr -d ' ')"
assert_eq "$WORKER_COUNT_2" "1" "still only the alpha worker"
# Metadata proof: the explicit --plugins plugin-bridge entry is recorded once
# and the probe plugin (and thus its route/grant) is absent from beta.
assert_json "$(vk status beta)" \
  'len((d.get("info") or d).get("plugins") or [])==3 and ((d.get("info") or d).get("plugins") or []).count("plugin-bridge")==1 and "plugin-a" in ((d.get("info") or d).get("plugins") or []) and "plugin-b" in ((d.get("info") or d).get("plugins") or []) and "plugin-bridge-probe" not in ((d.get("info") or d).get("plugins") or [])' \
  "beta records explicit plugin-bridge exactly once (plugin-a/b/bridge) and not plugin-bridge-probe"
# The probe call must be refused for the specific missing/ungranted route. The
# host authorization gate runs before routing, so the observed code is
# PERMISSION_DENIED; NOT_FOUND/unknown are accepted if ordering changes. The
# route name is required so an unrelated usage/transport failure cannot pass.
expect_fail "beta does not host the probe" \
  '(PERMISSION_DENIED|NOT_FOUND|not found|未找到|no (route|provider|service)|unknown (route|service|path)).*demo/probe|demo/probe.*(PERMISSION_DENIED|NOT_FOUND|not found|未找到)' \
  -- vk call beta /demo/probe ping --payload x

echo "== vk-bridge 5: data plane isolation via vk data (TablePut/TableGet) =="
declare_table() {
  local vk_id="$1" req
  req='{"version":1,"request_id":0,"op":{"SchemaDeclare":{"namespace":null,"table":"items","schema_version":1,"columns":[{"name":"id","logical_type":"bytes","nullable":false,"indexed":true}]}}}'
  vk data "$vk_id" --request "$req" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["ok"] is True, d'
}
table_put() {
  local vk_id="$1" key="$2" value="$3" req
  req="$(python3 -c 'import json,sys
print(json.dumps({"version":1,"request_id":1,"op":{"TablePut":{"namespace":None,"table":"items","key":list(sys.argv[1].encode()),"schema_version":1,"value":list(sys.argv[2].encode())}}}))' "$key" "$value")"
  vk data "$vk_id" --request "$req" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["ok"] is True, d'
}
table_get() {
  local vk_id="$1" key="$2" req
  req="$(python3 -c 'import json,sys
print(json.dumps({"version":1,"request_id":2,"op":{"TableGet":{"namespace":None,"table":"items","key":list(sys.argv[1].encode())}}}))' "$key")"
  vk data "$vk_id" --request "$req" | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["ok"] is True, d; print(bytes(d["payload"]).decode())'
}
# Raw envelope variant for negative cases where ok may be false / payload empty.
# Tolerate a non-zero CLI exit: the JSON envelope (if any) is still inspected,
# and a missing/unparseable envelope fails the python assertion below.
table_get_raw() {
  local vk_id="$1" key="$2" req
  req="$(python3 -c 'import json,sys
print(json.dumps({"version":1,"request_id":2,"op":{"TableGet":{"namespace":None,"table":"items","key":list(sys.argv[1].encode())}}}))' "$key")"
  vk data "$vk_id" --request "$req" || true
}
declare_table alpha
declare_table beta
table_put alpha same-key alpha-row-secret
table_put beta same-key beta-row-secret
assert_eq "$(table_get alpha same-key)" "alpha-row-secret" "alpha table isolated"
assert_eq "$(table_get beta same-key)" "beta-row-secret" "beta table isolated"

# Cross-v-kernel negative: a key written only by alpha must be invisible to beta,
# and the secret bytes must never appear in beta's raw response (even on error).
table_put alpha alpha-only-key alpha-only-secret
assert_eq "$(table_get alpha alpha-only-key)" "alpha-only-secret" "alpha reads its own unique key"
BETA_RAW="$(table_get_raw beta alpha-only-key)"
assert_not_contains "$BETA_RAW" "alpha-only-secret" "beta TableGet must not leak alpha-only secret"
python3 -c 'import json,sys
d = json.loads(sys.argv[1])
assert d.get("ok") is False or not d.get("payload"), d' "$BETA_RAW" \
  || { echo "ASSERT FAILED: beta unexpectedly returned alpha-only key payload" >&2; exit 1; }

echo "== vk-bridge 6: control plane stop/start on beta =="
vk stop beta >/dev/null
assert_json "$(vk status beta)" '(d.get("info") or d).get("running") is False' "beta stopped"
vk start beta >/dev/null
assert_json "$(vk status beta)" '(d.get("info") or d).get("running") is True' "beta restarted"
assert_contains "$(vk_payload beta /demo/a ping --payload after-restart)" 'pong A' "beta local call after restart"
BETA_WORKER_2="$(bridge_worker_for bridge-beta.sock)"
assert_eq "$BETA_WORKER_2" "" "beta restart still spawns no worker"

echo "== vk-bridge 7: graceful bridge shutdown + host stop cleans processes =="
SHUTDOWN="$(vk_payload alpha /system/plugin-bridge/control shutdown)"
assert_contains "$SHUTDOWN" '"ok":true' "alpha bridge control shutdown"
for _ in $(seq 1 50); do
  [ -z "$(bridge_worker_for bridge-alpha.sock)" ] && break
  sleep 0.1
done
assert_eq "$(bridge_worker_for bridge-alpha.sock)" "" "alpha worker reaped by bridge shutdown"
vk stop alpha >/dev/null 2>&1 || true
vk stop beta >/dev/null 2>&1 || true

teardown
# Scoped post-teardown verification (shared-machine safe; no global pgrep -x).
WORKERS_LEFT="$(bridge_worker_pids)"
assert_eq "$WORKERS_LEFT" "" "no worker child for this run after host stop"
if [ -n "$HOST_PID" ] && kill -0 "$HOST_PID" 2>/dev/null; then
  echo "ASSERT FAILED: clevis-host $HOST_PID still running after stop" >&2
  ps -o pid=,args= -p "$HOST_PID" >&2 || true
  exit 1
fi

# The out-of-scope decoy must still be alive after scoped teardown: teardown
# only signals plugin-process workers matched under $DATA_DIR/run/bridge-*,
# never a global pkill.
if [ -n "$DECOY_PID" ] && kill -0 "$DECOY_PID" 2>/dev/null; then
  echo "decoy worker $DECOY_PID survived scoped teardown (scope isolation OK)"
else
  echo "ASSERT FAILED: out-of-scope decoy worker was killed by scoped teardown" >&2
  exit 1
fi
kill_decoy_worker

trap - EXIT
rm -rf "$EXT"
echo "verify-vkernel-bridge: ALL PASSED"
