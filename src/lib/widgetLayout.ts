export type CalcWidgetId =
  | "methods"
  | "mastery"
  | "chain"
  | "roi"
  | "afk"
  | "gear"
  | "dag"
  | "histogram"
  | "baseline";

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

export type WidgetPresetId = "osrsSplit" | "tableOnly" | "afkFocus" | "studio" | "custom";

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
    description: "Fastest unlocked Mastery Guild tasks to reach the next Mastery tier for the active skill",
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

const STORAGE_KEY = "mi2.calc.widgetLayout.v1";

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

export function loadWidgetLayout(): PersistedWidgetLayout {
  const fallback: PersistedWidgetLayout = {
    preset: "osrsSplit",
    widgets: WIDGET_PRESETS.osrsSplit.map((w) => ({ ...w })),
  };
  if (typeof window === "undefined") return fallback;
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return fallback;
    const parsed = JSON.parse(raw) as Partial<PersistedWidgetLayout>;
    if (!Array.isArray(parsed.widgets) || parsed.widgets.length === 0) return fallback;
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
    if (clean.length === 0) return fallback;
    const preset: WidgetPresetId =
      parsed.preset &&
      (parsed.preset === "custom" || parsed.preset in WIDGET_PRESETS)
        ? parsed.preset
        : "custom";
    return { preset, widgets: clean };
  } catch {
    return fallback;
  }
}

export function saveWidgetLayout(layout: PersistedWidgetLayout): void {
  if (typeof window === "undefined") return;
  try {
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
