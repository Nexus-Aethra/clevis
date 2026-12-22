use super::*;

pub(crate) fn build(
    prepared: &PreparedEntry,
    options: &PackageBuildOptions,
) -> Result<BuiltPackage, String> {
    require_command("tar")?;
    let stage = options.out_dir.join(format!(
        ".clevis-portable-{}-{}",
        prepared.slug,
        std::process::id()
    ));
    if stage.exists() {
        fs::remove_dir_all(&stage)
            .map_err(|error| format!("clean {}: {error}", stage.display()))?;
    }
    let result = (|| {
        let package_dir_name = format!("{}-{}-portable", prepared.package_name, prepared.version);
        let package_dir = stage.join(&package_dir_name);
        write_file(
            package_dir.join("clevis"),
            &fs::read(&options.clevis_binary)
                .map_err(|error| format!("read clevis binary: {error}"))?,
            true,
        )?;
        write_file(
            package_dir.join("clevis-launch"),
            launcher_script(&prepared.entry.id, &prepared.socket).as_bytes(),
            true,
        )?;
        write_file(package_dir.join("icon.png"), &prepared.icon_png, false)?;
        write_file(
            package_dir.join("entry.json"),
            &desktop::entry_json(&prepared.entry)?,
            false,
        )?;
        write_file(
            package_dir.join("desktop-entry.in"),
            desktop_entry("@PREFIX@", prepared).as_bytes(),
            false,
        )?;
        write_file(
            package_dir.join("install.sh"),
            install_script(prepared).as_bytes(),
            true,
        )?;
        write_file(
            package_dir.join("README.txt"),
            readme(prepared).as_bytes(),
            false,
        )?;
        let output = options.out_dir.join(format!("{package_dir_name}.tar.gz"));
        run_command(
            Command::new("tar")
                .arg("-czf")
                .arg(&output)
                .arg("-C")
                .arg(&stage)
                .arg(&package_dir_name),
            "tar portable package",
        )?;
        finish_package(PackageFormat::Portable, output, prepared)
    })();
    let _ = fs::remove_dir_all(&stage);
    result
}

fn install_script(prepared: &PreparedEntry) -> String {
    format!(
        r#"#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${{BASH_SOURCE[0]}}")" && pwd)"
PREFIX=""
DESKTOP=1
while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix)
      PREFIX="${{2:-}}"
      shift 2
      ;;
    --no-desktop)
      DESKTOP=0
      shift
      ;;
    --help|-h)
      echo "usage: ./install.sh [--prefix DIR] [--no-desktop]"
      exit 0
      ;;
    -*)
      echo "unknown option: $1" >&2
      exit 2
      ;;
    *)
      if [[ -n "$PREFIX" ]]; then
        echo "only one install folder may be supplied" >&2
        exit 2
      fi
      PREFIX="$1"
      shift
      ;;
  esac
done

if [[ -z "$PREFIX" ]]; then
  DEFAULT_PREFIX="$HOME/Applications/Clevis Entries/{slug}"
  read -r -p "Install folder [$DEFAULT_PREFIX]: " PREFIX
  PREFIX="${{PREFIX:-$DEFAULT_PREFIX}}"
fi
PREFIX="${{PREFIX/#\~/$HOME}}"
mkdir -p "$PREFIX"
PREFIX="$(cd "$PREFIX" && pwd)"

cp "$ROOT/clevis" "$PREFIX/clevis"
cp "$ROOT/clevis-launch" "$PREFIX/clevis-launch"
cp "$ROOT/icon.png" "$PREFIX/icon.png"
cp "$ROOT/entry.json" "$PREFIX/entry.json"
chmod 755 "$PREFIX/clevis" "$PREFIX/clevis-launch"

render_desktop_entry() {{
  local line
  while IFS= read -r line; do
    printf '%s\n' "${{line//@PREFIX@/$PREFIX}}"
  done < "$ROOT/desktop-entry.in"
}}

APPS_DIR="${{XDG_DATA_HOME:-$HOME/.local/share}}/applications"
mkdir -p "$APPS_DIR"
render_desktop_entry > "$APPS_DIR/{slug}.desktop"
chmod 755 "$APPS_DIR/{slug}.desktop"

if [[ "$DESKTOP" == "1" ]]; then
  DESKTOP_DIR="${{XDG_DESKTOP_DIR:-$HOME/Desktop}}"
  if command -v xdg-user-dir >/dev/null 2>&1; then
    DETECTED_DESKTOP="$(xdg-user-dir DESKTOP 2>/dev/null || true)"
    if [[ -n "$DETECTED_DESKTOP" && "$DETECTED_DESKTOP" != "$HOME" ]]; then
      DESKTOP_DIR="$DETECTED_DESKTOP"
    fi
  fi
  mkdir -p "$DESKTOP_DIR"
  render_desktop_entry > "$DESKTOP_DIR/{slug}.desktop"
  chmod 755 "$DESKTOP_DIR/{slug}.desktop"
fi

echo "Installed to: $PREFIX"
echo "Launch with: $PREFIX/clevis-launch"
"#,
        slug = prepared.slug
    )
}

fn readme(prepared: &PreparedEntry) -> String {
    format!(
        "{}\n{}\n\nExtract this archive and run ./install.sh.\nThe installer asks for an install folder unless --prefix DIR is supplied,\nand creates a localized .desktop entry on the desktop and in the applications menu.\n\nRegistry entry: {}\nControl socket: {}\n",
        prepared.entry.title,
        prepared.entry.description,
        prepared.entry.id,
        prepared.socket
    )
}
