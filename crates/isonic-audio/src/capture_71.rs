//! Cross-platform 8-channel 7.1 real-time audio capture stream (`cpal` + lock-free `ringbuf`).
//!
//! Captures from a 7.1 Virtual Audio Cable on Windows (e.g. VB-Audio Hi-Fi Cable / VoiceMeeter)
//! or multi-channel virtual device on macOS (e.g. BlackHole 16ch), resamples to 48kHz if needed,
//! and serves synchronized 800-sample `[f32; 8]` blocks to `WindowsLiveProvider`.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use isonic_core::{NUM_CHANNELS_71, SAMPLE_RATE};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapRb};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Capture71Error {
    #[error("No audio capture device found")]
    NoInputDevice,
    #[error("Requested 7.1 capture device '{0}' not found")]
    DeviceNotFound(String),
    #[error("Unsupported capture sample format: {0:?}")]
    UnsupportedSampleFormat(SampleFormat),
    #[error("CPAL build input stream error: {0}")]
    BuildStream(#[from] cpal::BuildStreamError),
    #[error("CPAL play input stream error: {0}")]
    PlayStream(#[from] cpal::PlayStreamError),
    #[error("CPAL default input config error: {0}")]
    DefaultConfig(#[from] cpal::DefaultStreamConfigError),
}

/// Holds the OS audio capture stream handle (lives on the thread that created it).
pub struct Capture71Stream {
    _stream: Stream,
    device_name: String,
    device_channels: u16,
}

impl Capture71Stream {
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn device_channels(&self) -> u16 {
        self.device_channels
    }
}

/// 100% `Send` lock-free consumer + resampler feeding 48kHz 8-channel blocks into `WindowsLiveProvider`.
pub struct Capture71Reader {
    consumer: HeapCons<f32>,
    device_sample_rate: u32,
    resample_phase: f64,
    last_frame: [f32; NUM_CHANNELS_71],
}

pub struct Capture71Input;

/// Map arbitrary capture channel count (2ch, 6ch 5.1, 8ch 7.1, 16ch BlackHole) into standard 7.1 order.
#[inline]
fn map_to_71(src: &[f32], ch: usize) -> [f32; NUM_CHANNELS_71] {
    let mut dst = [0.0_f32; NUM_CHANNELS_71];
    if ch >= 8 {
        dst.copy_from_slice(&src[..8]);
    } else if ch == 6 {
        // 5.1 -> 7.1: copy FL,FR,FC,LFE,BL,BR and mirror BL/BR softly into SL/SR
        dst[0..6].copy_from_slice(&src[0..6]);
        dst[6] = src[4] * 0.7;
        dst[7] = src[5] * 0.7;
    } else if ch >= 2 {
        // Stereo fallback into FL/FR
        dst[0] = src[0];
        dst[1] = src[1];
    } else if ch == 1 {
        dst[2] = src[0];
    }
    dst
}

impl Capture71Input {
    pub fn start(
        preferred_device: Option<&str>,
    ) -> Result<(Capture71Stream, Capture71Reader), Capture71Error> {
        let host = cpal::default_host();
        let device = if let Some(target) = preferred_device {
            host.input_devices()
                .ok()
                .and_then(|mut devs| devs.find(|d| d.name().ok().as_deref() == Some(target)))
                .ok_or_else(|| Capture71Error::DeviceNotFound(target.to_string()))?
        } else {
            // Prefer first >=6ch virtual device if present, otherwise default input
            host.input_devices()
                .ok()
                .and_then(|mut devs| {
                    devs.find(|d| {
                        d.default_input_config()
                            .map(|c| c.channels() >= 6)
                            .unwrap_or(false)
                    })
                })
                .or_else(|| host.default_input_device())
                .ok_or(Capture71Error::NoInputDevice)?
        };

        let device_name = device.name().unwrap_or_else(|_| "Default Capture".to_string());

        // Try to request 8-channel 48kHz config if supported; fall back to device default config
        let chosen_cfg = device
            .supported_input_configs()
            .ok()
            .and_then(|configs| {
                configs
                    .filter(|c| c.channels() >= 8)
                    .find(|c| c.min_sample_rate().0 <= SAMPLE_RATE && c.max_sample_rate().0 >= SAMPLE_RATE)
                    .map(|c| c.with_sample_rate(cpal::SampleRate(SAMPLE_RATE)))
            })
            .unwrap_or(device.default_input_config()?);

        let device_sample_rate = chosen_cfg.sample_rate().0;
        let device_channels = chosen_cfg.channels();
        let ch = device_channels as usize;
        let sample_format = chosen_cfg.sample_format();
        let stream_cfg: StreamConfig = chosen_cfg.into();

        // ~200ms 8-channel lock-free ring buffer
        let rb_cap = (device_sample_rate as usize) * NUM_CHANNELS_71 / 5;
        let rb = HeapRb::<f32>::new(rb_cap.max(8192));
        let (mut producer, consumer) = rb.split();

        let err_fn = |err| log::error!("7.1 capture stream error: {err}");

        let stream = match sample_format {
            SampleFormat::F32 => device.build_input_stream(
                &stream_cfg,
                move |data: &[f32], _| {
                    for frame in data.chunks_exact(ch) {
                        let mapped = map_to_71(frame, ch);
                        if producer.vacant_len() >= NUM_CHANNELS_71 {
                            let _ = producer.push_slice(&mapped);
                        }
                    }
                },
                err_fn,
                None,
            )?,
            SampleFormat::I16 => device.build_input_stream(
                &stream_cfg,
                move |data: &[i16], _| {
                    let mut tmp = vec![0.0_f32; ch];
                    for frame in data.chunks_exact(ch) {
                        for (i, &s) in frame.iter().enumerate() {
                            tmp[i] = (s as f32) / 32768.0;
                        }
                        let mapped = map_to_71(&tmp, ch);
                        if producer.vacant_len() >= NUM_CHANNELS_71 {
                            let _ = producer.push_slice(&mapped);
                        }
                    }
                },
                err_fn,
                None,
            )?,
            SampleFormat::I32 => device.build_input_stream(
                &stream_cfg,
                move |data: &[i32], _| {
                    let mut tmp = vec![0.0_f32; ch];
                    for frame in data.chunks_exact(ch) {
                        for (i, &s) in frame.iter().enumerate() {
                            tmp[i] = (s as f32) / 2147483648.0;
                        }
                        let mapped = map_to_71(&tmp, ch);
                        if producer.vacant_len() >= NUM_CHANNELS_71 {
                            let _ = producer.push_slice(&mapped);
                        }
                    }
                },
                err_fn,
                None,
            )?,
            other => return Err(Capture71Error::UnsupportedSampleFormat(other)),
        };

        stream.play()?;
        log::info!(
            "Started 7.1 capture stream on '{}' ({} Hz, {} ch)",
            device_name,
            device_sample_rate,
            device_channels
        );

        Ok((
            Capture71Stream {
                _stream: stream,
                device_name,
                device_channels,
            },
            Capture71Reader {
                consumer,
                device_sample_rate,
                resample_phase: 0.0,
                last_frame: [0.0; NUM_CHANNELS_71],
            },
        ))
    }
}

impl Capture71Reader {
    /// Pull a synchronized 48kHz 8-channel block (typically 800 frames per 60Hz tick).
    pub fn pull_block_48k(&mut self, out: &mut [[f32; NUM_CHANNELS_71]]) {
        if out.is_empty() {
            return;
        }
        // Fast path when capture hardware already runs at 48kHz
        if self.device_sample_rate == SAMPLE_RATE {
            let mut raw = [0.0_f32; NUM_CHANNELS_71];
            for slot in out.iter_mut() {
                if self.consumer.occupied_len() >= NUM_CHANNELS_71 {
                    let popped = self.consumer.pop_slice(&mut raw);
                    if popped == NUM_CHANNELS_71 {
                        *slot = raw;
                        self.last_frame = raw;
                        continue;
                    }
                }
                *slot = [0.0; NUM_CHANNELS_71];
            }
            // Prevent latency buildup if ring buffer gets overly full (>80ms backlog)
            let max_backlog = (SAMPLE_RATE as usize) * NUM_CHANNELS_71 / 12;
            while self.consumer.occupied_len() > max_backlog {
                let _ = self.consumer.pop_slice(&mut raw);
            }
            return;
        }

        // Resampling path for 44.1kHz / 96kHz virtual cables
        let step = (self.device_sample_rate as f64) / (SAMPLE_RATE as f64);
        let needed_src = ((out.len() as f64) * step).ceil() as usize + 2;
        let mut src_frames = Vec::with_capacity(needed_src);
        src_frames.push(self.last_frame);
        let mut raw = [0.0_f32; NUM_CHANNELS_71];
        for _ in 0..needed_src {
            if self.consumer.occupied_len() >= NUM_CHANNELS_71
                && self.consumer.pop_slice(&mut raw) == NUM_CHANNELS_71
            {
                src_frames.push(raw);
            } else {
                src_frames.push([0.0; NUM_CHANNELS_71]);
            }
        }

        for slot in out.iter_mut() {
            let idx = (self.resample_phase.floor() as usize).min(src_frames.len().saturating_sub(2));
            let frac = (self.resample_phase - (idx as f64)) as f32;
            let f0 = src_frames[idx];
            let f1 = src_frames[idx + 1];
            for c in 0..NUM_CHANNELS_71 {
                slot[c] = f0[c] + (f1[c] - f0[c]) * frac;
            }
            self.resample_phase += step;
        }
        self.resample_phase = self.resample_phase.fract();
        if let Some(&last) = src_frames.last() {
            self.last_frame = last;
        }
    }
}

/// Convert a `Send` `Capture71Reader` into the closure expected by `WindowsLiveProvider`.
pub fn into_pull_closure(
    mut reader: Capture71Reader,
) -> Box<dyn FnMut(&mut [[f32; NUM_CHANNELS_71]]) + Send> {
    Box::new(move |buf: &mut [[f32; NUM_CHANNELS_71]]| {
        reader.pull_block_48k(buf);
    })
}
