//! High-level RadarEngine orchestrating:
//!   DataProvider (60Hz telem + 7.1 audio) -> SpatialAudioProcessor -> SonicRadarTracker
//!                                         -> Downmixer71To20 (Plan 1 audio bridge!)

use std::path::Path;
use std::time::Instant;

use crate::downmix::Downmixer71To20;
use crate::dsp::SpatialAudioProcessor;
use crate::providers::mock::MockProvider;
use crate::providers::replay::{ReplayError, ReplayProvider};
use crate::providers::windows_live::{Audio71PullFn, WindowsLiveProvider};
use crate::providers::DataProvider;
use crate::recorder::{BundleRecorder, RecorderError, ReplayBundleInfo};
use crate::tracker::SonicRadarTracker;
use crate::types::{
    BridgeConfig, MockScenario, ProviderKind, RadarSnapshot, SimRunState, NUM_DIR_CHANNELS,
    SAMPLES_PER_TICK, SAMPLE_RATE,
};

pub struct TickOutput {
    pub snapshot: RadarSnapshot,
    /// 800 stereo frames (48kHz, 16.67ms) ready for real-time 2.0 audio bridge playback
    pub bridge_stereo_20: Vec<[f32; 2]>,
}

pub struct RadarEngine {
    provider: Box<dyn DataProvider>,
    dsp: SpatialAudioProcessor,
    tracker: SonicRadarTracker,
    downmixer: Downmixer71To20,
    bridge_cfg: BridgeConfig,
    recorder: Option<BundleRecorder>,
}

impl RadarEngine {
    pub fn new_mock(seed: u64) -> Self {
        let mut tracker = SonicRadarTracker::new(24.0);
        tracker.set_acoustic_geometry(0.0, 0.0);
        Self {
            provider: Box::new(MockProvider::new(seed)),
            dsp: SpatialAudioProcessor::new(SAMPLE_RATE),
            tracker,
            downmixer: Downmixer71To20::new(SAMPLE_RATE),
            bridge_cfg: BridgeConfig::default(),
            recorder: None,
        }
    }

    pub fn set_provider(&mut self, provider: Box<dyn DataProvider>) {
        match provider.kind() {
            ProviderKind::Mock => self.tracker.set_acoustic_geometry(0.0, 0.0),
            ProviderKind::Replay | ProviderKind::WindowsLive => {
                self.tracker.set_acoustic_geometry(-0.40, 1.15);
            }
        }
        self.provider = provider;
        self.dsp.reset_calibration();
        self.tracker.reset();
    }

    /// Inform tracker whether live 7.1 capture actually provides >=6 discrete channels.
    /// If Windows fell back to 2ch stereo, gracefully disables audio lateral estimation to prevent ghosts!
    pub fn set_audio_71_healthy(&mut self, healthy: bool) {
        self.tracker.set_audio_71_healthy(healthy);
    }

    pub fn switch_provider_kind(&mut self, kind: ProviderKind, audio_pull: Option<Audio71PullFn>) {
        match kind {
            ProviderKind::Mock => self.set_provider(Box::new(MockProvider::new(42))),
            ProviderKind::WindowsLive => {
                self.set_provider(Box::new(WindowsLiveProvider::new(audio_pull)))
            }
            ProviderKind::Replay => {}
        }
    }

    pub fn load_replay_bundle(&mut self, bundle_dir: &Path) -> Result<(), ReplayError> {
        let rep = ReplayProvider::load(
            &bundle_dir.join("telemetry.jsonl"),
            &bundle_dir.join("audio_71.wav"),
        )?;
        self.set_provider(Box::new(rep));
        Ok(())
    }

    pub fn start_recording(
        &mut self,
        recordings_dir: &Path,
        session_name: &str,
    ) -> Result<(), RecorderError> {
        let rec = BundleRecorder::start(recordings_dir, session_name)?;
        self.recorder = Some(rec);
        Ok(())
    }

    pub fn stop_recording(&mut self) -> Result<Option<ReplayBundleInfo>, RecorderError> {
        if let Some(rec) = self.recorder.take() {
            Ok(Some(rec.finish()?))
        } else {
            Ok(None)
        }
    }

    pub fn recording_ticks(&self) -> Option<u64> {
        self.recorder.as_ref().map(|r| r.ticks_recorded())
    }

    pub fn set_mock_scenario(&mut self, scenario: MockScenario) {
        self.provider.set_mock_scenario(scenario);
        self.tracker.reset();
    }

    pub fn bridge_config(&self) -> &BridgeConfig {
        &self.bridge_cfg
    }

    pub fn set_bridge_config(&mut self, cfg: BridgeConfig) {
        self.bridge_cfg = cfg;
    }

    pub fn reset_calibration(&mut self) {
        self.dsp.reset_calibration();
        self.tracker.reset();
    }

    pub fn seek_replay(&mut self, tick: usize) {
        self.provider.seek_replay(tick);
        self.tracker.reset();
    }

    pub fn set_replay_paused(&mut self, paused: bool) {
        self.provider.set_replay_paused(paused);
    }

    pub fn set_replay_speed(&mut self, speed: f32) {
        self.provider.set_replay_speed(speed);
    }

    /// Run one 60Hz tick: DSP + EKF + 7.1->2.0 Bridge Downmix (+ optional bundle recording).
    /// Automatically stays silent / low-CPU whenever iRacing is disconnected or in menu/garage!
    pub fn step(&mut self) -> TickOutput {
        let (replay_tick, replay_total_ticks, replay_paused, replay_speed) =
            self.provider.replay_progress().unwrap_or((0, 0, false, 1.0));
        let p_tick = self.provider.next_tick();
        let sim_state = p_tick.telemetry.sim_run_state();
        let radar_active = sim_state == SimRunState::ActiveDriving;

        // Only record ticks when sim is actively connected
        if sim_state != SimRunState::Disconnected {
            if let Some(rec) = self.recorder.as_mut() {
                let _ = rec.write_tick(&p_tick.telemetry, &p_tick.audio_71);
            }
        }

        let t0 = Instant::now();

        // Silent Standby Mode: skip heavy DSP/EKF when not actively driving on track
        if !radar_active {
            self.tracker.reset();

            let (bridge_stereo_20, bridge_stereo_rms) = match sim_state {
                SimRunState::Disconnected if self.provider.kind() != ProviderKind::WindowsLive => {
                    (vec![[0.0_f32; 2]; SAMPLES_PER_TICK], [0.0, 0.0])
                }
                SimRunState::Disconnected | SimRunState::InMenuOrGarage => {
                    // Always keep clean neutral 7.1->2.0 pass-through active in WindowsLive mode
                    // (even in iRacing launcher/loading/menu/replay) so running iSonicRadar NEVER mutes game audio!
                    let mut clean_cfg = self.bridge_cfg.clone();
                    clean_cfg.opponent_boost = 0.0;
                    let empty_res: [[f32; NUM_DIR_CHANNELS]; 0] = [];
                    self.downmixer
                        .process_block(&p_tick.audio_71, &empty_res, &clean_cfg, 0.0)
                }
                SimRunState::ActiveDriving => unreachable!(),
            };

            let proc_us = t0.elapsed().as_micros() as u64;
            return TickOutput {
                snapshot: RadarSnapshot {
                    tick: p_tick.telemetry.tick,
                    time_s: p_tick.telemetry.time_s,
                    provider: self.provider.kind(),
                    sim_state,
                    session_state: p_tick.telemetry.session_state,
                    radar_active: false,
                    scenario_label: p_tick.scenario_label,
                    calibrated: self.dsp.is_calibrated(),
                    proc_us,
                    ego_speed_kph: 0.0,
                    ego_rpm: 0.0,
                    ego_gear: 0,
                    ego_yaw_rate: 0.0,
                    car_left_right: 1,
                    curb_artifact_score: 0.0,
                    acoustic_trust: 0.0,
                    excess_snr: 0.0,
                    channel_rms_raw: [0.0; 8],
                    channel_rms_res: [0.0; 7],
                    bridge_stereo_rms,
                    azimuth_spectrum_72: vec![0.0; 72],
                    peaks_deg: Vec::new(),
                    cars: Vec::new(),
                    ground_truth: Vec::new(),
                    replay_tick,
                    replay_total_ticks,
                    replay_paused,
                    replay_speed,
                },
                bridge_stereo_20,
            };
        }

        // While replay is paused, freeze DSP/tracker state and output silent stereo (no audio buzz!)
        if replay_paused {
            let proc_us = t0.elapsed().as_micros() as u64;
            return TickOutput {
                snapshot: RadarSnapshot {
                    tick: p_tick.telemetry.tick,
                    time_s: p_tick.telemetry.time_s,
                    provider: self.provider.kind(),
                    sim_state,
                    session_state: p_tick.telemetry.session_state,
                    radar_active: true,
                    scenario_label: p_tick.scenario_label,
                    calibrated: self.dsp.is_calibrated(),
                    proc_us,
                    ego_speed_kph: p_tick.telemetry.ego_speed_mps * 3.6,
                    ego_rpm: p_tick.telemetry.ego_rpm,
                    ego_gear: p_tick.telemetry.ego_gear,
                    ego_yaw_rate: p_tick.telemetry.ego_yaw_rate,
                    car_left_right: p_tick.telemetry.car_left_right,
                    curb_artifact_score: 0.0,
                    acoustic_trust: 1.0,
                    excess_snr: 0.0,
                    channel_rms_raw: [0.0; 8],
                    channel_rms_res: [0.0; 7],
                    bridge_stereo_rms: [0.0, 0.0],
                    azimuth_spectrum_72: vec![0.0; 72],
                    peaks_deg: Vec::new(),
                    cars: self.tracker.snapshot_cars(),
                    ground_truth: Vec::new(),
                    replay_tick,
                    replay_total_ticks,
                    replay_paused,
                    replay_speed,
                },
                bridge_stereo_20: vec![[0.0_f32; 2]; SAMPLES_PER_TICK],
            };
        }

        let audio_feat = self.dsp.process_frame(&p_tick.audio_71, &p_tick.telemetry);
        let cars = self.tracker.step(&p_tick.telemetry, &audio_feat);
        let (bridge_stereo_20, bridge_stereo_rms) = self.downmixer.process_block(
            &p_tick.audio_71,
            &audio_feat.residual_dir7,
            &self.bridge_cfg,
            audio_feat.acoustic_trust,
        );

        let proc_us = t0.elapsed().as_micros() as u64;

        // Downsample 360-deg spectrum into 72 bins (5-degree max pooling) for compact UI rendering
        let mut spec_72 = Vec::with_capacity(72);
        for chunk in audio_feat.azimuth_spectrum_360.chunks_exact(5) {
            let max_v = chunk.iter().copied().fold(0.0_f64, f64::max);
            spec_72.push(max_v as f32);
        }

        let snapshot = RadarSnapshot {
            tick: p_tick.telemetry.tick,
            time_s: p_tick.telemetry.time_s,
            provider: self.provider.kind(),
            sim_state,
            session_state: p_tick.telemetry.session_state,
            radar_active: true,
            scenario_label: p_tick.scenario_label,
            calibrated: audio_feat.calibrated,
            proc_us,
            ego_speed_kph: p_tick.telemetry.ego_speed_mps * 3.6,
            ego_rpm: p_tick.telemetry.ego_rpm,
            ego_gear: p_tick.telemetry.ego_gear,
            ego_yaw_rate: p_tick.telemetry.ego_yaw_rate,
            car_left_right: p_tick.telemetry.car_left_right,
            curb_artifact_score: audio_feat.curb_artifact_score,
            acoustic_trust: audio_feat.acoustic_trust,
            excess_snr: audio_feat.excess_snr,
            channel_rms_raw: audio_feat.channel_rms_raw,
            channel_rms_res: audio_feat.channel_rms_res,
            bridge_stereo_rms,
            azimuth_spectrum_72: spec_72,
            peaks_deg: audio_feat.peaks_deg,
            cars,
            ground_truth: p_tick.ground_truth,
            replay_tick,
            replay_total_ticks,
            replay_paused,
            replay_speed,
        };

        TickOutput {
            snapshot,
            bridge_stereo_20,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_core_matches_accuracy_and_realtime_budget() {
        let mut engine = RadarEngine::new_mock(42);
        let total_ticks = 42 * 60; // full 42s 5-scenario benchmark
        let mut errs = Vec::new();
        let mut sbs_errs = Vec::new();
        let mut curb_false_alarms = 0usize;
        let mut proc_us_sum = 0u64;
        let mut bridge_energy_sum = 0.0_f64;

        for _ in 0..total_ticks {
            let out = engine.step();
            let snap = &out.snapshot;
            proc_us_sum += snap.proc_us;
            bridge_energy_sum += (snap.bridge_stereo_rms[0] + snap.bridge_stereo_rms[1]) as f64;

            if snap.scenario_label == "3_curb_disturbance" && snap.curb_artifact_score > 0.3 {
                if !snap.cars.is_empty() {
                    curb_false_alarms += 1;
                }
            }

            for gt in &snap.ground_truth {
                if !gt.active || gt.dy.abs() > 18.0 {
                    continue;
                }
                if let Some(est) = snap.cars.iter().find(|c| c.car_idx == gt.car_idx) {
                    let err = (est.dx - gt.dx).abs();
                    errs.push(err);
                    if gt.dy.abs() <= 4.6 {
                        sbs_errs.push(err);
                    }
                }
            }
        }

        let mae: f64 = errs.iter().sum::<f64>() / (errs.len().max(1) as f64);
        let sbs_mae: f64 = sbs_errs.iter().sum::<f64>() / (sbs_errs.len().max(1) as f64);
        let avg_us = (proc_us_sum as f64) / (total_ticks as f64);

        println!(
            "Rust Core Benchmark -> Close MAE (<=18m): {:.3}m | Side-by-Side MAE: {:.3}m | Curb FA: {} | Avg Proc: {:.1} us/tick",
            mae, sbs_mae, curb_false_alarms, avg_us
        );

        assert!(mae < 1.05, "Expected close-range lateral MAE < 1.05m, got {:.3}m", mae);
        assert!(sbs_mae < 0.25, "Expected side-by-side MAE < 0.25m, got {:.3}m", sbs_mae);
        assert_eq!(curb_false_alarms, 0, "Expected 0 false alarms during solo curb strike");
        // Budget < 1000 us/tick (< 6% of a 16.67ms 60Hz frame) — catches perf regressions without
        // flaking on slower virtualized Windows CI runners (~55-65 us on Apple Silicon).
        assert!(avg_us < 1000.0, "Expected realtime proc budget < 1000 us/tick, got {:.1} us", avg_us);
        assert!(bridge_energy_sum > 10.0, "7.1 -> 2.0 bridge must emit audible stereo output");
    }

    #[test]
    fn standby_modes_stay_silent_and_inactive() {
        let mut engine = RadarEngine::new_mock(42);
        engine.set_mock_scenario(MockScenario::SimDisconnected);
        let out_disc = engine.step();
        assert_eq!(out_disc.snapshot.sim_state, SimRunState::Disconnected);
        assert!(!out_disc.snapshot.radar_active);
        assert!(out_disc.snapshot.cars.is_empty());
        assert_eq!(out_disc.snapshot.bridge_stereo_rms, [0.0, 0.0]);

        engine.set_mock_scenario(MockScenario::InGarageMenu);
        let out_gar = engine.step();
        assert_eq!(out_gar.snapshot.sim_state, SimRunState::InMenuOrGarage);
        assert!(!out_gar.snapshot.radar_active);
        assert!(out_gar.snapshot.cars.is_empty());
    }
}
