//! Real-time 7.1 -> 2.0 Audio Bridge Downmixer (Plan 1).
//!
//! Converts discrete 8-channel 7.1 simulation audio into clean 2.0 stereo output for regular
//! headphones/speakers, supporting:
//!   - `StandardStereo`: ITU-R BS.775 constant-power downmix
//!   - `BinauralHeadphone`: Lightweight ITD delay lines + contralateral head-shadowing LPF
//!     + rear pinna darkening for vivid 3D headphone imaging
//!   - Optional `opponent_boost`: mixes in ego-cancelled blind-spot opponent residual

use crate::math::Biquad;
use crate::types::{
    BridgeConfig, DownmixMode, NUM_CHANNELS_71, NUM_DIR_CHANNELS, SAMPLE_RATE,
};

struct DelayLine {
    buf: Vec<f32>,
    write_pos: usize,
}

impl DelayLine {
    fn new(max_samples: usize) -> Self {
        Self {
            buf: vec![0.0; max_samples.max(2)],
            write_pos: 0,
        }
    }

    #[inline]
    fn push_and_read(&mut self, sample: f32, delay_samples: usize) -> f32 {
        let len = self.buf.len();
        self.buf[self.write_pos] = sample;
        let d = delay_samples.min(len - 1);
        let read_pos = (self.write_pos + len - d) % len;
        self.write_pos = (self.write_pos + 1) % len;
        self.buf[read_pos]
    }
}

pub struct Downmixer71To20 {
    // Contralateral ITD delay lines for BinauralHeadphone mode (@ 48kHz: 1ms = 48 samples)
    delay_fl_to_r: DelayLine,
    delay_fr_to_l: DelayLine,
    delay_sl_to_r: DelayLine,
    delay_sr_to_l: DelayLine,
    delay_bl_to_r: DelayLine,
    delay_br_to_l: DelayLine,
    // Contralateral head-shadowing & rear pinna low-pass filters
    shadow_l_to_r: Biquad,
    shadow_r_to_l: Biquad,
    rear_lpf_l: Biquad,
    rear_lpf_r: Biquad,
    itd_front: usize,
    itd_side: usize,
    itd_back: usize,
}

impl Downmixer71To20 {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as f64;
        // Woodworth approximate ITD: ±30° ~0.23ms, ±90° ~0.65ms, ±135° ~0.46ms
        let itd_front = ((0.00023 * sr).round() as usize).max(1);
        let itd_side = ((0.00065 * sr).round() as usize).max(1);
        let itd_back = ((0.00046 * sr).round() as usize).max(1);

        let q = std::f64::consts::FRAC_1_SQRT_2;
        Self {
            delay_fl_to_r: DelayLine::new(itd_front + 4),
            delay_fr_to_l: DelayLine::new(itd_front + 4),
            delay_sl_to_r: DelayLine::new(itd_side + 4),
            delay_sr_to_l: DelayLine::new(itd_side + 4),
            delay_bl_to_r: DelayLine::new(itd_back + 4),
            delay_br_to_l: DelayLine::new(itd_back + 4),
            shadow_l_to_r: Biquad::lowpass(sr, 2400.0, q),
            shadow_r_to_l: Biquad::lowpass(sr, 2400.0, q),
            rear_lpf_l: Biquad::lowpass(sr, 4200.0, q),
            rear_lpf_r: Biquad::lowpass(sr, 4200.0, q),
            itd_front,
            itd_side,
            itd_back,
        }
    }

    /// Process a block of 7.1 frames into 2.0 stereo frames + return `[left_rms, right_rms]`.
    pub fn process_block(
        &mut self,
        input_71: &[[f32; NUM_CHANNELS_71]],
        residual_dir7: &[[f32; NUM_DIR_CHANNELS]],
        cfg: &BridgeConfig,
        acoustic_trust: f64,
    ) -> (Vec<[f32; 2]>, [f32; 2]) {
        let n = input_71.len();
        let mut out = vec![[0.0_f32; 2]; n];

        if !cfg.enabled || cfg.muted {
            return (out, [0.0, 0.0]);
        }

        // Only apply opponent residual boost when not riding a noisy curb
        let boost = (cfg.opponent_boost.clamp(0.0, 1.5)) * (acoustic_trust as f32);
        let gain = cfg.master_gain.clamp(0.0, 1.5);
        let mut sq_l = 0.0_f64;
        let mut sq_r = 0.0_f64;

        for i in 0..n {
            // 7.1 indices: 0:FL, 1:FR, 2:FC, 3:LFE, 4:BL, 5:BR, 6:SL, 7:SR
            let mut fl = input_71[i][0];
            let mut fr = input_71[i][1];
            let mut fc = input_71[i][2];
            let lfe = input_71[i][3];
            let mut bl = input_71[i][4];
            let mut br = input_71[i][5];
            let mut sl = input_71[i][6];
            let mut sr = input_71[i][7];

            // Optional blind-spot opponent audio boost (residual_dir7 order: FL,FR,FC,BL,BR,SL,SR)
            if boost > 0.001 && i < residual_dir7.len() {
                let r = &residual_dir7[i];
                fl += boost * r[0];
                fr += boost * r[1];
                fc += boost * r[2];
                bl += boost * r[3];
                br += boost * r[4];
                sl += boost * r[5];
                sr += boost * r[6];
            }

            let (l_raw, r_raw) = match cfg.downmix_mode {
                DownmixMode::StandardStereo => {
                    // ITU-R BS.775 constant-power 7.1 -> 2.0 downmix
                    let l = fl + 0.707 * fc + 0.707 * sl + 0.707 * bl + 0.45 * lfe;
                    let r = fr + 0.707 * fc + 0.707 * sr + 0.707 * br + 0.45 * lfe;
                    (l * 0.62, r * 0.62)
                }
                DownmixMode::BinauralHeadphone => {
                    // Rear pinna darkening (helps front vs rear discrimination on headphones)
                    let bl_d = self.rear_lpf_l.process(bl as f64) as f32;
                    let br_d = self.rear_lpf_r.process(br as f64) as f32;

                    // Contralateral ITD delayed crossfeed + head-shadowing low-pass
                    let x_fl_r = self.delay_fl_to_r.push_and_read(fl, self.itd_front);
                    let x_fr_l = self.delay_fr_to_l.push_and_read(fr, self.itd_front);
                    let x_sl_r = self.delay_sl_to_r.push_and_read(sl, self.itd_side);
                    let x_sr_l = self.delay_sr_to_l.push_and_read(sr, self.itd_side);
                    let x_bl_r = self.delay_bl_to_r.push_and_read(bl_d, self.itd_back);
                    let x_br_l = self.delay_br_to_l.push_and_read(br_d, self.itd_back);

                    let contra_to_r = self
                        .shadow_l_to_r
                        .process((0.36 * x_fl_r + 0.24 * x_sl_r + 0.28 * x_bl_r) as f64)
                        as f32;
                    let contra_to_l = self
                        .shadow_r_to_l
                        .process((0.36 * x_fr_l + 0.24 * x_sr_l + 0.28 * x_br_l) as f64)
                        as f32;

                    let l = 0.85 * fl + 0.58 * fc + 0.92 * sl + 0.74 * bl_d + 0.40 * lfe + contra_to_l;
                    let r = 0.85 * fr + 0.58 * fc + 0.92 * sr + 0.74 * br_d + 0.40 * lfe + contra_to_r;
                    (l * 0.58, r * 0.58)
                }
            };

            // Smooth soft-limiter (tanh) prevents clipping on loud curb + engine transients
            let l_out = (l_raw * gain).tanh() * 0.92;
            let r_out = (r_raw * gain).tanh() * 0.92;
            out[i] = [l_out, r_out];
            sq_l += (l_out as f64) * (l_out as f64);
            sq_r += (r_out as f64) * (r_out as f64);
        }

        let inv_n = 1.0 / (n.max(1) as f64);
        let rms = [
            ((sq_l * inv_n + 1e-12).sqrt()) as f32,
            ((sq_r * inv_n + 1e-12).sqrt()) as f32,
        ];
        (out, rms)
    }
}

impl Default for Downmixer71To20 {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmix_preserves_left_right_panning_and_respects_mute() {
        let mut dm = Downmixer71To20::new(SAMPLE_RATE);
        let mut side_left_block = vec![[0.0_f32; NUM_CHANNELS_71]; 256];
        for (i, frame) in side_left_block.iter_mut().enumerate() {
            frame[6] = (0.1 * i as f32).sin() * 0.5; // SL channel
        }
        let res = vec![[0.0_f32; NUM_DIR_CHANNELS]; 256];

        let cfg_bin = BridgeConfig {
            muted: false,
            downmix_mode: DownmixMode::BinauralHeadphone,
            ..BridgeConfig::default()
        };
        let (_out, rms) = dm.process_block(&side_left_block, &res, &cfg_bin, 1.0);
        assert!(rms[0] > rms[1] * 2.0, "SL signal should strongly favor Left ear: {:?}", rms);

        let cfg_muted = BridgeConfig {
            muted: true,
            ..cfg_bin
        };
        let (_out_m, rms_m) = dm.process_block(&side_left_block, &res, &cfg_muted, 1.0);
        assert_eq!(rms_m, [0.0, 0.0]);
    }
}
