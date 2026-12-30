# iSonicRadar

A lightweight **iRacing Proximity Radar** fusing **60Hz public telemetry (iRSDK)** with **7.1 spatial audio direction-of-arrival**, built with a **Rust real-time core + React/TypeScript Tauri 2 overlay** and an **always-on 7.1 → 2.0 audio bridge**.

## Key Features

- **Native iRacing Transparent HUD**: Zero-backdrop native iRacing radar aesthetic (`50%` default opacity), centered near the top of the screen, automatically fading completely invisible when no cars are nearby or when off-track.
- **Direct On-Overlay Editing (`Alt+Shift+R`)**: Press `Alt+Shift+R` anytime in-game (or pick **编辑雷达布局** from the System Tray) to drag position, scroll-wheel resize, adjust opacity/range, or reset Top-Center directly on the HUD — then lock back to click-through with `Esc` or `Alt+Shift+R`.
- **System Tray Background App**: Runs silently in the System Tray on launch. Right-click the tray icon to open the clean Motorsport Carbon & Titanium Settings window, toggle HUD edit mode, or mute/unmute audio. Developer tools (Mock / Recording / Replay scrubber) are hidden behind `--debug` / `--replay <path>`.
- **Automatic 7.1 Driver Setup & Always-On 7.1 → 2.0 Bridge**: The Windows NSIS installer bundles WHQL-signed **VB-Audio Virtual Cable** and automatically pre-configures Windows CoreAudio endpoints to **7.1 Surround (8ch 48kHz)** plus non-loopback physical headphone auto-binding. The bridge stays alive even in iRacing menus/loading so game audio never cuts out, while Discord, Spotter, and Voice Chat remain completely untouched.
- **Telemetry-First + 3-Band High-Frequency Engine DSP**: Combines 60Hz iRSDK telemetry (`CarIdxLapDistPct`, `CarLeftRight`, `CarIdxPosition`, `CarIdxTrackSurface`, `LatAccel`, `PlayerTrackSurfaceMaterial`, shock velocity) with 3-band high-frequency spatial audio (`240–1600 / 1600–4200 / 4200–9500 Hz`, `0.16s` zero-warmup calibration), 2×2 rolling-start formation stability, and a 2D rigid-body non-overlap solver (~43 µs/tick).
- **100% EAC Safe**: Pure external read-only shared memory (`Local\IRSDKMemMapFileName`) and OS-level audio capture — zero DLL injection or hooking.

## Architecture

```text
crates/isonic-core/     Pure Rust 3-band spatial DSP (instant online calibration, coherent
                        cross-subtraction, inverse-VBAP DOA), telemetry-first EKF & 2D
                        non-overlap solver, 7.1->2.0 Downmixer, iRSDK shared-memory parser,
                        BundleRecorder, and DataProviders (Mock / Replay / WindowsLive)

crates/isonic-audio/    Cross-platform audio device enumeration, 8ch 7.1 capture input,
                        and lock-free 2.0 stereo bridge playback (CoreAudio / WASAPI via cpal)

src-tauri/              Tauri 2 System Tray background shell, native Windows global hotkey
                        (Alt+Shift+R), automatic VB-CABLE 7.1 setup, click-through Overlay HUD,
                        and local WebSocket server (ws://127.0.0.1:17420)

src/                    React + TypeScript Production Settings UI, Debug Studio (`--debug`),
                        and transparent iRacing Native ProRadarOverlay HUD
```

## Download & Install (Windows)

Download the latest Windows installer (`iSonicRadar_x.y.z_x64-setup.exe` or `.msi`) from the [GitHub Releases](https://github.com/geekerlw/iSonicRadar/releases) page.

### Windows iRacing Setup
1. Run `iSonicRadar_x.y.z_x64-setup.exe` (automatically installs VB-CABLE and configures **7.1 Surround, 8ch 48kHz**; reboot once if newly installing the driver).
2. Keep your physical **2.0 headphones/DAC** as the Windows Default Playback Device.
3. In **iRacing → Options → Sound**, set **Simulation** to `CABLE Input (VB-Audio Virtual Cable)` (keep Spotter & Voice Chat on your physical headset).
4. Launch **iSonicRadar** — it runs quietly in the System Tray with 7.1 → 2.0 bridging enabled automatically. Press **`Alt+Shift+R`** on track to position/size the HUD.

## Local Development (macOS / Windows)

```bash
# Install frontend dependencies
npm install

# Run production tray app locally
npm run tauri:dev

# Run with Developer / Mock / Replay / Recording Studio enabled
npm run tauri:debug
# Or pass flags directly to the binary:
#   iSonicRadar --debug
#   iSonicRadar --replay path/to/recordings/session_xxx

# Run Rust core unit & accuracy benchmark tests
cargo test --workspace --release -- --nocapture

# Build production installer locally
npm run tauri:build
```

## Release Workflow

Pushing a semantic version tag (`v*`, e.g. `v0.3.0`) triggers `.github/workflows/release.yml` on `windows-latest`, which runs tests, bundles the WHQL-signed VB-CABLE driver + 7.1 auto-config script, builds the Windows x64 NSIS (`.exe`) and WiX (`.msi`) installers via `tauri-apps/tauri-action`, and publishes them automatically to GitHub Releases.
