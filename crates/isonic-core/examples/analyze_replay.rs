//! Comprehensive forensic analyzer for real recorded iRacing Replay bundles.
//!
//! Usage:
//!   cargo run --release -p isonic-core --example analyze_replay -- recordings/session_xxx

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
}
