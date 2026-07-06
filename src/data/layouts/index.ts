/**
 * Layout registry — ISO-DE only in this Windows-focused build.
 */

import { ISO_DE_LAYOUT } from "./iso-de";
import type { KeyboardLayout, LayoutId } from "./types";

export type { KeyboardLayout, LayoutId, PhysicalKey } from "./types";
export { ISO_DE_LAYOUT, ISO_DE_LAYOUT_ROWS, ISO_DE_LAYOUT_SLOTS } from "./iso-de";

export const LAYOUTS: Partial<Record<LayoutId, KeyboardLayout>> = {
  "iso-de": ISO_DE_LAYOUT,
};

export const DEFAULT_LAYOUT_ID: LayoutId = "iso-de";

export const REGISTERED_LAYOUTS: KeyboardLayout[] = Object.values(LAYOUTS).filter(
  (l): l is KeyboardLayout => l !== undefined,
);

export function resolveLayout(id: LayoutId | undefined | null): KeyboardLayout {
  if (id && LAYOUTS[id]) return LAYOUTS[id] as KeyboardLayout;
  return LAYOUTS[DEFAULT_LAYOUT_ID] as KeyboardLayout;
}
