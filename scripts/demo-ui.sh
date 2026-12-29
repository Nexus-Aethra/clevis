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
RUSTDOC="${RUSTDOC:-/home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/rustdoc}"
export RUSTC RUSTDOC

if [ "${CLEVIS_SKIP_BUILD:-0}" != "1" ]; then
  "$CARGO" build --release \
    -p clevis-cli -p clevis-host -p clevis-ui-renderer \
    -p clevis-system-nexusdb -p clevis-ui-bridge -p clevis-ui-demo >/dev/null
fi

UI="$ROOT/.clevis-ui-demo"
rm -rf "$UI"
mkdir -p "$UI/plugins/sys/nexusdb" "$UI/plugins/ui/ui-bridge" "$UI/plugins/ui/ui-demo" "$UI/plugins/ui/render/r-gpui" "$UI/data"

cp plugins/sys/nexusdb/plugin.clevis "$UI/plugins/sys/nexusdb/"
ln -sf "$ROOT/target/release/libclevis_system_nexusdb.so" "$UI/plugins/sys/nexusdb/"
cp plugins/ui/ui-bridge/plugin.clevis "$UI/plugins/ui/ui-bridge/"
ln -sf "$ROOT/target/release/libclevis_ui_bridge.so" "$UI/plugins/ui/ui-bridge/"
cp plugins/ui/ui-demo/plugin.clevis "$UI/plugins/ui/ui-demo/"
ln -sf "$ROOT/target/release/libclevis_ui_demo.so" "$UI/plugins/ui/ui-demo/"
cp plugins/ui/render/r-gpui/plugin.clevis "$UI/plugins/ui/render/r-gpui/"
ln -sf "$ROOT/target/release/libclevis_ui_renderer.so" "$UI/plugins/ui/render/r-gpui/"

export CLEVIS_UI_PLUGIN_DIR="$UI/plugins"
export CLEVIS_UI_DATA_DIR="$UI/data"
export CLEVIS_UI_SOCKET="$UI/control.sock"
SOCK="$CLEVIS_UI_SOCKET"

cat > "$UI/clevis.conf" <<'EOF'
plugin_dir ${CLEVIS_UI_PLUGIN_DIR}
data_dir ${CLEVIS_UI_DATA_DIR}
control_socket ${CLEVIS_UI_SOCKET}
db_shards 1
EOF

./target/release/clevis-host serve --config "$UI/clevis.conf" > "$UI/host.log" 2>&1 &
HOST_PID=$!
cleanup() {
  kill "$HOST_PID" 2>/dev/null || true
  wait "$HOST_PID" 2>/dev/null || true
  rm -rf "$UI"
}
trap cleanup EXIT

for _ in $(seq 1 60); do
  [ -S "$SOCK" ] && break
  sleep 0.1
done
if [ ! -S "$SOCK" ]; then
  cat "$UI/host.log" >&2
  exit 1
fi

./target/release/clevis grant ui-bridge /ui --socket "$SOCK" >/dev/null
./target/release/clevis grant ui-demo /ui/bridge --socket "$SOCK" >/dev/null
./target/release/clevis plugin reload ui-demo --socket "$SOCK" >/dev/null

echo "control socket: $SOCK"
echo "embedded ui-renderer plugin is live; close the window or Ctrl+C to stop"
echo "screenshot: ./target/release/clevis call /ui/render/r-gpui screenshot --socket $SOCK --payload '{\"out\":\"/tmp/clevis-ui.png\"}'"
wait "$HOST_PID"
