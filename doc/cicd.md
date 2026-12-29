# CICD artifact plugin (`/common/cicd`)

`cicd` is a kernel-internal plugin under `plugins/common/cicd` that selects
which repository plugins go into each release artifact and builds the selected
artifacts. Because it is a kernel-internal plugin, it is loaded by the legacy
`clevis-host serve --config <clevis.conf>` host (the `--headless` v-kernel
control plane only loads `kernel-public` services and `v-kernel` plugins and
does not expose `/common/cicd`).

A GitHub Actions job can copy `cicd.example.json` to `cicd.json` at the
workspace root (or pass an explicit config path), stage a **package repository**
tree containing every plugin manifest and built library, start the legacy
`clevis-host serve --config <clevis.conf>` host (not `--headless`), grant the
plugin permissions, and invoke it.

The package repository root is scanned by `/common/plugins-repo` to resolve
selected plugin ids, versions, mount points, and archive paths. It must mirror
the canonical repository layout, for example
`package-repo/sys/nexusdb/{plugin.clevis,libclevis_system_nexusdb.so}` and
`package-repo/common/storage-data/{plugin.clevis,libclevis_common_storage_data.so}`.
In a GitHub Actions build, copy each `plugin.clevis` and its compiled shared
library into `package-repo/<category>/<plugin>/` after building the workspace.

The `clevis.conf` `plugin_dir` is the runtime plugin directory loaded by the
legacy host. Keep only host-loadable control plugins there (`sys/nexusdb`,
`sys/cli-control`, `common/storage`, `common/plugins-repo`, `common/cicd` for a
minimal build) and point `CLEVIS_PLUGIN_DIR` at the full package repository so
`/common/plugins-repo` can see every selectable plugin (including
`common/storage-data`, which legacy host discovery does not load from
`plugin_dir`).

```bash
# clevis.conf: plugin_dir /path/to/runtime-plugins, data_dir /path/to/data,
#              control_socket /abs/path/to/control.sock, trust_policy permissive
SOCK=/abs/path/to/control.sock
export CLEVIS_PLUGIN_DIR=/abs/path/to/package-repo
clevis-host serve --config clevis.conf &
# wait for "$SOCK" and "$SOCK.token" to appear, then:
clevis grant cli          /common/cicd         --socket "$SOCK"
clevis grant cli          /common/plugins-repo --socket "$SOCK"
clevis grant cicd         /common/plugins-repo --socket "$SOCK"
clevis grant plugins-repo /common/storage      --socket "$SOCK"

clevis call /common/cicd profiles --socket "$SOCK" --payload '{"workspace":"."}'
clevis call /common/cicd plan     --socket "$SOCK" --payload '{"workspace":".","profile":"core"}'
clevis call /common/cicd build    --socket "$SOCK" --payload '{"workspace":".","profile":"core"}'
```

`cicd.example.json` selects the core plugin ids from the canonical repository
(`nexusdb`, `plugin-bridge`, `cli-control`, `storage`, `storage-data`,
`plugins-repo`, `clevis-gateway`, `registry`, `cicd`, `ui-bridge`,
`ui-renderer`), so all of them must be present in the staged package repository.
Grants are not persisted by manifest `import` declarations. Grants for plugin
callers such as `cicd` and `plugins-repo` are written to the host control
snapshot under `data_dir` and survive restarts that reuse the same `data_dir`.
Reserved caller grants such as `cli` are not persisted, so when starting a
fresh CI host or a new `data_dir`, apply the `cli` grants before calling the
plugin.

The plugin imports `/common/plugins-repo` (`list` and `export_bundle`). It does
not write plugin files itself for bundles; `plugins-repo` remains the single
owner of the portable plugin/bundle archive format and transaction rules.

## Artifact kinds

| kind | output | notes |
|---|---|---|
| `plugin_bundle` | `<name>-<version>.zip` | Calls `plugins-repo.export_bundle` with the resolved plugin ids (ZIP layout `clevis-package.json`, `bundle.clevis`, `plugins/<plugin_id>/...`). Bundles of ordinary external plugins are directly importable with `plugins-repo.import_archive`; bundles containing `/system` or `/common` plugins are release-packaging payloads for the installer/system-managed directories because external import rejects system mounts. |
| `installer` | `<name>-<version>-<platform>.zip` or `.tar.gz` | Self-contained framework installer staging directory: framework binaries, selected plugin repository trees, `VERSION`, `clevis-installer.json`, and `install.sh` (Linux) or `install.ps1` (Windows). |

Bundles and installers are versioned independently from the framework version
argument (`version` on each artifact). A plugin bundle only contains the plugins
selected for that artifact, so plugins can be released without rebuilding the
framework.

### Installer layout

```text
<name>-<version>-<platform>/
  VERSION
  clevis-installer.json
  bin/clevis(.exe)
  bin/clevis-host(.exe)
  plugins/<plugin rel_path>/...
  install.sh | install.ps1
```

* `plugins/<plugin rel_path>` preserves the repository's `sys/...`,
  `common/...` and other relative paths so trust classification and plugin ids
  remain unchanged after installation.
* `clevis-installer.json` records artifact metadata, the selected plugin list
  (`plugin_id`, `version`, `mount`, `rel_path`, `artifact`, `artifact_sha256`,
  `trust_class`), binary locations and install script names.
* `install.sh` checks `CLEVISHOME`: when an existing installation is found it
  shows the installed `VERSION`, asks whether to update, and reuses the
  existing installation/plugin directories (`CLEVIS_PLUGIN_DIR` override is
  respected). Otherwise it prompts for the install directory (default
  `~/.clevis`) and plugin repository directory, copies binaries and plugins,
  writes `VERSION` and `.config` (`plugin_repo=...`, `framework_version=...`),
  and prints the `CLEVISHOME` / `CLEVIS_PLUGIN_DIR` exports to add to the shell
  profile. `install.ps1` implements the same flow for Windows (`%LOCALAPPDATA%\
  Clevis` default) and persists `CLEVISHOME` / `CLEVIS_PLUGIN_DIR` as user
  environment variables.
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
  | `tar.gz`; default `zip` for Windows, `tar.gz` for Linux), `bin_dir` or
  `binaries`, `install_scripts` (default `true`).

`name` and `version` are restricted to safe archive components. Output names
and paths are validated and duplicate names/outputs are rejected.

## RPC methods

All methods accept JSON bytes (empty payload means `{}`) and return JSON bytes.

| method | purpose |
|---|---|
| `status` | Plugin version, supported artifact kinds/platforms/formats, defaults. |
| `profiles` | Lists profiles from the selected/auto-discovered config, including artifact summaries. Missing auto-discovered config returns `config_found: false` with an empty list. |
| `plan` | Resolves the request into output paths and full plugin selections without writing files or requiring binaries. |
| `build` | Builds the planned artifacts transactionally and returns output paths, `size_bytes`, `sha256` and full plan data. |

Request fields (`BuildInput`):

```json
{
  "workspace": ".",
  "config": "cicd.json",
  "profile": "core",
  "artifacts": ["clevis-core"],
  "out_dir": "dist",
  "overwrite": false,
  "bin_dir": "target/release"
}
```

* Exactly one selection mode: `profile` (optionally filtered by a string array
  `artifacts`), or inline `artifacts` as an array of artifact spec objects
  (cannot be combined with `profile`). If `artifacts` is omitted the whole
  profile is selected.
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
Installer packaging
rejects symlinks, non-regular files, unsafe paths, empty plugin directories and
path escapes; archive entries are sorted deterministically and written with
reproducible timestamps (tar mtime 0).