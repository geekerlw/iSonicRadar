//! Real-time 7.1 Spatial Audio DSP Pipeline in Pure Rust.
//!
//! Pipeline per 60Hz tick (800 samples @ 48kHz):
//!   1. Bandpass 150Hz - 4.5kHz on 7 horizontal directional channels
//!   2. Online solo calibration (learns dominant ego steering vector + 6D wind covariance)
//!   3. Exact rank-1 ego subspace nulling -> produces ego-cancelled 7ch residual (usable by bridge boost!)
//!   4. Speed-adaptive 6D whitening + Whitened Capon (MVDR) 360° azimuth spectrum
//!   5. Parabolic circular peak detection + Suspension-shock curb guard

use crate::math::{invert_6x6, jacobi_eigen_symmetric, BandpassFilter};
use crate::types::{
    TelemetryFrame, CLR_CLEAR, NUM_CHANNELS_71, NUM_DIR_CHANNELS, SAMPLE_RATE,
};
use crate::vbap::{vbap_dir7, DIR_INDICES};

#[derive(Debug, Clone)]
pub struct AudioFeatureOutput {
    pub calibrated: bool,
    pub curb_artifact_score: f64,
    pub acoustic_trust: f64,
    pub excess_snr: f64,
    pub channel_rms_raw: [f32; NUM_CHANNELS_71],
    pub channel_rms_res: [f32; NUM_DIR_CHANNELS],
    pub azimuth_spectrum_360: [f64; 360],
    pub peaks_deg: Vec<f64>,
    pub peaks_power: Vec<f64>,
    pub peaks_snr: Vec<f64>,
    /// Ego-cancelled 7-channel directional residual block (for optional opponent audio boost in 7.1->2.0 bridge)
    pub residual_dir7: Vec<[f32; NUM_DIR_CHANNELS]>,
}

fn signed_lap_diff_m(opp_pct: f64, ego_pct: f64, track_length_m: f64) -> f64 {
    let diff = (opp_pct - ego_pct + 0.5).rem_euclid(1.0) - 0.5;
    diff * track_length_m.max(200.0)
}

pub struct SpatialAudioProcessor {
    filters: Vec<BandpassFilter>,
    vbap_dict: [[f64; NUM_DIR_CHANNELS]; 360],

    solo_frames: usize,
    calib_min_frames: usize,
    cov_ego_accum: [[f64; 7]; 7],
    speed_norm_accum: f64,

    u_ego: Option<[f64; 7]>,
    u_perp: Option<[[f64; 6]; 7]>, // 7 rows x 6 cols
    w_6d: Option<[[f64; 6]; 6]>,   // 6x6 whitening matrix
    ref_speed: f64,

    r_y_ema: Option<[[f64; 6]; 6]>,
    shock_ema: f64,
}

impl SpatialAudioProcessor {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as f64;
        let filters = (0..NUM_DIR_CHANNELS)
            .map(|_| BandpassFilter::new(sr, 150.0, 4500.0))
            .collect();

        let mut vbap_dict = [[0.0_f64; NUM_DIR_CHANNELS]; 360];
        for i in 0..360 {
            let deg = -180.0 + i as f64;
            vbap_dict[i] = vbap_dir7(deg);
        }

        Self {
            filters,
            vbap_dict,
            solo_frames: 0,
            calib_min_frames: 90, // 1.5 seconds of clean solo driving
            cov_ego_accum: [[0.0; 7]; 7],
            speed_norm_accum: 0.0,
            u_ego: None,
            u_perp: None,
            w_6d: None,
            ref_speed: 50.0,
            r_y_ema: None,
            shock_ema: 0.0,
        }
    }

    pub fn reset_calibration(&mut self) {
        self.solo_frames = 0;
        self.cov_ego_accum = [[0.0; 7]; 7];
        self.speed_norm_accum = 0.0;
        self.u_ego = None;
        self.u_perp = None;
        self.w_6d = None;
        self.r_y_ema = None;
        self.shock_ema = 0.0;
    }

    pub fn is_calibrated(&self) -> bool {
        self.u_perp.is_some() && self.w_6d.is_some()
    }

    fn is_solo_clean_frame(&self, telem: &TelemetryFrame, curb_score: f64) -> bool {
        if telem.car_left_right != CLR_CLEAR || curb_score > 0.25 || telem.ego_speed_mps < 20.0 {
            return false;
        }
        for opp in &telem.opponents {
            if signed_lap_diff_m(opp.lap_dist_pct, telem.ego_lap_dist_pct, telem.track_length_m).abs() < 28.0 {
                return false;
            }
        }
        true
    }

    fn update_calibration_matrices(&mut self) {
        let inv_n = 1.0 / (self.solo_frames.max(1) as f64);
        let mut cov_avg = [[0.0_f64; 7]; 7];
        for i in 0..7 {
            for j in 0..7 {
                cov_avg[i][j] = self.cov_ego_accum[i][j] * inv_n;
            }
        }

        let (_eigvals, eigvecs) = jacobi_eigen_symmetric::<7>(&cov_avg);
        // Column 6 (largest eigenvalue) = coherent ego engine/whine spatial steering vector
        let mut u_ego = [0.0_f64; 7];
        let mut u_perp = [[0.0_f64; 6]; 7];
        for r in 0..7 {
            u_ego[r] = eigvecs[r][6];
            for c in 0..6 {
                u_perp[r][c] = eigvecs[r][c];
            }
        }

        // Compute R_w = U_perp^T * cov_avg * U_perp (6x6)
        let mut tmp = [[0.0_f64; 6]; 7]; // cov_avg * U_perp
        for i in 0..7 {
            for c in 0..6 {
                let mut s = 0.0;
                for k in 0..7 {
                    s += cov_avg[i][k] * u_perp[k][c];
                }
                tmp[i][c] = s;
            }
        }
        let mut r_w = [[0.0_f64; 6]; 6];
        let mut diag_sum = 0.0;
        for a in 0..6 {
            for b in 0..6 {
                let mut s = 0.0;
                for i in 0..7 {
                    s += u_perp[i][a] * tmp[i][b];
                }
                r_w[a][b] = s;
            }
            diag_sum += r_w[a][a];
        }
        let reg = 0.08 * (diag_sum / 6.0) + 1e-9;
        for a in 0..6 {
            r_w[a][a] += reg;
        }

        // Symmetric inverse square root W_6d = V * diag(1/sqrt(lambda)) * V^T
        let (w_vals, w_vecs) = jacobi_eigen_symmetric::<6>(&r_w);
        let mut w_6d = [[0.0_f64; 6]; 6];
        for i in 0..6 {
            for j in 0..6 {
                let mut s = 0.0;
                for k in 0..6 {
                    let inv_sqrt = 1.0 / w_vals[k].max(1e-10).sqrt();
                    s += w_vecs[i][k] * inv_sqrt * w_vecs[j][k];
                }
                w_6d[i][j] = s;
            }
        }

        self.u_ego = Some(u_ego);
        self.u_perp = Some(u_perp);
        self.w_6d = Some(w_6d);
        self.ref_speed = (self.speed_norm_accum * inv_n).max(25.0);
    }

    fn find_peaks(
        capon_snr: &[f64; 360],
        src_power: &[f64; 360],
        min_snr: f64,
        min_sep_deg: usize,
        max_peaks: usize,
    ) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        let mut candidates: Vec<(f64, usize)> = Vec::new();
        for i in 0..360 {
            let v = capon_snr[i];
            if v < min_snr {
                continue;
            }
            let prev = capon_snr[(i + 359) % 360];
            let next = capon_snr[(i + 1) % 360];
            if v >= prev && v >= next {
                candidates.push((v, i));
            }
        }
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));

        let mut selected: Vec<usize> = Vec::new();
        for &(_, idx) in &candidates {
            let far_enough = selected.iter().all(|&s| {
                let d1 = (idx + 360 - s) % 360;
                let d2 = (s + 360 - idx) % 360;
                d1.min(d2) >= min_sep_deg
            });
            if far_enough {
                selected.push(idx);
                if selected.len() >= max_peaks {
                    break;
                }
            }
        }

        let mut peaks_deg = Vec::with_capacity(selected.len());
        let mut peaks_power = Vec::with_capacity(selected.len());
        let mut peaks_snr = Vec::with_capacity(selected.len());

        for idx in selected {
            let y0 = capon_snr[(idx + 359) % 360];
            let y1 = capon_snr[idx];
            let y2 = capon_snr[(idx + 1) % 360];
            let denom = y0 - 2.0 * y1 + y2;
            let delta = if denom.abs() > 1e-9 {
                (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            let base_deg = -180.0 + idx as f64;
            let deg = (base_deg + delta + 180.0).rem_euclid(360.0) - 180.0;
            peaks_deg.push(deg);
            peaks_power.push(src_power[idx]);
            peaks_snr.push(y1);
        }

        (peaks_deg, peaks_power, peaks_snr)
    }

    pub fn process_frame(
        &mut self,
        audio_71: &[[f32; NUM_CHANNELS_71]],
        telem: &TelemetryFrame,
    ) -> AudioFeatureOutput {
        let n = audio_71.len().max(1);
        let inv_n = 1.0 / (n as f64);

        // 1. Raw RMS & Curb shock guard
        let mut raw_sq = [0.0_f64; NUM_CHANNELS_71];
        for frame in audio_71 {
            for ch in 0..NUM_CHANNELS_71 {
                let v = frame[ch] as f64;
                raw_sq[ch] += v * v;
            }
        }
        let mut channel_rms_raw = [0.0_f32; NUM_CHANNELS_71];
        for ch in 0..NUM_CHANNELS_71 {
            channel_rms_raw[ch] = ((raw_sq[ch] * inv_n + 1e-12).sqrt()) as f32;
        }

        let shock_mag = telem.lf_shock_vel.abs().max(telem.rf_shock_vel.abs());
        let alpha_s = if shock_mag > self.shock_ema { 0.55 } else { 0.12 };
        self.shock_ema = (1.0 - alpha_s) * self.shock_ema + alpha_s * shock_mag;
        let curb_score = ((self.shock_ema - 0.18) / 0.35).clamp(0.0, 1.0);
        let acoustic_trust = (1.0 - 0.92 * curb_score).clamp(0.05, 1.0);

        // 2. Bandpass filter 7 directional channels & build 7x7 covariance
        let mut x7_bp = vec![[0.0_f64; NUM_DIR_CHANNELS]; n];
        let mut cov_7 = [[0.0_f64; 7]; 7];

        for (i, frame) in audio_71.iter().enumerate() {
            let mut row = [0.0_f64; NUM_DIR_CHANNELS];
            for (d, &ch) in DIR_INDICES.iter().enumerate() {
                row[d] = self.filters[d].process(frame[ch] as f64);
            }
            x7_bp[i] = row;
            for a in 0..7 {
                for b in a..7 {
                    cov_7[a][b] += row[a] * row[b];
                }
            }
        }
        for a in 0..7 {
            for b in a..7 {
                cov_7[a][b] *= inv_n;
                cov_7[b][a] = cov_7[a][b];
            }
        }

        // 3. Online solo ego calibration
        if self.is_solo_clean_frame(telem, curb_score) {
            if self.solo_frames < 360 {
                for a in 0..7 {
                    for b in 0..7 {
                        self.cov_ego_accum[a][b] += cov_7[a][b];
                    }
                }
                self.speed_norm_accum += telem.ego_speed_mps;
                self.solo_frames += 1;
            } else {
                let decay = 0.995;
                for a in 0..7 {
                    for b in 0..7 {
                        self.cov_ego_accum[a][b] = decay * self.cov_ego_accum[a][b] + cov_7[a][b];
                    }
                }
                self.speed_norm_accum = decay * self.speed_norm_accum + telem.ego_speed_mps;
                self.solo_frames = ((decay * self.solo_frames as f64) as usize) + 1;
            }

            if self.solo_frames >= self.calib_min_frames
                && (!self.is_calibrated() || self.solo_frames % 30 == 0)
            {
                self.update_calibration_matrices();
            }
        }

        let (u_ego, u_perp, w_6d) = match (self.u_ego, self.u_perp, self.w_6d) {
            (Some(ue), Some(up), Some(w)) => (ue, up, w),
            _ => {
                return AudioFeatureOutput {
                    calibrated: false,
                    curb_artifact_score: curb_score,
                    acoustic_trust: 0.0,
                    excess_snr: 0.0,
                    channel_rms_raw,
                    channel_rms_res: [0.0; NUM_DIR_CHANNELS],
                    azimuth_spectrum_360: [0.0; 360],
                    peaks_deg: Vec::new(),
                    peaks_power: Vec::new(),
                    peaks_snr: Vec::new(),
                    residual_dir7: vec![[0.0; NUM_DIR_CHANNELS]; n],
                };
            }
        };

        // 4. Rank-1 ego subspace nulling -> 7-ch residual + 6D covariance
        let mut residual_dir7 = vec![[0.0_f32; NUM_DIR_CHANNELS]; n];
        let mut res_sq = [0.0_f64; NUM_DIR_CHANNELS];
        let mut r_y = [[0.0_f64; 6]; 6];

        for (i, row) in x7_bp.iter().enumerate() {
            let mut dot_ego = 0.0;
            for d in 0..7 {
                dot_ego += row[d] * u_ego[d];
            }
            for d in 0..7 {
                let r = row[d] - dot_ego * u_ego[d];
                residual_dir7[i][d] = r as f32;
                res_sq[d] += r * r;
            }

            let mut y6 = [0.0_f64; 6];
            for c in 0..6 {
                let mut s = 0.0;
                for d in 0..7 {
                    s += row[d] * u_perp[d][c];
                }
                y6[c] = s;
            }
            for a in 0..6 {
                for b in a..6 {
                    r_y[a][b] += y6[a] * y6[b];
                }
            }
        }

        let mut channel_rms_res = [0.0_f32; NUM_DIR_CHANNELS];
        for d in 0..7 {
            channel_rms_res[d] = ((res_sq[d] * inv_n + 1e-12).sqrt()) as f32;
        }
        for a in 0..6 {
            for b in a..6 {
                r_y[a][b] *= inv_n;
                r_y[b][a] = r_y[a][b];
            }
        }

        // Smooth 6D covariance with short ~45ms EMA
        let r_y_ema = match self.r_y_ema {
            None => r_y,
            Some(prev) => {
                let mut next = [[0.0_f64; 6]; 6];
                for a in 0..6 {
                    for b in 0..6 {
                        next[a][b] = 0.62 * prev[a][b] + 0.38 * r_y[a][b];
                    }
                }
                next
            }
        };
        self.r_y_ema = Some(r_y_ema);

        // Speed-adaptive wind whitening W_eff = W_6d / sqrt((v / v_ref)^3)
        let speed_ratio = (telem.ego_speed_mps / self.ref_speed).clamp(0.55, 1.55);
        let inv_wind_sqrt = 1.0 / (speed_ratio.powi(3)).sqrt();
        let mut w_eff = [[0.0_f64; 6]; 6];
        for a in 0..6 {
            for b in 0..6 {
                w_eff[a][b] = w_6d[a][b] * inv_wind_sqrt;
            }
        }

        // R_tilde = W_eff * R_y_ema * W_eff^T
        let mut tmp6 = [[0.0_f64; 6]; 6];
        for a in 0..6 {
            for b in 0..6 {
                let mut s = 0.0;
                for k in 0..6 {
                    s += w_eff[a][k] * r_y_ema[k][b];
                }
                tmp6[a][b] = s;
            }
        }
        let mut r_tilde = [[0.0_f64; 6]; 6];
        let mut trace = 0.0;
        for a in 0..6 {
            for b in 0..6 {
                let mut s = 0.0;
                for k in 0..6 {
                    s += tmp6[a][k] * w_eff[b][k];
                }
                r_tilde[a][b] = s;
            }
            trace += r_tilde[a][a];
        }
        let excess_snr = (trace - 6.0).max(0.0);

        // Regularized inverse (R_tilde + 0.15 * I)^-1
        let mut r_reg = r_tilde;
        for a in 0..6 {
            r_reg[a][a] += 0.15;
        }
        let r_inv = invert_6x6(&r_reg);

        // 5. 360-degree Whitened Capon (MVDR) Azimuth Spectrum
        let mut capon_snr = [0.0_f64; 360];
        let mut src_power = [0.0_f64; 360];

        for ang_idx in 0..360 {
            let g = &self.vbap_dict[ang_idx];

            // ug = U_perp^T * g (6D)
            let mut ug = [0.0_f64; 6];
            let mut phys_gain_sq = 1e-6;
            for c in 0..6 {
                let mut s = 0.0;
                for d in 0..7 {
                    s += u_perp[d][c] * g[d];
                }
                ug[c] = s;
                phys_gain_sq += s * s;
            }

            // h = W_eff * ug (6D)
            let mut h = [0.0_f64; 6];
            let mut h_norm_sq = 1e-12;
            for a in 0..6 {
                let mut s = 0.0;
                for c in 0..6 {
                    s += w_eff[a][c] * ug[c];
                }
                h[a] = s;
                h_norm_sq += s * s;
            }

            let inv_h_norm = 1.0 / h_norm_sq.sqrt();
            let mut v = [0.0_f64; 6];
            for a in 0..6 {
                v[a] = h[a] * inv_h_norm;
            }

            // quad = v^T * R_inv * v
            let mut quad = 0.0;
            for a in 0..6 {
                let mut rv = 0.0;
                for b in 0..6 {
                    rv += r_inv[a][b] * v[b];
                }
                quad += v[a] * rv;
            }

            let snr = (1.0 / quad.max(1e-9) - 1.15).max(0.0);
            capon_snr[ang_idx] = snr;
            src_power[ang_idx] = (snr / h_norm_sq.max(1e-6)) * (1.0 / phys_gain_sq.max(0.15));
        }

        let (peaks_deg, peaks_power, peaks_snr) = Self::find_peaks(&capon_snr, &src_power, 0.85, 28, 3);

        AudioFeatureOutput {
            calibrated: true,
            curb_artifact_score: curb_score,
            acoustic_trust,
            excess_snr,
            channel_rms_raw,
            channel_rms_res,
            azimuth_spectrum_360: capon_snr,
            peaks_deg,
            peaks_power,
            peaks_snr,
            residual_dir7,
        }
    }
}

impl Default for SpatialAudioProcessor {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}
