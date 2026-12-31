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
  else
    "$CARGO" build --workspace >/dev/null
  fi
fi

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}/$PROFILE"
CLEVIS="$TARGET_DIR/clevis"
HOST="$TARGET_DIR/clevis-host"
[ -x "$CLEVIS" ] || { echo "missing built CLI: $CLEVIS" >&2; exit 1; }
[ -x "$HOST" ] || { echo "missing built host: $HOST" >&2; exit 1; }

EXT="$ROOT/.clevis-vkernel"
rm -rf "$EXT"
mkdir -p \
  "$EXT/config-root" "$EXT/user-data" \
  "$EXT/plugins/plugin-a" "$EXT/plugins/plugin-b" "$EXT/plugins/vkernel-fixture" \
  "$EXT/bad-config" "$EXT/uninit-config" "$EXT/uninit-data" "$EXT/rel-config" \
  "$EXT/migrate-config" "$EXT/migrate-old" "$EXT/migrate-new"

cp plugins/example/plugin-a/plugin.clevis "$EXT/plugins/plugin-a/"
cp "$TARGET_DIR/libclevis_plugin_a.so" "$EXT/plugins/plugin-a/libclevis_plugin_a.so"
cp plugins/example/plugin-b/plugin.clevis "$EXT/plugins/plugin-b/"
cp "$TARGET_DIR/libclevis_plugin_b.so" "$EXT/plugins/plugin-b/libclevis_plugin_b.so"
cp crates/runtime/clevis-plugin-vkernel-fixture/plugin.clevis "$EXT/plugins/vkernel-fixture/"
cp "$TARGET_DIR/libclevis_plugin_vkernel_fixture.so" "$EXT/plugins/vkernel-fixture/libclevis_plugin_vkernel_fixture.so"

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
  local left="$1" right="$2" label="$3"
  if [ "$left" != "$right" ]; then
    echo "ASSERT FAILED ($label): '$left' != '$right'" >&2
    exit 1
  fi
}
expect_fail() {
  local label="$1"; shift
  set +e
  OUT="$("$@" 2>&1)"
  local code=$?
  set -e
  if [ "$code" -eq 0 ]; then
    echo "EXPECTED FAILURE ($label): $OUT" >&2
    exit 1
  fi
}
assert_json() {
  local payload="$1" expression="$2" label="$3"
  python3 -c 'import json,sys
payload=json.loads(sys.argv[1]); expression=sys.argv[2]
if not eval(expression, {}, {"d": payload}):
    raise SystemExit(f"assertion failed: {expression}: {payload}")' "$payload" "$expression"
  if [ $? -ne 0 ]; then
    echo "ASSERT FAILED ($label)" >&2
    exit 1
  fi
}

CONFIG_ROOT="$EXT/config-root"
DATA_DIR="$EXT/user-data"
SOCK="$DATA_DIR/run/clevis-host.sock"

echo "== vkernel 1: profile init, tiny config root, fail-closed data_dir =="
INIT_OUT="$("$CLEVIS" init --config-root "$CONFIG_ROOT" --data-dir "$DATA_DIR")"
assert_json "$INIT_OUT" 'd["initialized"] is True and d["data_dir"] == "'"$DATA_DIR"'"' "init output"
assert_eq "$(ls -A "$CONFIG_ROOT")" "clevis.conf" "config root only clevis.conf"
[ -f "$DATA_DIR/kernel/format.json" ] || { echo "missing data format marker" >&2; exit 1; }
[ -f "$DATA_DIR/run/kernel.lock" ] || true
SHOW_OUT="$("$CLEVIS" data-dir show --config-root "$CONFIG_ROOT")"
assert_json "$SHOW_OUT" 'd["data_dir"] == "'"$DATA_DIR"'" and d["root_kind"] == "clevis-data"' "data-dir show"

expect_fail "init without data-dir" "$CLEVIS" init --config-root "$EXT/bad-config"
assert_contains "$OUT" "--data-dir" "init requires explicit data dir"
expect_fail "missing data_dir config" "$HOST" serve --config-root "$EXT/bad-config"
assert_contains "$OUT" "DATA_DIR_REQUIRED" "missing data_dir fail-closed"
expect_fail "data_dir inside config root" "$CLEVIS" init --config-root "$EXT/bad-config" --data-dir "$EXT/bad-config/inside"
assert_contains "$OUT" "DATA_DIR_INSIDE_CONFIG_ROOT" "overlap fail-closed"
assert_eq "$(ls -A "$EXT/bad-config" | wc -l | tr -d ' ')" "0" "failed init leaves bad config root empty"
printf 'data_dir relative/data\n' > "$EXT/rel-config/clevis.conf"
expect_fail "relative data_dir" "$CLEVIS" data-dir show --config-root "$EXT/rel-config"
assert_contains "$OUT" "DATA_DIR_NOT_ABSOLUTE" "relative data_dir rejected"
printf 'data_dir %s\n' "$EXT/uninit-data" > "$EXT/uninit-config/clevis.conf"
expect_fail "uninitialized data_dir" "$CLEVIS" data-dir show --config-root "$EXT/uninit-config"
assert_contains "$OUT" "DATA_DIR_NOT_INITIALIZED" "uninitialized data_dir fail-closed"

echo "== vkernel 2: data-dir migrate copy/verify/atomic switch/old retained =="
MIG_INIT="$("$CLEVIS" init --config-root "$EXT/migrate-config" --data-dir "$EXT/migrate-old")"
assert_json "$MIG_INIT" 'd["initialized"] is True' "migrate profile init"
printf 'migration-marker' > "$EXT/migrate-old/kernel/marker.txt"
MIG_OUT="$("$CLEVIS" data-dir migrate "$EXT/migrate-new" --config-root "$EXT/migrate-config")"
assert_json "$MIG_OUT" 'd["old_data_dir_retained"] is True and d["files_copied"] >= 1 and d["new_data_dir"] == "'"$EXT/migrate-new"'"' "migrate outcome"
assert_eq "$(cat "$EXT/migrate-new/kernel/marker.txt")" "migration-marker" "migrated marker copy"
assert_eq "$(cat "$EXT/migrate-old/kernel/marker.txt")" "migration-marker" "old data retained"
assert_eq "$(ls -A "$EXT/migrate-config")" "clevis.conf" "migrate config root only clevis.conf"
MIG_SHOW="$("$CLEVIS" data-dir show --config-root "$EXT/migrate-config")"
assert_json "$MIG_SHOW" 'd["data_dir"] == "'"$EXT/migrate-new"'"' "migrate config switched"
mkdir -p "$EXT/migrate-occupied" && printf 'x' > "$EXT/migrate-occupied/junk"
expect_fail "migrate non-empty target" "$CLEVIS" data-dir migrate "$EXT/migrate-occupied" --config-root "$EXT/migrate-config"
assert_contains "$OUT" "DATA_DIR_NOT_EMPTY" "non-empty migration target rejected"

echo "== vkernel 3: kernel control socket + v2 control create/start/list without UI =="
"$HOST" serve --config-root "$CONFIG_ROOT" --plugin-dir "$EXT/plugins" --default-plugins plugin-a,plugin-b,vkernel-fixture > "$EXT/host.log" 2>&1 &
HOST_PID=$!
cleanup() {
  if [ -n "${HOST_PID:-}" ]; then
    kill "$HOST_PID" 2>/dev/null || true
    wait "$HOST_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT
for _ in $(seq 1 100); do
  [ -S "$SOCK" ] && [ -f "$SOCK.token" ] && break
  if ! kill -0 "$HOST_PID" 2>/dev/null; then
    echo "kernel host exited early" >&2
    cat "$EXT/host.log" >&2
    exit 1
  fi
  sleep 0.1
done
[ -S "$SOCK" ] || { echo "kernel control socket missing" >&2; cat "$EXT/host.log" >&2; exit 1; }

vk() { "$CLEVIS" vkernel "$@" --config-root "$CONFIG_ROOT"; }

CREATE_ALPHA="$(vk create alpha --display-name Alpha --kernel-services nexusdb,storage-data --plugins plugin-a,plugin-b,vkernel-fixture)"
assert_json "$CREATE_ALPHA" 'd["ok"] is True and d["vkernel"] == "alpha" and d["info"]["running"] is False' "create alpha"
assert_contains "$CREATE_ALPHA" '"enabled":true' "alpha enabled"
assert_not_contains "$CREATE_ALPHA" "store_uid" "control response hides store_uid"
assert_not_contains "$CREATE_ALPHA" "store_binding" "control response hides store_binding"
assert_not_contains "$CREATE_ALPHA" "data_dir" "control response hides data_dir"
CREATE_BETA="$(vk create beta --display-name Beta --kernel-services nexusdb,storage-data --plugins plugin-a,plugin-b,vkernel-fixture)"
assert_json "$CREATE_BETA" 'd["ok"] is True and d["vkernel"] == "beta"' "create beta"
VK_LIST_PRE="$(vk list)"
assert_json "$VK_LIST_PRE" 'any(v["id"] == "default" and v["running"] is True for v in d["vkernels"])' "host auto-created default vkernel"
expect_fail "duplicate create" vk create alpha
assert_contains "$OUT" "VKERNEL_EXISTS" "duplicate vkernel rejected"

hash_meta() {
  local path
  for path in "$DATA_DIR/kernel/kernel.json" "$DATA_DIR/kernel/meta/mapping.json" "$DATA_DIR"/kernel/meta/vkernels/*.json; do
    [ ! -e "$path" ] || { echo "legacy control JSON created: $path" >&2; exit 1; }
  done
  sha256sum "$CONFIG_ROOT/clevis.conf" | sha256sum | cut -d' ' -f1
}
META_BEFORE="$(hash_meta)"
CONFIG_SET_OUT="$(vk config set alpha vkernel-fixture --value '{"fixture":true}')"
assert_json "$CONFIG_SET_OUT" 'd["ok"] is True and d["bytes"] == 16' "config set alpha"
assert_eq "$META_BEFORE" "$(hash_meta)" "config set does not change control metadata"
CONFIG_GET_ALPHA="$(vk config get alpha vkernel-fixture)"
assert_json "$CONFIG_GET_ALPHA" 'd["found"] is True and d["value"] == "{\"fixture\":true}"' "config get alpha"
CONFIG_GET_BETA="$(vk config get beta vkernel-fixture)"
assert_json "$CONFIG_GET_BETA" 'd["found"] is False' "beta config isolated"

for id in alpha beta default; do
  START_OUT="$(vk start "$id")"
  assert_json "$START_OUT" 'd["ok"] is True and d["info"]["running"] is True and d["info"]["phase"] == "running"' "start $id"
done
LIST_OUT="$(vk list)"
assert_json "$LIST_OUT" 'len([v for v in d["vkernels"] if v["running"]]) == 3 and any(v["id"] == "alpha" for v in d["vkernels"])' "list vkernels"
assert_not_contains "$LIST_OUT" "store_uid" "list hides store_uid"
assert_not_contains "$LIST_OUT" "data_dir" "list hides data_dir"

echo "== vkernel 4: v-kernel fixture plugin state/config/rpc isolation + shared store mapping =="
CALL_ALPHA_BOOT="$(vk call alpha /demo/vkernel boot_config)"
assert_json "$CALL_ALPHA_BOOT" 'd["ok"] is True and d["payload"] == "{\"fixture\":true}"' "alpha legacy config loaded into plugin"
CALL_BETA_BOOT="$(vk call beta /demo/vkernel boot_config)"
assert_json "$CALL_BETA_BOOT" 'd["ok"] is True and d["payload"] == "{}"' "beta default plugin config"
CALL_ALPHA_WHO="$(vk call alpha /demo/vkernel whoami)"
assert_json "$CALL_ALPHA_WHO" 'd["payload"] == "alpha"' "alpha host vkernel_id"
CALL_BETA_WHO="$(vk call beta /demo/vkernel whoami)"
assert_json "$CALL_BETA_WHO" 'd["payload"] == "beta"' "beta host vkernel_id"
CALL_DEFAULT_WHO="$(vk call default /demo/vkernel whoami)"
assert_json "$CALL_DEFAULT_WHO" 'd["payload"] == "default"' "default host vkernel_id"
CALL_PLUGIN_A="$(vk call alpha /demo/a ping --payload hi)"
assert_json "$CALL_PLUGIN_A" 'd["payload"] == "pong A"' "plugin-a workspace example runs in v-kernel"

vk call alpha /demo/vkernel remember --payload alpha-state-secret >/dev/null
vk call beta /demo/vkernel remember --payload beta-state-secret >/dev/null
RECALL_ALPHA="$(vk call alpha /demo/vkernel recall)"
assert_json "$RECALL_ALPHA" 'd["payload"] == "alpha-state-secret"' "alpha legacy state isolated"
RECALL_BETA="$(vk call beta /demo/vkernel recall)"
assert_json "$RECALL_BETA" 'd["payload"] == "beta-state-secret"' "beta legacy state isolated"

# plugin-a (workspace example) HostApi state_get/set also maps per v-kernel.
plugin_a_state() {
  local vk_id="$1" action="$2" key="$3" value="$4" req res
  req="$(python3 -c 'import struct,sys; k=sys.argv[1].encode(); v=sys.argv[2].encode(); print((struct.pack("<Q",len(k))+k+struct.pack("<Q",len(v))+v).hex())' "$key" "$value")"
  res="$(vk call "$vk_id" /demo/a "$action" --hex "$req")"
  if [ "$action" = "recall" ]; then
    python3 -c 'import json,struct,sys; d=json.loads(sys.argv[1]); assert d["ok"] is True, d; b=bytes.fromhex(d["payload_hex"]); n=struct.unpack("<Q", b[:8])[0]; key=b[8:8+n].decode(); m=8+n; vlen=struct.unpack("<Q", b[m:m+8])[0]; val=b[m+8:m+8+vlen].decode(); print(key+"="+val)' "$res"
  fi
}
plugin_a_state alpha remember plugin-key alpha-plugin-state-secret
plugin_a_state beta remember plugin-key beta-plugin-state-secret
assert_eq "$(plugin_a_state alpha recall plugin-key ignored)" "plugin-key=alpha-plugin-state-secret" "plugin-a state isolated in alpha"
assert_eq "$(plugin_a_state beta recall plugin-key ignored)" "plugin-key=beta-plugin-state-secret" "plugin-a state isolated in beta"

vk call alpha /demo/vkernel data_path_put --payload '/demo/vkernel/inside|k|alpha-path-secret' >/dev/null
vk call beta /demo/vkernel data_path_put --payload '/demo/vkernel/inside|k|beta-path-secret' >/dev/null
expect_fail "plugin data path outside mount" vk call alpha /demo/vkernel data_path_put --payload '/outside/path|k|v'
assert_contains "$OUT" "DATA_ACCESS_DENIED" "mount-scoped path enforcement"

table_put() {
  local vk_id="$1" key="$2" value="$3"
  local req res
  req="$(python3 -c 'import json,sys; print(json.dumps({"version":1,"request_id":1,"op":{"TablePut":{"namespace":None,"table":"items","key":list(sys.argv[1].encode()),"schema_version":1,"value":list(sys.argv[2].encode())}}}))' "$key" "$value")"
  res="$(vk data "$vk_id" --request "$req")"
  python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert d["ok"] is True, d' "$res"
}
table_get() {
  local vk_id="$1" key="$2" req res
  req="$(python3 -c 'import json,sys; print(json.dumps({"version":1,"request_id":2,"op":{"TableGet":{"namespace":None,"table":"items","key":list(sys.argv[1].encode())}}}))' "$key")"
  res="$(vk data "$vk_id" --request "$req")"
  python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert d["ok"] is True, d; print(bytes(d["payload"]).decode())' "$res"
}
path_get() {
  local vk_id="$1" path="$2" key="$3" req res
  req="$(python3 -c 'import json,sys; print(json.dumps({"version":1,"request_id":3,"op":{"PathGet":{"path":sys.argv[1],"key":sys.argv[2]}}}))' "$path" "$key")"
  res="$(vk data "$vk_id" --request "$req")"
  python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert d["ok"] is True, d; print(bytes(d["payload"]).decode())' "$res"
}
declare_table() {
  local vk_id="$1" res
  local req='{"version":1,"request_id":0,"op":{"SchemaDeclare":{"namespace":null,"table":"items","schema_version":1,"columns":[{"name":"id","logical_type":"bytes","nullable":false,"indexed":true}]}}}'
  res="$(vk data "$vk_id" --request "$req")"
  python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert d["ok"] is True, d' "$res"
}
for id in alpha beta; do declare_table "$id"; done
table_put alpha same-key alpha-row-secret
table_put beta same-key beta-row-secret
assert_eq "$(table_get alpha same-key)" "alpha-row-secret" "alpha table isolation"
assert_eq "$(table_get beta same-key)" "beta-row-secret" "beta table isolation"
assert_eq "$(path_get alpha /demo/vkernel/inside k)" "alpha-path-secret" "alpha path isolation"
assert_eq "$(path_get beta /demo/vkernel/inside k)" "beta-path-secret" "beta path isolation"

vk call alpha /demo/vkernel data_put --payload plugin-alpha-row >/dev/null
vk call beta /demo/vkernel data_put --payload plugin-beta-row >/dev/null
plugin_get() {
  local vk_id="$1" res req
  req='{"version":1,"request_id":4,"op":{"TableGet":{"namespace":null,"table":"items","key":[112,108,117,103,105,110,45,107,101,121]}}}'
  res="$(vk data "$vk_id" --request "$req")"
  python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert d["ok"] is True, d; print(bytes(d["payload"]).decode())' "$res"
}
assert_eq "$(plugin_get alpha)" "plugin-alpha-row" "plugin HostApi v11 data callback alpha"
assert_eq "$(plugin_get beta)" "plugin-beta-row" "plugin HostApi v11 data callback beta"
expect_fail "kernel_service_call unavailable without kernel-public artifact" vk call alpha /demo/vkernel kernel_service_call --payload x
assert_contains "$OUT" "UNAVAILABLE" "kernel-public service clear unavailable error"

echo "== vkernel 5: forged identity rejected/ignored, audit real v-kernel =="
FORGED_REQ="$(python3 -c 'import json,sys; d=json.loads(sys.argv[1]); d["vkernel_id"]="beta"; d["store_uid"]="store-deadbeef"; d["physical_table"]="t_forged"; print(json.dumps(d))' '{"version":1,"request_id":9,"op":{"TableGet":{"namespace":null,"table":"items","key":[115,97,109,101,45,107,101,121]}}}')"
FORGED_RES="$(vk data alpha --request "$FORGED_REQ")"
assert_json "$FORGED_RES" 'd["ok"] is False and d["error"]["code"] == "DATA_VALIDATION"' "forged JSON fields rejected"
assert_eq "$(table_get alpha same-key)" "alpha-row-secret" "forged request left alpha data intact"
assert_eq "$(table_get beta same-key)" "beta-row-secret" "forged request left beta data intact"
AUDIT_JSON="$("$CLEVIS" audit --socket "$SOCK" --limit 500)"
python3 - "$AUDIT_JSON" <<'PY'
import json,sys
events=json.loads(sys.argv[1]).get("events", [])
assert any(e["target"].startswith("alpha/") and e["outcome"]=="DATA_VALIDATION" for e in events), events[-5:]
assert any(e["target"].startswith("alpha/") and e["action"]=="table.put" and e["outcome"]=="ok" for e in events)
assert any(e["target"].startswith("beta/") and e["action"]=="state.set" and e["outcome"]=="ok" for e in events)
assert any(e["target"].startswith("alpha/") and e["action"]=="table.put" and e["actor"]=="vkernel-fixture" for e in events)
PY
expect_fail "unknown control vkernel id" vk status 'bad/id'
assert_contains "$OUT" "VKERNEL_ID_INVALID" "invalid vkernel id rejected"

echo "== vkernel 6: grant/revoke + caller/mount resolution isolated per v-kernel =="
expect_fail "plugin-b denied before grant" "$CLEVIS" vkernel call alpha /demo/a ping --payload x --as plugin-b --config-root "$CONFIG_ROOT"
assert_contains "$OUT" "PERMISSION_DENIED" "plugin-b denied alpha before grant"
GRANT_OUT="$(vk grant alpha plugin-b /demo/a)"
assert_json "$GRANT_OUT" 'd["ok"] is True and d["effective"] is True' "grant alpha plugin-b"
CALL_GRANTED="$(vk call alpha /demo/a ping --payload allowed --as plugin-b)"
assert_json "$CALL_GRANTED" 'd["payload"] == "pong A"' "plugin-b allowed in alpha after grant"
expect_fail "beta grant isolation" "$CLEVIS" vkernel call beta /demo/a ping --payload x --as plugin-b --config-root "$CONFIG_ROOT"
assert_contains "$OUT" "PERMISSION_DENIED" "alpha grant does not apply to beta"
vk revoke alpha plugin-b /demo/a >/dev/null
expect_fail "plugin-b denied after revoke" "$CLEVIS" vkernel call alpha /demo/a ping --payload x --as plugin-b --config-root "$CONFIG_ROOT"
assert_contains "$OUT" "PERMISSION_DENIED" "revoke takes effect"
vk grant alpha vkernel-fixture /demo/vkernel >/dev/null
CALL_MOUNT="$(vk call alpha /demo/vkernel caller_mount --as vkernel-fixture)"
assert_json "$CALL_MOUNT" 'd["payload"] == "/demo/vkernel"' "caller mount resolution in alpha"
expect_fail "caller mount isolation" "$CLEVIS" vkernel call beta /demo/vkernel caller_mount --as vkernel-fixture --config-root "$CONFIG_ROOT"
assert_contains "$OUT" "PERMISSION_DENIED" "caller grant does not leak to beta"

echo "== vkernel 7: metadata stays control-only; data only under opaque stores =="
SHA_ALPHA_JSON="$(sha256sum "$CONFIG_ROOT/clevis.conf" | sha256sum | cut -d' ' -f1)"
vk stop alpha >/dev/null
vk config set alpha vkernel-fixture --value '{"fixture":false}' >/dev/null
vk start alpha >/dev/null
assert_eq "$SHA_ALPHA_JSON" "$(sha256sum "$CONFIG_ROOT/clevis.conf" | sha256sum | cut -d' ' -f1)" "restart/config leaves control metadata unchanged"
[ ! -e "$DATA_DIR/kernel/kernel.json" ] || { echo "legacy kernel.json must not be created" >&2; exit 1; }
CALL_ALPHA_BOOT2="$(vk call alpha /demo/vkernel boot_config)"
assert_json "$CALL_ALPHA_BOOT2" 'd["payload"] == "{\"fixture\":false}"' "updated physical _config applied on restart"
RECALL_ALPHA2="$(vk call alpha /demo/vkernel recall)"
assert_json "$RECALL_ALPHA2" 'd["payload"] == "alpha-state-secret"' "restart preserves legacy state"
CONTROL_FILES=("$CONFIG_ROOT/clevis.conf" "$DATA_DIR/kernel/format.json" "$DATA_DIR/stores/kernel-control/db/store.db" "$DATA_DIR/stores/kernel-control/db/store.wal" "$DATA_DIR/stores/kernel-control/db/store.meta")
for marker in alpha-state-secret beta-state-secret alpha-plugin-state-secret beta-plugin-state-secret alpha-row-secret beta-row-secret alpha-path-secret plugin-alpha-row '"fixture"'; do
  for file in "${CONTROL_FILES[@]}"; do
    if grep -aqF "$marker" "$file"; then
      echo "ASSERT FAILED (control metadata contains $marker in $file)" >&2
      exit 1
    fi
  done
done
assert_eq "$(ls -A "$CONFIG_ROOT")" "clevis.conf" "config root still only clevis.conf"
STORE_HITS="$(find "$DATA_DIR/stores" -type f -name store.db | wc -l | tr -d ' ')"
[ "$STORE_HITS" -ge 3 ] || { echo "expected opaque stores, got $STORE_HITS" >&2; exit 1; }
grep -rl "alpha-state-secret" "$DATA_DIR/stores" >/dev/null || { echo "state value not in opaque store" >&2; exit 1; }
BAD_DIRS="$(find "$DATA_DIR" -type d \( -name alpha -o -name beta -o -name default -o -name .clevis \))"
assert_eq "$BAD_DIRS" "" "no v-kernel-named or .clevis dirs under data_dir"

echo "== vkernel 8: kernel host process restart preserves v-kernel data =="
vk stop alpha >/dev/null
vk stop beta >/dev/null
vk stop default >/dev/null
kill "$HOST_PID" 2>/dev/null || true
wait "$HOST_PID" 2>/dev/null || true
HOST_PID=""
rm -f "$SOCK" "$SOCK.token"
"$HOST" serve --config-root "$CONFIG_ROOT" --plugin-dir "$EXT/plugins" --default-plugins plugin-a,plugin-b,vkernel-fixture >> "$EXT/host.log" 2>&1 &
HOST_PID=$!
for _ in $(seq 1 100); do
  [ -S "$SOCK" ] && [ -f "$SOCK.token" ] && break
  if ! kill -0 "$HOST_PID" 2>/dev/null; then
    echo "restarted kernel host exited early" >&2
    cat "$EXT/host.log" >&2
    exit 1
  fi
  sleep 0.1
done
vk start alpha >/dev/null
vk start beta >/dev/null
vk start default >/dev/null
assert_eq "$(table_get alpha same-key)" "alpha-row-secret" "table persists across kernel host restart"
assert_eq "$(table_get beta same-key)" "beta-row-secret" "beta table persists across kernel host restart"
RECALL_ALPHA3="$(vk call alpha /demo/vkernel recall)"
assert_json "$RECALL_ALPHA3" 'd["payload"] == "alpha-state-secret"' "state persists across kernel host restart"
CALL_BOOT3="$(vk call alpha /demo/vkernel boot_config)"
assert_json "$CALL_BOOT3" 'd["payload"] == "{\"fixture\":false}"' "config persists across kernel host restart"

echo "== vkernel 9: enable/disable/switch/current/delete/purge =="
DISABLE_BETA="$(vk disable beta)"
assert_json "$DISABLE_BETA" 'd["ok"] is True and d["info"]["enabled"] is False and d["info"]["running"] is False' "disable beta stops runtime"
expect_fail "disabled start" vk start beta
assert_contains "$OUT" "VKERNEL_DISABLED" "disabled vkernel refuses start"
ENABLE_BETA="$(vk enable beta)"
assert_json "$ENABLE_BETA" 'd["info"]["enabled"] is True' "enable beta"
vk start beta >/dev/null
SWITCH_OUT="$(vk switch alpha)"
assert_json "$SWITCH_OUT" 'd["ok"] is True and d["current"] == "alpha"' "switch current alpha"
CURRENT_OUT="$(vk current)"
assert_json "$CURRENT_OUT" 'd["current"] == "alpha"' "read current"
SWITCH_BACK="$(vk switch default)"
assert_json "$SWITCH_BACK" 'd["current"] == "default"' "switch back to default"
LIST2="$(vk list)"
assert_json "$LIST2" 'next(v for v in d["vkernels"] if v["id"] == "default")["current"] is True' "list current flag"
vk create gamma --kernel-services nexusdb >/dev/null
vk switch gamma >/dev/null
vk stop alpha >/dev/null
vk stop beta >/dev/null
vk stop default >/dev/null
STORES_BEFORE="$(find "$DATA_DIR/stores" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')"
DELETE_SOFT="$(vk delete alpha)"
assert_json "$DELETE_SOFT" 'd["ok"] is True and d["purged_data"] is False' "soft delete alpha"
assert_eq "$(find "$DATA_DIR/stores" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')" "$STORES_BEFORE" "soft delete retains opaque store"
[ ! -f "$DATA_DIR/kernel/meta/vkernels/alpha.json" ] || { echo "legacy alpha metadata recreated" >&2; exit 1; }
assert_not_contains "$(vk list)" '"id":"alpha"' "alpha metadata still present"
vk switch default >/dev/null
DELETE_PURGE="$(vk delete beta --purge-data)"
assert_json "$DELETE_PURGE" 'd["ok"] is True and d["purged_data"] is True' "purge delete beta"
assert_eq "$(find "$DATA_DIR/stores" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')" "$((STORES_BEFORE - 1))" "purge removes only beta opaque store"
[ ! -f "$DATA_DIR/kernel/meta/vkernels/beta.json" ] || { echo "legacy beta metadata recreated" >&2; exit 1; }
assert_not_contains "$(vk list)" '"id":"beta"' "beta metadata still present"

echo "== vkernel 10: v1 control default compatibility + instance alias =="
vk start default >/dev/null
V1_CALL="$("$CLEVIS" call /demo/a ping --payload v1-legacy --socket "$SOCK")"
assert_json "$V1_CALL" 'd["ok"] is True and d["payload"] == "pong A"' "v1 control call targets default v-kernel"
V2_CALL="$("$CLEVIS" call /demo/a ping --payload v2 --vkernel default --socket "$SOCK")"
assert_json "$V2_CALL" 'd["ok"] is True and d["payload"] == "pong A"' "v2 call selects default"
INSTANCE_CALL="$("$CLEVIS" call /demo/a ping --payload alias --instance default --socket "$SOCK")"
assert_json "$INSTANCE_CALL" 'd["ok"] is True and d["payload"] == "pong A"' "--instance alias"
INSTANCE_LIST="$("$CLEVIS" instance list --config-root "$CONFIG_ROOT" 2>"$EXT/instance.err")"
assert_json "$INSTANCE_LIST" 'any(v["id"] == "default" for v in d["vkernels"])' "instance alias list"
assert_contains "$(cat "$EXT/instance.err")" "compatibility alias" "instance deprecation warning"
V1_DEFAULT_CALL="$("$CLEVIS" call /demo/vkernel remember --payload default-v1-secret --socket "$SOCK" >/dev/null && "$CLEVIS" call /demo/vkernel recall --socket "$SOCK")"
assert_json "$V1_DEFAULT_CALL" 'd["payload"] == "default-v1-secret"' "v1 legacy state in default"

echo "verify-vkernel: ALL PASSED"
