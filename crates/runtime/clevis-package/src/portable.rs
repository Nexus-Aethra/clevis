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
            package_dir.join("autostart.json"),
            &autostart_json(prepared, "portable-installer")?,
            false,
        )?;
        write_file(
            package_dir.join("desktop-entry.in"),
            desktop_entry("@PREFIX@", prepared).as_bytes(),
            false,
        )?;
        let install_path = package_dir.join("install.sh");
        write_file(&install_path, install_script(prepared).as_bytes(), true)?;
        set_mode(&install_path, 0o755)?;
        let uninstall_path = package_dir.join("uninstall.sh");
        write_file(&uninstall_path, uninstall_script(prepared).as_bytes(), true)?;
        set_mode(&uninstall_path, 0o755)?;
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

const INSTALL_TEMPLATE: &str = r#"#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX=""
DESKTOP=1
AUTOSTART=1
while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix)
      PREFIX="${2:-}"
      shift 2
      ;;
    --no-desktop)
      DESKTOP=0
      shift
      ;;
    --no-autostart)
      AUTOSTART=0
      shift
      ;;
    --help|-h)
      echo "usage: ./install.sh [--prefix DIR] [--no-desktop] [--no-autostart]"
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

AUTOSTART_DIR=@AUTOSTART_DIR@
AUTOSTART_ID=@AUTOSTART_ID@

if [[ -z "$PREFIX" ]]; then
  DEFAULT_PREFIX="$HOME/Applications/Clevis Entries/@SLUG@"
  read -r -p "Install folder [$DEFAULT_PREFIX]: " PREFIX
  PREFIX="${PREFIX:-$DEFAULT_PREFIX}"
fi
PREFIX="${PREFIX/#\~/$HOME}"
mkdir -p "$PREFIX"
PREFIX="$(cd "$PREFIX" && pwd)"

cp "$ROOT/clevis" "$PREFIX/clevis"
cp "$ROOT/clevis-launch" "$PREFIX/clevis-launch"
cp "$ROOT/icon.png" "$PREFIX/icon.png"
cp "$ROOT/entry.json" "$PREFIX/entry.json"
cp "$ROOT/autostart.json" "$PREFIX/autostart.json"
cp "$ROOT/uninstall.sh" "$PREFIX/uninstall.sh"
chmod 755 "$PREFIX/clevis" "$PREFIX/clevis-launch" "$PREFIX/uninstall.sh"

render_desktop_entry() {
  local line
  while IFS= read -r line; do
    printf '%s\n' "${line//@PREFIX@/$PREFIX}"
  done < "$ROOT/desktop-entry.in"
}

APPS_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$APPS_DIR"
render_desktop_entry > "$APPS_DIR/@SLUG@.desktop"
chmod 755 "$APPS_DIR/@SLUG@.desktop"

if [[ "$DESKTOP" == "1" ]]; then
  DESKTOP_DIR="${XDG_DESKTOP_DIR:-$HOME/Desktop}"
  if command -v xdg-user-dir >/dev/null 2>&1; then
    DETECTED_DESKTOP="$(xdg-user-dir DESKTOP 2>/dev/null || true)"
    if [[ -n "$DETECTED_DESKTOP" && "$DETECTED_DESKTOP" != "$HOME" ]]; then
      DESKTOP_DIR="$DETECTED_DESKTOP"
    fi
  fi
  mkdir -p "$DESKTOP_DIR"
  render_desktop_entry > "$DESKTOP_DIR/@SLUG@.desktop"
  chmod 755 "$DESKTOP_DIR/@SLUG@.desktop"
fi

if [[ "$AUTOSTART" == "1" ]]; then
  if mkdir -p "$AUTOSTART_DIR" && chmod 700 "$AUTOSTART_DIR" 2>/dev/null \
      && cp -f "$ROOT/autostart.json" "$AUTOSTART_DIR/$AUTOSTART_ID.json" \
      && chmod 600 "$AUTOSTART_DIR/$AUTOSTART_ID.json"; then
    echo "Autostart registered: $AUTOSTART_DIR/$AUTOSTART_ID.json"
  else
    echo "warning: failed to register autostart entry at $AUTOSTART_DIR/$AUTOSTART_ID.json" >&2
  fi
fi

echo "Installed to: $PREFIX"
echo "Launch with: $PREFIX/clevis-launch"
"#;

const UNINSTALL_TEMPLATE: &str = r#"#!/usr/bin/env bash
set -euo pipefail

AUTOSTART_DIR=@AUTOSTART_DIR@
AUTOSTART_ID=@AUTOSTART_ID@
SLUG=@SLUG@
PREFIX=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix)
      PREFIX="${2:-}"
      if [[ -z "$PREFIX" ]]; then
        echo "--prefix requires a directory" >&2
        exit 2
      fi
      shift 2
      ;;
    --help|-h)
      echo "usage: ./uninstall.sh [--prefix DIR] [DIR]"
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
  PREFIX="$HOME/Applications/Clevis Entries/$SLUG"
fi
PREFIX="${PREFIX/#\~/$HOME}"
if [[ -z "$PREFIX" || "$PREFIX" == "/" ]]; then
  echo "refusing to uninstall from an empty or root prefix" >&2
  exit 2
fi

rm -f "$PREFIX/clevis" "$PREFIX/clevis-launch" "$PREFIX/icon.png" "$PREFIX/entry.json" "$PREFIX/autostart.json" "$PREFIX/uninstall.sh"

APPS_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
rm -f "$APPS_DIR/$SLUG.desktop" || true

DESKTOP_DIR="${XDG_DESKTOP_DIR:-$HOME/Desktop}"
if command -v xdg-user-dir >/dev/null 2>&1; then
  DETECTED_DESKTOP="$(xdg-user-dir DESKTOP 2>/dev/null || true)"
  if [[ -n "$DETECTED_DESKTOP" && "$DETECTED_DESKTOP" != "$HOME" ]]; then
    DESKTOP_DIR="$DETECTED_DESKTOP"
  fi
fi
rm -f "$DESKTOP_DIR/$SLUG.desktop" || true

rm -f "$AUTOSTART_DIR/$AUTOSTART_ID.json" || true
rmdir "$AUTOSTART_DIR" 2>/dev/null || true
rmdir "$PREFIX" 2>/dev/null || true

echo "Uninstalled from: $PREFIX"
"#;

pub(crate) fn install_script(prepared: &PreparedEntry) -> String {
    INSTALL_TEMPLATE
        .replace("@SLUG@", &prepared.slug)
        .replace(
            "@AUTOSTART_DIR@",
            &desktop::shell_quote(&prepared.autostart_dir),
        )
        .replace(
            "@AUTOSTART_ID@",
            &desktop::shell_quote(&prepared.autostart_id),
        )
}

pub(crate) fn uninstall_script(prepared: &PreparedEntry) -> String {
    UNINSTALL_TEMPLATE
        .replace("@SLUG@", &desktop::shell_quote(&prepared.slug))
        .replace(
            "@AUTOSTART_DIR@",
            &desktop::shell_quote(&prepared.autostart_dir),
        )
        .replace(
            "@AUTOSTART_ID@",
            &desktop::shell_quote(&prepared.autostart_id),
        )
}

fn readme(prepared: &PreparedEntry) -> String {
    format!(
        "{}\n{}\n\nExtract this archive and run ./install.sh.\nThe installer asks for an install folder unless --prefix DIR is supplied,\nand creates a localized .desktop entry on the desktop and in the applications menu.\nBy default install.sh also registers the entry for automatic startup at\n{}/{} (pass --no-autostart to skip registration).\nRun ./uninstall.sh --prefix DIR to remove the installed files, shortcuts and\nautostart record.\n\nRegistry entry: {}\nControl socket: {}\nAutostart directory: {}\n",
        prepared.entry.title,
        prepared.entry.description,
        prepared.autostart_dir,
        format!("{}.json", prepared.autostart_id),
        prepared.entry.id,
        prepared.socket,
        prepared.autostart_dir
    )
}
