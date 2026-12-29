import { useCallback, useEffect, useState } from "react";
import { emit, listen } from "@tauri-apps/api/event";
import { DEFAULT_OVERLAY_CONFIG, type OverlayConfig } from "../types/radar";

const STORAGE_KEY = "isonic_overlay_config_v1";

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function loadConfig(): OverlayConfig {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return DEFAULT_OVERLAY_CONFIG;
    return { ...DEFAULT_OVERLAY_CONFIG, ...JSON.parse(raw) };
  } catch {
    return DEFAULT_OVERLAY_CONFIG;
  }
}

export function useOverlayConfig() {
  const [config, setConfig] = useState<OverlayConfig>(() => loadConfig());

  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === STORAGE_KEY && e.newValue) {
        try {
          setConfig({ ...DEFAULT_OVERLAY_CONFIG, ...JSON.parse(e.newValue) });
        } catch {
          // ignore
        }
      }
    };
    window.addEventListener("storage", onStorage);

    let unlisten: (() => void) | null = null;
    if (isTauriRuntime()) {
      listen<OverlayConfig>("overlay-config-changed", (ev) => {
        setConfig(ev.payload);
      })
        .then((fn) => {
          unlisten = fn;
        })
        .catch(() => {});
    }

    return () => {
      window.removeEventListener("storage", onStorage);
      if (unlisten) unlisten();
    };
  }, []);

  const updateConfig = useCallback((partial: Partial<OverlayConfig>) => {
    setConfig((prev) => {
      const next = { ...prev, ...partial };
      try {
        window.localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
      } catch {
        // ignore
      }
      if (isTauriRuntime()) {
        emit("overlay-config-changed", next).catch(() => {});
      }
      return next;
    });
  }, []);

  return { overlayConfig: config, updateOverlayConfig: updateConfig };
}
