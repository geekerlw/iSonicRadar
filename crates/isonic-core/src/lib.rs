//! Pure Rust core for iSonicRadar:
//! - 7.1 VBAP spatial model & biquad/Capon MVDR DSP
//! - Multi-target EKF fusing iRacing 60Hz telemetry + 7.1 spatial audio
//! - Real-time 7.1 -> 2.0 stereo / binaural headphone audio bridge downmixer
//! - Cross-platform DataProvider abstraction (Mock, Replay, Windows Live iRSDK/WASAPI)

pub mod downmix;
pub mod dsp;
pub mod engine;
pub mod irsdk_parser;
pub mod math;
pub mod providers;
pub mod recorder;
pub mod tracker;
pub mod types;
pub mod vbap;

pub use engine::RadarEngine;
pub use recorder::BundleRecorder;
pub use types::*;
