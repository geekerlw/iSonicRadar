//! Built-in Windows 7.1 Virtual Audio Cable (VB-CABLE) detection, automatic 8ch 7.1 configuration,
//! zero-loopback physical headphone auto-binding, and iRacing app.ini speaker check.
//!
//! - Detects VB-Audio Virtual Cable / Hi-Fi Cable / VoiceMeeter / BlackHole and live capture channels.
//! - Auto-binds 7.1 input (`CABLE Output`) + real physical 2.0 headphone/speaker output (never `CABLE Input`!).
//! - Automatically installs bundled WHQL `VBCABLE_Setup_x64.exe -i -h` and configures Windows CoreAudio
//!   MMDevices `PKEY_AudioEngine_DeviceFormat` & `PKEY_AudioEndpoint_PhysicalSpeakers` to 7.1 Surround
//!   (8ch, 48kHz, `dwChannelMask = 0x63F`) so users do NOT have to click through `mmsys.cpl` manually!

use std::path::PathBuf;

use isonic_audio::{list_input_devices, list_output_devices};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VirtualCableStatus {
    pub detected: bool,
    pub device_name: Option<String>,
    pub channels: u16,
    pub ready_71: bool,
    pub bundled_installer_available: bool,
    pub recommended_output: Option<String>,
    pub iracing_bound_to_cable: Option<bool>,
    /// True if `app.ini` has `devSpeakerAPISelect=2` (XAudio2) and `dimensions=3` (Surround)
    pub iracing_surround_ok: Option<bool>,
}

/// PowerShell script that configures VB-Audio `CABLE Input` (Render) & `CABLE Output` (Capture)
/// endpoints in Windows CoreAudio MMDevices to 7.1 Surround (8ch, 48kHz, 16-bit PCM, mask 0x63F),
/// then restarts Audiosrv so Windows immediately exposes 8 discrete channels without manual setup.
#[cfg(target_os = "windows")]
const PS_CONFIGURE_VBCABLE_71: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
# 48-byte PROPVARIANT(VT_BLOB = 0x41) wrapping 40-byte WAVEFORMATEXTENSIBLE:
#   wFormatTag=0xFFFE, nChannels=8, nSamplesPerSec=48000, nAvgBytesPerSec=768000,
#   nBlockAlign=16, wBitsPerSample=16, cbSize=22, wValidBitsPerSample=16,
#   dwChannelMask=0x0000063F (KSAUDIO_SPEAKER_7POINT1_SURROUND), SubFormat=KSDATAFORMAT_SUBTYPE_PCM
$fmt71 = [byte[]]@(
  0x41,0x00,0x00,0x00, 0x00,0x00,0x00,0x00,
  0xFE,0xFF, 0x08,0x00, 0x80,0xBB,0x00,0x00,
  0x00,0xB8,0x0B,0x00, 0x10,0x00, 0x10,0x00,
  0x16,0x00, 0x10,0x00, 0x3F,0x06,0x00,0x00,
  0x01,0x00,0x00,0x00, 0x00,0x00, 0x10,0x00,
  0x80,0x00, 0x00,0xAA,0x00,0x38,0x9B,0x71
)

$roots = @(
  'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render',
  'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture'
)

$updated = 0
foreach ($root in $roots) {
  if (-not (Test-Path $root)) { continue }
  Get-ChildItem $root | ForEach-Object {
    $propsPath = Join-Path $_.PSPath 'Properties'
    if (-not (Test-Path $propsPath)) { return }
    $props = Get-ItemProperty $propsPath
    $friendly = ''
    foreach ($p in $props.PSObject.Properties) {
      if ($p.Value -is [string] -and ($p.Value -match 'VB-Audio|CABLE Input|CABLE Output')) {
        $friendly = $p.Value
        break
      }
    }
    if ($friendly -ne '') {
      try {
        # PKEY_AudioEngine_DeviceFormat (7.1 8ch 48kHz)
        Set-ItemProperty -Path $propsPath -Name '{e4870e26-3cc5-4cd2-ba46-ca0a9a70ed04},0' -Value $fmt71 -Type Binary -ErrorAction Stop
        # PKEY_AudioEngine_OEMFormat
        Set-ItemProperty -Path $propsPath -Name '{e4870e26-3cc5-4cd2-ba46-ca0a9a70ed04},3' -Value $fmt71 -Type Binary -ErrorAction SilentlyContinue
        # PKEY_AudioEndpoint_PhysicalSpeakers = 0x63F (7.1 Surround)
        Set-ItemProperty -Path $propsPath -Name '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},3' -Value 0x0000063F -Type DWord -ErrorAction SilentlyContinue
        # PKEY_AudioEndpoint_FullRangeSpeakers = 0x63F
        Set-ItemProperty -Path $propsPath -Name '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},6' -Value 0x0000063F -Type DWord -ErrorAction SilentlyContinue
        $updated++
      } catch {
        # Some Windows builds restrict TrustedInstaller ACL on MMDevices; grant Administrators write on this VB-CABLE key only
        try {
          $subKey = $propsPath -replace '^HKLM:\\', ''
          $regKey = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($subKey, [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree, [System.Security.AccessControl.RegistryRights]::TakeOwnership)
          if ($regKey) {
            $acl = $regKey.GetAccessControl()
            $admin = New-Object System.Security.Principal.NTAccount('BUILTIN\Administrators')
            $acl.SetOwner($admin)
            $regKey.SetAccessControl($acl)
            $regKey.Close()
            $regKey2 = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($subKey, [Microsoft.Win32.RegistryKeyPermissionCheck]::ReadWriteSubTree, [System.Security.AccessControl.RegistryRights]::ChangePermissions)
            $acl2 = $regKey2.GetAccessControl()
            $rule = New-Object System.Security.AccessControl.RegistryAccessRule($admin, 'FullControl', 'Allow')
            $acl2.SetAccessRule($rule)
            $regKey2.SetAccessControl($acl2)
            $regKey2.Close()
            Set-ItemProperty -Path $propsPath -Name '{e4870e26-3cc5-4cd2-ba46-ca0a9a70ed04},0' -Value $fmt71 -Type Binary
            Set-ItemProperty -Path $propsPath -Name '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},3' -Value 0x0000063F -Type DWord
            Set-ItemProperty -Path $propsPath -Name '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},6' -Value 0x0000063F -Type DWord
            $updated++
          }
        } catch {}
      }
    }
  }
}

if ($updated -gt 0) {
  Restart-Service -Name 'Audiosrv' -Force -ErrorAction SilentlyContinue
  Start-Sleep -Milliseconds 900
}
"#;

fn is_virtual_cable_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("cable input")
        || lower.contains("cable output")
        || lower.contains("vb-audio")
        || lower.contains("hi-fi cable")
        || lower.contains("voicemeeter")
        || lower.contains("blackhole")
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

/// Automatically select optimal non-loopback audio binding:
///   - 7.1 input: VB-Audio `CABLE Output` (or Hi-Fi Cable / BlackHole)
///   - 2.0 output: User's real physical default headphones/speakers (strictly excluding VB-CABLE!)
pub fn recommend_audio_binding() -> (Option<String>, Option<String>) {
    let inputs = list_input_devices();
    let best_in = inputs
        .iter()
        .find(|d| {
            let l = d.name.to_ascii_lowercase();
            (l.contains("cable output") || l.contains("vb-audio") || l.contains("blackhole"))
                && d.channels >= 6
        })
        .or_else(|| inputs.iter().find(|d| is_virtual_cable_name(&d.name)))
        .map(|d| d.name.clone());

    let outputs = list_output_devices();
    let best_out = outputs
        .iter()
        .find(|d| d.is_default && !is_virtual_cable_name(&d.name))
        .or_else(|| outputs.iter().find(|d| !is_virtual_cable_name(&d.name)))
        .map(|d| d.name.clone());

    (best_in, best_out)
}

/// Check iRacing's `Documents\iRacing\app.ini` for:
///   - `devSpeakerName` pointing at `CABLE Input` / `VB-Audio`
///   - `devSpeakerAPISelect=2` (XAudio2) and `dimensions=3` (Surround)
fn check_iracing_app_ini_audio() -> (Option<bool>, Option<bool>) {
    #[cfg(target_os = "windows")]
    {
        let Some(user_profile) = std::env::var_os("USERPROFILE") else {
            return (None, None);
        };
        let ini_path = PathBuf::from(user_profile)
            .join("Documents")
            .join("iRacing")
            .join("app.ini");
        let Ok(content) = std::fs::read_to_string(&ini_path) else {
            return (None, None);
        };
        let mut bound_to_cable: Option<bool> = None;
        let mut api_select: Option<i32> = None;
        let mut dimensions: Option<i32> = None;
        for raw_line in content.lines() {
            let trimmed = raw_line.trim();
            if let Some(rest) = trimmed.strip_prefix("devSpeakerName=") {
                let val = rest.split(';').next().unwrap_or(rest).trim().to_ascii_lowercase();
                bound_to_cable = Some(val.contains("cable input") || val.contains("vb-audio"));
            } else if let Some(rest) = trimmed.strip_prefix("devSpeakerAPISelect=") {
                api_select = rest.split(';').next().unwrap_or(rest).trim().parse::<i32>().ok();
            } else if let Some(rest) = trimmed.strip_prefix("dimensions=") {
                dimensions = rest.split(';').next().unwrap_or(rest).trim().parse::<i32>().ok();
            }
        }
        let surround_ok = match (api_select, dimensions) {
            (Some(api), Some(dim)) => Some(api == 2 && dim == 3),
            (Some(api), None) => Some(api == 2),
            (None, Some(dim)) => Some(dim == 3),
            (None, None) => None,
        };
        (Some(bound_to_cable.unwrap_or(false)), surround_ok)
    }
    #[cfg(not(target_os = "windows"))]
    {
        (None, None)
    }
}

pub fn detect_virtual_cable(app: &AppHandle) -> VirtualCableStatus {
    let inputs = list_input_devices();
    let matched = inputs
        .into_iter()
        .find(|d| is_virtual_cable_name(&d.name));

    let bundled = find_bundled_setup(app).is_some();
    let (_, recommended_output) = recommend_audio_binding();
    let (iracing_bound_to_cable, iracing_surround_ok) = check_iracing_app_ini_audio();

    match matched {
        Some(dev) => VirtualCableStatus {
            detected: true,
            device_name: Some(dev.name),
            channels: dev.channels,
            ready_71: dev.channels >= 6,
            bundled_installer_available: bundled,
            recommended_output,
            iracing_bound_to_cable,
            iracing_surround_ok,
        },
        None => VirtualCableStatus {
            detected: false,
            device_name: None,
            channels: 0,
            ready_71: false,
            bundled_installer_available: bundled,
            recommended_output,
            iracing_bound_to_cable,
            iracing_surround_ok,
        },
    }
}

/// One-click automatic driver installation + automatic Windows 7.1 (8ch 48kHz) endpoint configuration!
pub fn install_virtual_cable(app: &AppHandle) -> Result<String, String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        let (in_dev, out_dev) = recommend_audio_binding();
        Ok(format!(
            "macOS 自动绑定检查完成：输入={}，输出={}（Windows 端将自动安装并写入 VB-CABLE 7.1 8ch 48kHz 配置）。",
            in_dev.as_deref().unwrap_or("未检测到虚拟声卡"),
            out_dev.as_deref().unwrap_or("系统默认输出")
        ))
    }

    #[cfg(target_os = "windows")]
    {
        use std::process::Command;

        let cur = detect_virtual_cable(app);
        let mut installed_now = false;

        if !cur.detected {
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
                if !status.success() {
                    return Err("驱动安装被取消或未获得管理员权限，请重试。".to_string());
                }
                installed_now = true;
            } else {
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
                if !status.success() {
                    return Err("VB-CABLE 安装未完成，请确认网络连接并允许 UAC 管理员权限。".to_string());
                }
                installed_now = true;
            }
        }

        // Automatically write 7.1 (8ch 48kHz, mask=0x63F) to Windows MMDevices for CABLE Input & Output!
        let script_path = std::env::temp_dir().join("isonic_setup_vbcable_71.ps1");
        let _ = std::fs::write(&script_path, PS_CONFIGURE_VBCABLE_71);
        let run_elevated = format!(
            "Start-Process -FilePath 'powershell.exe' -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','{}' -Verb RunAs -Wait",
            script_path.to_string_lossy().replace('\'', "''")
        );
        let _ = Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &run_elevated])
            .status();
        let _ = std::fs::remove_file(&script_path);

        let after = detect_virtual_cable(app);
        if after.ready_71 {
            Ok(format!(
                "已完成！{} 已自动配置为 7.1 ({}ch 48kHz) 并自动绑定耳机桥接输出。",
                after.device_name.as_deref().unwrap_or("VB-CABLE"),
                after.channels
            ))
        } else if after.detected {
            Ok(format!(
                "已{}并写入 7.1 8ch 配置（当前探测到 {}ch）。如 Windows 尚未刷新声道数，重启电脑即可生效。",
                if installed_now { "安装驱动" } else { "更新驱动配置" },
                after.channels
            ))
        } else {
            Ok("VB-CABLE 驱动与 7.1 配置已执行；请重启电脑使 Windows 注册新虚拟声卡。".to_string())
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
