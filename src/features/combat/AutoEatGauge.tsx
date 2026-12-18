import {
  AlertTriangle,
  HeartPulse,
  ShieldAlert,
  ShieldCheck,
  Utensils,
} from "lucide-react";

import { formatCompact, formatGp, formatNumber, formatPercent } from "../../lib/format";

export interface AutoEatGaugeProps {
  enemyMaxHit: number;
  autoEatThresholdHp: number;
  autoEatSafeMaxHit: number;
  playerMaxHp: number;
  playerMaxWard?: number;
  lethalOneShotWarning: boolean;
  foodExhaustionDeathRate: number;
  deathProbability: number;
  survivalProbability: number;
  autoEatTriggersPerHr: number;
  foodPerHr: number;
  foodGpCostPerHr: number;
  foodName?: string | null;
  worstWaveLabel?: string | null;
  slayerAggregateOnly?: boolean;
  /** Rust `[0, 1]` Auto-Eat threshold fraction (e.g. `0.4` renders as `40%`). */
  autoEatThresholdFraction?: number | null;
  /** Rust `[0, 1]` Auto-Eat heal-to limit fraction (e.g. `0.8` renders as `80%`). */
  autoEatLimitFraction?: number | null;
  /** Rust Auto-Eat efficiency multiplier (e.g. `1.0` renders as `100%`). */
  autoEatEfficiencyFraction?: number | null;
}

function formatHourlyVal(val: number): string {
  if (!Number.isFinite(val)) return "—";
  if (Math.abs(val) >= 10_000) return formatCompact(val);
  if (Math.abs(val) >= 100) return formatNumber(val, 1);
  if (val === Math.trunc(val)) return formatNumber(val, 0);
  return formatNumber(val, 1);
}

function formatFractionPercent(fraction: number): string {
  if (!Number.isFinite(fraction)) return "—";
  const pct = fraction * 100;
  const decimals = Math.abs(pct - Math.round(pct)) < 0.05 ? 0 : 1;
  return formatPercent(fraction, decimals);
}

function nonNegFinite(value: number): number {
  return Number.isFinite(value) ? Math.max(0, value) : 0;
}

export function AutoEatGauge({
  enemyMaxHit,
  autoEatThresholdHp,
  autoEatSafeMaxHit,
  playerMaxHp,
  playerMaxWard = 0,
  lethalOneShotWarning,
  foodExhaustionDeathRate,
  deathProbability,
  survivalProbability,
  autoEatTriggersPerHr,
  foodPerHr,
  foodGpCostPerHr,
  foodName,
  worstWaveLabel,
  slayerAggregateOnly = false,
  autoEatThresholdFraction,
  autoEatLimitFraction,
  autoEatEfficiencyFraction,
}: AutoEatGaugeProps) {
  // Sanitize all 5 numeric gauge inputs against NaN/Infinity/negative values.
  // Rust `safe_max_hit()` is authoritative: it returns `0` when no food is equipped or
  // Auto-Eat is inactive even if `autoEatThresholdHp > 0`. Never substitute `autoEatThresholdHp`.
  const safeEnemyMaxHit = nonNegFinite(enemyMaxHit);
  const safeThresholdHp = nonNegFinite(autoEatThresholdHp);
  const safeMaxHit = nonNegFinite(autoEatSafeMaxHit);
  const safePlayerMaxHp = nonNegFinite(playerMaxHp);
  const safePlayerMaxWard = nonNegFinite(playerMaxWard);

  const safeFoodExhaustionRate = nonNegFinite(foodExhaustionDeathRate);
  const safeDeathProb = nonNegFinite(deathProbability);
  const safeSurvivalProb = Number.isFinite(survivalProbability)
    ? Math.min(1, Math.max(0, survivalProbability))
    : 0;

  const isLethal =
    lethalOneShotWarning ||
    (!slayerAggregateOnly && safeEnemyMaxHit > safeMaxHit);
  const isFoodExhaustionRisk = !isLethal && safeFoodExhaustionRate > 0.0001;
  const isSurvivalRisk = !isLethal && !isFoodExhaustionRisk && safeDeathProb > 0.0001;

  const safetyState: "lethal" | "warning" | "safe" = isLethal
    ? "lethal"
    : isFoodExhaustionRisk || isSurvivalRisk
      ? "warning"
      : "safe";

  const statusLabel = isLethal
    ? safeMaxHit <= 0 && !slayerAggregateOnly
      ? safeThresholdHp > 0
        ? "LETHAL ONE-SHOT RISK (No Food / No Auto-Eat)"
        : "LETHAL ONE-SHOT RISK (No Auto-Eat)"
      : "LETHAL ONE-SHOT RISK"
    : isFoodExhaustionRisk
      ? "FOOD EXHAUSTION RISK"
      : isSurvivalRisk
        ? "SURVIVAL RISK"
        : "SAFE (0% death)";

  const scaleMax = Math.max(
    safePlayerMaxHp + safePlayerMaxWard,
    safeEnemyMaxHit * 1.15,
    safeMaxHit * 1.25,
    safeThresholdHp * 1.1,
    100,
  );
  const safeZonePct = Math.min(100, Math.max(0, (safeMaxHit / scaleMax) * 100));
  const thresholdMarkerPct = Math.min(100, Math.max(0, (safeThresholdHp / scaleMax) * 100));
  const enemyHitPct = Math.min(100, Math.max(0, (safeEnemyMaxHit / scaleMax) * 100));
  const marginHp = safeMaxHit - safeEnemyMaxHit;

  const marginBadgeInfo = (() => {
    if (isLethal && marginHp >= 0 && safeMaxHit > 0) {
      return {
        tone: "bg-rose-500/20 text-rose-200",
        text: `Lethal risk (+${formatNumber(marginHp)} HP static margin)`,
      };
    }
    if (safeMaxHit <= 0 && safeEnemyMaxHit > 0) {
      return {
        tone: "bg-rose-500/20 text-rose-200",
        text: `${formatNumber(safeEnemyMaxHit)} HP over safe limit (No Food / No Auto-Eat)`,
      };
    }
    if (!isLethal && safeEnemyMaxHit <= 0) {
      return {
        tone: "bg-emerald-500/15 text-emerald-300",
        text: `+${formatNumber(Math.max(0, marginHp))} HP margin`,
      };
    }
    if (!isLethal && marginHp >= 0 && safeMaxHit > 0) {
      return {
        tone: "bg-emerald-500/15 text-emerald-300",
        text: `+${formatNumber(marginHp)} HP margin`,
      };
    }
    return {
      tone: "bg-rose-500/20 text-rose-200",
      text: `${formatNumber(Math.abs(marginHp))} HP over safe limit`,
    };
  })();

  const autoEatConfigParts: string[] = [];
  if (autoEatThresholdFraction != null) {
    autoEatConfigParts.push(`AE Threshold ${formatFractionPercent(autoEatThresholdFraction)}`);
  }
  if (autoEatLimitFraction != null) {
    autoEatConfigParts.push(`Limit ${formatFractionPercent(autoEatLimitFraction)}`);
  }
  if (autoEatEfficiencyFraction != null) {
    autoEatConfigParts.push(`Efficiency ${formatFractionPercent(autoEatEfficiencyFraction)}`);
  }
  const hasAutoEatConfig = autoEatConfigParts.length > 0;
  const noFoodEquipped = !slayerAggregateOnly && safeMaxHit <= 0 && !foodName;

  const borderTone =
    safetyState === "lethal"
      ? "border-rose-500/55 bg-rose-500/5"
      : safetyState === "warning"
        ? "border-amber-500/55 bg-amber-500/5"
        : "border-emerald-500/40 bg-emerald-500/5";

  const badgeTone =
    safetyState === "lethal"
      ? "border-rose-500/60 bg-rose-500/20 text-rose-100"
      : safetyState === "warning"
        ? "border-amber-500/60 bg-amber-500/20 text-amber-100"
        : "border-emerald-500/50 bg-emerald-500/20 text-emerald-100";

  return (
    <section
      aria-label="Auto-Eat safety gauge"
      className={`rounded-xl border p-4 shadow-sm ${borderTone}`}
    >
      {/* Header Row */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <HeartPulse
            className={`h-4 w-4 ${
              safetyState === "lethal"
                ? "text-rose-400"
                : safetyState === "warning"
                  ? "text-amber-400"
                  : "text-emerald-400"
            }`}
            aria-hidden="true"
          />
          <h2 className="text-sm font-bold text-slate-100">Auto-Eat Safety Gauge</h2>
          {worstWaveLabel && (
            <span className="rounded border border-slate-700 bg-slate-900/90 px-2 py-0.5 text-[11px] font-medium text-slate-300">
              Worst Wave: {worstWaveLabel}
            </span>
          )}
        </div>

        <span
          data-testid="autoeat-status-badge"
          data-safety={safetyState}
          className={`inline-flex items-center gap-1.5 rounded-full border px-3 py-1 text-xs font-bold tracking-wide ${badgeTone}`}
        >
          {safetyState === "lethal" ? (
            <ShieldAlert className="h-3.5 w-3.5 text-rose-300" aria-hidden="true" />
          ) : safetyState === "warning" ? (
            <AlertTriangle className="h-3.5 w-3.5 text-amber-300" aria-hidden="true" />
          ) : (
            <ShieldCheck className="h-3.5 w-3.5 text-emerald-300" aria-hidden="true" />
          )}
          {statusLabel}
        </span>
      </div>

      {/* Visual HP Bar Gauge */}
      {!slayerAggregateOnly ? (
        <div className="mt-3.5 space-y-2">
          <div className="flex flex-wrap items-baseline justify-between gap-2 text-xs tabular-nums">
            <div>
              <span className="text-slate-400">Enemy Worst-Case Hit: </span>
              <strong
                className={`text-sm ${
                  isLethal ? "text-rose-300" : "text-slate-100"
                }`}
              >
                {formatNumber(safeEnemyMaxHit)} HP
              </strong>
            </div>
            <div className="flex flex-wrap items-center gap-3">
              <span>
                <span className="text-slate-400">Auto-Eat Threshold: </span>
                <strong className="text-slate-200">{formatNumber(safeThresholdHp)} HP</strong>
              </span>
              <span>
                <span className="text-slate-400">Safe Max Hit: </span>
                <strong
                  data-testid="autoeat-safe-max-hit"
                  className={safeMaxHit > 0 ? "text-emerald-300" : "text-rose-300"}
                >
                  {formatNumber(safeMaxHit)} HP
                </strong>
              </span>
              <span
                data-testid="autoeat-margin-badge"
                className={`rounded px-2 py-0.5 text-[11px] font-semibold ${marginBadgeInfo.tone}`}
              >
                {marginBadgeInfo.text}
              </span>
            </div>
          </div>

          <div
            role="meter"
            aria-label="Enemy max hit versus Auto-Eat safe threshold"
            aria-valuemin={0}
            aria-valuemax={Math.round(scaleMax)}
            aria-valuenow={Math.round(safeEnemyMaxHit)}
            aria-valuetext={`${Math.round(safeEnemyMaxHit)} HP enemy max hit vs ${Math.round(safeMaxHit)} HP Auto-Eat safe max hit (${statusLabel})`}
            className="relative h-7 w-full overflow-hidden rounded-lg border border-slate-700/80 bg-slate-950"
          >
            {/* Safe Green Band */}
            <div
              className="absolute inset-y-0 left-0 bg-emerald-500/18"
              style={{ width: `${safeZonePct}%` }}
            />
            {/* Danger Red Band */}
            <div
              className="absolute inset-y-0 right-0 bg-rose-500/15"
              style={{ left: `${safeZonePct}%` }}
            />

            {/* Enemy Max Hit Filled Bar */}
            <div
              className={`absolute inset-y-1 left-0 rounded-r transition-all duration-200 ${
                isLethal
                  ? "bg-gradient-to-r from-rose-600 to-rose-400"
                  : isFoodExhaustionRisk || isSurvivalRisk
                    ? "bg-gradient-to-r from-amber-600 to-amber-400"
                    : "bg-gradient-to-r from-emerald-600 to-emerald-400"
              }`}
              style={{ width: `${Math.max(enemyHitPct, safeEnemyMaxHit > 0 ? 1.5 : 0)}%` }}
            />

            {/* Auto-Eat Threshold HP vertical marker (if distinct from Safe Max Hit) */}
            {safeThresholdHp > 0 && Math.abs(safeThresholdHp - safeMaxHit) > 1 && (
              <div
                title={`Auto-Eat Threshold: ${formatNumber(safeThresholdHp)} HP`}
                className="absolute inset-y-0 w-0.5 bg-sky-300/80"
                style={{ left: `${thresholdMarkerPct}%` }}
              />
            )}

            {/* Safe Max Hit vertical threshold line */}
            {safeMaxHit > 0 && (
              <div
                title={`Safe Max Hit Limit: ${formatNumber(safeMaxHit)} HP`}
                className="absolute inset-y-0 w-0.5 bg-amber-300 shadow-[0_0_8px_rgba(251,191,36,0.8)]"
                style={{ left: `${safeZonePct}%` }}
              />
            )}
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-slate-400 tabular-nums">
            <span>0 HP</span>
            <div className="flex flex-wrap items-center gap-3">
              {safePlayerMaxWard > 0 && (
                <span>
                  Max HP <strong className="text-slate-200">{formatNumber(safePlayerMaxHp)}</strong> +
                  Ward <strong className="text-sky-300">{formatNumber(safePlayerMaxWard)}</strong>
                </span>
              )}
              {safePlayerMaxWard <= 0 && (
                <span>
                  Player Max HP{" "}
                  <strong className="text-slate-200">{formatNumber(safePlayerMaxHp)}</strong>
                </span>
              )}
              {hasAutoEatConfig && (
                <span data-testid="autoeat-config-summary">
                  {autoEatConfigParts.join(" · ")}
                </span>
              )}
            </div>
            <span>Scale {formatNumber(scaleMax)} HP</span>
          </div>
        </div>
      ) : (
        <div className="mt-3 rounded-lg border border-slate-800 bg-slate-950/70 px-3 py-2 text-xs text-slate-300 tabular-nums">
          Slayer Master simulations rotate across multiple assigned tasks — empirical survival and
          lethal-task flags reflect your full weighted task pool.
          {hasAutoEatConfig && (
            <span data-testid="autoeat-config-summary" className="ml-2 text-slate-400">
              ({autoEatConfigParts.join(" · ")})
            </span>
          )}
        </div>
      )}

      {/* Telemetry Tiles */}
      <div className="mt-3.5 grid grid-cols-2 gap-2.5 sm:grid-cols-4">
        <div className="rounded-lg border border-slate-800 bg-slate-950/80 px-3 py-2 tabular-nums">
          <div className="text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
            Auto-Eat Triggers/hr
          </div>
          <div className="mt-0.5 text-sm font-bold text-slate-100">
            {formatHourlyVal(autoEatTriggersPerHr)} /hr
          </div>
        </div>

        <div className="rounded-lg border border-slate-800 bg-slate-950/80 px-3 py-2 tabular-nums">
          <div className="flex items-center gap-1 text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
            <Utensils className="h-3 w-3 text-amber-400" aria-hidden="true" />
            <span>Food Burn / hr</span>
          </div>
          <div className="mt-0.5 text-sm font-bold text-amber-200">
            {formatHourlyVal(foodPerHr)} /hr
          </div>
          <div className="truncate text-[10px] text-slate-400">
            {foodName ? `${foodName} · ` : ""}
            {formatGp(foodGpCostPerHr)}/hr
          </div>
        </div>

        <div className="rounded-lg border border-slate-800 bg-slate-950/80 px-3 py-2 tabular-nums">
          <div className="text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
            Empirical Survival
          </div>
          <div
            className={`mt-0.5 text-sm font-bold ${
              safeDeathProb <= 0.0001 && safeSurvivalProb >= 0.9999
                ? "text-emerald-300"
                : safeSurvivalProb >= 0.9
                  ? "text-amber-200"
                  : "text-rose-300"
            }`}
          >
            {formatPercent(safeSurvivalProb, 1)}
          </div>
          <div className="text-[10px] text-slate-400">
            Death Risk: {formatPercent(safeDeathProb, 1)}
          </div>
        </div>

        <div className="rounded-lg border border-slate-800 bg-slate-950/80 px-3 py-2 tabular-nums">
          <div className="text-[10px] font-semibold tracking-wide text-slate-400 uppercase">
            Food Exhaustion Risk
          </div>
          <div
            className={`mt-0.5 text-sm font-bold ${
              safeFoodExhaustionRate > 0.0001
                ? "text-amber-300"
                : noFoodEquipped
                  ? "text-rose-300"
                  : "text-emerald-300"
            }`}
          >
            {noFoodEquipped && safeFoodExhaustionRate <= 0.0001
              ? "—"
              : formatPercent(safeFoodExhaustionRate, 1)}
          </div>
          <div className="text-[10px] text-slate-400">
            {safeFoodExhaustionRate > 0.0001
              ? "Stock runs dry mid-session"
              : noFoodEquipped
                ? "No food equipped"
                : "Food stock sufficient"}
          </div>
        </div>
      </div>
    </section>
  );
}
