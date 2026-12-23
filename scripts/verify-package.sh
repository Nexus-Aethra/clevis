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

cat > "$EXT/entry.json" <<'JSON'
{
  "owner": "cli",
  "id": "package.demo",
  "kind": "launch",
  "title": "Package Demo",
  "description": "Launch the storage demo keys view",
  "icon": "package-demo",
  "target_service": "/demo/storage-demo",
  "target_method": "keys",
  "payload": [0,0,0,0,0,0,0,0],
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
./target/release/clevis grant storage-demo /common/storage --socket "$SOCK" >/dev/null
./target/release/clevis registry register --file "$EXT/entry.json" --socket "$SOCK" >/dev/null
./target/release/clevis grant cli /demo/storage-demo --socket "$SOCK" >/dev/null
LAUNCH=$(./target/release/clevis launch package.demo --socket "$SOCK")
assert_contains "$LAUNCH" '"ok":true' "registry launch"
assert_contains "$LAUNCH" '"target_service":"/demo/storage-demo"' "launch target"

./target/release/clevis registry desktop package.demo --socket "$SOCK" \
  --prefix "$EXT/install space" --out "$EXT/package-demo.desktop" >/dev/null
assert_contains "$(cat "$EXT/package-demo.desktop")" 'Name[zh_CN]=打包演示' "desktop localization"
assert_contains "$(cat "$EXT/package-demo.desktop")" "Exec=\"$EXT/install space/clevis-launch\"" "desktop exec quoting"

echo "== package 2: build DEB, RPM, Windows NSIS and portable artifacts =="
PACKAGE_JSON=$(./target/release/clevis registry package package.demo --format all \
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

dpkg-deb --info "$DEB" >/dev/null
DEB_CONTENTS=$(dpkg-deb --contents "$DEB")
assert_contains "$DEB_CONTENTS" 'clevis-launch' "DEB contains launcher"
dpkg-deb -x "$DEB" "$EXT/deb-root"
[ -x "$EXT/deb-root/opt/clevis/entries/package-demo/clevis-launch" ]
grep -q 'Name\[zh_CN\]=打包演示' "$EXT/deb-root/usr/share/applications/package-demo.desktop"

python3 - "$RPM" <<'PY'
import pathlib
import sys
raw = pathlib.Path(sys.argv[1]).read_bytes()
assert raw[:4] == bytes.fromhex('ed ab ee db'), raw[:4]
print('RPM lead verified')
PY
if command -v 7z >/dev/null 2>&1; then
  mkdir -p "$EXT/rpm-archive"
  7z x -y -o"$EXT/rpm-archive" "$RPM" >/dev/null
  RPM_CONTENTS=$(7z l "$EXT/rpm-archive/"*.cpio*)
  assert_contains "$RPM_CONTENTS" 'clevis-launch' "RPM contains launcher"
  EXE_CONTENTS=$(7z l "$EXE")
  assert_contains "$EXE_CONTENTS" 'clevis-launch.exe' "Windows installer contains launcher"
fi

PORTABLE_CONTENTS=$(tar -tzf "$PORTABLE")
assert_contains "$PORTABLE_CONTENTS" 'install.sh' "portable archive contains installer"
mkdir -p "$EXT/portable"
tar -xzf "$PORTABLE" -C "$EXT/portable"
PORTABLE_DIR="$EXT/portable/clevis-entry-package-demo-0.1.0-portable"
[ -x "$PORTABLE_DIR/install.sh" ]
HOME="$EXT/home" XDG_DATA_HOME="$EXT/home/.local/share" XDG_DESKTOP_DIR="$EXT/home/Desktop" \
  "$PORTABLE_DIR/install.sh" --prefix "$EXT/install space" >/dev/null
[ -x "$EXT/install space/clevis" ]
[ -x "$EXT/install space/clevis-launch" ]
[ -f "$EXT/install space/icon.png" ]
grep -q 'Name\[zh_CN\]=打包演示' "$EXT/home/.local/share/applications/package-demo.desktop"
grep -q 'Name\[zh_CN\]=打包演示' "$EXT/home/Desktop/package-demo.desktop"
PORTABLE_LAUNCH=$("$EXT/install space/clevis-launch")
assert_contains "$PORTABLE_LAUNCH" '"ok":true' "portable installed launcher"

echo "package verification passed"
