//! Replay Provider: loads recorded Windows iRacing bundles (telemetry.jsonl + 8-ch 48kHz WAV)
//! for deterministic offline tuning and real-time audio-bridge playback on macOS.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use thiserror::Error;

use crate::providers::{DataProvider, ProviderTick};
use crate::types::{ProviderKind, TelemetryFrame, NUM_CHANNELS_71, SAMPLES_PER_TICK};

#[derive(Debug, Error)]
pub enum ReplayError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("WAV decode error: {0}")]
    Wav(#[from] hound::Error),
    #[error("Expected 8-channel 7.1 WAV, got {0} channels")]
    InvalidChannels(u16),
    #[error("Replay bundle contains no telemetry frames")]
    EmptyTelemetry,
}

pub struct ReplayProvider {
    telemetry: Vec<TelemetryFrame>,
    audio_71: Vec<[f32; NUM_CHANNELS_71]>,
    cursor: usize,
    bundle_name: String,
}

impl ReplayProvider {
    pub fn load(telemetry_jsonl: &Path, audio_wav: &Path) -> Result<Self, ReplayError> {
        let file = File::open(telemetry_jsonl)?;
        let reader = BufReader::new(file);
        let mut telemetry = Vec::new();
        for line in reader.lines() {
            let line = line?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let frame: TelemetryFrame = serde_json::from_str(trimmed)?;
            telemetry.push(frame);
        }
        if telemetry.is_empty() {
            return Err(ReplayError::EmptyTelemetry);
        }

        let mut wav = hound::WavReader::open(audio_wav)?;
        let spec = wav.spec();
        if spec.channels != NUM_CHANNELS_71 as u16 {
            return Err(ReplayError::InvalidChannels(spec.channels));
        }

        let mut flat: Vec<f32> = Vec::new();
        match spec.sample_format {
            hound::SampleFormat::Float => {
                for s in wav.samples::<f32>() {
                    flat.push(s?);
                }
            }
            hound::SampleFormat::Int => {
                let scale = 1.0 / ((1i64 << (spec.bits_per_sample - 1)) as f32);
                for s in wav.samples::<i32>() {
                    flat.push((s? as f32) * scale);
                }
            }
        }

        let n_frames = flat.len() / NUM_CHANNELS_71;
        let mut audio_71 = Vec::with_capacity(n_frames);
        for i in 0..n_frames {
            let base = i * NUM_CHANNELS_71;
            let mut row = [0.0_f32; NUM_CHANNELS_71];
            row.copy_from_slice(&flat[base..base + NUM_CHANNELS_71]);
            audio_71.push(row);
        }

        let bundle_name = telemetry_jsonl
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("recorded_replay")
            .to_string();

        Ok(Self {
            telemetry,
            audio_71,
            cursor: 0,
            bundle_name,
        })
    }
}

impl DataProvider for ReplayProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Replay
    }

    fn next_tick(&mut self) -> ProviderTick {
        let idx = self.cursor % self.telemetry.len();
        let telem = self.telemetry[idx].clone();
        let s0 = idx * SAMPLES_PER_TICK;
        let mut block = vec![[0.0_f32; NUM_CHANNELS_71]; SAMPLES_PER_TICK];
        if s0 < self.audio_71.len() {
            let copy_len = SAMPLES_PER_TICK.min(self.audio_71.len() - s0);
            block[..copy_len].copy_from_slice(&self.audio_71[s0..s0 + copy_len]);
        }
        self.cursor = (self.cursor + 1) % self.telemetry.len();

        ProviderTick {
            telemetry: telem,
            audio_71: block,
            scenario_label: format!("replay:{}", self.bundle_name),
            ground_truth: Vec::new(),
        }
    }
}
