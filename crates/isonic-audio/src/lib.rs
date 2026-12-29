//! Cross-platform real-time audio device enumeration, 7.1 capture input, and
//! lock-free 2.0 stereo bridge playback (CoreAudio on macOS, WASAPI on Windows via `cpal`).

pub mod bridge_io;
pub mod capture_71;
pub mod devices;

pub use bridge_io::{AudioBridgeError, StereoBridgePlayer};
pub use capture_71::{
    into_pull_closure, Capture71Error, Capture71Input, Capture71Reader, Capture71Stream,
};
pub use devices::{list_input_devices, list_output_devices};
