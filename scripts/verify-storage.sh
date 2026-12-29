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

EXT="$ROOT/.clevis-storage"
rm -rf "$EXT"
mkdir -p "$EXT/plugins/sys/nexusdb" "$EXT/plugins/sys/cli-control" \
  "$EXT/plugins/common/storage" "$EXT/plugins/common/registry" \
  "$EXT/plugins/common/clevis-gateway" \
  "$EXT/plugins/example/storage-demo" "$EXT/data" "$EXT/keys"

cp plugins/sys/nexusdb/plugin.clevis "$EXT/plugins/sys/nexusdb/"
cp "$ROOT/target/release/libclevis_system_nexusdb.so" "$EXT/plugins/sys/nexusdb/"
cp plugins/sys/cli-control/plugin.clevis "$EXT/plugins/sys/cli-control/"
cp "$ROOT/target/release/libclevis_cli_control.so" "$EXT/plugins/sys/cli-control/"
cp plugins/common/storage/plugin.clevis "$EXT/plugins/common/storage/"
cp "$ROOT/target/release/libclevis_common_storage.so" "$EXT/plugins/common/storage/"
cp plugins/common/registry/plugin.clevis "$EXT/plugins/common/registry/"
cp "$ROOT/target/release/libclevis_common_registry.so" "$EXT/plugins/common/registry/"
cp plugins/common/clevis-gateway/plugin.clevis "$EXT/plugins/common/clevis-gateway/"
cp "$ROOT/target/release/libclevis_common_gateway.so" "$EXT/plugins/common/clevis-gateway/"
cp plugins/example/storage-demo/plugin.clevis "$EXT/plugins/example/storage-demo/"
cp "$ROOT/target/release/libclevis_plugin_storage_demo.so" "$EXT/libclevis_plugin_storage_demo.so"
ln -sf "$EXT/libclevis_plugin_storage_demo.so" "$EXT/plugins/example/storage-demo/"

KEY="$EXT/demo.key"
./target/release/clevis trust keygen --out "$KEY" >/dev/null
cp "$KEY.pub" "$EXT/keys/demo.pub"
./target/release/clevis trust sign "$EXT/libclevis_plugin_storage_demo.so" --key "$KEY" >/dev/null

cat > "$EXT/clevis.conf" <<'EOF'
plugin_dir ${CLEVIS_STORAGE_PLUGIN_DIR}
data_dir ${CLEVIS_STORAGE_DATA_DIR}
control_socket ${CLEVIS_STORAGE_SOCKET}
db_shards 1
trust_policy strict
trusted_keys ./keys/demo.pub
retire_delay_ms 400
drain_timeout_ms 2000
EOF

export CLEVIS_STORAGE_PLUGIN_DIR="$EXT/plugins"
export CLEVIS_STORAGE_DATA_DIR="$EXT/data"
export CLEVIS_STORAGE_SOCKET="$EXT/control.sock"
export CLEVIS_CONFIG="$EXT/clevis.conf"
SOCK="$EXT/control.sock"

assert_contains() {
  local haystack="$1" needle="$2" label="$3"
  if [[ "$haystack" != *"$needle"* ]]; then
    echo "ASSERT FAILED ($label): missing '$needle' in: $haystack" >&2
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
    if cmd == "store-req":
        print((enc_s(sys.argv[2]) + enc_s(sys.argv[3])).hex())
    elif cmd == "load-req":
        print(enc_s(sys.argv[2]).hex())
    elif cmd == "list-req":
        print(enc_s(sys.argv[2] if len(sys.argv) > 2 else "").hex())
    elif cmd == "store-resp":
        raw = payload_bytes()
        key, off = dec_s(raw)
        value, _ = dec_s(raw, off)
        print(json.dumps({"key": key, "value": value}))
    elif cmd == "load-resp":
        raw = payload_bytes()
        found = raw[0] != 0
        value, _ = dec_s(raw, 1)
        print(json.dumps({"found": found, "value": value}))
    elif cmd == "list-resp":
        raw = payload_bytes()
        count = struct.unpack_from("<Q", raw, 0)[0]
        off = 8
        keys = []
        for _ in range(count):
            key, off = dec_s(raw, off)
            keys.append(key)
        print(json.dumps({"keys": keys}))
    elif cmd == "storage-get-req":
        print((enc_s(sys.argv[2]) + enc_s(sys.argv[3])).hex())
    elif cmd == "storage-put-req":
        path, key, value = sys.argv[2], sys.argv[3], sys.argv[4].encode()
        print((enc_s(path) + enc_s(key) + struct.pack("<Q", len(value)) + value).hex())
    elif cmd == "storage-get-resp":
        raw = payload_bytes()
        found = raw[0] != 0
        n = struct.unpack_from("<Q", raw, 1)[0]
        payload = raw[9:9 + n].decode()
        print(json.dumps({"found": found, "payload": payload}))
    elif cmd == "bool-resp":
        raw = payload_bytes()
        print(raw[0] != 0)


main()
PY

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

echo "== storage 1: /common namespace and plugin trust classes =="
SNAP=$(./target/release/clevis snapshot --socket "$SOCK")
python3 -c 'import json,sys
d=json.loads(sys.argv[1])
p={x["plugin_id"]:x for x in d["plugins"]}
storage=p["storage"]
assert storage["path"]=="/common/storage", storage["path"]
assert "/common/storage" in storage["services"], storage["services"]
assert storage["trust_class"]=="system", storage["trust_class"]
demo=p["storage-demo"]
assert demo["path"]=="/demo/storage-demo", demo["path"]
assert demo["trust_class"]=="ordinary", demo["trust_class"]
for service in ("/demo/storage-demo","/common/initial/storage-demo","/common/close/storage-demo"):
    assert service in demo["services"], (service, demo["services"])
' "$SNAP"

./target/release/clevis grant cli /demo/storage-demo --socket "$SOCK" >/dev/null
./target/release/clevis grant cli /common/storage --socket "$SOCK" >/dev/null
GRANT=$(./target/release/clevis grant storage-demo /common/storage --socket "$SOCK")
assert_contains "$GRANT" '"effective":true' "storage-demo granted /common/storage"

echo "== storage 2: caller uses storage through path mapping without knowing DB or tables =="
STORE_HEX=$(python3 "$EXT/codec.py" store-req greeting "hello storage")
CALL=$(./target/release/clevis call /demo/storage-demo store --hex "$STORE_HEX" --as cli --socket "$SOCK")
assert_contains "$CALL" '"ok":true' "demo store"
STORE_RESP=$(printf '%s' "$CALL" | python3 "$EXT/codec.py" store-resp)
assert_contains "$STORE_RESP" '"value": "hello storage"' "demo store response"

LOAD_HEX=$(python3 "$EXT/codec.py" load-req greeting)
CALL=$(./target/release/clevis call /demo/storage-demo load --hex "$LOAD_HEX" --as cli --socket "$SOCK")
assert_contains "$CALL" '"ok":true' "demo load"
LOAD_RESP=$(printf '%s' "$CALL" | python3 "$EXT/codec.py" load-resp)
assert_contains "$LOAD_RESP" '"found": true' "demo load found"
assert_contains "$LOAD_RESP" '"value": "hello storage"' "demo load value"

# A direct storage call using the same visible path resolves to the same table.
GET_HEX=$(python3 "$EXT/codec.py" storage-get-req /demo/storage-demo greeting)
CALL=$(./target/release/clevis call /common/storage get --hex "$GET_HEX" --as cli --socket "$SOCK")
GET_RESP=$(printf '%s' "$CALL" | python3 "$EXT/codec.py" storage-get-resp)
assert_contains "$GET_RESP" '"found": true' "direct storage get found"
assert_contains "$GET_RESP" '"payload": "hello storage"' "direct storage get payload"

# A mounted plugin cannot use another plugin's path.
BAD_GET_HEX=$(python3 "$EXT/codec.py" storage-get-req /demo/other greeting)
expect_fail "mounted caller path isolation" ./target/release/clevis call /common/storage get --hex "$BAD_GET_HEX" --as storage-demo --socket "$SOCK"
assert_contains "$OUT" 'cannot access storage path' "path isolation error"

echo "== storage 3: plugin-defined initial interface invoked externally =="
CALL=$(./target/release/clevis call /common/initial/storage-demo bootstrap --payload boot-ready --as cli --socket "$SOCK")
assert_contains "$CALL" '"ok":true' "initial call"
assert_contains "$CALL" 'initialized:boot-ready' "initial response"
INIT_HEX=$(python3 "$EXT/codec.py" load-req initialized)
CALL=$(./target/release/clevis call /demo/storage-demo load --hex "$INIT_HEX" --as cli --socket "$SOCK")
INIT_RESP=$(printf '%s' "$CALL" | python3 "$EXT/codec.py" load-resp)
assert_contains "$INIT_RESP" '"value": "boot-ready"' "initial persisted through storage"

echo "== storage 4: synchronized close/initial handoff preserves in-memory state =="
REMEMBER=$(./target/release/clevis call /demo/storage-demo remember --payload handoff-secret --as cli --socket "$SOCK")
assert_contains "$REMEMBER" 'handoff-secret' "remember in-memory value"
RELOAD=$(./target/release/clevis plugin reload storage-demo --library "$EXT/libclevis_plugin_storage_demo.so" --manifest "$EXT/plugins/example/storage-demo/plugin.clevis" --socket "$SOCK")
assert_contains "$RELOAD" '"status":"committed"' "reload committed"
RECALL=$(./target/release/clevis call /demo/storage-demo recall --payload ignored --as cli --socket "$SOCK")
assert_contains "$RECALL" 'handoff-secret' "new generation restored in-memory value via automatic initial"
CLOSED_HEX=$(python3 "$EXT/codec.py" load-req closed)
CLOSED_RESP=""
for _ in $(seq 1 40); do
  CALL=$(./target/release/clevis call /demo/storage-demo load --hex "$CLOSED_HEX" --as cli --socket "$SOCK" 2>/dev/null || true)
  if [[ -n "$CALL" && "$CALL" == *'"ok":true'* ]]; then
    RESP=$(printf '%s' "$CALL" | python3 "$EXT/codec.py" load-resp)
    if [[ "$RESP" == *'"found": true'* ]]; then
      CLOSED_RESP="$RESP"
      break
    fi
  fi
  sleep 0.2
done
if [ -z "$CLOSED_RESP" ]; then
  echo "ASSERT FAILED (reload close hook): closed record not found" >&2
  exit 1
fi
assert_contains "$CLOSED_RESP" 'reload' "reload close reason persisted"
REMEMBER_ROLLBACK=$(./target/release/clevis call /demo/storage-demo remember --payload rollback-secret --as cli --socket "$SOCK")
assert_contains "$REMEMBER_ROLLBACK" 'rollback-secret' "remember value before rollback"
ROLLBACK=$(./target/release/clevis plugin rollback storage-demo --socket "$SOCK")
assert_contains "$ROLLBACK" '"plugin_id":"storage-demo"' "rollback completed"
RECALL=$(./target/release/clevis call /demo/storage-demo recall --payload ignored --as cli --socket "$SOCK")
assert_contains "$RECALL" 'rollback-secret' "rolled-back generation restored in-memory value via automatic initial"

echo "== storage 5: close hook runs before unload =="
DISABLE=$(./target/release/clevis plugin disable storage-demo --socket "$SOCK")
assert_contains "$DISABLE" '"status":"unloaded"' "unload completed"
GET_CLOSED_HEX=$(python3 "$EXT/codec.py" storage-get-req /demo/storage-demo closed)
CALL=$(./target/release/clevis call /common/storage get --hex "$GET_CLOSED_HEX" --as cli --socket "$SOCK")
CLOSED_STORAGE_RESP=$(printf '%s' "$CALL" | python3 "$EXT/codec.py" storage-get-resp)
assert_contains "$CLOSED_STORAGE_RESP" '"found": true' "unload close persisted"
assert_contains "$CLOSED_STORAGE_RESP" 'unload' "unload close reason persisted"

echo "storage verification passed"
