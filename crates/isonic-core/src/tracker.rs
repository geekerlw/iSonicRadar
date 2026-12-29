//! Multi-Target Extended Kalman Filter (EKF) fusing 60Hz telemetry + 7.1 spatial audio Capon DOA.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::PI;

use crate::dsp::AudioFeatureOutput;
use crate::types::{
    TelemetryFrame, TrackedCarEstimate, CAR_LENGTH_M, CAR_WIDTH_M, CLR_CAR_LEFT, CLR_CAR_RIGHT,
    CLR_CLEAR, CLR_LEFT_RIGHT, TELEMETRY_HZ,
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
        let q = [0.004, 0.004, 0.16, 0.12];

        let mut x_new = [0.0_f64; 4];
        for i in 0..4 {
            for j in 0..4 {
                x_new[i] += f[i][j] * self.x[j];
            }
        }
        x_new[0] = x_new[0].clamp(-7.0, 7.0);
        self.x = x_new;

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
        self.x[0] = self.x[0].clamp(-7.0, 7.0);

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
    ) {
        let (px, py) = self.expected_physical_xy(curvature);
        let r2 = (px * px + py * py).max(1.5);
        let h_theta = px.atan2(py);
        let innov = wrap_angle_rad(meas_az_rad - h_theta);

        let dh_ddx = py / r2;
        let dh_ddy = (py * curvature * self.x[1] - px) / r2;

        let base_deg = 4.5 + 14.0 / (1.0 + 0.7 * snr.max(0.1));
        let sigma_rad = base_deg.to_radians() / acoustic_trust.max(0.15);
        let gate = if self.audio_updates > 10 { Some(16.0) } else { None };

        if self.scalar_update([dh_ddx, dh_ddy, 0.0, 0.0], innov, sigma_rad * sigma_rad, gate) {
            self.audio_updates += 1;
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

        if (3.5..=13.0).contains(&self.x[1].abs()) && self.p[0][0].max(0.0).sqrt() < 0.95 {
            let p0_obs = peak_power * rolloff_denom;
            self.ref_power_p0 = Some(match self.ref_power_p0 {
                None => p0_obs,
                Some(prev) => 0.88 * prev + 0.12 * p0_obs,
            });
        }

        if self.x[1].abs() < 4.5 && px.abs() > 0.6 {
            if let Some(p0) = self.ref_power_p0 {
                let ratio = p0 / peak_power.max(1e-12);
                let r_meas = (1.6 + (ratio.powf(1.0 / 2.24) - 2.6).max(0.0)).clamp(1.85, 8.5);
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
}

impl SonicRadarTracker {
    pub fn new(max_range_m: f64) -> Self {
        Self {
            max_range_m,
            tracks: BTreeMap::new(),
            dt: 1.0 / (TELEMETRY_HZ as f64),
        }
    }

    pub fn reset(&mut self) {
        self.tracks.clear();
    }

    fn associate_peaks(
        &self,
        active_ids: &[u8],
        audio: &AudioFeatureOutput,
        curvature: f64,
    ) -> HashMap<u8, (f64, f64, f64)> {
        if active_ids.is_empty() || audio.peaks_deg.is_empty() {
            return HashMap::new();
        }

        let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
        for (ti, &cid) in active_ids.iter().enumerate() {
            let tr = &self.tracks[&cid];
            let pred_rad = tr.expected_azimuth_rad(curvature);
            let dy = tr.x[1];

            for (pi, &deg) in audio.peaks_deg.iter().enumerate() {
                if dy < -2.5 && deg.abs() < 62.0 {
                    continue;
                }
                if dy > 2.5 && deg.abs() > 118.0 {
                    continue;
                }
                let meas_rad = deg.to_radians();
                let ang_err = wrap_angle_rad(meas_rad - pred_rad).abs();
                let max_gate_deg = if tr.audio_updates < 12 { 52.0 } else { 36.0 };
                if ang_err.to_degrees() <= max_gate_deg {
                    let cost = ang_err - 0.015 * audio.peaks_snr[pi].min(8.0);
                    pairs.push((cost, ti, pi));
                }
            }
        }
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut used_t = HashSet::new();
        let mut used_p = HashSet::new();
        let mut matches = HashMap::new();

        for (_, ti, pi) in pairs {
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
                ),
            );
        }
        matches
    }

    pub fn step(&mut self, telem: &TelemetryFrame, audio: &AudioFeatureOutput) -> Vec<TrackedCarEstimate> {
        let curvature = telem.ego_yaw_rate / telem.ego_speed_mps.max(12.0);

        for tr in self.tracks.values_mut() {
            tr.predict(self.dt);
            tr.missed_ticks += 1;
        }

        let mut visible_ids: Vec<u8> = Vec::new();
        for opp in &telem.opponents {
            if opp.track_surface <= 0 {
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
                tr.update_longitudinal(dy);
            }
        }
        visible_ids.sort_unstable();
        visible_ids.dedup();

        self.tracks.retain(|_, tr| tr.missed_ticks <= 6);

        // Audio bearing & self-calibrated range fusion (gated by curb shock guard)
        if audio.calibrated && audio.acoustic_trust >= 0.28 && !visible_ids.is_empty() {
            let matches = self.associate_peaks(&visible_ids, audio, curvature);
            for &cid in &visible_ids {
                if let Some(&(meas_rad, peak_power, peak_snr)) = matches.get(&cid) {
                    if let Some(tr) = self.tracks.get_mut(&cid) {
                        if tr.audio_updates == 0 && tr.x[1].abs() > 2.0 {
                            let implied_px = tr.x[1] * meas_rad.clamp(-1.25, 1.25).tan();
                            let implied_dx =
                                (implied_px - 0.5 * curvature * tr.x[1] * tr.x[1]).clamp(-5.0, 5.0);
                            if meas_rad.cos() * tr.x[1] > 0.0 {
                                tr.x[0] = 0.5 * implied_dx;
                            }
                        }
                        tr.update_audio_bearing(meas_rad, curvature, peak_snr, audio.acoustic_trust);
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

        // Native iRacing CarLeftRight constraints on overlapping cars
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
