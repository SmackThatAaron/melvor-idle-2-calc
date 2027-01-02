import { AlertTriangle, ChevronDown, ChevronUp, ShieldAlert, ShieldCheck, Utensils } from "lucide-react";
import { useState } from "react";

import type { ThievingSafetyAdvisory } from "../lib/types";
import { GameIcon } from "./GameIcon";

export const THIEVING_MIN_SUCCESS_PRESETS = [0, 0.5, 0.75, 0.85, 0.95, 1.0] as const;

export function ThievingMinSuccessFilterBar({
  value,
  onChange,
  compact = false,
}: {
  value: number;
  onChange: (next: number) => void;
  compact?: boolean;
}) {
  const pct = Number.isFinite(value)
    ? Math.max(0, Math.min(100, Math.round(value * 100)))
    : 0;
  return (
    <div
      role="group"
      className={`flex flex-wrap items-center gap-1.5 ${compact ? "text-[11px]" : "text-xs"}`}
      aria-label="Minimum Thieving Success Chance Filter"
    >
      <span className="font-medium text-slate-400">Min Success:</span>
      <div className="inline-flex flex-wrap items-center gap-1 rounded-lg border border-slate-700/70 bg-slate-900/80 p-0.5">
        {THIEVING_MIN_SUCCESS_PRESETS.map((preset) => {
          const active = Math.abs(value - preset) < 0.005;
          return (
            <button
              key={preset}
              type="button"
              aria-pressed={active}
              onClick={() => onChange(preset)}
              className={`rounded-md px-2 py-0.5 font-medium transition ${
                active
                  ? "bg-amber-500/20 text-amber-200 ring-1 ring-amber-400/40"
                  : "text-slate-400 hover:bg-slate-800 hover:text-slate-200"
              }`}
            >
              {preset === 0 ? "Any" : `${Math.round(preset * 100)}%`}
            </button>
          );
        })}
      </div>
      <div className="inline-flex items-center gap-1 rounded-md border border-slate-700/70 bg-slate-900/70 px-1.5 py-0.5 focus-within:outline focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-[var(--mi2-gold)]">
        <input
          type="number"
          min={0}
          max={100}
          step={1}
          value={pct}
          onChange={(e) => {
            const trimmed = e.target.value.trim();
            if (trimmed === "") {
              onChange(0);
              return;
            }
            const raw = Number.parseInt(trimmed, 10);
            if (Number.isFinite(raw)) {
              onChange(Math.max(0, Math.min(100, raw)) / 100);
            }
          }}
          aria-label="Custom minimum Thieving success percent"
          className="w-10 bg-transparent text-right font-mono text-slate-200 focus:outline-none"
        />
        <span className="text-slate-400">%</span>
      </div>
    </div>
  );
}

export function ThievingAdvisoryBadge({
  advisory,
  defaultExpanded = false,
}: {
  advisory: ThievingSafetyAdvisory;
  defaultExpanded?: boolean;
}) {
  const [expanded, setExpanded] = useState(defaultExpanded);
  const pct = Math.round(advisory.success_chance * 100);
  const thresholdPct = Math.round(advisory.min_success_threshold * 100);
  const totalStealthForThreshold =
    Math.floor(advisory.stealth) + advisory.stealth_needed_for_threshold;
  const hasDetails =
    advisory.suggestions.length > 0 || advisory.needs_food || !advisory.meets_threshold;

  const badgeTone = !advisory.meets_threshold
    ? "border-rose-500/45 bg-rose-500/15 text-rose-200"
    : advisory.lethal_oneshot_warning
      ? "border-rose-500/50 bg-rose-500/20 text-rose-100"
      : advisory.needs_food
        ? "border-amber-500/45 bg-amber-500/15 text-amber-200"
        : "border-emerald-500/40 bg-emerald-500/15 text-emerald-200";

  return (
    <div className="space-y-1.5">
      <div className="flex flex-wrap items-center gap-1.5">
        <button
          type="button"
          aria-expanded={hasDetails ? expanded : undefined}
          onClick={(e) => {
            e.stopPropagation();
            if (hasDetails) setExpanded((prev) => !prev);
          }}
          disabled={!hasDetails}
          className={`inline-flex items-center gap-1.5 rounded-md border px-2 py-0.5 text-[11px] font-medium transition ${badgeTone} ${
            hasDetails ? "cursor-pointer hover:brightness-110" : "cursor-default"
          }`}
          title={`Your Stealth ${Math.floor(advisory.stealth)} vs Target Perception ${Math.floor(advisory.perception)} (${pct}%${!advisory.meets_threshold ? `, need ${totalStealthForThreshold} total Stealth for ${thresholdPct}%` : ""})`}
        >
          {advisory.lethal_oneshot_warning ? (
            <ShieldAlert className="h-3 w-3 shrink-0" />
          ) : !advisory.meets_threshold ? (
            <AlertTriangle className="h-3 w-3 shrink-0" />
          ) : advisory.needs_food ? (
            <Utensils className="h-3 w-3 shrink-0" />
          ) : (
            <ShieldCheck className="h-3 w-3 shrink-0" />
          )}
          <span>{advisory.summary_badge}</span>
          {hasDetails &&
            (expanded ? (
              <ChevronUp className="h-3 w-3 opacity-80" />
            ) : (
              <ChevronDown className="h-3 w-3 opacity-80" />
            ))}
        </button>

        <span className="text-[11px] text-slate-400">
          Your Stealth {Math.floor(advisory.stealth)} vs Target Perception{" "}
          {Math.floor(advisory.perception)} ({pct}%
          {!advisory.meets_threshold && advisory.stealth_needed_for_threshold > 0
            ? ` · Need ${totalStealthForThreshold} total for ${thresholdPct}%`
            : ""}
          )
        </span>
      </div>

      {expanded && hasDetails && (
        <div
          data-no-row-nav="true"
          onClick={(e) => e.stopPropagation()}
          className="rounded-lg border border-slate-700/70 bg-slate-950/75 p-2.5 text-[11px] text-slate-300"
        >
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-800/80 pb-1.5">
            <div className="flex flex-wrap items-center gap-2">
              {advisory.stealth_needed_for_threshold > 0 && (
                <span className="rounded bg-rose-500/15 px-1.5 py-0.5 font-medium text-rose-200">
                  +{advisory.stealth_needed_for_threshold} more Stealth ({totalStealthForThreshold}{" "}
                  total) for {thresholdPct}% min
                </span>
              )}
              {advisory.stealth_needed_for_100 > 0 && (
                <span className="rounded bg-sky-500/15 px-1.5 py-0.5 font-medium text-sky-200">
                  +{advisory.stealth_needed_for_100} Stealth for 100% safe (no food)
                </span>
              )}
              {advisory.needs_food && (
                <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-amber-200">
                  Max Hit {advisory.max_damage} · Auto-Eat {Math.round(advisory.auto_eat_threshold_hp)} HP
                  {advisory.food_equipped_name
                    ? ` · ${advisory.food_equipped_name} (~${Math.ceil(advisory.estimated_food_per_hr)}/hr)`
                    : " · No Food Equipped!"}
                </span>
              )}
            </div>
          </div>

          {advisory.suggestions.length > 0 && (
            <div className="mt-2 space-y-1">
              <div className="text-[10px] font-semibold uppercase tracking-wider text-slate-400">
                Gear, Potions, Food &amp; Levels to Raise Stealth
              </div>
              <div className="grid gap-1 sm:grid-cols-2">
                {advisory.suggestions.slice(0, 6).map((s) => (
                  <div
                    key={`${s.kind}:${s.id}`}
                    className={`flex items-center justify-between gap-2 rounded-md border px-2 py-1 ${
                      s.owned
                        ? "border-emerald-500/35 bg-emerald-500/10"
                        : "border-slate-800 bg-slate-900/70"
                    }`}
                  >
                    <div className="flex min-w-0 items-center gap-1.5">
                      {s.icon && (
                        <GameIcon
                          iconUrl={s.icon}
                          label={s.display_name}
                          size={16}
                          decorative
                          className="shrink-0 rounded"
                        />
                      )}
                      <div className="min-w-0">
                        <div className="truncate font-medium text-slate-100">
                          {s.display_name}
                        </div>
                        <div className="truncate text-[10px] text-slate-400">
                          {s.kind} · {s.status_label}
                        </div>
                      </div>
                    </div>
                    <div className="shrink-0 text-right font-mono text-[10px] text-emerald-300">
                      {s.estimated_stealth_gain >= 1 && (
                        <div>+{Math.round(s.estimated_stealth_gain)} Stealth</div>
                      )}
                      {s.damage_avoidance > 0 && (
                        <div className="text-sky-300">
                          +{Math.round(s.damage_avoidance * 100)}% Avoid Dmg
                        </div>
                      )}
                    </div>
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
