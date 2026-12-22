import type { AfkSchedule, TimeWeatherConfig } from "./types";

const WINDOWS_RESERVED_PROFILE_IDS = new Set([
  "CON",
  "PRN",
  "AUX",
  "NUL",
  "COM1",
  "COM2",
  "COM3",
  "COM4",
  "COM5",
  "COM6",
  "COM7",
  "COM8",
  "COM9",
  "LPT1",
  "LPT2",
  "LPT3",
  "LPT4",
  "LPT5",
  "LPT6",
  "LPT7",
  "LPT8",
  "LPT9",
]);

/**
 * Normalizes a backend icon URL across Linux WebKitGTK and Windows WebView2.
 *
 * - Rejects null/empty strings, `missing_artwork`, and unresolved `res://` paths.
 * - On Windows WebView2 (`userAgent` containing `Windows`), rewrites
 *   `mi2icon://localhost/<file>` -> `http://mi2icon.localhost/<file>` matching Tauri v2.
 */
export function normalizeGameIconUrl(
  iconUrl: string | null | undefined,
  userAgent?: string,
): string | null {
  if (!iconUrl) return null;
  const trimmed = iconUrl.trim();
  if (!trimmed) return null;
  const lower = trimmed.toLowerCase();
  if (lower.includes("missing_artwork") || lower.startsWith("res://")) {
    return null;
  }

  const ua =
    userAgent ?? (typeof navigator !== "undefined" ? navigator.userAgent : "");
  const isWindows = /\bwindows\b/i.test(ua);

  const schemeMatch = /^mi2icon:\/\/localhost\/(.+)$/i.exec(trimmed);
  if (schemeMatch) {
    const assetPath = schemeMatch[1];
    return isWindows
      ? `http://mi2icon.localhost/${assetPath}`
      : `mi2icon://localhost/${assetPath}`;
  }

  if (
    lower.startsWith("http://mi2icon.localhost/") ||
    lower.startsWith("https://mi2icon.localhost/") ||
    lower.startsWith("data:") ||
    lower.startsWith("blob:")
  ) {
    return trimmed;
  }

  return null;
}

function normalizeSignedZero(value: number, decimals: number): number {
  const factor = 10 ** Math.max(0, decimals);
  const rounded = Math.round(value * factor) / factor;
  return Object.is(rounded, -0) || Math.abs(rounded) === 0 ? 0 : rounded;
}

const numberFormatters = new Map<number, Intl.NumberFormat>();

function getNumberFormatter(decimals: number): Intl.NumberFormat {
  if (!Number.isInteger(decimals) || decimals < 0 || decimals > 20) {
    return new Intl.NumberFormat("en-US", {
      minimumFractionDigits: decimals,
      maximumFractionDigits: decimals,
    });
  }
  let fmt = numberFormatters.get(decimals);
  if (!fmt) {
    fmt = new Intl.NumberFormat("en-US", {
      minimumFractionDigits: decimals,
      maximumFractionDigits: decimals,
    });
    numberFormatters.set(decimals, fmt);
  }
  return fmt;
}

export function formatNumber(value: number, decimals = 0): string {
  if (!Number.isFinite(value)) return "—";
  const normalized = normalizeSignedZero(value, decimals);
  return getNumberFormatter(decimals).format(normalized);
}

export function formatCompact(value: number): string {
  if (!Number.isFinite(value)) return "—";
  const abs = Math.abs(value);
  if (abs >= 999_995_000) return `${normalizeSignedZero(value / 1_000_000_000, 2).toFixed(2)}B`;
  if (abs >= 999_950) return `${normalizeSignedZero(value / 1_000_000, 2).toFixed(2)}M`;
  if (abs >= 10_000) return `${normalizeSignedZero(value / 1_000, 1).toFixed(1)}K`;
  if (abs >= 1_000) return formatNumber(value, 0);
  if (abs >= 10) return formatNumber(value, 1);
  return formatNumber(value, abs === Math.trunc(abs) ? 0 : 2);
}

export function formatGp(value: number): string {
  if (!Number.isFinite(value)) return "—";
  return `${formatCompact(value)} GP`;
}

export function formatXp(value: number): string {
  if (!Number.isFinite(value)) return "—";
  return `${formatCompact(value)} XP`;
}

export function formatRate(value: number, unit: string): string {
  if (!Number.isFinite(value)) return "—";
  return `${formatCompact(value)} ${unit}/hr`;
}

export function formatPercent(fraction: number, decimals = 1): string {
  if (!Number.isFinite(fraction)) return "—";
  const pct = normalizeSignedZero(fraction * 100, decimals);
  return `${pct.toFixed(decimals)}%`;
}

export function formatHours(hours: number): string {
  if (!Number.isFinite(hours) || hours < 0) return "—";
  if (hours === 0) return "0s";
  const totalSeconds = Math.round(hours * 3600);
  if (totalSeconds < 60) return `${totalSeconds}s`;
  const mins = Math.floor(totalSeconds / 60);
  if (mins < 60) {
    const remSec = totalSeconds % 60;
    return remSec > 0 ? `${mins}m ${remSec}s` : `${mins}m`;
  }
  const totalMinutes = Math.round(hours * 60);
  if (totalMinutes < 48 * 60) {
    const wholeH = Math.floor(totalMinutes / 60);
    const remM = totalMinutes % 60;
    return remM > 0 ? `${wholeH}h ${remM}m` : `${wholeH}h`;
  }
  return `${hours.toFixed(1)}h`;
}

export function formatSignedDelta(value: number, unit = "", decimals = 0): string {
  if (!Number.isFinite(value)) return "—";
  const abs = Math.abs(value);
  const rounded = abs >= 10_000 ? value : normalizeSignedZero(value, decimals);
  const sign = rounded > 0 ? "+" : rounded < 0 ? "-" : "";
  const formatted =
    abs >= 10_000
      ? formatCompact(abs)
      : formatNumber(Math.abs(rounded), decimals);
  return unit ? `${sign}${formatted} ${unit}` : `${sign}${formatted}`;
}

export function formatTimestamp(epochMs: number | null | undefined): string {
  if (!epochMs || !Number.isFinite(epochMs)) return "Never";
  try {
    const d = new Date(epochMs);
    if (Number.isNaN(d.getTime())) return "Unknown";
    return d.toLocaleString(undefined, {
      month: "short",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return "Unknown";
  }
}

export function shortEntityId(entityId: string): string {
  const colonIdx = entityId.lastIndexOf(":");
  const local = colonIdx >= 0 ? entityId.slice(colonIdx + 1) : entityId;
  return local.replace(/([a-z])([A-Z])/g, "$1 $2");
}

export function formatAfkScheduleSummary(
  schedule: AfkSchedule,
  offlineCapHours?: number | null,
): string {
  const capSuffix =
    offlineCapHours && Number.isFinite(offlineCapHours) && offlineCapHours > 0
      ? ` (cap ${offlineCapHours}h)`
      : "";
  if (schedule === "Continuous") {
    return `Continuous${capSuffix}`;
  }
  if ("SingleWindow" in schedule) {
    const h = schedule.SingleWindow.hours;
    const cap = schedule.SingleWindow.offline_cap_hours ?? offlineCapHours;
    const effectiveCap =
      cap && Number.isFinite(cap) && cap > 0 ? ` (cap ${cap}h)` : "";
    if (h === 24) return `1×/day (24h)${effectiveCap}`;
    return `Single ${h}h${effectiveCap}`;
  }
  const blocks = schedule.Repeating;
  return `${blocks.map((b) => `${b}h`).join(" · ")}${capSuffix}`;
}

export function formatTimeWeatherSummary(config: TimeWeatherConfig): string {
  if (config === "AverageFullCycle") return "Average Cycle";
  const parts: string[] = [];
  if (config.Pinned.day_segment) {
    parts.push(shortEntityId(config.Pinned.day_segment));
  }
  if (config.Pinned.weather_type) {
    parts.push(shortEntityId(config.Pinned.weather_type));
  }
  return parts.length > 0 ? parts.join(" · ") : "Pinned";
}

/**
 * Produces a valid cross-platform Rust `validate_profile_id` stem:
 * 1..=128 chars, starts with `[A-Za-z0-9_]`, body `[A-Za-z0-9_-]`, never a Windows reserved name.
 */
export function slugifyProfileId(rawName: string): string {
  const cleaned = rawName
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "_")
    .replace(/^[-]+/, "")
    .replace(/^_+|_+$/g, "")
    .slice(0, 120);
  let id = cleaned || "profile";
  if (!/^[a-zA-Z0-9_]/.test(id)) {
    id = `p_${id}`;
  }
  if (WINDOWS_RESERVED_PROFILE_IDS.has(id.toUpperCase())) {
    id = `profile_${id}`;
  }
  return id;
}

export function validateProfileIdClient(profileId: string): string | null {
  if (!profileId || profileId.length > 128) {
    return "Profile ID must be 1–128 characters.";
  }
  if (!/^[A-Za-z0-9_][A-Za-z0-9_-]*$/.test(profileId)) {
    return "Profile ID may only use letters, numbers, underscores, and hyphens (starting with a letter, number, or underscore).";
  }
  if (WINDOWS_RESERVED_PROFILE_IDS.has(profileId.toUpperCase())) {
    return `Profile ID "${profileId}" is a reserved OS name.`;
  }
  return null;
}

export function formatInitials(label: string): string {
  const words = label
    .trim()
    .split(/[\s:_-]+/)
    .filter(Boolean);
  if (words.length === 0) return "?";
  if (words.length === 1) return words[0].slice(0, 2).toUpperCase();
  return `${words[0][0]}${words[1][0]}`.toUpperCase();
}
