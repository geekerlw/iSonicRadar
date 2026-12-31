<div align="center">

<img src="src-tauri/icons/128x128@2x.png" width="96" height="96" alt="iSonicRadar Logo" />

# iSonicRadar

**The 2D Spatial-Audio + Telemetry Proximity Radar for iRacing**

*Know exactly how much room you have door-to-door on a single screen — without DLL injection, memory hacks, or losing your headphone audio.*

[![CI](https://github.com/geekerlw/iSonicRadar/actions/workflows/ci.yml/badge.svg)](https://github.com/geekerlw/iSonicRadar/actions/workflows/ci.yml)
[![Release](https://github.com/geekerlw/iSonicRadar/actions/workflows/release.yml/badge.svg)](https://github.com/geekerlw/iSonicRadar/actions/workflows/release.yml)
[![Latest Release](https://img.shields.io/github/v/release/geekerlw/iSonicRadar?color=e11d48&label=download)](https://github.com/geekerlw/iSonicRadar/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-Core%20DSP%20%2B%20IMM-orange?logo=rust)](crates/isonic-core)
[![Tauri 2](https://img.shields.io/badge/Tauri%202-React%20%2B%20TS-38bdf8?logo=tauri)](src-tauri)
[![EAC Safe](https://img.shields.io/badge/Anti--Cheat-100%25%20EAC%20Safe-22c55e)](#safety--fair-play)
[![Platform](https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078d6?logo=windows)](#quick-start-windows)

[Download Latest Installer](https://github.com/geekerlw/iSonicRadar/releases/latest) · [How It Works](#-how-it-works) · [Quick Start](#-quick-start-windows) · [Benchmarks](#-verified-benchmarks) · [Local Dev](#-local-development--replay-testing)

</div>

---

## Why iSonicRadar?

iRacing deliberately does **not** expose opponents' lateral coordinates (`dx`) in its public telemetry SDK — only longitudinal spline distance (`CarIdxLapDistPct`) and the coarse spotter flag (`CarLeftRight`). That means every traditional iRacing overlay can only tell you *"a car is somewhere on your left"*, leaving single-screen drivers blind to whether there is **0.3 m** or **2.5 m** of room beside their door.

**iSonicRadar** solves this using physics that iRacing **already outputs legitimately**:

> **60 Hz iRSDK longitudinal distance (`dy`)** + **7.1 XAudio2 surround direction-of-arrival (`θ`)** + **3-State IMM Bayesian tracking** = **real-time 2D proximity radar with door-gap awareness**, running in **~60 µs per tick** (~0.36% of a 60 Hz frame) with an **always-on 7.1 → 2.0 headphone bridge** so your game audio never cuts out.

---

## ✨ Key Features

| Feature | What It Does |
|---|---|
| **🎯 Pure-Geometric 2D Lateral Ranging** | Fuses 60 Hz `CarIdxLapDistPct` (`dy`) with empirically calibrated **Microsoft X3DAudio `±45°` cardioid DOA (`θ`)** and emitter/ear geometry (`y_exhaust ≈ 1.15 m`, LHD/RHD/center `x_head` auto-inferred from iRacing YAML). **Zero volume-to-distance guessing** — throttle lifts and downshifts never make cars jump laterally. |
| **🧠 3-State IMM (`Left / Center / Right`) Tracker** | Decoupled longitudinal EKF + 3 lane-conditioned 2×2 lateral EKFs unify `CarLeftRight`, X3DAudio bearing, Ego IMU lateral weave (`a_lat − v·ψ̇`), and mutual exclusion as Bayesian likelihoods. No hard side-lock traps, no single-tick 2 m teleports, and smooth recovery if an initial side estimate is ever challenged. |
| **🔇 3-Band Coherent 7×7 Cross-Spectral DSP** | Separates opponents from Ego cockpit/curb noise across `320–1600 / 1600–4200 / 4200–9500 Hz` with turning-regime (`Left / Straight / Right`) online Ego baseline calibration, empirical CFAR thresholding, and quiet-channel order-statistic scaling (preserves centered rear cars at `180°`). |
| **🎧 Always-On 7.1 → 2.0 Audio Bridge** | Captures iRacing's 8-channel 7.1 output from a virtual audio cable and downmixes it in real time (Standard Stereo or Binaural Headphone with ITD + head-shadowing) to your physical 2.0 headphones/DAC. Stays alive in menus/replays while leaving **Discord, Spotter, and Voice Chat untouched**. |
| **🏎️ Native iRacing Transparent HUD** | Zero-backdrop flat motorsport radar (`50%` default opacity), centered at the top of the screen, **100% invisible when clear or off-track**. Honest visual confidence: unconfirmed distant/ambiguous cars render translucent & dashed without door-gap labels. |
| **⌨️ Direct In-Game Layout Editing (`Alt+Shift+R`)** | Press **`Alt+Shift+R`** on track (or use the System Tray menu) to drag position, scroll-wheel resize, tweak opacity/range, or reset Top-Center directly on the overlay — press `Esc` or `Alt+Shift+R` again to lock click-through. |
| **⚡ One-Click Windows Installer** | Bundles WHQL-signed **VB-Audio Virtual Cable** and automatically configures Windows CoreAudio endpoints to **7.1 Surround (8ch 48 kHz)** plus non-loopback physical headphone auto-binding and `app.ini` surround verification. |

---

## 🔬 How It Works

```mermaid
flowchart LR
    subgraph iRacing["iRacing (Zero Injection)"]
        SHM["iRSDK Shared Memory<br/>60 Hz Telemetry + YAML"]
        XA["XAudio2 7.1 Surround<br/>8ch 48 kHz → CABLE Input"]
    end

    subgraph Core["Rust Real-Time Engine (~60 µs/tick)"]
        DSP["3-Band 7×7 Cross-Spectral DSP<br/>Regime Ego Baseline + CFAR<br/>X3DAudio ±45° Cardioid DOA"]
        IMM["3-State IMM Tracker<br/>{Left, Center, Right} 2×2 EKFs<br/>Ego IMU Weave + 2×2 Formation"]
        BR["Lock-Free 7.1 → 2.0 Bridge<br/>Binaural ITD / Stereo Downmix"]
    end

    subgraph UX["Desktop Experience (Tauri 2)"]
        HUD["Transparent Click-Through HUD<br/>Native iRacing Style (Alt+Shift+R)"]
        HP["Your 2.0 Headphones / DAC<br/>(Discord & Spotter Untouched)"]
    end

    SHM --> DSP
    SHM --> IMM
    XA --> DSP
    XA --> BR
    DSP -->|"Azimuth θ, SNR, Coherence"| IMM
    IMM -->|"60 Hz WebSocket"| HUD
    BR -->|"Low-Latency 2.0 Audio"| HP
```

### Why Angle Triangulation Beats Audio Volume
In iRacing, an opponent's engine volume swings by **15–20 dB** whenever they lift off the throttle, brake, or downshift. Volume-based distance estimators turn every throttle lift into a 2–3 m lateral jump.

By contrast, **azimuth `θ`** is computed from the **relative ratio & cross-correlation across the 7 directional channels (`FL, FR, FC, BL, BR, SL, SR`)**, which is invariant to engine volume. Combined with telemetry longitudinal distance `dy`, exhaust offset `y_exhaust ≈ 1.15 m`, and driver ear offset `x_head`:

$$d_x \approx (d_y - y_{\text{exhaust}}) \cdot \tan(\theta) + x_{\text{head}} - \frac{1}{2}\kappa(d_y - y_{\text{exhaust}})^2$$

Even at exact door-to-door (`dy = 0 m`), `y_sound = -1.15 m ≠ 0`, yielding ~`16°` of volume-independent angular separation between a tight `0.3 m` squeeze and a wide `2.5 m` gap. Across the brief `~0.2 s` broadside crossing (`dy ≈ +1.15 m`), unclamped Ego IMU weave (`a_lat − v·ψ̇_smooth`) smoothly bridges `dx`.

---

## 📊 Verified Benchmarks

Every tracker change is gated against both our 5-scenario synthetic benchmark and a fixed-threshold regression suite ([`scripts/replay_regress.py`](scripts/replay_regress.py)) evaluated on real recorded 48 kHz 8-channel iRacing sessions:

| Metric | v0.4.0 (3-State IMM + X3DAudio DSP) | Notes |
|---|---:|---|
| **Mock Side-by-Side MAE (`|dy| ≤ 4.6 m`)** | **`0.135 m`** | 5-scenario 60 Hz benchmark (`Left`, `Right`, `Curb`, `Corner`, `3-Wide`) |
| **Mock Close-Range MAE (`|dy| ≤ 18 m`)** | **`0.889 m`** | Includes distant unconfirmed approach phases |
| **Curb Strike False Alarms** | **`0`** | Multi-band shock + surface material gating |
| **Real Replay `CAR_LEFT` Side Accuracy** | **`100.0%`** | `907/907` ticks on real 8ch race session (`session_1798558793`) |
| **Real Replay Side Flips (Race / Pace)** | **`0 / 0`** | Zero mid-overtake or pace-lap hairpin flips across both recordings |
| **Real Replay Solo False Peak Rate** | **`3.11%`** | Down from `66.6%` LHD cockpit bias prior to regime covariance |
| **Real Replay Far-Car Phantom Drift** | **`1.98%`** | Unconfirmed distant cars stay calm & dashed near center |
| **Real Replay Single-Tick Jumps (`>0.25 m`)** | **`0` (pace) / `10` (race)** | Max step `0.24–0.29 m` (down from `2.16–4.37 m`) |
| **Core DSP + IMM Compute Time** | **`~60 µs / tick`** | ~0.36% of a 16.67 ms 60 Hz frame |

> **Honest Limitations**: Because iRacing does not expose opponent `dx`, distant cars (`>8–10 m`) without audible engine signature cannot be placed laterally with certainty and are intentionally rendered translucent/dashed near center. In tight same-side multi-car packs, the louder/closer engine dominates the acoustic peak while the secondary car relies on `CarLeftRight` and mutual exclusion.

---

## 🚀 Quick Start (Windows)

### 1. Download & Install
Grab the latest **`iSonicRadar_x.y.z_x64-setup.exe`** from [GitHub Releases](https://github.com/geekerlw/iSonicRadar/releases/latest) and run it.
- The installer automatically installs the bundled WHQL-signed **VB-Audio Virtual Cable** and configures its Windows CoreAudio endpoints to **7.1 Surround (8ch, 48 kHz)**.
- **Reboot once** if this is your first time installing VB-CABLE.

### 2. Configure iRacing Sound (One-Time)
1. Keep your physical **2.0 headphones / DAC** as the **Windows Default Playback Device** (so Discord, Chrome, Spotter, and Voice Chat stay completely untouched).
2. In **iRacing → Options → Sound**:
   - **Simulation Output**: `CABLE Input (VB-Audio Virtual Cable)`
   - **Audio API**: `XAudio2`
   - **Speaker Configuration**: `Surround` (7.1)
   - **Spotter & Voice Chat**: keep on your physical headphones.

### 3. Race!
- Launch **iSonicRadar** — it starts quietly in the **Windows System Tray** with the 7.1 → 2.0 headphone bridge active automatically.
- Right-click the tray icon → **Settings** to verify the hardware signal chain shows **`CABLE Input ✓`** → **`VB-CABLE (8ch)`** → **your physical headset**.
- Press **`Alt+Shift+R`** anytime on track to drag, scroll-resize, or adjust HUD opacity/range, then press `Esc` or `Alt+Shift+R` to lock back to click-through.

---

## 🛡️ Safety & Fair Play

- **100% External & Read-Only**: Reads only iRacing's official public shared memory (`Local\IRSDKMemMapFileName`) and standard OS-level WASAPI audio capture (`cpal`).
- **Zero Injection / Zero Hooking**: No DLL injection, no game memory modification, no graphics API hooking — completely compatible with Easy Anti-Cheat (EAC).

---

## 🏗️ Repository Architecture

```text
iSonicRadar/
├── crates/
│   ├── isonic-core/        # Pure Rust engine: 3-band 7×7 cross-spectral DSP, X3DAudio VBAP,
│   │                       # 3-State IMM tracker, 7.1→2.0 downmixer, iRSDK binary parser,
│   │                       # Mock/Replay/WindowsLive providers, BundleRecorder, replay analyzers
│   └── isonic-audio/       # Cross-platform WASAPI/CoreAudio 8ch capture & lock-free 2.0 output
├── src-tauri/              # Tauri 2 System Tray shell, global hotkey (Alt+Shift+R),
│                           # bundled VB-CABLE 7.1 auto-config, transparent overlay, WS server
├── src/                    # React + TypeScript Native iRacing HUD, Carbon/Titanium Settings UI,
│                           # and hidden Debug/Replay Studio (--debug)
├── scripts/                # Fixed-threshold replay regression gate (replay_regress.py)
└── .github/workflows/      # Automated CI (Windows/macOS/Web) & tagged Windows NSIS/MSI releases
```

---

## 🛠️ Local Development & Replay Testing

Works natively on **macOS** (with built-in 5-scenario Mock & real Replay playback) and **Windows** (live iRacing + WASAPI):

```bash
# 1. Install frontend dependencies
npm install

# 2. Run production System Tray app locally
npm run tauri:dev

# 3. Launch with Debug / Mock / Replay / 8ch Recording Studio enabled
npm run tauri:debug
# Or pass CLI flags directly to the built binary:
#   iSonicRadar --debug
#   iSonicRadar --replay path/to/recordings/session_xxx

# 4. Run Rust unit tests, IMM property tests, and Mock accuracy benchmark
cargo test --workspace --release -- --nocapture

# 5. Run strict Clippy lints & frontend production build
cargo clippy --workspace --all-targets
npm run build

# 6. Run real-replay regression gate (when local recordings/ bundles are present)
python3 scripts/replay_regress.py
```

### Contributing Real Recordings
Real 8-channel recordings (especially **right-side overtakes (`CarRight`)**, **3-wide battles**, and **different car classes** like GT3 / Formula / Oval) help improve the DSP & IMM calibration dramatically. Launch with `--debug` to record a short session bundle (`telemetry.jsonl` + `audio_71.wav`) and test it with:

```bash
cargo run --release -p isonic-core --example analyze_replay -- recordings/session_xxx
```

---

<div align="center">

Built with ❤️ in Rust & TypeScript for single-screen sim racers.

*If iSonicRadar saved your SR in a door-to-door battle, consider dropping a ⭐ on the repo!*

</div>
