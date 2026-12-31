//! Comprehensive forensic analyzer for real recorded iRacing Replay bundles.
//!
//! Usage:
//!   cargo run --release -p isonic-core --example analyze_replay -- recordings/session_xxx [--window 245-268 ...]
//!
//! The last line printed is `METRICS {json}` with fixed regression metrics (see `scripts/replay_regress.py`).

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;

use isonic_core::dsp::SpatialAudioProcessor;
use isonic_core::math::jacobi_eigen_symmetric;
use isonic_core::providers::replay::ReplayProvider;
use isonic_core::providers::DataProvider;
use isonic_core::tracker::SonicRadarTracker;
use isonic_core::types::{
    SimRunState, CLR_CAR_LEFT, CLR_CAR_RIGHT, CLR_CLEAR, CLR_LEFT_RIGHT, NUM_CHANNELS_71,
};
use isonic_core::vbap::{CHANNEL_NAMES, DIR_INDICES};

fn signed_dy(opp_pct: f64, ego_pct: f64, track_len: f64) -> f64 {
    ((opp_pct - ego_pct + 0.5).rem_euclid(1.0) - 0.5) * track_len.max(200.0)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn main() {
    let arg = env::args()
        .nth(1)
        .expect("Usage: analyze_replay <bundle_dir>");
    let dir = PathBuf::from(&arg);
    // Optional `--window START-END` (seconds) timeline dumps, repeatable
    let argv: Vec<String> = env::args().collect();
    let mut windows: Vec<(f64, f64)> = Vec::new();
    let mut ai = 2;
    while ai + 1 < argv.len() {
        if argv[ai] == "--window" {
            if let Some((a, b)) = argv[ai + 1].split_once('-') {
                if let (Ok(a), Ok(b)) = (a.parse::<f64>(), b.parse::<f64>()) {
                    windows.push((a, b));
                }
            }
            ai += 2;
        } else {
            ai += 1;
        }
    }

    println!("========================================================================");
    println!("  Forensic Analysis of Real iRacing Bundle: {}", dir.display());
    println!("========================================================================");

    // Load raw frames by reading telemetry.jsonl line count first
    let telem_path = dir.join("telemetry.jsonl");
    let wav_path = dir.join("audio_71.wav");
    let n_lines = std::fs::read_to_string(&telem_path)
        .expect("read telemetry.jsonl")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();

    let mut replay = ReplayProvider::load(&telem_path, &wav_path).expect("load replay");
    let mut dsp = SpatialAudioProcessor::default();
    let mut tracker = SonicRadarTracker::new(24.0);

    let mut active_ticks = 0usize;
    let mut menu_ticks = 0usize;
    let mut disc_ticks = 0usize;
    let mut solo_28m_ticks = 0usize;
    let mut calibrated_tick: Option<usize> = None;

    let mut clr_counts = [0usize; 7];
    let mut shock_vals = Vec::new();
    let mut speed_vals = Vec::new();
    let mut opp_rpm_nonzero = 0usize;
    let mut opp_total = 0usize;

    let mut ch_sq_active = [0.0_f64; NUM_CHANNELS_71];
    let mut ch_samples_active = 0u64;

    // Channel RMS breakdown by CarLeftRight when on-track & moving (>15 m/s)
    let mut clr_ch_sq = [[0.0_f64; NUM_CHANNELS_71]; 5];
    let mut clr_ch_n = [0u64; 5];

    // Solo covariance matrix (7x7) on real driving data (no opponent within 28m, speed > 20 m/s)
    let mut solo_cov = [[0.0_f64; 7]; 7];
    let mut solo_cov_n = 0u64;

    // Current DSP/EKF evaluation on CarLeftRight == 2 (Left) & 3 (Right)
    let mut eval_left_total = 0usize;
    let mut eval_left_correct = 0usize;
    let mut eval_left_audio_peak_left = 0usize;
    let mut eval_left_has_peak = 0usize;

    let mut eval_right_total = 0usize;
    let mut eval_right_correct = 0usize;
    let mut eval_right_audio_peak_right = 0usize;
    let mut eval_right_has_peak = 0usize;

    let mut trust_vals = Vec::new();
    let mut snr_solo = Vec::new();
    let mut snr_battle = Vec::new();

    // Drift, side-flip, & ghost forensics (strictly consecutive ticks so re-entries don't fake teleports!)
    let mut prev_dx: HashMap<u8, (usize, f64)> = HashMap::new();
    let mut prev_side: HashMap<u8, (usize, i8)> = HashMap::new();
    let mut side_flips_race = 0usize;
    let mut side_flips_pace = 0usize;
    let mut lat_speeds_race: Vec<f64> = Vec::new();
    // Single-tick lateral jumps > 0.25m (15 m/s) across ALL session states
    let mut jump_ticks = 0usize;
    let mut max_jump_m = 0.0_f64;
    let mut far_wide_ticks = 0usize;
    let mut far_total_ticks = 0usize;
    let mut solo_peak_ticks = 0usize;
    let mut solo_total_ticks = 0usize;
    let mut ego_overlap_ticks = 0usize;
    let mut car_overlap_ticks = 0usize;
    let mut timeline_samples: Vec<String> = Vec::new();

    // Track distinct battle episodes
    let mut prev_clr = CLR_CLEAR;
    let mut episodes = Vec::new();
    let mut ep_start = 0usize;

    for i in 0..n_lines {
        let pt = replay.next_tick();
        let tf = &pt.telemetry;
        let state = tf.sim_run_state();
        match state {
            SimRunState::ActiveDriving => active_ticks += 1,
            SimRunState::InMenuOrGarage => menu_ticks += 1,
            SimRunState::Disconnected => disc_ticks += 1,
        }

        if state != SimRunState::ActiveDriving {
            if prev_clr >= 2 {
                episodes.push((ep_start, i, prev_clr));
                prev_clr = CLR_CLEAR;
            }
            continue;
        }

        let clr = tf.car_left_right.clamp(0, 6) as usize;
        clr_counts[clr] += 1;
        shock_vals.push(tf.lf_shock_vel.abs().max(tf.rf_shock_vel.abs()));
        speed_vals.push(tf.ego_speed_mps);

        if tf.car_left_right != prev_clr {
            if prev_clr >= 2 {
                episodes.push((ep_start, i, prev_clr));
            }
            if tf.car_left_right >= 2 {
                ep_start = i;
            }
            prev_clr = tf.car_left_right;
        }

        let mut min_opp_dy = 9999.0_f64;
        for o in &tf.opponents {
            opp_total += 1;
            if o.rpm > 100.0 {
                opp_rpm_nonzero += 1;
            }
            let dy = signed_dy(o.lap_dist_pct, tf.ego_lap_dist_pct, tf.track_length_m).abs();
            min_opp_dy = min_opp_dy.min(dy);
        }

        let is_solo = min_opp_dy >= 28.0 && tf.car_left_right == CLR_CLEAR && tf.ego_speed_mps > 20.0;
        if is_solo {
            solo_28m_ticks += 1;
        }

        // Accumulate raw 7.1 energy
        for frame in &pt.audio_71 {
            for c in 0..NUM_CHANNELS_71 {
                let v = frame[c] as f64;
                ch_sq_active[c] += v * v;
            }
            ch_samples_active += 1;
            if tf.ego_speed_mps > 15.0 && clr <= 4 {
                for c in 0..NUM_CHANNELS_71 {
                    let v = frame[c] as f64;
                    clr_ch_sq[clr][c] += v * v;
                }
                clr_ch_n[clr] += 1;
            }
            if is_solo {
                let mut d7 = [0.0_f64; 7];
                for (d, &ch) in DIR_INDICES.iter().enumerate() {
                    d7[d] = frame[ch] as f64;
                }
                for a in 0..7 {
                    for b in a..7 {
                        solo_cov[a][b] += d7[a] * d7[b];
                    }
                }
                solo_cov_n += 1;
            }
        }

        // Run current DSP + EKF
        let feat = dsp.process_frame(&pt.audio_71, tf);
        let cars = tracker.step(tf, &feat);
        let is_race = tf.session_state == 4;

        let close_cars: Vec<_> = cars.iter().filter(|c| c.dy.abs() <= 16.0).collect();
        if close_cars.is_empty() && tf.ego_speed_mps > 15.0 {
            solo_total_ticks += 1;
            if !feat.peaks_deg.is_empty() {
                solo_peak_ticks += 1;
            }
        }
        for (idx_a, c) in close_cars.iter().enumerate() {
            if c.dy.abs() < 4.5 && c.dx.abs() < 1.95 {
                ego_overlap_ticks += 1;
                if env::var("ISR_DUMP_OVERLAP").is_ok() {
                    eprintln!(
                        "OVL t={:.2}s ss={} clr={} car={} dy={:+.2} dx={:+.2} sig={:.2}",
                        i as f64 / 60.0, tf.session_state, tf.car_left_right, c.car_idx, c.dy, c.dx, c.sigma_x
                    );
                }
            }
            for c2 in close_cars.iter().skip(idx_a + 1) {
                if (c.dy - c2.dy).abs() < 4.5 && (c.dx - c2.dx).abs() < 1.95 {
                    car_overlap_ticks += 1;
                    if env::var("ISR_DUMP_CAR_OVERLAP").is_ok() {
                        eprintln!(
                            "COVL t={:.2}s ss={} #{}({:+.2},{:+.2}) vs #{}({:+.2},{:+.2})",
                            i as f64 / 60.0, tf.session_state, c.car_idx, c.dy, c.dx, c2.car_idx, c2.dy, c2.dx
                        );
                    }
                }
            }
            if let Some(&(ptick, pdx)) = prev_dx.get(&c.car_idx) {
                if i == ptick + 1 {
                    let step = (c.dx - pdx).abs();
                    if is_race {
                        lat_speeds_race.push(step * 60.0);
                    }
                    max_jump_m = max_jump_m.max(step);
                    if step > 0.25 {
                        jump_ticks += 1;
                        if env::var("ISR_DUMP_JUMPS").is_ok() {
                            eprintln!(
                                "JUMP t={:.2}s ss={} clr={} car={} dy={:+.2} dx {:+.2}->{:+.2} sig={:.2} spd={:.1}",
                                i as f64 / 60.0, tf.session_state, tf.car_left_right, c.car_idx, c.dy, pdx, c.dx, c.sigma_x, tf.ego_speed_mps
                            );
                        }
                    }
                }
            }
            prev_dx.insert(c.car_idx, (i, c.dx));
            let side: i8 = if c.dx < -1.0 {
                -1
            } else if c.dx > 1.0 {
                1
            } else {
                0
            };
            if side != 0 {
                if let Some(&(ptick, ps)) = prev_side.get(&c.car_idx) {
                    if ps != 0 && ps != side && i <= ptick + 180 {
                        if is_race {
                            side_flips_race += 1;
                        } else {
                            side_flips_pace += 1;
                        }
                    }
                }
                prev_side.insert(c.car_idx, (i, side));
            }
            if is_race && c.dy.abs() > 6.0 {
                far_total_ticks += 1;
                if c.dx.abs() > 2.8 {
                    far_wide_ticks += 1;
                }
            }
        }

        // Optional `--window` timeline dumps every 0.5s
        if !windows.is_empty() && i % 30 == 0 && !close_cars.is_empty() {
            let t = i as f64 / 60.0;
            if windows.iter().any(|&(a, b)| (a..=b).contains(&t)) {
                let pks: Vec<String> = feat
                    .peaks_deg
                    .iter()
                    .zip(feat.peaks_snr.iter())
                    .map(|(d, s)| format!("{:+.0}°({:.1})", d, s))
                    .collect();
                let cs: Vec<String> = close_cars
                    .iter()
                    .map(|c| {
                        format!(
                            "#{}(dy={:+.1},dx={:+.2},sig={:.2})",
                            c.car_idx, c.dy, c.dx, c.sigma_x
                        )
                    })
                    .collect();
                timeline_samples.push(format!(
                    "  t={:5.1}s CLR={} pks=[{}] | {}",
                    t,
                    tf.car_left_right,
                    pks.join(","),
                    cs.join("  ")
                ));
            }
        }

        if feat.calibrated && calibrated_tick.is_none() {
            calibrated_tick = Some(i);
        }
        trust_vals.push(feat.acoustic_trust);
        if feat.calibrated {
            if is_solo {
                snr_solo.push(feat.excess_snr);
            } else if tf.car_left_right >= 2 {
                snr_battle.push(feat.excess_snr);
            }
        }

        // Evaluate side accuracy when CarLeftRight == 2 or 3
        if tf.car_left_right == CLR_CAR_LEFT {
            eval_left_total += 1;
            if let Some(near) = cars.iter().min_by(|a, b| a.dy.abs().total_cmp(&b.dy.abs())) {
                if near.dx < -0.5 {
                    eval_left_correct += 1;
                }
            }
            if let Some(&pk) = feat.peaks_deg.first() {
                eval_left_has_peak += 1;
                if pk < 0.0 {
                    eval_left_audio_peak_left += 1;
                }
            }
        } else if tf.car_left_right == CLR_CAR_RIGHT {
            eval_right_total += 1;
            if let Some(near) = cars.iter().min_by(|a, b| a.dy.abs().total_cmp(&b.dy.abs())) {
                if near.dx > 0.5 {
                    eval_right_correct += 1;
                }
            }
            if let Some(&pk) = feat.peaks_deg.first() {
                eval_right_has_peak += 1;
                if pk > 0.0 {
                    eval_right_audio_peak_right += 1;
                }
            }
        }
    }

    shock_vals.sort_by(|a, b| a.total_cmp(b));
    speed_vals.sort_by(|a, b| a.total_cmp(b));
    trust_vals.sort_by(|a, b| a.total_cmp(b));
    snr_solo.sort_by(|a, b| a.total_cmp(b));
    snr_battle.sort_by(|a, b| a.total_cmp(b));

    println!("Total ticks: {n_lines} ({:.1}s)", n_lines as f64 / 60.0);
    println!("States     : ActiveDriving={active_ticks} ({:.1}s) | Menu/Garage={menu_ticks} | Disconnected={disc_ticks}", active_ticks as f64 / 60.0);
    println!("Solo >28m  : {solo_28m_ticks} ticks ({:.1}s) | Calibrated at tick: {:?}", solo_28m_ticks as f64 / 60.0, calibrated_tick);
    println!("CarLeftRight: Clear={} | Left={} | Right={} | 3-Wide={} | 2L={} | 2R={}",
        clr_counts[1], clr_counts[2], clr_counts[3], clr_counts[4], clr_counts[5], clr_counts[6]);
    println!("Battle Episodes (CLR>=2): {} episodes", episodes.len());
    println!("Opp CarIdxRPM nonzero: {opp_rpm_nonzero}/{opp_total}");
    println!("Ego Speed (m/s): P10={:.1} P50={:.1} P90={:.1} Max={:.1}",
        percentile(&speed_vals, 0.1), percentile(&speed_vals, 0.5), percentile(&speed_vals, 0.9), percentile(&speed_vals, 1.0));
    println!("ShockVel |abs| : P10={:.3} P50={:.3} P90={:.3} P99={:.3} Max={:.3}",
        percentile(&shock_vals, 0.1), percentile(&shock_vals, 0.5), percentile(&shock_vals, 0.9), percentile(&shock_vals, 0.99), percentile(&shock_vals, 1.0));
    println!("Acoustic Trust : P10={:.2} P50={:.2} P90={:.2}",
        percentile(&trust_vals, 0.1), percentile(&trust_vals, 0.5), percentile(&trust_vals, 0.9));

    println!("\n--- 7.1 Channel RMS (All Active Driving) ---");
    for c in 0..NUM_CHANNELS_71 {
        let rms = (ch_sq_active[c] / (ch_samples_active.max(1) as f64)).sqrt();
        println!("  ch[{c}] {:>3}: RMS = {:.5} ({:+.1} dBFS)", CHANNEL_NAMES[c], rms, 20.0 * (rms + 1e-9).log10());
    }

    println!("\n--- 7.1 Channel RMS Comparison: Clear vs CarLeft vs CarRight (Speed > 15 m/s) ---");
    for (clr_idx, label) in [(CLR_CLEAR as usize, "CLEAR"), (CLR_CAR_LEFT as usize, "CAR_LEFT"), (CLR_CAR_RIGHT as usize, "CAR_RIGHT"), (CLR_LEFT_RIGHT as usize, "3-WIDE")] {
        let n = clr_ch_n[clr_idx];
        if n == 0 {
            continue;
        }
        print!("  {label:<10} (n={:>7}): ", n / 800);
        for c in 0..NUM_CHANNELS_71 {
            let rms = (clr_ch_sq[clr_idx][c] / (n as f64)).sqrt();
            print!("{}:{:.4} ", CHANNEL_NAMES[c], rms);
        }
        let fl = (clr_ch_sq[clr_idx][0] / n as f64).sqrt();
        let fr = (clr_ch_sq[clr_idx][1] / n as f64).sqrt();
        let sl = (clr_ch_sq[clr_idx][6] / n as f64).sqrt();
        let sr = (clr_ch_sq[clr_idx][7] / n as f64).sqrt();
        let bl = (clr_ch_sq[clr_idx][4] / n as f64).sqrt();
        let br = (clr_ch_sq[clr_idx][5] / n as f64).sqrt();
        println!(
            "| dB(L-R): F={:+.2} S={:+.2} B={:+.2}",
            20.0 * ((fl + 1e-9) / (fr + 1e-9)).log10(),
            20.0 * ((sl + 1e-9) / (sr + 1e-9)).log10(),
            20.0 * ((bl + 1e-9) / (br + 1e-9)).log10(),
        );
    }

    if solo_cov_n > 0 {
        for a in 0..7 {
            for b in a..7 {
                solo_cov[a][b] /= solo_cov_n as f64;
                solo_cov[b][a] = solo_cov[a][b];
            }
        }
        let (eigvals, eigvecs) = jacobi_eigen_symmetric::<7>(&solo_cov);
        let total_e: f64 = eigvals.iter().sum::<f64>().max(1e-12);
        println!("\n--- Solo Driving 7x7 Spatial Covariance Eigenvalue Spectrum ---");
        for k in (0..7).rev() {
            println!("  eig[{k}] = {:.6} ({:5.1}% variance)", eigvals[k], 100.0 * eigvals[k] / total_e);
        }
        print!("  Dominant ego vec (FL,FR,FC,BL,BR,SL,SR): ");
        for r in 0..7 {
            print!("{:+.3} ", eigvecs[r][6]);
        }
        println!();
    }

    println!("\n--- Current DSP+EKF Performance on Real CarLeftRight Events ---");
    println!("  Excess SNR (Solo)  : P50={:.2} P90={:.2} Max={:.2}",
        percentile(&snr_solo, 0.5), percentile(&snr_solo, 0.9), percentile(&snr_solo, 1.0));
    println!("  Excess SNR (Battle): P50={:.2} P90={:.2} Max={:.2}",
        percentile(&snr_battle, 0.5), percentile(&snr_battle, 0.9), percentile(&snr_battle, 1.0));
    println!(
        "  CAR_LEFT  : total={eval_left_total}, EKF dx<-0.5: {eval_left_correct} ({:.1}%), Audio Peak present: {eval_left_has_peak}, Peak<0° (Left): {eval_left_audio_peak_left} ({:.1}%)",
        100.0 * eval_left_correct as f64 / eval_left_total.max(1) as f64,
        100.0 * eval_left_audio_peak_left as f64 / eval_left_has_peak.max(1) as f64,
    );
    println!(
        "  CAR_RIGHT : total={eval_right_total}, EKF dx>+0.5: {eval_right_correct} ({:.1}%), Audio Peak present: {eval_right_has_peak}, Peak>0° (Right): {eval_right_audio_peak_right} ({:.1}%)",
        100.0 * eval_right_correct as f64 / eval_right_total.max(1) as f64,
        100.0 * eval_right_audio_peak_right as f64 / eval_right_has_peak.max(1) as f64,
    );

    lat_speeds_race.sort_by(|a, b| a.total_cmp(b));
    println!("\n--- Drift, Ghost & Stability Forensics ---");
    println!(
        "  Solo False Audio Peaks : {}/{} ({:.1}%)",
        solo_peak_ticks,
        solo_total_ticks,
        100.0 * solo_peak_ticks as f64 / solo_total_ticks.max(1) as f64
    );
    println!("  Left<->Right Flips(>1m): race={side_flips_race}, pace={side_flips_pace}");
    println!(
        "  Racing |ddx/dt| (m/s)  : P50={:.2} P90={:.2} P99={:.2} Max={:.2}",
        percentile(&lat_speeds_race, 0.5),
        percentile(&lat_speeds_race, 0.9),
        percentile(&lat_speeds_race, 0.99),
        percentile(&lat_speeds_race, 1.0)
    );
    println!(
        "  Far-car(|dy|>6m) >2.8m : {}/{} ({:.1}%)",
        far_wide_ticks,
        far_total_ticks,
        100.0 * far_wide_ticks as f64 / far_total_ticks.max(1) as f64
    );
    println!("  Overlap ticks          : Ego={ego_overlap_ticks} | Car-Car={car_overlap_ticks}");

    if !timeline_samples.is_empty() {
        println!("\n--- Timeline Windows ---");
        for line in &timeline_samples {
            println!("{line}");
        }
    }

    println!(
        "  Lateral jumps >0.25m/tick: {jump_ticks} (max {max_jump_m:.2} m)"
    );

    println!("  Learned CFAR ratios    : {:?}", dsp.cfar_ratios());

    // Fixed regression metrics (consumed by scripts/replay_regress.py)
    let pct = |a: usize, b: usize| if b == 0 { -1.0 } else { 100.0 * a as f64 / b as f64 };
    println!(
        "METRICS {{\"left_ticks\":{},\"left_ekf_pct\":{:.2},\"right_ticks\":{},\"right_ekf_pct\":{:.2},\"solo_fa_pct\":{:.2},\"flips_race\":{},\"flips_pace\":{},\"lat_p99_mps\":{:.3},\"jump_ticks\":{},\"max_jump_m\":{:.3},\"far_wide_pct\":{:.2},\"ego_overlap\":{},\"car_overlap\":{}}}",
        eval_left_total,
        pct(eval_left_correct, eval_left_total),
        eval_right_total,
        pct(eval_right_correct, eval_right_total),
        pct(solo_peak_ticks, solo_total_ticks),
        side_flips_race,
        side_flips_pace,
        percentile(&lat_speeds_race, 0.99),
        jump_ticks,
        max_jump_m,
        pct(far_wide_ticks, far_total_ticks),
        ego_overlap_ticks,
        car_overlap_ticks,
    );
}
