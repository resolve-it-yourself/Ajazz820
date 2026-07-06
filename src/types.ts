export interface DeviceInfo {
  vid: number;
  pid: number;
  interface: number;
  usage_page: number;
  usage: number;
  manufacturer: string | null;
  product: string | null;
  serial: string | null;
  path: string;
}

export interface ProbeReport {
  connected: boolean;
  interface: number;
  product: string | null;
  firmware_version: string | null;
}

export interface LightingModeInfo {
  name: string;
  supports_direction: boolean;
  directions: string[];
}

export type Direction = "left" | "down" | "up" | "right";

export interface LightingConfig {
  mode: string;
  color: string;
  secondary?: string | null;
  color_mode: number;
  effect_mode_type: number;
  brightness: number;
  speed: number;
  direction: Direction;
}

export interface LedColor {
  led_id: number;
  red: number;
  green: number;
  blue: number;
}

export interface CustomLedMap {
  leds: LedColor[];
}
