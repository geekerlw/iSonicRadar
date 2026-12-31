use serde::{Deserialize, Serialize};

pub const SAMPLE_RATE: u32 = 48_000;
pub const TELEMETRY_HZ: u32 = 60;
pub const SAMPLES_PER_TICK: usize = (SAMPLE_RATE / TELEMETRY_HZ) as usize; // 800
pub const NUM_CHANNELS_71: usize = 8;
pub const NUM_DIR_CHANNELS: usize = 7;

pub const CAR_LENGTH_M: f64 = 4.6;
pub const CAR_WIDTH_M: f64 = 2.0;
pub const TRACK_LENGTH_M: f64 = 4000.0;
pub const SPEED_OF_SOUND: f64 = 343.0;

// iRacing CarLeftRight enum
pub const CLR_OFF: i32 = 0;
pub const CLR_CLEAR: i32 = 1;
pub const CLR_CAR_LEFT: i32 = 2;
pub const CLR_CAR_RIGHT: i32 = 3;
pub const CLR_LEFT_RIGHT: i32 = 4;
pub const CLR_TWO_LEFT: i32 = 5;
pub const CLR_TWO_RIGHT: i32 = 6;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpponentTelemetry {
    pub car_idx: u8,
    pub lap_dist_pct: f64,
    pub rpm: f64,
    pub track_surface: i32,
    /// Race/grid position from iRacing `CarIdxPosition` (0 if unavailable in legacy recordings)
    #[serde(default)]
    pub position: i32,
    /// True when opponent is on pit road (`CarIdxOnPitRoad`)
    #[serde(default)]
    pub on_pit_road: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimRunState {
    /// iRacing is not running or telemetry heartbeat stopped
    Disconnected,
    /// iRacing is running, but player is in menu, garage, spectating, or watching replay
    InMenuOrGarage,
    /// Player is actively in the car on track (Practice / Qualify / Parade / Race)
    ActiveDriving,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetryFrame {
    pub tick: u64,
    pub time_s: f64,
    #[serde(default = "default_track_length_m")]
    pub track_length_m: f64,
    #[serde(default = "default_true")]
    pub sim_connected: bool,
    #[serde(default = "default_true")]
    pub is_on_track: bool,
    #[serde(default)]
    pub is_in_garage: bool,
    #[serde(default)]
    pub is_replay_playing: bool,
    #[serde(default = "default_session_racing")]
    pub session_state: i32,
    pub ego_lap_dist_pct: f64,
    pub ego_speed_mps: f64,
    pub ego_rpm: f64,
    pub ego_throttle: f64,
    pub ego_gear: i32,
    pub ego_yaw_rate: f64,
    /// Measured lateral acceleration (m/s^2) from `LatAccel` (0.0 in legacy recordings -> fallback to speed*yaw)
    #[serde(default)]
    pub ego_lat_accel: f64,
    /// Ego race/grid position from `PlayerCarPosition` (0 if unavailable)
    #[serde(default)]
    pub ego_position: i32,
    /// True when ego is on pit road (`OnPitRoad`)
    #[serde(default)]
    pub ego_on_pit_road: bool,
    /// Exact iRacing `PlayerTrackSurfaceMaterial` (13..=16 are rumble strips/curbs!)
    #[serde(default)]
    pub ego_track_surface_material: i32,
    /// iRacing `SessionFlags` bitfield (Green/Yellow/Caution/Blue/Start)
    #[serde(default)]
    pub session_flags: u32,
    /// Inferred driver head lateral offset in meters from SessionInfo YAML (-0.40 LHD, +0.40 RHD,
    /// 0.0 center seat). `None` when unknown (legacy recordings, Mock) -> tracker uses its default.
    #[serde(default)]
    pub ego_head_x_m: Option<f64>,
    pub lf_shock_vel: f64,
    pub rf_shock_vel: f64,
    pub car_left_right: i32,
    pub opponents: Vec<OpponentTelemetry>,
}

fn default_track_length_m() -> f64 {
    TRACK_LENGTH_M
}

fn default_true() -> bool {
    true
}

fn default_session_racing() -> i32 {
    4 // irsdk_StateRacing
}

impl TelemetryFrame {
    /// Determine whether iRacing is running and the player is actively driving on track.
    pub fn sim_run_state(&self) -> SimRunState {
        if !self.sim_connected {
            return SimRunState::Disconnected;
        }
        // Valid on-track session states: 1=GetInCar .. 6=CoolDown (0=Invalid)
        let valid_session = (1..=6).contains(&self.session_state);
        if self.is_on_track && !self.is_in_garage && !self.is_replay_playing && valid_session {
            SimRunState::ActiveDriving
        } else {
            SimRunState::InMenuOrGarage
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpponentGroundTruth {
    pub car_idx: u8,
    pub dx: f64,
    pub dy: f64,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackedCarEstimate {
    pub car_idx: u8,
    pub dx: f64,
    pub dy: f64,
    pub vx: f64,
    pub vy: f64,
    pub sigma_x: f64,
    pub confidence: f64,
    pub matched_peak_deg: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownmixMode {
    StandardStereo,
    BinauralHeadphone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Mock,
    Replay,
    WindowsLive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MockScenario {
    SimDisconnected,
    InGarageMenu,
    FullCycle,
    SoloCalibration,
    LeftOvertake,
    CurbDisturbance,
    RightCornerBattle,
    ThreeWideBattle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeConfig {
    pub enabled: bool,
    pub muted: bool,
    pub downmix_mode: DownmixMode,
    pub master_gain: f32,
    /// Optional blind-spot opponent residual boost (0.0 = natural pass-through, up to 1.5)
    pub opponent_boost: f32,
    pub output_device_name: Option<String>,
    pub input_71_device_name: Option<String>,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            muted: false,
            downmix_mode: DownmixMode::BinauralHeadphone,
            master_gain: 0.75,
            opponent_boost: 0.25,
            output_device_name: None,
            input_71_device_name: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub channels: u16,
    pub sample_rate: u32,
    pub is_default: bool,
    pub is_input: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RadarSnapshot {
    pub tick: u64,
    pub time_s: f64,
    pub provider: ProviderKind,
    pub sim_state: SimRunState,
    pub session_state: i32,
    pub radar_active: bool,
    pub scenario_label: String,
    pub calibrated: bool,
    pub proc_us: u64,
    pub ego_speed_kph: f64,
    pub ego_rpm: f64,
    pub ego_gear: i32,
    pub ego_yaw_rate: f64,
    pub car_left_right: i32,
    pub curb_artifact_score: f64,
    pub acoustic_trust: f64,
    pub excess_snr: f64,
    pub channel_rms_raw: [f32; 8],
    pub channel_rms_res: [f32; 7],
    pub bridge_stereo_rms: [f32; 2],
    /// 72-bin (5-degree step from -180 to +175) Capon azimuth spectrum for smooth polar rendering
    pub azimuth_spectrum_72: Vec<f32>,
    pub peaks_deg: Vec<f64>,
    pub cars: Vec<TrackedCarEstimate>,
    /// Populated only in Mock mode so developers can visually validate Ground Truth vs EKF
    pub ground_truth: Vec<OpponentGroundTruth>,
    /// Replay transport state (populated when provider == Replay)
    #[serde(default)]
    pub replay_tick: usize,
    #[serde(default)]
    pub replay_total_ticks: usize,
    #[serde(default)]
    pub replay_paused: bool,
    #[serde(default = "default_replay_speed")]
    pub replay_speed: f32,
}

fn default_replay_speed() -> f32 {
    1.0
}
