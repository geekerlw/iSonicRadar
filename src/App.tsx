import { useState } from "react";
import { AzimuthPolar } from "./components/AzimuthPolar";
import { BridgePanel } from "./components/BridgePanel";
import { ChannelMeters } from "./components/ChannelMeters";
import { ProRadarOverlay } from "./components/ProRadarOverlay";
import { useOverlayConfig } from "./hooks/useOverlayConfig";
import { useRadarStream } from "./hooks/useRadarStream";
import type { OverlayStyle } from "./types/radar";

const CLR_MAP: Record<number, { label: string; tone: string }> = {
  0: { label: "OFF", tone: "muted" },
  1: { label: "CLEAR", tone: "ok" },
  2: { label: "CAR LEFT", tone: "danger" },
  3: { label: "CAR RIGHT", tone: "danger" },
  4: { label: "3-WIDE (L+R)", tone: "danger" },
  5: { label: "2 LEFT", tone: "danger" },
  6: { label: "2 RIGHT", tone: "danger" },
};

const STYLE_CYCLE: OverlayStyle[] = ["racehub_pro", "edge_minimal", "sonic_telemetry"];

export function App() {
  const isOverlay = new URLSearchParams(window.location.search).get("view") === "overlay";
  const [showGt, setShowGt] = useState(true);
  const { overlayConfig, updateOverlayConfig } = useOverlayConfig();

  const {
    snapshot,
    status,
    outputDevices,
    inputDevices,
    recordings,
    connected,
    transport,
    isTauri,
    updateBridgeConfig,
    setProvider,
    setScenario,
    resetCalibration,
    toggleRecording,
    loadReplay,
    refreshRecordings,
    toggleOverlay,
    setClickThrough,
    setAutoHideStandby,
    refreshDevices,
  } = useRadarStream();

  // Pure Transparent Floating Radar HUD Window (RaceHub / EdgeOverlay aesthetic)
  if (isOverlay) {
    const isDriving = snapshot?.radar_active ?? false;
    const cycleStyle = () => {
      const idx = STYLE_CYCLE.indexOf(overlayConfig.style);
      updateOverlayConfig({ style: STYLE_CYCLE[(idx + 1) % STYLE_CYCLE.length] });
    };

    return (
      <div className="overlay-root" data-tauri-drag-region>
        <ProRadarOverlay
          snapshot={snapshot}
          config={overlayConfig}
          showGroundTruth={false}
          transparentHud
          size={332}
        />
        {/* Hover-only micro pill (hidden completely when sim is standby/silent) */}
        {isDriving && (
          <div className="overlay-hover-bar">
            <button onClick={cycleStyle} title="Switch HUD visual style">
              {overlayConfig.style === "racehub_pro"
                ? "RaceHub Pro"
                : overlayConfig.style === "edge_minimal"
                  ? "Edge Minimal"
                  : "Sonic Pro"}
            </button>
            <span className="drag-hint" data-tauri-drag-region>
              ⠿ Drag
            </span>
          </div>
        )}
      </div>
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
            onRefreshDevices={refreshDevices}
          />
        </section>
      </main>
    </div>
  );
}
