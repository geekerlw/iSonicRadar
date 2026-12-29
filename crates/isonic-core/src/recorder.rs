//! Synchronized Replay Bundle Recorder: writes `telemetry.jsonl` + 8-ch 48kHz float32 `audio_71.wav`
//! + `meta.json` into a self-contained folder so real Windows iRacing sessions can be replayed
//! identically on macOS for DSP/EKF tuning.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::types::{TelemetryFrame, NUM_CHANNELS_71, SAMPLE_RATE, TELEMETRY_HZ};

#[derive(Debug, Error)]
pub enum RecorderError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("WAV write error: {0}")]
    Wav(#[from] hound::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayBundleInfo {
    pub name: String,
    pub path: String,
    pub ticks: u64,
    pub duration_s: f64,
    pub sample_rate: u32,
    pub channels: u16,
}

pub struct BundleRecorder {
    dir: PathBuf,
    name: String,
    telem_writer: BufWriter<File>,
    wav_writer: hound::WavWriter<BufWriter<File>>,
    ticks_recorded: u64,
}

impl BundleRecorder {
    pub fn start(base_recordings_dir: &Path, session_name: &str) -> Result<Self, RecorderError> {
        let dir = base_recordings_dir.join(session_name);
        fs::create_dir_all(&dir)?;

        let telem_file = File::create(dir.join("telemetry.jsonl"))?;
        let telem_writer = BufWriter::new(telem_file);

        let wav_spec = hound::WavSpec {
            channels: NUM_CHANNELS_71 as u16,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let wav_writer = hound::WavWriter::create(dir.join("audio_71.wav"), wav_spec)?;

        Ok(Self {
            dir,
            name: session_name.to_string(),
            telem_writer,
            wav_writer,
            ticks_recorded: 0,
        })
    }

    pub fn write_tick(
        &mut self,
        telem: &TelemetryFrame,
        audio_71: &[[f32; NUM_CHANNELS_71]],
    ) -> Result<(), RecorderError> {
        serde_json::to_writer(&mut self.telem_writer, telem)?;
        self.telem_writer.write_all(b"\n")?;
        for frame in audio_71 {
            for &s in frame {
                self.wav_writer.write_sample(s)?;
            }
        }
        self.ticks_recorded += 1;
        Ok(())
    }

    pub fn ticks_recorded(&self) -> u64 {
        self.ticks_recorded
    }

    pub fn finish(mut self) -> Result<ReplayBundleInfo, RecorderError> {
        self.telem_writer.flush()?;
        self.wav_writer.finalize()?;

        let info = ReplayBundleInfo {
            name: self.name,
            path: self.dir.to_string_lossy().to_string(),
            ticks: self.ticks_recorded,
            duration_s: (self.ticks_recorded as f64) / (TELEMETRY_HZ as f64),
            sample_rate: SAMPLE_RATE,
            channels: NUM_CHANNELS_71 as u16,
        };
        let meta_json = serde_json::to_string_pretty(&info)?;
        fs::write(self.dir.join("meta.json"), meta_json)?;
        Ok(info)
    }
}

/// Scan a `recordings/` directory and return all valid Replay bundles (newest first).
pub fn list_replay_bundles(base_recordings_dir: &Path) -> Vec<ReplayBundleInfo> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(base_recordings_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        if !p.join("telemetry.jsonl").exists() || !p.join("audio_71.wav").exists() {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(p.join("meta.json")) {
            if let Ok(mut info) = serde_json::from_str::<ReplayBundleInfo>(&raw) {
                info.path = p.to_string_lossy().to_string();
                out.push(info);
                continue;
            }
        }
        // Fallback metadata if meta.json wasn't written
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("replay")
            .to_string();
        out.push(ReplayBundleInfo {
            name,
            path: p.to_string_lossy().to_string(),
            ticks: 0,
            duration_s: 0.0,
            sample_rate: SAMPLE_RATE,
            channels: NUM_CHANNELS_71 as u16,
        });
    }
    out.sort_by(|a, b| b.name.cmp(&a.name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::mock::MockProvider;
    use crate::providers::replay::ReplayProvider;
    use crate::providers::DataProvider;

    #[test]
    fn record_and_replay_bundle_roundtrip() {
        let tmp_base = std::env::temp_dir().join("isonic_radar_test_recordings");
        let _ = fs::remove_dir_all(&tmp_base);

        let mut mock = MockProvider::new(99);
        let mut rec = BundleRecorder::start(&tmp_base, "unit_test_bundle").unwrap();
        let mut first_audio = [0.0_f32; NUM_CHANNELS_71];
        for i in 0..120 {
            let tick = mock.next_tick();
            if i == 0 {
                first_audio = tick.audio_71[0];
            }
            rec.write_tick(&tick.telemetry, &tick.audio_71).unwrap();
        }
        let info = rec.finish().unwrap();
        assert_eq!(info.ticks, 120);
        assert!((info.duration_s - 2.0).abs() < 1e-6);

        let bundles = list_replay_bundles(&tmp_base);
        assert_eq!(bundles.len(), 1);

        let bundle_dir = PathBuf::from(&bundles[0].path);
        let mut replay =
            ReplayProvider::load(&bundle_dir.join("telemetry.jsonl"), &bundle_dir.join("audio_71.wav"))
                .unwrap();
        let rt0 = replay.next_tick();
        assert_eq!(rt0.telemetry.tick, 0);
        for c in 0..NUM_CHANNELS_71 {
            assert!((rt0.audio_71[0][c] - first_audio[c]).abs() < 1e-6);
        }

        let _ = fs::remove_dir_all(&tmp_base);
    }
}
