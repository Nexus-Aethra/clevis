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

EXT="$ROOT/.clevis-registry"
rm -rf "$EXT"
mkdir -p "$EXT/plugins/sys/nexusdb" "$EXT/plugins/sys/cli-control" \
  "$EXT/plugins/common/storage" "$EXT/plugins/common/registry" \
  "$EXT/plugins/common/clevis-gateway" \
  "$EXT/plugins/example/storage-demo" "$EXT/data" "$EXT/keys"

cp plugins/sys/nexusdb/plugin.clevis "$EXT/plugins/sys/nexusdb/"
ln -sf "$ROOT/target/release/libclevis_system_nexusdb.so" "$EXT/plugins/sys/nexusdb/"
cp plugins/sys/cli-control/plugin.clevis "$EXT/plugins/sys/cli-control/"
ln -sf "$ROOT/target/release/libclevis_cli_control.so" "$EXT/plugins/sys/cli-control/"
cp plugins/common/storage/plugin.clevis "$EXT/plugins/common/storage/"
ln -sf "$ROOT/target/release/libclevis_common_storage.so" "$EXT/plugins/common/storage/"
cp plugins/common/registry/plugin.clevis "$EXT/plugins/common/registry/"
ln -sf "$ROOT/target/release/libclevis_common_registry.so" "$EXT/plugins/common/registry/"
cp plugins/common/clevis-gateway/plugin.clevis "$EXT/plugins/common/clevis-gateway/"
ln -sf "$ROOT/target/release/libclevis_common_gateway.so" "$EXT/plugins/common/clevis-gateway/"
cp plugins/example/storage-demo/plugin.clevis "$EXT/plugins/example/storage-demo/"
cp "$ROOT/target/release/libclevis_plugin_storage_demo.so" "$EXT/libclevis_plugin_storage_demo.so"
ln -sf "$EXT/libclevis_plugin_storage_demo.so" "$EXT/plugins/example/storage-demo/"

KEY="$EXT/demo.key"
./target/release/clevis trust keygen --out "$KEY" >/dev/null
cp "$KEY.pub" "$EXT/keys/demo.pub"
./target/release/clevis trust sign "$EXT/libclevis_plugin_storage_demo.so" --key "$KEY" >/dev/null

cat > "$EXT/clevis.conf" <<'EOF'
plugin_dir ${CLEVIS_REGISTRY_PLUGIN_DIR}
data_dir ${CLEVIS_REGISTRY_DATA_DIR}
control_socket ${CLEVIS_REGISTRY_SOCKET}
db_shards 1
trust_policy strict
trusted_keys ./keys/demo.pub
retire_delay_ms 100
drain_timeout_ms 1000
EOF

export CLEVIS_REGISTRY_PLUGIN_DIR="$EXT/plugins"
export CLEVIS_REGISTRY_DATA_DIR="$EXT/data"
export CLEVIS_REGISTRY_SOCKET="$EXT/control.sock"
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


def enc_bytes(raw):
    return struct.pack("<Q", len(raw)) + raw


def enc_s(value):
    return enc_bytes(value.encode())


def dec_bytes(buf, off):
    n = struct.unpack_from("<Q", buf, off)[0]
    off += 8
    return buf[off:off + n], off + n


def dec_s(buf, off):
    raw, off = dec_bytes(buf, off)
    return raw.decode(), off


def enc_package(name="", version="", vendor="", homepage="", license="", categories=""):
    return b"".join(enc_s(value) for value in [name, version, vendor, homepage, license, categories])


def dec_package(buf, off):
    values = []
    for _ in range(6):
        value, off = dec_s(buf, off)
        values.append(value)
    return dict(zip(["name", "version", "vendor", "homepage", "license", "categories"], values)), off


def enc_entry_args(args):
    owner, ident, kind, title, desc, icon, svc, method, payload, order, enabled = args
    return b"".join([
        enc_s(owner),
        enc_s(ident),
        enc_s(kind),
        enc_s(title),
        enc_s(desc),
        enc_s(icon),
        enc_s(svc),
        enc_s(method),
        enc_bytes(payload.encode()),
        struct.pack("<I", int(order)),
        bytes([1 if enabled == "true" else 0]),
        struct.pack("<Q", 0),
        enc_bytes(b""),
        enc_package(),
        enc_s(""),
    ])


def enc_legacy_entry(args):
    owner, owner_mount, ident, kind, title, desc, icon, svc, method, payload, order, enabled = args
    return b"".join([
        enc_s(owner), enc_s(owner_mount), enc_s(ident), enc_s(kind), enc_s(title),
        enc_s(desc), enc_s(icon), enc_s(svc), enc_s(method), enc_bytes(payload.encode()),
        struct.pack("<I", int(order)), bytes([1 if enabled == "true" else 0]),
    ])


def dec_entry(buf, off=0):
    owner, off = dec_s(buf, off)
    owner_mount, off = dec_s(buf, off)
    ident, off = dec_s(buf, off)
    kind, off = dec_s(buf, off)
    title, off = dec_s(buf, off)
    desc, off = dec_s(buf, off)
    icon, off = dec_s(buf, off)
    svc, off = dec_s(buf, off)
    method, off = dec_s(buf, off)
    payload, off = dec_bytes(buf, off)
    order = struct.unpack_from("<I", buf, off)[0]
    off += 4
    enabled = buf[off] != 0
    off += 1
    localized_count = struct.unpack_from("<Q", buf, off)[0]
    off += 8
    localized = []
    for _ in range(localized_count):
        locale, off = dec_s(buf, off)
        local_title, off = dec_s(buf, off)
        local_desc, off = dec_s(buf, off)
        localized.append({"locale": locale, "title": local_title, "description": local_desc})
    icon_png, off = dec_bytes(buf, off)
    package, off = dec_package(buf, off)
    socket, off = dec_s(buf, off)
    return {
        "owner": owner,
        "owner_mount": owner_mount,
        "id": ident,
        "kind": kind,
        "title": title,
        "description": desc,
        "icon": icon,
        "target_service": svc,
        "target_method": method,
        "payload": payload.decode("utf-8", "replace"),
        "order": order,
        "enabled": enabled,
        "localized": localized,
        "icon_png_bytes": len(icon_png),
        "package": package,
        "socket": socket,
    }, off


def payload_bytes():
    data = json.loads(sys.stdin.read())
    return bytes.fromhex(data["payload_hex"])


def main():
    cmd = sys.argv[1]
    if cmd == "register-req":
        print(enc_entry_args(sys.argv[2:13]).hex())
    elif cmd == "legacy-entry":
        print(enc_legacy_entry(sys.argv[2:14]).hex())
    elif cmd == "storage-put-req":
        print((enc_s(sys.argv[2]) + enc_s(sys.argv[3]) + enc_bytes(bytes.fromhex(sys.argv[4]))).hex())
    elif cmd == "remove-req":
        print((enc_s(sys.argv[2]) + enc_s(sys.argv[3])).hex())
    elif cmd == "list-req":
        print((enc_s(sys.argv[2]) + enc_s(sys.argv[3]) + enc_s(sys.argv[4])).hex())
    elif cmd == "resolve-req":
        print(enc_s(sys.argv[2]).hex())
    elif cmd == "list-resp":
        raw = payload_bytes()
        count = struct.unpack_from("<Q", raw, 0)[0]
        off = 8
        entries = []
        for _ in range(count):
            entry, off = dec_entry(raw, off)
            entries.append(entry)
        print(json.dumps({"entries": entries}, ensure_ascii=False))
    elif cmd == "resolve-resp":
        raw = payload_bytes()
        found = raw[0] != 0
        entry, _ = dec_entry(raw, 1)
        print(json.dumps({"found": found, "entry": entry}, ensure_ascii=False))
    else:
        raise SystemExit(f"unknown command {cmd}")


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

call_registry() {
  local method="$1" hex="$2" caller="${3:-cli}"
  ./target/release/clevis call /common/registry "$method" --hex "$hex" --as "$caller" --socket "$SOCK"
}

echo "== registry 1b: durable v1 entries migrate to v2 =="
LEGACY_HEX=$(python3 "$EXT/codec.py" legacy-entry "cli" "" "legacy.status" "launch" "Legacy Status" "Migrated from v1" "legacy-status" "/demo/storage-demo" "load" "" "5" "true")
PUT_HEX=$(python3 "$EXT/codec.py" storage-put-req "/common/registry" "entry/cli/legacy.status" "$LEGACY_HEX")
./target/release/clevis call /common/storage put --hex "$PUT_HEX" --as cli --socket "$SOCK" >/dev/null
LEGACY_RESOLVE_HEX=$(python3 "$EXT/codec.py" resolve-req "legacy.status")
LEGACY_RESOLVE=$(call_registry resolve "$LEGACY_RESOLVE_HEX" cli | python3 "$EXT/codec.py" resolve-resp)
assert_contains "$LEGACY_RESOLVE" '"found": true' "legacy entry migrated"
assert_contains "$LEGACY_RESOLVE" '"title": "Legacy Status"' "legacy title preserved"
assert_contains "$LEGACY_RESOLVE" '"version": "0.1.0"' "legacy package default applied"

echo "== registry 1: common plugin, trust class and bootstrap grants =="
SNAP=$(./target/release/clevis snapshot --socket "$SOCK")
python3 -c 'import json,sys
d=json.loads(sys.argv[1])
p={x["plugin_id"]:x for x in d["plugins"]}
r=p["registry"]
assert r["path"]=="/common/registry", r["path"]
assert "/common/registry" in r["services"], r["services"]
assert r["trust_class"]=="system", r["trust_class"]
assert p["storage"]["path"]=="/common/storage"
' "$SNAP"

echo "== registry 2: owner namespace write isolation and privileged override =="
DEMO_HEX=$(python3 "$EXT/codec.py" register-req "" "storage-demo.launch" "launch" "Storage Demo" "Open storage demo" "storage-demo" "/demo/storage-demo" "load" "" "10" "true")
expect_fail "ungranted plugin cannot register" ./target/release/clevis call /common/registry register --hex "$DEMO_HEX" --as storage-demo --socket "$SOCK"
assert_contains "$OUT" 'permission denied' "register permission denial"
./target/release/clevis grant storage-demo /common/registry --socket "$SOCK" >/dev/null

CALL=$(call_registry register "$DEMO_HEX" storage-demo)
assert_contains "$CALL" '"ok":true' "own namespace register"
LIST_HEX=$(python3 "$EXT/codec.py" list-req "" "" "")
CALL=$(call_registry list "$LIST_HEX" cli)
LIST_RESP=$(printf '%s' "$CALL" | python3 "$EXT/codec.py" list-resp)
assert_contains "$LIST_RESP" '"id": "storage-demo.launch"' "list contains demo entry"
assert_contains "$LIST_RESP" '"owner": "storage-demo"' "list owner storage-demo"
assert_contains "$LIST_RESP" '"owner_mount": "/demo/storage-demo"' "owner mount captured via caller_mount"

BAD_OWNER_HEX=$(python3 "$EXT/codec.py" register-req "cli" "hijack" "launch" "Hijack" "" "" "/demo/storage-demo" "load" "" "1" "true")
expect_fail "plugin cannot write another namespace" ./target/release/clevis call /common/registry register --hex "$BAD_OWNER_HEX" --as storage-demo --socket "$SOCK"
assert_contains "$OUT" 'cannot modify registry namespace cli' "cross namespace denied"

ADMIN_HEX=$(python3 "$EXT/codec.py" register-req "storage-demo" "admin-added" "view" "Admin Added" "Privileged entry" "" "/common/storage" "list" "" "20" "true")
CALL=$(call_registry register "$ADMIN_HEX" cli)
assert_contains "$CALL" '"ok":true' "privileged owner override register"
LIST_HEX=$(python3 "$EXT/codec.py" list-req "storage-demo" "" "")
LIST_RESP=$(call_registry list "$LIST_HEX" cli | python3 "$EXT/codec.py" list-resp)
assert_contains "$LIST_RESP" '"id": "admin-added"' "privileged entry listed in target namespace"
assert_contains "$LIST_RESP" '"owner": "storage-demo"' "privileged entry owner"

REMOVE_HEX=$(python3 "$EXT/codec.py" remove-req "storage-demo" "admin-added")
CALL=$(call_registry remove "$REMOVE_HEX" cli)
assert_contains "$CALL" '"ok":true' "privileged remove another namespace"
echo "== registry 3: localized launch resolve, conflict and cross-owner remove denial =="
cat > "$EXT/status.json" <<'JSON'
{
  "owner": "cli",
  "id": "system.status",
  "kind": "launch",
  "title": "System Status",
  "description": "Show system status",
  "icon": "system-status",
  "target_service": "/ui/render/r-gpui",
  "target_method": "info",
  "payload": [],
  "order": 1,
  "enabled": true,
  "localized": [
    {"locale": "zh-CN", "title": "系统状态", "description": "查看系统状态"},
    {"locale": "en-US", "title": "System Status", "description": "Show system status"}
  ],
  "icon_png": [],
  "package": {
    "name": "clevis-entry-system-status",
    "version": "0.1.0",
    "vendor": "Clevis",
    "homepage": "",
    "license": "LicenseRef-Proprietary",
    "categories": "Utility;"
  },
  "socket": ""
}
JSON
./target/release/clevis registry register --file "$EXT/status.json" --socket "$SOCK" >/dev/null
RESOLVE_HEX=$(python3 "$EXT/codec.py" resolve-req "system.status")
RESOLVE_RESP=$(call_registry resolve "$RESOLVE_HEX" cli | python3 "$EXT/codec.py" resolve-resp)
assert_contains "$RESOLVE_RESP" '"found": true' "resolve found"
assert_contains "$RESOLVE_RESP" '"owner": "cli"' "resolve owner"
assert_contains "$RESOLVE_RESP" '系统状态' "resolve localized title utf-8"
assert_contains "$RESOLVE_RESP" '"target_service": "/ui/render/r-gpui"' "resolve target service"
assert_contains "$RESOLVE_RESP" '"name": "clevis-entry-system-status"' "resolve package metadata"

DUP_HEX=$(python3 "$EXT/codec.py" register-req "" "system.status" "launch" "Duplicate" "" "" "/demo/storage-demo" "load" "" "1" "true")
expect_fail "global launch id conflict" ./target/release/clevis call /common/registry register --hex "$DUP_HEX" --as storage-demo --socket "$SOCK"
assert_contains "$OUT" 'already registered' "launch conflict message"

REMOVE_CLI_HEX=$(python3 "$EXT/codec.py" remove-req "cli" "system.status")
expect_fail "plugin cannot remove another owner entry" ./target/release/clevis call /common/registry remove --hex "$REMOVE_CLI_HEX" --as storage-demo --socket "$SOCK"
assert_contains "$OUT" 'cannot remove entries owned by cli' "cross owner remove denied"

echo "== registry 4: localized entries persist across host restart =="
kill "$HOST_PID"
wait "$HOST_PID" 2>/dev/null || true
trap - EXIT
rm -f "$SOCK"
./target/release/clevis-host serve --config "$EXT/clevis.conf" > "$EXT/host2.log" 2>&1 &
HOST_PID=$!
trap 'kill "$HOST_PID" 2>/dev/null || true' EXIT
for _ in $(seq 1 80); do
  [ -S "$SOCK" ] && break
  sleep 0.1
done
[ -S "$SOCK" ]
RESOLVE_RESP=$(call_registry resolve "$RESOLVE_HEX" cli | python3 "$EXT/codec.py" resolve-resp)
assert_contains "$RESOLVE_RESP" '"found": true' "resolve after restart"
assert_contains "$RESOLVE_RESP" '"id": "system.status"' "persisted id after restart"
LIST_RESP=$(call_registry list "$LIST_HEX" cli | python3 "$EXT/codec.py" list-resp)
assert_contains "$LIST_RESP" '"id": "storage-demo.launch"' "persisted demo entry after restart"

echo "== registry 5: legacy/v2 entries stay compatible with autostart control =="
./target/release/clevis autostart list --socket "$SOCK" >/dev/null
ENABLE_OUT=$(./target/release/clevis autostart enable legacy.status --socket "$SOCK")
assert_contains "$ENABLE_OUT" '"id": "legacy.status"' "autostart enable migrated legacy entry"
[ -f "$EXT/data/autostart/legacy.status.json" ]
AUTOSTART_LIST=$(./target/release/clevis autostart list --socket "$SOCK")
assert_contains "$AUTOSTART_LIST" '"entry_id": "legacy.status"' "autostart list migrated legacy entry"
RESOLVE_RESP=$(call_registry resolve "$LEGACY_RESOLVE_HEX" cli | python3 "$EXT/codec.py" resolve-resp)
assert_contains "$RESOLVE_RESP" '"found": true' "legacy entry still resolvable after autostart registration"
assert_contains "$RESOLVE_RESP" '"id": "legacy.status"' "legacy entry id preserved with autostart"
DISABLE_OUT=$(./target/release/clevis autostart disable legacy.status --socket "$SOCK")
assert_contains "$DISABLE_OUT" '"removed": true' "autostart disable legacy entry"
[ ! -f "$EXT/data/autostart/legacy.status.json" ]

echo "registry verification passed"
