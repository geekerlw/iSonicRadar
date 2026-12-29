//! Cross-platform audio endpoint enumeration (macOS CoreAudio & Windows WASAPI).

use cpal::traits::{DeviceTrait, HostTrait};
use isonic_core::AudioDeviceInfo;

pub fn list_output_devices() -> Vec<AudioDeviceInfo> {
    let host = cpal::default_host();
    let default_name = host
        .default_output_device()
        .and_then(|d| d.name().ok());

    let mut list = Vec::new();
    if let Ok(devices) = host.output_devices() {
        for dev in devices {
            let name = match dev.name() {
                Ok(n) => n,
                Err(_) => continue,
            };
            let (channels, sample_rate) = dev
                .default_output_config()
                .map(|c| (c.channels(), c.sample_rate().0))
                .unwrap_or((2, 48_000));
            let is_default = default_name.as_deref() == Some(name.as_str());
            list.push(AudioDeviceInfo {
                name,
                channels,
                sample_rate,
                is_default,
                is_input: false,
            });
        }
    }
    list
}

pub fn list_input_devices() -> Vec<AudioDeviceInfo> {
    let host = cpal::default_host();
    let default_name = host
        .default_input_device()
        .and_then(|d| d.name().ok());

    let mut list = Vec::new();
    if let Ok(devices) = host.input_devices() {
        for dev in devices {
            let name = match dev.name() {
                Ok(n) => n,
                Err(_) => continue,
            };
            let (channels, sample_rate) = dev
                .default_input_config()
                .map(|c| (c.channels(), c.sample_rate().0))
                .unwrap_or((2, 48_000));
            let is_default = default_name.as_deref() == Some(name.as_str());
            list.push(AudioDeviceInfo {
                name,
                channels,
                sample_rate,
                is_default,
                is_input: true,
            });
        }
    }
    list
}
