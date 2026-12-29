# iSonicRadar

An experimental **iRacing Proximity Radar** fusing **60Hz public telemetry (iRSDK)** with **7.1 spatial audio direction-of-arrival (Capon MVDR)**, built with a **Rust real-time core + React/TypeScript Tauri 2 overlay** and an **integrated 7.1 → 2.0 audio bridge**.

## Key Features

- **Telemetry + 7.1 Spatial Audio Fusion**: Combines iRacing's 60Hz longitudinal telemetry (`CarIdxLapDistPct`, `CarLeftRight`, `YawRate`, `LF/RFshockVel`) with 360° whitened Capon (MVDR) azimuth estimation from discrete 7.1 simulation audio to recover continuous lateral offsets, door-to-door clearance, and early overtake pull-out cues (~2s before spotter overlap).
- **Integrated 7.1 → 2.0 Audio Bridge**: Captures discrete 8-channel simulation audio from a 7.1 virtual cable, runs ~29 µs/tick DSP + EKF, and downmixes in real time (Standard ITU 2.0 or Binaural Headphone 3D + optional Blind-Spot Opponent Boost) back to your physical 2.0 headphones — leaving Discord, music, Spotter, and Voice Chat completely untouched.
- **RaceHub / EdgeOverlay-Style Circular HUD**: True 1:1 circular feathered transparent overlay with GT3 top-down silhouettes, curved amber/crimson proximity arcs, door-to-door overlap highlight, 360° sonic ring, and click-through locking.
- **Silent Standby Outside Driving**: Monitors iRacing's connection heartbeat, `IsOnTrack`, `IsInGarage`, `IsReplayPlaying`, and `SessionState` — automatically hides the floating HUD, skips DSP/EKF, and releases the audio output stream whenever you are not actively driving on track.
- **Cross-Platform Development & Replay**: Built-in Mock 7.1 simulator (runs natively on macOS & Windows) and one-click synchronized `telemetry.jsonl + 8ch 48kHz WAV` recorder & replay loader.
- **100% EAC Safe**: Pure external read-only shared memory (`Local\IRSDKMemMapFileName`) and OS-level audio capture — zero DLL injection or hooking.

## Architecture

```text
crates/isonic-core/     Pure Rust DSP (online solo ego calibration, rank-1 ego nulling,
                        6D whitening, 360° Capon MVDR), Multi-Target EKF, 7.1->2.0 Downmixer,
                        iRSDK binary shared-memory parser, BundleRecorder, and DataProviders:
                        - MockProvider (zero-sim macOS/Windows development)
                        - ReplayProvider (recorded Windows telemetry.jsonl + 7.1 WAV)
                        - WindowsLiveProvider (native Windows iRSDK + 7.1 capture)

crates/isonic-audio/    Cross-platform audio device enumeration, 8ch 7.1 capture input,
                        and lock-free 2.0 stereo bridge playback (CoreAudio / WASAPI via cpal)

src-tauri/              Tauri 2 desktop shell (Control Studio + Transparent Always-On-Top
                        Click-Through Overlay HUD) + local WebSocket server (ws://127.0.0.1:17420)

src/                    React + TypeScript Control Studio & Circular ProRadarOverlay HUD
```

## Download & Install (Windows)

Download the latest Windows installer (`iSonicRadar_x.y.z_x64-setup.exe` or `.msi`) from the [GitHub Releases](https://github.com/geekerlw/iSonicRadar/releases) page.

### Windows iRacing Audio Setup
1. Keep your normal **2.0 headphones/DAC** as the Windows Default Playback Device (Discord, Spotify, iRacing Spotter, and Voice Chat stay untouched).
2. Point **only** iRacing `Options → Sound → Simulation` to a **7.1 Virtual Audio Cable** (e.g., VB-Audio Hi-Fi Cable / VoiceMeeter VAIO configured to **7.1 Surround, 48kHz** in `mmsys.cpl`).
3. Launch **iSonicRadar**, select your 7.1 virtual cable under **7.1 Virtual Capture Input** and your headset under **2.0 Physical Output Device**.
4. Switch Provider to **Win Live** and click **🔊 Start 7.1 → 2.0 Audio**. The HUD stays hidden until you click **Drive** and enter the track.
5. Optionally click **⏺ Record 7.1 + Telemetry** to save a synchronized bundle (`recordings/session_xxx/`) for offline Replay tuning.

## Local Development (macOS / Windows)

```bash
# Install frontend dependencies
npm install

# Run full Tauri 2 desktop app (Mock 7.1 Sim + CoreAudio/WASAPI bridge + Transparent HUD)
npm run tauri:dev

# Run Rust core unit & accuracy benchmark tests
cargo test --workspace --release -- --nocapture

# Build production installer locally
npm run tauri:build
```

## Release Workflow

Pushing a semantic version tag (`v*`, e.g. `v0.1.0`) triggers `.github/workflows/release.yml` on `windows-latest`, which runs tests, builds the Windows x64 NSIS (`.exe`) and WiX (`.msi`) installers via `tauri-apps/tauri-action`, and publishes them automatically to GitHub Releases.
