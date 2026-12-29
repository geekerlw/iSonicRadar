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
}
