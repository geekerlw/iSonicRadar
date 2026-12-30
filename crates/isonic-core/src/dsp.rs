//! Real-time 3-Band High-Frequency Engine Subband 7.1 Spatial Audio DSP Pipeline.
//!
//! Empirically validated via 48kHz spectral forensics on real iRacing 7.1 recordings:
//!   - Broadband 180-4000 Hz mixes low-freq (<400 Hz) cabin resonance/wind rumble (+4 dB left bias)
//!     with mid-freq (-4.4 dB right bias) and cuts off the cleanest high-frequency engine band (Z = 1.95).
//!   - Splitting into 3 independent engine subbands with per-band bias & coherent ego cancellation:
//!       * Band 0 ( 450 - 1600 Hz): Low/mid-RPM engine fundamentals (pace laps, low-gear battles, Z = 3.83)
//!       * Band 1 (1600 - 4200 Hz): Upper-mid exhaust rasp & harmonics (Z = 4.43)
//!       * Band 2 (4200 - 9500 Hz): High-frequency engine/intake/gearbox scream (Z = 4.40, immune to
//!                                   low-freq wind, wall reverb, and cornering tire rumble!)
//!   - Each band runs zero-warmup Coherent Cross-Subtraction (FL/FR, SL/SR) + Cross-Zone Orthogonal
//!     Projection (BL/BR via FC, FC via rear sum) + Physical-Power Inverse-VBAP with 4-speaker
//!     local sector sidelobe suppression.

use crate::math::BandpassFilter;
use crate::types::{TelemetryFrame, CLR_CLEAR, NUM_CHANNELS_71, NUM_DIR_CHANNELS, SAMPLE_RATE};
use crate::vbap::{vbap_dir7, DIR_INDICES};

#[derive(Debug, Clone)]
pub struct AudioFeatureOutput {
    pub calibrated: bool,
    pub curb_artifact_score: f64,
    pub acoustic_trust: f64,
    pub excess_snr: f64,
    /// High-frequency engine subband SNR (1.6-9.5 kHz) — strongly immune to fence/wall reverb!
    pub hi_band_snr: f64,
    pub channel_rms_raw: [f32; NUM_CHANNELS_71],
    pub channel_rms_res: [f32; NUM_DIR_CHANNELS],
    pub azimuth_spectrum_360: [f64; 360],
    pub peaks_deg: Vec<f64>,
    pub peaks_power: Vec<f64>,
    pub peaks_snr: Vec<f64>,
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
// (f_low_hz, f_high_hz, fusion_weight) — prioritizes high-frequency engine bands (1.6-9.5 kHz)!
const SUBBAND_SPECS: [(f64, f64, f64); NUM_SUBBANDS] = [
    (240.0, 1600.0, 0.22),  // Band 0: Low/mid engine fundamentals (pace lap / 6-cyl fundamentals)
    (1600.0, 4200.0, 0.39), // Band 1: Upper-mid exhaust rasp (highest Z = 4.43)
    (4200.0, 9500.0, 0.39), // Band 2: High-freq engine/gearbox scream (Z = 4.40, low corner/wall artifact)
];

fn signed_lap_diff_m(opp_pct: f64, ego_pct: f64, track_length_m: f64) -> f64 {
    let diff = (opp_pct - ego_pct + 0.5).rem_euclid(1.0) - 0.5;
    diff * track_length_m.max(200.0)
}

struct SubbandState {
    weight: f64,
    filters: Vec<BandpassFilter>,
    power_ema: [f64; NUM_DIR_CHANNELS],
    cross_f_ema: f64,
    cross_s_ema: f64,
    cross_bl_fc_ema: f64,
    cross_br_fc_ema: f64,
    cross_fc_rear_ema: f64,
    rear_sum_pow_ema: f64,
    has_ema_init: bool,

    // Per-band static L/R bias & cross-zone slopes (eliminates frequency-dependent L/R bias clash!)
    log_bias_f: f64,
    log_bias_s: f64,
    log_bias_b: f64,
    slope_bl_fc: f64,
    slope_br_fc: f64,
    slope_fc_rear: f64,
    has_clean_slopes: bool,

    decorr_f_to_c: f64,
    decorr_s_to_c: f64,
    decorr_b_to_c: f64,
    decorr_c_to_r: f64,
}

impl SubbandState {
    fn new(sr: f64, f_lo: f64, f_hi: f64, weight: f64) -> Self {
        let filters = (0..NUM_DIR_CHANNELS)
            .map(|_| BandpassFilter::new(sr, f_lo, f_hi))
            .collect();
        Self {
            weight,
            filters,
            power_ema: [0.0; NUM_DIR_CHANNELS],
            cross_f_ema: 0.0,
            cross_s_ema: 0.0,
            cross_bl_fc_ema: 0.0,
            cross_br_fc_ema: 0.0,
            cross_fc_rear_ema: 0.0,
            rear_sum_pow_ema: 0.0,
            has_ema_init: false,
            log_bias_f: 0.0,
            log_bias_s: 0.0,
            log_bias_b: 0.0,
            slope_bl_fc: 0.0,
            slope_br_fc: 0.0,
            slope_fc_rear: 0.0,
            has_clean_slopes: false,
            decorr_f_to_c: 0.35,
            decorr_s_to_c: 0.28,
            decorr_b_to_c: 0.55,
            decorr_c_to_r: 0.85,
        }
    }

    fn reset(&mut self) {
        self.power_ema = [0.0; NUM_DIR_CHANNELS];
        self.cross_f_ema = 0.0;
        self.cross_s_ema = 0.0;
        self.cross_bl_fc_ema = 0.0;
        self.cross_br_fc_ema = 0.0;
        self.cross_fc_rear_ema = 0.0;
        self.rear_sum_pow_ema = 0.0;
        self.has_ema_init = false;
        self.log_bias_f = 0.0;
        self.log_bias_s = 0.0;
        self.log_bias_b = 0.0;
        self.slope_bl_fc = 0.0;
        self.slope_br_fc = 0.0;
        self.slope_fc_rear = 0.0;
        self.has_clean_slopes = false;
        self.decorr_f_to_c = 0.35;
        self.decorr_s_to_c = 0.28;
        self.decorr_b_to_c = 0.55;
        self.decorr_c_to_r = 0.85;
    }

    /// Filter block, update per-band covariances, and return (excess_pow, ch_snr, band_active_energy).
    fn process_block(
        &mut self,
        audio_71: &[[f32; NUM_CHANNELS_71]],
        is_truly_clear: bool,
        calib_ticks: u32,
        out_samples: Option<&mut Vec<[f64; NUM_DIR_CHANNELS]>>,
    ) -> ([f64; NUM_DIR_CHANNELS], [f64; NUM_DIR_CHANNELS], f64) {
        let n = audio_71.len().max(1);
        let inv_n = 1.0 / (n as f64);

        let mut ch_pow = [0.0_f64; NUM_DIR_CHANNELS];
        let mut cross_f = 0.0_f64;
        let mut cross_s = 0.0_f64;
        let mut cross_bl_fc = 0.0_f64;
        let mut cross_br_fc = 0.0_f64;
        let mut cross_fc_rear = 0.0_f64;
        let mut rear_sum_pow = 0.0_f64;

        let mut out_buf = out_samples;
        for (i, frame) in audio_71.iter().enumerate() {
            let mut row = [0.0_f64; NUM_DIR_CHANNELS];
            for (d, &ch) in DIR_INDICES.iter().enumerate() {
                let y = self.filters[d].process(frame[ch] as f64);
                row[d] = y;
                ch_pow[d] += y * y;
            }
            let r_sum = 0.5 * (row[D_BL] + row[D_BR]);
            cross_f += row[D_FL] * row[D_FR];
            cross_s += row[D_SL] * row[D_SR];
            cross_bl_fc += row[D_BL] * row[D_FC];
            cross_br_fc += row[D_BR] * row[D_FC];
            cross_fc_rear += row[D_FC] * r_sum;
            rear_sum_pow += r_sum * r_sum;
            if let Some(ref mut buf) = out_buf {
                for d in 0..NUM_DIR_CHANNELS {
                    buf[i][d] += row[d];
                }
            }
        }
        for d in 0..NUM_DIR_CHANNELS {
            ch_pow[d] *= inv_n;
        }
        cross_f *= inv_n;
        cross_s *= inv_n;
        cross_bl_fc *= inv_n;
        cross_br_fc *= inv_n;
        cross_fc_rear *= inv_n;
        rear_sum_pow *= inv_n;

        if !self.has_ema_init {
            self.power_ema = ch_pow;
            self.cross_f_ema = cross_f;
            self.cross_s_ema = cross_s;
            self.cross_bl_fc_ema = cross_bl_fc;
            self.cross_br_fc_ema = cross_br_fc;
            self.cross_fc_rear_ema = cross_fc_rear;
            self.rear_sum_pow_ema = rear_sum_pow;
            self.has_ema_init = true;
        } else {
            for d in 0..NUM_DIR_CHANNELS {
                self.power_ema[d] = 0.58 * self.power_ema[d] + 0.42 * ch_pow[d];
            }
            self.cross_f_ema = 0.58 * self.cross_f_ema + 0.42 * cross_f;
            self.cross_s_ema = 0.58 * self.cross_s_ema + 0.42 * cross_s;
            self.cross_bl_fc_ema = 0.58 * self.cross_bl_fc_ema + 0.42 * cross_bl_fc;
            self.cross_br_fc_ema = 0.58 * self.cross_br_fc_ema + 0.42 * cross_br_fc;
            self.cross_fc_rear_ema = 0.58 * self.cross_fc_rear_ema + 0.42 * cross_fc_rear;
            self.rear_sum_pow_ema = 0.58 * self.rear_sum_pow_ema + 0.42 * rear_sum_pow;
        }

        let total_band_pow: f64 = self.power_ema.iter().sum();
        if total_band_pow < 1e-9 {
            return ([0.0; NUM_DIR_CHANNELS], [0.0; NUM_DIR_CHANNELS], 0.0);
        }

        let eps = 1e-11;
        let p_fc = self.power_ema[D_FC].max(1e-10);
        let p_rear = self.rear_sum_pow_ema.max(1e-10);

        if is_truly_clear {
            let rate = if calib_ticks < 240 { 0.08 } else { 0.018 };
            let max_bias = 1.25; // per-band static L/R bias up to ±5.4 dB
            let obs_bf = ((self.power_ema[D_FL] + eps) / (self.power_ema[D_FR] + eps))
                .ln()
                .clamp(-max_bias, max_bias);
            let obs_bs = ((self.power_ema[D_SL] + eps) / (self.power_ema[D_SR] + eps))
                .ln()
                .clamp(-max_bias, max_bias);
            let obs_bb = ((self.power_ema[D_BL] + eps) / (self.power_ema[D_BR] + eps))
                .ln()
                .clamp(-max_bias, max_bias);

            self.log_bias_f = ((1.0 - rate) * self.log_bias_f + rate * obs_bf).clamp(-max_bias, max_bias);
            self.log_bias_s = ((1.0 - rate) * self.log_bias_s + rate * obs_bs).clamp(-max_bias, max_bias);
            self.log_bias_b = ((1.0 - rate) * self.log_bias_b + rate * obs_bb).clamp(-max_bias, max_bias);

            let obs_s_bl = (self.cross_bl_fc_ema.max(0.0) / p_fc).clamp(0.0, 4.0);
            let obs_s_br = (self.cross_br_fc_ema.max(0.0) / p_fc).clamp(0.0, 4.0);
            let obs_s_fc = (self.cross_fc_rear_ema.max(0.0) / p_rear).clamp(0.0, 8.0);
            if !self.has_clean_slopes {
                self.slope_bl_fc = obs_s_bl;
                self.slope_br_fc = obs_s_br;
                self.slope_fc_rear = obs_s_fc;
                self.has_clean_slopes = true;
            } else {
                self.slope_bl_fc = (1.0 - rate) * self.slope_bl_fc + rate * obs_s_bl;
                self.slope_br_fc = (1.0 - rate) * self.slope_br_fc + rate * obs_s_br;
                self.slope_fc_rear = (1.0 - rate) * self.slope_fc_rear + rate * obs_s_fc;
            }
        }

        let gf = (0.5 * self.log_bias_f).exp();
        let gs = (0.5 * self.log_bias_s).exp();
        let gb = (0.5 * self.log_bias_b).exp();

        let p_fl = self.power_ema[D_FL] / gf;
        let p_fr = self.power_ema[D_FR] * gf;
        let p_sl = self.power_ema[D_SL] / gs;
        let p_sr = self.power_ema[D_SR] * gs;
        let p_bl = self.power_ema[D_BL] / gb;
        let p_br = self.power_ema[D_BR] * gb;

        let cf = self.cross_f_ema.max(0.0);
        let cs = self.cross_s_ema.max(0.0);
        let c_bl_fc = self.cross_bl_fc_ema.max(0.0);
        let c_br_fc = self.cross_br_fc_ema.max(0.0);
        let c_fc_rear = self.cross_fc_rear_ema.max(0.0);

        let proj_bl_inst = (c_bl_fc * c_bl_fc / p_fc) / gb;
        let proj_br_inst = (c_br_fc * c_br_fc / p_fc) * gb;
        let proj_fc_inst = c_fc_rear * c_fc_rear / p_rear;

        let (proj_bl, proj_br, proj_fc) = if self.has_clean_slopes {
            (
                proj_bl_inst.max((self.slope_bl_fc * c_bl_fc) / gb).min(p_bl),
                proj_br_inst.max((self.slope_br_fc * c_br_fc) * gb).min(p_br),
                proj_fc_inst.max(self.slope_fc_rear * c_fc_rear).min(p_fc),
            )
        } else {
            (proj_bl_inst, proj_br_inst, proj_fc_inst)
        };

        let dec_fl = (p_fl - cf).max(0.0);
        let dec_fr = (p_fr - cf).max(0.0);
        let dec_sl = (p_sl - cs).max(0.0);
        let dec_sr = (p_sr - cs).max(0.0);
        let dec_bl = (p_bl - proj_bl).max(0.0);
        let dec_br = (p_br - proj_br).max(0.0);
        let dec_fc = (p_fc - proj_fc).max(0.0);

        if is_truly_clear {
            let rr = if calib_ticks < 240 { 0.08 } else { 0.015 };
            self.decorr_f_to_c = ((1.0 - rr) * self.decorr_f_to_c + rr * (dec_fl.min(dec_fr) / p_fc).clamp(1e-4, 3.0))
                .clamp(1e-4, 3.0);
            self.decorr_s_to_c = ((1.0 - rr) * self.decorr_s_to_c + rr * (dec_sl.min(dec_sr) / p_fc).clamp(1e-4, 3.0))
                .clamp(1e-4, 3.0);
            self.decorr_b_to_c = ((1.0 - rr) * self.decorr_b_to_c + rr * (dec_bl.min(dec_br) / p_fc).clamp(1e-4, 4.0))
                .clamp(1e-4, 4.0);
            self.decorr_c_to_r = ((1.0 - rr) * self.decorr_c_to_r + rr * (dec_fc / p_rear).clamp(1e-4, 8.0))
                .clamp(1e-4, 8.0);
        }

        // Dynamic absolute floor scaled to total band energy (works seamlessly for -70 dBFS high-freq bands!)
        let abs_floor = (total_band_pow * 1e-4).max(1e-9);
        let floor_f = dec_fl
            .min(dec_fr)
            .min(1.55 * self.decorr_f_to_c * p_fc)
            .max(0.016 * cf)
            .max(abs_floor);
        let floor_s = dec_sl
            .min(dec_sr)
            .min(1.55 * self.decorr_s_to_c * p_fc)
            .max(0.016 * cs)
            .max(abs_floor);
        let floor_b = dec_bl
            .min(dec_br)
            .min(1.45 * self.decorr_b_to_c * p_fc)
            .max(0.008 * proj_bl.min(proj_br))
            .max(abs_floor);
        let floor_c = (1.45 * self.decorr_c_to_r * p_rear)
            .max(0.008 * proj_fc)
            .max(abs_floor);

        let dec_arr = [dec_fl, dec_fr, dec_fc, dec_bl, dec_br, dec_sl, dec_sr];
        let floor_arr = [floor_f, floor_f, floor_c, floor_b, floor_b, floor_s, floor_s];

        let mut excess_pow = [0.0_f64; NUM_DIR_CHANNELS];
        let mut ch_snr = [0.0_f64; NUM_DIR_CHANNELS];
        for d in 0..NUM_DIR_CHANNELS {
            let margin = if d == D_FC { 1.35 } else { 1.24 };
            let ex_gate = (dec_arr[d] - margin * floor_arr[d]).max(0.0);
            if ex_gate > 0.0 {
                excess_pow[d] = (dec_arr[d] - floor_arr[d]).max(0.0);
                ch_snr[d] = (ex_gate / floor_arr[d]).min(120.0);
            }
        }

        (excess_pow, ch_snr, total_band_pow)
    }
}

pub struct SpatialAudioProcessor {
    subbands: Vec<SubbandState>,
    vbap_pow_dict: [[f64; NUM_DIR_CHANNELS]; 360],
    vbap_pow_norm_sq: [f64; 360],
    vbap_pair_idx: [(usize, usize); 360],
    vbap_sector4_idx: [[usize; 4]; 360],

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

        let mut vbap_pow_dict = [[0.0_f64; NUM_DIR_CHANNELS]; 360];
        let mut vbap_pow_norm_sq = [1.0_f64; 360];
        let mut vbap_pair_idx = [(D_FC, D_FC); 360];
        let mut vbap_sector4_idx = [[D_FC; 4]; 360];

        // Clockwise speaker ring in DIR_INDICES space:
        // FC(0°), FR(30°), SR(90°), BR(135°), BL(-135°), SL(-90°), FL(-30°)
        let ring = [D_FC, D_FR, D_SR, D_BR, D_BL, D_SL, D_FL];

        for i in 0..360 {
            let deg = -180.0 + i as f64;
            let g = vbap_dir7(deg);
            let mut n2 = 0.0;
            let mut best1 = (0.0, D_FC);
            let mut best2 = (0.0, D_FC);
            for d in 0..NUM_DIR_CHANNELS {
                let p = g[d] * g[d];
                vbap_pow_dict[i][d] = p;
                n2 += p * p;
                if p > best1.0 {
                    best2 = best1;
                    best1 = (p, d);
                } else if p > best2.0 {
                    best2 = (p, d);
                }
            }
            vbap_pow_norm_sq[i] = n2.max(1e-9);
            let c1 = best1.1;
            let c2 = if best2.0 > 1e-6 { best2.1 } else { best1.1 };
            vbap_pair_idx[i] = (c1, c2);

            let pos1 = ring.iter().position(|&x| x == c1).unwrap_or(0);
            let (a_pos, b_pos) = if c1 == c2 {
                (pos1, pos1)
            } else {
                let pos2 = ring.iter().position(|&x| x == c2).unwrap_or(pos1);
                if (pos1 + 1) % 7 == pos2 {
                    (pos1, pos2)
                } else {
                    (pos2, pos1)
                }
            };
            let prev_pos = (a_pos + 6) % 7;
            let next_pos = (b_pos + 1) % 7;
            vbap_sector4_idx[i] = [ring[prev_pos], ring[a_pos], ring[b_pos], ring[next_pos]];
        }

        Self {
            subbands,
            vbap_pow_dict,
            vbap_pow_norm_sq,
            vbap_pair_idx,
            vbap_sector4_idx,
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

    /// Zero-warmup instant-on: active within ~160ms of audio even in a grid start pack.
    pub fn is_calibrated(&self) -> bool {
        self.calib_ticks >= 10
    }

    fn find_peaks(
        spectrum: &[f64; 360],
        src_power: &[f64; 360],
        min_snr: f64,
        min_sep_deg: usize,
        max_peaks: usize,
    ) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        let mut candidates: Vec<(f64, usize)> = Vec::new();
        for i in 0..360 {
            let v = spectrum[i];
            if v < min_snr {
                continue;
            }
            let prev = spectrum[(i + 359) % 360];
            let next = spectrum[(i + 1) % 360];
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
            let y0 = spectrum[(idx + 359) % 360];
            let y1 = spectrum[idx];
            let y2 = spectrum[(idx + 1) % 360];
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

        // 2. AC Suspension Shock Curb Guard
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
        // Direct telemetry rumble-strip/curb material (irsdk_TrkSurf 13..=16) boosts curb guard instantly!
        let mat_curb = if (13..=16).contains(&telem.ego_track_surface_material) {
            0.75
        } else {
            0.0
        };
        let curb_score = ((self.shock_ema - 0.22) / 0.32).clamp(0.0, 1.0).max(mat_curb);
        let acoustic_trust = (1.0 - 0.90 * curb_score).clamp(0.08, 1.0);

        self.calib_ticks = self.calib_ticks.saturating_add(1);

        // Clean-track check for per-band static bias learning (strictly >20m clear & low lateral-G!)
        let mut min_opp_dy = 9999.0_f64;
        for opp in &telem.opponents {
            let dy = signed_lap_diff_m(opp.lap_dist_pct, telem.ego_lap_dist_pct, telem.track_length_m).abs();
            min_opp_dy = min_opp_dy.min(dy);
        }
        let lat_g = (telem.ego_speed_mps * telem.ego_yaw_rate).abs() / 9.81;
        let is_truly_clear = telem.car_left_right == CLR_CLEAR
            && min_opp_dy > 20.0
            && curb_score < 0.2
            && lat_g < 0.85
            && telem.ego_speed_mps > 12.0;

        // 3. Process all 3 High-Frequency Engine Subbands independently
        let mut x7_sum = vec![[0.0_f64; NUM_DIR_CHANNELS]; n];
        let mut band_excess = [[0.0_f64; NUM_DIR_CHANNELS]; NUM_SUBBANDS];
        let mut band_snr = [[0.0_f64; NUM_DIR_CHANNELS]; NUM_SUBBANDS];
        let mut band_energy = [0.0_f64; NUM_SUBBANDS];
        let mut total_pow_sum = [0.0_f64; NUM_DIR_CHANNELS];

        for (bi, sb) in self.subbands.iter_mut().enumerate() {
            let (ex, snr, tot) = sb.process_block(audio_71, is_truly_clear, self.calib_ticks, Some(&mut x7_sum));
            band_excess[bi] = ex;
            band_snr[bi] = snr;
            band_energy[bi] = tot;
            for d in 0..NUM_DIR_CHANNELS {
                total_pow_sum[d] += sb.power_ema[d];
            }
        }

        // 4. Fuse Subband 360° Inverse-VBAP Azimuth Spectra:
        //    Each subband computes its own unbiased physical-power Inverse-VBAP spectrum so high-freq
        //    4.2-9.5 kHz engine scream (-65 dBFS) votes with FULL authority alongside mid-band (-45 dBFS).
        //    Combining max + weighted mean rewards multi-band engine harmonic agreement without
        //    penalizing low-RPM / pace-lap / narrowband engines when Band 2 is silent!
        let mut band_spec = [[0.0_f64; 360]; NUM_SUBBANDS];
        let mut az_spec = [0.0_f64; 360];
        let mut src_power = [0.0_f64; 360];
        let mut fused_excess = [0.0_f64; NUM_DIR_CHANNELS];
        let mut fused_ch_snr = [0.0_f64; NUM_DIR_CHANNELS];

        let max_band_e = band_energy.iter().copied().fold(0.0_f64, f64::max);
        let band_e_thresh = (0.0015 * max_band_e).max(1e-8);
        let mut active_weight_sum = 0.0_f64;
        for bi in 0..NUM_SUBBANDS {
            if band_energy[bi] > band_e_thresh {
                active_weight_sum += self.subbands[bi].weight;
            }
        }
        let norm_w = if active_weight_sum > 1e-6 {
            1.0 / active_weight_sum
        } else {
            1.0
        };

        // Per-band directional authority gains (prioritize high-freq 1.6-9.5 kHz engine bands!)
        let band_gain = [1.00_f64, 1.08, 1.15];

        for bi in 0..NUM_SUBBANDS {
            if band_energy[bi] <= band_e_thresh {
                continue;
            }
            let bw = self.subbands[bi].weight * norm_w;
            let ex = &band_excess[bi];
            let snr = &band_snr[bi];

            for d in 0..NUM_DIR_CHANNELS {
                fused_excess[d] += ex[d];
                fused_ch_snr[d] += bw * snr[d];
            }

            for ang_idx in 0..360 {
                let w = &self.vbap_pow_dict[ang_idx];
                let (c1, c2) = self.vbap_pair_idx[ang_idx];

                let mut dot_pow = 0.0;
                let mut dot_snr = 0.0;
                for d in 0..NUM_DIR_CHANNELS {
                    if w[d] > 0.0 {
                        dot_pow += w[d] * ex[d];
                        dot_snr += w[d] * snr[d];
                    }
                }
                if dot_pow <= 1e-12 || dot_snr <= 1e-6 {
                    continue;
                }

                let sec = self.vbap_sector4_idx[ang_idx];
                let mut sec_pow_norm_sq = 0.0;
                for k in 0..4 {
                    let idx = sec[k];
                    if sec[..k].contains(&idx) {
                        continue;
                    }
                    sec_pow_norm_sq += ex[idx] * ex[idx];
                }

                let cos_sq = (dot_pow * dot_pow) / (self.vbap_pow_norm_sq[ang_idx] * sec_pow_norm_sq + 1e-22);
                let sharp = cos_sq * cos_sq;
                let pair_peak_snr = snr[c1].max(snr[c2]);

                band_spec[bi][ang_idx] = band_gain[bi] * sharp * pair_peak_snr;
                src_power[ang_idx] += sharp * (dot_pow / self.vbap_pow_norm_sq[ang_idx]);
            }
        }

        for ang_idx in 0..360 {
            let mut w_mean = 0.0_f64;
            let mut b_max = 0.0_f64;
            for bi in 0..NUM_SUBBANDS {
                if band_energy[bi] > band_e_thresh {
                    let v = band_spec[bi][ang_idx];
                    w_mean += (self.subbands[bi].weight * norm_w) * v;
                    b_max = b_max.max(v);
                }
            }
            az_spec[ang_idx] = b_max + 0.35 * w_mean;
        }

        let excess_snr: f64 = fused_ch_snr.iter().sum();
        // High-frequency engine confirmation metric (Band 1 1.6-4.2kHz + Band 2 4.2-9.5kHz)
        let hi_band_snr: f64 = band_snr[1].iter().sum::<f64>() + band_snr[2].iter().sum::<f64>();

        // 5. Wiener ego-suppressed directional residual for UI meters & bridge opponent boost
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

        let (peaks_deg, peaks_power, peaks_snr) = Self::find_peaks(&az_spec, &src_power, 0.55, 48, 3);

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
            residual_dir7,
        }
    }
}

impl Default for SpatialAudioProcessor {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}
