# The tester launcher (macOS)

A SwiftUI app for testers: pick your game folder once, pick a build, a preset or a few simple settings, and press Play. It drives the repository's own scripts and the built `baremetal` binary (`tools/macos/run-native.sh`, `run-summary.sh`, `tester-report.sh`, `lift-all.sh`, `baremetal translate --cache`); it does not reimplement them. It has no dependencies beyond the Xcode command line tools.

It is a Swift package, not a Cargo crate: the workspace's `Cargo.toml` excludes this folder.

## Build and open

```bash
apps/macos-launcher/build-app.sh          # builds "BareMetalVI Launcher.app" in apps/macos-launcher/build/
open "apps/macos-launcher/build/BareMetalVI Launcher.app"
```

`swift build` in this folder builds the bare executable for development. The app needs macOS 14 or newer.

If your game folder is in Downloads, Desktop or Documents, macOS asks once whether the launcher may read it. Allow it: the launcher and the game it starts read the folder; neither writes to it.

## The main screen

- **Presets** (the chips above Play): Play, Best picture, Max FPS, Ray tracing, Debug / tester, and Custom. A preset sets the simple settings and any further switches. Hover a chip to see every switch it sets. A preset whose switches the selected build does not have is greyed out. The shipped presets are the JSON files in [`presets/`](presets/); add one there to ship it. Your own presets (Settings → Switches → Save as preset) are kept in the launcher's settings.
- **Play / Stop.** Stop sends one SIGTERM to `run-native.sh`, which passes it to the game: the game wakes and drains its GPU work, frees the GPU memory it holds, and exits. The launcher never sends a second signal or SIGKILL.
- **Quick settings** (the sliders button): console profile, runtime, graphics, ray tracing, shader warm-up, audio, statistics overlay, memory and window. Each line says what it does; its arrow shows the exact flags or switches the current choice sets. Changing one makes the run "Custom". An option whose switch the build lacks is disabled. There is no frame cap or VSync switch in the runtime, so neither is offered.
- **Details drawer** (bottom, while and after a run): live FPS from the log's 64-frame counters, the log tail, then `run-summary.sh`, the run's screenshots and **Copy tester report**, which runs `tools/macos/tester-report.sh`, copies the issue body and shows the scrubbed `.gz` in Finder.

The background is drawn in code (three themes: Neon Sunset, Ocean Drive, Midnight Chrome). If your game folder's package config names a splash picture, the launcher shows it behind the scene, tinted with the theme, and shows the display name and logo from the same config. It reads them from your folder at run time; nothing of the game is in this repository or copied anywhere.

## Settings (the gear)

- **General**: game folder, build, runtime, console, mute, keep the game folder read-only during the run (the run starts under `sandbox-exec` with writes to the game folder denied; on by default), a window screenshot every N seconds (`screencapture`; macOS asks for Screen Recording permission the first time), the runtime's own window settings panel (`run-native.sh --settings`), and the theme.
- **Builds**: the repository clone, then a branch, an open pull request (`gh pr list`) or a local worktree. **Fetch and build** fetches, creates or updates a detached worktree under the launcher's folder (it refuses a worktree with local changes), and builds it under `nice -n 15`: `cargo build --release --locked --target x86_64-apple-darwin -p baremetal` for Rosetta, or `tools/macos/lift-all.sh <game folder> <lift folder>` and then a native `cargo build` for arm64. The table lists every checkout with a built binary, its commit, build date and runtimes.
- **Switches**: every `BAREMETAL_*` switch of the selected build, read from its `docs/switches.md` (generated from the registry), searchable and filterable by status, with its kind, default, on-rule and purpose. Bool switches are Default / On / Off (Off only where `0` turns them off); others take a value. A value set here wins over the quick settings.
- **Saves and cache**: the saves folder (`BAREMETAL_DATA_DIR`) and shader cache folder (`BAREMETAL_CACHE_DIR`), their sizes, **Warm the shader cache** (`baremetal translate --cache <game folder>`), cleaning the shader cache, and the size and cleaning of macOS's own GPU archive.
- **Runs**: every run started from the launcher with its build, runtime, switches, exit code, `run-summary.sh`, screenshots and the tester report.

The Wine route is not offered: the game no longer runs under Wine (`tools/macos/test-wine.sh` only runs the Windows tests).

## Where it keeps things

`~/Library/Application Support/BareMetalVI Launcher/`: `settings.json`, `runs.json`, `worktrees/` (branch and pull request checkouts), `lift/` (the recompiled title for the arm64 runtime: game-derived, never share it) and `shots/`. The window mode is written to the runtime's own settings folder (`~/Library/Application Support/BareMetalVI/WindowMode`), as `run-native.sh --settings` does.

## Test hooks

`--theme <neonSunset|oceanDrive|midnightChrome>`, `--page <general|builds|switches|storage|runs>` (opens Settings on that page) and `--appearance <dark|light|system>` set the look for screenshots. `--autoplay <seconds>` presses Play when the launcher is ready and Stop after that many seconds, through the same calls as the buttons.
