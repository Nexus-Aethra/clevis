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

EXT="$ROOT/.clevis-p4"
rm -rf "$EXT"
mkdir -p "$EXT/plugins/sys" "$EXT/plugins/common" "$EXT/plugins/example" \
  "$EXT/config-root" "$EXT/data-dir" "$EXT/repo-config" "$EXT/repo-data" \
  "$EXT/repo2-config" "$EXT/repo2-data"

install_plugin() {
  local rel="$1" src="$2" manifest="$3" lib="$4"
  mkdir -p "$EXT/plugins/$rel"
  cp "$manifest" "$EXT/plugins/$rel/plugin.clevis"
  cp "$TARGET_DIR/$lib" "$EXT/plugins/$rel/$lib"
}
install_plugin "sys/nexusdb" "plugins/sys/nexusdb" \
  "plugins/sys/nexusdb/plugin.clevis" "libclevis_system_nexusdb.so"
install_plugin "common/storage-data" "plugins/common/storage-data" \
  "plugins/common/storage-data/plugin.clevis" "libclevis_common_storage_data.so"
install_plugin "common/storage" "plugins/common/storage" \
  "plugins/common/storage/plugin.clevis" "libclevis_common_storage.so"
install_plugin "common/plugins-repo" "plugins/common/plugins-repo" \
  "plugins/common/plugins-repo/plugin.clevis" "libclevis_common_plugins_repo.so"
install_plugin "sys/cli-control" "plugins/sys/cli-control" \
  "plugins/sys/cli-control/plugin.clevis" "libclevis_cli_control.so"
install_plugin "example/storage-demo" "plugins/example/storage-demo" \
  "plugins/example/storage-demo/plugin.clevis" "libclevis_plugin_storage_demo.so"
install_plugin "example/plugin-a" "plugins/example/plugin-a" \
  "plugins/example/plugin-a/plugin.clevis" "libclevis_plugin_a.so"
install_plugin "example/plugin-b" "plugins/example/plugin-b" \
  "plugins/example/plugin-b/plugin.clevis" "libclevis_plugin_b.so"
install_plugin "example/vkernel-fixture" "crates/runtime/clevis-plugin-vkernel-fixture" \
  "crates/runtime/clevis-plugin-vkernel-fixture/plugin.clevis" "libclevis_plugin_vkernel_fixture.so"
cp "$TARGET_DIR/libclevis_plugin_p4_upgrade_fixture.so" "$EXT/libclevis_plugin_p4_upgrade_fixture.so"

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
if not eval(expression, {"d": payload}, {"d": payload}):
    raise SystemExit(f"assertion failed: {expression}: {payload}")' "$payload" "$expression" || {
    echo "ASSERT FAILED ($label)" >&2
    exit 1
  }
}

cat > "$EXT/codec.py" <<'PY'
import json
import struct
import sys


def enc_s(value):
    raw = value.encode()
    return struct.pack("<Q", len(raw)) + raw


def dec_s(buf, off=0):
    n = struct.unpack_from("<Q", buf, off)[0]
    off += 8
    return buf[off:off + n].decode(), off + n


def payload_bytes():
    data = json.loads(sys.stdin.read())
    return bytes.fromhex(data["payload_hex"])


def main():
    cmd = sys.argv[1]
    if cmd == "demo-store":
        print((enc_s(sys.argv[2]) + enc_s(sys.argv[3])).hex())
    elif cmd == "demo-load-req":
        print(enc_s(sys.argv[2]).hex())
    elif cmd == "demo-load-resp":
        raw = payload_bytes()
        found = raw[0] != 0
        value, _ = dec_s(raw, 1)
        print(json.dumps({"found": found, "value": value}))
    elif cmd == "storage-get-req":
        print((enc_s(sys.argv[2]) + enc_s(sys.argv[3])).hex())
    elif cmd == "storage-get-resp":
        raw = payload_bytes()
        found = raw[0] != 0
        n = struct.unpack_from("<Q", raw, 1)[0]
        payload = raw[9:9 + n].decode()
        print(json.dumps({"found": found, "payload": payload}))
    elif cmd == "storage-put-req":
        path, key, value = sys.argv[2], sys.argv[3], sys.argv[4].encode()
        print((enc_s(path) + enc_s(key) + struct.pack("<Q", len(value)) + value).hex())
    elif cmd == "bool-resp":
        raw = payload_bytes()
        print(raw[0] != 0)
    elif cmd == "tx-id":
        data = json.loads(sys.stdin.read())
        if "payload" in data and data["payload"] is not None:
            raw = bytes(data["payload"])
        else:
            raw = bytes.fromhex(data["payload_hex"])
        print(struct.unpack_from("<Q", raw, 0)[0])


main()
PY

CONFIG_ROOT="$EXT/config-root"
DATA_DIR="$EXT/data-dir"
SOCK="$DATA_DIR/run/clevis-host.sock"
HOST_PID=""
cleanup() {
  if [ -n "${HOST_PID:-}" ]; then
    kill "$HOST_PID" 2>/dev/null || true
    wait "$HOST_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT

start_host() {
  local cfg="$1"
  local extra_plugins="${2:-}"
  local args=(serve --config-root "$cfg")
  if [ -n "$extra_plugins" ]; then
    args+=(--plugin-dir "$extra_plugins")
  fi
  local profile
  profile="$(CLEVIS_NO_WARN=1 "$CLEVIS" data-dir show --config-root "$cfg")"
  local sock
  sock="$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["control_socket"])' "$profile")"
  rm -f "$sock" "$sock.token"
  "$HOST" "${args[@]}" > "$EXT/host.log" 2>&1 &
  HOST_PID=$!
  for _ in $(seq 1 120); do
    [ -S "$sock" ] && [ -f "$sock.token" ] && break
    if ! kill -0 "$HOST_PID" 2>/dev/null; then
      echo "kernel host exited early" >&2
      cat "$EXT/host.log" >&2
      exit 1
    fi
    sleep 0.1
  done
  [ -S "$sock" ] || { echo "kernel control socket missing" >&2; cat "$EXT/host.log" >&2; exit 1; }
}
stop_host() {
  if [ -n "${HOST_PID:-}" ]; then
    kill "$HOST_PID" 2>/dev/null || true
    wait "$HOST_PID" 2>/dev/null || true
    HOST_PID=""
  fi
}

echo "== p4 1: profile init + kernel-public service registry + dual v-kernel create =="
INIT_OUT="$("$CLEVIS" init --config-root "$CONFIG_ROOT" --data-dir "$DATA_DIR")"
assert_json "$INIT_OUT" 'd["initialized"] is True' "init profile"
start_host "$CONFIG_ROOT" "$EXT/plugins"
vk() { "$CLEVIS" vkernel "$@" --config-root "$CONFIG_ROOT"; }
SERVICES="$(vk services)"
assert_json "$SERVICES" 'all(any(s["id"]==i and s["available"] is True for s in d["services"]) for i in ["nexusdb","storage-data"])' "kernel services available"
assert_not_contains "$SERVICES" "store_uid" "service status hides store_uid"
assert_not_contains "$SERVICES" "data_dir" "service status hides data_dir"
DEFAULT_STATUS="$(vk status default)"
assert_json "$DEFAULT_STATUS" 'd["kernel_base_revision"] == 1' "kernel base revision pinned"
[ -f "$DATA_DIR/stores/kernel-control/db/store.db" ] || { echo "kernel control store missing" >&2; exit 1; }
[ ! -e "$DATA_DIR/kernel/kernel.json" ] || { echo "legacy kernel.json must not be created" >&2; exit 1; }

CREATE_ALPHA="$(vk create alpha --kernel-services nexusdb,storage-data --plugins storage,storage-demo,plugin-a,plugin-b,vkernel-fixture)"
assert_json "$CREATE_ALPHA" 'd["ok"] is True and d["vkernel"] == "alpha"' "create alpha"
assert_not_contains "$CREATE_ALPHA" "store_uid" "create hides store_uid"
assert_not_contains "$CREATE_ALPHA" "store_binding" "create hides store_binding"
CREATE_BETA="$(vk create beta --kernel-services nexusdb,storage-data --plugins storage,storage-demo,plugin-a,plugin-b,vkernel-fixture)"
assert_json "$CREATE_BETA" 'd["ok"] is True and d["vkernel"] == "beta"' "create beta"
expect_fail "kernel-public not selectable as vkernel plugin" vk create bad --plugins nexusdb
assert_contains "$OUT" "LAYER_MISMATCH" "kernel-public layer rejected for vkernel"
expect_fail "kernel-internal not selectable as vkernel plugin" vk create bad2 --plugins cli-control
assert_contains "$OUT" "LAYER_MISMATCH" "kernel-internal layer rejected for vkernel"

echo "== p4 2: config/state physical persistence + control metadata invariant =="
hash_meta() {
  local path
  for path in "$DATA_DIR/kernel/kernel.json" "$DATA_DIR/kernel/meta/mapping.json" "$DATA_DIR"/kernel/meta/vkernels/*.json; do
    [ ! -e "$path" ] || { echo "legacy control JSON created: $path" >&2; exit 1; }
  done
  sha256sum "$CONFIG_ROOT/clevis.conf" | sha256sum | cut -d' ' -f1
}
CONFIG_SET_A="$(vk config set alpha vkernel-fixture --value '{"fixture":true}')"
assert_json "$CONFIG_SET_A" 'd["ok"] is True' "config set alpha"
META_BEFORE="$(hash_meta)"
CONFIG_SET_B="$(vk config set beta vkernel-fixture --value '{"fixture":"beta"}')"
assert_json "$CONFIG_SET_B" 'd["ok"] is True' "config set beta"
assert_json "$(vk config get alpha vkernel-fixture)" 'd["found"] is True and d["value"] == "{\"fixture\":true}"' "config get alpha"
assert_json "$(vk config get beta vkernel-fixture)" 'd["found"] is True and d["value"] == "{\"fixture\":\"beta\"}"' "config get beta"
vk start alpha >/dev/null
vk start beta >/dev/null
assert_json "$(vk call alpha /demo/vkernel boot_config)" 'd["payload"] == "{\"fixture\":true}"' "alpha plugin config from physical store"
assert_json "$(vk call beta /demo/vkernel boot_config)" 'd["payload"] == "{\"fixture\":\"beta\"}"' "beta plugin config from physical store"
assert_json "$(vk call alpha /demo/vkernel whoami)" 'd["payload"] == "alpha"' "alpha vkernel context"
assert_json "$(vk call beta /demo/vkernel whoami)" 'd["payload"] == "beta"' "beta vkernel context"
vk call alpha /demo/vkernel remember --payload alpha-state-secret >/dev/null
vk call beta /demo/vkernel remember --payload beta-state-secret >/dev/null
assert_json "$(vk call alpha /demo/vkernel recall)" 'd["payload"] == "alpha-state-secret"' "alpha state physical"
assert_json "$(vk call beta /demo/vkernel recall)" 'd["payload"] == "beta-state-secret"' "beta state physical"
assert_eq "$META_BEFORE" "$(hash_meta)" "config/state operations leave control metadata unchanged"

echo "== p4 3: logical table CRUD/schema/forged identity/tx/restart isolation =="
declare_table() {
  local id="$1" table="$2" ver="$3"
  local req
  req="$(python3 -c 'import json,sys; print(json.dumps({"version":1,"request_id":1,"op":{"SchemaDeclare":{"namespace":None,"table":sys.argv[1],"schema_version":int(sys.argv[2]),"columns":[{"name":"id","logical_type":"bytes","nullable":False,"indexed":True}]}}}))' "$table" "$ver")"
  local res
  res="$(vk data "$id" --request "$req")"
  python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert d["ok"] is True, d' "$res"
  echo "$res"
}
data_req() {
  local id="$1" req="$2"
  vk data "$id" --request "$req"
}
table_put() {
  local id="$1" table="$2" key="$3" value="$4" schema="$5"
  local req res
  req="$(python3 -c 'import json,sys; print(json.dumps({"version":1,"request_id":2,"op":{"TablePut":{"namespace":None,"table":sys.argv[1],"key":list(sys.argv[2].encode()),"schema_version":int(sys.argv[3]),"value":list(sys.argv[4].encode())}}}))' "$table" "$key" "$schema" "$value")"
  res="$(data_req "$id" "$req")"
  python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert d["ok"] is True, d' "$res"
}
table_get() {
  local id="$1" table="$2" key="$3"
  local req res
  req="$(python3 -c 'import json,sys; print(json.dumps({"version":1,"request_id":3,"op":{"TableGet":{"namespace":None,"table":sys.argv[1],"key":list(sys.argv[2].encode())}}}))' "$table" "$key")"
  res="$(data_req "$id" "$req")"
  python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert d["ok"] is True, d; print(bytes(d["payload"]).decode())' "$res"
}
declare_table alpha items 1 >/dev/null
declare_table alpha audit 1 >/dev/null
declare_table beta items 1 >/dev/null
table_put alpha items same-key alpha-row-secret 1
table_put beta items same-key beta-row-secret 1
table_put alpha audit audit-key alpha-audit 1
assert_eq "$(table_get alpha items same-key)" "alpha-row-secret" "alpha logical table isolation"
assert_eq "$(table_get beta items same-key)" "beta-row-secret" "beta logical table isolation"
# schema migrate v1->v2 on alpha only; downgrade refused; version checked
MIGRATE_REQ='{"version":1,"request_id":10,"op":{"SchemaMigrate":{"namespace":null,"table":"items","from_version":1,"to_version":2}}}'
MIGRATE_RES="$(data_req alpha "$MIGRATE_REQ")"
assert_json "$MIGRATE_RES" 'd["ok"] is True' "schema migrate alpha"
DOWNGRADE_REQ='{"version":1,"request_id":11,"op":{"SchemaMigrate":{"namespace":null,"table":"items","from_version":2,"to_version":1}}}'
DOWNGRADE_RES="$(data_req alpha "$DOWNGRADE_REQ")"
assert_json "$DOWNGRADE_RES" 'd["ok"] is False and d["error"]["code"] == "DATA_SCHEMA_MISMATCH"' "schema downgrade refused"
table_put alpha items schema-v2-key schema-v2-value 2
assert_json "$(data_req alpha '{"version":1,"request_id":12,"op":{"TablePut":{"namespace":null,"table":"items","key":[98],"schema_version":1,"value":[120]}}}')" 'd["ok"] is False and d["error"]["code"] == "DATA_SCHEMA_MISMATCH"' "wrong schema version rejected"
# explicit transaction across two logical tables: abort and commit
TX_BEGIN="$(data_req alpha '{"version":1,"request_id":20,"op":"TxBegin"}')"
assert_json "$TX_BEGIN" 'd["ok"] is True' "tx begin"
TX_ID="$(printf '%s' "$TX_BEGIN" | python3 "$EXT/codec.py" tx-id)"
table_put alpha items tx-key tx-value 2
table_put alpha audit tx-audit tx-audit-value 1
assert_eq "$(table_get alpha items tx-key)" "tx-value" "tx read-your-writes"
ABORT_OUT="$(data_req alpha "{\"version\":1,\"request_id\":21,\"op\":{\"TxAbort\":{\"tx_id\":$TX_ID}}}")"
assert_json "$ABORT_OUT" 'd["ok"] is True' "tx abort"
assert_json "$(data_req alpha '{"version":1,"request_id":22,"op":{"TableGet":{"namespace":null,"table":"items","key":[116,120,45,107,101,121]}}}')" 'd["ok"] is False and d["error"]["code"] == "DATA_NOT_FOUND"' "tx abort rolled back"
TX_BEGIN2="$(data_req alpha '{"version":1,"request_id":23,"op":"TxBegin"}')"
TX_ID2="$(printf '%s' "$TX_BEGIN2" | python3 "$EXT/codec.py" tx-id)"
table_put alpha items tx-key tx-committed 2
table_put alpha audit tx-audit tx-audit-committed 1
COMMIT_OUT="$(data_req alpha "{\"version\":1,\"request_id\":24,\"op\":{\"TxCommit\":{\"tx_id\":$TX_ID2}}}")"
assert_json "$COMMIT_OUT" 'd["ok"] is True' "tx commit"
assert_eq "$(table_get alpha items tx-key)" "tx-committed" "tx commit visible"
# forged identity / physical fields rejected and real v-kernel audited
FORGED="$(python3 -c 'import json,sys; d=json.loads(sys.argv[1]); d["vkernel_id"]="beta"; d["store_uid"]="store-deadbeef"; d["physical_table"]="t_forged"; d["sql"]="DROP TABLE x"; print(json.dumps(d))' '{"version":1,"request_id":30,"op":{"TableGet":{"namespace":null,"table":"items","key":[115,97,109,101,45,107,101,121]}}}')"
FORGED_RES="$(data_req alpha "$FORGED")"
assert_json "$FORGED_RES" 'd["ok"] is False and d["error"]["code"] == "DATA_VALIDATION"' "forged fields rejected"
assert_eq "$(table_get alpha items same-key)" "alpha-row-secret" "alpha row intact after forged"
AUDIT_OUT="$("$CLEVIS" audit --socket "$SOCK" --limit 500)"
python3 - "$AUDIT_OUT" <<'PY'
import json,sys
events=json.loads(sys.argv[1]).get("events", [])
assert any(e["target"].startswith("alpha/") and e["action"]=="table.put" and e["outcome"]=="ok" for e in events)
assert any(e["target"].startswith("alpha/") and e["action"]=="tx.abort" and e["outcome"]=="ok" for e in events)
assert any(e["target"].startswith("alpha/") and e["action"]=="schema.migrate" and e["outcome"]=="ok" for e in events)
assert any(e["outcome"]=="DATA_VALIDATION" for e in events)
PY

echo "== p4 4: kernel-public service call + storage-data facade + path isolation =="
SERVICE_CALL_A="$(vk call alpha /demo/vkernel kernel_service_call --payload hi)"
assert_json "$SERVICE_CALL_A" 'd["ok"] is True and "nexusdb" in d["payload"] and "alpha" in d["payload"]' "legacy kernel_service_call routes nexusdb"
SERVICE_CALL_B="$(vk call beta /demo/vkernel kernel_service_call --payload hi)"
assert_json "$SERVICE_CALL_B" 'd["ok"] is True and "nexusdb" in d["payload"] and "beta" in d["payload"]' "kernel service sees beta context"
# storage-demo stores through v-kernel storage facade -> kernel-public storage-data
vk grant alpha storage-demo /common/storage >/dev/null
vk grant beta storage-demo /common/storage >/dev/null
DEMO_STORE_HEX="$(python3 "$EXT/codec.py" demo-store greeting hello-p4)"
vk call alpha /demo/storage-demo store --hex "$DEMO_STORE_HEX" >/dev/null
DEMO_LOAD="$(vk call alpha /demo/storage-demo load --hex "$(python3 "$EXT/codec.py" demo-load-req greeting)")"
DEMO_RESP="$(printf '%s' "$DEMO_LOAD" | python3 "$EXT/codec.py" demo-load-resp)"
assert_contains "$DEMO_RESP" '"found": true' "storage-demo load found"
assert_contains "$DEMO_RESP" '"value": "hello-p4"' "storage-demo load value"
# storage-demo state in beta is isolated: same path/key different value
DEMO_STORE_B_HEX="$(python3 "$EXT/codec.py" demo-store greeting hello-beta)"
vk call beta /demo/storage-demo store --hex "$DEMO_STORE_B_HEX" >/dev/null
DEMO_LOAD_B="$(vk call beta /demo/storage-demo load --hex "$(python3 "$EXT/codec.py" demo-load-req greeting)")"
DEMO_RESP_B="$(printf '%s' "$DEMO_LOAD_B" | python3 "$EXT/codec.py" demo-load-resp)"
assert_contains "$DEMO_RESP_B" '"value": "hello-beta"' "beta storage path isolated"
# direct /common/storage call as cli
STORAGE_GET_HEX="$(python3 "$EXT/codec.py" storage-get-req /demo/storage-demo greeting)"
STORAGE_GET="$(vk call alpha /common/storage get --hex "$STORAGE_GET_HEX" --as cli)"
STORAGE_RESP="$(printf '%s' "$STORAGE_GET" | python3 "$EXT/codec.py" storage-get-resp)"
assert_contains "$STORAGE_RESP" '"payload": "hello-p4"' "storage facade get"
# mounted caller cannot read another mount path
BAD_GET_HEX="$(python3 "$EXT/codec.py" storage-get-req /demo/other greeting)"
expect_fail "storage path outside caller mount" vk call alpha /common/storage get --hex "$BAD_GET_HEX" --as storage-demo
assert_contains "$OUT" "PERMISSION_DENIED" "storage path isolation permission error"

echo "== p4 5: control metadata invariant + backup/restore + host restart =="
BLOB_PUT='{"version":1,"request_id":40,"op":{"BlobPut":{"key":"logo","bytes":[97,108,112,104,97,45,98,108,111,98]}}}'
assert_json "$(data_req alpha "$BLOB_PUT")" 'd["ok"] is True' "blob put alpha"
BLOB_PUT_B='{"version":1,"request_id":41,"op":{"BlobPut":{"key":"logo","bytes":[98,101,116,97,45,98,108,111,98]}}}'
assert_json "$(data_req beta "$BLOB_PUT_B")" 'd["ok"] is True' "blob put beta"
CONTROL_FILES=("$CONFIG_ROOT/clevis.conf" "$DATA_DIR/kernel/format.json" "$DATA_DIR/stores/kernel-control/db/store.db" "$DATA_DIR/stores/kernel-control/db/store.wal" "$DATA_DIR/stores/kernel-control/db/store.meta")
for marker in alpha-row-secret beta-row-secret alpha-state-secret beta-state-secret alpha-audit tx-committed hello-p4 hello-beta alpha-blob beta-blob; do
  for file in "${CONTROL_FILES[@]}"; do
    if grep -aqF "$marker" "$file"; then
      echo "ASSERT FAILED (control metadata leaked $marker in $file)" >&2
      exit 1
    fi
  done
done
SERVICES2="$(vk services)"
assert_not_contains "$SERVICES2" "alpha-row-secret" "service status no plugin data"

vk stop alpha >/dev/null
BACKUP_OUT="$(vk backup alpha)"
BACKUP_PATH="$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["backup_path"])' "$BACKUP_OUT")"
assert_not_contains "$BACKUP_OUT" "store_uid" "backup response hides store_uid"
[ -f "$BACKUP_PATH/backup.json" ] || { echo "backup manifest missing" >&2; exit 1; }
[ -f "$BACKUP_PATH/db/store.db" ] || { echo "backup store missing" >&2; exit 1; }
# mutate alpha while stopped (admin data/config) and beta while running
table_put alpha items same-key mutated-alpha 2
vk config set alpha vkernel-fixture --value '{"fixture":"mutated"}' >/dev/null
vk call beta /demo/vkernel remember --payload beta-state-mutated >/dev/null
# corrupted backup fails and leaves alpha untouched
cp -r "$BACKUP_PATH" "$EXT/backup-corrupt"
python3 - "$EXT/backup-corrupt/db/store.db" <<'PY'
import sys
path=sys.argv[1]
raw=bytearray(open(path,'rb').read())
raw[-1]^=0x55
open(path,'wb').write(raw)
PY
expect_fail "corrupt backup rejected" vk restore alpha "$EXT/backup-corrupt"
assert_contains "$OUT" "DATA_STORE_CORRUPT" "corrupt backup clear error"
assert_eq "$(table_get alpha items same-key)" "mutated-alpha" "failed restore keeps live alpha data"
vk restore alpha "$BACKUP_PATH" >/dev/null
assert_eq "$(table_get alpha items same-key)" "alpha-row-secret" "restore alpha row"
assert_json "$(vk config get alpha vkernel-fixture)" 'd["found"] is True and d["value"] == "{\"fixture\":true}"' "restore alpha config"
assert_json "$(data_req alpha '{"version":1,"request_id":42,"op":{"BlobGet":{"key":"logo"}}}')" 'd["ok"] is True and bytes(d["payload"]) == b"alpha-blob"' "restore alpha blob"
assert_json "$(vk call beta /demo/vkernel recall)" 'd["payload"] == "beta-state-mutated"' "restore alpha did not affect beta"
assert_eq "$(table_get beta items same-key)" "beta-row-secret" "beta table intact after alpha restore"

stop_host
start_host "$CONFIG_ROOT" "$EXT/plugins"
vk start alpha >/dev/null
vk start beta >/dev/null
assert_eq "$(table_get alpha items same-key)" "alpha-row-secret" "alpha persists across host restart"
assert_eq "$(table_get beta items same-key)" "beta-row-secret" "beta persists across host restart"
assert_eq "$(table_get alpha items tx-key)" "tx-committed" "committed tx persists across host restart"
assert_json "$(vk call alpha /demo/vkernel recall)" 'd["payload"] == "alpha-state-secret"' "alpha state persists across restart"
assert_json "$(vk config get alpha vkernel-fixture)" 'd["found"] is True and d["value"] == "{\"fixture\":true}"' "alpha config persists across restart"
# config delete removes physical row and does not modify control metadata
BEFORE_DELETE="$(hash_meta)"
vk config delete alpha vkernel-fixture >/dev/null
assert_json "$(vk config get alpha vkernel-fixture)" 'd["found"] is False' "config delete persisted"
assert_eq "$BEFORE_DELETE" "$(hash_meta)" "config delete leaves control metadata unchanged"

echo "== p4 6: delete/tombstone/data GC + data_dir migrate with physical stores =="
vk stop alpha >/dev/null
vk stop beta >/dev/null
ALPHA_STORES_BEFORE="$(find "$DATA_DIR/stores" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')"
DELETE_SOFT="$(vk delete alpha)"
assert_json "$DELETE_SOFT" 'd["ok"] is True and d["purged_data"] is False' "soft delete alpha"
assert_eq "$(find "$DATA_DIR/stores" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')" "$ALPHA_STORES_BEFORE" "soft delete keeps opaque store"
DRY_GC="$(vk gc --data-only --dry-run --grace-ms 0)"
assert_json "$DRY_GC" 'd["data"]["removed_stores"] == 1' "data gc dry-run sees tombstoned store"
assert_eq "$(find "$DATA_DIR/stores" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')" "$ALPHA_STORES_BEFORE" "dry-run gc does not delete"
GRACE_GC="$(vk gc --data-only --execute --grace-ms 3600000)"
assert_json "$GRACE_GC" 'd["data"]["removed_stores"] == 0 and d["data"]["skipped_grace_stores"] == 1' "data gc honors grace"
EXEC_GC="$(vk gc --data-only --execute --grace-ms 0)"
assert_json "$EXEC_GC" 'd["data"]["removed_stores"] == 1' "data gc removes tombstoned store"
assert_eq "$(find "$DATA_DIR/stores" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')" "$((ALPHA_STORES_BEFORE - 1))" "data gc removed only alpha store"
assert_not_contains "$EXEC_GC" "store-0" "gc control output hides store uids"
DELETE_PURGE="$(vk delete beta --purge-data)"
assert_json "$DELETE_PURGE" 'd["ok"] is True and d["purged_data"] is True' "purge delete beta"
assert_eq "$(find "$DATA_DIR/stores" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')" "$((ALPHA_STORES_BEFORE - 2))" "purge removes beta store"
expect_fail "deleted vkernel metadata gone" vk status alpha
assert_contains "$OUT" "VKERNEL_NOT_FOUND" "deleted alpha not found"
# create gamma and migrate data_dir; physical store copied and readable after restart
vk create gamma --kernel-services nexusdb,storage-data --plugins storage,vkernel-fixture >/dev/null
declare_table gamma items 1 >/dev/null
table_put gamma items migrate-key migrate-value 1
vk config set gamma vkernel-fixture --value '{"fixture":"gamma"}' >/dev/null
STORE_DIRS_BEFORE="$(find "$DATA_DIR/stores" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')"
stop_host
NEW_DATA="$EXT/migrated-data"
MIGRATE_OUT="$("$CLEVIS" data-dir migrate "$NEW_DATA" --config-root "$CONFIG_ROOT")"
assert_json "$MIGRATE_OUT" 'd["new_data_dir"] == "'"$NEW_DATA"'" and d["old_data_dir_retained"] is True and d["files_copied"] >= 4' "data_dir migrate with stores"
[ -d "$NEW_DATA/stores" ] || { echo "migrated stores missing" >&2; exit 1; }
assert_eq "$(find "$NEW_DATA/stores" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')" "$STORE_DIRS_BEFORE" "migrated store count"
[ -d "$DATA_DIR/stores" ] || { echo "old stores backup removed" >&2; exit 1; }
mkdir -p "$EXT/migrate-occupied" && printf 'x' > "$EXT/migrate-occupied/junk"
expect_fail "migrate non-empty target rejected" "$CLEVIS" data-dir migrate "$EXT/migrate-occupied" --config-root "$CONFIG_ROOT"
assert_contains "$OUT" "DATA_DIR_NOT_EMPTY" "migrate failure keeps old config"
DATA_DIR="$NEW_DATA"
start_host "$CONFIG_ROOT" "$EXT/plugins"
assert_eq "$(table_get gamma items migrate-key)" "migrate-value" "migrated store data readable"
assert_json "$(vk config get gamma vkernel-fixture)" 'd["found"] is True and d["value"] == "{\"fixture\":\"gamma\"}"' "migrated config readable"
assert_not_contains "$(vk list)" "store_uid" "vkernel list hides store_uid after migration"
stop_host

echo "== p4 7: repo layers + vkernel pin upgrade/rollback + repo GC independence =="
RCFG="$EXT/repo-config"
RDATA="$EXT/repo-data"
"$CLEVIS" init --config-root "$RCFG" --data-dir "$RDATA" >/dev/null
REPO_INIT="$("$CLEVIS" repo init --config-root "$RCFG")"
assert_json "$REPO_INIT" 'd["initialized"] is True' "repo init"
PKG_DIR="$EXT/packages"
mkdir -p "$PKG_DIR/a-v1" "$PKG_DIR/b-v1" "$PKG_DIR/a-v2" "$PKG_DIR/extra"
cp plugins/example/plugin-a/plugin.clevis "$PKG_DIR/a-v1/plugin.clevis"
cp "$TARGET_DIR/libclevis_plugin_a.so" "$PKG_DIR/a-v1/libclevis_plugin_a.so"
cp plugins/example/plugin-b/plugin.clevis "$PKG_DIR/b-v1/plugin.clevis"
cp "$TARGET_DIR/libclevis_plugin_b.so" "$PKG_DIR/b-v1/libclevis_plugin_b.so"
cp crates/runtime/clevis-plugin-p4-upgrade-fixture/plugin.clevis "$PKG_DIR/a-v2/plugin.clevis"
cp "$TARGET_DIR/libclevis_plugin_p4_upgrade_fixture.so" "$PKG_DIR/a-v2/libclevis_plugin_p4_upgrade_fixture.so"
cat > "$PKG_DIR/extra/plugin.clevis" <<'EOF'
plugin extra-plugin 0.1.0
description Unpinned repository GC fixture package
mount /demo/extra-plugin
state 1
concurrency 1
backend native
build cargo
artifact libextra_plugin.so

provide /demo/extra-plugin 1 {
  description extra service
  rpc ping(bytes) -> bytes
}
EOF
printf 'extra-artifact' > "$PKG_DIR/extra/libextra_plugin.so"
"$CLEVIS" repo publish "$PKG_DIR/a-v1" --config-root "$RCFG" >/dev/null
"$CLEVIS" repo publish "$PKG_DIR/b-v1" --config-root "$RCFG" >/dev/null
REV1="$("$CLEVIS" repo status --config-root "$RCFG" | python3 -c 'import json,sys; print(json.load(sys.stdin)["head_revision"])')"
start_host "$RCFG"
vk_repo() { "$CLEVIS" vkernel "$@" --config-root "$RCFG"; }
pins_of() { python3 -c 'import json,sys; d=json.loads(sys.argv[1]); print(json.dumps(d.get("pins", {}), sort_keys=True))' "$1"; }
vk_repo create alpha --plugins plugin-a,plugin-b >/dev/null
vk_repo create beta --plugins plugin-a,plugin-b >/dev/null
vk_repo start alpha >/dev/null
vk_repo start beta >/dev/null
assert_json "$(vk_repo call alpha /demo/a ping)" 'd["payload"] == "pong A"' "repo pin v1 alpha"
assert_json "$(vk_repo call beta /demo/a ping)" 'd["payload"] == "pong A"' "repo pin v1 beta"
PINS_ALPHA_BEFORE="$(pins_of "$(vk_repo status alpha)")"
PINS_BETA_BEFORE="$(pins_of "$(vk_repo status beta)")"
assert_contains "$PINS_ALPHA_BEFORE" '"artifact_sha256"' "alpha pins exposed"
vk_repo stop beta >/dev/null
REV2_OUT="$("$CLEVIS" repo publish "$PKG_DIR/a-v2" --config-root "$RCFG")"
REV2="$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["revision"])' "$REV2_OUT")"
UPGRADED="$(vk_repo upgrade beta --revision "$REV2")"
assert_json "$UPGRADED" 'd["ok"] is True and d["vkernel"] == "beta"' "upgrade beta pin to revision"
assert_eq "$PINS_ALPHA_BEFORE" "$(pins_of "$(vk_repo status alpha)")" "upgrading beta leaves alpha pins untouched"
vk_repo start beta >/dev/null
assert_json "$(vk_repo call beta /demo/a ping)" 'd["payload"] == "pong A v2"' "beta runs pinned revision 2"
assert_ne() { [ "$1" != "$2" ] || { echo "ASSERT FAILED ($3): '$1' == '$2'" >&2; exit 1; }; }
assert_ne "$PINS_BETA_BEFORE" "$(pins_of "$(vk_repo status beta)")" "beta pins changed after upgrade"
expect_fail "upgrade running vkernel refused" vk_repo upgrade beta --revision "$REV1"
assert_contains "$OUT" "VKERNEL_RUNNING" "upgrade running refused"
vk_repo stop beta >/dev/null
# publish unpinned extra package, then move head past it using repo rollback (linear history)
EXTRA_OUT="$("$CLEVIS" repo publish "$PKG_DIR/extra" --config-root "$RCFG")"
EXTRA_REV="$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["revision"])' "$EXTRA_OUT")"
EXTRA_REL="$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["entry"]["package"])' "$EXTRA_OUT")"
"$CLEVIS" repo rollback "$REV2" --config-root "$RCFG" >/dev/null
GC_DRY="$(vk_repo gc --repo-only --dry-run --retain 1 --grace-ms 0)"
assert_json "$GC_DRY" 'd["repo"]["retire_packages"] is not None' "repo gc dry-run plan"
GC_EXEC="$(vk_repo gc --repo-only --execute --retain 1 --grace-ms 0)"
assert_json "$GC_EXEC" 'd["repo"]["executed"] is True' "repo gc executed"
[ ! -e "$RDATA/kernel/repo/$EXTRA_REL" ] || { echo "unpinned package was not collected" >&2; exit 1; }
A_PKGS="$(find "$RDATA/kernel/repo/.clevis-packages/plugin-a" -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')"
[ "$A_PKGS" -ge 2 ] || { echo "pinned plugin-a generations were collected: $A_PKGS" >&2; exit 1; }
vk_repo start alpha >/dev/null
vk_repo start beta >/dev/null
assert_json "$(vk_repo call alpha /demo/a ping)" 'd["payload"] == "pong A"' "alpha pinned package survives gc"
assert_json "$(vk_repo call beta /demo/a ping)" 'd["payload"] == "pong A v2"' "beta pinned package survives gc"
vk_repo stop alpha >/dev/null
vk_repo stop beta >/dev/null
ROLLED="$(vk_repo rollback beta)"
assert_json "$ROLLED" 'd["ok"] is True' "vkernel rollback"
vk_repo start beta >/dev/null
assert_json "$(vk_repo call beta /demo/a ping)" 'd["payload"] == "pong A"' "rollback restores revision 1 pins"
assert_eq "$PINS_ALPHA_BEFORE" "$(pins_of "$(vk_repo status alpha)")" "rollback beta leaves alpha pins untouched"
stop_host

echo "== p4 8: real workspace plugin tree imports with layer rules =="
R2CFG="$EXT/repo2-config"
R2DATA="$EXT/repo2-data"
"$CLEVIS" init --config-root "$R2CFG" --data-dir "$R2DATA" >/dev/null
"$CLEVIS" repo init --config-root "$R2CFG" >/dev/null
IMPORT_SRC="$EXT/import-src/plugins"
mkdir -p "$IMPORT_SRC"
cp -r "$EXT/plugins/." "$IMPORT_SRC/"
add_import_plugin() {
  local rel="$1" manifest="$2" lib="$3"
  mkdir -p "$IMPORT_SRC/$rel"
  cp "$manifest" "$IMPORT_SRC/$rel/plugin.clevis"
  cp "$TARGET_DIR/$lib" "$IMPORT_SRC/$rel/$lib"
}
add_import_plugin "common/registry" "plugins/common/registry/plugin.clevis" "libclevis_common_registry.so"
add_import_plugin "common/clevis-gateway" "plugins/common/clevis-gateway/plugin.clevis" "libclevis_common_gateway.so"
add_import_plugin "example/gateway-client" "plugins/example/gateway-client/plugin.clevis" "libclevis_plugin_gateway_client.so"
add_import_plugin "ui/ui-bridge" "plugins/ui/ui-bridge/plugin.clevis" "libclevis_ui_bridge.so"
add_import_plugin "ui/ui-demo" "plugins/ui/ui-demo/plugin.clevis" "libclevis_ui_demo.so"
add_import_plugin "ui/render/r-gpui" "plugins/ui/render/r-gpui/plugin.clevis" "libclevis_ui_renderer.so"
printf 'p4-import-placeholder' > "$IMPORT_SRC/ui/render/r-gpui/libclevis_ui_renderer.so"
IMPORT_OUT="$("$CLEVIS" repo import-legacy "$IMPORT_SRC" --config-root "$R2CFG")"
python3 - "$IMPORT_OUT" <<'PY'
import json,sys
out=json.loads(sys.argv[1])
entries={e["plugin_id"]: e for e in out["entries"]}
assert entries["nexusdb"]["layer"]=="kernel-public", entries.get("nexusdb")
assert entries["storage-data"]["layer"]=="kernel-public"
assert entries["cli-control"]["layer"]=="kernel-internal"
assert entries["plugins-repo"]["layer"]=="kernel-internal"
assert entries["storage"]["layer"]=="v-kernel"
assert entries["storage"]["requires"]==["kernel:storage-data@1"], entries["storage"]
assert len(entries) >= 14, len(entries)
PY
python3 - "$IMPORT_OUT" "$EXT/pins.json" <<'PY'
import json,sys
out=json.loads(sys.argv[1])
entries={e["plugin_id"]: e for e in out["entries"]}
storage=entries["storage"]
json.dump({"format_version":1,"kernel_services":["nexusdb","storage-data"],"pins":{"storage":{"layer":storage["layer"],"version":storage["version"],"platform":storage["platform"],"artifact_sha256":storage["artifact_sha256"],"manifest_sha256":storage["manifest_sha256"],"interface_hash":storage["interface_hash"],"state_schema":storage["state_schema"],"trust_class":storage["trust_class"]}}}, open(sys.argv[2],"w"))
PY
RESOLVE_OUT="$("$CLEVIS" repo resolve --config-root "$R2CFG" --pins "$EXT/pins.json")"
assert_contains "$RESOLVE_OUT" '"kernel_services"' "repo resolve kernel service pinned selection"
assert_contains "$RESOLVE_OUT" '"storage-data"' "repo resolve selects storage-data"

echo "verify-p4: ALL PASSED"
