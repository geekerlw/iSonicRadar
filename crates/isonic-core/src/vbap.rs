//! ITU-R / Microsoft WAVEFORMATEXTENSIBLE 7.1 speaker layout & constant-power VBAP gains.

use std::f64::consts::FRAC_PI_2;

use crate::types::{NUM_CHANNELS_71, NUM_DIR_CHANNELS};

/// Microsoft 7.1 channel order (0x63F): FL, FR, FC, LFE, BL, BR, SL, SR
pub const CHANNEL_NAMES: [&str; NUM_CHANNELS_71] = ["FL", "FR", "FC", "LFE", "BL", "BR", "SL", "SR"];

/// Indices of the 7 horizontal directional channels (skipping LFE at index 3)
pub const DIR_INDICES: [usize; NUM_DIR_CHANNELS] = [0, 1, 2, 4, 5, 6, 7];

/// Sorted clockwise from -135° to +135° (0° = Front Center, +90° = Right, -90° = Left)
const SORTED_RING: [(f64, usize); NUM_DIR_CHANNELS] = [
    (-135.0, 4), // BL
    (-90.0, 6),  // SL
    (-30.0, 0),  // FL
    (0.0, 2),    // FC
    (30.0, 1),   // FR
    (90.0, 7),   // SR
    (135.0, 5),  // BR
];

/// Compute 2D Vector Base Amplitude Panning (VBAP) gains for a 7.1 speaker ring.
pub fn vbap_71_gains(azimuth_deg: f64) -> [f64; NUM_CHANNELS_71] {
    let mut ang = (azimuth_deg + 180.0).rem_euclid(360.0) - 180.0;
    if ang <= -180.0 {
        ang += 360.0;
    }

    // Default wrap-around sector between +135° (BR) and -135° (BL)
    let mut left_idx = SORTED_RING[NUM_DIR_CHANNELS - 1].1;
    let mut right_idx = SORTED_RING[0].1;
    let mut span = (SORTED_RING[0].0 + 360.0) - SORTED_RING[NUM_DIR_CHANNELS - 1].0;
    let mut rel = (ang - SORTED_RING[NUM_DIR_CHANNELS - 1].0).rem_euclid(360.0);

    for i in 0..(NUM_DIR_CHANNELS - 1) {
        let (a0, i0) = SORTED_RING[i];
        let (a1, i1) = SORTED_RING[i + 1];
        if ang >= a0 && ang <= a1 {
            left_idx = i0;
            right_idx = i1;
            span = a1 - a0;
            rel = ang - a0;
            break;
        }
    }

    let t = (rel / span.max(1e-6)).clamp(0.0, 1.0);
    let g_left = (FRAC_PI_2 * t).cos();
    let g_right = (FRAC_PI_2 * t).sin();

    let mut gains = [0.0_f64; NUM_CHANNELS_71];
    gains[left_idx] = g_left;
    gains[right_idx] = g_right;
    gains[3] = 0.12; // subtle LFE bleed
    gains
}

/// Extract the 7 directional gains (excluding LFE) from an 8-channel gain array.
pub fn vbap_dir7(azimuth_deg: f64) -> [f64; NUM_DIR_CHANNELS] {
    let g8 = vbap_71_gains(azimuth_deg);
    let mut g7 = [0.0_f64; NUM_DIR_CHANNELS];
    for (i, &ch) in DIR_INDICES.iter().enumerate() {
        g7[i] = g8[ch];
    }
    g7
}
