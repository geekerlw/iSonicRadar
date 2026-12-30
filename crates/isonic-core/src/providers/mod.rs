//! irDashies-inspired cross-platform Provider abstraction for Telemetry + 7.1 Audio.
//!
//! - `MockProvider`: runs natively on macOS & Windows for zero-sim development and UI testing
//! - `ReplayProvider`: plays back recorded Windows iRacing bundles (telemetry.jsonl + 7.1 WAV)
//! - `WindowsLiveProvider`: Windows-only native iRSDK shared memory + 7.1 virtual cable capture

pub mod mock;
pub mod replay;
pub mod windows_live;

use crate::types::{
    MockScenario, OpponentGroundTruth, ProviderKind, TelemetryFrame, NUM_CHANNELS_71,
};

#[derive(Debug, Clone)]
pub struct ProviderTick {
    pub telemetry: TelemetryFrame,
    pub audio_71: Vec<[f32; NUM_CHANNELS_71]>,
    pub scenario_label: String,
    pub ground_truth: Vec<OpponentGroundTruth>,
}

pub trait DataProvider: Send {
    fn kind(&self) -> ProviderKind;
    fn next_tick(&mut self) -> ProviderTick;
    fn set_mock_scenario(&mut self, _scenario: MockScenario) {}
    /// Optional replay transport state: (current_tick, total_ticks, paused, speed)
    fn replay_progress(&self) -> Option<(usize, usize, bool, f32)> {
        None
    }
    fn seek_replay(&mut self, _tick: usize) {}
    fn set_replay_paused(&mut self, _paused: bool) {}
    fn set_replay_speed(&mut self, _speed: f32) {}
}
