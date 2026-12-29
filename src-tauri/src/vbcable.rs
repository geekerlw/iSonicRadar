//! Built-in Windows 7.1 Virtual Audio Cable (VB-CABLE) detection, installation & sound panel helpers.
//!
//! - Detects whether VB-Audio Virtual Cable / Hi-Fi Cable / VoiceMeeter is already installed
//!   and reports its live capture channel count (8ch 7.1 ready vs 2ch warning).
//! - Launches the bundled WHQL-signed `VBCABLE_Setup_x64.exe -i -h` (elevated via UAC) or falls
//!   back to downloading the official VB-Audio Pack46 zip in dev builds.
//! - Provides 1-click launch of Windows Sound Control Panel (`mmsys.cpl`) Playback / Recording tabs.

use std::path::PathBuf;

use isonic_audio::list_input_devices;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualCableStatus {
    pub detected: bool,
    pub device_name: Option<String>,
    pub channels: u16,
    pub ready_71: bool,
    pub bundled_installer_available: bool,
}

fn find_bundled_setup(app: &AppHandle) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(res_dir) = app.path().resource_dir() {
        candidates.push(res_dir.join("resources").join("vbcable").join("VBCABLE_Setup_x64.exe"));
        candidates.push(res_dir.join("vbcable").join("VBCABLE_Setup_x64.exe"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("resources").join("vbcable").join("VBCABLE_Setup_x64.exe"));
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

pub fn detect_virtual_cable(app: &AppHandle) -> VirtualCableStatus {
    let inputs = list_input_devices();
    let matched = inputs.into_iter().find(|d| {
        let lower = d.name.to_ascii_lowercase();
        lower.contains("cable output")
            || lower.contains("vb-audio")
            || lower.contains("hi-fi cable")
            || lower.contains("voicemeeter")
            || lower.contains("blackhole")
    });

    let bundled = find_bundled_setup(app).is_some();

    match matched {
        Some(dev) => VirtualCableStatus {
            detected: true,
            device_name: Some(dev.name),
            channels: dev.channels,
            ready_71: dev.channels >= 6,
            bundled_installer_available: bundled,
        },
        None => VirtualCableStatus {
            detected: false,
            device_name: None,
            channels: 0,
            ready_71: false,
            bundled_installer_available: bundled,
        },
    }
}

pub fn install_virtual_cable(app: &AppHandle) -> Result<String, String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        Err("Built-in VB-CABLE driver installation is Windows-only. On macOS, use Mock mode or BlackHole 16ch.".to_string())
    }

    #[cfg(target_os = "windows")]
    {
        use std::process::Command;

        if let Some(setup_exe) = find_bundled_setup(app) {
            let work_dir = setup_exe
                .parent()
                .ok_or_else(|| "Invalid bundled installer directory".to_string())?;
            let ps_script = format!(
                "Start-Process -FilePath '{}' -ArgumentList '-i','-h' -WorkingDirectory '{}' -Verb RunAs -Wait",
                setup_exe.to_string_lossy().replace('\'', "''"),
                work_dir.to_string_lossy().replace('\'', "''")
            );
            let status = Command::new("powershell")
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_script])
                .status()
                .map_err(|e| format!("Failed to invoke PowerShell: {e}"))?;
            if status.success() {
                return Ok("VB-Audio Virtual Cable 安装完成！如未立即出现设备，请重启电脑后打开声音面板设为 7.1 (8ch 48kHz)。".to_string());
            }
            return Err("安装被取消或未获得管理员权限，请重试。".to_string());
        }

        // Fallback when running from dev build without pre-bundled resources
        let ps_download_install = r#"
$ErrorActionPreference = 'Stop'
$zip = Join-Path $env:TEMP 'VBCABLE_Driver_Pack46.zip'
$dir = Join-Path $env:TEMP 'VBCABLE_Driver_Pack46'
Invoke-WebRequest -Uri 'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip' -OutFile $zip
if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
Expand-Archive -Path $zip -DestinationPath $dir -Force
$exe = Join-Path $dir 'VBCABLE_Setup_x64.exe'
Start-Process -FilePath $exe -ArgumentList '-i','-h' -WorkingDirectory $dir -Verb RunAs -Wait
Remove-Item -Force $zip -ErrorAction SilentlyContinue
"#;
        let status = Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", ps_download_install])
            .status()
            .map_err(|e| format!("Failed to run online VB-CABLE installer: {e}"))?;
        if status.success() {
            Ok("已下载并安装 VB-Audio Virtual Cable！请刷新设备列表（必要时重启电脑）并在声音面板设为 7.1 / 8ch 48kHz。".to_string())
        } else {
            Err("VB-CABLE 安装未完成，请确认网络连接并允许 UAC 管理员权限。".to_string())
        }
    }
}

pub fn open_sound_panel(tab: u8) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::process::Command;
        let arg = format!("mmsys.cpl,,{}", tab.min(1));
        Command::new("control.exe")
            .arg(arg)
            .spawn()
            .map_err(|e| format!("Failed to open mmsys.cpl: {e}"))?;
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = tab;
        Err("mmsys.cpl Sound Control Panel is Windows-only.".to_string())
    }
}
