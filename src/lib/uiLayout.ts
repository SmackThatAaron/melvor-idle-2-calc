import { isTauriRuntime, setWebviewZoom } from "./ipc";

export interface UiDisplayPreferences {
  /** Global UI zoom factor (0.75 = 75% .. 2.0 = 200%). */
  zoom: number;
  /** Sidebar width in CSS pixels (180 .. 440). */
  sidebarWidth: number;
  /** When true, main workspace expands to full viewport width instead of 1640px max-width. */
  fullWidth: boolean;
}

export const UI_ZOOM_MIN = 0.75;
export const UI_ZOOM_MAX = 2.0;
export const UI_ZOOM_STEP = 0.1;
export const UI_ZOOM_PRESETS = [0.9, 1.0, 1.15, 1.25, 1.4, 1.6] as const;

export const SIDEBAR_WIDTH_MIN = 180;
export const SIDEBAR_WIDTH_MAX = 440;
export const SIDEBAR_WIDTH_DEFAULT = 236;

export const DEFAULT_UI_DISPLAY_PREFS: UiDisplayPreferences = {
  zoom: 1.0,
  sidebarWidth: SIDEBAR_WIDTH_DEFAULT,
  fullWidth: true,
};

const STORAGE_KEY = "mi2.ui.displayPrefs.v1";

export function clampUiZoom(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_UI_DISPLAY_PREFS.zoom;
  const clamped = Math.min(UI_ZOOM_MAX, Math.max(UI_ZOOM_MIN, value));
  return Math.round(clamped * 100) / 100;
}

export function clampSidebarWidth(value: number): number {
  if (!Number.isFinite(value)) return SIDEBAR_WIDTH_DEFAULT;
  return Math.round(Math.min(SIDEBAR_WIDTH_MAX, Math.max(SIDEBAR_WIDTH_MIN, value)));
}

export function loadUiDisplayPreferences(): UiDisplayPreferences {
  if (typeof window === "undefined") return { ...DEFAULT_UI_DISPLAY_PREFS };
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return { ...DEFAULT_UI_DISPLAY_PREFS };
    const parsed = JSON.parse(raw) as Partial<UiDisplayPreferences>;
    return {
      zoom:
        typeof parsed.zoom === "number"
          ? clampUiZoom(parsed.zoom)
          : DEFAULT_UI_DISPLAY_PREFS.zoom,
      sidebarWidth:
        typeof parsed.sidebarWidth === "number"
          ? clampSidebarWidth(parsed.sidebarWidth)
          : SIDEBAR_WIDTH_DEFAULT,
      fullWidth:
        typeof parsed.fullWidth === "boolean"
          ? parsed.fullWidth
          : DEFAULT_UI_DISPLAY_PREFS.fullWidth,
    };
  } catch {
    return { ...DEFAULT_UI_DISPLAY_PREFS };
  }
}

export function saveUiDisplayPreferences(prefs: UiDisplayPreferences): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(prefs));
  } catch {
    // Ignore storage errors in private/restricted environments
  }
}

/**
 * Applies UI zoom cleanly: uses native Tauri WebView zoom (WebKitGTK / WKWebView / WebView2)
 * when running in desktop mode for razor-sharp HiDPI scaling, and CSS `zoom` as fallback in
 * browser/test runtimes.
 */
export async function applyUiZoom(zoom: number): Promise<void> {
  const safeZoom = clampUiZoom(zoom);
  if (typeof document !== "undefined") {
    document.documentElement.dataset.uiZoom = String(Math.round(safeZoom * 100));
  }
  if (isTauriRuntime()) {
    if (typeof document !== "undefined") {
      document.documentElement.style.removeProperty("zoom");
    }
    try {
      await setWebviewZoom(safeZoom);
      return;
    } catch {
      // Fall back to CSS zoom if native set_zoom is unavailable
    }
  }
  if (typeof document !== "undefined") {
    if (Math.abs(safeZoom - 1.0) < 0.001) {
      document.documentElement.style.removeProperty("zoom");
    } else {
      document.documentElement.style.setProperty("zoom", String(safeZoom));
    }
  }
}
