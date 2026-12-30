# Managed Engine Packages (Bambu Studio & OrcaSlicer)

The engine package manager lists, downloads, verifies, installs and removes official builds of **Bambu Studio** and **OrcaSlicer**, several versions side by side. Code: `crates/app/src/engine_manager.rs`; the panel is `crates/app/src/packages.rs`. There is no command line for it.

| OS | Package | Where it is unpacked |
|---|---|---|
| Linux | AppImage, tar | `$XDG_DATA_HOME/slicenv/engines/<family>/<version>/` (default `~/.local/share`) |
| Windows | portable zip | `%LOCALAPPDATA%\slicenv\engines\<family>\<version>\` |
| macOS | dmg through `hdiutil` | `~/Library/Application Support/slicenv/engines/…`; not tested on a real Mac |

The same code installs the [slicenv-engine](https://github.com/arximus88/slicenv-engine) package used by the fast preview; it never appears in `engines.json`. Slicing with Slicenv's own engine is described in [OWN-ENGINE.md](OWN-ENGINE.md).

## Releases and channels

Releases come from the official GitHub API (`bambulab/BambuStudio`, `OrcaSlicer/OrcaSlicer`); only builds for the current OS and processor are offered. Channels: stable, beta (also alpha and release candidates) and explicitly named nightly, daily or dev builds. Actions artifacts are never treated as releases. A nightly is stored as `nightly-<release id>-<asset id>`, because its tag is reused.

In offline mode ([OFFLINE.md](OFFLINE.md)) listing and installing are unavailable; removal works.

## Verification

- API requests and download links must start with the address of an official repository; redirects stay on HTTPS.
- The SHA-256 digest from the release metadata is mandatory. The file is hashed while it downloads; a missing or different digest stops the installation and nothing is unpacked.
- Zip and tar entries must stay inside the package directory. A zip with symbolic links is refused.
- An AppImage is unpacked with `unsquashfs`. If that is missing or fails, the already verified AppImage runs with `--appimage-extract` in a scratch directory, which is not a security sandbox.
- The unpacked tree may not contain links that lead outside, devices or FIFOs. Symbolic links in the path to the storage are refused as well.

## Installation, manifest, removal

The package is unpacked next to its final place and renamed atomically; an error or a cancellation leaves neither a partial directory nor a registration. `manifest.json` in the version directory:

```json
{
  "family": "orca",
  "version": "2.4.2",
  "asset_name": "OrcaSlicer_Linux_AppImage_Ubuntu2404_V2.4.2.AppImage",
  "asset_url": "https://github.com/OrcaSlicer/OrcaSlicer/releases/download/v2.4.2/OrcaSlicer_Linux_AppImage_Ubuntu2404_V2.4.2.AppImage",
  "asset_id": 468754790,
  "channel": "stable",
  "release_tag": "v2.4.2",
  "source_url": "https://github.com/OrcaSlicer/OrcaSlicer/releases/tag/v2.4.2",
  "sha256": "d12fb8c8eac1aecd2dfb6377acd48f994f8fa439ed5292fa532dd82880f029fd",
  "executable_path": "/home/user/.local/share/slicenv/engines/orca/2.4.2/AppRun",
  "profile_paths": ["/home/user/.local/share/slicenv/engines/orca/2.4.2/resources/profiles"],
  "installed_at": "2026-10-30T14:30:00+00:00",
  "managed": true
}
```

`engines.json` in the configuration directory lists the engines:

```json
{
  "active": { "kind": "bambu", "path": "/usr/bin/bambustudio", "version": "02.08.04.57" },
  "installed": [ … ]
}
```

- Installing only adds to `"installed"`. The active engine changes only when the person selects it.
- A damaged `engines.json` is not overwritten: the error names the file.
- Removal requires a `manifest.json` with `"managed": true` and refuses the active engine, also when it is referenced through another path. The directory is first renamed, then unregistered, then deleted; if the registration cannot be written, the directory returns.
- If the data directory moved, the paths in the manifest are corrected on the next listing.

## Panel

Prepare → engine name → Install / remove versions. Cards show the platform build, the channel and a link to the GitHub release. Installed versions stay visible when their channel is hidden or a nightly asset has rotated. The progress shows downloaded megabytes and a percentage when the size is known; verification, unpacking and registration have their own stages. A running installation can be cancelled. Removal asks for a confirmation.

## Profiles

Profiles from the package are read in place. OrcaSlicer 2.5 `.opc` caches are decoded into the [profile library](PROFILE-LIBRARY.md) without network; the JSON of the release tag is fetched only when a cache cannot be read. The fetch probes raw.githubusercontent.com and falls back to IPv4 when IPv6 accepts the connection but never completes TLS. A failed profile download does not undo the engine installation; the settings panel then offers to download the profiles again.

## Tests

`cargo test -p app --bin slicenv engine_manager::` with a temporary HOME: local packages, no network. The live ones are `#[ignore]`:

```sh
SLICENV_LIVE_INSTALL=orca:v2.4.2 cargo test -p app --bin slicenv live_install -- --ignored --nocapture   # ~150 MB
```
