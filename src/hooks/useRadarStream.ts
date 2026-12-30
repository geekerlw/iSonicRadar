import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  AppStatus,
  AudioDeviceInfo,
  BridgeConfig,
  MockScenario,
  ProviderKind,
  RadarSnapshot,
  ReplayBundleInfo,
  VirtualCableStatus,
} from "../types/radar";

const DEFAULT_WS_URL = "ws://127.0.0.1:17420";

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

const DEFAULT_STATUS: AppStatus = {
  debug_mode: false,
  edit_hotkey: "Alt+Shift+R",
  provider: "windows_live",
  sim_state: "disconnected",
  scenario: "full_cycle",
  bridge_config: {
    enabled: true,
    muted: true,
    downmix_mode: "binaural_headphone",
    master_gain: 0.75,
    opponent_boost: 0.25,
    output_device_name: null,
    input_71_device_name: null,
  },
  overlay_layout: {
    x: null,
    y: null,
    size: 320,
  },
  active_output_device: null,
  active_input_71_device: null,
  active_input_71_channels: 0,
  is_recording: false,
  recording_seconds: 0,
  active_replay_name: null,
  recordings_dir: "recordings",
  ws_url: DEFAULT_WS_URL,
  overlay_visible: true,
  overlay_click_through: true,
  overlay_edit_mode: false,
  auto_hide_when_not_driving: true,
  windows_live_supported: false,
  last_error: null,
};

export function useRadarStream() {
  const [snapshot, setSnapshot] = useState<RadarSnapshot | null>(null);
  const [status, setStatus] = useState<AppStatus>(DEFAULT_STATUS);
  const [outputDevices, setOutputDevices] = useState<AudioDeviceInfo[]>([]);
  const [inputDevices, setInputDevices] = useState<AudioDeviceInfo[]>([]);
  const [recordings, setRecordings] = useState<ReplayBundleInfo[]>([]);
  const [vbcable, setVbcable] = useState<VirtualCableStatus | null>(null);
  const [vbcableMessage, setVbcableMessage] = useState<string | null>(null);
  const [installingDriver, setInstallingDriver] = useState(false);
  const [connected, setConnected] = useState(false);
  const [transport, setTransport] = useState<"tauri" | "websocket">("tauri");

  const wsRef = useRef<WebSocket | null>(null);

  const refreshRecordings = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      const list = await invoke<ReplayBundleInfo[]>("list_recordings");
      setRecordings(list);
    } catch {
      // ignore
    }
  }, []);

  useEffect(() => {
    const inTauri = isTauriRuntime();
    setTransport(inTauri ? "tauri" : "websocket");

    if (inTauri) {
      let unlisten: (() => void) | null = null;
      let unlistenEdit: (() => void) | null = null;
      let cancelled = false;

      invoke<AppStatus>("get_status")
        .then((st) => {
          if (!cancelled) setStatus(st);
        })
        .catch(() => {});

      invoke<[AudioDeviceInfo[], AudioDeviceInfo[]]>("list_audio_devices")
        .then(([outs, ins]) => {
          if (!cancelled) {
            setOutputDevices(outs);
            setInputDevices(ins);
          }
        })
        .catch(() => {});

      invoke<ReplayBundleInfo[]>("list_recordings")
        .then((list) => {
          if (!cancelled) setRecordings(list);
        })
        .catch(() => {});

      invoke<VirtualCableStatus>("get_vbcable_status")
        .then((vc) => {
          if (!cancelled) setVbcable(vc);
        })
        .catch(() => {});

      const poll = window.setInterval(() => {
        invoke<AppStatus>("get_status")
          .then((st) => {
            if (!cancelled) setStatus(st);
          })
          .catch(() => {});
      }, 1000);

      listen<RadarSnapshot>("radar-frame", (event) => {
        if (!cancelled) {
          setConnected(true);
          setSnapshot(event.payload);
        }
      })
        .then((fn) => {
          unlisten = fn;
        })
        .catch(() => {});

      listen<boolean>("overlay-edit-mode-changed", (event) => {
        if (!cancelled) {
          setStatus((prev) => ({
            ...prev,
            overlay_edit_mode: event.payload,
            overlay_click_through: !event.payload,
          }));
        }
      })
        .then((fn) => {
          unlistenEdit = fn;
        })
        .catch(() => {});

      return () => {
        cancelled = true;
        window.clearInterval(poll);
        if (unlisten) unlisten();
        if (unlistenEdit) unlistenEdit();
      };
    }

    // Fallback WebSocket mode for browser dev (`npm run dev`) & OBS Browser Source!
    let timer: number | undefined;
    let alive = true;

    const connectWs = () => {
      if (!alive) return;
      const ws = new WebSocket(DEFAULT_WS_URL);
      wsRef.current = ws;

      ws.onopen = () => {
        if (alive) setConnected(true);
      };
      ws.onmessage = (ev) => {
        if (!alive) return;
        try {
          const frame = JSON.parse(ev.data) as RadarSnapshot;
          setSnapshot(frame);
        } catch {
          // ignore
        }
      };
      ws.onclose = () => {
        if (!alive) return;
        setConnected(false);
        timer = window.setTimeout(connectWs, 1200);
      };
      ws.onerror = () => ws.close();
    };

    connectWs();
    return () => {
      alive = false;
      if (timer) window.clearTimeout(timer);
      wsRef.current?.close();
    };
  }, []);

  const updateBridgeConfig = useCallback(async (next: BridgeConfig) => {
    setStatus((prev) => ({ ...prev, bridge_config: next }));
    if (isTauriRuntime()) {
      const updated = await invoke<AppStatus>("set_bridge_config", { config: next });
      setStatus(updated);
    } else if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(JSON.stringify({ cmd: "set_bridge_config", config: next }));
    }
  }, []);

  const setProvider = useCallback(async (provider: ProviderKind) => {
    setStatus((prev) => ({ ...prev, provider }));
    if (isTauriRuntime()) {
      const updated = await invoke<AppStatus>("set_provider", { provider });
      setStatus(updated);
    } else if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(JSON.stringify({ cmd: "set_provider", provider }));
    }
  }, []);

  const setScenario = useCallback(async (scenario: MockScenario) => {
    setStatus((prev) => ({ ...prev, scenario }));
    if (isTauriRuntime()) {
      const updated = await invoke<AppStatus>("set_mock_scenario", { scenario });
      setStatus(updated);
    } else if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(JSON.stringify({ cmd: "set_mock_scenario", scenario }));
    }
  }, []);

  const resetCalibration = useCallback(async () => {
    if (isTauriRuntime()) {
      await invoke("reset_calibration");
    } else if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(JSON.stringify({ cmd: "reset_calibration" }));
    }
  }, []);

  const toggleRecording = useCallback(
    async (start: boolean) => {
      if (isTauriRuntime()) {
        const updated = await invoke<AppStatus>(start ? "start_recording" : "stop_recording");
        setStatus(updated);
        if (!start) {
          window.setTimeout(() => refreshRecordings(), 250);
        }
      } else if (wsRef.current?.readyState === WebSocket.OPEN) {
        wsRef.current.send(
          JSON.stringify({ cmd: start ? "start_recording" : "stop_recording" }),
        );
      }
    },
    [refreshRecordings],
  );

  const loadReplay = useCallback(async (path: string) => {
    if (isTauriRuntime()) {
      const updated = await invoke<AppStatus>("load_replay_bundle", { path });
      setStatus(updated);
    } else if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(JSON.stringify({ cmd: "load_replay", path }));
    }
  }, []);

  const seekReplay = useCallback(async (tick: number) => {
    const safeTick = Math.max(0, Math.round(tick));
    if (isTauriRuntime()) {
      await invoke("seek_replay", { tick: safeTick });
    } else if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(JSON.stringify({ cmd: "seek_replay", tick: safeTick }));
    }
  }, []);

  const setReplayPaused = useCallback(async (paused: boolean) => {
    if (isTauriRuntime()) {
      await invoke("set_replay_paused", { paused });
    } else if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(JSON.stringify({ cmd: "set_replay_paused", paused }));
    }
  }, []);

  const setReplaySpeed = useCallback(async (speed: number) => {
    if (isTauriRuntime()) {
      await invoke("set_replay_speed", { speed });
    } else if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(JSON.stringify({ cmd: "set_replay_speed", speed }));
    }
  }, []);

  const toggleOverlay = useCallback(async (visible: boolean) => {
    if (!isTauriRuntime()) return;
    const updated = await invoke<AppStatus>("toggle_overlay", { visible });
    setStatus(updated);
  }, []);

  const setClickThrough = useCallback(async (enabled: boolean) => {
    if (!isTauriRuntime()) return;
    const updated = await invoke<AppStatus>("set_overlay_click_through", { enabled });
    setStatus(updated);
  }, []);

  const setOverlayEditMode = useCallback(async (editing: boolean) => {
    setStatus((prev) => ({
      ...prev,
      overlay_edit_mode: editing,
      overlay_click_through: !editing,
    }));
    if (!isTauriRuntime()) return;
    const updated = await invoke<AppStatus>("set_overlay_edit_mode", { editing });
    setStatus(updated);
  }, []);

  const autoBindAudio = useCallback(async () => {
    if (!isTauriRuntime()) return;
    const updated = await invoke<AppStatus>("auto_bind_audio");
    setStatus(updated);
  }, []);

  const setAutoHideStandby = useCallback(async (enabled: boolean) => {
    setStatus((prev) => ({ ...prev, auto_hide_when_not_driving: enabled }));
    if (!isTauriRuntime()) return;
    const updated = await invoke<AppStatus>("set_auto_hide_standby", { enabled });
    setStatus(updated);
  }, []);

  const setOverlaySize = useCallback(async (size: number) => {
    setStatus((prev) => ({
      ...prev,
      overlay_layout: { ...prev.overlay_layout, size },
    }));
    if (!isTauriRuntime()) return;
    const updated = await invoke<AppStatus>("set_overlay_size", { size });
    setStatus(updated);
  }, []);

  const centerOverlay = useCallback(async () => {
    if (!isTauriRuntime()) return;
    const updated = await invoke<AppStatus>("center_overlay");
    setStatus(updated);
  }, []);

  const refreshDevices = useCallback(async () => {
    if (!isTauriRuntime()) return;
    const [outs, ins] = await invoke<[AudioDeviceInfo[], AudioDeviceInfo[]]>("list_audio_devices");
    setOutputDevices(outs);
    setInputDevices(ins);
    try {
      const vc = await invoke<VirtualCableStatus>("get_vbcable_status");
      setVbcable(vc);
    } catch {
      // ignore
    }
  }, []);

  const installVirtualCable = useCallback(async () => {
    if (!isTauriRuntime() || installingDriver) return;
    setInstallingDriver(true);
    setVbcableMessage(null);
    try {
      const msg = await invoke<string>("install_virtual_cable");
      setVbcableMessage(msg);
      await refreshDevices();
    } catch (err) {
      setVbcableMessage(String(err));
    } finally {
      setInstallingDriver(false);
    }
  }, [installingDriver, refreshDevices]);

  const openSoundPanel = useCallback(async (tab: 0 | 1) => {
    if (!isTauriRuntime()) return;
    try {
      await invoke("open_sound_panel", { tab });
    } catch (err) {
      setVbcableMessage(String(err));
    }
  }, []);

  return {
    snapshot,
    status,
    outputDevices,
    inputDevices,
    recordings,
    vbcable,
    vbcableMessage,
    installingDriver,
    connected,
    transport,
    isTauri: isTauriRuntime(),
    updateBridgeConfig,
    setProvider,
    setScenario,
    resetCalibration,
    toggleRecording,
    loadReplay,
    seekReplay,
    setReplayPaused,
    setReplaySpeed,
    refreshRecordings,
    toggleOverlay,
    setClickThrough,
    setOverlayEditMode,
    autoBindAudio,
    setAutoHideStandby,
    setOverlaySize,
    centerOverlay,
    refreshDevices,
    installVirtualCable,
    openSoundPanel,
  };
}
