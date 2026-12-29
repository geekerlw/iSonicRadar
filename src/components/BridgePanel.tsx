import type {
  AppStatus,
  AudioDeviceInfo,
  BridgeConfig,
  DownmixMode,
  MockScenario,
  OverlayConfig,
  OverlayStyle,
  ProviderKind,
  ReplayBundleInfo,
  VirtualCableStatus,
} from "../types/radar";

interface Props {
  status: AppStatus;
  overlayConfig: OverlayConfig;
  outputDevices: AudioDeviceInfo[];
  inputDevices: AudioDeviceInfo[];
  recordings: ReplayBundleInfo[];
  vbcable: VirtualCableStatus | null;
  vbcableMessage: string | null;
  installingDriver: boolean;
  isTauri: boolean;
  onUpdateBridge: (cfg: BridgeConfig) => void;
  onUpdateOverlayConfig: (partial: Partial<OverlayConfig>) => void;
  onSetProvider: (p: ProviderKind) => void;
  onSetScenario: (s: MockScenario) => void;
  onResetCalibration: () => void;
  onToggleRecording: (start: boolean) => void;
  onLoadReplay: (path: string) => void;
  onRefreshRecordings: () => void;
  onToggleOverlay: (v: boolean) => void;
  onSetClickThrough: (v: boolean) => void;
  onSetAutoHideStandby: (v: boolean) => void;
  onSetOverlaySize: (size: number) => void;
  onCenterOverlay: () => void;
  onRefreshDevices: () => void;
  onInstallVirtualCable: () => void;
  onOpenSoundPanel: (tab: 0 | 1) => void;
}

const SCENARIOS: { id: MockScenario; label: string }[] = [
  { id: "sim_disconnected", label: "0. Sim Off (Silent)" },
  { id: "in_garage_menu", label: "0. Garage (Standby)" },
  { id: "full_cycle", label: "Full 42s Cycle" },
  { id: "solo_calibration", label: "1. Solo Calib" },
  { id: "left_overtake", label: "2. Left Overtake" },
  { id: "curb_disturbance", label: "3. Curb Strike" },
  { id: "right_corner_battle", label: "4. Right Corner" },
  { id: "three_wide_battle", label: "5. 3-Wide" },
];

const STYLES: { id: OverlayStyle; label: string }[] = [
  { id: "edge_minimal", label: "Edge Minimal" },
  { id: "racehub_pro", label: "RaceHub Pro" },
  { id: "sonic_telemetry", label: "Sonic Pro" },
];

export function BridgePanel({
  status,
  overlayConfig,
  outputDevices,
  inputDevices,
  recordings,
  vbcable,
  vbcableMessage,
  installingDriver,
  isTauri,
  onUpdateBridge,
  onUpdateOverlayConfig,
  onSetProvider,
  onSetScenario,
  onResetCalibration,
  onToggleRecording,
  onLoadReplay,
  onRefreshRecordings,
  onToggleOverlay,
  onSetClickThrough,
  onSetAutoHideStandby,
  onSetOverlaySize,
  onCenterOverlay,
  onRefreshDevices,
  onInstallVirtualCable,
  onOpenSoundPanel,
}: Props) {
  const cfg = status.bridge_config;

  const patchBridge = (partial: Partial<BridgeConfig>) => {
    onUpdateBridge({ ...cfg, ...partial });
  };

  return (
    <div className="bridge-stack">
      {status.last_error && <div className="error-banner">{status.last_error}</div>}

      {/* 1. Overlay HUD Appearance & Controls */}
      <div className="panel">
        <div className="panel-head">
          <span>Overlay HUD Style & Window</span>
          <span className="pill ok">{overlayConfig.range_m}m Scope</span>
        </div>

        <div className="bridge-primary-row">
          <button
            className={status.overlay_visible ? "btn danger" : "btn primary"}
            disabled={!isTauri}
            onClick={() => onToggleOverlay(!status.overlay_visible)}
          >
            {status.overlay_visible ? "Hide HUD" : "Show HUD"}
          </button>
          <button
            className={status.overlay_click_through ? "btn warn-btn" : "btn ghost"}
            disabled={!isTauri || !status.overlay_visible}
            onClick={() => onSetClickThrough(!status.overlay_click_through)}
          >
            {status.overlay_click_through ? "🔒 Click-Through" : "🔓 Draggable"}
          </button>
          <button
            className="btn ghost"
            disabled={!isTauri}
            onClick={onCenterOverlay}
            title="Center floating HUD on screen"
          >
            🎯 Center
          </button>
        </div>

        <div className="field-grid">
          <label className="field">
            <span>
              HUD Size <b>{status.overlay_layout.size}px</b>
              {status.overlay_layout.x !== null && status.overlay_layout.y !== null && (
                <span className="muted-txt" style={{ marginLeft: 8 }}>
                  pos ({status.overlay_layout.x}, {status.overlay_layout.y})
                </span>
              )}
            </span>
            <input
              type="range"
              min={200}
              max={560}
              step={8}
              disabled={!isTauri}
              value={status.overlay_layout.size}
              onChange={(e) => onSetOverlaySize(parseInt(e.target.value, 10))}
            />
          </label>
          <div className="field">
            <span>Visual Preset</span>
            <div className="seg-group">
              {STYLES.map((st) => (
                <button
                  key={st.id}
                  className={overlayConfig.style === st.id ? "seg active" : "seg"}
                  onClick={() => onUpdateOverlayConfig({ style: st.id })}
                >
                  {st.label}
                </button>
              ))}
            </div>
          </div>

          <div className="slider-pair">
            <div className="field">
              <span>Range</span>
              <div className="seg-group">
                {[10, 14, 20].map((r) => (
                  <button
                    key={r}
                    className={overlayConfig.range_m === r ? "seg active" : "seg"}
                    onClick={() => onUpdateOverlayConfig({ range_m: r })}
                  >
                    {r}m
                  </button>
                ))}
              </div>
            </div>
            <label className="field">
              <span>
                Opacity <b>{Math.round(overlayConfig.opacity * 100)}%</b>
              </span>
              <input
                type="range"
                min={0.4}
                max={1.0}
                step={0.05}
                value={overlayConfig.opacity}
                onChange={(e) => onUpdateOverlayConfig({ opacity: parseFloat(e.target.value) })}
              />
            </label>
          </div>

          <div className="toggle-row">
            <label
              className="check-pill"
              title="Automatically hide Overlay HUD and keep engine silent when iRacing is closed, in menu, garage, or replay"
            >
              <input
                type="checkbox"
                checked={status.auto_hide_when_not_driving}
                onChange={(e) => onSetAutoHideStandby(e.target.checked)}
              />
              仅驾驶时展示
            </label>
            <label className="check-pill">
              <input
                type="checkbox"
                checked={overlayConfig.auto_fade}
                onChange={(e) => onUpdateOverlayConfig({ auto_fade: e.target.checked })}
              />
              Auto-Fade Clear
            </label>
            <label className="check-pill">
              <input
                type="checkbox"
                checked={overlayConfig.show_sonic_ring}
                onChange={(e) => onUpdateOverlayConfig({ show_sonic_ring: e.target.checked })}
              />
              Sonic Ring
            </label>
            <label className="check-pill">
              <input
                type="checkbox"
                checked={overlayConfig.show_clearance}
                onChange={(e) => onUpdateOverlayConfig({ show_clearance: e.target.checked })}
              />
              Door Gap
            </label>
          </div>
        </div>
      </div>

      {/* 2. Plan 1: 7.1 -> 2.0 Real-Time Audio Bridge */}
      <div className="panel">
        <div className="panel-head">
          <span>7.1 → 2.0 Audio Bridge</span>
          <span className={cfg.muted ? "pill warn" : "pill ok"}>
            {cfg.muted ? "MUTED" : "LIVE"}
          </span>
        </div>

        <div className="bridge-primary-row">
          <button
            className={cfg.muted ? "btn primary" : "btn danger"}
            onClick={() => patchBridge({ enabled: true, muted: !cfg.muted })}
          >
            {cfg.muted ? "🔊 Start 7.1 → 2.0 Audio" : "🔇 Mute Bridge"}
          </button>
          <button className="btn ghost" onClick={onResetCalibration}>
            Re-Calib Ego
          </button>
        </div>

        <div className="field-grid">
          <div className="field">
            <span>Downmix Engine</span>
            <div className="seg-group">
              {(
                [
                  ["binaural_headphone", "Binaural 3D"],
                  ["standard_stereo", "Standard ITU 2.0"],
                ] as [DownmixMode, string][]
              ).map(([mode, label]) => (
                <button
                  key={mode}
                  className={cfg.downmix_mode === mode ? "seg active" : "seg"}
                  onClick={() => patchBridge({ downmix_mode: mode })}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          <label className="field">
            <span>
              7.1 Virtual Capture Input (Live Mode){" "}
              {isTauri && (
                <button className="link-btn" onClick={onRefreshDevices}>
                  Refresh
                </button>
              )}
              {status.active_input_71_channels > 0 && (
                <span
                  className={status.active_input_71_channels >= 6 ? "pill ok" : "pill warn"}
                  style={{ marginLeft: 6 }}
                >
                  {status.active_input_71_channels >= 6
                    ? `${status.active_input_71_channels}ch OK`
                    : `${status.active_input_71_channels}ch (请在 mmsys.cpl 设为 8ch)`}
                </span>
              )}
            </span>
            <select
              value={cfg.input_71_device_name ?? ""}
              onChange={(e) =>
                patchBridge({ input_71_device_name: e.target.value ? e.target.value : null })
              }
            >
              <option value="">Auto-Select 7.1 Virtual Cable</option>
              {inputDevices.map((d) => (
                <option key={d.name} value={d.name}>
                  {d.name} ({d.channels}ch · {d.sample_rate / 1000}kHz)
                  {d.is_default ? " ★" : ""}
                </option>
              ))}
            </select>
          </label>

          <label className="field">
            <span>2.0 Physical Output Device</span>
            <select
              value={cfg.output_device_name ?? ""}
              onChange={(e) =>
                patchBridge({ output_device_name: e.target.value ? e.target.value : null })
              }
            >
              <option value="">System Default 2.0 Output</option>
              {outputDevices.map((d) => (
                <option key={d.name} value={d.name}>
                  {d.name} ({d.channels}ch · {d.sample_rate / 1000}kHz)
                  {d.is_default ? " ★" : ""}
                </option>
              ))}
            </select>
          </label>

          <div className="slider-pair">
            <label className="field">
              <span>
                Volume <b>{Math.round(cfg.master_gain * 100)}%</b>
              </span>
              <input
                type="range"
                min={0}
                max={1.25}
                step={0.05}
                value={cfg.master_gain}
                onChange={(e) => patchBridge({ master_gain: parseFloat(e.target.value) })}
              />
            </label>
            <label className="field">
              <span>
                Opp Boost <b>+{Math.round(cfg.opponent_boost * 100)}%</b>
              </span>
              <input
                type="range"
                min={0}
                max={1.2}
                step={0.05}
                value={cfg.opponent_boost}
                onChange={(e) => patchBridge({ opponent_boost: parseFloat(e.target.value) })}
              />
            </label>
          </div>

          {/* Built-in Bundled 7.1 Virtual Cable Driver Manager */}
          {isTauri && (
            <div className="driver-box">
              <div className="driver-head">
                <span>7.1 虚拟声卡驱动 (VB-CABLE)</span>
                <span
                  className={
                    vbcable?.ready_71
                      ? "pill ok"
                      : vbcable?.detected
                        ? "pill warn"
                        : "pill"
                  }
                >
                  {vbcable?.ready_71
                    ? `✓ 就绪 (${vbcable.channels}ch)`
                    : vbcable?.detected
                      ? `已安装 (${vbcable.channels}ch · 需设7.1)`
                      : "未安装"}
                </span>
              </div>
              <div className="bridge-primary-row" style={{ marginBottom: 0 }}>
                <button
                  className={vbcable?.detected ? "btn ghost" : "btn primary"}
                  disabled={!status.windows_live_supported || installingDriver}
                  onClick={onInstallVirtualCable}
                  title={
                    status.windows_live_supported
                      ? "一键静默安装内置 WHQL 签名 VB-Audio Virtual Cable"
                      : "仅限 Windows（macOS 请使用 Mock 或 BlackHole）"
                  }
                >
                  {installingDriver
                    ? "安装中..."
                    : vbcable?.detected
                      ? "重装内置虚拟声卡"
                      : "⚡ 一键安装 7.1 虚拟声卡"}
                </button>
                <button
                  className="btn ghost"
                  disabled={!status.windows_live_supported}
                  onClick={() => onOpenSoundPanel(0)}
                  title="打开 Windows 播放设备面板，将 CABLE Input 配置为 7.1 环绕"
                >
                  ⚙ 播放(设7.1)
                </button>
                <button
                  className="btn ghost"
                  disabled={!status.windows_live_supported}
                  onClick={() => onOpenSoundPanel(1)}
                  title="打开 Windows 录制设备面板，将 CABLE Output 设为 8声道 48000Hz"
                >
                  ⚙ 录制(设8ch)
                </button>
              </div>
              {vbcableMessage && <div className="hint-line">{vbcableMessage}</div>}
            </div>
          )}
        </div>
      </div>

      {/* 3. Data Provider + Synced 7.1 Bundle Recorder & Replay */}
      <div className="panel">
        <div className="panel-head">
          <span>Provider · Record · Replay</span>
          <span className="pill">{status.provider.toUpperCase()}</span>
        </div>

        <div className="seg-group" style={{ marginBottom: 8 }}>
          <button
            className={status.provider === "mock" ? "seg active" : "seg"}
            onClick={() => onSetProvider("mock")}
          >
            Mock 7.1
          </button>
          <button
            className={status.provider === "replay" ? "seg active" : "seg"}
            onClick={() => onRefreshRecordings()}
            disabled={recordings.length === 0 && status.provider !== "replay"}
          >
            Replay ({recordings.length})
          </button>
          <button
            className={status.provider === "windows_live" ? "seg active" : "seg"}
            onClick={() => onSetProvider("windows_live")}
          >
            Win Live {!status.windows_live_supported && "(Win)"}
          </button>
        </div>

        {/* One-Click Synced 7.1 WAV + Telemetry Recorder */}
        <div className="bridge-primary-row">
          <button
            className={status.is_recording ? "btn danger" : "btn ghost"}
            onClick={() => onToggleRecording(!status.is_recording)}
          >
            {status.is_recording
              ? `⏹ Stop Rec (${status.recording_seconds.toFixed(1)}s)`
              : "⏺ Record 7.1 + Telemetry"}
          </button>
          {recordings.length > 0 && (
            <select
              className="replay-select"
              value={
                recordings.find((r) => r.name === status.active_replay_name)?.path ?? ""
              }
              onChange={(e) => {
                if (e.target.value) onLoadReplay(e.target.value);
              }}
            >
              <option value="">Load Saved Replay...</option>
              {recordings.map((r) => (
                <option key={r.path} value={r.path}>
                  {r.name} ({r.duration_s.toFixed(1)}s)
                </option>
              ))}
            </select>
          )}
        </div>

        {status.provider === "mock" && (
          <div className="scenario-grid">
            {SCENARIOS.map((sc) => (
              <button
                key={sc.id}
                className={status.scenario === sc.id ? "chip active" : "chip"}
                onClick={() => onSetScenario(sc.id)}
              >
                {sc.label}
              </button>
            ))}
          </div>
        )}

        <div className="hint-line">
          Recordings: <code>{status.recordings_dir}</code>
        </div>
      </div>
    </div>
  );
}
