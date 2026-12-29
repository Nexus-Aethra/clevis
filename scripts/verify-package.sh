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

EXT="$ROOT/.clevis-package"
rm -rf "$EXT"
mkdir -p "$EXT/plugins/sys/nexusdb" "$EXT/plugins/sys/cli-control" \
  "$EXT/plugins/common/storage" "$EXT/plugins/common/registry" \
  "$EXT/plugins/common/clevis-gateway" \
  "$EXT/plugins/example/storage-demo" "$EXT/data" "$EXT/keys" \
  "$EXT/home" "$EXT/dist"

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
ln -sf "$ROOT/target/release/libclevis_plugin_storage_demo.so" "$EXT/plugins/example/storage-demo/"

SOCK="$EXT/control.sock"
cat > "$EXT/clevis.conf" <<EOF
plugin_dir $EXT/plugins
data_dir $EXT/data
control_socket $SOCK
trust_policy permissive
trusted_keys $EXT/keys
EOF

assert_contains() {
  local haystack="$1" needle="$2" label="$3"
  if [[ "$haystack" != *"$needle"* ]]; then
    echo "ASSERT FAILED ($label): missing '$needle' in: $haystack" >&2
    exit 1
  fi
}

CLI="$ROOT/target/release/clevis"
HOST="$ROOT/target/release/clevis-host"
HOST_PID=""
stop_host() {
  if [ -n "${HOST_PID:-}" ]; then
    # NexusDB's periodic WAL fsync is about once per second; let recent
    # grants/audits/autostart records reach disk before SIGTERM.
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
  for _ in $(seq 1 100); do
    [ -S "$SOCK" ] && return 0
    if ! kill -0 "$HOST_PID" 2>/dev/null; then
      echo "host exited during startup; log:" >&2
      cat "$log" >&2
      exit 1
    fi
    sleep 0.1
  done
  if [ ! -S "$SOCK" ]; then
    echo "host did not open $SOCK" >&2
    cat "$log" >&2
    exit 1
  fi
}
trap stop_host EXIT

start_host "$EXT/host.log"

cat > "$EXT/entry.json" <<'JSON'
{
  "owner": "cli",
  "id": "package.demo",
  "kind": "launch",
  "title": "Package Demo",
  "description": "Launch the storage demo keys view",
  "icon": "package-demo",
  "target_service": "/common/initial/storage-demo",
  "target_method": "bootstrap",
  "payload": [112,97,99,107,97,103,101,45,97,117,116,111,115,116,97,114,116],
  "order": 10,
  "enabled": true,
  "localized": [
    {"locale": "zh-CN", "title": "打包演示", "description": "打开存储演示键列表"},
    {"locale": "en-US", "title": "Package Demo", "description": "Launch the storage demo keys view"}
  ],
  "icon_png": [],
  "package": {
    "name": "clevis-entry-package-demo",
    "version": "0.1.0",
    "vendor": "Clevis",
    "homepage": "https://github.com/Nexus-Aethra/clevis",
    "license": "LicenseRef-Proprietary",
    "categories": "Utility;"
  },
  "socket": ""
}
JSON

echo "== package 1: register localized launch entry =="
"$CLI" grant storage-demo /common/storage --socket "$SOCK" >/dev/null
"$CLI" registry register --file "$EXT/entry.json" --socket "$SOCK" >/dev/null
LAUNCH=$("$CLI" launch package.demo --socket "$SOCK")
assert_contains "$LAUNCH" '"ok":true' "registry launch"
assert_contains "$LAUNCH" '"target_service":"/common/initial/storage-demo"' "launch target"

"$CLI" registry desktop package.demo --socket "$SOCK" \
  --prefix "$EXT/install space" --out "$EXT/package-demo.desktop" >/dev/null
assert_contains "$(cat "$EXT/package-demo.desktop")" 'Name[zh_CN]=打包演示' "desktop localization"
assert_contains "$(cat "$EXT/package-demo.desktop")" "Exec=\"$EXT/install space/clevis-launch\"" "desktop exec quoting"

echo "== package 2: build DEB, RPM, Windows NSIS and portable artifacts =="
PACKAGE_JSON=$("$CLI" registry package package.demo --format all \
  --out "$EXT/dist" --socket "$SOCK")
printf '%s\n' "$PACKAGE_JSON"
python3 - "$EXT/dist" "$PACKAGE_JSON" <<'PY'
import json
import pathlib
import sys
root = pathlib.Path(sys.argv[1])
packages = json.loads(sys.argv[2])
assert {item['format'] for item in packages} == {'deb', 'rpm', 'windows', 'portable'}, packages
for item in packages:
    path = pathlib.Path(item['path'])
    assert path.is_file() and path.stat().st_size > 0, path
    assert len(item['sha256']) == 64, item
print('package manifest verified')
PY

DEB="$EXT/dist/clevis-entry-package-demo_0.1.0_amd64.deb"
RPM="$EXT/dist/clevis-entry-package-demo-0.1.0-1.x86_64.rpm"
EXE="$EXT/dist/clevis-entry-package-demo-0.1.0-setup.exe"
PORTABLE="$EXT/dist/clevis-entry-package-demo-0.1.0-portable.tar.gz"
[ -f "$DEB" ] && [ -f "$RPM" ] && [ -f "$EXE" ] && [ -f "$PORTABLE" ]

echo "== package 2b: DEB autostart install/uninstall scripts and payload =="
dpkg-deb --info "$DEB" >/dev/null
DEB_CONTENTS=$(dpkg-deb --contents "$DEB")
assert_contains "$DEB_CONTENTS" 'clevis-launch' "DEB contains launcher"
assert_contains "$DEB_CONTENTS" 'autostart.json' "DEB contains autostart payload"
dpkg-deb -x "$DEB" "$EXT/deb-root"
[ -x "$EXT/deb-root/opt/clevis/entries/package-demo/clevis-launch" ]
grep -q 'Name\[zh_CN\]=打包演示' "$EXT/deb-root/usr/share/applications/package-demo.desktop"
python3 - "$EXT/deb-root/opt/clevis/entries/package-demo/autostart.json" <<'PY'
import json
import pathlib
import sys
record = json.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))
assert record["version"] == 1, record
assert record["entry_id"] == "package.demo", record
assert record["owner"] == "cli", record
assert record["source"] == "deb-installer", record
assert record["package"] == "clevis-entry-package-demo", record
assert record["package_version"] == "0.1.0", record
print("DEB autostart payload verified")
PY
dpkg-deb -e "$DEB" "$EXT/deb-control"
[ -x "$EXT/deb-control/postinst" ]
[ -x "$EXT/deb-control/prerm" ]
POSTINST=$(cat "$EXT/deb-control/postinst")
PRERM=$(cat "$EXT/deb-control/prerm")
assert_contains "$POSTINST" "AUTOSTART_DIR=$EXT/data/autostart" "DEB postinst autostart dir"
assert_contains "$POSTINST" "package.demo.json" "DEB postinst record file"
assert_contains "$POSTINST" 'configure)' "DEB postinst configure hook"
assert_contains "$POSTINST" 'chmod 600' "DEB postinst permissions"
assert_contains "$POSTINST" '/opt/clevis/entries/package-demo/autostart.json' "DEB postinst source"
assert_contains "$PRERM" 'remove|deconfigure)' "DEB prerm hook"
assert_contains "$PRERM" 'rm -f "$AUTOSTART_FILE"' "DEB prerm cleanup"
assert_contains "$PRERM" "package.demo.json" "DEB prerm record file"
if [[ "$PRERM" == *"rm -rf"* || "$POSTINST" == *"rm -rf"* ]]; then
  echo "DEB scripts must not use rm -rf" >&2
  exit 1
fi

echo "== package 2c: RPM autostart payload and scriptlets =="
python3 - "$RPM" <<'PY'
import pathlib
import sys
raw = pathlib.Path(sys.argv[1]).read_bytes()
assert raw[:4] == bytes.fromhex('ed ab ee db'), raw[:4]
assert b'autostart.json' in raw, "RPM payload metadata missing autostart.json"
assert b'AUTOSTART_DIR' in raw, "RPM header scriptlets missing autostart registration"
assert b'package.demo.json' in raw, "RPM header scriptlets missing record path"
print('RPM lead and scriptlet markers verified')
PY
if command -v 7z >/dev/null 2>&1; then
  mkdir -p "$EXT/rpm-archive"
  7z x -y -o"$EXT/rpm-archive" "$RPM" >/dev/null
  RPM_CONTENTS=$(7z l "$EXT/rpm-archive/"*.cpio*)
  assert_contains "$RPM_CONTENTS" 'clevis-launch' "RPM contains launcher"
  assert_contains "$RPM_CONTENTS" 'autostart.json' "RPM contains autostart payload"
fi

echo "== package 2d: Windows NSIS autostart payload =="
if command -v 7z >/dev/null 2>&1; then
  EXE_CONTENTS=$(7z l "$EXE")
  assert_contains "$EXE_CONTENTS" 'clevis-launch.exe' "Windows installer contains launcher"
  assert_contains "$EXE_CONTENTS" 'autostart.json' "Windows installer contains autostart payload"
  mkdir -p "$EXT/nsis-archive"
  7z x -y -o"$EXT/nsis-archive" "$EXE" >/dev/null || true
  if [ -f "$EXT/nsis-archive/autostart.json" ]; then
    python3 - "$EXT/nsis-archive/autostart.json" <<'PY'
import json
import pathlib
import sys
record = json.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))
assert record["entry_id"] == "package.demo", record
assert record["source"] == "windows-installer", record
print("Windows autostart payload verified")
PY
  fi
fi

echo "== package 3: portable install registers autostart, host restart triggers it =="
PORTABLE_CONTENTS=$(tar -tzf "$PORTABLE")
assert_contains "$PORTABLE_CONTENTS" 'install.sh' "portable archive contains installer"
assert_contains "$PORTABLE_CONTENTS" 'uninstall.sh' "portable archive contains uninstaller"
assert_contains "$PORTABLE_CONTENTS" 'autostart.json' "portable archive contains autostart payload"
mkdir -p "$EXT/portable"
tar -xzf "$PORTABLE" -C "$EXT/portable"
PORTABLE_DIR="$EXT/portable/clevis-entry-package-demo-0.1.0-portable"
[ -x "$PORTABLE_DIR/install.sh" ]
[ -x "$PORTABLE_DIR/uninstall.sh" ]
assert_contains "$(cat "$PORTABLE_DIR/install.sh")" 'AUTOSTART_DIR=' "portable installer autostart"
assert_contains "$(cat "$PORTABLE_DIR/install.sh")" '--no-autostart' "portable installer opt-out"
assert_contains "$(cat "$PORTABLE_DIR/uninstall.sh")" 'rm -f "$AUTOSTART_DIR/$AUTOSTART_ID.json"' "portable uninstaller cleanup"
INSTALL_OUT=$(HOME="$EXT/home" XDG_DATA_HOME="$EXT/home/.local/share" XDG_DESKTOP_DIR="$EXT/home/Desktop" \
  "$PORTABLE_DIR/install.sh" --prefix "$EXT/install space")
assert_contains "$INSTALL_OUT" 'Autostart registered:' "portable autostart output"
[ -x "$EXT/install space/clevis" ]
[ -x "$EXT/install space/clevis-launch" ]
[ -f "$EXT/install space/icon.png" ]
[ -f "$EXT/install space/autostart.json" ]
grep -q 'Name\[zh_CN\]=打包演示' "$EXT/home/.local/share/applications/package-demo.desktop"
grep -q 'Name\[zh_CN\]=打包演示' "$EXT/home/Desktop/package-demo.desktop"
AUTOSTART_RECORD="$EXT/data/autostart/package.demo.json"
[ -f "$AUTOSTART_RECORD" ]
[ "$(stat -c %a "$AUTOSTART_RECORD")" = "600" ]
python3 - "$AUTOSTART_RECORD" <<'PY'
import json
import pathlib
import sys
record = json.loads(pathlib.Path(sys.argv[1]).read_text(encoding="utf-8"))
assert record["version"] == 1, record
assert record["entry_id"] == "package.demo", record
assert record["owner"] == "cli", record
assert record["source"] == "portable-installer", record
assert record["package"] == "clevis-entry-package-demo", record
print("portable autostart registration verified")
PY
PORTABLE_LAUNCH=$("$EXT/install space/clevis-launch")
assert_contains "$PORTABLE_LAUNCH" '"ok":true' "portable installed launcher"

stop_host
start_host "$EXT/host-autostart.log"
assert_contains "$(cat "$EXT/host-autostart.log")" 'autostart: entry package.demo: ok (/common/initial/storage-demo bootstrap)' "portable host restart autostart"
"$CLI" audit --action autostart --limit 50 --socket "$SOCK" | python3 -c '
import json, sys
data = json.load(sys.stdin)
events = [e for e in data.get("events", []) if e.get("actor") == "host" and e.get("target") == "package.demo" and e.get("outcome") == "ok"]
assert len(events) == 1, data
print("portable install host autostart audit verified")
'

echo "== package 4: portable uninstall removes autostart record and stops triggering =="
UNINSTALL_OUT=$(HOME="$EXT/home" XDG_DATA_HOME="$EXT/home/.local/share" XDG_DESKTOP_DIR="$EXT/home/Desktop" \
  "$PORTABLE_DIR/uninstall.sh" --prefix "$EXT/install space")
assert_contains "$UNINSTALL_OUT" 'Uninstalled from:' "portable uninstall output"
[ ! -f "$AUTOSTART_RECORD" ]
[ ! -e "$EXT/install space/clevis" ]
[ ! -e "$EXT/install space/clevis-launch" ]
[ ! -e "$EXT/install space/autostart.json" ]
[ ! -e "$EXT/home/.local/share/applications/package-demo.desktop" ]
[ ! -e "$EXT/home/Desktop/package-demo.desktop" ]
stop_host
start_host "$EXT/host-after-uninstall.log"
sleep 0.2
"$CLI" audit --action autostart --limit 50 --socket "$SOCK" | python3 -c '
import json, sys
data = json.load(sys.stdin)
events = [e for e in data.get("events", []) if e.get("actor") == "host" and e.get("target") == "package.demo" and e.get("outcome") == "ok"]
assert len(events) == 1, data
print("uninstall stopped autostart triggering")
'
if grep -q 'autostart: entry package.demo' "$EXT/host-after-uninstall.log"; then
  echo "package.demo autostart must not run after portable uninstall" >&2
  cat "$EXT/host-after-uninstall.log" >&2
  exit 1
fi

echo "package verification passed"
