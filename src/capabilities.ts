import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

/**
 * What the active keyboard transport supports. The AK820 Pro's hardware
 * Mac/Win switch changes its USB personality: in Win mode the keyboard
 * speaks a write-only vendor protocol, so telemetry reads, write-verify
 * round-trips, FN-layer remaps and macro upload are unavailable.
 */
export interface Capabilities {
  win_native: boolean;
  can_read_device_info: boolean;
  can_read_back: boolean;
  can_fn_layer: boolean;
  can_macros: boolean;
  can_tft_builtin: boolean;
  can_clock_sync: boolean;
}

/** Optimistic defaults (Mac-mode semantics) used until the backend answers. */
export const DEFAULT_CAPABILITIES: Capabilities = {
  win_native: false,
  can_read_device_info: true,
  can_read_back: true,
  can_fn_layer: true,
  can_macros: true,
  can_tft_builtin: true,
  can_clock_sync: false,
};

let cached: Capabilities | null = null;

export async function getCapabilities(): Promise<Capabilities> {
  if (cached) return cached;
  try {
    cached = await invoke<Capabilities>("get_capabilities");
    return cached;
  } catch {
    // Device not connected (or transient error) — report defaults but
    // don't cache, so a later call retries.
    return DEFAULT_CAPABILITIES;
  }
}

/** React hook: resolves once per session (cached across views). */
export function useCapabilities(): Capabilities {
  const [caps, setCaps] = useState<Capabilities>(cached ?? DEFAULT_CAPABILITIES);
  useEffect(() => {
    let alive = true;
    void getCapabilities().then((c) => {
      if (alive) setCaps(c);
    });
    return () => {
      alive = false;
    };
  }, []);
  return caps;
}
