//! Lock-free 2.0 stereo real-time audio bridge output using `cpal` + `ringbuf`.
//!
//! Includes lightweight linear resampling so 48kHz radar/bridge frames play cleanly on
//! 44.1kHz, 48kHz, or 96kHz physical headphones/DACs with gentle clock-drift protection.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use isonic_core::SAMPLE_RATE;
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapProd, HeapRb};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AudioBridgeError {
    #[error("No physical audio output device found")]
    NoOutputDevice,
    #[error("Requested output device '{0}' not found")]
    DeviceNotFound(String),
    #[error("Unsupported audio sample format: {0:?}")]
    UnsupportedSampleFormat(SampleFormat),
    #[error("CPAL stream build error: {0}")]
    BuildStream(#[from] cpal::BuildStreamError),
    #[error("CPAL stream play error: {0}")]
    PlayStream(#[from] cpal::PlayStreamError),
    #[error("CPAL default config error: {0}")]
    DefaultConfig(#[from] cpal::DefaultStreamConfigError),
}

pub struct StereoBridgePlayer {
    _stream: Stream,
    producer: HeapProd<f32>,
    device_name: String,
    device_sample_rate: u32,
    resample_phase: f64,
    last_frame: [f32; 2],
}

impl StereoBridgePlayer {
    /// Start a real-time 2.0 stereo output stream on the chosen (or default) physical device.
    pub fn start(preferred_device: Option<&str>) -> Result<Self, AudioBridgeError> {
        let host = cpal::default_host();
        let device = if let Some(target) = preferred_device {
            host.output_devices()
                .ok()
                .and_then(|mut devs| devs.find(|d| d.name().ok().as_deref() == Some(target)))
                .ok_or_else(|| AudioBridgeError::DeviceNotFound(target.to_string()))?
        } else {
            host.default_output_device()
                .ok_or(AudioBridgeError::NoOutputDevice)?
        };

        let device_name = device.name().unwrap_or_else(|_| "Default Output".to_string());
        let default_cfg = device.default_output_config()?;
        let device_sample_rate = default_cfg.sample_rate().0;
        let out_channels = default_cfg.channels() as usize;
        let sample_format = default_cfg.sample_format();
        let stream_cfg: StreamConfig = default_cfg.into();

        // ~180ms stereo interleaved lock-free ring buffer
        let rb_cap = (device_sample_rate as usize) * 2 / 5;
        let rb = HeapRb::<f32>::new(rb_cap.max(4096));
        let (producer, mut consumer) = rb.split();

        let err_fn = |err| log::error!("Audio bridge output stream error: {err}");

        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                &stream_cfg,
                move |data: &mut [f32], _| {
                    fill_interleaved_f32(data, out_channels, &mut consumer);
                },
                err_fn,
                None,
            )?,
            SampleFormat::I16 => device.build_output_stream(
                &stream_cfg,
                move |data: &mut [i16], _| {
                    for frame in data.chunks_mut(out_channels) {
                        let l = consumer.try_pop().unwrap_or(0.0);
                        let r = consumer.try_pop().unwrap_or(0.0);
                        let l16 = (l.clamp(-1.0, 1.0) * 32767.0) as i16;
                        let r16 = (r.clamp(-1.0, 1.0) * 32767.0) as i16;
                        if out_channels >= 2 {
                            frame[0] = l16;
                            frame[1] = r16;
                            for s in &mut frame[2..] {
                                *s = 0;
                            }
                        } else if out_channels == 1 {
                            frame[0] = ((l16 as i32 + r16 as i32) / 2) as i16;
                        }
                    }
                },
                err_fn,
                None,
            )?,
            other => return Err(AudioBridgeError::UnsupportedSampleFormat(other)),
        };

        stream.play()?;
        log::info!(
            "Started 7.1->2.0 audio bridge output on '{}' ({} Hz, {} ch)",
            device_name,
            device_sample_rate,
            out_channels
        );

        Ok(Self {
            _stream: stream,
            producer,
            device_name,
            device_sample_rate,
            resample_phase: 0.0,
            last_frame: [0.0, 0.0],
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Push 48kHz stereo frames into the physical output ring buffer with automatic rate & drift adaptation.
    pub fn push_stereo_48k(&mut self, frames: &[[f32; 2]]) {
        if frames.is_empty() {
            return;
        }
        // Soft clock-drift regulation: keep buffer occupancy near ~35ms (approx 3400 f32 samples @ 48k)
        let target_samples = (self.device_sample_rate as f64) * 2.0 * 0.035;
        let occ = self.producer.occupied_len() as f64;
        let drift_corr = ((occ - target_samples) / (target_samples * 8.0)).clamp(-0.004, 0.004);

        let base_step = (SAMPLE_RATE as f64) / (self.device_sample_rate as f64);
        let step = (base_step * (1.0 + drift_corr)).max(0.1);

        let n = frames.len() as f64;
        while self.resample_phase < n {
            let idx = self.resample_phase.floor() as isize;
            let frac = (self.resample_phase - (idx as f64)) as f32;
            let f0 = if idx < 0 {
                self.last_frame
            } else {
                frames[idx as usize]
            };
            let f1 = if (idx + 1) as usize >= frames.len() {
                frames[frames.len() - 1]
            } else {
                frames[(idx + 1) as usize]
            };

            let l = f0[0] + (f1[0] - f0[0]) * frac;
            let r = f0[1] + (f1[1] - f0[1]) * frac;

            // Drop gracefully if consumer is completely full (never block the 60Hz engine!)
            if self.producer.vacant_len() >= 2 {
                let _ = self.producer.try_push(l);
                let _ = self.producer.try_push(r);
            }
            self.resample_phase += step;
        }
        self.resample_phase -= n;
        self.last_frame = frames[frames.len() - 1];
    }
}

fn fill_interleaved_f32<C: Consumer<Item = f32>>(
    data: &mut [f32],
    out_channels: usize,
    consumer: &mut C,
) {
    for frame in data.chunks_mut(out_channels) {
        let l = consumer.try_pop().unwrap_or(0.0);
        let r = consumer.try_pop().unwrap_or(0.0);
        if out_channels >= 2 {
            frame[0] = l;
            frame[1] = r;
            for s in &mut frame[2..] {
                *s = 0.0;
            }
        } else if out_channels == 1 {
            frame[0] = 0.5 * (l + r);
        }
    }
}
