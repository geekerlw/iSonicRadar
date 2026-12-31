//! 3-State Interacting Multiple Model (IMM) Telemetry-First + X3DAudio Lateral Tracker.
//!
//! Architecture designed specifically for trustworthy single-screen side-by-side racing:
//!   1. **Decoupled Longitudinal EKF (`[dy, vy]`)**:
//!      60Hz `CarIdxLapDistPct` directly observes longitudinal gap (`σ_dy ≈ 0.10m`) shared
//!      identically across all lateral lane hypotheses.
//!   2. **3 Discrete Lateral Lane Modes (`Left`, `Center`, `Right`) + Per-Mode 2×2 EKF (`[dx, vx]`)**:
//!      - `Mode 0 (Left)`:   `dx ∈ [-5.0, -2.16]` (overlap) or `[-5.0, -1.40]` (free space)
//!      - `Mode 1 (Center)`: `dx ∈ [-1.35, +1.35]` (physically suppressed during Ego overlap!)
//!      - `Mode 2 (Right)`:  `dx ∈ [+2.16, +5.0]` (overlap) or `[+1.40, +5.0]` (free space)
//!      Each car carries Bayesian mode probabilities `mu = [mu_L, mu_C, mu_R]`.
//!   3. **Unified Bayesian Evidence Fusion (No Hard Side-Lock Traps!)**:
//!      - `CarLeftRight`, X3DAudio bearing (`y_exhaust = 1.15m`, `x_head = -0.40m`), Ego chassis
//!        exclusion, and opponent mutual exclusion all enter as mode likelihoods `L[m]`.
//!      - During side-by-side overlap, the Markov cross-over probability is tiny (`p_cross = 1e-4`),
//!        so brief noise never flips a confirmed car; yet if an initial guess was wrong, strong
//!        `CarLeftRight` or consistent opposite-side audio overcomes the prior and recovers cleanly!
//!   4. **Honest Bimodal Uncertainty & Bounded Output Dynamics**:
//!      - True mixture variance `P_mix = Σ mu_m (P_m + (dx_m - dx_mean)²)` automatically reports
//!        high `sigma_x` whenever Left/Right are ambiguous (HUD renders dashed/translucent without
//!        door-gap), and tight `sigma_x` once a lane is confirmed.
//!      - When Ego's chassis forbids `Center`, output selects the dominant side mode (with hysteresis)
//!        so a 50/50 split never places a car at `dx = 0` inside Ego's hull.
//!   5. **Ego IMU Lateral Weave Dead-Reckoning**:
//!      Uses unclamped `a_lat - v · ψ̇_smooth` to bridge the brief acoustic broadside singularity
//!      around `dy ≈ +y_exhaust` without hairpin curvature-clamping drift.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::PI;

use crate::dsp::AudioFeatureOutput;
use crate::types::{
    TelemetryFrame, TrackedCarEstimate, CAR_LENGTH_M, CAR_WIDTH_M, CLR_CAR_LEFT, CLR_CAR_RIGHT,
    CLR_CLEAR, CLR_LEFT_RIGHT, CLR_TWO_LEFT, CLR_TWO_RIGHT, TELEMETRY_HZ,
};

const MODE_L: usize = 0;
const MODE_C: usize = 1;
const MODE_R: usize = 2;
const NUM_MODES: usize = 3;

const EGO_OV_LEN: f64 = CAR_LENGTH_M + 0.12; // 4.72m
const EGO_MIN_DX: f64 = CAR_WIDTH_M + 0.16;  // 2.16m
const PAIR_OV_LEN: f64 = CAR_LENGTH_M + 0.10;
const PAIR_MIN_SEP: f64 = CAR_WIDTH_M + 0.36; // 2.36m
const MAX_TRACK_DX: f64 = 4.90;

/// Max lateral display step per 60Hz tick during normal tracking (0.11m = 6.6 m/s).
const MAX_LAT_STEP_M: f64 = 0.11;
/// Bounded Ego footprint clearance step (0.24m/tick clears 2.16m in ~0.15s without spiking P99 speed).
const EGO_CLEAR_STEP_M: f64 = 0.24;

fn signed_lap_diff_m(opp_pct: f64, ego_pct: f64, track_length_m: f64) -> f64 {
    let diff = (opp_pct - ego_pct + 0.5).rem_euclid(1.0) - 0.5;
    diff * track_length_m.max(200.0)
}

fn wrap_angle_rad(a: f64) -> f64 {
    (a + PI).rem_euclid(2.0 * PI) - PI
}

/// Lateral bounds `(lo, hi)` and nominal anchor for each discrete lane mode.
#[inline]
fn mode_bounds(mode: usize, ego_overlap: bool) -> (f64, f64, f64) {
    match mode {
        MODE_L => {
            let hi = if ego_overlap { -EGO_MIN_DX } else { -1.35 };
            (-5.0, hi, -2.55)
        }
        MODE_C => (-1.35, 1.35, 0.0),
        _ => {
            let lo = if ego_overlap { EGO_MIN_DX } else { 1.35 };
            (lo, 5.0, 2.55)
        }
    }
}

/// Per-mode 2×2 lateral Kalman filter `[dx, vx]`.
#[derive(Debug, Clone, Copy)]
struct LatModeKf {
    dx: f64,
    vx: f64,
    p: [[f64; 2]; 2],
}

impl LatModeKf {
    fn new(dx: f64, var_x: f64) -> Self {
        Self {
            dx,
            vx: 0.0,
            p: [[var_x, 0.0], [0.0, 1.4]],
        }
    }

    fn predict(&mut self, dt: f64, ego_weave_vlat: f64, apply_weave: bool, lo: f64, hi: f64) {
        // Constant-velocity with strong lateral damping (0.94/tick ≈ 0.27s time constant)
        let f01 = dt;
        let f11 = 0.94;
        let (q_x, q_vx) = if self.p[0][0] < 3.0 {
            (0.0022, 0.075)
        } else {
            (0.0, 0.004)
        };

        let mut dx_new = self.dx + f01 * self.vx;
        if apply_weave {
            dx_new -= ego_weave_vlat * dt;
        }
        let mut vx_new = (f11 * self.vx).clamp(-2.6, 2.6);

        if dx_new >= hi {
            dx_new = hi;
            if vx_new > 0.0 {
                vx_new = 0.0;
            }
        } else if dx_new <= lo {
            dx_new = lo;
            if vx_new < 0.0 {
                vx_new = 0.0;
            }
        }
        self.dx = dx_new;
        self.vx = vx_new;

        // P' = F P F^T + Q
        let p00 = self.p[0][0];
        let p01 = self.p[0][1];
        let p10 = self.p[1][0];
        let p11 = self.p[1][1];

        let fp00 = p00 + f01 * p10;
        let fp01 = p01 + f01 * p11;
        let fp10 = f11 * p10;
        let fp11 = f11 * p11;

        self.p = [
            [fp00 + fp01 * f01 + q_x, fp01 * f11],
            [fp10 + fp11 * f01, fp11 * f11 + q_vx],
        ];
    }

    /// Evaluate innovation & Gaussian likelihood for an azimuth bearing observation, and optionally
    /// apply a clipped-gain Joseph-form 2×2 update if within chi² gate.
    #[allow(clippy::too_many_arguments)]
    fn eval_and_update_bearing(
        &mut self,
        dy: f64,
        meas_az_rad: f64,
        curvature: f64,
        head_x: f64,
        exhaust_y: f64,
        snr: f64,
        coherence: f64,
        acoustic_trust: f64,
        extra_noise_mult: f64,
        lo: f64,
        hi: f64,
        max_step: f64,
        allow_gate: bool,
    ) -> (f64, bool) {
        let py = dy - exhaust_y;
        let px = (self.dx - head_x) + 0.5 * curvature * py * py;
        let r2 = (px * px + py * py).max(1.5);
        let h_theta = px.atan2(py);
        let innov = wrap_angle_rad(meas_az_rad - h_theta);
        let dh_ddx = py / r2;

        // Broadside singularity guard around `py ≈ 0` (`dy ≈ +exhaust_y`)
        let broadside_inflate = if py.abs() < 0.85 {
            1.0 + 3.2 * (1.0 - py.abs() / 0.85)
        } else {
            1.0
        };

        // Guard against extreme implied lateral offset when far away (`|py| > 4.5m`)
        let boundary_inflate = if py.abs() > 4.5 && meas_az_rad.cos() * py > 0.0 {
            let tan_az = (meas_az_rad.sin() / meas_az_rad.cos().abs().max(0.25))
                * meas_az_rad.cos().signum();
            let implied_px = py * tan_az;
            let implied_dx = (implied_px + head_x - 0.5 * curvature * py * py).abs();
            let thresh = if dy.abs() > 9.0 { 3.2 } else { 4.2 };
            if implied_dx > thresh {
                1.0 + 1.4 * (implied_dx - thresh).min(4.5)
            } else {
                1.0
            }
        } else {
            1.0
        };

        let coh_mult = 1.0 / (0.45 + 0.55 * coherence.clamp(0.1, 1.0));
        let base_deg = (4.8 + 13.5 / (1.0 + 0.55 * snr.max(0.1)))
            * broadside_inflate
            * boundary_inflate
            * coh_mult
            * extra_noise_mult.max(1.0);
        let sigma_rad = base_deg.to_radians() / acoustic_trust.max(0.15);
        let r_var = sigma_rad * sigma_rad;

        // Innovation variance S = H P H^T + R (where H = [dh_ddx, 0])
        let ph0 = self.p[0][0] * dh_ddx;
        let ph1 = self.p[1][0] * dh_ddx;
        let s = (dh_ddx * ph0 + r_var).max(1e-9);
        let nis = (innov * innov) / s;

        // Tempered Gaussian mode likelihood accounting for 60Hz frame-to-frame acoustic correlation
        // (tau_eff ≈ 6 frames = 100ms -> exponent 0.15 gives max ~6x Bayes factor per tick):
        //   - 2-3 ticks of opposite-side noise cannot flip a confirmed track (mu = 0.999),
        //   - 5-10 ticks (~0.15s) of genuine consistent audio cleanly rescues a wrong guess!
        let s_like = (dh_ddx * ph0 + (1.6 * sigma_rad).powi(2)).max(1e-6);
        let nis_like = ((innov * innov) / s_like).min(12.0);
        let likelihood = ((-0.15 * nis_like).exp() / s_like.powf(0.15)).max(1e-4);

        if allow_gate && nis > 12.0 {
            return (likelihood, false);
        }

        let mut k0 = ph0 / s;
        let mut k1 = ph1 / s;

        // Scale effective Kalman gain BEFORE Joseph-form covariance update whenever state step is clipped
        let raw_dx = (k0 * innov).abs();
        if raw_dx > max_step && raw_dx > 1e-12 {
            let scale = max_step / raw_dx;
            k0 *= scale;
            k1 *= scale;
        }
        let raw_dvx = (k1 * innov).abs();
        if raw_dvx > 0.35 {
            k1 *= 0.35 / raw_dvx;
        }

        let new_dx = (self.dx + k0 * innov).clamp(lo, hi);
        let mut new_vx = (self.vx + k1 * innov).clamp(-2.6, 2.6);
        if (new_dx <= lo + 1e-6 && new_vx < 0.0) || (new_dx >= hi - 1e-6 && new_vx > 0.0) {
            new_vx = 0.0;
        }
        self.dx = new_dx;
        self.vx = new_vx;

        // Joseph-form 2×2 covariance update: P = (I - K H) P (I - K H)^T + K R K^T
        let ikh00 = 1.0 - k0 * dh_ddx;
        let ikh10 = -k1 * dh_ddx;

        let p00 = self.p[0][0];
        let p01 = self.p[0][1];
        let p10 = self.p[1][0];
        let p11 = self.p[1][1];

        let t00 = ikh00 * p00;
        let t01 = ikh00 * p01;
        let t10 = ikh10 * p00 + p10;
        let t11 = ikh10 * p01 + p11;

        self.p = [
            [
                (t00 * ikh00 + r_var * k0 * k0).max(0.02),
                t00 * ikh10 + t01,
            ],
            [
                t10 * ikh00 + r_var * k1 * k0,
                (t10 * ikh10 + t11 + r_var * k1 * k1).max(0.02),
            ],
        ];

        (likelihood, true)
    }
}

/// Shared 2×2 longitudinal EKF `[dy, vy]`.
#[derive(Debug, Clone, Copy)]
struct LonKf {
    dy: f64,
    vy: f64,
    p: [[f64; 2]; 2],
}

impl LonKf {
    fn new(dy: f64) -> Self {
        Self {
            dy,
            vy: 0.0,
            p: [[0.20, 0.0], [0.0, 4.0]],
        }
    }

    fn predict(&mut self, dt: f64) {
        let f01 = dt;
        let f11 = 0.995;
        self.dy += f01 * self.vy;
        self.vy *= f11;

        let p00 = self.p[0][0];
        let p01 = self.p[0][1];
        let p10 = self.p[1][0];
        let p11 = self.p[1][1];

        let fp00 = p00 + f01 * p10;
        let fp01 = p01 + f01 * p11;
        let fp10 = f11 * p10;
        let fp11 = f11 * p11;

        self.p = [
            [fp00 + fp01 * f01 + 0.004, fp01 * f11],
            [fp10 + fp11 * f01, fp11 * f11 + 0.12],
        ];
    }

    fn update(&mut self, z_dy: f64) {
        let r_var = 0.10_f64 * 0.10_f64;
        let innov = z_dy - self.dy;
        let s = (self.p[0][0] + r_var).max(1e-9);
        let k0 = self.p[0][0] / s;
        let k1 = self.p[1][0] / s;

        self.dy += k0 * innov;
        self.vy += k1 * innov;

        let ikh00 = 1.0 - k0;
        let ikh10 = -k1;
        let p00 = self.p[0][0];
        let p01 = self.p[0][1];
        let p10 = self.p[1][0];
        let p11 = self.p[1][1];

        let t00 = ikh00 * p00;
        let t01 = ikh00 * p01;
        let t10 = ikh10 * p00 + p10;
        let t11 = ikh10 * p01 + p11;

        self.p = [
            [t00 * ikh00 + r_var * k0 * k0, t00 * ikh10 + t01],
            [t10 * ikh00 + r_var * k1 * k0, t10 * ikh10 + t11 + r_var * k1 * k1],
        ];
    }
}

/// 3-Mode IMM track (`{Left, Center, Right}`).
struct ImmCarTrack {
    car_idx: u8,
    lon: LonKf,
    modes: [LatModeKf; NUM_MODES],
    /// Bayesian posterior mode probabilities `[mu_L, mu_C, mu_R]` summing to 1.0
    mu: [f64; NUM_MODES],
    /// Committed display side (`-1` or `+1`) used for hysteresis when `Center` is forbidden
    committed_side: i8,
    /// Smooth rate-limited output position (m) & velocity (m/s)
    disp_dx: f64,
    disp_vx: f64,
    seen_ticks: u32,
    missed_ticks: u32,
    audio_updates: u32,
    ticks_since_audio: u32,
    last_raw_dy: f64,
    last_rpm: f64,
    last_position: i32,
    matched_peak_deg: Option<f64>,
}

impl ImmCarTrack {
    fn new_at(car_idx: u8, init_dx: f64, init_dy: f64, init_mu: [f64; NUM_MODES]) -> Self {
        let mut mu = init_mu;
        let sum: f64 = mu.iter().sum();
        if sum > 1e-9 {
            for v in &mut mu {
                *v /= sum;
            }
        } else {
            mu = [0.20, 0.60, 0.20];
        }

        let init_l = if init_dx < -1.35 { init_dx.clamp(-5.0, -2.16) } else { -2.55 };
        let init_c = init_dx.clamp(-1.35, 1.35);
        let init_r = if init_dx > 1.35 { init_dx.clamp(2.16, 5.0) } else { 2.55 };

        let committed_side = if init_dx < -0.5 {
            -1
        } else if init_dx > 0.5 {
            1
        } else if mu[MODE_L] >= mu[MODE_R] {
            -1
        } else {
            1
        };

        Self {
            car_idx,
            lon: LonKf::new(init_dy),
            modes: [
                LatModeKf::new(init_l, 1.4),
                LatModeKf::new(init_c, 0.9),
                LatModeKf::new(init_r, 1.4),
            ],
            mu,
            committed_side,
            disp_dx: init_dx,
            disp_vx: 0.0,
            seen_ticks: 1,
            missed_ticks: 0,
            audio_updates: 0,
            ticks_since_audio: 999,
            last_raw_dy: init_dy,
            last_rpm: 0.0,
            last_position: 0,
            matched_peak_deg: None,
        }
    }

    #[inline]
    fn closing_mps(&self) -> f64 {
        let abs_dy = self.lon.dy.abs();
        if abs_dy > 0.2 {
            (-(self.lon.dy * self.lon.vy) / abs_dy).max(0.0)
        } else {
            0.0
        }
    }

    /// IMM Step 1 & 2: Markov transition + domain-respecting mixing + per-mode prediction.
    fn imm_predict(&mut self, dt: f64, ego_weave_vlat: f64) {
        self.lon.predict(dt);
        let abs_dy = self.lon.dy.abs();
        let ego_ov = abs_dy < EGO_OV_LEN;

        // Physics-driven Markov transition matrix Π[from][to] at 60Hz:
        //   - Side-by-side (`|dy| < 4.72m`): Center is physically unreachable; Left <-> Right
        //     cross-over is tiny (`1e-4`), giving strong noise persistence while STILL allowing
        //     decisive `CarLeftRight` / consistent audio evidence to recover a wrong initial guess!
        //   - Free space (`|dy| >= 4.72m`): smooth lane changes through Center.
        let pi: [[f64; NUM_MODES]; NUM_MODES] = if ego_ov {
            [
                [0.9999, 0.0, 0.0001],
                [0.5000, 0.0, 0.5000],
                [0.0001, 0.0, 0.9999],
            ]
        } else if abs_dy < 5.4 {
            [
                [0.9960, 0.0038, 0.0002],
                [0.0250, 0.9500, 0.0250],
                [0.0002, 0.0038, 0.9960],
            ]
        } else {
            [
                [0.9860, 0.0136, 0.0004],
                [0.0140, 0.9720, 0.0140],
                [0.0004, 0.0136, 0.9860],
            ]
        };

        // Predicted mode probabilities c_j = Σ_i mu_i * Π[i][j]
        let mut c = [0.0_f64; NUM_MODES];
        for j in 0..NUM_MODES {
            for i in 0..NUM_MODES {
                c[j] += self.mu[i] * pi[i][j];
            }
            c[j] = c[j].max(1e-7);
        }
        let c_sum: f64 = c.iter().sum();
        for v in &mut c {
            *v /= c_sum;
        }

        // Domain-respecting IMM mixing:
        // When a mode receives probability mass from another mode (e.g. Center -> Left),
        // gently inflate its variance and pull slightly toward the entry anchor rather than
        // dragging `dx_L` across `0.0` into the wrong hemisphere!
        let old_modes = self.modes;
        for j in 0..NUM_MODES {
            let (lo, hi, anchor) = mode_bounds(j, ego_ov);
            let self_weight = (self.mu[j] * pi[j][j] / (c[j] * c_sum).max(1e-9)).clamp(0.0, 1.0);
            let inflow = (1.0 - self_weight).clamp(0.0, 0.5);
            if inflow > 0.01 {
                let entry_dx = match j {
                    MODE_L => -2.45,
                    MODE_C => 0.0,
                    _ => 2.45,
                };
                self.modes[j].dx =
                    ((1.0 - inflow) * old_modes[j].dx + inflow * entry_dx).clamp(lo, hi);
                self.modes[j].vx *= 1.0 - 0.5 * inflow;
                self.modes[j].p[0][0] = (old_modes[j].p[0][0] + inflow * 0.65).min(2.2);
            }
            // Gentle anchor regularization for long-unobserved side modes far from Ego
            if j != MODE_C && abs_dy > 6.5 && self.ticks_since_audio > 35 {
                self.modes[j].dx += 0.03 * (anchor - self.modes[j].dx);
            }
            self.modes[j].predict(dt, ego_weave_vlat, abs_dy <= 5.5, lo, hi);
        }

        self.mu = c;
        self.matched_peak_deg = None;
        self.ticks_since_audio = self.ticks_since_audio.saturating_add(1);
    }

    /// Multiply mode probabilities by observation likelihood vector `like` and renormalize.
    fn apply_likelihood(&mut self, like: [f64; NUM_MODES]) {
        let mut sum = 0.0;
        for m in 0..NUM_MODES {
            self.mu[m] *= like[m].max(1e-9);
            sum += self.mu[m];
        }
        if sum > 1e-12 {
            for m in 0..NUM_MODES {
                self.mu[m] /= sum;
            }
        }
    }

    /// Best-matching expected azimuth across active modes (for peak association).
    fn best_mode_azimuth_err(
        &self,
        meas_rad: f64,
        curvature: f64,
        head_x: f64,
        exhaust_y: f64,
    ) -> (f64, usize) {
        let py = self.lon.dy - exhaust_y;
        let mut best_err = f64::INFINITY;
        let mut best_m = MODE_C;
        for m in 0..NUM_MODES {
            if self.mu[m] < 0.02 {
                continue;
            }
            let px = (self.modes[m].dx - head_x) + 0.5 * curvature * py * py;
            let pred = px.atan2(py);
            let err = wrap_angle_rad(meas_rad - pred).abs();
            if err < best_err {
                best_err = err;
                best_m = m;
            }
        }
        (best_err, best_m)
    }

    /// IMM Step 3: Per-mode EKF bearing update + Bayesian mode likelihood update.
    #[allow(clippy::too_many_arguments)]
    fn update_audio_bearing(
        &mut self,
        meas_az_rad: f64,
        curvature: f64,
        head_x: f64,
        exhaust_y: f64,
        snr: f64,
        coherence: f64,
        acoustic_trust: f64,
        extra_noise_mult: f64,
        bypass_gate: bool,
    ) {
        let abs_dy = self.lon.dy.abs();
        let ego_ov = abs_dy < EGO_OV_LEN;
        let max_step = if abs_dy <= 5.5 { 0.10 } else { 0.07 };
        let allow_gate = self.audio_updates > 8 && !bypass_gate;

        let mut likes = [1.0_f64; NUM_MODES];
        let mut any_updated = false;
        for m in 0..NUM_MODES {
            let (lo, hi, _) = mode_bounds(m, ego_ov);
            let (l_m, ok) = self.modes[m].eval_and_update_bearing(
                self.lon.dy,
                meas_az_rad,
                curvature,
                head_x,
                exhaust_y,
                snr,
                coherence,
                acoustic_trust,
                extra_noise_mult,
                lo,
                hi,
                max_step,
                allow_gate,
            );
            likes[m] = l_m;
            if ok && self.mu[m] > 0.08 {
                any_updated = true;
            }
        }

        // Update mode posterior probabilities from exact Gaussian bearing likelihoods!
        self.apply_likelihood(likes);

        if any_updated {
            self.audio_updates = self.audio_updates.saturating_add(1);
            self.ticks_since_audio = 0;
            self.matched_peak_deg = Some(meas_az_rad.to_degrees());
        }
    }

    /// True Bayesian mixture mean & standard deviation across `{Left, Center, Right}`.
    fn mixture_moments(&self) -> (f64, f64, f64) {
        let mut mean_x = 0.0;
        let mut mean_vx = 0.0;
        for m in 0..NUM_MODES {
            mean_x += self.mu[m] * self.modes[m].dx;
            mean_vx += self.mu[m] * self.modes[m].vx;
        }
        let mut var_x = 0.0;
        for m in 0..NUM_MODES {
            let diff = self.modes[m].dx - mean_x;
            var_x += self.mu[m] * (self.modes[m].p[0][0] + diff * diff);
        }
        (mean_x, mean_vx, var_x.max(1e-6).sqrt())
    }

    /// Synthesize smooth rate-limited display position `disp_dx` and honest uncertainty `sigma_x`.
    /// - In free longitudinal space (`mu_C >= 0.08`), uses smooth MMSE mixture mean.
    /// - When Ego's chassis forbids `Center` (`|dy| < EGO_OV_LEN` or `mu_C < 0.08`), selects the
    ///   winning side mode with Bayesian hysteresis (`mu_other > 0.82` required to switch sides),
    ///   so a 50/50 split never places the car inside Ego's chassis at `dx = 0`, while `sigma_x`
    ///   still reflects the full bimodal mixture spread!
    fn synthesize_output(&mut self, is_formation_phase: bool, clr_side: Option<i8>) -> (f64, f64, f64) {
        let (mean_x, mean_vx, mix_sigma) = self.mixture_moments();
        let abs_dy = self.lon.dy.abs();
        let in_ego_ov = abs_dy < EGO_OV_LEN;

        // Update committed side with clean Bayesian hysteresis:
        //   - Native CarLeftRight immediately authorizes the confirmed side.
        //   - Otherwise switch committed side only when the opposite mode reaches decisive dominance (>0.82).
        //   - If already displaced to one side while ambiguous (e.g. from pairwise clearance), never
        //     drag an unconfirmed car straight through Ego's chassis to the opposite side!
        if let Some(cs) = clr_side {
            self.committed_side = cs;
        } else if self.mu[MODE_L] > 0.82 && self.mu[MODE_L] > self.mu[MODE_R] {
            self.committed_side = -1;
        } else if self.mu[MODE_R] > 0.82 && self.mu[MODE_R] > self.mu[MODE_L] {
            self.committed_side = 1;
        } else if in_ego_ov && self.disp_dx.abs() > 0.35 {
            self.committed_side = if self.disp_dx < 0.0 { -1 } else { 1 };
        } else if !in_ego_ov && self.mu[MODE_C] < 0.50 {
            if self.mu[MODE_L] > self.mu[MODE_R] + 0.15 {
                self.committed_side = -1;
            } else if self.mu[MODE_R] > self.mu[MODE_L] + 0.15 {
                self.committed_side = 1;
            }
        }

        let closing_mps = self.closing_mps();
        let ttc_margin = (closing_mps * 0.50).clamp(0.0, 14.0);
        let early_clear = !is_formation_phase
            && abs_dy < (CAR_LENGTH_M + 1.5 + ttc_margin)
            && (closing_mps > 0.4 || clr_side.is_some())
            && (self.mu[MODE_L] > 0.80
                || self.mu[MODE_R] > 0.80
                || clr_side.is_some()
                || closing_mps > 8.0);

        let (target_dx, target_vx) = if in_ego_ov || early_clear || self.mu[MODE_C] < 0.08 {
            let side_m = if self.committed_side < 0 { MODE_L } else { MODE_R };
            let min_clear = if in_ego_ov || early_clear { EGO_MIN_DX } else { 1.35 };
            let dx = if side_m == MODE_L {
                self.modes[MODE_L].dx.min(-min_clear)
            } else {
                self.modes[MODE_R].dx.max(min_clear)
            };
            (dx, self.modes[side_m].vx)
        } else {
            (mean_x, mean_vx)
        };

        // Smooth rate-limited output tracking (prevents single-tick visual teleports)
        let step_lim = if in_ego_ov && self.disp_dx.abs() < EGO_MIN_DX {
            EGO_CLEAR_STEP_M
        } else if clr_side.is_some() && abs_dy <= CAR_LENGTH_M + 0.5 && (self.disp_dx * (clr_side.unwrap_or(0) as f64) < EGO_MIN_DX) {
            EGO_CLEAR_STEP_M
        } else {
            MAX_LAT_STEP_M
        };

        self.disp_dx = (self.disp_dx + (target_dx - self.disp_dx).clamp(-step_lim, step_lim))
            .clamp(-5.0, 5.0);
        self.disp_vx = target_vx;

        (self.disp_dx, self.disp_vx, mix_sigma)
    }

    /// True when the car has strong posterior confidence on one side (L or R).
    fn side_confidence(&self) -> (i8, f64) {
        if self.mu[MODE_L] >= self.mu[MODE_R] {
            (-1, self.mu[MODE_L])
        } else {
            (1, self.mu[MODE_R])
        }
    }
}

pub struct SonicRadarTracker {
    max_range_m: f64,
    tracks: BTreeMap<u8, ImmCarTrack>,
    dt: f64,
    /// Acoustic geometry: driver head lateral offset (m) & opponent exhaust rear offset (m)
    default_head_x_m: f64,
    exhaust_y_m: f64,
    /// Low-pass smoothed track curvature (1/m) to prevent steering jerks from flinging far cars
    smooth_curvature: f64,
    /// Low-pass smoothed Ego yaw rate (rad/s), unclamped, used as the track-heading-rate estimate
    smooth_yaw_rate: f64,
    /// High-pass Ego lateral weave velocity estimate (m/s) relative to track curvature
    ego_weave_vlat: f64,
    /// False if capture device fell back to <6ch stereo (gracefully disables audio lateral updates!)
    audio_71_healthy: bool,
    /// Remembered adjacent column side during 2x2 Grid / Rolling Pace Laps (-1.0 = left, +1.0 = right)
    formation_adj_side: f64,
    /// Straight-line consensus accumulator (unbiased 0.0 start -> locks once confident!)
    formation_side_votes: f64,
    /// Once straight-line consensus locks the 2x2 adjacent column side, corners NEVER flip it!
    formation_side_locked: bool,
    /// Sticky 2x2 formation lane assignment per car_idx during Grid/ParadeLaps
    formation_lane: HashMap<u8, f64>,
}

impl SonicRadarTracker {
    pub fn new(max_range_m: f64) -> Self {
        Self {
            max_range_m,
            tracks: BTreeMap::new(),
            dt: 1.0 / (TELEMETRY_HZ as f64),
            default_head_x_m: -0.40,
            exhaust_y_m: 1.15,
            smooth_curvature: 0.0,
            smooth_yaw_rate: 0.0,
            ego_weave_vlat: 0.0,
            audio_71_healthy: true,
            formation_adj_side: -1.0,
            formation_side_votes: 0.0,
            formation_side_locked: false,
            formation_lane: HashMap::new(),
        }
    }

    /// Configure acoustic emitter/listener offsets (`(0.0, 0.0)` for Mock, `(-0.40, 1.15)` for real iRacing).
    pub fn set_acoustic_geometry(&mut self, default_head_x_m: f64, exhaust_y_m: f64) {
        self.default_head_x_m = default_head_x_m;
        self.exhaust_y_m = exhaust_y_m;
    }

    /// Disable audio lateral estimation whenever capture device is <6ch (prevents 2ch stereo ghosts!).
    pub fn set_audio_71_healthy(&mut self, healthy: bool) {
        self.audio_71_healthy = healthy;
    }

    pub fn reset(&mut self) {
        self.tracks.clear();
        self.smooth_curvature = 0.0;
        self.smooth_yaw_rate = 0.0;
        self.ego_weave_vlat = 0.0;
        self.formation_adj_side = -1.0;
        self.formation_side_votes = 0.0;
        self.formation_side_locked = false;
        self.formation_lane.clear();
    }

    pub fn snapshot_cars(&self) -> Vec<TrackedCarEstimate> {
        self.tracks
            .values()
            .filter(|tr| tr.seen_ticks >= 3)
            .map(|tr| {
                let (_, _, sigma_x) = tr.mixture_moments();
                let confidence = (1.0 - (sigma_x - 0.25) / 2.2).clamp(0.1, 0.99);
                TrackedCarEstimate {
                    car_idx: tr.car_idx,
                    dx: tr.disp_dx,
                    dy: tr.lon.dy,
                    vx: tr.disp_vx,
                    vy: tr.lon.vy,
                    sigma_x,
                    confidence,
                    matched_peak_deg: tr.matched_peak_deg,
                }
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn associate_peaks(
        &self,
        active_ids: &[u8],
        audio: &AudioFeatureOutput,
        curvature: f64,
        head_x: f64,
        lat_g: f64,
        is_formation_phase: bool,
    ) -> HashMap<u8, (f64, f64, f64, f64, bool)> {
        if active_ids.is_empty() || audio.peaks_deg.is_empty() {
            return HashMap::new();
        }

        let mut pairs: Vec<(f64, usize, usize, f64)> = Vec::new();
        for (ti, &cid) in active_ids.iter().enumerate() {
            let tr = &self.tracks[&cid];
            let dy = tr.lon.dy;
            let abs_dy = dy.abs();
            let py = dy - self.exhaust_y_m;

            // Telemetry-first: engine OFF (<350 RPM) emits no engine sound
            if tr.last_rpm > 0.0 && tr.last_rpm < 350.0 {
                continue;
            }
            if is_formation_phase && abs_dy > 5.5 {
                continue;
            }
            if abs_dy > 18.0 {
                continue;
            }

            for (pi, &deg) in audio.peaks_deg.iter().enumerate() {
                let snr = audio.peaks_snr[pi];
                let coh = audio.peaks_coherence.get(pi).copied().unwrap_or(0.6);

                if abs_dy > 12.5 && (snr < 5.5 || coh < 0.65) {
                    continue;
                }
                if is_formation_phase && (snr < 3.0 || coh < 0.45) {
                    continue;
                }
                if dy < -5.0 && (snr < 2.8 || coh < 0.48) {
                    continue;
                }
                if abs_dy > 9.0 && (snr < 4.2 || coh < 0.52) {
                    continue;
                }
                if abs_dy > 5.5 && (snr < 2.2 || coh < 0.44) {
                    continue;
                }

                // Hemisphere consistency relative to acoustic source `py = dy - exhaust_y`
                if py < -2.6 && deg.abs() < 72.0 {
                    continue;
                }
                if py > 2.6 && deg.abs() > 108.0 {
                    continue;
                }

                // Physical lane-width angular envelope using `py = dy - exhaust_y`
                if py.abs() > 3.0 {
                    let max_px = 5.8 + 0.5 * curvature.abs() * py * py;
                    let max_az_from_axis = max_px.atan2(py.abs()).to_degrees() + 18.0;
                    let ang_from_axis = if py >= 0.0 { deg.abs() } else { 180.0 - deg.abs() };
                    if ang_from_axis > max_az_from_axis {
                        continue;
                    }
                }

                // Outside-turn tire-scrub residual guard in extreme corners (>1.15g)
                let is_outside_turn = lat_g.abs() > 1.15 && (deg * lat_g < 0.0);
                let mut noise_mult = if is_formation_phase { 2.4 } else { 1.0_f64 };
                if abs_dy > 8.5 && !is_formation_phase {
                    noise_mult *= 1.45;
                }
                if is_outside_turn {
                    let excess_g = lat_g.abs() - 1.15;
                    if abs_dy > 5.5 && snr < 8.0 + 6.0 * excess_g {
                        continue;
                    }
                    noise_mult *= 1.0 + 0.45 * excess_g;
                }

                // IMM advantage: match against the BEST active lane hypothesis (`mu_m >= 0.02`)!
                // Even if a car's initial guess was wrong, the true side mode still matches the peak
                // and accumulates Bayesian likelihood to correct the track cleanly!
                let meas_rad = deg.to_radians();
                let (ang_err, best_m) =
                    tr.best_mode_azimuth_err(meas_rad, curvature, head_x, self.exhaust_y_m);
                let max_gate_deg = if tr.audio_updates < 10 { 52.0 } else { 36.0 };
                if ang_err.to_degrees() <= max_gate_deg {
                    let mode_pen = if tr.mu[best_m] < 0.15 { 0.18 } else { 0.0 };
                    let rpm_bonus = if tr.last_rpm > 4500.0 { 0.02 } else { 0.0 };
                    let cost = ang_err + mode_pen + 0.028 * abs_dy - 0.015 * snr.min(10.0) - rpm_bonus;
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
            let coh = audio.peaks_coherence.get(pi).copied().unwrap_or(0.6);
            matches.insert(
                cid,
                (
                    audio.peaks_deg[pi].to_radians(),
                    audio.peaks_snr[pi],
                    coh,
                    noise_mult,
                    false,
                ),
            );
        }

        matches
    }

    /// 2×2 Formation Stabilizer for Grid (`ss=2`) & Rolling Pace Laps (`ss=3`).
    /// Drives sticky 3-slot formation lanes (`0.0`, `adj_x = ±2.55m`, `outer_x = ±4.85m`)
    /// directly into IMM mode priors & estimates so pace-lap corners never flip the pack.
    fn apply_formation_stabilizer(
        &mut self,
        visible_ids: &[u8],
        telem: &TelemetryFrame,
        audio: &AudioFeatureOutput,
    ) {
        const ADJ_LANE_OFFSET: f64 = 2.55;
        const OUTER_LANE_OFFSET: f64 = 4.85;

        // 1. Native CarLeftRight or straight-line audio consensus locks the adjacent column side
        if telem.car_left_right == CLR_CAR_LEFT || telem.car_left_right == CLR_TWO_LEFT {
            self.formation_adj_side = -1.0;
            self.formation_side_votes = -1.0;
            self.formation_side_locked = true;
        } else if telem.car_left_right == CLR_CAR_RIGHT || telem.car_left_right == CLR_TWO_RIGHT {
            self.formation_adj_side = 1.0;
            self.formation_side_votes = 1.0;
            self.formation_side_locked = true;
        } else if !self.formation_side_locked
            && telem.ego_speed_mps > 5.0
            && telem.ego_yaw_rate.abs() < 0.08
        {
            let mut best_side_snr = 2.6_f64;
            let mut peak_side: Option<f64> = None;
            for (i, &deg) in audio.peaks_deg.iter().enumerate() {
                let coh = audio.peaks_coherence.get(i).copied().unwrap_or(0.5);
                if deg.abs() >= 45.0
                    && deg.abs() <= 135.0
                    && audio.peaks_snr[i] > best_side_snr
                    && coh >= 0.50
                {
                    best_side_snr = audio.peaks_snr[i];
                    peak_side = Some(if deg < 0.0 { -1.0 } else { 1.0 });
                }
            }
            if let Some(s) = peak_side {
                if visible_ids.iter().any(|&cid| self.tracks[&cid].lon.dy.abs() < 3.8) {
                    self.formation_side_votes =
                        (self.formation_side_votes + 0.018 * s).clamp(-1.0, 1.0);
                    if self.formation_side_votes > 0.25 {
                        self.formation_adj_side = 1.0;
                    } else if self.formation_side_votes < -0.25 {
                        self.formation_adj_side = -1.0;
                    }
                    if self.formation_side_votes.abs() >= 0.95 {
                        self.formation_side_locked = true;
                    }
                }
            }
        }
        let adj_x = self.formation_adj_side * ADJ_LANE_OFFSET;
        let outer_x = self.formation_adj_side * OUTER_LANE_OFFSET;
        let adj_mode = if self.formation_adj_side < 0.0 { MODE_L } else { MODE_R };

        let mut by_dy: Vec<u8> = visible_ids.to_vec();
        by_dy.sort_by(|a, b| self.tracks[a].lon.dy.total_cmp(&self.tracks[b].lon.dy));

        let mut placed: Vec<(f64, f64)> = Vec::with_capacity(by_dy.len());

        for &cid in &by_dy {
            let tr = &self.tracks[&cid];
            let dy = tr.lon.dy;
            let closing = tr.closing_mps();
            let base_buf = if telem.car_left_right >= 2 {
                CAR_LENGTH_M + 0.65
            } else if tr.disp_dx.abs() < 1.5 && closing > 0.25 {
                CAR_LENGTH_M + 1.15
            } else {
                CAR_LENGTH_M + 0.20
            };
            let ego_buf = base_buf
                + if closing > 1.5 {
                    ((closing - 1.5) * 0.30).clamp(0.0, 2.8)
                } else {
                    0.0
                };

            let preferred = if let Some(&prev_lane) = self.formation_lane.get(&cid) {
                if prev_lane.abs() < 1.0 {
                    0.0
                } else if prev_lane.abs() > 3.6 {
                    outer_x
                } else {
                    adj_x
                }
            } else if tr.disp_dx.abs() > 1.25 {
                if tr.disp_dx.abs() > 3.6 {
                    outer_x
                } else {
                    adj_x
                }
            } else if telem.ego_position > 0 && tr.last_position > 0 {
                if (tr.last_position % 2) == (telem.ego_position % 2) {
                    0.0
                } else {
                    adj_x
                }
            } else {
                0.0
            };

            let candidates: &[f64] = if dy.abs() <= ego_buf {
                &[adj_x, outer_x]
            } else {
                &[0.0, adj_x, outer_x]
            };

            let mut best_lane = candidates[0];
            let mut best_cost = f64::INFINITY;
            for &cand in candidates {
                let mut cost = (cand - preferred).abs();
                if (cand - outer_x).abs() < 0.1 {
                    cost += 1.5;
                }
                for &(p_dy, p_lane) in &placed {
                    if (dy - p_dy).abs() < CAR_LENGTH_M + 0.15
                        && (cand - p_lane).abs() < CAR_WIDTH_M + 0.25
                    {
                        cost += 50.0;
                    }
                }
                if cost < best_cost {
                    best_cost = cost;
                    best_lane = cand;
                }
            }

            self.formation_lane.insert(cid, best_lane);
            placed.push((dy, best_lane));
        }

        let stationary = telem.session_state <= 2 || telem.ego_speed_mps < 3.0;
        let in_corner = telem.ego_yaw_rate.abs() >= 0.08;
        for &cid in visible_ids {
            let target = *self.formation_lane.get(&cid).unwrap_or(&0.0);
            if let Some(tr) = self.tracks.get_mut(&cid) {
                let target_mode = if target.abs() < 1.0 { MODE_C } else { adj_mode };
                // Drive IMM posterior cleanly onto the formation lane mode (never opposite side!)
                let mut like = [0.02, 0.02, 0.02];
                like[target_mode] = 0.96;
                tr.apply_likelihood(like);
                tr.committed_side = if self.formation_adj_side < 0.0 { -1 } else { 1 };

                if stationary || tr.lon.dy.abs() > 5.5 || in_corner || (target - outer_x).abs() < 0.1 {
                    let pull = if tr.lon.dy.abs() <= CAR_LENGTH_M + 1.2
                        && target.abs() > 1.0
                        && tr.modes[target_mode].dx.abs() < EGO_MIN_DX
                    {
                        (target - tr.modes[target_mode].dx).clamp(-MAX_LAT_STEP_M, MAX_LAT_STEP_M)
                    } else {
                        (0.25 * (target - tr.modes[target_mode].dx))
                            .clamp(-MAX_LAT_STEP_M, MAX_LAT_STEP_M)
                    };
                    tr.modes[target_mode].dx += pull;
                    tr.modes[target_mode].vx *= 0.55;
                } else {
                    let (lo, hi) = if self.formation_adj_side < 0.0 {
                        (-3.5, -EGO_MIN_DX)
                    } else {
                        (EGO_MIN_DX, 3.5)
                    };
                    let bounded = tr.modes[adj_mode].dx.clamp(lo, hi);
                    tr.modes[adj_mode].dx +=
                        (bounded - tr.modes[adj_mode].dx).clamp(-MAX_LAT_STEP_M, MAX_LAT_STEP_M);
                    if tr.ticks_since_audio > 20 {
                        tr.modes[adj_mode].dx += (0.08 * (target - tr.modes[adj_mode].dx))
                            .clamp(-MAX_LAT_STEP_M, MAX_LAT_STEP_M);
                        tr.modes[adj_mode].vx *= 0.80;
                    }
                }
            }
        }
    }

    /// Racing pairwise opponent mutual-exclusion likelihood + velocity-bounded non-penetration.
    fn apply_racing_pairwise_separation(&mut self, visible_ids: &[u8]) {
        if visible_ids.len() < 2 {
            return;
        }
        let mut order: Vec<u8> = visible_ids.to_vec();
        order.sort_by(|&a, &b| {
            let ta = &self.tracks[&a];
            let tb = &self.tracks[&b];
            let (_, _, sig_a) = ta.mixture_moments();
            let (_, _, sig_b) = tb.mixture_moments();
            let score_a = sig_a + 0.04 * ta.lon.dy.abs();
            let score_b = sig_b + 0.04 * tb.lon.dy.abs();
            score_a.total_cmp(&score_b).then_with(|| a.cmp(&b))
        });

        // 1. Soft Bayesian mutual-exclusion likelihood: if car A is strongly confirmed in a lane
        //    overlapping car B longitudinally, gently discourage car B from picking the exact same lane.
        for i in 0..order.len() {
            for j in (i + 1)..order.len() {
                let id_a = order[i];
                let id_b = order[j];
                let (dy_a, dx_a, mu_a, dy_b) = {
                    let ta = &self.tracks[&id_a];
                    let tb = &self.tracks[&id_b];
                    (ta.lon.dy, ta.disp_dx, ta.mu, tb.lon.dy)
                };
                if (dy_a - dy_b).abs() >= PAIR_OV_LEN {
                    continue;
                }
                let best_m_a = if mu_a[MODE_L] >= mu_a[MODE_C] && mu_a[MODE_L] >= mu_a[MODE_R] {
                    MODE_L
                } else if mu_a[MODE_R] >= mu_a[MODE_C] {
                    MODE_R
                } else {
                    MODE_C
                };
                if mu_a[best_m_a] > 0.80 {
                    if let Some(tb) = self.tracks.get_mut(&id_b) {
                        if (tb.modes[best_m_a].dx - dx_a).abs() < PAIR_MIN_SEP - 0.1 {
                            let mut like = [1.0, 1.0, 1.0];
                            like[best_m_a] = 0.45;
                            tb.apply_likelihood(like);
                        }
                    }
                }
            }
        }

        // 2. Velocity-bounded display non-penetration (3 passes × 0.06m = 0.18m/tick max,
        //    handles 2-wide-same-side packs cleanly without creating jumps).
        let max_push = 0.06;
        for _pass in 0..3 {
            for i in 0..order.len() {
                for j in (i + 1)..order.len() {
                    let id_a = order[i];
                    let id_b = order[j];
                    let (dx_a, dy_a, dx_b, dy_b, side_b, conf_b) = {
                        let ta = &self.tracks[&id_a];
                        let tb = &self.tracks[&id_b];
                        let (sb, cb) = tb.side_confidence();
                        (ta.disp_dx, ta.lon.dy, tb.disp_dx, tb.lon.dy, sb, cb)
                    };
                    if (dy_a - dy_b).abs() >= PAIR_OV_LEN {
                        continue;
                    }
                    if (dx_b - dx_a).abs() >= PAIR_MIN_SEP {
                        continue;
                    }

                    let cand_l = dx_a - PAIR_MIN_SEP;
                    let cand_r = dx_a + PAIR_MIN_SEP;
                    let b_ego_ov = dy_b.abs() < EGO_OV_LEN;
                    let b_locked_side = if b_ego_ov && conf_b > 0.80 { side_b } else { 0 };

                    let score_cand = |cand: f64| -> f64 {
                        let mut pen = (cand - dx_b).abs();
                        if cand.abs() > MAX_TRACK_DX {
                            pen += 40.0 + 10.0 * (cand.abs() - MAX_TRACK_DX);
                        }
                        if b_ego_ov && cand.abs() < EGO_MIN_DX {
                            pen += 100.0;
                        }
                        if b_locked_side < 0 && cand > -EGO_MIN_DX {
                            pen += 100.0;
                        }
                        if b_locked_side > 0 && cand < EGO_MIN_DX {
                            pen += 100.0;
                        }
                        pen
                    };

                    let desired_b = if score_cand(cand_l) <= score_cand(cand_r) {
                        cand_l
                    } else {
                        cand_r
                    }
                    .clamp(-MAX_TRACK_DX, MAX_TRACK_DX);

                    if let Some(tb) = self.tracks.get_mut(&id_b) {
                        let step = (desired_b - tb.disp_dx).clamp(-max_push, max_push);
                        tb.disp_dx = (tb.disp_dx + step).clamp(-MAX_TRACK_DX, MAX_TRACK_DX);
                        // Keep the corresponding IMM mode & mode belief aligned with the free lane
                        // so `synthesize_output` does not fight pairwise clearance on the next tick.
                        let (m, like) = if desired_b < -1.35 {
                            (MODE_L, [1.35, 0.75, 0.75])
                        } else if desired_b > 1.35 {
                            (MODE_R, [0.75, 0.75, 1.35])
                        } else {
                            (MODE_C, [0.75, 1.35, 0.75])
                        };
                        let (lo, hi, _) = mode_bounds(m, b_ego_ov);
                        tb.modes[m].dx = (tb.modes[m].dx + step).clamp(lo, hi);
                        tb.modes[m].vx *= 0.6;
                        tb.apply_likelihood(like);
                        if tb.disp_dx.abs() > 0.8 && tb.mu[MODE_L] < 0.80 && tb.mu[MODE_R] < 0.80 {
                            tb.committed_side = if tb.disp_dx < 0.0 { -1 } else { 1 };
                        }
                    }
                }
            }
        }
    }

    pub fn step(&mut self, telem: &TelemetryFrame, audio: &AudioFeatureOutput) -> Vec<TrackedCarEstimate> {
        let raw_curv = (telem.ego_yaw_rate / telem.ego_speed_mps.max(12.0)).clamp(-0.022, 0.022);
        self.smooth_curvature = 0.88 * self.smooth_curvature + 0.12 * raw_curv;
        let curvature = self.smooth_curvature;
        self.smooth_yaw_rate = 0.88 * self.smooth_yaw_rate + 0.12 * telem.ego_yaw_rate;

        let lat_accel = if telem.ego_lat_accel.abs() > 1e-4 {
            telem.ego_lat_accel
        } else {
            telem.ego_speed_mps * telem.ego_yaw_rate
        };
        let lat_g = lat_accel / 9.81;

        // Ego IMU lateral weave velocity relative to the track (`a_weave = a_lat - v·ψ̇_smooth`),
        // using UNCLAMPED `smooth_yaw_rate` so hairpins never create fake lateral weave.
        if telem.ego_speed_mps > 12.0 {
            let corner_lat_accel = telem.ego_speed_mps * self.smooth_yaw_rate;
            let weave_accel = (lat_accel - corner_lat_accel).clamp(-6.0, 6.0);
            self.ego_weave_vlat = (0.90 * self.ego_weave_vlat + weave_accel * self.dt).clamp(-2.5, 2.5);
        } else {
            self.ego_weave_vlat *= 0.8;
        }

        let head_x = telem.ego_head_x_m.unwrap_or(self.default_head_x_m);
        // GetInCar (1), Warmup/Grid (2), and ParadeLaps (3) are all part of the 2x2 grid/formation sequence
        let is_formation_phase = (1..=3).contains(&telem.session_state);
        let is_grid_or_formation = is_formation_phase;

        for tr in self.tracks.values_mut() {
            tr.imm_predict(self.dt, self.ego_weave_vlat);
            tr.missed_ticks += 1;
        }

        let mut visible_ids: Vec<u8> = Vec::new();
        for opp in &telem.opponents {
            if opp.track_surface <= 0 {
                continue;
            }
            if !telem.ego_on_pit_road && opp.on_pit_road {
                continue;
            }
            let dy = signed_lap_diff_m(opp.lap_dist_pct, telem.ego_lap_dist_pct, telem.track_length_m);
            if opp.track_surface == 2 && !(dy.abs() <= 5.0 && telem.car_left_right >= 2) {
                continue;
            }
            if dy.abs() <= self.max_range_m {
                // Compute clean prior (init_dx, init_mu) for new tracks / teleport re-inits
                let (init_dx, init_mu) = if is_grid_or_formation {
                    let mut lane = if dy.abs() < CAR_LENGTH_M + 0.5 {
                        self.formation_adj_side * 2.55
                    } else if let Some(&l) = self.formation_lane.get(&opp.car_idx) {
                        l
                    } else if telem.ego_position > 0 && opp.position > 0 {
                        if (opp.position % 2) == (telem.ego_position % 2) {
                            0.0
                        } else {
                            self.formation_adj_side * 2.55
                        }
                    } else {
                        0.0
                    };
                    // Avoid spawning two grid cars on top of each other in the same formation slot
                    let slot_taken = self.tracks.values().any(|other| {
                        other.car_idx != opp.car_idx
                            && (other.lon.dy - dy).abs() < CAR_LENGTH_M + 0.15
                            && (other.disp_dx - lane).abs() < CAR_WIDTH_M + 0.20
                    });
                    if slot_taken && dy.abs() >= CAR_LENGTH_M + 0.5 {
                        lane = if lane.abs() < 1.0 {
                            self.formation_adj_side * 2.55
                        } else {
                            0.0
                        };
                    }
                    let mu = if lane < -1.0 {
                        [0.90, 0.08, 0.02]
                    } else if lane > 1.0 {
                        [0.02, 0.08, 0.90]
                    } else {
                        [0.05, 0.90, 0.05]
                    };
                    (lane, mu)
                } else if dy.abs() < CAR_LENGTH_M + 0.5 {
                    match telem.car_left_right {
                        CLR_CAR_LEFT | CLR_TWO_LEFT => (-EGO_MIN_DX, [0.95, 0.01, 0.04]),
                        CLR_CAR_RIGHT | CLR_TWO_RIGHT => (EGO_MIN_DX, [0.04, 0.01, 0.95]),
                        _ => {
                            let peak_hint = audio
                                .peaks_deg
                                .iter()
                                .zip(audio.peaks_snr.iter())
                                .find(|(&d, &s)| d.abs() >= 30.0 && d.abs() <= 150.0 && s >= 2.2)
                                .map(|(&d, _)| if d < 0.0 { -1.0 } else { 1.0 });
                            if let Some(s) = peak_hint {
                                if s < 0.0 {
                                    (-EGO_MIN_DX, [0.70, 0.02, 0.28])
                                } else {
                                    (EGO_MIN_DX, [0.28, 0.02, 0.70])
                                }
                            } else if opp.car_idx % 2 == 0 {
                                // Unconfirmed 50/50 split: starts outside Ego with high bimodal sigma_x!
                                (-EGO_MIN_DX, [0.52, 0.02, 0.46])
                            } else {
                                (EGO_MIN_DX, [0.46, 0.02, 0.52])
                            }
                        }
                    }
                } else {
                    (0.0, [0.18, 0.64, 0.18])
                };

                let tr = self
                    .tracks
                    .entry(opp.car_idx)
                    .or_insert_with(|| ImmCarTrack::new_at(opp.car_idx, init_dx, dy, init_mu));

                // Teleport / netcode blink gate
                if (dy - tr.last_raw_dy).abs() > 4.5 && tr.missed_ticks <= 2 {
                    *tr = ImmCarTrack::new_at(opp.car_idx, init_dx, dy, init_mu);
                } else {
                    tr.seen_ticks = tr.seen_ticks.saturating_add(1);
                    tr.last_raw_dy = dy;
                    tr.missed_ticks = 0;
                    tr.last_rpm = opp.rpm;
                    tr.last_position = opp.position;
                    tr.lon.update(dy);
                }

                // 3-tick entry debounce kills single-frame netcode/tow ghost flickers
                if tr.seen_ticks >= 3 || (dy.abs() <= 5.0 && telem.car_left_right >= 2) {
                    visible_ids.push(opp.car_idx);
                }
            }
        }
        visible_ids.sort_unstable();
        visible_ids.dedup();

        // Fast stale cleanup (50ms) prevents ghost trails
        self.tracks.retain(|_, tr| tr.missed_ticks <= 3);
        if !is_formation_phase {
            self.formation_lane.clear();
            self.formation_side_locked = false;
            self.formation_side_votes = 0.0;
        }

        // 1. Physical Ego-exclusion likelihood for tracks overlapping (or rushing into) Ego
        for &cid in &visible_ids {
            if let Some(tr) = self.tracks.get_mut(&cid) {
                let abs_dy = tr.lon.dy.abs();
                if abs_dy < EGO_OV_LEN {
                    tr.apply_likelihood([1.0, 1e-4, 1.0]);
                } else if !is_grid_or_formation {
                    let closing = tr.closing_mps();
                    let early_len = CAR_LENGTH_M + 1.5 + (closing * 0.50).clamp(0.0, 14.0);
                    if abs_dy < early_len
                        && (closing > 8.0
                            || (closing > 0.4 && (tr.mu[MODE_L] > 0.80 || tr.mu[MODE_R] > 0.80)))
                    {
                        tr.apply_likelihood([1.0, 0.82, 1.0]);
                    }
                }
            }
        }

        // 2. X3DAudio bearing likelihood & per-mode 2×2 EKF update
        let allow_audio = self.audio_71_healthy
            && audio.calibrated
            && audio.acoustic_trust >= 0.30
            && !visible_ids.is_empty()
            && telem.ego_speed_mps >= 5.0
            && !(is_formation_phase
                && (telem.session_state == 2 || telem.ego_yaw_rate.abs() >= 0.08));

        if allow_audio {
            let matches = self.associate_peaks(
                &visible_ids,
                audio,
                curvature,
                head_x,
                lat_g,
                is_formation_phase,
            );
            for &cid in &visible_ids {
                if let Some(&(meas_rad, peak_snr, peak_coh, noise_mult, is_recovery)) =
                    matches.get(&cid)
                {
                    if let Some(tr) = self.tracks.get_mut(&cid) {
                        tr.update_audio_bearing(
                            meas_rad,
                            curvature,
                            head_x,
                            self.exhaust_y_m,
                            peak_snr,
                            peak_coh,
                            audio.acoustic_trust,
                            noise_mult,
                            is_recovery,
                        );
                    }
                }
            }
        }

        // 3. Formation 2×2 stabilizer vs Racing distant-car honesty prior
        if is_formation_phase {
            self.apply_formation_stabilizer(&visible_ids, telem, audio);
        } else if !is_grid_or_formation {
            for &cid in &visible_ids {
                let dy_i = self.tracks[&cid].lon.dy;
                let has_lat_neighbor = visible_ids.iter().any(|&other| {
                    other != cid && (self.tracks[&other].lon.dy - dy_i).abs() < CAR_LENGTH_M + 0.8
                });
                if !has_lat_neighbor {
                    if let Some(tr) = self.tracks.get_mut(&cid) {
                        if tr.lon.dy.abs() > 6.5 && tr.ticks_since_audio > 35 {
                            // Unobserved distant car gently favors Center mode (calm, no phantom wide drift)
                            tr.apply_likelihood([0.96, 1.06, 0.96]);
                        }
                        if tr.lon.dy.abs() > 9.5 && tr.ticks_since_audio > 15 {
                            for m in [MODE_L, MODE_R] {
                                let clamped = tr.modes[m].dx.clamp(-3.0, 3.0);
                                tr.modes[m].dx += (clamped - tr.modes[m].dx)
                                    .clamp(-MAX_LAT_STEP_M, MAX_LAT_STEP_M);
                            }
                        }
                    }
                }
            }
        }

        // 4. Native iRacing CarLeftRight Bayesian likelihood on overlapping cars (ALL 6 states!)
        let overlap_ids: Vec<u8> = visible_ids
            .iter()
            .copied()
            .filter(|cid| self.tracks[cid].lon.dy.abs() <= (CAR_LENGTH_M + 0.5))
            .collect();

        let mut clr_assigned: HashMap<u8, i8> = HashMap::new();
        if telem.car_left_right == CLR_CAR_LEFT && overlap_ids.len() == 1 {
            clr_assigned.insert(overlap_ids[0], -1);
        } else if telem.car_left_right == CLR_CAR_RIGHT && overlap_ids.len() == 1 {
            clr_assigned.insert(overlap_ids[0], 1);
        } else if telem.car_left_right == CLR_TWO_LEFT && !overlap_ids.is_empty() {
            for &cid in &overlap_ids {
                clr_assigned.insert(cid, -1);
            }
        } else if telem.car_left_right == CLR_TWO_RIGHT && !overlap_ids.is_empty() {
            for &cid in &overlap_ids {
                clr_assigned.insert(cid, 1);
            }
        } else if telem.car_left_right == CLR_LEFT_RIGHT && overlap_ids.len() >= 2 {
            let mut sorted = overlap_ids.clone();
            sorted.sort_by(|a, b| {
                let pa = self.tracks[a].mu[MODE_R] - self.tracks[a].mu[MODE_L];
                let pb = self.tracks[b].mu[MODE_R] - self.tracks[b].mu[MODE_L];
                pa.total_cmp(&pb).then_with(|| a.cmp(b))
            });
            clr_assigned.insert(sorted[0], -1);
            clr_assigned.insert(sorted[sorted.len() - 1], 1);
        } else if telem.car_left_right != CLR_CLEAR {
            // Multiple cars in overlap zone with single-side CarLeftRight: favor the closest car's side
            if let Some(&nearest) = overlap_ids
                .iter()
                .min_by(|a, b| self.tracks[a].lon.dy.abs().total_cmp(&self.tracks[b].lon.dy.abs()))
            {
                if telem.car_left_right == CLR_CAR_LEFT {
                    clr_assigned.insert(nearest, -1);
                } else if telem.car_left_right == CLR_CAR_RIGHT {
                    clr_assigned.insert(nearest, 1);
                }
            }
        }

        for (&cid, &side) in &clr_assigned {
            if let Some(tr) = self.tracks.get_mut(&cid) {
                if side < 0 {
                    tr.apply_likelihood([0.98, 0.002, 0.004]);
                    tr.modes[MODE_L].p[0][0] = tr.modes[MODE_L].p[0][0].min(0.75);
                } else {
                    tr.apply_likelihood([0.004, 0.002, 0.98]);
                    tr.modes[MODE_R].p[0][0] = tr.modes[MODE_R].p[0][0].min(0.75);
                }
            }
        }

        // 5. Synthesize smooth IMM display positions + honest mixture uncertainties
        let mut sigmas: HashMap<u8, f64> = HashMap::with_capacity(visible_ids.len());
        for &cid in &visible_ids {
            if let Some(tr) = self.tracks.get_mut(&cid) {
                let clr_s = clr_assigned.get(&cid).copied();
                let (_, _, sig) = tr.synthesize_output(is_formation_phase, clr_s);
                sigmas.insert(cid, sig);
            }
        }

        // 6. Racing pairwise opponent mutual-exclusion & smooth non-penetration
        if !is_grid_or_formation {
            self.apply_racing_pairwise_separation(&visible_ids);
        }

        visible_ids
            .iter()
            .filter_map(|cid| self.tracks.get(cid))
            .map(|tr| {
                let sigma_x = sigmas.get(&tr.car_idx).copied().unwrap_or_else(|| tr.mixture_moments().2);
                let confidence = (1.0 - (sigma_x - 0.25) / 2.2).clamp(0.1, 0.99);
                TrackedCarEstimate {
                    car_idx: tr.car_idx,
                    dx: tr.disp_dx,
                    dy: tr.lon.dy,
                    vx: tr.disp_vx,
                    vy: tr.lon.vy,
                    sigma_x,
                    confidence,
                    matched_peak_deg: tr.matched_peak_deg,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imm_recovers_from_wrong_initial_side_guess_via_audio_evidence() {
        // Start with a car wrongly guessed on the Right (`+2.45m`, mu_R = 0.75) during overlap
        let mut tr = ImmCarTrack::new_at(7, 2.45, -1.0, [0.24, 0.01, 0.75]);
        tr.committed_side = 1;

        // Consistent strong Left audio at -115° arrives for 25 ticks (~0.4s)
        for _ in 0..25 {
            tr.imm_predict(1.0 / 60.0, 0.0);
            tr.apply_likelihood([1.0, 1e-4, 1.0]);
            tr.update_audio_bearing(
                (-115.0_f64).to_radians(),
                0.0,
                -0.40,
                1.15,
                12.0,
                0.85,
                1.0,
                1.0,
                false,
            );
            tr.synthesize_output(false, None);
        }

        assert!(
            tr.mu[MODE_L] > 0.95,
            "IMM must recover from a wrong guess via consistent audio, got mu={:?}",
            tr.mu
        );
        assert!(tr.disp_dx < -1.5, "Expected car to move to left side, got dx={:.2}", tr.disp_dx);
    }

    #[test]
    fn imm_ignores_brief_opposite_side_noise_spike_when_confirmed() {
        // Confirmed Left car (`mu_L = 0.999`) during side-by-side overlap
        let mut tr = ImmCarTrack::new_at(5, -2.55, -0.5, [0.999, 0.0, 0.001]);
        tr.committed_side = -1;

        // 2 ticks of stray opposite-side (+105°) noise spike
        for _ in 0..2 {
            tr.imm_predict(1.0 / 60.0, 0.0);
            tr.apply_likelihood([1.0, 1e-4, 1.0]);
            tr.update_audio_bearing(
                (105.0_f64).to_radians(),
                0.0,
                -0.40,
                1.15,
                5.0,
                0.65,
                1.0,
                1.0,
                false,
            );
            tr.synthesize_output(false, None);
        }

        assert_eq!(tr.committed_side, -1, "Brief 2-tick noise must NOT flip confirmed side!");
        assert!(tr.disp_dx < -2.0, "Confirmed Left car must stay on left, got dx={:.2}", tr.disp_dx);
    }

    #[test]
    fn imm_reports_honest_bimodal_sigma_when_side_is_ambiguous() {
        // Unconfirmed 50/50 side-by-side car
        let mut tr = ImmCarTrack::new_at(3, -2.16, 0.0, [0.52, 0.02, 0.46]);
        let (dx, _, sigma) = tr.synthesize_output(false, None);
        assert!(dx.abs() >= EGO_MIN_DX - 0.01, "Must not place 50/50 car inside Ego hull, dx={:.2}", dx);
        assert!(sigma > 1.8, "Bimodal ambiguity must report high sigma_x (>1.8m), got {:.2}", sigma);
    }
}
