# CICD release packaging

`plugins/common/cicd` owns the installer/bundle planning and archive builders.
Release CI no longer starts a host or grants `/common/cicd`: the standalone
`clevis-packager` binary (`crates/app/clevis-packager`) links the cicd library,
scans a staged package repository (`--repo`), resolves the selected profile and
writes the artifacts directly.

```bash
python3 scripts/stage-release-repo.py --workspace . --target-dir target/release \
  --stage-dir .ci-release --version 0.1.0 --config-template cicd.example.json
target/release/clevis-packager --workspace . --config .ci-release/cicd.json \
  --profile core --artifacts clevis-linux,clevis-linux-rpm \
  --out-dir .ci-release/dist --repo .ci-release/package-repo --overwrite
```

`cicd.example.json` selects the core plugin ids from the canonical repository
(`nexusdb`, `plugin-bridge`, `cli-control`, `storage`, `storage-data`,
`plugins-repo`, `clevis-gateway`, `registry`, `cicd`, `ui-bridge`,
`ui-renderer`). `stage-release-repo.py` copies each `plugin.clevis` and built
library into `package-repo/<category>/<plugin>/`, rewrites `artifact` filenames
for Windows `.dll` builds, and normalizes `-`/`_` in the version to `.`.

## GitHub Actions release workflow

`.github/workflows/release.yml` runs on `v*` tag pushes and
`workflow_dispatch`:

- `linux` job builds the release workspace (including `clevis-desktop` and
  `clevis-packager`), stages the package repository, and runs `clevis-packager`
  for `clevis-linux` (DEB) and `clevis-linux-rpm` (RPM).
- `windows` job builds on `windows-latest`, installs NSIS, stages the same
  repository with `.dll` artifacts, and runs `clevis-packager` for
  `clevis-windows` (NSIS setup executable).
- On tag pushes a final job writes `SHA256SUMS`, creates or updates the GitHub
  Release and uploads all artifacts.

## Artifact kinds and installer formats

| kind | output | notes |
|---|---|---|
| `plugin_bundle` | `<name>-<version>.zip` | Built by the cicd plugin when invoked through a capable host; the standalone `clevis-packager` currently builds `installer` artifacts only and release CI no longer publishes this bundle type. Legacy layout: calls `plugins-repo.export_bundle` with the resolved plugin ids (ZIP layout `clevis-package.json`, `bundle.clevis`, `plugins/<plugin_id>/...`). Bundles of ordinary external plugins are directly importable with `plugins-repo.import_archive`; bundles containing `/system` or `/common` plugins are release-packaging payloads for the installer/system-managed directories because external import rejects system mounts. |
| `installer` (`zip` / `tar.gz`) | `<name>-<version>-<platform>.zip` or `.tar.gz` | Portable framework installer staging directory: framework binaries, selected plugin repository trees, `VERSION`, `clevis-installer.json`, and `install.sh` (Linux) or `install.ps1` (Windows). |
| `installer` (`deb`) | `<name>_<version>_<arch>.deb` | Native Debian package (`amd64` or `arm64`) built on a Unix host with `dpkg-deb`. Installs to `/opt/clevis`, creates `/usr/bin/clevis`, `/usr/bin/clevis-host`, `/usr/bin/clevis-desktop` symlinks, installs `.desktop` entries and icons, and writes `/opt/clevis/.config` with `plugin_repo=/opt/clevis/plugins`. |
| `installer` (`rpm`) | `<name>-<version>-1.<arch>.rpm` | Native RPM package (`x86_64` or `aarch64`) built in-process with the `rpm` crate (no `rpmbuild` required). Uses the same `/opt/clevis` layout, symlinks, `.desktop` entries, icons and `.config` as the DEB package. |
| `installer` (`exe`) | `<name>-<version>-windows-setup.exe` | Native Windows NSIS setup executable built on a Windows host with `makensis` (or `CLEVIS_MAKENSIS`). Shows an install-directory page (default `%LOCALAPPDATA%\Clevis`), installs the payload, creates Desktop `Clevis.lnk` and Start Menu `Clevis` / `Clevis Compact` shortcuts using the shipped R icon, writes `.config` with `plugin_repo=$INSTDIR\plugins`, and includes an uninstaller. Prompts before updating an existing `VERSION`. |

Bundles and installers are versioned independently from the framework version
argument (`version` on each artifact). A plugin bundle only contains the plugins
selected for that artifact, so plugins can be released without rebuilding the
framework.

Native `deb` and `rpm` artifacts require `platform: "linux"`; `exe` requires
`platform: "windows"`. `deb` and `rpm` artifact names use package-safe
metadata (DEB names must be lowercase ASCII `a-z0-9+.-`, and DEB versions must
start with a digit and must not contain `_`; RPM versions must not contain `-`
or `_`). `install_scripts` is only supported for portable `zip` / `tar.gz`
installers.

Native builds require the target binaries (`clevis`, `clevis-host`, `clevis-desktop`) to
match the package platform. In a GitHub Actions matrix, run Linux jobs on
Linux runners to produce `.deb` / `.rpm`, and Windows jobs on Windows runners
to produce the `.exe`. `CLEVIS_MAKENSIS` can point at an explicit `makensis`
executable if it is not on `PATH`.

### Installer layout

Portable archive (`zip` / `tar.gz`):

```text
<name>-<version>-<platform>/
  VERSION
  clevis-installer.json
  bin/clevis(.exe)
  bin/clevis-host(.exe)
  bin/clevis-desktop(.exe)
  share/icons/clevis.ico
  share/icons/clevis.png
  plugins/<plugin rel_path>/...
  install.sh | install.ps1
```

Native packages (`deb` / `rpm`):

```text
/opt/clevis/
  VERSION
  clevis-installer.json
  .config                 # plugin_repo=/opt/clevis/plugins, framework_version=...
  bin/clevis
  bin/clevis-host
  bin/clevis-desktop
  share/icons/clevis.ico
  share/icons/clevis.png
  plugins/<plugin rel_path>/...
/usr/bin/clevis -> /opt/clevis/bin/clevis
/usr/bin/clevis-host -> /opt/clevis/bin/clevis-host
/usr/bin/clevis-desktop -> /opt/clevis/bin/clevis-desktop
/usr/share/applications/clevis.desktop
/usr/share/applications/clevis-compact.desktop
/usr/share/icons/hicolor/256x256/apps/clevis.png
```

Native Windows setup (`exe`) installs the same payload layout under the
selected directory (default `%LOCALAPPDATA%\Clevis`), writes `.config` with
that directory's plugin repository path, and adds an `uninstall.exe`.

* `plugins/<plugin rel_path>` preserves the repository's `sys/...`,
  `common/...` and other relative paths so trust classification and plugin ids
  remain unchanged after installation.
* `clevis-installer.json` records artifact metadata (`format`, `platform`,
  `version`), the selected plugin list (`plugin_id`, `version`, `mount`,
  `rel_path`, `artifact`, `artifact_sha256`, `trust_class`), binary locations
  and portable install script names (empty for native packages).
* Portable `install.sh` checks `CLEVISHOME`: when an existing installation is
  found it shows the installed `VERSION`, asks whether to update, and reuses
  the existing installation/plugin directories (`CLEVIS_PLUGIN_DIR` override
  is respected). Otherwise it prompts for the install directory (default
  `~/.clevis`) and plugin repository directory, copies binaries and plugins,
  writes `VERSION` and `.config` (`plugin_repo=...`, `framework_version=...`),
  and prints the `CLEVISHOME` / `CLEVIS_PLUGIN_DIR` exports to add to the shell
  profile. Portable `install.ps1` implements the same flow for Windows
  (`%LOCALAPPDATA%\Clevis` default) and persists `CLEVISHOME` /
  `CLEVIS_PLUGIN_DIR` as user environment variables.
* Installer binaries default to `<workspace>/target/release/clevis[.exe]` and
  `clevis-host[.exe]` (`bin_dir` overrides the directory; `binaries` accepts
  explicit `clevis` / `clevis_host` paths relative to workspace or absolute).

## Selecting plugins

Each artifact takes either:

* `plugins: ["plugin-a", ...]` — explicit ordered list; repository order is
  irrelevant and duplicates are rejected.
* `include_all: true` plus optional `exclude_plugins: ["plugin-b", ...]` —
  selects every valid repository entry in repository order.

Unknown ids, invalid repository entries, duplicate plugin ids, duplicate mounts,
empty selections and `plugins` combined with `include_all` are rejected before
anything is written in `plan` and `build` (both use the same resolver). Every
selected entry must carry a safe relative `rel_path` under the repository root.

## Config file

`cicd.json` is discovered from the workspace root unless `config` is passed;
`CLEVIS_CICD_CONFIG` overrides discovery. `profiles` is a map of profile name to
`{ "description", "out_dir", "artifacts": [...] }`. See `cicd.example.json`
for a complete example. Supported artifact fields:

* common: `name`, `kind` (`plugin_bundle` | `installer`), `description`,
  `plugins` / `include_all` / `exclude_plugins`, `version` (default `0.1.0`).
* bundle only: `bundle_id` (default artifact name).
* installer only: `platform` (`linux` | `windows`, required), `format` (`zip`
  | `tar.gz` | `deb` | `rpm` | `exe`; default `zip` for Windows, `tar.gz` for
  Linux), `bin_dir` or `binaries`, `install_scripts` (default `true`; portable
  formats only).

`name` and `version` are restricted to safe archive components. Output names
and paths are validated and duplicate names/outputs are rejected.

## RPC methods

All methods accept JSON bytes (empty payload means `{}`) and return JSON bytes.

| method | purpose |
|---|---|
| `status` | Plugin version, supported artifact kinds/platforms/formats, defaults. |
| `profiles` | Lists profiles from the selected/auto-discovered config, including artifact summaries. Missing auto-discovered config returns `config_found: false` with an empty list. |
| `plan` | Resolves the request into output paths and full plugin selections without writing files or requiring binaries. |
| `build` | Builds all selected artifacts transactionally and returns output paths, `size_bytes`, `sha256` and full plan data. |

Request fields (`BuildInput`):

```json
{
  "workspace": ".",
  "config": "cicd.json",
  "profile": "core",
  "artifacts": ["clevis-core", "clevis-linux"],
  "kinds": ["installer"],
  "out_dir": "dist",
  "overwrite": false,
  "bin_dir": "target/release"
}
```

* Selection modes: `profile` (optionally narrowed by `artifacts` names and/or
  `kinds`), or inline `artifacts` as an array of artifact spec objects (cannot
  be combined with `profile`). `artifacts` names and `kinds` (`installer` /
  `plugin_bundle`) are filters applied in order and intersected; each filter
  must be a non-empty array without duplicates. A profile can therefore build
  any number of artifacts at once: omit filters for the whole profile, pass
  multiple names such as `["clevis-core", "clevis-linux", "clevis-linux-rpm"]`,
  or pass `kinds: ["plugin_bundle"]` / `["installer"]` to build just those
  artifact classes. Inline `artifacts` is also an array, so multiple inline
  specs (for example several bundles plus an installer) are planned and built
  together in one transaction. `kinds` cannot be combined with inline artifact
  specs because each inline spec already names its own kind.
* Selecting something with no matching artifacts returns `BAD_REQUEST`;
  `artifacts` names must all exist in the profile or `NOT_FOUND` is returned.
* Relative paths (`workspace`, `config`, `out_dir`, `bin_dir`, binary fields)
  are resolved against the workspace (`workspace` input, then
  `CLEVIS_CICD_WORKSPACE`, then the default Clevis host working directory).
* `overwrite` defaults to `false`; existing output files cause `CONFLICT`.

## Build transaction

`build` preflights all outputs, builds every artifact into a unique
`.cicd-staging-*` directory inside `out_dir`, then commits them by renaming
into place. Existing outputs with `overwrite: true` are moved into staging as
backups first; any build or rename failure restores backups and removes staged
files. If restoring a backup itself fails, the build returns `ROLLBACK_FAILED`
and preserves the `.cicd-staging-*` backup directory instead of deleting it.
Installer packaging requires all artifacts to succeed before any output is
committed; native package tools run in temporary work directories inside
staging that are removed on both success and failure.
Installer packaging rejects symlinks, non-regular files, unsafe paths, empty
plugin directories and path escapes; portable archive entries are sorted
deterministically and written with reproducible timestamps (tar mtime 0).