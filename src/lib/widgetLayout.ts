export type CalcWidgetId =
  "methods" | "mastery" | "chain" | "roi" | "afk" | "gear" | "dag" | "histogram" | "baseline";

export type WidgetSpan = 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12;

export const WIDGET_SPAN_MIN: WidgetSpan = 3;
export const WIDGET_SPAN_MAX: WidgetSpan = 12;
export const WIDGET_HEIGHT_MIN = 220;
export const WIDGET_HEIGHT_MAX = 1600;

export interface WidgetSlotConfig {
  id: CalcWidgetId;
  span: WidgetSpan;
  /** Optional custom height in CSS pixels; omitted means auto height. */
  heightPx?: number;
}

export type WidgetPresetId = "companion" | "osrsSplit" | "tableOnly" | "afkFocus" | "studio" | "custom";

export interface WidgetMeta {
  id: CalcWidgetId;
  label: string;
  defaultSpan: WidgetSpan;
  description: string;
}

export const ALL_CALC_WIDGETS: WidgetMeta[] = [
  {
    id: "methods",
    label: "Skill Methods Table",
    defaultSpan: 7,
    description: "Every unlocked method for the selected skill with live XP, Actions, Time & GP/hr",
  },
  {
    id: "mastery",
    label: "Next Mastery Tier",
    defaultSpan: 6,
    description:
      "Fastest unlocked Mastery Guild tasks to reach the next Mastery tier for the active skill",
  },
  {
    id: "chain",
    label: "Supply Chain",
    defaultSpan: 5,
    description: "Recursive sub-component breakdown with inline alternative-source deltas & Bank stock",
  },
  {
    id: "roi",
    label: "Next Upgrades (ROI)",
    defaultSpan: 6,
    description: "Unlockable Shop Upgrades & Astrology Nodes ranked by +GP/hr, +XP/hr & payback hours",
  },
  {
    id: "afk",
    label: "24h AFK Cycle",
    defaultSpan: 6,
    description: "Auto-balanced AFK check-in blocks, daily XP/GP, and P90 safety stock checks",
  },
  {
    id: "gear",
    label: "Equipped Gear & Buffs",
    defaultSpan: 6,
    description: "Active equipment, potions, toolbelt & modifier provenance with 1-click Auto-Equip",
  },
  {
    id: "dag",
    label: "DAG Graph",
    defaultSpan: 12,
    description: "Interactive visual node graph of the supply chain",
  },
  {
    id: "histogram",
    label: "Monte Carlo Spread",
    defaultSpan: 6,
    description: "P10 / P50 / P90 outcome distribution across simulated trials",
  },
  {
    id: "baseline",
    label: "A/B Baseline Diff",
    defaultSpan: 12,
    description: "Pin a setup and compare live GP/hr, XP/hr, and time deltas side-by-side",
  },
];

export const WIDGET_PRESETS: Record<Exclude<WidgetPresetId, "custom">, WidgetSlotConfig[]> = {
  companion: [{ id: "chain", span: 12 }],
  osrsSplit: [
    { id: "methods", span: 7 },
    { id: "chain", span: 5 },
  ],
  tableOnly: [{ id: "methods", span: 12 }],
  afkFocus: [
    { id: "methods", span: 7 },
    { id: "afk", span: 5 },
    { id: "chain", span: 12 },
  ],
  studio: [
    { id: "methods", span: 7 },
    { id: "chain", span: 5 },
    { id: "roi", span: 6 },
    { id: "gear", span: 6 },
  ],
};

export interface PersistedWidgetLayout {
  preset: WidgetPresetId;
  widgets: WidgetSlotConfig[];
}

const LEGACY_KEY = "mi2.calc.widgetLayout.v1";
const STORAGE_KEY = "mi2.calc.widgetLayout.v2";
const CUSTOM_KEY = "mi2.calc.customWidgetLayout.v1";

const VALID_IDS = new Set<CalcWidgetId>(ALL_CALC_WIDGETS.map((w) => w.id));
const VALID_SPANS = new Set<WidgetSpan>([3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

export function clampWidgetSpan(value: number): WidgetSpan {
  const rounded = Math.round(Number.isFinite(value) ? value : 6);
  return Math.min(WIDGET_SPAN_MAX, Math.max(WIDGET_SPAN_MIN, rounded)) as WidgetSpan;
}

export function clampWidgetHeight(value: number): number {
  const rounded = Math.round(Number.isFinite(value) ? value : 420);
  return Math.min(WIDGET_HEIGHT_MAX, Math.max(WIDGET_HEIGHT_MIN, rounded));
}

export function loadWidgetLayout(
  defaultPreset: "osrsSplit" | "companion" = "osrsSplit",
): PersistedWidgetLayout {
  const current = readStoredLayout(STORAGE_KEY);
  if (current) return current;

  // Older installs saved the original default grid even when the player hadn't
  // customized it. Only that exact layout follows the new app default. Choices
  // made after upgrading (including a switch back to Table + Chain) use v2.
  const legacy = readStoredLayout(LEGACY_KEY);
  const original = WIDGET_PRESETS.osrsSplit;
  const wasDefault =
    legacy?.preset === "osrsSplit" &&
    legacy.widgets.length === original.length &&
    legacy.widgets.every(
      (slot, i) =>
        slot.id === original[i].id && slot.span === original[i].span && slot.heightPx === undefined,
    );
  if (legacy && !wasDefault) return legacy;
  return {
    preset: defaultPreset,
    widgets: WIDGET_PRESETS[defaultPreset].map((w) => ({ ...w })),
  };
}

export function loadCustomWidgetLayout(): PersistedWidgetLayout | null {
  const saved = readStoredLayout(CUSTOM_KEY);
  return saved?.preset === "custom" ? saved : null;
}

function readStoredLayout(key: string): PersistedWidgetLayout | null {
  if (typeof window === "undefined") return null;
  try {
    const raw = window.localStorage.getItem(key);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<PersistedWidgetLayout>;
    if (!Array.isArray(parsed.widgets) || parsed.widgets.length === 0) return null;
    const seen = new Set<CalcWidgetId>();
    const clean: WidgetSlotConfig[] = [];
    for (const entry of parsed.widgets) {
      if (
        entry &&
        typeof entry === "object" &&
        VALID_IDS.has(entry.id as CalcWidgetId) &&
        VALID_SPANS.has(entry.span as WidgetSpan) &&
        !seen.has(entry.id as CalcWidgetId)
      ) {
        seen.add(entry.id as CalcWidgetId);
        const heightPx =
          typeof entry.heightPx === "number" && Number.isFinite(entry.heightPx)
            ? clampWidgetHeight(entry.heightPx)
            : undefined;
        clean.push({
          id: entry.id as CalcWidgetId,
          span: entry.span as WidgetSpan,
          ...(heightPx !== undefined ? { heightPx } : {}),
        });
      }
    }
    if (clean.length === 0) return null;
    const preset: WidgetPresetId =
      parsed.preset && (parsed.preset === "custom" || Object.hasOwn(WIDGET_PRESETS, parsed.preset))
        ? parsed.preset
        : "custom";
    return { preset, widgets: clean };
  } catch {
    return null;
  }
}

export function saveWidgetLayout(layout: PersistedWidgetLayout): void {
  if (typeof window === "undefined") return;
  try {
    // Preserve an existing customized layout when a player tries a preset for the first time.
    if (layout.preset !== "custom") {
      const previous = readStoredLayout(STORAGE_KEY) ?? readStoredLayout(LEGACY_KEY);
      if (previous?.preset === "custom")
        window.localStorage.setItem(CUSTOM_KEY, JSON.stringify(previous));
    }
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(layout));
  } catch {
    // Ignore storage quota / private-mode write errors
  }
}

export function colSpanClass(span: WidgetSpan): string {
  switch (span) {
    case 12:
      return "col-span-12";
    case 11:
      return "col-span-12 xl:col-span-11";
    case 10:
      return "col-span-12 xl:col-span-10";
    case 9:
      return "col-span-12 xl:col-span-9";
    case 8:
      return "col-span-12 xl:col-span-8";
    case 7:
      return "col-span-12 xl:col-span-7";
    case 6:
      return "col-span-12 xl:col-span-6";
    case 5:
      return "col-span-12 xl:col-span-5";
    case 4:
      return "col-span-12 xl:col-span-4";
    case 3:
      return "col-span-12 xl:col-span-3";
  }
}
