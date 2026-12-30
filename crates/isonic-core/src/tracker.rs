//! Multi-Target Extended Kalman Filter (EKF) fusing 60Hz telemetry + 7.1 spatial audio Capon DOA.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::PI;

use crate::dsp::AudioFeatureOutput;
use crate::types::{
    TelemetryFrame, TrackedCarEstimate, CAR_LENGTH_M, CAR_WIDTH_M, CLR_CAR_LEFT, CLR_CAR_RIGHT,
    CLR_CLEAR, CLR_LEFT_RIGHT, CLR_TWO_LEFT, CLR_TWO_RIGHT, TELEMETRY_HZ,
};

fn signed_lap_diff_m(opp_pct: f64, ego_pct: f64, track_length_m: f64) -> f64 {
    let diff = (opp_pct - ego_pct + 0.5).rem_euclid(1.0) - 0.5;
    diff * track_length_m.max(200.0)
}

fn wrap_angle_rad(a: f64) -> f64 {
    (a + PI).rem_euclid(2.0 * PI) - PI
}

struct CarEkfTrack {
    car_idx: u8,
    x: [f64; 4],      // [dx, dy, vx, vy]
    p: [[f64; 4]; 4], // covariance
    missed_ticks: u32,
    audio_updates: u32,
    ticks_since_audio: u32,
    last_rpm: f64,
    last_position: i32,
    ref_power_p0: Option<f64>,
    matched_peak_deg: Option<f64>,
}

impl CarEkfTrack {
    fn new(car_idx: u8, init_dy: f64) -> Self {
        let mut p = [[0.0_f64; 4]; 4];
        p[0][0] = 4.5;
        p[1][1] = 0.25;
        p[2][2] = 2.5;
        p[3][3] = 4.0;
        Self {
            car_idx,
            x: [0.0, init_dy, 0.0, 0.0],
            p,
            missed_ticks: 0,
            audio_updates: 0,
            ticks_since_audio: 999,
            last_rpm: 0.0,
            last_position: 0,
            ref_power_p0: None,
            matched_peak_deg: None,
        }
    }

    fn predict(&mut self, dt: f64) {
        let f = [
            [1.0, 0.0, dt, 0.0],
            [0.0, 1.0, 0.0, dt],
            [0.0, 0.0, 0.975, 0.0],
            [0.0, 0.0, 0.0, 0.995],
        ];
        // Bound lateral covariance growth for unobserved pack cars (sigma_x capped ~3.2m = half track width)
        let (q_x, q_vx) = if self.p[0][0] < 9.0 { (0.004, 0.16) } else { (0.0, 0.005) };
        let q = [q_x, 0.004, q_vx, 0.12];

        let mut x_new = [0.0_f64; 4];
        for i in 0..4 {
            for j in 0..4 {
                x_new[i] += f[i][j] * self.x[j];
            }
        }
        self.x = x_new;
        if self.x[0] >= 5.2 {
            self.x[0] = 5.2;
            if self.x[2] > 0.0 {
                self.x[2] = 0.0;
            }
        } else if self.x[0] <= -5.2 {
            self.x[0] = -5.2;
            if self.x[2] < 0.0 {
                self.x[2] = 0.0;
            }
        }

        let mut fp = [[0.0_f64; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                for k in 0..4 {
                    fp[i][j] += f[i][k] * self.p[k][j];
                }
            }
        }
        let mut p_new = [[0.0_f64; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                for k in 0..4 {
                    p_new[i][j] += fp[i][k] * f[j][k];
                }
            }
            p_new[i][i] += q[i];
        }
        self.p = p_new;
        self.matched_peak_deg = None;
        self.ticks_since_audio = self.ticks_since_audio.saturating_add(1);
    }

    fn scalar_update(&mut self, h: [f64; 4], innov: f64, r_var: f64, gate_chi2: Option<f64>) -> bool {
        let mut ph = [0.0_f64; 4];
        for i in 0..4 {
            for j in 0..4 {
                ph[i] += self.p[i][j] * h[j];
            }
        }
        let mut s = r_var;
        for i in 0..4 {
            s += h[i] * ph[i];
        }
        let s = s.max(1e-9);

        if let Some(gate) = gate_chi2 {
            if (innov * innov) / s > gate {
                return false;
            }
        }

        let mut k = [0.0_f64; 4];
        for i in 0..4 {
            k[i] = ph[i] / s;
            self.x[i] += k[i] * innov;
        }
        self.x[0] = self.x[0].clamp(-5.2, 5.2);

        // Joseph-form covariance update: (I - K H) P (I - K H)^T + R K K^T
        let mut ikh = [[0.0_f64; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                ikh[i][j] = (if i == j { 1.0 } else { 0.0 }) - k[i] * h[j];
            }
        }
        let mut tmp = [[0.0_f64; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                for m in 0..4 {
                    tmp[i][j] += ikh[i][m] * self.p[m][j];
                }
            }
        }
        let mut p_new = [[0.0_f64; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                let mut val = r_var * k[i] * k[j];
                for m in 0..4 {
                    val += tmp[i][m] * ikh[j][m];
                }
                p_new[i][j] = val;
            }
        }
        self.p = p_new;
        true
    }

    fn update_longitudinal(&mut self, z_dy: f64) {
        let innov = z_dy - self.x[1];
        self.scalar_update([0.0, 1.0, 0.0, 0.0], innov, 0.12_f64.powi(2), None);
    }

    fn expected_physical_xy(&self, curvature: f64) -> (f64, f64) {
        let dx = self.x[0];
        let dy = self.x[1];
        (dx + 0.5 * curvature * dy * dy, dy)
    }

    fn expected_azimuth_rad(&self, curvature: f64) -> f64 {
        let (px, py) = self.expected_physical_xy(curvature);
        px.atan2(py)
    }

    fn update_audio_bearing(
        &mut self,
        meas_az_rad: f64,
        curvature: f64,
        snr: f64,
        acoustic_trust: f64,
        extra_noise_mult: f64,
        bypass_gate: bool,
    ) {
        let (px, py) = self.expected_physical_xy(curvature);
        let r2 = (px * px + py * py).max(1.5);
        let h_theta = px.atan2(py);
        let innov = wrap_angle_rad(meas_az_rad - h_theta);

        let dh_ddx = py / r2;
        let dh_ddy = (py * curvature * self.x[1] - px) / r2;

        // Adaptive bearing noise: sharper at higher SNR, wider near broadside (|dy| < 2.2m)
        // where tan(90°) amplifies discrete 7.1 speaker quantization errors, and softly wider
        // when a boundary-snapped distant peak would imply unrealistic lateral distance > 4.2m.
        let broadside_inflate = if py.abs() < 2.2 {
            1.0 + 1.8 * (1.0 - py.abs() / 2.2)
        } else {
            1.0
        };
        let boundary_inflate = if py.abs() > 5.0 && meas_az_rad.cos() * py > 0.0 {
            let tan_az = (meas_az_rad.sin() / meas_az_rad.cos().abs().max(0.28)) * meas_az_rad.cos().signum();
            let implied_px = py * tan_az;
            let implied_dx = (implied_px - 0.5 * curvature * self.x[1] * self.x[1]).abs();
            let thresh = if py.abs() > 10.5 { 3.5 } else { 4.2 };
            if implied_dx > thresh {
                1.0 + 1.15 * (implied_dx - thresh).min(4.5)
            } else {
                1.0
            }
        } else {
            1.0
        };
        let base_deg = (5.0 + 14.0 / (1.0 + 0.65 * snr.max(0.1)))
            * broadside_inflate
            * boundary_inflate
            * extra_noise_mult.max(1.0);
        let sigma_rad = base_deg.to_radians() / acoustic_trust.max(0.15);
        let gate = if self.audio_updates > 10 && !bypass_gate {
            Some(14.0)
        } else {
            None
        };

        if self.scalar_update([dh_ddx, dh_ddy, 0.0, 0.0], innov, sigma_rad * sigma_rad, gate) {
            self.audio_updates += 1;
            self.ticks_since_audio = 0;
            self.matched_peak_deg = Some(meas_az_rad.to_degrees());
        }
    }

    fn update_or_calibrate_audio_range(
        &mut self,
        peak_power: f64,
        curvature: f64,
        snr: f64,
        acoustic_trust: f64,
    ) {
        if peak_power <= 1e-9 || snr < 1.2 || acoustic_trust < 0.6 {
            return;
        }
        let (px, py) = self.expected_physical_xy(curvature);
        let r_est = px.hypot(py);
        let rolloff_denom = (2.6 + (r_est - 1.6).max(0.0)).powf(2.24);

        if (3.5..=13.0).contains(&self.x[1].abs())
            && self.p[0][0].max(0.0).sqrt() < 0.95
            && self.x[0].abs() < 4.5
        {
            let p0_obs = peak_power * rolloff_denom;
            self.ref_power_p0 = Some(match self.ref_power_p0 {
                None => p0_obs,
                Some(prev) => 0.88 * prev + 0.12 * p0_obs,
            });
        }

        if self.x[1].abs() < 4.5 && px.abs() > 0.6 {
            if let Some(p0) = self.ref_power_p0 {
                let ratio = p0 / peak_power.max(1e-12);
                let r_meas = (1.6 + (ratio.powf(1.0 / 2.24) - 2.6).max(0.0)).clamp(1.9, 5.5);
                let r_pred = r_est.max(1.0);
                let innov = r_meas - r_pred;

                let dr_ddx = px / r_pred;
                let dr_ddy = (py + px * curvature * self.x[1]) / r_pred;
                let sigma_r = (0.55 + 0.8 / (1.0 + 0.4 * snr)) / acoustic_trust.max(0.25);

                self.scalar_update([dr_ddx, dr_ddy, 0.0, 0.0], innov, sigma_r * sigma_r, None);
            }
        }
    }

    fn apply_side_constraint(&mut self, side: i32) {
        let min_clearance = CAR_WIDTH_M * 0.96;
        if side < 0 && self.x[0] > -min_clearance {
            self.x[0] = -min_clearance;
            if self.x[2] > 0.0 {
                self.x[2] *= 0.3;
            }
            self.p[0][0] = self.p[0][0].min(0.85);
        } else if side > 0 && self.x[0] < min_clearance {
            self.x[0] = min_clearance;
            if self.x[2] < 0.0 {
                self.x[2] *= 0.3;
            }
            self.p[0][0] = self.p[0][0].min(0.85);
        }
    }
}

pub struct SonicRadarTracker {
    max_range_m: f64,
    tracks: BTreeMap<u8, CarEkfTrack>,
    dt: f64,
    /// Remembered adjacent column side during 2x2 Grid / Rolling Pace Laps (-1.0 = left, +1.0 = right)
    formation_adj_side: f64,
    /// Sticky 2x2 formation lane assignment per car_idx during Grid/ParadeLaps (0.0 = ego col, ±2.75 = adj col)
    formation_lane: HashMap<u8, f64>,
}

impl SonicRadarTracker {
    pub fn new(max_range_m: f64) -> Self {
        Self {
            max_range_m,
            tracks: BTreeMap::new(),
            dt: 1.0 / (TELEMETRY_HZ as f64),
            formation_adj_side: -1.0,
            formation_lane: HashMap::new(),
        }
    }

    pub fn reset(&mut self) {
        self.tracks.clear();
        self.formation_adj_side = -1.0;
        self.formation_lane.clear();
    }

    pub fn snapshot_cars(&self) -> Vec<TrackedCarEstimate> {
        self.tracks
            .values()
            .map(|tr| {
                let sigma_x = tr.p[0][0].max(1e-6).sqrt();
                let confidence = (1.0 - (sigma_x - 0.25) / 2.2).clamp(0.1, 0.99);
                TrackedCarEstimate {
                    car_idx: tr.car_idx,
                    dx: tr.x[0],
                    dy: tr.x[1],
                    vx: tr.x[2],
                    vy: tr.x[3],
                    sigma_x,
                    confidence,
                    matched_peak_deg: tr.matched_peak_deg,
                }
            })
            .collect()
    }

    fn associate_peaks(
        &self,
        active_ids: &[u8],
        audio: &AudioFeatureOutput,
        curvature: f64,
        lat_g: f64,
        is_formation_phase: bool,
    ) -> HashMap<u8, (f64, f64, f64, f64, bool)> {
        if active_ids.is_empty() || audio.peaks_deg.is_empty() {
            return HashMap::new();
        }

        let mut pairs: Vec<(f64, usize, usize, f64)> = Vec::new();
        for (ti, &cid) in active_ids.iter().enumerate() {
            let tr = &self.tracks[&cid];
            let pred_rad = tr.expected_azimuth_rad(curvature);
            let dy = tr.x[1];
            let abs_dy = dy.abs();

            // Telemetry-first: an opponent with engine OFF (<350 RPM) emits no engine sound
            if tr.last_rpm > 0.0 && tr.last_rpm < 350.0 {
                continue;
            }

            // Plan A — Formation / Rolling Pace Lap Mode (session_state == 2 or 3):
            // Rows ahead/behind (|dy| > 5.5m) NEVER consume audio peaks so pit-wall/fence
            // reflections cannot fling ±10m/±20m formation rows between -5m and +5m!
            if is_formation_phase && abs_dy > 5.5 {
                continue;
            }

            for (pi, &deg) in audio.peaks_deg.iter().enumerate() {
                let snr = audio.peaks_snr[pi];

                // During formation pace lap, require stronger SNR on adjacent car to reject fence reverb
                if is_formation_phase && snr < 3.0 {
                    continue;
                }

                // Racing far-car fence/wall protection:
                // Beyond 11m, require strong SNR (and high-freq confirmation when SNR is moderate)
                // so trackside wall reverb / curb spikes don't fling distant cars like #14 at +16m!
                if abs_dy > 13.5 && snr < 3.5 {
                    continue;
                }
                if abs_dy > 11.0 && snr < 2.5 {
                    continue;
                }
                if !is_formation_phase && abs_dy > 11.0 && snr < 6.0 && audio.hi_band_snr < 2.0 {
                    continue;
                }

                // Lateral-G Outside-Tire Scrub Guard:
                // In hard corners (|lat_g| > 0.95g), the ego car's own outside loaded tires scream
                // +5..8 dB on the outside of the turn (sign opposite to yaw_rate).
                let is_outside_turn = lat_g.abs() > 0.95 && (deg * lat_g < 0.0);
                let mut noise_mult = if is_formation_phase { 2.8 } else { 1.0_f64 };
                if abs_dy > 11.0 && !is_formation_phase {
                    noise_mult *= 1.35;
                }
                if is_outside_turn {
                    let excess_g = lat_g.abs() - 0.95;
                    if abs_dy > 6.5 {
                        if snr < 14.0 + 10.0 * excess_g {
                            continue;
                        }
                        noise_mult *= 1.0 + 1.2 * excess_g;
                    } else {
                        noise_mult *= 1.0 + 0.35 * excess_g;
                    }
                }

                if dy < -2.5 && deg.abs() < 68.0 {
                    continue;
                }
                if dy > 2.5 && deg.abs() > 112.0 {
                    continue;
                }
                // Physical lane-width angular envelope: prevents a distant car (e.g. dy=+13m)
                // from grabbing an adjacent broadside car's side peak (e.g. -73°)!
                if abs_dy > 3.0 {
                    let max_px = 6.2 + 0.5 * curvature.abs() * dy * dy;
                    let max_az_from_axis = max_px.atan2(abs_dy).to_degrees() + 20.0;
                    let ang_from_axis = if dy >= 0.0 { deg.abs() } else { 180.0 - deg.abs() };
                    if ang_from_axis > max_az_from_axis {
                        continue;
                    }
                }
                let meas_rad = deg.to_radians();
                let ang_err = wrap_angle_rad(meas_rad - pred_rad).abs();
                let max_gate_deg = if tr.audio_updates < 12 { 52.0 } else { 36.0 };
                if ang_err.to_degrees() <= max_gate_deg {
                    // Proximity + RPM telemetry priority: closer & higher-RPM cars dominate acoustically
                    let rpm_bonus = if tr.last_rpm > 4500.0 { 0.02 } else { 0.0 };
                    let cost = ang_err + 0.025 * abs_dy - 0.015 * snr.min(8.0) - rpm_bonus;
                    pairs.push((cost, ti, pi, noise_mult));
                }
            }
        }
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut used_t = HashSet::new();
        let mut used_p = HashSet::new();
        let mut matches = HashMap::new();

        for (_, ti, pi, noise_mult) in pairs {
            if used_t.contains(&ti) || used_p.contains(&pi) {
                continue;
            }
            used_t.insert(ti);
            used_p.insert(pi);
            let cid = active_ids[ti];
            matches.insert(
                cid,
                (
                    audio.peaks_deg[pi].to_radians(),
                    audio.peaks_power[pi],
                    audio.peaks_snr[pi],
                    noise_mult,
                    false,
                ),
            );
        }

        // Recovery pass: if a close car (|dy| < 4.5m) has gone >0.25s without audio AND a strong
        // unmatched side peak exists (e.g. a 3-Wide pace-lap car trapped on the wrong side), allow recovery!
        let mut recovery_pairs: Vec<(f64, usize, usize)> = Vec::new();
        for (ti, &cid) in active_ids.iter().enumerate() {
            if used_t.contains(&ti) {
                continue;
            }
            let tr = &self.tracks[&cid];
            let dy = tr.x[1];
            if dy.abs() >= 4.5 || tr.ticks_since_audio < 15 {
                continue;
            }
            for (pi, &deg) in audio.peaks_deg.iter().enumerate() {
                if used_p.contains(&pi) || audio.peaks_snr[pi] < 3.5 {
                    continue;
                }
                if deg.abs() < 30.0 || deg.abs() > 155.0 {
                    continue;
                }
                let is_outside_turn = lat_g.abs() > 1.1 && (deg * lat_g < 0.0);
                if is_outside_turn && audio.peaks_snr[pi] < 12.0 {
                    continue;
                }
                let cost = dy.abs() - 0.1 * audio.peaks_snr[pi].min(20.0);
                recovery_pairs.push((cost, ti, pi));
            }
        }
        recovery_pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, ti, pi) in recovery_pairs {
            if used_t.contains(&ti) || used_p.contains(&pi) {
                continue;
            }
            used_t.insert(ti);
            used_p.insert(pi);
            let cid = active_ids[ti];
            matches.insert(
                cid,
                (
                    audio.peaks_deg[pi].to_radians(),
                    audio.peaks_power[pi],
                    audio.peaks_snr[pi],
                    1.4,
                    true,
                ),
            );
        }

        matches
    }

    /// Enforce strict 2D rigid-body non-penetration between Ego <-> Opponents and Opponent <-> Opponent.
    /// Eliminates visual "叠影" (stacked car silhouettes) during 2x2 rolling starts, pace laps, and packs!
    fn enforce_physical_separation(
        &mut self,
        visible_ids: &[u8],
        telem: &TelemetryFrame,
        audio: &AudioFeatureOutput,
    ) {
        if visible_ids.is_empty() {
            return;
        }

        const EGO_OV_LEN: f64 = CAR_LENGTH_M + 0.12; // 4.72m
        const EGO_MIN_DX: f64 = CAR_WIDTH_M + 0.18;  // 2.18m (no car can overlap Ego!)
        const PAIR_OV_LEN: f64 = CAR_LENGTH_M + 0.12;
        const PAIR_MIN_SEP: f64 = CAR_WIDTH_M + 0.42; // 2.42m min lateral spacing between 2 side-by-side cars
        const MAX_TRACK_DX: f64 = 4.95;

        // Determine instantaneous acoustic side hint from strongest broadside peak or raw SL vs SR power
        let mut audio_side_hint: Option<f64> = None;
        let mut best_side_snr = 1.2_f64;
        for (i, &deg) in audio.peaks_deg.iter().enumerate() {
            if deg.abs() >= 30.0 && deg.abs() <= 150.0 && audio.peaks_snr[i] > best_side_snr {
                best_side_snr = audio.peaks_snr[i];
                audio_side_hint = Some(if deg < 0.0 { -1.0 } else { 1.0 });
            }
        }
        if audio_side_hint.is_none() {
            let sl = audio.channel_rms_raw[6] as f64;
            let sr = audio.channel_rms_raw[7] as f64;
            if sl > sr * 1.18 {
                audio_side_hint = Some(-1.0);
            } else if sr > sl * 1.18 {
                audio_side_hint = Some(1.0);
            }
        }

        let is_formation_phase = telem.session_state == 2 || telem.session_state == 3;

        // Update remembered adjacent formation column side from the car currently beside Ego (|dy| < 4.0m)
        if is_formation_phase {
            if let Some(&beside_id) = visible_ids.iter().find(|&&cid| {
                let tr = &self.tracks[&cid];
                tr.x[1].abs() < 4.0 && tr.x[0].abs() > 1.5 && tr.ticks_since_audio < 60
            }) {
                self.formation_adj_side = self.tracks[&beside_id].x[0].signum();
            } else if let Some(h) = audio_side_hint {
                if visible_ids.iter().any(|&cid| self.tracks[&cid].x[1].abs() < 4.0) {
                    self.formation_adj_side = h;
                }
            }
        }

        // 1. Ego-Opponent hard non-penetration (ALWAYS active, even when iRacing spotter is off on pace laps!)
        for &cid in visible_ids {
            if let Some(tr) = self.tracks.get_mut(&cid) {
                if tr.x[1].abs() < EGO_OV_LEN && tr.x[0].abs() < EGO_MIN_DX {
                    let side = if telem.car_left_right == CLR_CAR_LEFT {
                        -1.0
                    } else if telem.car_left_right == CLR_CAR_RIGHT {
                        1.0
                    } else if tr.x[0].abs() > 0.35 && tr.audio_updates > 3 {
                        tr.x[0].signum()
                    } else if let Some(h) = audio_side_hint {
                        h
                    } else if is_formation_phase {
                        self.formation_adj_side
                    } else if tr.x[0] != 0.0 {
                        tr.x[0].signum()
                    } else if cid % 2 == 0 {
                        -1.0
                    } else {
                        1.0
                    };
                    tr.x[0] = side * EGO_MIN_DX;
                    if tr.x[2] * side < 0.0 {
                        tr.x[2] *= 0.25;
                    }
                }
            }
        }

        // 2. Opponent-Opponent pairwise non-penetration (3 Gauss-Seidel relaxation passes)
        // Sort by authority: audio-locked (low sigma_x, recent audio) first, then closer |dy|, then car_idx.
        let mut order: Vec<u8> = visible_ids.to_vec();
        order.sort_by(|&a, &b| {
            let ta = &self.tracks[&a];
            let tb = &self.tracks[&b];
            let score_a = ta.p[0][0].max(0.0).sqrt() + 0.04 * ta.x[1].abs();
            let score_b = tb.p[0][0].max(0.0).sqrt() + 0.04 * tb.x[1].abs();
            score_a.total_cmp(&score_b).then_with(|| a.cmp(&b))
        });

        for _pass in 0..3 {
            for i in 0..order.len() {
                for j in (i + 1)..order.len() {
                    let id_a = order[i];
                    let id_b = order[j];
                    let (dx_a, dy_a, dx_b, dy_b, sig_a, sig_b) = {
                        let ta = &self.tracks[&id_a];
                        let tb = &self.tracks[&id_b];
                        (
                            ta.x[0],
                            ta.x[1],
                            tb.x[0],
                            tb.x[1],
                            ta.p[0][0].max(0.0).sqrt(),
                            tb.p[0][0].max(0.0).sqrt(),
                        )
                    };
                    if (dy_a - dy_b).abs() >= PAIR_OV_LEN {
                        continue;
                    }
                    let sep = (dx_b - dx_a).abs();
                    if sep >= PAIR_MIN_SEP {
                        continue;
                    }

                    // Candidate non-overlapping positions for lower-authority car B around A
                    let cand_l = dx_a - PAIR_MIN_SEP;
                    let cand_r = dx_a + PAIR_MIN_SEP;
                    let b_ego_ov = dy_b.abs() < EGO_OV_LEN;

                    let score_cand = |cand: f64| -> f64 {
                        let mut pen = 0.0;
                        if cand.abs() > MAX_TRACK_DX {
                            pen += 50.0 + 10.0 * (cand.abs() - MAX_TRACK_DX);
                        }
                        if b_ego_ov && cand.abs() < EGO_MIN_DX {
                            pen += 100.0 + 20.0 * (EGO_MIN_DX - cand.abs());
                        }
                        // Distance from B's current estimate (hysteresis -> zero flicker!)
                        pen += (cand - dx_b).abs();
                        // During 2x2 formation, gently prefer the 2-column formation layout (0.0 & adj_side * 2.6)
                        if is_formation_phase && sig_b > 1.5 {
                            let target_col = if dx_a.abs() < 1.2 {
                                self.formation_adj_side * 2.65
                            } else {
                                0.0
                            };
                            pen += 0.45 * (cand - target_col).abs();
                        }
                        pen
                    };

                    let mut target_b = if score_cand(cand_l) <= score_cand(cand_r) {
                        cand_l
                    } else {
                        cand_r
                    };

                    // If B would be pushed outside track bounds (or into Ego), also nudge A gently if A isn't tightly locked
                    if target_b.abs() > MAX_TRACK_DX {
                        let clamped_b = target_b.clamp(-MAX_TRACK_DX, MAX_TRACK_DX);
                        let push_a_dir = if clamped_b > dx_a { -1.0 } else { 1.0 };
                        let need_a = clamped_b + push_a_dir * PAIR_MIN_SEP;
                        let a_ego_ov = dy_a.abs() < EGO_OV_LEN;
                        if (!a_ego_ov || need_a.abs() >= EGO_MIN_DX) && need_a.abs() <= MAX_TRACK_DX {
                            if let Some(ta) = self.tracks.get_mut(&id_a) {
                                ta.x[0] = need_a;
                                if ta.x[2] * push_a_dir < 0.0 {
                                    ta.x[2] *= 0.3;
                                }
                            }
                            target_b = clamped_b;
                        } else {
                            // Opposite side fallback
                            let alt = if target_b > 0.0 { cand_l } else { cand_r };
                            target_b = alt.clamp(-MAX_TRACK_DX, MAX_TRACK_DX);
                        }
                    } else if b_ego_ov && target_b.abs() < EGO_MIN_DX {
                        // Flip B to the opposite side of Ego cleanly
                        target_b = if dx_a < 0.0 { EGO_MIN_DX } else { -EGO_MIN_DX };
                    }

                    let _ = sig_a;
                    if let Some(tb) = self.tracks.get_mut(&id_b) {
                        tb.x[0] = target_b;
                        tb.x[2] *= 0.35;
                    }
                }
            }

            // Re-enforce Ego clearance after pairwise pushes
            for &cid in visible_ids {
                if let Some(tr) = self.tracks.get_mut(&cid) {
                    if tr.x[1].abs() < EGO_OV_LEN && tr.x[0].abs() < EGO_MIN_DX {
                        let side = if tr.x[0] < 0.0 { -1.0 } else { 1.0 };
                        tr.x[0] = side * EGO_MIN_DX;
                    }
                }
            }
        }
    }

    /// Plan A — Telemetry-First 2×2 Formation Stabilizer for Grid (session_state=2) & Pace Laps (3).
    /// Keeps ±10m / ±20m rows locked cleanly in two stable columns (0.0m & adj_side * 2.75m) using
    /// CarIdxPosition parity when available (live iRacing) or sticky lane memory (legacy replays),
    /// while clamping adjacent |dy|<=5.5m cars to realistic formation lane width ±3.5m.
    fn apply_formation_stabilizer(
        &mut self,
        visible_ids: &[u8],
        telem: &TelemetryFrame,
        audio: &AudioFeatureOutput,
    ) {
        const ADJ_LANE_OFFSET: f64 = 2.75;

        // 1. Update adjacent formation column side from immediate side-by-side car (|dy| < 4.5m)
        if telem.ego_speed_mps > 3.0 {
            let mut best_side_snr = 2.0_f64;
            let mut peak_side: Option<f64> = None;
            for (i, &deg) in audio.peaks_deg.iter().enumerate() {
                if deg.abs() >= 45.0 && deg.abs() <= 135.0 && audio.peaks_snr[i] > best_side_snr {
                    best_side_snr = audio.peaks_snr[i];
                    peak_side = Some(if deg < 0.0 { -1.0 } else { 1.0 });
                }
            }
            if let Some(s) = peak_side {
                if visible_ids.iter().any(|&cid| self.tracks[&cid].x[1].abs() < 4.5) {
                    self.formation_adj_side = s;
                }
            }
        }
        let adj_x = self.formation_adj_side * ADJ_LANE_OFFSET;

        // 2. Group visible cars into longitudinal formation rows (|dy_i - dy_j| < 4.8m)
        let mut by_dy: Vec<u8> = visible_ids.to_vec();
        by_dy.sort_by(|a, b| self.tracks[a].x[1].total_cmp(&self.tracks[b].x[1]));

        let mut i = 0;
        while i < by_dy.len() {
            let cid_a = by_dy[i];
            let dy_a = self.tracks[&cid_a].x[1];

            // Check if paired with next car in a 2-wide row (excluding Ego's own row |dy| < 4.5m)
            if i + 1 < by_dy.len()
                && dy_a.abs() > 4.5
                && (self.tracks[&by_dy[i + 1]].x[1] - dy_a).abs() < 4.8
            {
                let cid_b = by_dy[i + 1];
                let pos_a = self.tracks[&cid_a].last_position;
                let pos_b = self.tracks[&cid_b].last_position;

                let (lane_a, lane_b) = if telem.ego_position > 0 && pos_a > 0 && pos_b > 0 {
                    // Deterministic live telemetry: same position parity as Ego => Ego's column (0.0m)!
                    let a_same = (pos_a % 2) == (telem.ego_position % 2);
                    let b_same = (pos_b % 2) == (telem.ego_position % 2);
                    if a_same && !b_same {
                        (0.0, adj_x)
                    } else if !a_same && b_same {
                        (adj_x, 0.0)
                    } else {
                        (0.0, adj_x)
                    }
                } else if let (Some(&la), Some(&lb)) =
                    (self.formation_lane.get(&cid_a), self.formation_lane.get(&cid_b))
                {
                    // Preserve sticky formation lanes so rows NEVER swap left <-> right!
                    if (la - lb).abs() > 1.0 {
                        (if la.abs() < 1.0 { 0.0 } else { adj_x }, if lb.abs() < 1.0 { 0.0 } else { adj_x })
                    } else {
                        (0.0, adj_x)
                    }
                } else if let Some(&la) = self.formation_lane.get(&cid_a) {
                    if la.abs() < 1.0 { (0.0, adj_x) } else { (adj_x, 0.0) }
                } else if let Some(&lb) = self.formation_lane.get(&cid_b) {
                    if lb.abs() < 1.0 { (adj_x, 0.0) } else { (0.0, adj_x) }
                } else {
                    // Deterministic initial 2x2 assignment based on car_idx order
                    if cid_a < cid_b { (0.0, adj_x) } else { (adj_x, 0.0) }
                };

                self.formation_lane.insert(cid_a, lane_a);
                self.formation_lane.insert(cid_b, lane_b);
                i += 2;
            } else {
                // Single car in row (either Ego's adjacent partner at |dy|<=4.5m or lone car ahead/behind)
                if dy_a.abs() <= 4.5 {
                    self.formation_lane.insert(cid_a, adj_x);
                } else if !self.formation_lane.contains_key(&cid_a) {
                    let pos_a = self.tracks[&cid_a].last_position;
                    let lane = if telem.ego_position > 0 && pos_a > 0 {
                        if (pos_a % 2) == (telem.ego_position % 2) { 0.0 } else { adj_x }
                    } else {
                        0.0
                    };
                    self.formation_lane.insert(cid_a, lane);
                }
                i += 1;
            }
        }

        // 3. Smoothly pull formation cars onto their stable 2x2 lanes:
        //    - Grid (ss==2) or stationary: lock ALL cars calmly
        //    - Pace lap (ss==3): lock rows >5.5m calmly; clamp immediate side car (|dy|<=5.5m) within ±3.5m
        let stationary = telem.session_state == 2 || telem.ego_speed_mps < 3.0;
        for &cid in visible_ids {
            if let Some(tr) = self.tracks.get_mut(&cid) {
                let target = *self.formation_lane.get(&cid).unwrap_or(&0.0);
                if stationary || tr.x[1].abs() > 5.5 {
                    tr.x[0] = 0.88 * tr.x[0] + 0.12 * target;
                    tr.x[2] *= 0.65;
                } else {
                    // Immediate side-by-side car during pace lap: keep inside realistic formation width ±3.5m
                    // and gently bias toward adj_x when no fresh strong audio
                    tr.x[0] = tr.x[0].clamp(-3.5, 3.5);
                    if tr.ticks_since_audio > 25 {
                        tr.x[0] = 0.96 * tr.x[0] + 0.04 * target;
                        tr.x[2] *= 0.85;
                    }
                }
            }
        }
    }

    pub fn step(&mut self, telem: &TelemetryFrame, audio: &AudioFeatureOutput) -> Vec<TrackedCarEstimate> {
        let curvature = telem.ego_yaw_rate / telem.ego_speed_mps.max(12.0);
        // Prefer direct iRacing LatAccel telemetry when populated; fallback to speed * yaw_rate for legacy bundles
        let lat_accel = if telem.ego_lat_accel.abs() > 1e-4 {
            telem.ego_lat_accel
        } else {
            telem.ego_speed_mps * telem.ego_yaw_rate
        };
        let lat_g = lat_accel / 9.81;
        let is_formation_phase = telem.session_state == 2 || telem.session_state == 3;

        for tr in self.tracks.values_mut() {
            tr.predict(self.dt);
            tr.missed_ticks += 1;
        }

        let mut visible_ids: Vec<u8> = Vec::new();
        for opp in &telem.opponents {
            if opp.track_surface <= 0 {
                continue;
            }
            // Telemetry-first pit-lane separation: ignore pit-lane cars when ego is racing on track
            if !telem.ego_on_pit_road && opp.on_pit_road {
                continue;
            }
            let dy = signed_lap_diff_m(opp.lap_dist_pct, telem.ego_lap_dist_pct, telem.track_length_m);
            if dy.abs() <= self.max_range_m {
                visible_ids.push(opp.car_idx);
                let tr = self
                    .tracks
                    .entry(opp.car_idx)
                    .or_insert_with(|| CarEkfTrack::new(opp.car_idx, dy));
                tr.missed_ticks = 0;
                tr.last_rpm = opp.rpm;
                tr.last_position = opp.position;
                tr.update_longitudinal(dy);
            }
        }
        visible_ids.sort_unstable();
        visible_ids.dedup();

        self.tracks.retain(|_, tr| tr.missed_ticks <= 6);
        if !is_formation_phase {
            self.formation_lane.clear();
        }

        // Audio bearing & self-calibrated range fusion
        // Frozen on stationary grid (session_state=2 or speed < 3 m/s) so parked cars never wiggle!
        let allow_audio = audio.calibrated
            && audio.acoustic_trust >= 0.28
            && !visible_ids.is_empty()
            && !(is_formation_phase && (telem.session_state == 2 || telem.ego_speed_mps < 3.0));

        if allow_audio {
            let matches = self.associate_peaks(&visible_ids, audio, curvature, lat_g, is_formation_phase);
            for &cid in &visible_ids {
                if let Some(&(meas_rad, peak_power, peak_snr, noise_mult, is_recovery)) = matches.get(&cid) {
                    if let Some(tr) = self.tracks.get_mut(&cid) {
                        if (tr.audio_updates == 0 || is_recovery) && tr.x[1].abs() > 2.0 {
                            if meas_rad.cos() * tr.x[1] > 0.0 {
                                let tan_az = (meas_rad.sin() / meas_rad.cos().abs().max(0.28))
                                    * meas_rad.cos().signum();
                                let implied_px = tr.x[1] * tan_az;
                                let implied_dx =
                                    (implied_px - 0.5 * curvature * tr.x[1] * tr.x[1]).clamp(-4.8, 4.8);
                                tr.x[0] = 0.5 * implied_dx;
                            }
                        } else if is_recovery && tr.x[1].abs() <= 2.0 {
                            // Broadside recovery: nudge onto the strong unmatched peak's side
                            tr.x[0] = if meas_rad < 0.0 { -2.6 } else { 2.6 };
                            tr.x[2] = 0.0;
                            tr.p[0][0] = tr.p[0][0].max(1.2);
                        }
                        tr.update_audio_bearing(
                            meas_rad,
                            curvature,
                            peak_snr,
                            audio.acoustic_trust,
                            noise_mult,
                            is_recovery,
                        );
                        if !is_recovery && !is_formation_phase {
                            tr.update_or_calibrate_audio_range(
                                peak_power,
                                curvature,
                                peak_snr,
                                audio.acoustic_trust,
                            );
                        }
                    }
                }
            }
        }

        // Plan A: 2×2 Formation Stabilizer during Grid & Rolling Pace Laps
        if is_formation_phase {
            self.apply_formation_stabilizer(&visible_ids, telem, audio);
        } else {
            // Racing far-car stability:
            // 1. Clamp distant solo cars (>12m) with low confidence so stray wall/curb transients never fling them to ±5.2m
            // 2. Gentle racing-line prior when unobserved >0.75s at |dy| > 8.5m
            for &cid in &visible_ids {
                let dy_i = self.tracks[&cid].x[1];
                let has_lat_neighbor = visible_ids
                    .iter()
                    .any(|&other| other != cid && (self.tracks[&other].x[1] - dy_i).abs() < CAR_LENGTH_M + 1.0);
                if !has_lat_neighbor {
                    if let Some(tr) = self.tracks.get_mut(&cid) {
                        if tr.x[1].abs() > 11.5 && tr.p[0][0] > 1.2 {
                            tr.x[0] = tr.x[0].clamp(-3.2, 3.2);
                        }
                        if tr.x[1].abs() > 8.5 && tr.ticks_since_audio > 45 {
                            tr.x[0] *= 0.985;
                            tr.x[2] *= 0.90;
                        }
                    }
                }
            }
        }

        // Native iRacing CarLeftRight telemetry constraints on overlapping cars (ALL 6 states!)
        let overlap_ids: Vec<u8> = visible_ids
            .iter()
            .copied()
            .filter(|cid| self.tracks[cid].x[1].abs() <= (CAR_LENGTH_M + 0.5))
            .collect();

        if telem.car_left_right == CLR_CAR_LEFT && overlap_ids.len() == 1 {
            if let Some(tr) = self.tracks.get_mut(&overlap_ids[0]) {
                tr.apply_side_constraint(-1);
            }
        } else if telem.car_left_right == CLR_CAR_RIGHT && overlap_ids.len() == 1 {
            if let Some(tr) = self.tracks.get_mut(&overlap_ids[0]) {
                tr.apply_side_constraint(1);
            }
        } else if telem.car_left_right == CLR_TWO_LEFT && !overlap_ids.is_empty() {
            for &cid in &overlap_ids {
                if let Some(tr) = self.tracks.get_mut(&cid) {
                    tr.apply_side_constraint(-1);
                }
            }
        } else if telem.car_left_right == CLR_TWO_RIGHT && !overlap_ids.is_empty() {
            for &cid in &overlap_ids {
                if let Some(tr) = self.tracks.get_mut(&cid) {
                    tr.apply_side_constraint(1);
                }
            }
        } else if telem.car_left_right == CLR_LEFT_RIGHT && overlap_ids.len() >= 2 {
            let mut sorted = overlap_ids.clone();
            sorted.sort_by(|a, b| self.tracks[a].x[0].total_cmp(&self.tracks[b].x[0]));
            if let Some(tr_l) = self.tracks.get_mut(&sorted[0]) {
                tr_l.apply_side_constraint(-1);
            }
            if let Some(tr_r) = self.tracks.get_mut(&sorted[sorted.len() - 1]) {
                tr_r.apply_side_constraint(1);
            }
        } else if telem.car_left_right != CLR_CLEAR {
            for cid in overlap_ids {
                if let Some(tr) = self.tracks.get_mut(&cid) {
                    if tr.x[0].abs() < CAR_WIDTH_M * 0.95 {
                        let side = if tr.x[0] <= 0.0 { -1 } else { 1 };
                        tr.apply_side_constraint(side);
                    }
                }
            }
        }

        // Strict rigid-body non-penetration solver (0% Ego-Opponent and 0% Opponent-Opponent 叠影!)
        self.enforce_physical_separation(&visible_ids, telem, audio);

        visible_ids
            .iter()
            .filter_map(|cid| self.tracks.get(cid))
            .map(|tr| {
                let sigma_x = tr.p[0][0].max(1e-6).sqrt();
                let confidence = (1.0 - (sigma_x - 0.25) / 2.2).clamp(0.1, 0.99);
                TrackedCarEstimate {
                    car_idx: tr.car_idx,
                    dx: tr.x[0],
                    dy: tr.x[1],
                    vx: tr.x[2],
                    vy: tr.x[3],
                    sigma_x,
                    confidence,
                    matched_peak_deg: tr.matched_peak_deg,
                }
            })
            .collect()
    }
}
