# <img src="crates/app/assets/app/slicenv.svg" width="36" height="36" align="top" alt="" /> Slicenv

[![CI](https://github.com/arximus88/slicenv/actions/workflows/ci.yml/badge.svg)](https://github.com/arximus88/slicenv/actions/workflows/ci.yml)
[![License: AGPL-3.0-or-later](https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS-lightgrey.svg)

**English** · [Українська](README.uk.md) · Website: [slicenv.borys.app](https://slicenv.borys.app)

Slicenv is a fast native front-end for 3D printing, written in Rust with GPUI and wgpu. You use it to arrange models on plates and preview the G-code, and it sends the job to your printer. The slicing itself is done by an engine you already trust: **OrcaSlicer** or **Bambu Studio**, called through its command line. You get the same G-code in a much lighter app.

Slicenv is an independent project. It is not affiliated with or endorsed by Bambu Lab or the OrcaSlicer team.

![Preparing plates in Slicenv](packaging/screenshots/02-prepare.png)

| | |
|---|---|
| ![Layers preview](packaging/screenshots/03-preview-layers.png) **Preview:** layers, line types, time and filament | ![Photo mode](packaging/screenshots/04-preview-photo.png) **Photo mode:** the sliced plate rendered in your filament |
| ![Filament catalog](packaging/screenshots/05-filament-catalog.png) **Filament catalog:** Bambu Lab and Ukrainian materials with their colors and properties | ![Home page](packaging/screenshots/01-home.png) **Home:** recent files and your model library |
| ![Engine manager](packaging/screenshots/06-engines.png) **Engines:** several OrcaSlicer and Bambu Studio versions side by side | ![Device page](packaging/screenshots/07-device.png) **Printer:** status, controls and the current print in 3D |

## Features

- **Prepare**
  - Named plates, objects, parts, assemblies, modifiers and negative volumes.
  - Move, rotate and scale; auto-orient (`Q`) and arrange.
  - Measure tool (`U`) with scale-to-distance. Cut plane, navigation cube, undo/redo.
  - X-ray (`X`), a view without perspective (`P`), part names and the center of mass, with a warning when a part may tip over.
  - Full context menus for objects and plates.
  - **Edit in SolidCraft:** open an object's source file in the free [SolidCraft](https://solidcraft.io/) CAD; when the file changes on disk, the mesh is replaced in place and keeps its position, settings and modifiers ([docs/SOLIDCRAFT.md](docs/SOLIDCRAFT.md)).
- **Slicing engines**
  - OrcaSlicer and Bambu Studio. Installed engines are found automatically.
  - The built-in engine manager downloads official releases from GitHub, checks their SHA-256 and keeps several versions side by side.
  - If an engine crashes on a project, Slicenv retries in a compatibility mode and offers another engine.
  - Settings can be migrated between engines.
  - Experimental: Slicenv's own engines, Rattle and Blood ([slicenv-engine](https://github.com/arximus88/slicenv-engine), Linux x86_64 and Windows x64). You choose them yourself. They print with one filament, take profiles from an installed OrcaSlicer and have not been tried on a real printer yet ([docs/OWN-ENGINE.md](docs/OWN-ENGINE.md), in Ukrainian).
- **Profiles**
  - Printer, process and filament presets come from the engine's own profiles.
  - Edit them: filament overrides, multi-line G-code, illustrated help for each setting.
  - The interface is in English, Ukrainian, German, Spanish, French, Brazilian Portuguese and Simplified Chinese, switchable live. The last five were translated by AI and not proofread by native speakers; corrections are welcome. Setting labels come from the engine's own translations, with Slicenv's texts where the engine has none.
- **Preview**
  - Optional: layers appear before slicing and follow your changes to the model and settings.
  - Add a pause or a filament change at a layer (not yet tried on a real printer).
  - Layers and toolpaths, layer and move sliders with the time of each layer, colour schemes (line type, speed, acceleration, flow, fan, temperature and more), time and filament estimates.
  - **Photo mode** renders the sliced plate as the finished print. The material comes from your filament profile (Matte, Silk, PETG, Marble, CF and more), with studio lighting and visible layer lines. You can save a PNG up to 3840 px ([docs/PHOTO-MODE.md](docs/PHOTO-MODE.md)).
- **Printer (Bambu Lab)**
  - **LAN mode:** discovery, status, camera and printing in pure Rust, without the Bambu plugin or an account ([docs/LAN.md](docs/LAN.md)). Works with [Bambuddy](https://github.com/maziggy/bambuddy) virtual printers after you [add their CA certificate](docs/LAN.md#bambuddy).
  - **Ready files:** open a `.gcode.3mf` sliced earlier or in another program, choose a plate and print it.
  - **Current print in 3D:** the model of a print sent from Slicenv grows together with the real one. Like ready files, this has not been tried on a real printer yet ([docs/LIVE-PRINT.md](docs/LIVE-PRINT.md), in Ukrainian).
  - **Bambu Connect:** one click hands the sliced file to the official Bambu Connect app.
  - **Bambu Cloud:** status, temperatures, print history and camera. You can sign in through the browser or reuse an existing Bambu Studio session. This works on Linux x86_64 and Windows x64 only, and needs Bambu Lab's closed-source network plugin. Slicenv does not ship the plugin; it downloads it only with your consent ([docs/CLOUD.md](docs/CLOUD.md)).
- **Printer (Klipper)**
  - **Moonraker:** find Klipper printers on the network (mDNS) or add one by address (plus an API key if Moonraker requires one), see its status and a live MJPEG camera (snapshots as a fallback), set nozzle and bed temperatures with material presets, home and jog the axes, set the part fan, send G-code from a console, trigger an emergency stop, pause, resume or cancel, and upload G-code with or without starting the print. So far this has been tested only against a Moonraker emulator, not on real hardware ([docs/KLIPPER.md](docs/KLIPPER.md)).
- **Model library:** thumbnails for STL, 3MF, OBJ and G-code from folders you choose, with search and live updates.
- **MCP for AI agents:** the `slicenv-mcp` stdio server, and an HTTP server built into the app that edits the open project live with shared undo ([docs/MCP.en.md](docs/MCP.en.md)).
- **Works with Claude 3D Builds (Experimental):** Claude designs the model, Slicenv gets it ready to print. The chat can lay the parts out on plates, change settings, slice and look at the layers, also while Slicenv runs in the tray (Linux and Windows). The address is the same for everyone and you sign in with a code from Slicenv. One connector can work with several of your computers. You can also run your own Cloudflare Worker instead. Only you can start a print ([docs/RELAY.md](docs/RELAY.md), in Ukrainian).

## Why Slicenv?

OrcaSlicer and Bambu Studio are excellent slicers, but their interfaces are heavy. Both are built on wxWidgets with an embedded WebKit and keep every vendor profile in memory. Slicenv keeps their slicing engines and replaces only the interface.

Slicenv 0.2.0, measured on 24 December 2026 on a Ryzen 7 7840HS with a Radeon 780M, with nothing else running; 3–5 runs each, median (min–max). The method and full tables are in [docs/BENCHMARK.md](docs/BENCHMARK.md):

| | Slicenv | Bambu Studio 2.7 | OrcaSlicer 2.4–2.5 |
|---|---:|---:|---:|
| Main window after launch | **0.2 s** | 1.4 s (1.3–1.4) | 0.8–4.0 s |
| Memory when idle (PSS) | **94–115 MB** | 968 MB (965–968) | 753–876 MB |
| Open a 3MF with 1 M triangles and 4 plates | **0.6 s** (0.5–0.7), **340 MB** (336–346) | 9.8 s (9.5–9.9), 1298 MB (1295–1311) | — |

There are also costs:
- **Slicing is slower.** Slicenv runs the engine as a separate process, so slicing takes longer than inside Bambu Studio itself: 0.7 s vs 0.5 s on a small plate, 2.7 s vs 0.8 s on the heavy one.
- **Orbiting uses more GPU.** The 3D view is read back from the GPU, so orbiting the camera costs about three times more GPU time than in Bambu Studio.
- **Large models take more memory than before.** The 1 M triangle project above needs 340 MB in 0.2.0, up from 285 MB in 0.1.8.

## FAQ

**Why can't Slicenv print through Bambu Cloud?**
Bambu Lab's network plugin accepts cloud print jobs only from software signed by Bambu Lab; anything else gets error `-26`. Slicenv cannot honestly get around this. To print over the internet, Slicenv hands the file to Bambu Connect. On your local network it prints directly in LAN mode. Status and camera over the cloud still work.

On Linux, where there is no Bambu Connect, you can choose the third-party open plugin Open Bamboo Networking (persano build) yourself. It prints without Developer Mode, but it contains a key extracted from Bambu's software, so use it at your own risk. Slicenv does not ship it: it either copies the copy you already installed in OrcaSlicer or downloads the persano release from GitHub with your consent ([docs/OPEN-PLUGIN.md](docs/OPEN-PLUGIN.md)).

**Do I need OrcaSlicer or Bambu Studio installed?**
Yes, one of them does the slicing, and the experimental Slicenv engine needs OrcaSlicer's profiles. If neither is installed, the first-run wizard can download an official build for you.

**Does Slicenv include the engines or the Bambu plugin?**
No. The engines (both AGPL-3.0) and the optional closed-source Bambu plugin are downloaded only when you ask for them.

## Platforms

| OS | Status |
|---|---|
| **Linux x86_64** (Wayland/X11) | Main platform. Packages tested on Arch, Fedora, Ubuntu, Debian, openSUSE and NixOS. |
| **Windows 10/11 x64** | Works and is tested on real hardware. Installer or portable zip. |
| **macOS** (Apple Silicon) | Experimental: the code is ported but not yet run on a real Mac. For Intel Macs, build from source. No Bambu Cloud ([docs/PORTING.md](docs/PORTING.md)). |

## Install

Download the latest release from [slicenv.borys.app](https://slicenv.borys.app) or [GitHub Releases](https://github.com/arximus88/slicenv/releases/latest).

| Channel | How |
|---|---|
| Linux: AppImage, tar.gz, .deb, .rpm | [Releases](https://github.com/arximus88/slicenv/releases/latest) |
| Arch Linux (AUR) | `yay -S slicenv-bin` (prebuilt) or `yay -S slicenv-git` (built from `main`) |
| Nix | `nix run github:arximus88/slicenv` |
| Windows 10/11 | installer `-windows-setup.exe` or portable `.zip` from [Releases](https://github.com/arximus88/slicenv/releases/latest) |
| macOS | `.dmg` / `.zip` from [Releases](https://github.com/arximus88/slicenv/releases/latest), not signed: see the release notes for the first launch |
| Flathub (`app.borys.slicenv`) | not available yet |

The packaging lives in [packaging/](packaging/README.md); publishing progress is tracked in [docs/PUBLISHING.md](docs/PUBLISHING.md).

## Build from source

You need:
- Rust 1.101.0 (pinned in `rust-toolchain.toml`; rustup installs it on the first `cargo` run);
- CMake 3.18+, a C++17 compiler and git. The first build fetches and compiles the Manifold geometry kernel, so it needs network access.
- System libraries on Linux:
  - **Debian/Ubuntu:**
    ```sh
    sudo apt-get install pkg-config cmake clang libzstd-dev libfontconfig-dev \
      libfreetype-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev
    ```
  - **Arch:**
    ```sh
    sudo pacman -S --needed base-devel cmake clang fontconfig freetype2 wayland libxkbcommon libx11 libxcb vulkan-icd-loader
    ```

```sh
cargo run --release                 # the app (crates/app is the default member)
cargo run --release -- model.3mf    # open a file directly
cargo build --release -p mcp        # the slicenv-mcp server
```

To build packages, use `tools/package.sh` on Linux, `tools/package-windows.ps1` on Windows and `tools/package-macos.sh` on macOS.

## Contributing

Issues and pull requests are welcome. Before opening a PR, run `bash .claude/skills/verify/verify.sh`. It checks translations, runs clippy with the CI allow-list and runs the tests with a temporary HOME; details are in [docs/TESTING.md](docs/TESTING.md).
- New Ukrainian UI strings need an English key appended to the end of `crates/app/locales/en.json`.
- Please don't run `cargo fmt --all` on the whole tree.
- Notes for AI coding agents are in [AGENTS.md](AGENTS.md).
- The full documentation index is [docs/INDEX.md](docs/INDEX.md).

## License

Slicenv is licensed under [AGPL-3.0-or-later](LICENSE). Third-party components are listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

Bambu Lab, Bambu Studio and Bambu Connect are trademarks of their respective owners, and OrcaSlicer is a project of its own team. These names are used only to identify compatible software and hardware.
