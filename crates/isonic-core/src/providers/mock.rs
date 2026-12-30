//! High-fidelity synthetic iRacing 60Hz telemetry + 48kHz 7.1 VBAP audio mock provider.
//!
//! Enables full macOS development (with real-time 7.1 -> 2.0 audio playback through CoreAudio!)
//! without requiring Windows or a running iRacing instance.

use std::f64::consts::TAU;

use crate::math::BandpassFilter;
use crate::providers::{DataProvider, ProviderTick};
use crate::types::{
    MockScenario, OpponentGroundTruth, OpponentTelemetry, ProviderKind, TelemetryFrame,
    CAR_LENGTH_M, CLR_CAR_LEFT, CLR_CAR_RIGHT, CLR_CLEAR, CLR_LEFT_RIGHT, NUM_CHANNELS_71,
    SAMPLES_PER_TICK, SAMPLE_RATE, SPEED_OF_SOUND, TELEMETRY_HZ, TRACK_LENGTH_M,
};
use crate::vbap::vbap_71_gains;

struct FastRng {
    state: u64,
}

impl FastRng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.max(1),
        }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    #[inline]
    fn uniform01(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    /// Fast Box-Muller Gaussian N(0, 1)
    #[inline]
    fn normal(&mut self) -> f64 {
        let u1 = self.uniform01().max(1e-12);
        let u2 = self.uniform01();
        (-2.0 * u1.ln()).sqrt() * (TAU * u2).cos()
    }
}

fn smoothstep(t: f64, t0: f64, t1: f64) -> f64 {
    let x = ((t - t0) / (t1 - t0).max(1e-9)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

fn lerp_piecewise(t: f64, knots: &[(f64, f64)]) -> f64 {
    if t <= knots[0].0 {
        return knots[0].1;
    }
    if t >= knots[knots.len() - 1].0 {
        return knots[knots.len() - 1].1;
    }
    for w in knots.windows(2) {
        let (t0, v0) = w[0];
        let (t1, v1) = w[1];
        if t >= t0 && t <= t1 {
            let s = smoothstep(t, t0, t1);
            return v0 + (v1 - v0) * s;
        }
    }
    knots[knots.len() - 1].1
}

fn compute_car_left_right(opponents: &[OpponentGroundTruth]) -> i32 {
    let mut has_left = false;
    let mut has_right = false;
    let overlap_y = CAR_LENGTH_M + 0.35;
    for opp in opponents {
        if !opp.active {
            continue;
        }
        if opp.dy.abs() <= overlap_y && opp.dx.abs() <= 5.5 {
            if opp.dx < -0.5 {
                has_left = true;
            } else if opp.dx > 0.5 {
                has_right = true;
            }
        }
    }
    match (has_left, has_right) {
        (true, true) => CLR_LEFT_RIGHT,
        (true, false) => CLR_CAR_LEFT,
        (false, true) => CLR_CAR_RIGHT,
        (false, false) => CLR_CLEAR,
    }
}

pub struct MockProvider {
    rng: FastRng,
    scenario: MockScenario,
    tick: u64,
    cycle_time_s: f64,
    ego_lap_dist_m: f64,
    ego_phase: f64,
    ego_whine_phase: f64,
    prev_ego_rpm: f64,
    opp1_phase: f64,
    opp2_phase: f64,
    prev_opp1_dist: f64,
    prev_opp2_dist: f64,

    ego_engine_gains: [f64; NUM_CHANNELS_71],
    ego_wind_gains: [f64; NUM_CHANNELS_71],
    left_curb_gains: [f64; NUM_CHANNELS_71],

    wind_shared_bp: BandpassFilter,
    wind_ch_bp: Vec<BandpassFilter>,
    curb_bp: BandpassFilter,
    opp1_tire_bp: BandpassFilter,
    opp2_tire_bp: BandpassFilter,
}

impl MockProvider {
    pub fn new(seed: u64) -> Self {
        let sr = SAMPLE_RATE as f64;
        let g_p4 = vbap_71_gains(4.0);
        let g_m30 = vbap_71_gains(-30.0);
        let g_p30 = vbap_71_gains(30.0);
        let g_m135 = vbap_71_gains(-135.0);
        let g_p135 = vbap_71_gains(135.0);
        let g_m90 = vbap_71_gains(-90.0);
        let g_p90 = vbap_71_gains(90.0);

        let mut ego_engine_gains = [0.0_f64; NUM_CHANNELS_71];
        for ch in 0..NUM_CHANNELS_71 {
            ego_engine_gains[ch] = 0.55 * g_p4[ch]
                + 0.22 * g_m30[ch]
                + 0.20 * g_p30[ch]
                + 0.14 * g_m135[ch]
                + 0.14 * g_p135[ch]
                + 0.08 * g_m90[ch]
                + 0.08 * g_p90[ch];
        }
        ego_engine_gains[3] = 0.65;

        Self {
            rng: FastRng::new(seed),
            scenario: MockScenario::FullCycle,
            tick: 0,
            cycle_time_s: 0.0,
            ego_lap_dist_m: 200.0,
            ego_phase: 0.0,
            ego_whine_phase: 0.0,
            prev_ego_rpm: 5200.0,
            opp1_phase: 0.7,
            opp2_phase: 2.1,
            prev_opp1_dist: 40.0,
            prev_opp2_dist: 40.0,
            ego_engine_gains,
            ego_wind_gains: [0.42, 0.40, 0.30, 0.05, 0.22, 0.22, 0.28, 0.26],
            left_curb_gains: [0.78, 0.16, 0.15, 0.55, 0.32, 0.08, 0.72, 0.10],
            wind_shared_bp: BandpassFilter::new(sr, 180.0, 1800.0),
            wind_ch_bp: (0..NUM_CHANNELS_71)
                .map(|_| BandpassFilter::new(sr, 180.0, 1800.0))
                .collect(),
            curb_bp: BandpassFilter::new(sr, 60.0, 750.0),
            opp1_tire_bp: BandpassFilter::new(sr, 400.0, 3200.0),
            opp2_tire_bp: BandpassFilter::new(sr, 400.0, 3200.0),
        }
    }

    fn scenario_bounds(sc: MockScenario) -> (f64, f64) {
        match sc {
            MockScenario::SimDisconnected | MockScenario::InGarageMenu => (0.0, 6.0),
            MockScenario::FullCycle => (0.0, 42.0),
            MockScenario::SoloCalibration => (0.0, 6.0),
            MockScenario::LeftOvertake => (6.0, 17.0),
            MockScenario::CurbDisturbance => (17.0, 22.0),
            MockScenario::RightCornerBattle => (22.0, 31.0),
            MockScenario::ThreeWideBattle => (31.0, 42.0),
        }
    }

    fn scenario_label_at(t: f64) -> &'static str {
        if t < 6.0 {
            "1_solo_calibration"
        } else if t < 17.0 {
            "2_left_overtake"
        } else if t < 22.0 {
            "3_curb_disturbance"
        } else if t < 31.0 {
            "4_right_corner_battle"
        } else {
            "5_three_wide_battle"
        }
    }

    fn synth_engine_sample(
        rpm: f64,
        throttle: f64,
        phase: &mut f64,
        cylinders: f64,
        doppler: f64,
        timbre_seed: f64,
    ) -> f64 {
        let f0 = (rpm / 60.0) * (cylinders * 0.5) * doppler;
        *phase = (*phase + TAU * f0 / (SAMPLE_RATE as f64)).rem_euclid(TAU * 4.0);
        let p = *phase;
        let tb = 0.45 + 0.55 * throttle.clamp(0.0, 1.0);
        let sig = 0.38 * (0.5 * p + timbre_seed).sin()
            + 1.00 * (1.0 * p + 2.0 * timbre_seed).sin()
            + 0.42 * tb * (1.5 * p + 3.0 * timbre_seed).sin()
            + 0.72 * tb * (2.0 * p + 4.0 * timbre_seed).sin()
            + 0.28 * tb * (2.5 * p + 5.0 * timbre_seed).sin()
            + 0.45 * tb * (3.0 * p + 6.0 * timbre_seed).sin()
            + 0.24 * tb * (4.0 * p + 7.0 * timbre_seed).sin();
        (1.35 * tb * sig).tanh()
    }
}

impl DataProvider for MockProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Mock
    }

    fn set_mock_scenario(&mut self, scenario: MockScenario) {
        self.scenario = scenario;
        let (start_t, _) = Self::scenario_bounds(scenario);
        self.cycle_time_s = start_t;
    }

    fn next_tick(&mut self) -> ProviderTick {
        let dt = 1.0 / (TELEMETRY_HZ as f64);

        // Simulated standby states for testing auto-hide / silent mode on macOS
        if matches!(
            self.scenario,
            MockScenario::SimDisconnected | MockScenario::InGarageMenu
        ) {
            let tick = self.tick;
            self.tick += 1;
            let connected = self.scenario == MockScenario::InGarageMenu;
            return ProviderTick {
                telemetry: TelemetryFrame {
                    tick,
                    time_s: (tick as f64) * dt,
                    track_length_m: TRACK_LENGTH_M,
                    sim_connected: connected,
                    is_on_track: false,
                    is_in_garage: connected,
                    is_replay_playing: false,
                    session_state: if connected { 1 } else { 0 },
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
                    lf_shock_vel: 0.0,
                    rf_shock_vel: 0.0,
                    car_left_right: CLR_CLEAR,
                    opponents: Vec::new(),
                },
                audio_71: vec![[0.0_f32; NUM_CHANNELS_71]; SAMPLES_PER_TICK],
                scenario_label: if connected {
                    "standby_in_garage_menu".to_string()
                } else {
                    "standby_sim_disconnected".to_string()
                },
                ground_truth: Vec::new(),
            };
        }

        let (t_start, t_end) = Self::scenario_bounds(self.scenario);
        if self.cycle_time_s < t_start || self.cycle_time_s >= t_end {
            self.cycle_time_s = t_start;
        }
        let t = self.cycle_time_s;
        let tick = self.tick;

        // 1. Ego kinematics
        let ego_speed = lerp_piecewise(
            t,
            &[
                (0.0, 34.0),
                (3.0, 52.0),
                (6.0, 62.0),
                (17.0, 64.0),
                (21.5, 58.0),
                (23.5, 42.0),
                (28.5, 44.0),
                (31.0, 56.0),
                (42.0, 63.0),
            ],
        );
        let (ego_gear, base_rpm) = if ego_speed < 38.0 {
            (2, 5200.0 + (ego_speed - 26.0) * 210.0)
        } else if ego_speed < 48.0 {
            (3, 5400.0 + (ego_speed - 38.0) * 210.0)
        } else if ego_speed < 57.0 {
            (4, 5500.0 + (ego_speed - 48.0) * 220.0)
        } else {
            (5, 5600.0 + (ego_speed - 57.0) * 240.0)
        };
        let ego_rpm = (base_rpm + 35.0 * (2.5 * t).sin()).clamp(4500.0, 7800.0);
        let ego_throttle = if (21.8..=23.6).contains(&t) {
            0.12
        } else if t > 23.6 && t < 27.5 {
            0.55
        } else {
            0.92
        };

        let curvature = if (22.5..=30.5).contains(&t) {
            0.0125 * smoothstep(t, 22.5, 24.0) * (1.0 - smoothstep(t, 29.0, 30.5))
        } else {
            0.0
        };
        let ego_yaw_rate = ego_speed * curvature;

        let curb_env = if (18.0..=20.6).contains(&t) {
            smoothstep(t, 18.0, 18.3) * (1.0 - smoothstep(t, 20.2, 20.6))
        } else {
            0.0
        };

        let lf_shock_vel =
            0.06 * self.rng.normal() + curb_env * (0.95 * (TAU * 24.0 * t).sin() + 0.35 * self.rng.normal());
        let rf_shock_vel = 0.06 * self.rng.normal() + 0.12 * curb_env * 0.2 * self.rng.normal();

        self.ego_lap_dist_m = (self.ego_lap_dist_m + ego_speed * dt).rem_euclid(TRACK_LENGTH_M);
        let ego_lap_pct = self.ego_lap_dist_m / TRACK_LENGTH_M;

        // 2. Opponents ground-truth trajectories
        let mut opps_gt = Vec::with_capacity(2);
        if (6.0..17.0).contains(&t) {
            let dy1 = lerp_piecewise(
                t,
                &[(6.0, -21.0), (8.5, -13.0), (11.0, -3.5), (12.8, 0.2), (14.5, 4.0), (17.0, 18.0)],
            );
            let dx1 = lerp_piecewise(
                t,
                &[(6.0, -0.3), (7.5, -0.6), (9.2, -2.9), (11.5, -2.5), (13.0, -2.15), (14.8, -2.7), (17.0, -0.5)],
            );
            opps_gt.push(OpponentGroundTruth { car_idx: 1, dx: dx1, dy: dy1, active: true });
        } else if (22.0..31.0).contains(&t) {
            let dy1 = lerp_piecewise(
                t,
                &[(22.0, -17.0), (24.5, -7.0), (26.5, -0.5), (28.5, 2.5), (31.0, 15.0)],
            );
            let dx1 = lerp_piecewise(
                t,
                &[(22.0, 0.4), (23.8, 2.8), (26.5, 2.45), (28.8, 2.9), (31.0, 1.0)],
            );
            opps_gt.push(OpponentGroundTruth { car_idx: 1, dx: dx1, dy: dy1, active: true });
        } else if (31.0..=42.0).contains(&t) {
            let dy1 = lerp_piecewise(
                t,
                &[(31.0, -18.0), (34.0, -6.0), (36.5, 0.0), (39.0, 5.5), (42.0, 17.0)],
            );
            let dx1 = lerp_piecewise(
                t,
                &[(31.0, -1.2), (33.5, -3.0), (36.5, -2.7), (39.5, -2.8), (42.0, -1.5)],
            );
            opps_gt.push(OpponentGroundTruth { car_idx: 1, dx: dx1, dy: dy1, active: true });
        }

        if (31.5..=42.0).contains(&t) {
            let dy2 = lerp_piecewise(
                t,
                &[(31.5, 16.0), (34.5, 5.0), (36.8, -0.4), (39.5, -6.5), (42.0, -18.0)],
            );
            let dx2 = lerp_piecewise(
                t,
                &[(31.5, 1.0), (34.0, 3.2), (36.8, 2.85), (39.5, 3.1), (42.0, 1.8)],
            );
            opps_gt.push(OpponentGroundTruth { car_idx: 2, dx: dx2, dy: dy2, active: true });
        }

        // 3. Public telemetry frame (NO opponent dx!)
        let mut opp_telem = Vec::with_capacity(opps_gt.len());
        let mut opp_audio_params = Vec::with_capacity(opps_gt.len());
        for opp in &opps_gt {
            let noisy_dy = opp.dy + 0.10 * self.rng.normal();
            let pct = (self.ego_lap_dist_m + noisy_dy).rem_euclid(TRACK_LENGTH_M) / TRACK_LENGTH_M;
            let mult = if opp.car_idx == 1 { 0.93 } else { 1.06 };
            let rpm = (ego_rpm * mult + 220.0 * (1.9 * t + opp.car_idx as f64).sin()).clamp(4400.0, 8100.0);
            opp_telem.push(OpponentTelemetry {
                car_idx: opp.car_idx,
                lap_dist_pct: pct,
                rpm,
                track_surface: 1,
                position: 0,
                on_pit_road: false,
            });

            let phys_x = opp.dx + 0.5 * curvature * opp.dy * opp.dy;
            let phys_y = opp.dy;
            let dist = phys_x.hypot(phys_y);
            if dist <= 45.0 {
                let prev_d = if opp.car_idx == 1 {
                    let d = self.prev_opp1_dist;
                    self.prev_opp1_dist = dist;
                    d
                } else {
                    let d = self.prev_opp2_dist;
                    self.prev_opp2_dist = dist;
                    d
                };
                let radial_vel = (dist - prev_d) / dt;
                let doppler = (SPEED_OF_SOUND / (SPEED_OF_SOUND + radial_vel)).clamp(0.85, 1.18);
                let d_eff = dist.max(1.6);
                let atten = 0.24 * (2.6 / (2.6 + (d_eff - 1.6).powf(1.12)));
                let az_deg = phys_x.atan2(phys_y).to_degrees();
                let gains = vbap_71_gains(az_deg);
                opp_audio_params.push((opp.car_idx, rpm, doppler, atten, gains));
            }
        }

        let clr = compute_car_left_right(&opps_gt);

        // 4. Synthesize 800-sample 7.1 spatial audio block
        let mut audio_71 = vec![[0.0_f32; NUM_CHANNELS_71]; SAMPLES_PER_TICK];
        let whine_freq = 42.0 * ego_speed;
        let wind_scale = 0.055 * (ego_speed / 55.0).powf(1.6);
        let rpm_start = self.prev_ego_rpm;
        self.prev_ego_rpm = ego_rpm;

        for s in 0..SAMPLES_PER_TICK {
            let frac = (s as f64) / (SAMPLES_PER_TICK as f64);
            let cur_rpm = rpm_start + (ego_rpm - rpm_start) * frac;
            let ego_eng = Self::synth_engine_sample(cur_rpm, ego_throttle, &mut self.ego_phase, 8.0, 1.0, 0.0);

            self.ego_whine_phase =
                (self.ego_whine_phase + TAU * whine_freq / (SAMPLE_RATE as f64)).rem_euclid(TAU);
            let ego_whine = 0.09 * (0.4 + 0.6 * ego_throttle) * self.ego_whine_phase.sin();
            let ego_mono = 0.42 * ego_eng + ego_whine;

            let wind_sh = self.wind_shared_bp.process(self.rng.normal());
            let curb_mono = if curb_env > 1e-4 {
                let tt = t + (s as f64) / (SAMPLE_RATE as f64);
                let ser = (TAU * 48.0 * tt).sin() + 0.6 * (TAU * 96.0 * tt).sin();
                let cn = self.curb_bp.process(self.rng.normal());
                curb_env * (0.28 * cn + 0.14 * ser)
            } else {
                0.0
            };

            let mut frame = [0.0_f64; NUM_CHANNELS_71];
            for ch in 0..NUM_CHANNELS_71 {
                let w_ind = self.wind_ch_bp[ch].process(self.rng.normal());
                frame[ch] = ego_mono * self.ego_engine_gains[ch]
                    + wind_scale * (0.55 * wind_sh + 0.65 * w_ind) * self.ego_wind_gains[ch]
                    + curb_mono * self.left_curb_gains[ch]
                    + 0.0025 * self.rng.normal();
            }

            // Add opponent 3D spatial voices
            for &(car_idx, rpm, doppler, atten, gains) in &opp_audio_params {
                let (opp_eng, opp_tire) = if car_idx == 1 {
                    let e = Self::synth_engine_sample(rpm, 0.85, &mut self.opp1_phase, 6.0, doppler, 1.3);
                    let ti = 0.14 * self.opp1_tire_bp.process(self.rng.normal());
                    (e, ti)
                } else {
                    let e = Self::synth_engine_sample(rpm, 0.85, &mut self.opp2_phase, 10.0, doppler, 2.6);
                    let ti = 0.14 * self.opp2_tire_bp.process(self.rng.normal());
                    (e, ti)
                };
                let mono = atten * (0.85 * opp_eng + opp_tire);
                for ch in 0..NUM_CHANNELS_71 {
                    frame[ch] += mono * gains[ch];
                }
            }

            for ch in 0..NUM_CHANNELS_71 {
                audio_71[s][ch] = frame[ch].clamp(-0.98, 0.98) as f32;
            }
        }

        let scenario_label = Self::scenario_label_at(t).to_string();
        self.tick += 1;
        self.cycle_time_s += dt;
        if self.cycle_time_s >= t_end {
            self.cycle_time_s = t_start;
        }

        ProviderTick {
            telemetry: TelemetryFrame {
                tick,
                time_s: t,
                track_length_m: TRACK_LENGTH_M,
                sim_connected: true,
                is_on_track: true,
                is_in_garage: false,
                is_replay_playing: false,
                session_state: 4,
                ego_lap_dist_pct: ego_lap_pct,
                ego_speed_mps: ego_speed,
                ego_rpm,
                ego_throttle,
                ego_gear,
                ego_yaw_rate,
                ego_lat_accel: ego_speed * ego_yaw_rate,
                ego_position: 0,
                ego_on_pit_road: false,
                ego_track_surface_material: if curb_env > 0.25 { 13 } else { 1 },
                session_flags: 0x0004,
                lf_shock_vel,
                rf_shock_vel,
                car_left_right: clr,
                opponents: opp_telem,
            },
            audio_71,
            scenario_label,
            ground_truth: opps_gt,
        }
    }
}
