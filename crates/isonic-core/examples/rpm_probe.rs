//! Feasibility probe: does each opponent's engine pitch in the 7.1 capture follow its `CarIdxRPM`?
//!
//! If it does, the DSP can beamform per car at that car's own engine-order frequencies and the
//! peak-to-car association problem goes away.
//!
//! Usage:
//!   cargo run --release -p isonic-core --example rpm_probe -- recordings/session_xxx
//!
//! Method: pick windows (8192 samples, ~171ms) where exactly one opponent is within 15m, all others
//! are > 18m, both engines are steady (<5% RPM change), and the opponent RPM differs from Ego RPM by
//! > 8% (so its harmonics cannot coincide with Ego's). For engine orders 0.5..8 measure spectral
//! prominence = power at `order * rpm / 60` vs the mean at +-18/24 Hz neighbours, for:
//!   - the opponent RPM (the hypothesis),
//!   - Ego RPM (positive control: Ego's engine is always audible),
//!   - opponent RPM x 0.87 (negative control: an arbitrary frequency of similar magnitude).
//! Each value is the max over the 7 directional channels (same rule for all three columns).

use std::collections::VecDeque;
use std::env;
use std::f64::consts::PI;
use std::path::PathBuf;

use isonic_core::providers::replay::ReplayProvider;
use isonic_core::providers::DataProvider;
use isonic_core::types::{SimRunState, SAMPLE_RATE};
use isonic_core::vbap::DIR_INDICES;

const WIN: usize = 8192;
const ORDERS: [f64; 16] = [0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.5, 5.0, 5.5, 6.0, 6.5, 7.0, 7.5, 8.0];
/// Absolute neighbour offsets (Hz), outside the 8192-pt Hann main lobe (+-11.7 Hz) and between
/// half-order harmonics for typical racing RPM.
const NEIGHBOURS_HZ: [f64; 4] = [-24.0, -18.0, 18.0, 24.0];

fn signed_dy(opp_pct: f64, ego_pct: f64, track_len: f64) -> f64 {
    ((opp_pct - ego_pct + 0.5).rem_euclid(1.0) - 0.5) * track_len.max(200.0)
}

fn dft_power(x: &[f64], hann: &[f64], f_hz: f64) -> f64 {
    let w = 2.0 * PI * f_hz / SAMPLE_RATE as f64;
    let (mut re, mut im) = (0.0, 0.0);
    for (n, (&v, &h)) in x.iter().zip(hann).enumerate() {
        let a = w * n as f64;
        re += v * h * a.cos();
        im -= v * h * a.sin();
    }
    re * re + im * im
}

fn prominence_db(x: &[f64], hann: &[f64], f_hz: f64) -> Option<f64> {
    if !(80.0..=12_000.0).contains(&f_hz) {
        return None;
    }
    let p = dft_power(x, hann, f_hz);
    let nb: f64 = NEIGHBOURS_HZ
        .iter()
        .map(|d| dft_power(x, hann, f_hz + d))
        .sum::<f64>()
        / NEIGHBOURS_HZ.len() as f64;
    Some(10.0 * ((p + 1e-20) / (nb + 1e-20)).log10())
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

fn main() {
    let dir = PathBuf::from(env::args().nth(1).expect("Usage: rpm_probe <bundle_dir>"));
    let telem_path = dir.join("telemetry.jsonl");
    let n_lines = std::fs::read_to_string(&telem_path)
        .expect("read telemetry.jsonl")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();
    let mut replay = ReplayProvider::load(&telem_path, &dir.join("audio_71.wav")).expect("load replay");

    let hann: Vec<f64> = (0..WIN)
        .map(|n| 0.5 - 0.5 * (2.0 * PI * n as f64 / (WIN - 1) as f64).cos())
        .collect();
    let mut chans: Vec<VecDeque<f64>> = vec![VecDeque::with_capacity(WIN + 1024); DIR_INDICES.len()];
    // (tick, car_idx, opp_rpm, ego_rpm) history to check RPM steadiness across the window
    let mut rpm_hist: VecDeque<(f64, f64)> = VecDeque::new();
    let ticks_per_win = WIN / 800 + 1;
    // Optional overrides: RPM_PROBE_NEAR_M (default 15), RPM_PROBE_ISO_M (default 18)
    let env_f = |k: &str, d: f64| env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let near_m = env_f("RPM_PROBE_NEAR_M", 15.0);
    let iso_m = env_f("RPM_PROBE_ISO_M", 18.0);

    let mut prom_opp: Vec<Vec<f64>> = vec![Vec::new(); ORDERS.len()];
    let mut prom_ego: Vec<Vec<f64>> = vec![Vec::new(); ORDERS.len()];
    let mut prom_ctl: Vec<Vec<f64>> = vec![Vec::new(); ORDERS.len()];
    let mut windows = 0usize;
    let (mut rej_state, mut rej_crowd, mut rej_unsteady, mut rej_close_rpm) = (0usize, 0usize, 0usize, 0usize);
    let mut last_eval = 0usize;

    for i in 0..n_lines {
        let pt = replay.next_tick();
        let tf = &pt.telemetry;
        for fr in &pt.audio_71 {
            for (d, &c) in DIR_INDICES.iter().enumerate() {
                chans[d].push_back(fr[c] as f64);
            }
        }
        for ch in chans.iter_mut() {
            while ch.len() > WIN {
                ch.pop_front();
            }
        }
        if tf.sim_run_state() != SimRunState::ActiveDriving || tf.ego_speed_mps < 15.0 {
            rej_state += 1;
            rpm_hist.clear();
            continue;
        }

        let mut near = Vec::new();
        let mut crowded = false;
        for o in &tf.opponents {
            if o.track_surface <= 0 {
                continue;
            }
            let dy = signed_dy(o.lap_dist_pct, tf.ego_lap_dist_pct, tf.track_length_m).abs();
            if dy <= near_m {
                near.push(o);
            } else if dy <= iso_m {
                crowded = true;
            }
        }
        if near.len() != 1 || crowded {
            rej_crowd += 1;
            rpm_hist.clear();
            continue;
        }
        let opp = near[0];
        rpm_hist.push_back((opp.rpm, tf.ego_rpm));
        while rpm_hist.len() > ticks_per_win {
            rpm_hist.pop_front();
        }
        if rpm_hist.len() < ticks_per_win || chans[0].len() < WIN || i < last_eval + 15 {
            continue;
        }
        let steady = |sel: fn(&(f64, f64)) -> f64| {
            let lo = rpm_hist.iter().map(sel).fold(f64::MAX, f64::min);
            let hi = rpm_hist.iter().map(sel).fold(0.0, f64::max);
            lo > 1500.0 && (hi - lo) / lo < 0.05
        };
        if !steady(|r| r.0) || !steady(|r| r.1) {
            rej_unsteady += 1;
            continue;
        }
        if ((opp.rpm - tf.ego_rpm) / tf.ego_rpm).abs() < 0.08 {
            rej_close_rpm += 1;
            continue;
        }
        last_eval = i;
        windows += 1;

        let xs: Vec<Vec<f64>> = chans.iter().map(|c| c.iter().copied().collect()).collect();
        let f_opp = opp.rpm / 60.0;
        let f_ego = tf.ego_rpm / 60.0;
        // Max over the 7 directional channels, applied identically to hypothesis and controls
        let best = |f: f64| -> Option<f64> {
            xs.iter()
                .filter_map(|x| prominence_db(x, &hann, f))
                .fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.max(v))))
        };
        for (k, &m) in ORDERS.iter().enumerate() {
            if let Some(p) = best(m * f_opp) {
                prom_opp[k].push(p);
            }
            if let Some(p) = best(m * f_ego) {
                prom_ego[k].push(p);
            }
            if let Some(p) = best(m * f_opp * 0.87) {
                prom_ctl[k].push(p);
            }
        }
    }

    println!("bundle: {}", dir.display());
    println!("near <= {near_m} m, others > {iso_m} m, qualifying windows: {windows}");
    println!("rejected ticks: not-driving={rej_state} not-isolated={rej_crowd} unsteady-rpm={rej_unsteady} rpm-too-close-to-ego={rej_close_rpm}");
    println!("median prominence (dB) per engine order");
    println!("{:>6} {:>10} {:>10} {:>10}", "order", "opponent", "ego(+ctl)", "x0.87(-ctl)");
    for (k, &m) in ORDERS.iter().enumerate() {
        println!(
            "{:>6.1} {:>10.2} {:>10.2} {:>10.2}",
            m,
            median(&mut prom_opp[k]),
            median(&mut prom_ego[k]),
            median(&mut prom_ctl[k])
        );
    }
}
