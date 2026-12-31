//! iSonicRadar Production Desktop Application:
//!   - Runs silently in the System Tray by default (close Settings -> minimizes to Tray)
//!   - Developer tools (Mock / Recording / Replay / Polar Diagnostics) hidden behind `--debug` / `--dev`
//!   - Native Windows Global Hotkey (`Alt+Shift+R`) & Tray Menu toggle Direct On-Overlay Edit Mode
//!     (drag, scroll-resize, opacity, range, reset top-center directly on the HUD; click-through when locked)
//!   - Automatic non-loopback 7.1 virtual cable input + real 2.0 headphone output binding
//!   - Dedicated 60Hz real-time engine thread (`RadarEngine` + `StereoBridgePlayer` + `Capture71Input`)

mod vbcable;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use isonic_audio::{
    into_pull_closure, list_input_devices, list_output_devices, Capture71Input, Capture71Stream,
    StereoBridgePlayer,
};
use isonic_core::recorder::{list_replay_bundles, ReplayBundleInfo};
use isonic_core::{
    AudioDeviceInfo, BridgeConfig, MockScenario, ProviderKind, RadarEngine, SimRunState,
    TELEMETRY_HZ,
};
use serde::{Deserialize, Serialize};
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, State, WindowEvent,
};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

pub const WS_BIND_ADDR: &str = "127.0.0.1:17420";
const OVERLAY_EDIT_HOTKEY_LABEL: &str = "Alt+Shift+R";

#[derive(Debug, Clone)]
struct LaunchFlags {
    debug_mode: bool,
    initial_replay: Option<PathBuf>,
}

fn parse_launch_flags() -> LaunchFlags {
    let args: Vec<String> = std::env::args().collect();
    let mut debug_mode = std::env::var("ISONIC_DEBUG")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let mut initial_replay: Option<PathBuf> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--debug" | "--dev" | "-d" => {
                debug_mode = true;
            }
            "--replay" => {
                debug_mode = true;
                if let Some(p) = args.get(i + 1) {
                    initial_replay = Some(PathBuf::from(p));
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }

    LaunchFlags {
        debug_mode,
        initial_replay,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayLayout {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub size: u32,
}

impl Default for OverlayLayout {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            size: 320,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedSettings {
    #[serde(default)]
    bridge_config: BridgeConfig,
    #[serde(default)]
    overlay_layout: OverlayLayout,
    #[serde(default = "default_true")]
    auto_hide_when_not_driving: bool,
}

fn default_true() -> bool {
    true
}

impl Default for PersistedSettings {
    fn default() -> Self {
        Self {
            bridge_config: BridgeConfig::default(),
            overlay_layout: OverlayLayout::default(),
            auto_hide_when_not_driving: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppStatus {
    pub debug_mode: bool,
    pub edit_hotkey: String,
    pub provider: ProviderKind,
    pub sim_state: SimRunState,
    pub scenario: MockScenario,
    pub bridge_config: BridgeConfig,
    pub overlay_layout: OverlayLayout,
    pub active_output_device: Option<String>,
    pub active_input_71_device: Option<String>,
    pub active_input_71_channels: u16,
    pub is_recording: bool,
    pub recording_seconds: f64,
    pub active_replay_name: Option<String>,
    pub recordings_dir: String,
    pub ws_url: String,
    pub overlay_visible: bool,
    pub overlay_click_through: bool,
    pub overlay_edit_mode: bool,
    pub auto_hide_when_not_driving: bool,
    pub windows_live_supported: bool,
    pub last_error: Option<String>,
}

enum EngineCommand {
    SetBridgeConfig(BridgeConfig),
    SetProvider(ProviderKind),
    SetMockScenario(MockScenario),
    ResetCalibration,
    StartRecording,
    StopRecording,
    LoadReplay(PathBuf),
    SeekReplay(usize),
    SetReplayPaused(bool),
    SetReplaySpeed(f32),
}

struct SharedState {
    cmd_tx: std::sync::mpsc::Sender<EngineCommand>,
    status: Mutex<AppStatus>,
    recordings_dir: PathBuf,
    settings_path: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum WsClientCommand {
    SetBridgeConfig { config: BridgeConfig },
    SetProvider { provider: ProviderKind },
    SetMockScenario { scenario: MockScenario },
    ResetCalibration,
    StartRecording,
    StopRecording,
    LoadReplay { path: String },
    SeekReplay { tick: usize },
    SetReplayPaused { paused: bool },
    SetReplaySpeed { speed: f32 },
}

fn default_provider_for_launch(debug_mode: bool) -> ProviderKind {
    if debug_mode {
        return ProviderKind::Mock;
    }
    #[cfg(target_os = "windows")]
    {
        ProviderKind::WindowsLive
    }
    #[cfg(not(target_os = "windows"))]
    {
        // Production UI preview on macOS stays on WindowsLive standby (no mock cars popping up unless --debug)
        ProviderKind::WindowsLive
    }
}

fn default_data_root() -> PathBuf {
    #[cfg(all(target_os = "windows", not(debug_assertions)))]
    {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            let dir = PathBuf::from(local_app_data).join("iSonicRadar");
            let _ = std::fs::create_dir_all(&dir);
            return dir;
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.file_name().and_then(|n| n.to_str()) == Some("src-tauri") {
            if let Some(parent) = cwd.parent() {
                return parent.to_path_buf();
            }
        }
        return cwd;
    }
    PathBuf::from(".")
}

fn load_persisted_settings(settings_path: &PathBuf, debug_mode: bool) -> PersistedSettings {
    let mut settings = if let Ok(raw) = std::fs::read_to_string(settings_path) {
        if let Ok(parsed) = serde_json::from_str::<PersistedSettings>(&raw) {
            parsed
        } else if let Ok(legacy_bridge) = serde_json::from_str::<BridgeConfig>(&raw) {
            PersistedSettings {
                bridge_config: legacy_bridge,
                ..PersistedSettings::default()
            }
        } else {
            PersistedSettings::default()
        }
    } else {
        PersistedSettings::default()
    };

    // Automatic non-loopback 7.1 input + real physical 2.0 output binding on startup if unset
    let (rec_in, rec_out) = vbcable::recommend_audio_binding();
    if settings.bridge_config.input_71_device_name.is_none() {
        settings.bridge_config.input_71_device_name = rec_in;
    }
    if settings.bridge_config.output_device_name.is_none() {
        settings.bridge_config.output_device_name = rec_out;
    }

    // Production mode: ALWAYS enable & unmute the 7.1->2.0 audio bridge by default so running
    // iSonicRadar NEVER causes the user to lose game or Windows sound!
    // Debug mode (`--debug`): boot muted so synthetic Mock audio doesn't startle developers.
    settings.bridge_config.enabled = true;
    if debug_mode {
        settings.bridge_config.muted = true;
    } else {
        settings.bridge_config.muted = false;
    }

    settings.overlay_layout.size = settings.overlay_layout.size.clamp(200, 620);
    settings
}

fn save_persisted_settings(shared: &SharedState) {
    let snapshot = if let Ok(st) = shared.status.lock() {
        PersistedSettings {
            bridge_config: st.bridge_config.clone(),
            overlay_layout: st.overlay_layout.clone(),
            auto_hide_when_not_driving: st.auto_hide_when_not_driving,
        }
    } else {
        return;
    };
    if let Ok(json) = serde_json::to_string_pretty(&snapshot) {
        let _ = std::fs::write(&shared.settings_path, json);
    }
}

/// Position the floating overlay horizontally centered in the upper-middle region of the primary screen
/// (ideal iRacing position right below the virtual mirror, never blocking the apex!).
fn place_overlay_top_center(overlay_win: &tauri::WebviewWindow, logical_size: u32) -> Option<(i32, i32)> {
    let monitor = overlay_win
        .primary_monitor()
        .ok()
        .flatten()
        .or_else(|| overlay_win.current_monitor().ok().flatten())?;
    let scale = monitor.scale_factor();
    let mon_pos = monitor.position();
    let mon_size = monitor.size();
    let phys_w = ((logical_size as f64) * scale).round() as i32;

    let x = mon_pos.x + ((mon_size.width as i32) - phys_w) / 2;
    let y = mon_pos.y + ((mon_size.height as f64) * 0.11).round() as i32;
    let _ = overlay_win.set_position(PhysicalPosition::new(x, y));
    Some((x, y))
}

fn apply_overlay_edit_mode(app: &AppHandle, shared: &Arc<SharedState>, editing: bool) -> AppStatus {
    {
        let mut st = shared.status.lock().unwrap();
        st.overlay_edit_mode = editing;
        st.overlay_click_through = !editing;
        if editing {
            st.overlay_visible = true;
        }
    }

    if let Some(win) = app.get_webview_window("overlay") {
        let _ = win.set_ignore_cursor_events(!editing);
        if editing {
            let _ = win.show();
            let _ = win.set_always_on_top(true);
            let _ = win.set_focus();
        }
    }
    if !editing {
        save_persisted_settings(shared);
    }
    let _ = app.emit("overlay-edit-mode-changed", editing);
    shared.status.lock().unwrap().clone()
}

fn show_settings_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

/// Native Windows Global Hotkey (`Alt+Shift+R`) so sim racers can toggle Overlay Edit Mode
/// directly inside fullscreen iRacing without alt-tabbing!
#[cfg(target_os = "windows")]
fn spawn_windows_global_hotkey(app: AppHandle, shared: Arc<SharedState>) {
    use std::ffi::c_void;

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct Msg {
        hwnd: *mut c_void,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterHotKey(hwnd: *mut c_void, id: i32, fs_modifiers: u32, vk: u32) -> i32;
        fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    }

    const MOD_ALT: u32 = 0x0001;
    const MOD_SHIFT: u32 = 0x0004;
    const MOD_NOREPEAT: u32 = 0x4000;
    const VK_R: u32 = 0x52;
    const WM_HOTKEY: u32 = 0x0312;
    const HOTKEY_ID: i32 = 1;

    std::thread::Builder::new()
        .name("isonic-global-hotkey".into())
        .spawn(move || unsafe {
            if RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, VK_R) == 0 {
                log::warn!("Could not register global hotkey Alt+Shift+R (may already be in use)");
                return;
            }
            log::info!("Registered global hotkey Alt+Shift+R for Overlay Edit Mode");
            let mut msg = Msg {
                hwnd: std::ptr::null_mut(),
                message: 0,
                wparam: 0,
                lparam: 0,
                time: 0,
                pt: Point { x: 0, y: 0 },
            };
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY && msg.wparam == HOTKEY_ID as usize {
                    let next_edit = {
                        let st = shared.status.lock().unwrap();
                        !st.overlay_edit_mode
                    };
                    let _ = apply_overlay_edit_mode(&app, &shared, next_edit);
                }
            }
        })
        .ok();
}

fn spawn_ws_server(tx_bcast: broadcast::Sender<String>, shared: Arc<SharedState>) {
    std::thread::Builder::new()
        .name("isonic-ws".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(r) => r,
                Err(e) => {
                    log::error!("Failed to build WS tokio runtime: {e}");
                    return;
                }
            };
            rt.block_on(async move {
                let listener = match TcpListener::bind(WS_BIND_ADDR).await {
                    Ok(l) => l,
                    Err(e) => {
                        log::warn!("Could not bind local WS server at {WS_BIND_ADDR}: {e}");
                        return;
                    }
                };
                log::info!("iSonicRadar WebSocket server listening on ws://{WS_BIND_ADDR}");

                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        continue;
                    };
                    let mut rx = tx_bcast.subscribe();
                    let state_ref = Arc::clone(&shared);
                    tokio::spawn(async move {
                        let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                            return;
                        };
                        let (mut ws_tx, mut ws_rx) = ws.split();

                        let state_in = Arc::clone(&state_ref);
                        let reader = tokio::spawn(async move {
                            while let Some(Ok(msg)) = ws_rx.next().await {
                                if let Message::Text(txt) = msg {
                                    if let Ok(cmd) = serde_json::from_str::<WsClientCommand>(&txt) {
                                        apply_ws_command(&state_in, cmd);
                                    }
                                }
                            }
                        });

                        while let Ok(json_payload) = rx.recv().await {
                            if ws_tx.send(Message::Text(json_payload.into())).await.is_err() {
                                break;
                            }
                        }
                        reader.abort();
                    });
                }
            });
        })
        .ok();
}

fn apply_ws_command(state: &SharedState, cmd: WsClientCommand) {
    match cmd {
        WsClientCommand::SetBridgeConfig { config } => {
            if let Ok(mut st) = state.status.lock() {
                st.bridge_config = config.clone();
            }
            save_persisted_settings(state);
            let _ = state.cmd_tx.send(EngineCommand::SetBridgeConfig(config));
        }
        WsClientCommand::SetProvider { provider } => {
            if let Ok(mut st) = state.status.lock() {
                st.provider = provider;
            }
            let _ = state.cmd_tx.send(EngineCommand::SetProvider(provider));
        }
        WsClientCommand::SetMockScenario { scenario } => {
            if let Ok(mut st) = state.status.lock() {
                st.scenario = scenario;
            }
            let _ = state.cmd_tx.send(EngineCommand::SetMockScenario(scenario));
        }
        WsClientCommand::ResetCalibration => {
            let _ = state.cmd_tx.send(EngineCommand::ResetCalibration);
        }
        WsClientCommand::StartRecording => {
            let _ = state.cmd_tx.send(EngineCommand::StartRecording);
        }
        WsClientCommand::StopRecording => {
            let _ = state.cmd_tx.send(EngineCommand::StopRecording);
        }
        WsClientCommand::LoadReplay { path } => {
            let _ = state.cmd_tx.send(EngineCommand::LoadReplay(PathBuf::from(path)));
        }
        WsClientCommand::SeekReplay { tick } => {
            let _ = state.cmd_tx.send(EngineCommand::SeekReplay(tick));
        }
        WsClientCommand::SetReplayPaused { paused } => {
            let _ = state.cmd_tx.send(EngineCommand::SetReplayPaused(paused));
        }
        WsClientCommand::SetReplaySpeed { speed } => {
            let _ = state.cmd_tx.send(EngineCommand::SetReplaySpeed(speed));
        }
    }
}

fn open_live_audio_capture(
    preferred: Option<&str>,
    shared: &SharedState,
) -> (
    Option<Capture71Stream>,
    Option<isonic_core::providers::windows_live::Audio71PullFn>,
) {
    match Capture71Input::start(preferred) {
        Ok((stream, reader)) => {
            let name = stream.device_name().to_string();
            let ch = stream.device_channels();
            if let Ok(mut st) = shared.status.lock() {
                st.active_input_71_device = Some(name);
                st.active_input_71_channels = ch;
                st.last_error = None;
            }
            (Some(stream), Some(into_pull_closure(reader)))
        }
        Err(e) => {
            log::warn!("Could not open 7.1 capture device: {e}");
            if let Ok(mut st) = shared.status.lock() {
                st.active_input_71_device = None;
                st.active_input_71_channels = 0;
                st.last_error = Some(format!("7.1 Capture: {e}"));
            }
            (None, None)
        }
    }
}

/// Core 60Hz real-time engine + audio bridge + recording thread.
fn spawn_engine_loop(
    app_handle: Option<AppHandle>,
    ws_tx: broadcast::Sender<String>,
    cmd_rx: std::sync::mpsc::Receiver<EngineCommand>,
    shared: Arc<SharedState>,
) {
    std::thread::Builder::new()
        .name("isonic-engine-60hz".into())
        .spawn(move || {
            let mut engine = RadarEngine::new_mock(42);
            let (init_cfg, init_provider) = {
                let st = shared.status.lock().unwrap();
                (st.bridge_config.clone(), st.provider)
            };
            engine.set_bridge_config(init_cfg.clone());

            let mut audio_player: Option<StereoBridgePlayer> = None;
            let mut _capture_stream: Option<Capture71Stream> = None;
            let mut current_output_name: Option<String> = None;
            let mut current_provider = init_provider;
            let mut last_sim_state = SimRunState::Disconnected;
            let mut inactive_streak: u32 = 0;
            let mut overlay_actually_shown: Option<bool> = None;
            let mut standby_emit_counter: u32 = 0;
            let mut next_audio_retry = Instant::now();

            if init_provider == ProviderKind::WindowsLive {
                #[cfg(target_os = "windows")]
                {
                    let (stream_opt, pull) =
                        open_live_audio_capture(init_cfg.input_71_device_name.as_deref(), &shared);
                    let healthy_71 = stream_opt
                        .as_ref()
                        .map(|s| s.device_channels() >= 6)
                        .unwrap_or(false);
                    _capture_stream = stream_opt;
                    engine.switch_provider_kind(ProviderKind::WindowsLive, pull);
                    engine.set_audio_71_healthy(healthy_71);
                }
                #[cfg(not(target_os = "windows"))]
                {
                    engine.switch_provider_kind(ProviderKind::WindowsLive, None);
                    engine.set_audio_71_healthy(false);
                }
            }

            let tick_dur = Duration::from_secs_f64(1.0 / (TELEMETRY_HZ as f64));
            let mut next_deadline = Instant::now();

            loop {
                while let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        EngineCommand::SetBridgeConfig(cfg) => {
                            let prev_input = engine.bridge_config().input_71_device_name.clone();
                            let need_reopen_out = cfg.enabled
                                && !cfg.muted
                                && (audio_player.is_none()
                                    || current_output_name != cfg.output_device_name);

                            if !cfg.enabled || cfg.muted {
                                audio_player = None;
                                current_output_name = None;
                                if let Ok(mut st) = shared.status.lock() {
                                    st.active_output_device = None;
                                }
                            } else if need_reopen_out {
                                next_audio_retry = Instant::now();
                                match StereoBridgePlayer::start(cfg.output_device_name.as_deref()) {
                                    Ok(player) => {
                                        let dev_name = player.device_name().to_string();
                                        current_output_name = cfg.output_device_name.clone();
                                        audio_player = Some(player);
                                        if let Ok(mut st) = shared.status.lock() {
                                            st.active_output_device = Some(dev_name);
                                            st.last_error = None;
                                        }
                                    }
                                    Err(e) => {
                                        log::error!("Failed to start audio bridge output: {e}");
                                        audio_player = None;
                                        next_audio_retry = Instant::now() + Duration::from_secs(2);
                                        if let Ok(mut st) = shared.status.lock() {
                                            st.last_error = Some(format!("2.0 Output: {e}"));
                                        }
                                    }
                                }
                            }

                            if current_provider == ProviderKind::WindowsLive
                                && prev_input != cfg.input_71_device_name
                            {
                                let (stream_opt, pull) = open_live_audio_capture(
                                    cfg.input_71_device_name.as_deref(),
                                    &shared,
                                );
                                let healthy_71 = stream_opt
                                    .as_ref()
                                    .map(|s| s.device_channels() >= 6)
                                    .unwrap_or(false);
                                _capture_stream = stream_opt;
                                engine.switch_provider_kind(ProviderKind::WindowsLive, pull);
                                engine.set_audio_71_healthy(healthy_71);
                            }

                            engine.set_bridge_config(cfg);
                        }
                        EngineCommand::SetProvider(kind) => {
                            current_provider = kind;
                            if kind == ProviderKind::WindowsLive {
                                let pref_in = engine.bridge_config().input_71_device_name.clone();
                                let (stream_opt, pull) =
                                    open_live_audio_capture(pref_in.as_deref(), &shared);
                                let healthy_71 = stream_opt
                                    .as_ref()
                                    .map(|s| s.device_channels() >= 6)
                                    .unwrap_or(false);
                                _capture_stream = stream_opt;
                                engine.switch_provider_kind(ProviderKind::WindowsLive, pull);
                                engine.set_audio_71_healthy(healthy_71);
                            } else {
                                _capture_stream = None;
                                if let Ok(mut st) = shared.status.lock() {
                                    st.active_input_71_device = None;
                                    st.active_input_71_channels = 0;
                                    if kind == ProviderKind::Mock {
                                        st.active_replay_name = None;
                                    }
                                }
                                engine.switch_provider_kind(kind, None);
                                engine.set_audio_71_healthy(true);
                            }
                        }
                        EngineCommand::SetMockScenario(sc) => {
                            engine.set_mock_scenario(sc);
                        }
                        EngineCommand::ResetCalibration => {
                            engine.reset_calibration();
                        }
                        EngineCommand::StartRecording => {
                            let ts = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            let name = format!("session_{ts}");
                            match engine.start_recording(&shared.recordings_dir, &name) {
                                Ok(()) => {
                                    if let Ok(mut st) = shared.status.lock() {
                                        st.is_recording = true;
                                        st.recording_seconds = 0.0;
                                        st.last_error = None;
                                    }
                                }
                                Err(e) => {
                                    if let Ok(mut st) = shared.status.lock() {
                                        st.last_error = Some(format!("Record start failed: {e}"));
                                    }
                                }
                            }
                        }
                        EngineCommand::StopRecording => match engine.stop_recording() {
                            Ok(_) => {
                                if let Ok(mut st) = shared.status.lock() {
                                    st.is_recording = false;
                                    st.recording_seconds = 0.0;
                                }
                            }
                            Err(e) => {
                                if let Ok(mut st) = shared.status.lock() {
                                    st.is_recording = false;
                                    st.last_error = Some(format!("Record finalize failed: {e}"));
                                }
                            }
                        },
                        EngineCommand::LoadReplay(bundle_dir) => {
                            match engine.load_replay_bundle(&bundle_dir) {
                                Ok(()) => {
                                    current_provider = ProviderKind::Replay;
                                    _capture_stream = None;
                                    engine.set_audio_71_healthy(true);
                                    let bname = bundle_dir
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("replay")
                                        .to_string();
                                    if let Ok(mut st) = shared.status.lock() {
                                        st.provider = ProviderKind::Replay;
                                        st.active_replay_name = Some(bname);
                                        st.active_input_71_device = None;
                                        st.active_input_71_channels = 0;
                                        st.last_error = None;
                                    }
                                }
                                Err(e) => {
                                    if let Ok(mut st) = shared.status.lock() {
                                        st.last_error = Some(format!("Load replay failed: {e}"));
                                    }
                                }
                            }
                        }
                        EngineCommand::SeekReplay(tick) => {
                            engine.seek_replay(tick);
                        }
                        EngineCommand::SetReplayPaused(paused) => {
                            engine.set_replay_paused(paused);
                        }
                        EngineCommand::SetReplaySpeed(speed) => {
                            engine.set_replay_speed(speed);
                        }
                    }
                }

                let tick_out = engine.step();
                let sim_state = tick_out.snapshot.sim_state;
                let radar_active = tick_out.snapshot.radar_active;

                if sim_state != last_sim_state {
                    last_sim_state = sim_state;
                    if let Ok(mut st) = shared.status.lock() {
                        st.sim_state = sim_state;
                    }
                }

                let bridge_want_audio =
                    engine.bridge_config().enabled && !engine.bridge_config().muted;
                // Keep 7.1->2.0 audio bridge continuously alive in WindowsLive mode (even when iRacing
                // is in launcher/loading/menu!) so the user NEVER loses game sound!
                let should_silence_output =
                    sim_state == SimRunState::Disconnected && current_provider != ProviderKind::WindowsLive;

                if should_silence_output || !bridge_want_audio {
                    if audio_player.is_some() {
                        audio_player = None;
                        if let Ok(mut st) = shared.status.lock() {
                            st.active_output_device = None;
                        }
                    }
                } else if audio_player.is_none() && Instant::now() >= next_audio_retry {
                    let out_pref = engine.bridge_config().output_device_name.clone();
                    match StereoBridgePlayer::start(out_pref.as_deref()) {
                        Ok(player) => {
                            let dev_name = player.device_name().to_string();
                            current_output_name = out_pref;
                            audio_player = Some(player);
                            if let Ok(mut st) = shared.status.lock() {
                                st.active_output_device = Some(dev_name);
                                st.last_error = None;
                            }
                        }
                        Err(e) => {
                            next_audio_retry = Instant::now() + Duration::from_secs(2);
                            if let Ok(mut st) = shared.status.lock() {
                                st.last_error = Some(format!("2.0 Output: {e}"));
                            }
                        }
                    }
                }

                // Reconcile floating Overlay HUD visibility:
                // Always visible when overlay_edit_mode == true; otherwise strictly follows driving state!
                if radar_active {
                    inactive_streak = 0;
                } else {
                    inactive_streak = inactive_streak.saturating_add(1);
                }
                if let Some(app) = &app_handle {
                    let (user_wants_overlay, auto_hide, edit_mode) = shared
                        .status
                        .lock()
                        .map(|st| (st.overlay_visible, st.auto_hide_when_not_driving, st.overlay_edit_mode))
                        .unwrap_or((false, true, false));

                    let was_shown = overlay_actually_shown.unwrap_or(false);
                    let should_show = edit_mode
                        || (user_wants_overlay
                            && (!auto_hide || radar_active || (was_shown && inactive_streak < 20)));
                    if overlay_actually_shown != Some(should_show) {
                        if let Some(win) = app.get_webview_window("overlay") {
                            if should_show {
                                let _ = win.show();
                                let _ = win.set_always_on_top(true);
                                let _ = win.set_ignore_cursor_events(!edit_mode);
                            } else {
                                let _ = win.hide();
                            }
                        }
                        overlay_actually_shown = Some(should_show);
                    }
                }

                if let Some(rec_ticks) = engine.recording_ticks() {
                    if rec_ticks % 15 == 0 {
                        if let Ok(mut st) = shared.status.lock() {
                            st.recording_seconds = (rec_ticks as f64) / (TELEMETRY_HZ as f64);
                        }
                    }
                }

                if let Some(player) = audio_player.as_mut() {
                    player.push_stereo_48k(&tick_out.bridge_stereo_20);
                }

                let should_emit = if sim_state == SimRunState::Disconnected {
                    standby_emit_counter = (standby_emit_counter + 1) % 30;
                    standby_emit_counter == 1
                } else {
                    standby_emit_counter = 0;
                    true
                };

                if should_emit {
                    if let Some(app) = &app_handle {
                        let _ = app.emit("radar-frame", &tick_out.snapshot);
                    }
                    if ws_tx.receiver_count() > 0 {
                        if let Ok(json) = serde_json::to_string(&tick_out.snapshot) {
                            let _ = ws_tx.send(json);
                        }
                    }
                }

                next_deadline += tick_dur;
                let now = Instant::now();
                if next_deadline > now {
                    std::thread::sleep(next_deadline - now);
                } else {
                    next_deadline = now;
                }
            }
        })
        .expect("failed to spawn isonic-engine-60hz thread");
}

#[tauri::command]
fn get_status(state: State<'_, Arc<SharedState>>) -> AppStatus {
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn list_audio_devices() -> (Vec<AudioDeviceInfo>, Vec<AudioDeviceInfo>) {
    (list_output_devices(), list_input_devices())
}

#[tauri::command]
fn list_recordings(state: State<'_, Arc<SharedState>>) -> Vec<ReplayBundleInfo> {
    list_replay_bundles(&state.recordings_dir)
}

#[tauri::command]
fn start_recording(state: State<'_, Arc<SharedState>>) -> AppStatus {
    let _ = state.cmd_tx.send(EngineCommand::StartRecording);
    {
        let mut st = state.status.lock().unwrap();
        st.is_recording = true;
        st.recording_seconds = 0.0;
    }
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn stop_recording(state: State<'_, Arc<SharedState>>) -> AppStatus {
    let _ = state.cmd_tx.send(EngineCommand::StopRecording);
    {
        let mut st = state.status.lock().unwrap();
        st.is_recording = false;
    }
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn load_replay_bundle(state: State<'_, Arc<SharedState>>, path: String) -> AppStatus {
    let _ = state
        .cmd_tx
        .send(EngineCommand::LoadReplay(PathBuf::from(&path)));
    {
        let mut st = state.status.lock().unwrap();
        st.provider = ProviderKind::Replay;
        st.active_replay_name = PathBuf::from(&path)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string());
    }
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn seek_replay(state: State<'_, Arc<SharedState>>, tick: usize) {
    let _ = state.cmd_tx.send(EngineCommand::SeekReplay(tick));
}

#[tauri::command]
fn set_replay_paused(state: State<'_, Arc<SharedState>>, paused: bool) {
    let _ = state.cmd_tx.send(EngineCommand::SetReplayPaused(paused));
}

#[tauri::command]
fn set_replay_speed(state: State<'_, Arc<SharedState>>, speed: f32) {
    let _ = state.cmd_tx.send(EngineCommand::SetReplaySpeed(speed));
}

#[tauri::command]
fn set_bridge_config(state: State<'_, Arc<SharedState>>, config: BridgeConfig) -> AppStatus {
    {
        let mut st = state.status.lock().unwrap();
        st.bridge_config = config.clone();
    }
    save_persisted_settings(&state);
    let _ = state.cmd_tx.send(EngineCommand::SetBridgeConfig(config));
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn auto_bind_audio(state: State<'_, Arc<SharedState>>) -> AppStatus {
    let (rec_in, rec_out) = vbcable::recommend_audio_binding();
    let cfg = {
        let mut st = state.status.lock().unwrap();
        if let Some(i) = rec_in {
            st.bridge_config.input_71_device_name = Some(i);
        }
        if let Some(o) = rec_out {
            st.bridge_config.output_device_name = Some(o);
        }
        st.bridge_config.enabled = true;
        st.bridge_config.clone()
    };
    save_persisted_settings(&state);
    let _ = state.cmd_tx.send(EngineCommand::SetBridgeConfig(cfg));
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn set_provider(state: State<'_, Arc<SharedState>>, provider: ProviderKind) -> AppStatus {
    {
        let mut st = state.status.lock().unwrap();
        st.provider = provider;
    }
    let _ = state.cmd_tx.send(EngineCommand::SetProvider(provider));
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn set_mock_scenario(state: State<'_, Arc<SharedState>>, scenario: MockScenario) -> AppStatus {
    {
        let mut st = state.status.lock().unwrap();
        st.scenario = scenario;
    }
    let _ = state.cmd_tx.send(EngineCommand::SetMockScenario(scenario));
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn reset_calibration(state: State<'_, Arc<SharedState>>) {
    let _ = state.cmd_tx.send(EngineCommand::ResetCalibration);
}

#[tauri::command]
fn toggle_overlay(state: State<'_, Arc<SharedState>>, visible: bool) -> AppStatus {
    let mut st = state.status.lock().unwrap();
    st.overlay_visible = visible;
    st.clone()
}

#[tauri::command]
fn set_overlay_click_through(
    app: AppHandle,
    state: State<'_, Arc<SharedState>>,
    enabled: bool,
) -> AppStatus {
    if let Some(win) = app.get_webview_window("overlay") {
        let _ = win.set_ignore_cursor_events(enabled);
    }
    let mut st = state.status.lock().unwrap();
    st.overlay_click_through = enabled;
    st.overlay_edit_mode = !enabled;
    let _ = app.emit("overlay-edit-mode-changed", st.overlay_edit_mode);
    st.clone()
}

#[tauri::command]
fn set_overlay_edit_mode(
    app: AppHandle,
    state: State<'_, Arc<SharedState>>,
    editing: bool,
) -> AppStatus {
    apply_overlay_edit_mode(&app, &state, editing)
}

#[tauri::command]
fn set_auto_hide_standby(state: State<'_, Arc<SharedState>>, enabled: bool) -> AppStatus {
    {
        let mut st = state.status.lock().unwrap();
        st.auto_hide_when_not_driving = enabled;
    }
    save_persisted_settings(&state);
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn set_overlay_size(app: AppHandle, state: State<'_, Arc<SharedState>>, size: u32) -> AppStatus {
    let clamped = size.clamp(200, 620);
    if let Some(win) = app.get_webview_window("overlay") {
        let _ = win.set_size(LogicalSize::new(clamped as f64, clamped as f64));
    }
    {
        let mut st = state.status.lock().unwrap();
        st.overlay_layout.size = clamped;
    }
    save_persisted_settings(&state);
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn center_overlay(app: AppHandle, state: State<'_, Arc<SharedState>>) -> AppStatus {
    let sz = state.status.lock().unwrap().overlay_layout.size;
    if let Some(win) = app.get_webview_window("overlay") {
        if let Some((x, y)) = place_overlay_top_center(&win, sz) {
            if let Ok(mut st) = state.status.lock() {
                st.overlay_layout.x = Some(x);
                st.overlay_layout.y = Some(y);
            }
        }
    }
    save_persisted_settings(&state);
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn get_vbcable_status(app: AppHandle) -> vbcable::VirtualCableStatus {
    vbcable::detect_virtual_cable(&app)
}

#[tauri::command]
async fn install_virtual_cable(
    app: AppHandle,
    state: State<'_, Arc<SharedState>>,
) -> Result<String, String> {
    let app_clone = app.clone();
    let msg = tokio::task::spawn_blocking(move || vbcable::install_virtual_cable(&app_clone))
        .await
        .map_err(|e| format!("Installer task error: {e}"))??;

    // Immediately auto-bind newly configured 7.1 input + real 2.0 headphone output!
    let (rec_in, rec_out) = vbcable::recommend_audio_binding();
    let cfg = {
        let mut st = state.status.lock().unwrap();
        if let Some(i) = rec_in {
            st.bridge_config.input_71_device_name = Some(i);
        }
        if let Some(o) = rec_out {
            st.bridge_config.output_device_name = Some(o);
        }
        st.bridge_config.enabled = true;
        st.bridge_config.clone()
    };
    save_persisted_settings(&state);
    let _ = state.cmd_tx.send(EngineCommand::SetBridgeConfig(cfg));
    Ok(msg)
}

#[tauri::command]
fn open_sound_panel(tab: u8) -> Result<(), String> {
    vbcable::open_sound_panel(tab)
}

fn build_shared_state(
    cmd_tx: std::sync::mpsc::Sender<EngineCommand>,
    overlay_visible: bool,
    debug_mode: bool,
) -> Arc<SharedState> {
    let root = default_data_root();
    let recordings_dir = root.join("recordings");
    let settings_path = root.join("isonic_settings.json");
    let persisted = load_persisted_settings(&settings_path, debug_mode);
    let init_provider = default_provider_for_launch(debug_mode);
    let init_sim_state = if init_provider == ProviderKind::WindowsLive {
        SimRunState::Disconnected
    } else {
        SimRunState::ActiveDriving
    };

    Arc::new(SharedState {
        cmd_tx,
        status: Mutex::new(AppStatus {
            debug_mode,
            edit_hotkey: OVERLAY_EDIT_HOTKEY_LABEL.to_string(),
            provider: init_provider,
            sim_state: init_sim_state,
            scenario: MockScenario::FullCycle,
            bridge_config: persisted.bridge_config,
            overlay_layout: persisted.overlay_layout,
            active_output_device: None,
            active_input_71_device: None,
            active_input_71_channels: 0,
            is_recording: false,
            recording_seconds: 0.0,
            active_replay_name: None,
            recordings_dir: recordings_dir.to_string_lossy().to_string(),
            ws_url: format!("ws://{WS_BIND_ADDR}"),
            overlay_visible,
            overlay_click_through: true,
            overlay_edit_mode: false,
            auto_hide_when_not_driving: persisted.auto_hide_when_not_driving,
            windows_live_supported: cfg!(target_os = "windows"),
            last_error: None,
        }),
        recordings_dir,
        settings_path,
    })
}

pub fn run_headless_server() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let flags = parse_launch_flags();
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    let (ws_tx, _) = broadcast::channel::<String>(32);
    let shared = build_shared_state(cmd_tx, false, flags.debug_mode);

    spawn_ws_server(ws_tx.clone(), Arc::clone(&shared));
    spawn_engine_loop(None, ws_tx, cmd_rx, shared);

    println!("iSonicRadar headless engine running on ws://{WS_BIND_ADDR} (Ctrl+C to stop)");
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}

pub fn run() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let flags = parse_launch_flags();
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    let (ws_tx, _) = broadcast::channel::<String>(32);
    let shared = build_shared_state(cmd_tx, true, flags.debug_mode);

    let ws_tx_for_setup = ws_tx.clone();
    let shared_for_setup = Arc::clone(&shared);
    let mut cmd_rx_opt = Some(cmd_rx);
    let initial_replay = flags.initial_replay.clone();
    let debug_mode = flags.debug_mode;

    tauri::Builder::default()
        .manage(Arc::clone(&shared))
        .setup(move |app| {
            let handle = app.handle().clone();

            // 1. Build System Tray icon & menu (background production app!)
            let item_settings = MenuItem::with_id(app, "open_settings", "⚙ 打开设置 (Settings)", true, None::<&str>)?;
            let item_edit_hud = MenuItem::with_id(
                app,
                "toggle_edit_hud",
                format!("✏ 编辑雷达布局 ({OVERLAY_EDIT_HOTKEY_LABEL})"),
                true,
                None::<&str>,
            )?;
            let item_toggle_hud = MenuItem::with_id(app, "toggle_hud", "👁 显示/隐藏雷达", true, None::<&str>)?;
            let item_toggle_mute = MenuItem::with_id(app, "toggle_mute", "🔇 静音/恢复音频桥接", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let item_quit = MenuItem::with_id(app, "quit", "❌ 退出 iSonicRadar", true, None::<&str>)?;

            let tray_menu = Menu::with_items(
                app,
                &[
                    &item_settings,
                    &item_edit_hud,
                    &item_toggle_hud,
                    &item_toggle_mute,
                    &sep,
                    &item_quit,
                ],
            )?;

            let tray_icon_img = app.default_window_icon().cloned();

            let st_for_tray = Arc::clone(&shared_for_setup);
            let mut tray_builder = TrayIconBuilder::with_id("isonic-tray")
                .menu(&tray_menu)
                .tooltip("iSonicRadar — 7.1 Spatial Audio Radar (Right-click for Settings)")
                .show_menu_on_left_click(cfg!(target_os = "macos"));
            if let Some(img) = tray_icon_img {
                tray_builder = tray_builder.icon(img);
            }
            let _tray = tray_builder
                .on_menu_event(move |app_h, event| match event.id.as_ref() {
                    "open_settings" => show_settings_window(app_h),
                    "toggle_edit_hud" => {
                        let next = !st_for_tray.status.lock().unwrap().overlay_edit_mode;
                        let _ = apply_overlay_edit_mode(app_h, &st_for_tray, next);
                    }
                    "toggle_hud" => {
                        let mut st = st_for_tray.status.lock().unwrap();
                        st.overlay_visible = !st.overlay_visible;
                    }
                    "toggle_mute" => {
                        let cfg = {
                            let mut st = st_for_tray.status.lock().unwrap();
                            st.bridge_config.muted = !st.bridge_config.muted;
                            st.bridge_config.clone()
                        };
                        save_persisted_settings(&st_for_tray);
                        let _ = st_for_tray.cmd_tx.send(EngineCommand::SetBridgeConfig(cfg));
                    }
                    "quit" => {
                        let _ = st_for_tray.cmd_tx.send(EngineCommand::StopRecording);
                        save_persisted_settings(&st_for_tray);
                        app_h.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        #[cfg(not(target_os = "macos"))]
                        show_settings_window(tray.app_handle());
                        #[cfg(target_os = "macos")]
                        let _ = tray;
                    }
                })
                .build(app)?;

            // 2. Configure Overlay window: Top-Center default position, click-through when locked!
            if let Some(overlay_win) = app.get_webview_window("overlay") {
                let layout = shared_for_setup.status.lock().unwrap().overlay_layout.clone();
                let _ = overlay_win.set_size(LogicalSize::new(
                    layout.size as f64,
                    layout.size as f64,
                ));
                let _ = overlay_win.set_ignore_cursor_events(true);

                if let (Some(x), Some(y)) = (layout.x, layout.y) {
                    let _ = overlay_win.set_position(PhysicalPosition::new(x, y));
                } else if let Some((x, y)) = place_overlay_top_center(&overlay_win, layout.size) {
                    if let Ok(mut st) = shared_for_setup.status.lock() {
                        st.overlay_layout.x = Some(x);
                        st.overlay_layout.y = Some(y);
                    }
                }

                let st_for_overlay = Arc::clone(&shared_for_setup);
                let overlay_for_events = overlay_win.clone();
                overlay_win.on_window_event(move |event| match event {
                    WindowEvent::Moved(pos) => {
                        if let Ok(mut st) = st_for_overlay.status.lock() {
                            st.overlay_layout.x = Some(pos.x);
                            st.overlay_layout.y = Some(pos.y);
                        }
                        save_persisted_settings(&st_for_overlay);
                    }
                    WindowEvent::Resized(phys_size) => {
                        let scale = overlay_for_events.scale_factor().unwrap_or(1.0);
                        let logical_min =
                            ((phys_size.width.min(phys_size.height) as f64) / scale).round() as u32;
                        let clamped = logical_min.clamp(200, 620);
                        if let Ok(mut st) = st_for_overlay.status.lock() {
                            st.overlay_layout.size = clamped;
                        }
                        save_persisted_settings(&st_for_overlay);
                    }
                    _ => {}
                });
            }

            // 3. Main Settings window behavior:
            //    - Production mode: hidden on startup (lives in System Tray); clicking X hides back to Tray!
            //    - Debug mode (`--debug` / `--dev` / `--replay`): expands to full 1220x780 Dev Studio and shows immediately!
            if let Some(main_win) = app.get_webview_window("main") {
                if debug_mode {
                    let _ = main_win.set_title("iSonicRadar — Dev & Replay Studio (--debug)");
                    let _ = main_win.set_resizable(true);
                    let _ = main_win.set_size(LogicalSize::new(1220.0, 780.0));
                    let _ = main_win.center();
                    let _ = main_win.show();
                    let _ = main_win.set_focus();
                } else {
                    let _ = main_win.set_title("iSonicRadar");
                    let _ = main_win.set_resizable(false);
                    let _ = main_win.set_size(LogicalSize::new(680.0, 520.0));
                    let _ = main_win.center();
                    // Keep hidden in tray on boot!
                    let _ = main_win.hide();
                }

                let main_for_close = main_win.clone();
                let exit_handle = handle.clone();
                let st_for_close = Arc::clone(&shared_for_setup);
                main_win.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        if !debug_mode {
                            // Production mode: hide back to System Tray instead of quitting!
                            api.prevent_close();
                            let _ = main_for_close.hide();
                            save_persisted_settings(&st_for_close);
                        } else {
                            let _ = st_for_close.cmd_tx.send(EngineCommand::StopRecording);
                            save_persisted_settings(&st_for_close);
                            exit_handle.exit(0);
                        }
                    }
                });
            }

            // 4. Register native Windows Global Hotkey (`Alt+Shift+R`) for in-game Overlay Edit Mode
            #[cfg(target_os = "windows")]
            spawn_windows_global_hotkey(handle.clone(), Arc::clone(&shared_for_setup));

            // 5. Start WebSocket & 60Hz Engine loop
            spawn_ws_server(ws_tx_for_setup.clone(), Arc::clone(&shared_for_setup));
            if let Some(rx) = cmd_rx_opt.take() {
                spawn_engine_loop(Some(handle), ws_tx_for_setup, rx, Arc::clone(&shared_for_setup));
            }
            if let Some(rep_path) = initial_replay {
                let _ = shared_for_setup.cmd_tx.send(EngineCommand::LoadReplay(rep_path));
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            list_audio_devices,
            list_recordings,
            start_recording,
            stop_recording,
            load_replay_bundle,
            seek_replay,
            set_replay_paused,
            set_replay_speed,
            set_bridge_config,
            auto_bind_audio,
            set_provider,
            set_mock_scenario,
            reset_calibration,
            toggle_overlay,
            set_overlay_click_through,
            set_overlay_edit_mode,
            set_auto_hide_standby,
            set_overlay_size,
            center_overlay,
            get_vbcable_status,
            install_virtual_cable,
            open_sound_panel
        ])
        .run(tauri::generate_context!())
        .expect("error while running iSonicRadar Tauri application");
}
