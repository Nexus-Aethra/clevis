#!/usr/bin/env bash
# LEGACY: exercises removed HostSystem control flows; not yet migrated to Kernel-only serve (not run by CI/release).
# End-to-end verification for persisted launch autostart:
# register launch entries -> enable autostart -> restart host (triggers target via
# authenticated cli chain and audits) -> restart again (triggers again) ->
# disabled entry is skipped without blocking later entries -> removing the
# autostart record stops triggering. Also checks the autostart control API.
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

EXT="$ROOT/.clevis-autostart"
rm -rf "$EXT"
mkdir -p "$EXT/plugins/sys/nexusdb" "$EXT/plugins/sys/cli-control" \
  "$EXT/plugins/common/storage" "$EXT/plugins/common/registry" \
  "$EXT/plugins/example/storage-demo" "$EXT/data" "$EXT/keys" "$EXT/entries"

cp plugins/sys/nexusdb/plugin.clevis "$EXT/plugins/sys/nexusdb/"
ln -sf "$ROOT/target/release/libclevis_system_nexusdb.so" "$EXT/plugins/sys/nexusdb/"
cp plugins/sys/cli-control/plugin.clevis "$EXT/plugins/sys/cli-control/"
ln -sf "$ROOT/target/release/libclevis_cli_control.so" "$EXT/plugins/sys/cli-control/"
cp plugins/common/storage/plugin.clevis "$EXT/plugins/common/storage/"
ln -sf "$ROOT/target/release/libclevis_common_storage.so" "$EXT/plugins/common/storage/"
cp plugins/common/registry/plugin.clevis "$EXT/plugins/common/registry/"
ln -sf "$ROOT/target/release/libclevis_common_registry.so" "$EXT/plugins/common/registry/"
cp plugins/example/storage-demo/plugin.clevis "$EXT/plugins/example/storage-demo/"
ln -sf "$ROOT/target/release/libclevis_plugin_storage_demo.so" "$EXT/plugins/example/storage-demo/"

SOCK="$EXT/control.sock"
cat > "$EXT/clevis.conf" <<EOF
plugin_dir $EXT/plugins
data_dir $EXT/data
control_socket $SOCK
autostart_dir $EXT/autostart
db_shards 1
trust_policy permissive
trusted_keys $EXT/keys
retire_delay_ms 100
drain_timeout_ms 1000
EOF

CLI="$ROOT/target/release/clevis"
HOST="$ROOT/target/release/clevis-host"
HOST_PID=""

stop_host() {
  if [ -n "${HOST_PID:-}" ]; then
    # NexusDB's default periodic WAL mode fsyncs about once per second; let the
    # last startup audit/side-effect writes reach disk before SIGTERM (the host
    # has no graceful shutdown hook).
    sleep 1.5
    kill "$HOST_PID" 2>/dev/null || true
    wait "$HOST_PID" 2>/dev/null || true
    HOST_PID=""
  fi
  rm -f "$SOCK" "$SOCK.token"
}

start_host() {
  local log="$1"
  rm -f "$SOCK" "$SOCK.token"
  "$HOST" serve --config "$EXT/clevis.conf" > "$log" 2>&1 &
  HOST_PID=$!
  for _ in $(seq 1 150); do
    if [ -S "$SOCK" ]; then
      return 0
    fi
    if ! kill -0 "$HOST_PID" 2>/dev/null; then
      echo "host exited during startup; log:" >&2
      cat "$log" >&2
      exit 1
    fi
    sleep 0.1
  done
  echo "host did not open $SOCK; log:" >&2
  cat "$log" >&2
  exit 1
}
trap stop_host EXIT

audit_counts() {
  "$CLI" audit --action autostart --limit 500 --socket "$SOCK" | python3 -c '
import json, sys
data = json.load(sys.stdin)
counts = {}
for event in data.get("events", []):
    if event.get("actor") != "host":
        continue
    key = (event.get("target", ""), event.get("outcome", ""))
    counts[key] = counts.get(key, 0) + 1
print(json.dumps({" ".join(k) if False else "__".join(k): v for k, v in counts.items()}, sort_keys=True))
'
}

count_for() {
  local json="$1" target="$2" outcome="$3"
  python3 -c 'import json,sys; d=json.loads(sys.argv[1]); print(d.get(sys.argv[2]+"__"+sys.argv[3], 0))' "$json" "$target" "$outcome"
}

wait_for_audit_count() {
  local target="$1" outcome="$2" expected="$3"
  local counts value
  for _ in $(seq 1 60); do
    counts="$(audit_counts)"
    value="$(count_for "$counts" "$target" "$outcome")"
    if [ "$value" -ge "$expected" ]; then
      return 0
    fi
    sleep 0.1
  done
  echo "expected audit count $target/$outcome >= $expected, got $counts" >&2
  exit 1
}

read_storage_value() {
  local key="$1"
  local get_hex
  get_hex="$(python3 -c 'import struct,sys
def enc(s):
    b=s.encode()
    return struct.pack("<Q", len(b))+b
print((enc("/demo/storage-demo")+enc(sys.argv[1])).hex())' "$key")"
  "$CLI" call /common/storage get --hex "$get_hex" --socket "$SOCK" | python3 -c '
import json, struct, sys
outer = json.loads(sys.stdin.read())
assert outer.get("ok") is True, outer
raw = bytes.fromhex(outer["payload_hex"])
found = raw[0] != 0
length = struct.unpack_from("<Q", raw, 1)[0]
value = raw[9:9+length].decode("utf-8", "replace")
print(json.dumps({"found": found, "value": value}))
'
}

assert_contains() {
  local haystack="$1" needle="$2" label="$3"
  if [[ "$haystack" != *"$needle"* ]]; then
    echo "ASSERT FAILED ($label): missing '$needle' in: $haystack" >&2
    exit 1
  fi
}

echo "== autostart 1: start host, register entries and enable autostart =="
start_host "$EXT/host1.log"
"$CLI" grant storage-demo /common/storage --socket "$SOCK" >/dev/null

python3 - "$EXT/entries" <<'PY'
import json
import pathlib
import struct
import sys

root = pathlib.Path(sys.argv[1])


def enc_str(value):
    raw = value.encode()
    return struct.pack("<Q", len(raw)) + raw


base = {
    "owner": "cli",
    "icon_png": [],
    "socket": "",
}

entries = {
    "zzz.ok": {
        **base,
        "id": "zzz.ok",
        "kind": "launch",
        "title": "Autostart Probe",
        "description": "Records a storage value whenever the host starts",
        "icon": "autostart-probe",
        "target_service": "/common/initial/storage-demo",
        "target_method": "bootstrap",
        "payload": list(b"autostart-triggered"),
        "order": 30,
        "enabled": True,
        "localized": [
            {"locale": "zh-CN", "title": "自动启动探针", "description": "宿主每次启动时写入一条存储记录"},
            {"locale": "en-US", "title": "Autostart Probe", "description": "Records a storage value whenever the host starts"},
        ],
        "package": {
            "name": "clevis-entry-autostart-probe",
            "version": "0.1.0",
            "vendor": "Clevis",
            "homepage": "",
            "license": "LicenseRef-Proprietary",
            "categories": "Utility;",
        },
    },
    "aaa.fail": {
        **base,
        "id": "aaa.fail",
        "kind": "launch",
        "title": "Broken Target",
        "description": "Target service does not exist; must not block later entries",
        "icon": "broken",
        "target_service": "/missing/service",
        "target_method": "run",
        "payload": [],
        "order": 10,
        "enabled": True,
        "localized": [],
        "package": {
            "name": "clevis-entry-aaa-fail",
            "version": "0.1.0",
            "vendor": "Clevis",
            "homepage": "",
            "license": "LicenseRef-Proprietary",
            "categories": "Utility;",
        },
    },
    "mmm.disabled": {
        **base,
        "id": "mmm.disabled",
        "kind": "launch",
        "title": "Disabled Probe",
        "description": "Registered as autostart but disabled in registry",
        "icon": "disabled",
        "target_service": "/common/initial/storage-demo",
        "target_method": "bootstrap",
        "payload": list(b"disabled-probe"),
        "order": 20,
        "enabled": False,
        "localized": [],
        "package": {
            "name": "clevis-entry-mmm-disabled",
            "version": "0.1.0",
            "vendor": "Clevis",
            "homepage": "",
            "license": "LicenseRef-Proprietary",
            "categories": "Utility;",
        },
    },
}
for name, entry in entries.items():
    (root / f"{name}.json").write_text(json.dumps(entry, ensure_ascii=False, indent=2), encoding="utf-8")
PY

for entry in aaa.fail mmm.disabled zzz.ok; do
  "$CLI" registry register --file "$EXT/entries/$entry.json" --socket "$SOCK" >/dev/null
done
for entry in aaa.fail mmm.disabled zzz.ok; do
  "$CLI" autostart enable "$entry" --socket "$SOCK" >/dev/null
done

AUTOSTART_LIST=$("$CLI" autostart list --socket "$SOCK")
python3 - "$AUTOSTART_LIST" "$EXT/autostart" <<'PY'
import json
import pathlib
import sys

data = json.loads(sys.argv[1])
directory = pathlib.Path(sys.argv[2]).resolve()
assert pathlib.Path(data["directory"]).resolve() == directory, data
ids = [item["entry_id"] for item in data["entries"]]
assert ids == ["aaa.fail", "mmm.disabled", "zzz.ok"], ids
for item in data["entries"]:
    assert item["version"] == 1
    assert item["owner"] == "cli"
    assert item["package"] != "" and item["package_version"] == "0.1.0"
    assert item["source"] == "control"
print("autostart list verified")
PY
[ -f "$EXT/autostart/zzz.ok.json" ]
[ "$(stat -c %a "$EXT/autostart")" = "700" ]
[ "$(stat -c %a "$EXT/autostart/zzz.ok.json")" = "600" ]

echo "== autostart 2: first host restart triggers enabled target, skips disabled, survives failure =="
stop_host
start_host "$EXT/host2.log"
assert_contains "$(cat "$EXT/host2.log")" "autostart: entry zzz.ok: ok (/common/initial/storage-demo bootstrap)" "host2 success log"
assert_contains "$(cat "$EXT/host2.log")" "autostart: entry aaa.fail failed:" "host2 failure log"
assert_contains "$(cat "$EXT/host2.log")" "autostart: entry mmm.disabled skipped: disabled" "host2 disabled log"
wait_for_audit_count zzz.ok ok 1
wait_for_audit_count aaa.fail denied 1
wait_for_audit_count mmm.disabled skipped 1
STORAGE_ONE="$(read_storage_value initialized)"
assert_contains "$STORAGE_ONE" '"found": true' "storage probe found"
assert_contains "$STORAGE_ONE" 'autostart-triggered' "storage probe value"

AUDIT_ONE=$(audit_counts)
COUNT_OK="$(count_for "$AUDIT_ONE" zzz.ok ok)"
COUNT_FAIL="$(count_for "$AUDIT_ONE" aaa.fail denied)"
COUNT_SKIP="$(count_for "$AUDIT_ONE" mmm.disabled skipped)"
[ "$COUNT_OK" = "1" ]
[ "$COUNT_FAIL" = "1" ]
[ "$COUNT_SKIP" = "1" ]

echo "== autostart 3: second host restart triggers again (once per host cycle) =="
stop_host
start_host "$EXT/host3.log"
wait_for_audit_count zzz.ok ok 2
AUDIT_TWO=$(audit_counts)
COUNT_OK_TWO="$(count_for "$AUDIT_TWO" zzz.ok ok)"
[ "$COUNT_OK_TWO" = "2" ]
assert_contains "$(cat "$EXT/host3.log")" "autostart: entry zzz.ok: ok (/common/initial/storage-demo bootstrap)" "host3 success log"

echo "== autostart 4: disabling the registry entry skips it without blocking others =="
python3 - "$EXT/entries/zzz.ok.json" <<'PY'
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
data = json.loads(path.read_text(encoding="utf-8"))
data["enabled"] = False
path.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
PY
"$CLI" registry register --file "$EXT/entries/zzz.ok.json" --socket "$SOCK" >/dev/null
stop_host
start_host "$EXT/host4.log"
wait_for_audit_count zzz.ok skipped 1
AUDIT_THREE=$(audit_counts)
COUNT_OK_THREE="$(count_for "$AUDIT_THREE" zzz.ok ok)"
COUNT_SKIP_THREE="$(count_for "$AUDIT_THREE" zzz.ok skipped)"
[ "$COUNT_OK_THREE" = "2" ]
[ "$COUNT_SKIP_THREE" = "1" ]
assert_contains "$(cat "$EXT/host4.log")" "autostart: entry zzz.ok skipped: disabled" "host4 disabled log"
assert_contains "$(cat "$EXT/host4.log")" "autostart: entry aaa.fail failed:" "host4 still processes later entries"
assert_contains "$(cat "$EXT/host4.log")" "autostart: entry mmm.disabled skipped: disabled" "host4 mmm skipped"

echo "== autostart 5: removing autostart registration stops triggering =="
python3 - "$EXT/entries/zzz.ok.json" <<'PY'
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
data = json.loads(path.read_text(encoding="utf-8"))
data["enabled"] = True
path.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
PY
"$CLI" registry register --file "$EXT/entries/zzz.ok.json" --socket "$SOCK" >/dev/null
DISABLED_OUT=$("$CLI" autostart disable zzz.ok --socket "$SOCK")
assert_contains "$DISABLED_OUT" '"removed": true' "autostart disable removed"
[ ! -f "$EXT/autostart/zzz.ok.json" ]
AUTOSTART_LIST=$("$CLI" autostart list --socket "$SOCK")
assert_contains "$AUTOSTART_LIST" '"entry_id": "aaa.fail"' "autostart list keeps aaa.fail"
python3 - "$AUTOSTART_LIST" <<'PY'
import json
import sys
data = json.loads(sys.argv[1])
assert [item["entry_id"] for item in data["entries"]] == ["aaa.fail", "mmm.disabled"], data
PY
stop_host
start_host "$EXT/host5.log"
sleep 0.3
AUDIT_FOUR=$(audit_counts)
COUNT_OK_FOUR="$(count_for "$AUDIT_FOUR" zzz.ok ok)"
COUNT_SKIP_FOUR="$(count_for "$AUDIT_FOUR" zzz.ok skipped)"
[ "$COUNT_OK_FOUR" = "2" ]
[ "$COUNT_SKIP_FOUR" = "1" ]
if grep -q "autostart: entry zzz.ok" "$EXT/host5.log"; then
  echo "zzz.ok should not be processed after removing autostart registration" >&2
  cat "$EXT/host5.log" >&2
  exit 1
fi

echo "== autostart 6: manual clevis launch still uses the same controlled chain =="
LAUNCH=$("$CLI" launch zzz.ok --socket "$SOCK")
assert_contains "$LAUNCH" '"ok":true' "manual launch"
"$CLI" audit --action launch --limit 20 --socket "$SOCK" | python3 -c '
import json, sys
data = json.load(sys.stdin)
events = [e for e in data.get("events", []) if e.get("target") == "zzz.ok" and e.get("outcome") == "ok"]
assert events, data
print("manual launch audit verified")
'

echo "autostart verification passed"
