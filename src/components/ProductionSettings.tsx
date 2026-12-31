import { useState } from "react";
import type {
  AppStatus,
  AudioDeviceInfo,
  BridgeConfig,
  DownmixMode,
  OverlayConfig,
  RadarSnapshot,
  VirtualCableStatus,
} from "../types/radar";

interface Props {
  snapshot: RadarSnapshot | null;
  status: AppStatus;
  overlayConfig: OverlayConfig;
  outputDevices: AudioDeviceInfo[];
  inputDevices: AudioDeviceInfo[];
  vbcable: VirtualCableStatus | null;
  vbcableMessage: string | null;
  installingDriver: boolean;
  isTauri: boolean;
  onUpdateBridge: (cfg: BridgeConfig) => void;
  onUpdateOverlayConfig: (partial: Partial<OverlayConfig>) => void;
  onToggleOverlay: (v: boolean) => void;
  onSetOverlayEditMode: (editing: boolean) => void;
  onSetAutoHideStandby: (v: boolean) => void;
  onCenterOverlay: () => void;
  onAutoBindAudio: () => void;
  onRefreshDevices: () => void;
  onInstallVirtualCable: () => void;
  onOpenSoundPanel: (tab: 0 | 1) => void;
}

type SettingsTab = "audio" | "overlay";

function IconAudio() {
  return (
    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
      <path d="M3 18v-6a9 9 0 0 1 18 0v6" />
      <path d="M21 19a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3z" />
      <path d="M3 19a2 2 0 0 0 2 2h1a2 2 0 0 0 2-2v-3a2 2 0 0 0-2-2H3z" />
    </svg>
  );
}

function IconRadar() {
  return (
    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="12" r="9" />
      <circle cx="12" cy="12" r="4" />
      <line x1="12" y1="3" x2="12" y2="6" />
      <line x1="12" y1="18" x2="12" y2="21" />
      <line x1="3" y1="12" x2="6" y2="12" />
      <line x1="18" y1="12" x2="21" y2="12" />
    </svg>
  );
}

function IconEdit() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
      <path d="M5 9l-3 3 3 3" />
      <path d="M9 5l3-3 3 3" />
      <path d="M15 19l-3 3-3-3" />
      <path d="M19 9l3 3-3 3" />
      <line x1="2" y1="12" x2="22" y2="12" />
      <line x1="12" y1="2" x2="12" y2="22" />
    </svg>
  );
}

function IconRefresh() {
  return (
    <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
      <path d="M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" />
      <path d="M3 3v5h5" />
      <path d="M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16" />
      <path d="M16 16h5v5" />
    </svg>
  );
}

function IconCenter() {
  return (
    <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="12" r="3" />
      <path d="M12 2v4M12 18v4M2 12h4M18 12h4" />
    </svg>
  );
}

function IconBolt() {
  return (
    <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
      <polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2" />
    </svg>
  );
}

function ToggleSwitch({
  checked,
  onChange,
  disabled = false,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      disabled={disabled}
      className={checked ? "ps-switch on" : "ps-switch"}
      onClick={() => onChange(!checked)}
    >
      <span className="ps-switch-thumb" />
    </button>
  );
}

export function ProductionSettings({
  snapshot,
  status,
  overlayConfig,
  outputDevices,
  inputDevices,
  vbcable,
  vbcableMessage,
  installingDriver,
  isTauri,
  onUpdateBridge,
  onUpdateOverlayConfig,
  onToggleOverlay,
  onSetOverlayEditMode,
  onSetAutoHideStandby,
  onCenterOverlay,
  onAutoBindAudio,
  onRefreshDevices,
  onInstallVirtualCable,
  onOpenSoundPanel,
}: Props) {
  const [activeTab, setActiveTab] = useState<SettingsTab>("audio");
  const cfg = status.bridge_config;
  const simState = snapshot?.sim_state ?? status.sim_state;

  const patchBridge = (partial: Partial<BridgeConfig>) => {
    onUpdateBridge({ ...cfg, ...partial });
  };

  const simDotClass =
    simState === "active_driving"
      ? "ps-dot live"
      : simState === "in_menu_or_garage"
        ? "ps-dot standby"
        : "ps-dot idle";

  const simLabel =
    simState === "active_driving"
      ? "iRacing 驾驶中"
      : simState === "in_menu_or_garage"
        ? "iRacing 车库待机"
        : "等待 iRacing";

  const outRmsL = Math.min(1, (snapshot?.bridge_stereo_rms?.[0] ?? 0) * 6.5);
  const outRmsR = Math.min(1, (snapshot?.bridge_stereo_rms?.[1] ?? 0) * 6.5);

  const cableLabel = vbcable?.ready_71
    ? `${vbcable.channels}ch 7.1`
    : vbcable?.detected
      ? `${vbcable.channels}ch`
      : "未安装";

  const outputShortName =
    status.active_output_device ??
    cfg.output_device_name ??
    vbcable?.recommended_output ??
    "系统默认输出";

  return (
    <div className="ps-shell">
      {/* Left Navigation Rail */}
      <aside className="ps-rail">
        <div className="ps-brand">
          <div className="ps-logo-mark">
            <span className="ps-logo-ring" />
            <span className="ps-logo-core" />
          </div>
          <div className="ps-brand-text">
            <div className="ps-brand-name">
              iSonic<span>Radar</span>
            </div>
            <div className="ps-brand-ver">v0.4.0</div>
          </div>
        </div>

        <nav className="ps-nav">
          <button
            className={activeTab === "audio" ? "ps-nav-item active" : "ps-nav-item"}
            onClick={() => setActiveTab("audio")}
          >
            <IconAudio />
            <span>音频与声卡</span>
          </button>
          <button
            className={activeTab === "overlay" ? "ps-nav-item active" : "ps-nav-item"}
            onClick={() => setActiveTab("overlay")}
          >
            <IconRadar />
            <span>雷达悬浮窗</span>
          </button>
        </nav>

        <div className="ps-rail-footer">
          <div className="ps-sim-pill">
            <span className={simDotClass} />
            <span>{simLabel}</span>
          </div>
          <div className="ps-tray-note">关闭窗口后最小化至系统托盘</div>
        </div>
      </aside>

      {/* Right Precision Content Area */}
      <main className="ps-main">
        {status.last_error && <div className="ps-alert error">{status.last_error}</div>}

        {activeTab === "audio" ? (
          <div className="ps-pane">
            {/* Signature Hardware Signal Chain Strip */}
            <div className="ps-signal-bar">
              <div className="ps-node">
                <span className="ps-node-tag">SOURCE</span>
                <span className="ps-node-title">iRacing 7.1</span>
                <span
                  className={
                    vbcable?.iracing_bound_to_cable === false || vbcable?.iracing_surround_ok === false
                      ? "ps-node-sub warn"
                      : "ps-node-sub"
                  }
                >
                  {vbcable?.iracing_bound_to_cable === false
                    ? "请选 CABLE Input"
                    : vbcable?.iracing_surround_ok === false
                      ? "请开 XAudio2 + Surround"
                      : vbcable?.iracing_bound_to_cable === true
                        ? "CABLE Input ✓"
                        : "8ch 空间音频"}
                </span>
              </div>

              <div className={vbcable?.ready_71 ? "ps-wire active" : "ps-wire"} />

              <div className="ps-node">
                <span className="ps-node-tag">VIRTUAL 7.1</span>
                <span className="ps-node-title">VB-CABLE</span>
                <span className={vbcable?.ready_71 ? "ps-node-sub ok" : "ps-node-sub warn"}>
                  {cableLabel}
                </span>
              </div>

              <div className={!cfg.muted ? "ps-wire active" : "ps-wire"} />

              <div className="ps-node">
                <span className="ps-node-tag">OUTPUT 2.0</span>
                <span className="ps-node-title ps-truncate" title={outputShortName}>
                  {outputShortName}
                </span>
                <div className="ps-mini-vu">
                  <div className="ps-vu-track">
                    <div className="ps-vu-fill" style={{ width: `${Math.round(outRmsL * 100)}%` }} />
                  </div>
                  <div className="ps-vu-track">
                    <div className="ps-vu-fill" style={{ width: `${Math.round(outRmsR * 100)}%` }} />
                  </div>
                </div>
              </div>
            </div>

            {/* Grouped Audio Preferences Card */}
            <div className="ps-group">
              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">实时 7.1 → 2.0 耳机桥接</div>
                  <div className="ps-row-desc">始终透传游戏与系统声音，确保不会无声</div>
                </div>
                <ToggleSwitch
                  checked={!cfg.muted && cfg.enabled}
                  onChange={(on) => patchBridge({ enabled: true, muted: !on })}
                />
              </div>

              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">7.1 虚拟声卡输入</div>
                </div>
                <select
                  className="ps-select"
                  value={cfg.input_71_device_name ?? ""}
                  onChange={(e) => patchBridge({ input_71_device_name: e.target.value || null })}
                >
                  <option value="">自动检测 VB-CABLE (7.1)</option>
                  {inputDevices.map((d) => (
                    <option key={d.name} value={d.name}>
                      {d.name} ({d.channels}ch)
                    </option>
                  ))}
                </select>
              </div>

              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">2.0 耳机 / 音箱输出</div>
                </div>
                <select
                  className="ps-select"
                  value={cfg.output_device_name ?? ""}
                  onChange={(e) => patchBridge({ output_device_name: e.target.value || null })}
                >
                  <option value="">自动绑定物理耳机（防回环）</option>
                  {outputDevices.map((d) => (
                    <option key={d.name} value={d.name}>
                      {d.is_default ? "★ " : ""}
                      {d.name}
                    </option>
                  ))}
                </select>
              </div>

              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">空间混音模式</div>
                </div>
                <div className="ps-seg">
                  {(
                    [
                      ["binaural_headphone", "双耳 HRTF"],
                      ["standard_stereo", "标准 2.0"],
                    ] as [DownmixMode, string][]
                  ).map(([mode, label]) => (
                    <button
                      key={mode}
                      type="button"
                      className={cfg.downmix_mode === mode ? "ps-seg-btn active" : "ps-seg-btn"}
                      onClick={() => patchBridge({ downmix_mode: mode })}
                    >
                      {label}
                    </button>
                  ))}
                </div>
              </div>

              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">主输出音量</div>
                </div>
                <div className="ps-slider-wrap">
                  <input
                    className="ps-slider"
                    type="range"
                    min={0.05}
                    max={1.2}
                    step={0.05}
                    value={cfg.master_gain}
                    onChange={(e) => patchBridge({ master_gain: parseFloat(e.target.value) })}
                  />
                  <span className="ps-val">{Math.round(cfg.master_gain * 100)}%</span>
                </div>
              </div>

              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">盲区对手声增强</div>
                </div>
                <div className="ps-slider-wrap">
                  <input
                    className="ps-slider"
                    type="range"
                    min={0}
                    max={1.2}
                    step={0.05}
                    value={cfg.opponent_boost}
                    onChange={(e) => patchBridge({ opponent_boost: parseFloat(e.target.value) })}
                  />
                  <span className="ps-val">+{Math.round(cfg.opponent_boost * 100)}%</span>
                </div>
              </div>
            </div>

            {/* Compact Driver & Auto-Bind Action Footer */}
            <div className="ps-action-bar">
              <button
                type="button"
                className="ps-btn primary"
                disabled={!isTauri || installingDriver}
                onClick={onInstallVirtualCable}
              >
                <IconBolt />
                <span>
                  {installingDriver
                    ? "正在配置 7.1 (8ch)..."
                    : vbcable?.ready_71
                      ? "重新校准 7.1 与绑定"
                      : "一键安装并配置 7.1 (8ch)"}
                </span>
              </button>
              <button type="button" className="ps-btn" disabled={!isTauri} onClick={onAutoBindAudio}>
                自动绑定
              </button>
              <button
                type="button"
                className="ps-btn icon-only"
                disabled={!isTauri}
                onClick={onRefreshDevices}
                title="刷新声卡列表"
              >
                <IconRefresh />
              </button>
              {status.windows_live_supported && (
                <button
                  type="button"
                  className="ps-btn"
                  disabled={!isTauri}
                  onClick={() => onOpenSoundPanel(0)}
                >
                  系统声音
                </button>
              )}
            </div>

            {vbcableMessage && <div className="ps-alert info">{vbcableMessage}</div>}
          </div>
        ) : (
          <div className="ps-pane">
            {/* Hero Direct On-Overlay Edit Callout */}
            <div className="ps-edit-hero">
              <div className="ps-edit-hero-left">
                <div className="ps-edit-hero-title">直接在悬浮窗上调整布局</div>
                <div className="ps-edit-hero-desc">
                  进入编辑态后可直接拖动位置、滚轮缩放尺寸、调节透明度，锁定后自动恢复鼠标穿透。
                </div>
                <div className="ps-hotkey-row">
                  <span className="ps-hotkey-caption">全局快捷键</span>
                  <kbd className="ps-kbd">Alt</kbd>
                  <span className="ps-kbd-plus">+</span>
                  <kbd className="ps-kbd">Shift</kbd>
                  <span className="ps-kbd-plus">+</span>
                  <kbd className="ps-kbd">R</kbd>
                </div>
              </div>
              <button
                type="button"
                className={status.overlay_edit_mode ? "ps-btn danger" : "ps-btn primary"}
                disabled={!isTauri}
                onClick={() => onSetOverlayEditMode(!status.overlay_edit_mode)}
              >
                <IconEdit />
                <span>{status.overlay_edit_mode ? "完成并锁定" : "编辑雷达"}</span>
              </button>
            </div>

            {/* Grouped Radar Preferences Card */}
            <div className="ps-group">
              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">启用雷达悬浮窗</div>
                  <div className="ps-row-desc">iRacing 原生极简透明风格，默认顶部居中</div>
                </div>
                <ToggleSwitch
                  checked={status.overlay_visible}
                  disabled={!isTauri}
                  onChange={onToggleOverlay}
                />
              </div>

              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">仅驾驶时展示</div>
                  <div className="ps-row-desc">车库、菜单、回放与未启动游戏时自动隐身</div>
                </div>
                <ToggleSwitch
                  checked={status.auto_hide_when_not_driving}
                  disabled={!isTauri}
                  onChange={onSetAutoHideStandby}
                />
              </div>

              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">无车时自动隐藏</div>
                  <div className="ps-row-desc">赛道周围无邻车时完全透明，有车靠近自动展开</div>
                </div>
                <ToggleSwitch
                  checked={overlayConfig.auto_fade}
                  onChange={(v) => onUpdateOverlayConfig({ auto_fade: v })}
                />
              </div>

              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">显示车门横向间距</div>
                  <div className="ps-row-desc">近身缠斗时在邻车下方标注实时净距（m）</div>
                </div>
                <ToggleSwitch
                  checked={overlayConfig.show_clearance}
                  onChange={(v) => onUpdateOverlayConfig({ show_clearance: v })}
                />
              </div>

              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">默认透明度</div>
                </div>
                <div className="ps-slider-wrap">
                  <input
                    className="ps-slider"
                    type="range"
                    min={0.2}
                    max={1.0}
                    step={0.05}
                    value={overlayConfig.opacity}
                    onChange={(e) => onUpdateOverlayConfig({ opacity: parseFloat(e.target.value) })}
                  />
                  <span className="ps-val">{Math.round(overlayConfig.opacity * 100)}%</span>
                </div>
              </div>

              <div className="ps-row">
                <div className="ps-row-meta">
                  <div className="ps-row-label">雷达探测范围</div>
                </div>
                <div className="ps-seg">
                  {[10, 14, 20].map((r) => (
                    <button
                      key={r}
                      type="button"
                      className={overlayConfig.range_m === r ? "ps-seg-btn active" : "ps-seg-btn"}
                      onClick={() => onUpdateOverlayConfig({ range_m: r })}
                    >
                      {r}m
                    </button>
                  ))}
                </div>
              </div>
            </div>

            <div className="ps-action-bar">
              <button type="button" className="ps-btn" disabled={!isTauri} onClick={onCenterOverlay}>
                <IconCenter />
                <span>重置到屏幕顶部居中</span>
              </button>
              <span className="ps-layout-meta">
                当前尺寸 {status.overlay_layout.size}px
                {status.overlay_layout.x !== null && status.overlay_layout.y !== null
                  ? ` · 坐标 (${status.overlay_layout.x}, ${status.overlay_layout.y})`
                  : ""}
              </span>
            </div>
          </div>
        )}
      </main>
    </div>
  );
}
