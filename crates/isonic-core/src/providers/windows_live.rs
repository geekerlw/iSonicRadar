//! Windows Live Provider: Native iRSDK 60Hz Shared Memory + External 7.1 Capture Audio.
//!
//! - On Windows (`#[cfg(target_os = "windows")]`): opens `Local\IRSDKMemMapFileName` directly via
//!   Kernel32 `OpenFileMappingW` / `MapViewOfFile` / `VirtualQuery` (100% read-only, EAC-safe, zero injection!).
//! - On macOS/Linux: compiles cleanly and reports idle status unless testing Replay/Mock.
//! - Audio 7.1 frames are supplied via an injectable `Audio71PullFn` closure so `isonic-audio`
//!   can feed real WASAPI 8ch Virtual Cable (or macOS BlackHole 8ch/16ch) frames seamlessly.

use crate::providers::{DataProvider, ProviderTick};
use crate::types::{
    ProviderKind, TelemetryFrame, CLR_OFF, NUM_CHANNELS_71, SAMPLES_PER_TICK, TELEMETRY_HZ,
    TRACK_LENGTH_M,
};

#[cfg(target_os = "windows")]
use crate::irsdk_parser::IrSdkMemParser;
#[cfg(target_os = "windows")]
use crate::types::SimRunState;

pub type Audio71PullFn = Box<dyn FnMut(&mut [[f32; NUM_CHANNELS_71]]) + Send>;

#[cfg(target_os = "windows")]
mod win_shm {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};

    const FILE_MAP_READ: u32 = 0x0004;
    const FALLBACK_MEM_SIZE_BYTES: usize = 1164 * 1024;

    #[repr(C)]
    struct MemoryBasicInformation {
        base_address: *mut c_void,
        allocation_base: *mut c_void,
        allocation_protect: u32,
        #[cfg(target_pointer_width = "64")]
        partition_id: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        type_: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenFileMappingW(
            dwDesiredAccess: u32,
            bInheritHandle: i32,
            lpName: *const u16,
        ) -> *mut c_void;
        fn MapViewOfFile(
            hFileMappingObject: *mut c_void,
            dwDesiredAccess: u32,
            dwFileOffsetHigh: u32,
            dwFileOffsetLow: u32,
            dwNumberOfBytesToMap: usize,
        ) -> *mut c_void;
        fn VirtualQuery(
            lpAddress: *const c_void,
            lpBuffer: *mut MemoryBasicInformation,
            dwLength: usize,
        ) -> usize;
        fn UnmapViewOfFile(lpBaseAddress: *const c_void) -> i32;
        fn CloseHandle(hObject: *mut c_void) -> i32;
    }

    pub struct SharedMemMapping {
        handle: *mut c_void,
        view: *const u8,
        len: usize,
    }

    unsafe impl Send for SharedMemMapping {}

    impl SharedMemMapping {
        pub fn try_open() -> Option<Self> {
            let name_utf16: Vec<u16> = "Local\\IRSDKMemMapFileName\0".encode_utf16().collect();
            unsafe {
                let handle = OpenFileMappingW(FILE_MAP_READ, 0, name_utf16.as_ptr());
                if handle.is_null() {
                    return None;
                }
                let view = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0);
                if view.is_null() {
                    CloseHandle(handle);
                    return None;
                }
                let mut mbi: MemoryBasicInformation = zeroed();
                let queried = VirtualQuery(
                    view as *const c_void,
                    &mut mbi,
                    size_of::<MemoryBasicInformation>(),
                );
                let len = if queried != 0 && mbi.region_size >= 112 {
                    mbi.region_size
                } else {
                    FALLBACK_MEM_SIZE_BYTES
                };
                Some(Self {
                    handle,
                    view: view as *const u8,
                    len,
                })
            }
        }

        pub fn as_slice(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.view, self.len) }
        }
    }

    impl Drop for SharedMemMapping {
        fn drop(&mut self) {
            unsafe {
                if !self.view.is_null() {
                    UnmapViewOfFile(self.view as *const c_void);
                }
                if !self.handle.is_null() {
                    CloseHandle(self.handle);
                }
            }
        }
    }
}

pub struct WindowsLiveProvider {
    tick: u64,
    audio_pull: Option<Audio71PullFn>,
    #[cfg(target_os = "windows")]
    mapping: Option<win_shm::SharedMemMapping>,
    #[cfg(target_os = "windows")]
    parser: IrSdkMemParser,
    #[cfg(target_os = "windows")]
    last_sim_tick: u64,
    #[cfg(target_os = "windows")]
    stale_ticks: u32,
}

impl WindowsLiveProvider {
    pub fn new(audio_pull: Option<Audio71PullFn>) -> Self {
        Self {
            tick: 0,
            audio_pull,
            #[cfg(target_os = "windows")]
            mapping: None,
            #[cfg(target_os = "windows")]
            parser: IrSdkMemParser::new(),
            #[cfg(target_os = "windows")]
            last_sim_tick: 0,
            #[cfg(target_os = "windows")]
            stale_ticks: 0,
        }
    }

    pub fn is_supported_platform() -> bool {
        cfg!(target_os = "windows")
    }
}

impl Default for WindowsLiveProvider {
    fn default() -> Self {
        Self::new(None)
    }
}

impl DataProvider for WindowsLiveProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::WindowsLive
    }

    fn next_tick(&mut self) -> ProviderTick {
        let tick = self.tick;
        self.tick += 1;

        let mut audio_71 = vec![[0.0_f32; NUM_CHANNELS_71]; SAMPLES_PER_TICK];
        if let Some(pull) = self.audio_pull.as_mut() {
            pull(&mut audio_71);
        }

        #[cfg(target_os = "windows")]
        {
            if self.mapping.is_none() && (tick % 60 == 0) {
                self.mapping = win_shm::SharedMemMapping::try_open();
                self.stale_ticks = 0;
            }
            let mut should_drop = false;
            if let Some(map) = &self.mapping {
                if let Some(tf) = self.parser.parse_latest_frame(map.as_slice()) {
                    if tf.tick == self.last_sim_tick {
                        self.stale_ticks += 1;
                    } else {
                        self.last_sim_tick = tf.tick;
                        self.stale_ticks = 0;
                    }
                    // If iRacing stopped updating for >1.5s, treat as disconnected and drop handle
                    if self.stale_ticks <= 90 {
                        let label = match tf.sim_run_state() {
                            SimRunState::ActiveDriving => format!(
                                "iracing_live ({:.2}km)",
                                self.parser.track_length_m / 1000.0
                            ),
                            SimRunState::InMenuOrGarage => {
                                "iracing_standby_menu_or_garage".to_string()
                            }
                            SimRunState::Disconnected => "waiting_for_iracing_shm".to_string(),
                        };
                        return ProviderTick {
                            telemetry: tf,
                            audio_71,
                            scenario_label: label,
                            ground_truth: Vec::new(),
                        };
                    }
                }
                should_drop = true;
            }
            if should_drop {
                self.mapping = None;
                self.stale_ticks = 0;
            }
        }

        ProviderTick {
            telemetry: TelemetryFrame {
                tick,
                time_s: (tick as f64) / (TELEMETRY_HZ as f64),
                track_length_m: TRACK_LENGTH_M,
                sim_connected: false,
                is_on_track: false,
                is_in_garage: false,
                is_replay_playing: false,
                session_state: 0,
                ego_lap_dist_pct: 0.0,
                ego_speed_mps: 0.0,
                ego_rpm: 0.0,
                ego_throttle: 0.0,
                ego_gear: 0,
                ego_yaw_rate: 0.0,
                ego_lat_accel: 0.0,
                ego_position: 0,
                ego_on_pit_road: false,
                ego_track_surface_material: 0,
                session_flags: 0,
                ego_head_x_m: None,
                lf_shock_vel: 0.0,
                rf_shock_vel: 0.0,
                car_left_right: CLR_OFF,
                opponents: Vec::new(),
            },
            audio_71,
            scenario_label: if cfg!(target_os = "windows") {
                "waiting_for_iracing_shm".to_string()
            } else {
                "windows_only_use_mock_or_replay".to_string()
            },
            ground_truth: Vec::new(),
        }
    }
}
