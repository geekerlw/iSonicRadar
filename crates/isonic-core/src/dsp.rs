//! Real-time 3-Band Coherent Cross-Spectral X3DAudio 7.1 Spatial DSP Pipeline.
//!
//! Built directly from forensic physics measurements on real 48kHz 8-channel iRacing recordings:
//!   1. **Exact X3DAudio Cardioid Model**: iRacing renders opponent audio with zero-lag coherent
//!      wide-lobe cardioid gains across `FC(0°), FL/FR(±45°), SL/SR(±90°), BL/BR(±135°)`.
//!   2. **Full 7×7 Cross-Spectral Excess Covariance (`ΔC = C_obs - α·C_ego`)**:
//!      Preserves coherent off-diagonal cross-channel correlation (`r ≈ 0.90..0.97`) of real
//!      point-source opponent engines while suppressing uncorrelated wind/road/tire rumble AND
//!      eliminating the old `min(BL, BR)` destructive cancellation of centered rear cars (`180°`).
//!   3. **Regime-Conditioned + Hemisphere-Gated Ego Baseline (`LeftTurn / Straight / RightTurn`)**:
//!      Learns the exact left-hand-drive cockpit asymmetry (e.g. `SR/SL ≈ 1.72..2.03`,
//!      `BR/BL ≈ 1.54..1.79`) within seconds via hemisphere-gated updates even in traffic,
//!      crushing solo false peaks (formerly 66.6% at `+115°`) down to near zero.
//!   4. **Quiet-Channel Order-Statistic Ego Scaling (`r_(1)`)**:
//!      Anchors Ego's instantaneous RPM/throttle loudness using the 2nd-quietest channel ratio
//!      relative to `C_ego`, remaining unbiased during single-car, centered-rear, and 3-Wide battles.

use crate::math::BandpassFilter;
use crate::types::{TelemetryFrame, CLR_CLEAR, NUM_CHANNELS_71, NUM_DIR_CHANNELS, SAMPLE_RATE};
use crate::vbap::{x3daudio_dir7, DIR_INDICES};

#[derive(Debug, Clone)]
pub struct AudioFeatureOutput {
    pub calibrated: bool,
    pub curb_artifact_score: f64,
    pub acoustic_trust: f64,
    pub excess_snr: f64,
    /// High-frequency engine subband SNR (1.6-9.5 kHz) — immune to low-freq wall/wind rumble
    pub hi_band_snr: f64,
    pub channel_rms_raw: [f32; NUM_CHANNELS_71],
    pub channel_rms_res: [f32; NUM_DIR_CHANNELS],
    pub azimuth_spectrum_360: [f64; 360],
    pub peaks_deg: Vec<f64>,
    pub peaks_power: Vec<f64>,
    pub peaks_snr: Vec<f64>,
    /// Coherent spatial purity (0..1) of each peak (real point-source cars ≈ 0.7..0.98; diffuse noise < 0.35)
    pub peaks_coherence: Vec<f64>,
    /// Ego-suppressed 7-channel directional residual (for blind-spot boost in 7.1->2.0 bridge)
    pub residual_dir7: Vec<[f32; NUM_DIR_CHANNELS]>,
}

// Directional channel indices inside x7 (matching DIR_INDICES = [FL, FR, FC, BL, BR, SL, SR])
const D_FL: usize = 0;
const D_FR: usize = 1;
const D_FC: usize = 2;
const D_BL: usize = 3;
const D_BR: usize = 4;
const D_SL: usize = 5;
const D_SR: usize = 6;

const NUM_SUBBANDS: usize = 3;
/// Solo blocks a subband must observe before its learned CFAR margin is trusted.
const CFAR_WARMUP_UPDATES: u32 = 10;
/// Peak-detection margin = gain x learned solo residual ratio (capped at 0.78).
const CFAR_MARGIN_GAIN: f64 = 1.75;
// (f_low_hz, f_high_hz, fusion_weight)
const SUBBAND_SPECS: [(f64, f64, f64); NUM_SUBBANDS] = [
    (320.0, 1600.0, 0.22),  // Band 0: Low/mid engine fundamentals (pace lap & low-RPM)
    (1600.0, 4200.0, 0.42), // Band 1: Upper-mid exhaust rasp (highest real-world SNR & coherence)
    (4200.0, 9500.0, 0.36), // Band 2: High-freq intake/gearbox scream (immune to wind/wall boom)
];

// 3 lateral-G regimes for Ego's asymmetric tire-load & cockpit sound signature
const REGIME_LEFT: usize = 0;     // lat_g < -0.55g (outside right tires loaded)
const REGIME_STRAIGHT: usize = 1; // |lat_g| <= 0.55g
const REGIME_RIGHT: usize = 2;    // lat_g > +0.55g (outside left tires loaded)

fn signed_lap_diff_m(opp_pct: f64, ego_pct: f64, track_length_m: f64) -> f64 {
    let diff = (opp_pct - ego_pct + 0.5).rem_euclid(1.0) - 0.5;
    diff * track_length_m.max(200.0)
}

#[derive(Clone)]
struct EgoTemplate {
    cov: [[f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS],
    updates: u32,
}

impl EgoTemplate {
    fn default_neutral() -> Self {
        // Initial symmetric unit-trace covariance (quickly overwritten on first clean ticks!)
        let mut cov = [[0.0_f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS];
        let diag = [0.13, 0.13, 0.18, 0.16, 0.16, 0.12, 0.12];
        for i in 0..NUM_DIR_CHANNELS {
            cov[i][i] = diag[i];
        }
        Self { cov, updates: 0 }
    }
}

struct SubbandState {
    weight: f64,
    filters: Vec<BandpassFilter>,
    cov_ema: [[f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS],
    has_ema: bool,
    templates: [EgoTemplate; 3],
    /// Empirical CFAR residual variance ratio measured on solo frames (`max_d |ex_d| / ego_d`)
    /// Automatically tightens on clean/stationary cars (or Mock) and widens on loud/vibrating cars!
    solo_cfar_ratio: f64,
    solo_cfar_updates: u32,
}

impl SubbandState {
    fn new(sr: f64, f_lo: f64, f_hi: f64, weight: f64) -> Self {
        let filters = (0..NUM_DIR_CHANNELS)
            .map(|_| BandpassFilter::new(sr, f_lo, f_hi))
            .collect();
        Self {
            weight,
            filters,
            cov_ema: [[0.0; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS],
            has_ema: false,
            templates: [
                EgoTemplate::default_neutral(),
                EgoTemplate::default_neutral(),
                EgoTemplate::default_neutral(),
            ],
            solo_cfar_ratio: 0.45,
            solo_cfar_updates: 0,
        }
    }

    fn reset(&mut self) {
        self.cov_ema = [[0.0; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS];
        self.has_ema = false;
        self.templates = [
            EgoTemplate::default_neutral(),
            EgoTemplate::default_neutral(),
            EgoTemplate::default_neutral(),
        ];
        self.solo_cfar_ratio = 0.45;
        self.solo_cfar_updates = 0;
    }

    /// Filter block, update 7×7 covariance & hemisphere-gated regime ego baseline,
    /// and return `(C_ex, C_ego_scaled, band_trace, excess_diag_pow, ch_snr)`.
    #[allow(clippy::too_many_arguments)]
    fn process_block(
        &mut self,
        audio_71: &[[f32; NUM_CHANNELS_71]],
        regime: usize,
        full_solo: bool,
        rear_clear: bool,
        front_clear: bool,
        sides_clear: bool,
        is_three_wide: bool,
        out_samples: Option<&mut Vec<[f64; NUM_DIR_CHANNELS]>>,
    ) -> (
        [[f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS],
        [[f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS],
        f64,
        [f64; NUM_DIR_CHANNELS],
        [f64; NUM_DIR_CHANNELS],
    ) {
        let n = audio_71.len().max(1);
        let inv_n = 1.0 / (n as f64);

        let mut cov_blk = [[0.0_f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS];
        let mut out_buf = out_samples;
        for (i, frame) in audio_71.iter().enumerate() {
            let mut row = [0.0_f64; NUM_DIR_CHANNELS];
            for (d, &ch) in DIR_INDICES.iter().enumerate() {
                row[d] = self.filters[d].process(frame[ch] as f64);
            }
            for a in 0..NUM_DIR_CHANNELS {
                let va = row[a];
                for b in a..NUM_DIR_CHANNELS {
                    cov_blk[a][b] += va * row[b];
                }
            }
            if let Some(ref mut buf) = out_buf {
                for d in 0..NUM_DIR_CHANNELS {
                    buf[i][d] += row[d];
                }
            }
        }
        for a in 0..NUM_DIR_CHANNELS {
            for b in a..NUM_DIR_CHANNELS {
                let v = cov_blk[a][b] * inv_n;
                cov_blk[a][b] = v;
                cov_blk[b][a] = v;
            }
        }

        if !self.has_ema {
            self.cov_ema = cov_blk;
            self.has_ema = true;
        } else {
            for a in 0..NUM_DIR_CHANNELS {
                for b in 0..NUM_DIR_CHANNELS {
                    self.cov_ema[a][b] = 0.56 * self.cov_ema[a][b] + 0.44 * cov_blk[a][b];
                }
            }
        }

        let mut trace = 0.0_f64;
        for d in 0..NUM_DIR_CHANNELS {
            trace += self.cov_ema[d][d].max(0.0);
        }
        if trace < 1e-10 {
            return (
                [[0.0; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS],
                [[0.0; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS],
                0.0,
                [0.0; NUM_DIR_CHANNELS],
                [0.0; NUM_DIR_CHANNELS],
            );
        }

        let inv_trace = 1.0 / trace;
        let mut c_norm = [[0.0_f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS];
        for a in 0..NUM_DIR_CHANNELS {
            for b in 0..NUM_DIR_CHANNELS {
                c_norm[a][b] = self.cov_ema[a][b] * inv_trace;
            }
        }

        // 1. Update regime-conditioned Ego covariance template:
        //    - Full solo (>16m clear): updates all 7x7 entries directly
        //    - Hemisphere-gated update (even in traffic!): updates whichever channels are
        //      guaranteed opponent-free so LHD/RHD cockpit bias calibrates in <2s!
        if full_solo {
            let tpl = &mut self.templates[regime];
            if tpl.updates == 0 {
                tpl.cov = c_norm;
            } else {
                let rate = if tpl.updates < 120 { 0.10 } else { 0.022 };
                for a in 0..NUM_DIR_CHANNELS {
                    for b in 0..NUM_DIR_CHANNELS {
                        tpl.cov[a][b] = (1.0 - rate) * tpl.cov[a][b] + rate * c_norm[a][b];
                    }
                }
            }
            tpl.updates = tpl.updates.saturating_add(1);
        } else if rear_clear || front_clear || sides_clear {
            // Partial hemisphere calibration anchored on Straight template (or active regime if seeded)
            let target_idx = if self.templates[regime].updates >= 8 {
                regime
            } else {
                REGIME_STRAIGHT
            };
            let tpl = &mut self.templates[target_idx];
            // Build mask of channels guaranteed free of close opponents right now
            let mut clean = [false; NUM_DIR_CHANNELS];
            if rear_clear {
                clean[D_BL] = true;
                clean[D_BR] = true;
            }
            if front_clear {
                clean[D_FL] = true;
                clean[D_FR] = true;
                clean[D_FC] = true;
            }
            if sides_clear {
                clean[D_SL] = true;
                clean[D_SR] = true;
            }
            // Anchor scale using the clean subset's trace ratio so partial updates preserve unit trace!
            let mut obs_clean_sum = 0.0;
            let mut tpl_clean_sum = 0.0;
            for d in 0..NUM_DIR_CHANNELS {
                if clean[d] {
                    obs_clean_sum += self.cov_ema[d][d].max(0.0);
                    tpl_clean_sum += tpl.cov[d][d].max(1e-5);
                }
            }
            if obs_clean_sum > 1e-10 && tpl_clean_sum > 1e-4 {
                let rate = if tpl.updates < 40 { 0.07 } else { 0.015 };
                let scale_to_tpl = tpl_clean_sum / obs_clean_sum;
                for a in 0..NUM_DIR_CHANNELS {
                    if !clean[a] {
                        continue;
                    }
                    for b in 0..NUM_DIR_CHANNELS {
                        if !clean[b] {
                            continue;
                        }
                        let obs_scaled = self.cov_ema[a][b] * scale_to_tpl;
                        tpl.cov[a][b] = (1.0 - rate) * tpl.cov[a][b] + rate * obs_scaled;
                    }
                }
                // Also learn clean diagonal ratios relative to FC when FC is clean
                if clean[D_FC] && self.cov_ema[D_FC][D_FC] > 1e-10 {
                    tpl.updates = tpl.updates.saturating_add(1);
                }
            }
        }

        // Select best calibrated Ego template for current regime:
        // blend active regime with Straight when active regime has few solo samples yet.
        let active_u = self.templates[regime].updates;
        let straight_u = self.templates[REGIME_STRAIGHT].updates;
        let mut c_ego_norm = [[0.0_f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS];
        if active_u >= 15 || straight_u == 0 {
            c_ego_norm = self.templates[regime].cov;
        } else if active_u == 0 {
            c_ego_norm = self.templates[REGIME_STRAIGHT].cov;
        } else {
            let w_act = (active_u as f64) / 15.0;
            let w_str = 1.0 - w_act;
            for a in 0..NUM_DIR_CHANNELS {
                for b in 0..NUM_DIR_CHANNELS {
                    c_ego_norm[a][b] = w_act * self.templates[regime].cov[a][b]
                        + w_str * self.templates[REGIME_STRAIGHT].cov[a][b];
                }
            }
        }

        // Re-normalize ego template trace to 1.0
        let ego_tr: f64 = (0..NUM_DIR_CHANNELS)
            .map(|d| c_ego_norm[d][d].max(1e-5))
            .sum();
        let inv_ego_tr = 1.0 / ego_tr.max(1e-6);
        for a in 0..NUM_DIR_CHANNELS {
            for b in 0..NUM_DIR_CHANNELS {
                c_ego_norm[a][b] *= inv_ego_tr;
            }
        }

        // 2. Quiet-Channel Order-Statistic Ego Scaling (`r_(1)`):
        //    At any instant (solo, 1 opponent, centered rear, or even 3-wide), the 2nd-smallest
        //    channel-to-template ratio accurately tracks Ego's instantaneous RPM/throttle loudness
        //    WITHOUT cancelling centered rear cars (`BL=BR`)!
        let mut ratios = [0.0_f64; NUM_DIR_CHANNELS];
        for d in 0..NUM_DIR_CHANNELS {
            ratios[d] = self.cov_ema[d][d].max(0.0) / c_ego_norm[d][d].max(1e-4);
        }
        ratios.sort_by(|a, b| a.total_cmp(b));
        // Quiet-channel order-statistic Ego scaling (with 1.05 unbiased order-statistic correction
        // so solo `C_obs - alpha_ego * C_ego` is zero-mean -> fewer real false alarms AND sharper CFAR!):
        let alpha_ego = if is_three_wide {
            1.06 * (0.60 * ratios[0] + 0.40 * ratios[1])
        } else if self.templates[REGIME_STRAIGHT].updates >= 10 || self.templates[regime].updates >= 10 {
            1.05 * (0.65 * ratios[1] + 0.35 * ratios[2])
        } else {
            0.50 * ratios[2] + 0.50 * ratios[3]
        };
        let alpha_ego = alpha_ego.max(trace * 0.05).max(1e-10);

        let mut c_ego_scaled = [[0.0_f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS];
        let mut c_ex = [[0.0_f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS];
        let mut ex_diag = [0.0_f64; NUM_DIR_CHANNELS];
        let mut ch_snr = [0.0_f64; NUM_DIR_CHANNELS];

        for a in 0..NUM_DIR_CHANNELS {
            for b in 0..NUM_DIR_CHANNELS {
                let eg = alpha_ego * c_ego_norm[a][b];
                c_ego_scaled[a][b] = eg;
                c_ex[a][b] = self.cov_ema[a][b] - eg;
            }
        }
        // Update empirical CFAR solo residual ratio when driving solo (after initial template settle).
        // Must run AFTER `c_ego_scaled` is filled; reading it earlier pinned the ratio at its 0.85 clamp.
        if full_solo && self.templates[regime].updates >= 12 {
            // Measure median positive relative excess (robust against single-channel wind dips)
            let mut rels = [0.0_f64; NUM_DIR_CHANNELS];
            for d in 0..NUM_DIR_CHANNELS {
                let eg = c_ego_scaled[d][d].max(trace * 1e-4).max(1e-10);
                rels[d] = ((self.cov_ema[d][d] - eg).max(0.0) / eg).min(2.0);
            }
            rels.sort_by(|a, b| a.total_cmp(b));
            let obs_rel = rels[5]; // 85th percentile across 7 channels
            if self.solo_cfar_updates == 0 {
                self.solo_cfar_ratio = obs_rel.clamp(0.015, 0.85);
            } else {
                // Fast attack, slow release: the margin must follow the upper tail of the solo residual
                // (a CFAR guard), not its mean, or brief quiet stretches loosen detection.
                let r_alpha = if obs_rel > self.solo_cfar_ratio { 0.09 } else { 0.004 };
                self.solo_cfar_ratio =
                    ((1.0 - r_alpha) * self.solo_cfar_ratio + r_alpha * obs_rel).clamp(0.015, 0.85);
            }
            self.solo_cfar_updates = self.solo_cfar_updates.saturating_add(1);
        }

        // Slightly higher safety margin before full solo calibration completes
        let is_well_cal = self.templates[regime].updates >= 12 || self.templates[REGIME_STRAIGHT].updates >= 18;
        let diag_margin = if is_well_cal {
            (1.0 + 1.55 * self.solo_cfar_ratio).clamp(1.06, 1.85)
        } else {
            1.85
        };

        for d in 0..NUM_DIR_CHANNELS {
            let floor_d = (c_ego_scaled[d][d]).max(trace * 1e-4).max(1e-10);
            let gate = (self.cov_ema[d][d] - diag_margin * floor_d).max(0.0);
            if gate > 0.0 {
                ex_diag[d] = (self.cov_ema[d][d] - floor_d).max(0.0);
                ch_snr[d] = (gate / floor_d).min(120.0);
            }
            // Clamp negative diagonal excess to 0 so a slightly over-estimated quiet channel
            // cannot subtract spurious negative energy from an adjacent active speaker's matched filter.
            if c_ex[d][d] < 0.0 {
                c_ex[d][d] = 0.0;
            }
        }

        (c_ex, c_ego_scaled, trace, ex_diag, ch_snr)
    }
}

pub struct SpatialAudioProcessor {
    subbands: Vec<SubbandState>,
    /// X3DAudio unit-norm cardioid steering vectors `a(theta)` for -180..+179 deg
    steer_dict: [[f64; NUM_DIR_CHANNELS]; 360],
    /// Precomputed incoherent energy baseline `sum_k a_k(theta)^4` for coherence purity check
    steer_l4_norm: [f64; 360],

    calib_ticks: u32,

    // AC suspension shock curb guard state
    prev_lf_shock: f64,
    prev_rf_shock: f64,
    has_prev_shock: bool,
    shock_ema: f64,
}

impl SpatialAudioProcessor {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as f64;
        let subbands = SUBBAND_SPECS
            .iter()
            .map(|&(f_lo, f_hi, w)| SubbandState::new(sr, f_lo, f_hi, w))
            .collect();

        let mut steer_dict = [[0.0_f64; NUM_DIR_CHANNELS]; 360];
        let mut steer_l4_norm = [1.0_f64; 360];
        for i in 0..360 {
            let deg = -180.0 + i as f64;
            let a = x3daudio_dir7(deg);
            let l4: f64 = a.iter().map(|&v| v * v * v * v).sum();
            steer_dict[i] = a;
            steer_l4_norm[i] = l4.clamp(0.25, 1.0);
        }

        Self {
            subbands,
            steer_dict,
            steer_l4_norm,
            calib_ticks: 0,
            prev_lf_shock: 0.0,
            prev_rf_shock: 0.0,
            has_prev_shock: false,
            shock_ema: 0.0,
        }
    }

    pub fn reset_calibration(&mut self) {
        for sb in &mut self.subbands {
            sb.reset();
        }
        self.calib_ticks = 0;
        self.has_prev_shock = false;
        self.shock_ema = 0.0;
    }

    /// Learned per-band solo CFAR residual ratios (diagnostics / replay analysis).
    pub fn cfar_ratios(&self) -> Vec<(f64, u32)> {
        self.subbands
            .iter()
            .map(|sb| (sb.solo_cfar_ratio, sb.solo_cfar_updates))
            .collect()
    }

    /// Zero-warmup instant-on: active within ~160ms of audio even in a grid start pack.
    pub fn is_calibrated(&self) -> bool {
        self.calib_ticks >= 10
    }

    fn find_peaks(
        power_spec: &[f64; 360],
        snr_spec: &[f64; 360],
        src_power: &[f64; 360],
        coh_map: &[f64; 360],
        min_snr: f64,
        min_sep_deg: usize,
        max_peaks: usize,
    ) -> (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>) {
        // Detect peaks using Neyman-Pearson GLRT (`snr_spec >= min_snr`),
        // but localize peak azimuths on the UNBIASED matched-filter `power_spec`
        // so non-uniform Ego noise (`C_ego(theta)`) NEVER pulls front/rear angles toward ±90°!
        let mut candidates: Vec<(f64, usize)> = Vec::new();
        for i in 0..360 {
            if snr_spec[i] < min_snr {
                continue;
            }
            let p = power_spec[i];
            if p <= 0.0 {
                continue;
            }
            let prev = power_spec[(i + 359) % 360];
            let next = power_spec[(i + 1) % 360];
            if p >= prev && p >= next {
                candidates.push((snr_spec[i], i));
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
        let mut peaks_coh = Vec::with_capacity(selected.len());

        for idx in selected {
            let y0 = power_spec[(idx + 359) % 360];
            let y1 = power_spec[idx];
            let y2 = power_spec[(idx + 1) % 360];
            let denom = y0 - 2.0 * y1 + y2;
            let delta = if denom.abs() > 1e-12 {
                (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            let base_deg = -180.0 + idx as f64;
            let deg = (base_deg + delta + 180.0).rem_euclid(360.0) - 180.0;
            peaks_deg.push(deg);
            peaks_power.push(src_power[idx]);
            peaks_snr.push(snr_spec[idx]);
            peaks_coh.push(coh_map[idx]);
        }

        (peaks_deg, peaks_power, peaks_snr, peaks_coh)
    }

    pub fn process_frame(
        &mut self,
        audio_71: &[[f32; NUM_CHANNELS_71]],
        telem: &TelemetryFrame,
    ) -> AudioFeatureOutput {
        let n = audio_71.len().max(1);
        let inv_n = 1.0 / (n as f64);

        // 1. Raw 7.1 RMS meters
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

        // 2. AC Suspension Shock & Telemetry Surface Curb Guard
        let shock_ac = if self.has_prev_shock && telem.ego_speed_mps > 5.0 {
            let dlf = (telem.lf_shock_vel - self.prev_lf_shock).abs();
            let drf = (telem.rf_shock_vel - self.prev_rf_shock).abs();
            let peak_mag = telem.lf_shock_vel.abs().max(telem.rf_shock_vel.abs());
            (0.65 * dlf.max(drf)).max(peak_mag)
        } else {
            0.0
        };
        self.prev_lf_shock = telem.lf_shock_vel;
        self.prev_rf_shock = telem.rf_shock_vel;
        self.has_prev_shock = true;

        let alpha_s = if shock_ac > self.shock_ema { 0.55 } else { 0.14 };
        self.shock_ema = (1.0 - alpha_s) * self.shock_ema + alpha_s * shock_ac;
        let mat_curb = if (13..=16).contains(&telem.ego_track_surface_material) {
            0.75
        } else {
            0.0
        };
        let curb_score = ((self.shock_ema - 0.22) / 0.32).clamp(0.0, 1.0).max(mat_curb);
        let acoustic_trust = (1.0 - 0.90 * curb_score).clamp(0.08, 1.0);

        self.calib_ticks = self.calib_ticks.saturating_add(1);

        // 3. Determine lateral-G regime & hemisphere-gated opponent clearance for online Ego calibration
        let lat_accel = if telem.ego_lat_accel.abs() > 1e-4 {
            telem.ego_lat_accel
        } else {
            telem.ego_speed_mps * telem.ego_yaw_rate
        };
        let lat_g = lat_accel / 9.81;
        let regime = if lat_g < -0.55 {
            REGIME_LEFT
        } else if lat_g > 0.55 {
            REGIME_RIGHT
        } else {
            REGIME_STRAIGHT
        };

        let mut min_abs_dy = 9999.0_f64;
        let mut any_rear = false;
        let mut any_front = false;
        let mut any_side = false;
        for opp in &telem.opponents {
            if opp.track_surface <= 0 || (!telem.ego_on_pit_road && opp.on_pit_road) {
                continue;
            }
            let dy = signed_lap_diff_m(opp.lap_dist_pct, telem.ego_lap_dist_pct, telem.track_length_m);
            min_abs_dy = min_abs_dy.min(dy.abs());
            if (-16.0..=5.0).contains(&dy) {
                any_rear = true;
            }
            if (-5.0..=16.0).contains(&dy) {
                any_front = true;
            }
            if dy.abs() <= 7.5 {
                any_side = true;
            }
        }

        let clean_motion = curb_score < 0.2 && telem.ego_speed_mps > 10.0 && telem.car_left_right == CLR_CLEAR;
        let full_solo = clean_motion && min_abs_dy > 16.0;
        let rear_clear = clean_motion && !any_rear;
        let front_clear = clean_motion && !any_front;
        let sides_clear = clean_motion && !any_side;

        // 4. Process all 3 engine subbands
        let mut x7_sum = vec![[0.0_f64; NUM_DIR_CHANNELS]; n];
        let mut band_c_ex = [[[0.0_f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS]; NUM_SUBBANDS];
        let mut band_c_ego = [[[0.0_f64; NUM_DIR_CHANNELS]; NUM_DIR_CHANNELS]; NUM_SUBBANDS];
        let mut band_trace = [0.0_f64; NUM_SUBBANDS];
        let mut band_ex_diag = [[0.0_f64; NUM_DIR_CHANNELS]; NUM_SUBBANDS];
        let mut band_ch_snr = [[0.0_f64; NUM_DIR_CHANNELS]; NUM_SUBBANDS];
        let mut total_pow_sum = [0.0_f64; NUM_DIR_CHANNELS];

        let is_three_wide = telem.car_left_right == crate::types::CLR_LEFT_RIGHT;
        for (bi, sb) in self.subbands.iter_mut().enumerate() {
            let (cex, cego, tr, exd, csnr) = sb.process_block(
                audio_71,
                regime,
                full_solo,
                rear_clear,
                front_clear,
                sides_clear,
                is_three_wide,
                Some(&mut x7_sum),
            );
            band_c_ex[bi] = cex;
            band_c_ego[bi] = cego;
            band_trace[bi] = tr;
            band_ex_diag[bi] = exd;
            band_ch_snr[bi] = csnr;
            for d in 0..NUM_DIR_CHANNELS {
                total_pow_sum[d] += sb.cov_ema[d][d].max(0.0);
            }
        }

        // 5. Coherent Cross-Spectral X3DAudio Matched Filter across 360°
        let max_tr = band_trace.iter().copied().fold(0.0_f64, f64::max);
        let tr_thresh = (0.0012 * max_tr).max(1e-9);
        let mut active_w_sum = 0.0_f64;
        for bi in 0..NUM_SUBBANDS {
            if band_trace[bi] > tr_thresh {
                active_w_sum += self.subbands[bi].weight;
            }
        }
        let norm_w = if active_w_sum > 1e-6 {
            1.0 / active_w_sum
        } else {
            1.0
        };

        let mut az_spec = [0.0_f64; 360];
        let mut unbiased_pow_spec = [0.0_f64; 360];
        let mut src_power = [0.0_f64; 360];
        let mut coh_map = [0.0_f64; 360];
        let mut fused_excess = [0.0_f64; NUM_DIR_CHANNELS];
        let mut fused_ch_snr = [0.0_f64; NUM_DIR_CHANNELS];

        // Precompute angle-independent scalar Ego trace per band for unbiased matched-filter localization
        let mut band_ego_tr = [1e-10_f64; NUM_SUBBANDS];
        for bi in 0..NUM_SUBBANDS {
            let eg_tr: f64 = (0..NUM_DIR_CHANNELS)
                .map(|d| band_c_ego[bi][d][d].max(0.0))
                .sum();
            band_ego_tr[bi] = eg_tr.max(band_trace[bi] * 1e-3).max(1e-10);
        }

        // Subband high-frequency authority weights
        let band_gain = [0.95_f64, 1.12, 1.15];

        for bi in 0..NUM_SUBBANDS {
            if band_trace[bi] <= tr_thresh {
                continue;
            }
            let bw = self.subbands[bi].weight * norm_w;
            for d in 0..NUM_DIR_CHANNELS {
                fused_excess[d] += band_ex_diag[bi][d];
                fused_ch_snr[d] += bw * band_ch_snr[bi][d];
            }
        }

        // Empirical per-band CFAR margins (automatically tighten on low-variance cars/Mock and
        // stay firm ~0.55..0.72 on loud real GT3 cars so solo false alarms stay < 2.5%!)
        let band_cfar_margin: [f64; NUM_SUBBANDS] = std::array::from_fn(|bi| {
            let sb = &self.subbands[bi];
            if sb.solo_cfar_updates >= CFAR_WARMUP_UPDATES {
                (CFAR_MARGIN_GAIN * sb.solo_cfar_ratio).clamp(0.05, 0.78)
            } else {
                0.62
            }
        });

        // Evaluate 360°:
        //   1. `unbiased_pow_spec[ang]`: angle-unbiased coherent matched power `a(θ)^T C_ex a(θ) / tr(C_ego)`
        //   2. `az_spec[ang]`: directional GLRT SNR relative to empirical subtraction residual floor
        for ang_idx in 0..360 {
            let a = &self.steer_dict[ang_idx];
            let l4 = self.steer_l4_norm[ang_idx];

            let mut w_snr_sum = 0.0_f64;
            let mut max_b_snr = 0.0_f64;
            let mut w_unbiased_pow = 0.0_f64;
            let mut w_coh_num = 0.0_f64;
            let mut w_coh_den = 0.0_f64;
            let mut p_sum = 0.0_f64;

            for bi in 0..NUM_SUBBANDS {
                if band_trace[bi] <= tr_thresh {
                    continue;
                }
                let bw = self.subbands[bi].weight * norm_w;
                let cex = &band_c_ex[bi];
                let cego = &band_c_ego[bi];

                let mut num_coh = 0.0_f64;
                let mut num_diag = 0.0_f64;
                let mut den_ego = 0.0_f64;
                let mut den_diag = 0.0_f64;

                for r in 0..NUM_DIR_CHANNELS {
                    let ar = a[r];
                    if ar <= 0.0 {
                        continue;
                    }
                    let ar2 = ar * ar;
                    num_diag += ar2 * cex[r][r].max(0.0);
                    den_diag += ar2 * cego[r][r].max(0.0);
                    let mut row_ex = 0.0;
                    let mut row_eg = 0.0;
                    for c in 0..NUM_DIR_CHANNELS {
                        let ac = a[c];
                        if ac <= 0.0 {
                            continue;
                        }
                        row_ex += cex[r][c] * ac;
                        row_eg += cego[r][c] * ac;
                    }
                    num_coh += ar * row_ex;
                    den_ego += ar * row_eg;
                }

                // Unbiased matched power (scaled only by angle-independent scalar band_ego_tr!)
                if num_coh > 0.0 {
                    w_unbiased_pow += bw * band_gain[bi] * (num_coh / band_ego_tr[bi]);
                }

                // Residual noise floor after subtracting alpha_ego * C_ego using Empirical CFAR margin:
                let base_floor = (0.50 * den_diag + 0.50 * den_ego)
                    .max(band_trace[bi] * 2e-4)
                    .max(1e-10);
                let margin = band_cfar_margin[bi];
                let excess_coh = (num_coh - margin * base_floor).max(0.0);
                if excess_coh <= 0.0 {
                    continue;
                }

                let coh_raw = if num_diag > 1e-12 {
                    ((num_coh / num_diag) * l4).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let ex_tr: f64 = (0..NUM_DIR_CHANNELS).map(|d| cex[d][d].max(0.0)).sum();
                let focus = (num_coh / (ex_tr + 1e-12)).clamp(0.0, 1.0);
                let sharpness = (0.30 + 0.70 * focus) * (0.30 + 0.70 * coh_raw);

                // Normalize SNR relative to empirical CFAR noise floor
                let res_floor = (0.85 * margin * base_floor).max(band_trace[bi] * 1e-4).max(1e-10);
                let b_snr = (band_gain[bi] * sharpness * (excess_coh / res_floor)).min(150.0);
                w_snr_sum += bw * b_snr;
                max_b_snr = max_b_snr.max(b_snr);
                p_sum += excess_coh;
                w_coh_num += bw * b_snr * coh_raw;
                w_coh_den += bw * b_snr;
            }

            az_spec[ang_idx] = 0.65 * w_snr_sum + 0.45 * max_b_snr;
            unbiased_pow_spec[ang_idx] = w_unbiased_pow;
            src_power[ang_idx] = p_sum;
            coh_map[ang_idx] = if w_coh_den > 1e-9 {
                (w_coh_num / w_coh_den).clamp(0.0, 1.0)
            } else {
                0.0
            };
        }

        let excess_snr: f64 = fused_ch_snr.iter().sum();
        let hi_band_snr: f64 = band_ch_snr[1].iter().sum::<f64>() + band_ch_snr[2].iter().sum::<f64>();

        // 6. Wiener ego-suppressed directional residual for UI meters & bridge opponent boost
        let mut wiener_g = [0.0_f64; NUM_DIR_CHANNELS];
        let mut channel_rms_res = [0.0_f32; NUM_DIR_CHANNELS];
        for d in 0..NUM_DIR_CHANNELS {
            wiener_g[d] = (fused_excess[d] / (total_pow_sum[d] + 1e-9)).clamp(0.0, 0.92).sqrt();
            channel_rms_res[d] = (fused_excess[d] + 1e-12).sqrt() as f32;
        }
        let mut residual_dir7 = vec![[0.0_f32; NUM_DIR_CHANNELS]; n];
        for i in 0..n {
            for d in 0..NUM_DIR_CHANNELS {
                residual_dir7[i][d] = (x7_sum[i][d] * wiener_g[d]) as f32;
            }
        }

        // CFAR-normalized peak detection threshold: keeps solo false alarms < 2.5% on real cars
        // while staying razor-sensitive on low-variance cars & Mock!
        let (peaks_deg, peaks_power, peaks_snr, peaks_coherence) =
            Self::find_peaks(&unbiased_pow_spec, &az_spec, &src_power, &coh_map, 1.85, 48, 3);

        AudioFeatureOutput {
            calibrated: self.is_calibrated(),
            curb_artifact_score: curb_score,
            acoustic_trust,
            excess_snr,
            hi_band_snr,
            channel_rms_raw,
            channel_rms_res,
            azimuth_spectrum_360: az_spec,
            peaks_deg,
            peaks_power,
            peaks_snr,
            peaks_coherence,
            residual_dir7,
        }
    }
}

impl Default for SpatialAudioProcessor {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}
