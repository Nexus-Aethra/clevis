#!/usr/bin/env python3
"""Stage the legacy-host runtime plugin directory and full package repository for cicd release builds."""

from __future__ import annotations

import argparse
import json
import re
import shutil
import sys
from pathlib import Path

PLUGIN_LAYOUT = (
    ("sys/nexusdb", "clevis_system_nexusdb"),
    ("sys/plugin-bridge", "clevis_bridge_plugin"),
    ("sys/cli-control", "clevis_cli_control"),
    ("common/storage", "clevis_common_storage"),
    ("common/storage-data", "clevis_common_storage_data"),
    ("common/plugins-repo", "clevis_common_plugins_repo"),
    ("common/clevis-gateway", "clevis_common_gateway"),
    ("common/registry", "clevis_common_registry"),
    ("common/cicd", "clevis_common_cicd"),
    ("ui/ui-bridge", "clevis_ui_bridge"),
    ("ui/render/r-gpui", "clevis_ui_renderer"),
)

# Legacy serve only needs control-plane/loadable plugins; plugins-repo sees the
# full package-repo tree through CLEVIS_PLUGIN_DIR so every release plugin can be
# selected by cicd without loading storage-data/ui plugins into the host itself.
RUNTIME_PLUGIN_PATHS = (
    "sys/nexusdb",
    "sys/cli-control",
    "common/storage",
    "common/plugins-repo",
    "common/cicd",
)


def platform_name() -> str:
    if sys.platform.startswith("win"):
        return "windows"
    if sys.platform == "darwin":
        return "macos"
    return "linux"


def library_candidates(stem: str, platform: str) -> tuple[str, ...]:
    if platform == "windows":
        return (f"{stem}.dll", f"lib{stem}.dll")
    if platform == "macos":
        return (f"lib{stem}.dylib",)
    return (f"lib{stem}.so",)


def resolve_library(target_dir: Path, stem: str, platform: str, rel: str) -> Path:
    found = [target_dir / name for name in library_candidates(stem, platform) if (target_dir / name).is_file()]
    if len(found) != 1:
        names = ", ".join(name for name in library_candidates(stem, platform))
        raise SystemExit(
            f"expected exactly one built library for {rel} ({names}) in {target_dir}, found {len(found)}"
        )
    return found[0]


def stage_plugin(
    workspace: Path,
    target_dir: Path,
    destination_root: Path,
    rel: str,
    stem: str,
    platform: str,
) -> None:
    source_plugins = workspace / "plugins" / rel
    manifest_source = source_plugins / "plugin.clevis"
    if not manifest_source.is_file():
        raise SystemExit(f"missing plugin manifest: {manifest_source}")
    library = resolve_library(target_dir, stem, platform, rel)
    destination = destination_root / rel
    destination.mkdir(parents=True, exist_ok=True)
    manifest = manifest_source.read_text(encoding="utf-8")
    # `artifact` in kernel manifests is a literal filename; adapt it to the
    # platform suffix on Windows (e.g. .so -> .dll) while leaving manifests
    # without an artifact directive untouched.
    if re.search(r"(?m)^artifact\s+\S+", manifest):
        manifest = re.sub(
            r"(?m)^artifact\s+\S+",
            f"artifact {library.name}",
            manifest,
            count=1,
        )
    (destination / "plugin.clevis").write_text(manifest, encoding="utf-8")
    shutil.copy2(library, destination / library.name)


def normalize_version(version: str) -> str:
    value = version.strip()
    if value.startswith("v"):
        value = value[1:]
    if not value or any(ch in value for ch in "/\\") or value in {".", ".."}:
        raise SystemExit(f"invalid release version: {version!r}")
    if any(ch.isspace() for ch in value):
        raise SystemExit(f"release version must not contain whitespace: {version!r}")
    # RPM rejects '-' and '_' in Version; use a single dot-separated form for
    # every artifact so release asset filenames stay consistent across formats.
    value = value.replace("-", ".").replace("_", ".")
    if not value or not value[0].isdigit() or value.startswith(".") or value.endswith("."):
        raise SystemExit(
            f"invalid release version after normalization (must start with a digit): {version!r}"
        )
    return value


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", default=".", help="repository root (default: .)")
    parser.add_argument("--target-dir", default="target/release", help="Cargo release output directory")
    parser.add_argument("--stage-dir", default=".ci-release", help="staging directory to create")
    parser.add_argument("--version", required=True, help="artifact version for generated cicd config")
    parser.add_argument("--config-template", default="cicd.example.json")
    args = parser.parse_args()

    workspace = Path(args.workspace).resolve()
    target_dir = (workspace / args.target_dir).resolve() if not Path(args.target_dir).is_absolute() else Path(args.target_dir).resolve()
    stage_dir = (workspace / args.stage_dir).resolve() if not Path(args.stage_dir).is_absolute() else Path(args.stage_dir).resolve()
    if stage_dir == workspace or workspace not in stage_dir.parents:
        raise SystemExit("stage-dir must be a child directory inside the workspace")
    if stage_dir.exists():
        shutil.rmtree(stage_dir)
    stage_dir.mkdir(parents=True)

    platform = platform_name()
    runtime_root = stage_dir / "runtime-plugins"
    package_root = stage_dir / "package-repo"
    for rel, stem in PLUGIN_LAYOUT:
        stage_plugin(workspace, target_dir, package_root, rel, stem, platform)
        if rel in RUNTIME_PLUGIN_PATHS:
            stage_plugin(workspace, target_dir, runtime_root, rel, stem, platform)

    version = normalize_version(args.version)
    template_path = workspace / args.config_template
    template = json.loads(template_path.read_text(encoding="utf-8"))
    for profile in template.get("profiles", {}).values():
        for artifact in profile.get("artifacts", []):
            artifact["version"] = version
    (stage_dir / "cicd.json").write_text(json.dumps(template, indent=2) + "\n", encoding="utf-8")

    data_dir = stage_dir / "data"
    data_dir.mkdir()
    socket_path = stage_dir / "control.sock"
    config = "\n".join(
        [
            f"plugin_dir {runtime_root.as_posix()}",
            f"data_dir {data_dir.as_posix()}",
            f"control_socket {socket_path.as_posix()}",
            "trust_policy permissive",
            "",
        ]
    )
    (stage_dir / "clevis.conf").write_text(config, encoding="utf-8")
    print(f"staged {len(PLUGIN_LAYOUT)} plugins for {platform} in {stage_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
