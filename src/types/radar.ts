export type DownmixMode = "standard_stereo" | "binaural_headphone";
export type ProviderKind = "mock" | "replay" | "windows_live";
export type SimRunState = "disconnected" | "in_menu_or_garage" | "active_driving";
export type MockScenario =
  | "sim_disconnected"
  | "in_garage_menu"
  | "full_cycle"
  | "solo_calibration"
  | "left_overtake"
  | "curb_disturbance"
  | "right_corner_battle"
  | "three_wide_battle";

export interface TrackedCarEstimate {
  car_idx: number;
  dx: number;
  dy: number;
  vx: number;
  vy: number;
  sigma_x: number;
  confidence: number;
  matched_peak_deg: number | null;
}

export interface OpponentGroundTruth {
  car_idx: number;
  dx: number;
  dy: number;
  active: boolean;
}

export interface BridgeConfig {
  enabled: boolean;
  muted: boolean;
  downmix_mode: DownmixMode;
  master_gain: number;
  opponent_boost: number;
  output_device_name: string | null;
  input_71_device_name: string | null;
}

export interface AudioDeviceInfo {
  name: string;
  channels: number;
  sample_rate: number;
  is_default: boolean;
  is_input: boolean;
}

export interface ReplayBundleInfo {
  name: string;
  path: string;
  ticks: number;
  duration_s: number;
  sample_rate: number;
  channels: number;
}

export interface VirtualCableStatus {
  detected: boolean;
  device_name: string | null;
  channels: number;
  ready_71: boolean;
  bundled_installer_available: boolean;
  recommended_output: string | null;
  iracing_bound_to_cable: boolean | null;
  iracing_surround_ok?: boolean | null;
}

export interface OverlayLayout {
  x: number | null;
  y: number | null;
  size: number;
}

export interface AppStatus {
  debug_mode: boolean;
  edit_hotkey: string;
  provider: ProviderKind;
  sim_state: SimRunState;
  scenario: MockScenario;
  bridge_config: BridgeConfig;
  overlay_layout: OverlayLayout;
  active_output_device: string | null;
  active_input_71_device: string | null;
  active_input_71_channels: number;
  is_recording: boolean;
  recording_seconds: number;
  active_replay_name: string | null;
  recordings_dir: string;
  ws_url: string;
  overlay_visible: boolean;
  overlay_click_through: boolean;
  overlay_edit_mode: boolean;
  auto_hide_when_not_driving: boolean;
  windows_live_supported: boolean;
  last_error: string | null;
}

export type OverlayStyle = "iracing_native";

export interface OverlayConfig {
  style: OverlayStyle;
  range_m: number; // 10, 14, or 20 meters
  opacity: number; // 0.2 .. 1.0 (default 0.50 = 50%)
  auto_fade: boolean; // default true: hidden when no car nearby, expands on approach!
  show_clearance: boolean;
  show_sonic_ring: boolean;
}

export const DEFAULT_OVERLAY_CONFIG: OverlayConfig = {
  style: "iracing_native",
  range_m: 14,
  opacity: 0.5,
  auto_fade: true,
  show_clearance: true,
  show_sonic_ring: false,
};

export interface RadarSnapshot {
  tick: number;
  time_s: number;
  provider: ProviderKind;
  sim_state: SimRunState;
  session_state: number;
  radar_active: boolean;
  scenario_label: string;
  calibrated: boolean;
  proc_us: number;
  ego_speed_kph: number;
  ego_rpm: number;
  ego_gear: number;
  ego_yaw_rate: number;
  car_left_right: number;
  curb_artifact_score: number;
  acoustic_trust: number;
  excess_snr: number;
  channel_rms_raw: number[]; // length 8
  channel_rms_res: number[]; // length 7
  bridge_stereo_rms: [number, number];
  azimuth_spectrum_72: number[]; // length 72
  peaks_deg: number[];
  cars: TrackedCarEstimate[];
  ground_truth: OpponentGroundTruth[];
  replay_tick: number;
  replay_total_ticks: number;
  replay_paused: boolean;
  replay_speed: number;
}
