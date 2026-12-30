import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { AzimuthPolar } from "./components/AzimuthPolar";
import { BridgePanel } from "./components/BridgePanel";
import { ChannelMeters } from "./components/ChannelMeters";
import { ProductionSettings } from "./components/ProductionSettings";
import { ProRadarOverlay } from "./components/ProRadarOverlay";
import { useOverlayConfig } from "./hooks/useOverlayConfig";
import { useRadarStream } from "./hooks/useRadarStream";

const CLR_MAP: Record<number, { label: string; tone: string }> = {
  0: { label: "OFF", tone: "muted" },
  1: { label: "CLEAR", tone: "ok" },
  2: { label: "CAR LEFT", tone: "danger" },
  3: { label: "CAR RIGHT", tone: "danger" },
  4: { label: "3-WIDE (L+R)", tone: "danger" },
  5: { label: "2 LEFT", tone: "danger" },
  6: { label: "2 RIGHT", tone: "danger" },
};

const REPLAY_SPEEDS = [0.5, 1, 2, 4];
const RANGE_CYCLE = [10, 14, 20];

function formatMmSs(totalSec: number): string {
  const s = Math.max(0, Math.floor(totalSec));
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return `${String(m).padStart(2, "0")}:${String(rem).padStart(2, "0")}`;
}

function sessionPhaseLabel(ss: number): string {
  switch (ss) {
    case 1:
      return "GET IN CAR";
    case 2:
      return "GRID";
    case 3:
      return "PACE LAP";
    case 4:
      return "RACING";
    case 5:
      return "CHECKERED";
    case 6:
      return "COOLDOWN";
    default:
      return "STANDBY";
  }
}

export function App() {
  const isOverlay = new URLSearchParams(window.location.search).get("view") === "overlay";
  const [showGt, setShowGt] = useState(true);
  const [scrubTick, setScrubTick] = useState<number | null>(null);
  const [hudSize, setHudSize] = useState<number>(() =>
    Math.max(180, Math.min(window.innerWidth, window.innerHeight) - 8),
  );
  const { overlayConfig, updateOverlayConfig } = useOverlayConfig();

  useEffect(() => {
    if (!isOverlay) return;
    const onResize = () => {
      setHudSize(Math.max(180, Math.min(window.innerWidth, window.innerHeight) - 8));
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [isOverlay]);

  const {
    snapshot,
    status,
    outputDevices,
    inputDevices,
    recordings,
    vbcable,
    vbcableMessage,
    installingDriver,
    connected,
    transport,
    isTauri,
    updateBridgeConfig,
    setProvider,
    setScenario,
    resetCalibration,
    toggleRecording,
    loadReplay,
    seekReplay,
    setReplayPaused,
    setReplaySpeed,
    refreshRecordings,
    toggleOverlay,
    setClickThrough,
    setOverlayEditMode,
    autoBindAudio,
    setAutoHideStandby,
    setOverlaySize,
    centerOverlay,
    refreshDevices,
    installVirtualCable,
    openSoundPanel,
  } = useRadarStream();

  // In-window hotkey listener (`Alt+Shift+R` toggles Overlay Edit Mode; `Esc` exits Edit Mode)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.altKey && e.shiftKey && e.code === "KeyR") {
        e.preventDefault();
        setOverlayEditMode(!status.overlay_edit_mode);
      } else if (isOverlay && status.overlay_edit_mode && e.key === "Escape") {
        e.preventDefault();
        setOverlayEditMode(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isOverlay, status.overlay_edit_mode, setOverlayEditMode]);

  // Pure Transparent Floating Radar HUD Window:
  //   - Locked (default): zero chrome, 100% click-through, 50% opacity, auto-hides when clear!
  //   - Edit Mode (Alt+Shift+R or Tray): drag anywhere, scroll wheel to resize, direct opacity/range micro-HUD!
  if (isOverlay) {
    const editMode = status.overlay_edit_mode;
    const forcePreview = !status.auto_hide_when_not_driving || editMode;

    const cycleRange = () => {
      const idx = RANGE_CYCLE.indexOf(overlayConfig.range_m);
      updateOverlayConfig({ range_m: RANGE_CYCLE[(idx + 1) % RANGE_CYCLE.length] });
    };

    const handleDragMouseDown = (e: React.MouseEvent<HTMLDivElement>) => {
      if (!editMode || e.button !== 0) return;
      if ((e.target as HTMLElement).closest("button, input")) return;
      if (isTauri) {
        getCurrentWindow().startDragging().catch(() => {});
      }
    };

    const handleWheelResize = (e: React.WheelEvent<HTMLDivElement>) => {
      if (!editMode || !isTauri) return;
      e.preventDefault();
      const delta = e.deltaY < 0 ? 16 : -16;
      const next = Math.max(200, Math.min(560, status.overlay_layout.size + delta));
      setOverlaySize(next);
    };

    return (
      <div
        className={editMode ? "overlay-root overlay-editing" : "overlay-root"}
        onMouseDown={handleDragMouseDown}
        onWheel={handleWheelResize}
      >
        <ProRadarOverlay
          snapshot={snapshot}
          config={overlayConfig}
          showGroundTruth={false}
          transparentHud
          forcePreview={forcePreview}
          editMode={editMode}
          size={hudSize}
        />

        {/* Direct On-Overlay Interactive Editor (ONLY visible in Edit Mode!) */}
        {editMode && (
          <>
            <div className="overlay-edit-top">
              <span>⠿ 拖动位置 · 滚轮缩放 ({status.overlay_layout.size}px)</span>
            </div>
            <div className="overlay-edit-dock">
              <div className="overlay-edit-row">
                <span className="edit-lbl">透明 {Math.round(overlayConfig.opacity * 100)}%</span>
                <input
                  type="range"
                  min={0.2}
                  max={1.0}
                  step={0.05}
                  value={overlayConfig.opacity}
                  onChange={(e) => updateOverlayConfig({ opacity: parseFloat(e.target.value) })}
                />
              </div>
              <div className="overlay-edit-actions">
                <button
                  onClick={() => setOverlaySize(Math.max(200, status.overlay_layout.size - 24))}
                  title="缩小"
                >
                  A-
                </button>
                <button
                  onClick={() => setOverlaySize(Math.min(560, status.overlay_layout.size + 24))}
                  title="放大"
                >
                  A+
                </button>
                <button onClick={cycleRange} title="切换探测范围">
                  {overlayConfig.range_m}m
                </button>
                <button onClick={centerOverlay} title="重置到顶部居中">
                  ⌖ 居中
                </button>
                <button
                  className="done-btn"
                  onClick={() => setOverlayEditMode(false)}
                  title="锁定并恢复穿透 (Alt+Shift+R)"
                >
                  ✓ 锁定
                </button>
              </div>
            </div>
          </>
        )}
      </div>
    );
  }

  // Production Mode (default): Clean, compact Settings window opened from System Tray (no Mock/Record/Replay!)
  if (!status.debug_mode) {
    return (
      <ProductionSettings
        snapshot={snapshot}
        status={status}
        overlayConfig={overlayConfig}
        outputDevices={outputDevices}
        inputDevices={inputDevices}
        vbcable={vbcable}
        vbcableMessage={vbcableMessage}
        installingDriver={installingDriver}
        isTauri={isTauri}
        onUpdateBridge={updateBridgeConfig}
        onUpdateOverlayConfig={updateOverlayConfig}
        onToggleOverlay={toggleOverlay}
        onSetOverlayEditMode={setOverlayEditMode}
        onSetAutoHideStandby={setAutoHideStandby}
        onCenterOverlay={centerOverlay}
        onAutoBindAudio={autoBindAudio}
        onRefreshDevices={refreshDevices}
        onInstallVirtualCable={installVirtualCable}
        onOpenSoundPanel={openSoundPanel}
      />
    );
  }

  const clrInfo = CLR_MAP[snapshot?.car_left_right ?? 1] ?? CLR_MAP[1];
  const simState = snapshot?.sim_state ?? status.sim_state;
  const simStateText =
    simState === "active_driving"
      ? "ON TRACK"
      : simState === "in_menu_or_garage"
        ? "STANDBY · MENU"
        : "SILENT · NO SIM";
  const simStateTone =
    simState === "active_driving"
      ? "ok-txt"
      : simState === "in_menu_or_garage"
        ? "warn-txt"
        : "muted-txt";

  return (
    <div className="studio-root">
      <header className="topbar">
        <div className="brand">
          <span className="brand-dot" />
          <div>
            <h1>
              iSonic<span>Radar</span>
            </h1>
            <p>Rust + React · 7.1 Spatial Audio Bridge & Telemetry Fusion</p>
          </div>
        </div>
        <div className="topbar-metrics">
          <div className="metric-pill">
            <span>Sim State</span>
            <b className={simStateTone}>{simStateText}</b>
          </div>
          <div className="metric-pill">
            <span>Link</span>
            <b className={connected ? "ok-txt" : "warn-txt"}>
              {connected ? `${transport.toUpperCase()} 60Hz` : "CONNECTING"}
            </b>
          </div>
          <div className="metric-pill">
            <span>DSP+EKF</span>
            <b>{snapshot ? `${snapshot.proc_us} µs` : "--"}</b>
          </div>
          <div className="metric-pill">
            <span>Ego Calib</span>
            <b className={snapshot?.calibrated ? "ok-txt" : "warn-txt"}>
              {snapshot?.calibrated ? "LOCKED" : "LEARNING"}
            </b>
          </div>
          <div className="metric-pill">
            <span>Spotter</span>
            <b className={`${clrInfo.tone}-txt`}>{clrInfo.label}</b>
          </div>
        </div>
      </header>

      <main className="main-grid">
        {/* Column 1: Circular 1:1 Pro Proximity Radar Preview */}
        <section className="panel radar-panel">
          <div className="panel-head">
            <span>Proximity Radar Preview</span>
            <label className="gt-toggle">
              <input
                type="checkbox"
                checked={showGt}
                onChange={(e) => setShowGt(e.target.checked)}
              />
              Show Mock GT
            </label>
          </div>
          <div style={{ display: "flex", justifyContent: "center" }}>
            <ProRadarOverlay
              snapshot={snapshot}
              config={overlayConfig}
              showGroundTruth={showGt}
              transparentHud={false}
              size={336}
            />
          </div>
          <div className="telemetry-strip">
            <div>
              <span>SPEED</span>
              <b>{snapshot ? `${snapshot.ego_speed_kph.toFixed(0)} km/h` : "--"}</b>
            </div>
            <div>
              <span>GEAR / RPM</span>
              <b>{snapshot ? `G${snapshot.ego_gear} · ${snapshot.ego_rpm.toFixed(0)}` : "--"}</b>
            </div>
            <div>
              <span>YAW RATE</span>
              <b>{snapshot ? `${snapshot.ego_yaw_rate.toFixed(2)} r/s` : "--"}</b>
            </div>
            <div>
              <span>TRUST</span>
              <b className={(snapshot?.acoustic_trust ?? 1) < 0.4 ? "danger-txt" : "ok-txt"}>
                {snapshot ? snapshot.acoustic_trust.toFixed(2) : "--"}
              </b>
            </div>
          </div>

          {snapshot && snapshot.provider === "replay" && snapshot.replay_total_ticks > 0 && (() => {
            const totalTicks = snapshot.replay_total_ticks;
            const curTick = scrubTick ?? snapshot.replay_tick;
            const curSec = curTick / 60;
            const totalSec = totalTicks / 60;
            return (
              <div className="replay-transport">
                <div className="replay-transport-head">
                  <span className="replay-phase-badge">
                    {sessionPhaseLabel(snapshot.session_state)}
                  </span>
                  <span className="replay-time-readout">
                    <b>{formatMmSs(curSec)}</b> / {formatMmSs(totalSec)}
                    <span className="muted-txt"> ({curSec.toFixed(1)}s)</span>
                  </span>
                </div>
                <input
                  className="replay-scrubber"
                  type="range"
                  min={0}
                  max={Math.max(0, totalTicks - 1)}
                  step={1}
                  value={Math.min(curTick, Math.max(0, totalTicks - 1))}
                  onChange={(e) => {
                    const next = parseInt(e.target.value, 10);
                    setScrubTick(next);
                    seekReplay(next);
                  }}
                  onMouseUp={() => setScrubTick(null)}
                  onTouchEnd={() => setScrubTick(null)}
                  onKeyUp={() => setScrubTick(null)}
                />
                <div className="replay-controls-row">
                  <div className="replay-btn-group">
                    <button
                      className="btn ghost sm"
                      onClick={() => seekReplay(Math.max(0, curTick - 600))}
                      title="Jump back 10s"
                    >
                      -10s
                    </button>
                    <button
                      className={snapshot.replay_paused ? "btn primary sm" : "btn ghost sm"}
                      onClick={() => setReplayPaused(!snapshot.replay_paused)}
                    >
                      {snapshot.replay_paused ? "▶ Play" : "⏸ Pause"}
                    </button>
                    <button
                      className="btn ghost sm"
                      onClick={() => seekReplay(Math.min(totalTicks - 1, curTick + 600))}
                      title="Jump forward 10s"
                    >
                      +10s
                    </button>
                  </div>
                  <div className="seg-group replay-speed-group">
                    {REPLAY_SPEEDS.map((sp) => (
                      <button
                        key={sp}
                        className={Math.abs(snapshot.replay_speed - sp) < 0.05 ? "seg active" : "seg"}
                        onClick={() => setReplaySpeed(sp)}
                      >
                        {sp}×
                      </button>
                    ))}
                  </div>
                </div>
              </div>
            );
          })()}
        </section>

        {/* Column 2: Acoustic Diagnostics (360° Polar + 7.1/2.0 Meters) */}
        <section className="diag-col">
          <div className="panel">
            <div className="panel-head">
              <span>360° Capon MVDR Azimuth</span>
              <span className="pill">
                SNR {snapshot ? snapshot.excess_snr.toFixed(1) : "0.0"}
              </span>
            </div>
            <div className="polar-wrap">
              <AzimuthPolar snapshot={snapshot} size={238} />
              <div className="peak-list">
                <div className="peak-title">Tracked Targets</div>
                {snapshot && snapshot.cars.length > 0 ? (
                  snapshot.cars.map((c) => (
                    <div key={c.car_idx} className="car-row">
                      <b>Car #{c.car_idx}</b>
                      <span>
                        Δx {c.dx >= 0 ? "+" : ""}
                        {c.dx.toFixed(2)}m · Δy {c.dy >= 0 ? "+" : ""}
                        {c.dy.toFixed(1)}m
                      </span>
                      <span className="muted-txt">σx {c.sigma_x.toFixed(2)}m</span>
                    </div>
                  ))
                ) : (
                  <div className="muted-txt" style={{ fontSize: 12 }}>
                    Clear track (±24m)
                  </div>
                )}
                <div className="peak-title" style={{ marginTop: 10 }}>
                  Scenario
                </div>
                <div className="scenario-tag">{snapshot?.scenario_label ?? "initializing"}</div>
              </div>
            </div>
          </div>

          <div className="panel">
            <div className="panel-head">
              <span>7.1 Input vs Ego-Cancelled vs 2.0 Out</span>
              <span className="pill">48 kHz</span>
            </div>
            <ChannelMeters snapshot={snapshot} width={440} height={182} />
          </div>
        </section>

        {/* Column 3: Overlay Style + Plan 1 Audio Bridge + Provider Controls */}
        <section>
          <BridgePanel
            status={status}
            overlayConfig={overlayConfig}
            outputDevices={outputDevices}
            inputDevices={inputDevices}
            recordings={recordings}
            vbcable={vbcable}
            vbcableMessage={vbcableMessage}
            installingDriver={installingDriver}
            isTauri={isTauri}
            onUpdateBridge={updateBridgeConfig}
            onUpdateOverlayConfig={updateOverlayConfig}
            onSetProvider={setProvider}
            onSetScenario={setScenario}
            onResetCalibration={resetCalibration}
            onToggleRecording={toggleRecording}
            onLoadReplay={loadReplay}
            onRefreshRecordings={refreshRecordings}
            onToggleOverlay={toggleOverlay}
            onSetClickThrough={setClickThrough}
            onSetAutoHideStandby={setAutoHideStandby}
            onSetOverlaySize={setOverlaySize}
            onCenterOverlay={centerOverlay}
            onRefreshDevices={refreshDevices}
            onInstallVirtualCable={installVirtualCable}
            onOpenSoundPanel={openSoundPanel}
          />
        </section>
      </main>
    </div>
  );
}
