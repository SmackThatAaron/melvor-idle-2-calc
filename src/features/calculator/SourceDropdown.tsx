import {
  AlertTriangle,
  Check,
  ChevronDown,
  Lock,
  RefreshCw,
  RotateCcw,
  Search,
  Star,
} from "lucide-react";
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";

import { GameIcon } from "../../components/GameIcon";
import { formatCompact, formatHours, formatNumber, formatSignedDelta } from "../../lib/format";
import { getSourceIconUrl } from "../../lib/gameIcons";
import { cancelSim, previewAlternatives } from "../../lib/ipc";
import { acquireForegroundSim, type ForegroundReleaseFn } from "../../lib/simScheduler";
import type {
  AlternativePreview,
  CatalogIndexDto,
  ChainRequest,
  NodeReport,
  SourceSelectionReason,
  SourceKind,
} from "../../lib/types";
import { formatSignedDeathPct, formatSignedHours } from "./KpiStrip";
import {
  fuzzyScore,
  isTier1DisabledEntity,
  resolveIconForEntity,
} from "./TargetPicker";

export interface SourceDropdownProps {
  compactLabel?: string;
  disabled?: boolean;
  compare?: boolean;
  node: NodeReport;
  chainRequest: ChainRequest;
  catalog: CatalogIndexDto | null;
  previewLocked: boolean;
  preferredSourceId?: string | null;
  onSelectSource: (sourceId: string) => void;
  onResetSourceOverride?: () => void;
  onSavePreferredSource: (itemId: string, sourceId: string) => void;
}

const REASON_LABELS: Record<SourceSelectionReason, { text: string; tone: string }> = {
  AutoOptimized: { text: "Auto", tone: "bg-slate-800 text-slate-300" },
  ExplicitOverride: { text: "Override", tone: "bg-amber-500/20 text-amber-200" },
  PreferredSource: { text: "Preferred", tone: "bg-sky-500/20 text-sky-200" },
  CycleFallback: { text: "Fallback", tone: "bg-rose-500/20 text-rose-200" },
  StockSupplement: { text: "Additional batch", tone: "text-emerald-200" },
  TargetActivity: { text: "Target", tone: "bg-emerald-500/20 text-emerald-200" },
};

function deltaPillTone(
  value: number,
  lowerIsBetter = false,
  neutralThreshold = 1e-6,
): string {
  if (!Number.isFinite(value) || Math.abs(value) < neutralThreshold) {
    return "border-slate-700/80 bg-slate-800/80 text-slate-400";
  }
  const good = lowerIsBetter ? value < 0 : value > 0;
  return good
    ? "border-emerald-500/35 bg-emerald-500/15 text-emerald-200"
    : "border-rose-500/35 bg-rose-500/15 text-rose-200";
}

function lockDescriptions(alt: AlternativePreview): string[] {
  if (alt.requirement_status === "Unlocked") return [];
  return alt.requirement_status.Locked.map((u) => u.description).filter(Boolean);
}

// Track which SourceDropdown fetch currently owns SimChannel::Alternatives so
// closing, resetting, or unmounting one dropdown never cancels another
// dropdown's newer previewAlternatives request.
let nextAlternativesOwnerToken = 0;
let activeAlternativesOwner: number | null = null;

export function SourceDropdown({
  compactLabel,
  disabled,
  compare,
  node,
  chainRequest,
  catalog,
  previewLocked,
  preferredSourceId,
  onSelectSource,
  onResetSourceOverride,
  onSavePreferredSource,
}: SourceDropdownProps) {
  const [open, setOpen] = useState(false);
  const [filterText, setFilterText] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [alternatives, setAlternatives] = useState<AlternativePreview[] | null>(null);
  const [fixedStyle, setFixedStyle] = useState<React.CSSProperties | null>(null);

  const containerRef = useRef<HTMLDivElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const isMountedRef = useRef(true);
  const loadingRef = useRef(false);
  const previewSeqRef = useRef(0);
  const activeOwnerRef = useRef<number | null>(null);
  const foregroundReleaseRef = useRef<ForegroundReleaseFn | null>(null);
  const panelId = useId();

  const releaseForegroundSlot = useCallback(() => {
    foregroundReleaseRef.current?.();
    foregroundReleaseRef.current = null;
  }, []);

  const cancelOwnedAlternatives = useCallback(() => {
    const token = activeOwnerRef.current;
    activeOwnerRef.current = null;
    if (token !== null && activeAlternativesOwner === token) {
      activeAlternativesOwner = null;
      void cancelSim("alternatives").catch(() => {});
    }
  }, []);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      loadingRef.current = false;
      previewSeqRef.current += 1;
      releaseForegroundSlot();
      cancelOwnedAlternatives();
    };
  }, [releaseForegroundSlot, cancelOwnedAlternatives]);

  const loadAlternatives = useCallback(async () => {
    const seq = ++previewSeqRef.current;
    const ownerToken = ++nextAlternativesOwnerToken;
    activeAlternativesOwner = ownerToken;
    activeOwnerRef.current = ownerToken;
    loadingRef.current = true;
    const prevRelease = foregroundReleaseRef.current;
    const releaseFg = acquireForegroundSim();
    foregroundReleaseRef.current = releaseFg;
    prevRelease?.();
    setLoading(true);
    setError(null);
    try {
      const res = await previewAlternatives(chainRequest, node.node_path);
      if (!isMountedRef.current || seq !== previewSeqRef.current) return;
      loadingRef.current = false;
      setAlternatives(res);
      setLoading(false);
    } catch (err) {
      if (!isMountedRef.current || seq !== previewSeqRef.current) return;
      loadingRef.current = false;
      setLoading(false);
      const msg = err instanceof Error ? err.message : String(err);
      if (/cancel/i.test(msg)) return;
      setError(msg);
    } finally {
      if (activeAlternativesOwner === ownerToken) {
        activeAlternativesOwner = null;
      }
      if (activeOwnerRef.current === ownerToken) {
        activeOwnerRef.current = null;
      }
      releaseFg();
      if (foregroundReleaseRef.current === releaseFg) {
        foregroundReleaseRef.current = null;
      }
    }
  }, [chainRequest, node.node_path]);

  // Clear cached/in-flight alternatives whenever node path or chainRequest changes
  useEffect(() => {
    previewSeqRef.current += 1;
    loadingRef.current = false;
    releaseForegroundSlot();
    cancelOwnedAlternatives();
    setAlternatives(null);
    setLoading(false);
    setError(null);
    setOpen(false);
  }, [
    node.node_path_key,
    node.source_id,
    chainRequest,
    catalog,
    releaseForegroundSlot,
    cancelOwnedAlternatives,
  ]);

  // Reset transient state cleanly when closed & keep portaled panel viewport-aware
  useEffect(() => {
    if (!open) {
      previewSeqRef.current += 1;
      loadingRef.current = false;
      releaseForegroundSlot();
      cancelOwnedAlternatives();
      setLoading(false);
      setError(null);
      setFilterText("");
      setFixedStyle(null);
      return;
    }

    const updatePosition = (evt?: Event) => {
      if (evt && panelRef.current && evt.target instanceof Node && panelRef.current.contains(evt.target)) {
        return;
      }
      const btn = triggerRef.current;
      if (!btn) return;
      const rect = btn.getBoundingClientRect();
      // In jsdom / zero-layout environments keep fixed fallback
      if (rect.width === 0 && rect.height === 0) {
        setFixedStyle(null);
        return;
      }

      // Close if the trigger scrolled completely out of the viewport
      if (
        rect.bottom <= 0 ||
        rect.top >= window.innerHeight ||
        rect.right <= 0 ||
        rect.left >= window.innerWidth
      ) {
        setOpen(false);
        return;
      }

      // Close if the trigger scrolled outside any visible scrollable ancestor
      for (
        let ancestor = btn.parentElement;
        ancestor && ancestor !== document.documentElement;
        ancestor = ancestor.parentElement
      ) {
        const style = window.getComputedStyle(ancestor);
        const clipsX = /(auto|scroll|hidden|clip)/.test(style.overflowX);
        const clipsY = /(auto|scroll|hidden|clip)/.test(style.overflowY);
        const isScrollWrapper = ancestor.classList.contains("mi2-table-wrapper");
        if (!clipsX && !clipsY && !isScrollWrapper) continue;
        const pr = ancestor.getBoundingClientRect();
        if (pr.width <= 0 || pr.height <= 0) continue;
        const outsideY =
          (clipsY || isScrollWrapper) && (rect.bottom <= pr.top || rect.top >= pr.bottom);
        const outsideX =
          (clipsX || isScrollWrapper) && (rect.right <= pr.left || rect.left >= pr.right);
        if (outsideX || outsideY) {
          setOpen(false);
          return;
        }
      }

      const panelWidth = Math.min(440, window.innerWidth - 16);
      const spaceBelow = window.innerHeight - rect.bottom - 12;
      const openAbove = spaceBelow < 280 && rect.top > spaceBelow;
      const clampedLeft = Math.max(
        8,
        Math.min(rect.left, window.innerWidth - panelWidth - 8),
      );
      setFixedStyle(
        openAbove
          ? {
              position: "fixed",
              left: clampedLeft,
              bottom: Math.max(8, window.innerHeight - rect.top + 6),
              width: panelWidth,
            }
          : {
              position: "fixed",
              left: clampedLeft,
              top: Math.max(8, Math.min(rect.bottom + 6, window.innerHeight - 64)),
              width: panelWidth,
            },
      );
    };

    updatePosition();

    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node;
      const insideTrigger = containerRef.current?.contains(target) ?? false;
      const insidePanel = panelRef.current?.contains(target) ?? false;
      if (!insideTrigger && !insidePanel) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", updatePosition, { capture: true, passive: true });
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", updatePosition, { capture: true });
    };
  }, [open, releaseForegroundSlot, cancelOwnedAlternatives]);

  const handleToggle = () => {
    if (open) {
      setOpen(false);
    } else {
      setOpen(true);
      if (alternatives === null) void loadAlternatives();
    }
  };

  const visibleAlternatives = useMemo(() => {
    if (!alternatives) return [];
    const out: AlternativePreview[] = [];
    for (const alt of alternatives) {
      // Defensive Tier-1 guard: never render disabled/stripped content
      if (isTier1DisabledEntity(alt.source_id, alt.label)) continue;
      const isUnlocked = alt.requirement_status === "Unlocked";
      if (!previewLocked && !isUnlocked && !alt.is_current_selection) continue;
      if (
        filterText.trim() &&
        fuzzyScore(
          filterText,
          `${alt.label} ${alt.skill_id ? alt.skill_id.split(":").pop() ?? "" : ""}`,
        ) <= 0
      ) {
        continue;
      }
      out.push(alt);
    }
    return out;
  }, [alternatives, previewLocked, filterText]);

  const current = alternatives?.find((alt) => alt.is_current_selection);
  const reasonBadge = REASON_LABELS[node.selection_reason];
  if (node.selection_reason === "StockSupplement") {
    if (node.source_kind === "UseBankStock") return <span>{node.source_label}</span>;
    return (
      <span title="This batch uses other materials in stock. Choose a source on the main row to use only that recipe.">
        {node.source_label}
        <small className={`block ${reasonBadge.tone}`}>{reasonBadge.text}</small>
      </span>
    );
  }
  const isCurrentPreferred = preferredSourceId === node.source_id;

  // Mirror stock::convertible. Bank-only is a valid way to stop at existing stock.
  function cannotReplenish(kind: SourceKind) {
    if (chainRequest.mode !== "MaxFromStock" || node.node_path.length <= 1 ||
        kind === "UseBankStock" || "Recipe" in kind || "Openable" in kind || "BuryItem" in kind) return false;
    if ("Passive" in kind) {
      const recipe = catalog?.recipes.find(r => r.id === kind.Passive.recipe_id && r.skill_id === kind.Passive.skill_id);
      return recipe?.ingredient_item_ids.length === 0;
    }
    return true;
  }

  const stockWarning = "Cannot replenish this ingredient in Max From Stock. Use Target Quantity to include gathering.";
  const panel = open ? (
    <div
      ref={panelRef}
      id={panelId}
      data-testid={`source-dropdown-panel-${node.node_path_key}`}
      style={fixedStyle && compactLabel ? {
        ...fixedStyle,
        maxHeight: fixedStyle.bottom != null ? window.innerHeight - Number(fixedStyle.bottom) - 8 : window.innerHeight - Number(fixedStyle.top) - 8,
        overflowY:"auto",
      } : fixedStyle ?? undefined}
      className={`${
        fixedStyle ? "z-50" : "fixed left-2 top-2 z-50 w-[440px] max-w-[92vw]"
      } mi2-popover overflow-hidden`}
    >
      {compactLabel && <h3 className="source-heading">{node.display_name} · Compare sources</h3>}
      {/* Header + Filter Input */}
      <div className="flex items-center gap-2 border-b border-[var(--mi2-border)] bg-[var(--mi2-rail)] px-3 py-2">
        <Search className="h-3.5 w-3.5 shrink-0 text-slate-400" aria-hidden="true" />
        <input
          type="text"
          aria-label={`Filter alternative sources for ${node.display_name}`}
          value={filterText}
          onChange={(e) => setFilterText(e.target.value)}
          placeholder={`Filter sources for ${node.display_name}…`}
          className="min-w-0 flex-1 bg-transparent text-xs text-slate-100 placeholder:text-slate-500 focus:outline-none"
        />
        {node.selection_reason === "ExplicitOverride" && onResetSourceOverride && (
          <button
            type="button"
            onClick={() => {
              onResetSourceOverride();
              setOpen(false);
            }}
            className="inline-flex shrink-0 items-center gap-1 rounded border border-amber-500/45 bg-amber-500/15 px-2 py-0.5 text-[11px] font-semibold text-amber-200 transition hover:bg-amber-500/25"
          >
            <RotateCcw className="h-3 w-3" aria-hidden="true" />
            Reset to Auto
          </button>
        )}
        <button
          type="button"
          onClick={() => void loadAlternatives()}
          aria-label="Refresh alternative previews"
          className="rounded p-1 text-slate-400 hover:bg-slate-800 hover:text-slate-100"
        >
          <RefreshCw
            className={`h-3.5 w-3.5 ${loading ? "animate-spin text-amber-300" : ""}`}
            aria-hidden="true"
          />
        </button>
      </div>

      {/* Body */}
      <div className="max-h-[min(40vh,20rem)] overflow-y-auto p-1.5">
        {loading && !alternatives && (
          <div className="flex items-center justify-center gap-2 py-6 text-xs text-slate-400">
            <RefreshCw className="h-4 w-4 animate-spin text-amber-400" aria-hidden="true" />
            Evaluating Stage-1 deltas across unlocked sources…
          </div>
        )}

        {error && (
          <div
            role="alert"
            className="m-1 rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-200"
          >
            Failed to load alternatives: {error}
          </div>
        )}

        {!loading && !error && alternatives === null && (
          <div
            data-testid="source-dropdown-cancelled"
            className="flex flex-col items-center justify-center gap-2 py-5 text-center text-xs text-slate-400"
          >
            <span>Alternative preview was cancelled or has not loaded yet.</span>
            <button
              type="button"
              onClick={() => void loadAlternatives()}
              className="inline-flex items-center gap-1 rounded border border-slate-700 bg-slate-800 px-2.5 py-1 text-[11px] font-medium text-slate-200 hover:bg-slate-700"
            >
              <RefreshCw className="h-3 w-3" aria-hidden="true" />
              Reload alternatives
            </button>
          </div>
        )}

        {!loading && !error && alternatives !== null && visibleAlternatives.length === 0 && (
          <div className="py-5 text-center text-xs text-slate-400">
            No matching alternative sources found.
          </div>
        )}

        <div className="space-y-1">
          {visibleAlternatives.map((alt) => {
            const lockedReasons = lockDescriptions(alt);
            const elapsedDelta = alt.wall_clock_hours != null && current?.wall_clock_hours != null
              ? alt.wall_clock_hours - current.wall_clock_hours
              : alt.delta.delta_time_hours;
            const isLocked = alt.requirement_status !== "Unlocked";
            const isPref = preferredSourceId === alt.source_id;
            const iconUrl =
              getSourceIconUrl(catalog, alt.source_kind, alt.skill_id) ??
              resolveIconForEntity(catalog, node.item_id, alt.skill_id);

            return (
              <div
                key={alt.source_id}
                className={`flex items-start gap-1.5 rounded-lg border p-2 transition ${
                  alt.is_current_selection
                    ? "border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)]"
                    : "border-[var(--mi2-border)] bg-[var(--mi2-surface)] hover:border-[var(--mi2-border-strong)] hover:bg-[var(--mi2-surface-hover)]"
                }`}
              >
                <button
                  type="button"
                  onClick={() => {
                    onSelectSource(alt.source_id);
                    setOpen(false);
                  }}
                  className="min-w-0 flex-1 text-left"
                >
                  <div className="flex flex-wrap items-center gap-1.5">
                    <GameIcon iconUrl={iconUrl} label={alt.label} size={18} decorative />
                    <span className="text-xs font-semibold text-slate-100">{alt.label}</span>
                    {alt.is_current_selection && (
                      <span className="inline-flex items-center gap-0.5 rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-amber-200">
                        <Check className="h-3 w-3" aria-hidden="true" />
                        Current
                      </span>
                    )}
                    {alt.cycle_detected && (
                      <span className="inline-flex items-center gap-0.5 rounded bg-rose-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-rose-200">
                        <AlertTriangle className="h-3 w-3" aria-hidden="true" />
                        Cycle
                      </span>
                    )}
                    {isLocked && (
                      <span
                        title={lockedReasons.length > 0 ? lockedReasons.join(" · ") : "Locked"}
                        className="inline-flex items-center gap-0.5 rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-amber-300"
                      >
                        <Lock className="h-3 w-3" aria-hidden="true" />
                        {lockedReasons[0] ?? "Locked"}
                      </span>
                    )}
                  </div>

                  {cannotReplenish(alt.source_kind) && (
                    <small className="block text-amber-300">{stockWarning}</small>
                  )}
                  {!alt.blocked_reason && compactLabel && (() => {
                    if (alt.denominator_hours <= 1e-9) {
                      return (
                        <div className="source-total">
                          {alt.net_gp_total != null && Number.isFinite(alt.net_gp_total)
                            ? `${formatCompact(alt.net_gp_total)} GP total · Instant`
                            : "Instant"}
                        </div>
                      );
                    }
                    const totalGp = alt.true_net_gp_per_hr * alt.denominator_hours;
                    const parts: string[] = [];
                    if (Number.isFinite(totalGp)) {
                      parts.push(`${formatCompact(totalGp)} GP total`);
                    }
                    if (Number.isFinite(alt.true_net_gp_per_hr)) {
                      parts.push(`${formatCompact(alt.true_net_gp_per_hr)} GP/hr`);
                    }
                    return parts.length > 0 ? (
                      <div className="source-total">{parts.join(" · ")}</div>
                    ) : null;
                  })()}
                  {/* Inline Live Delta Pills */}
                  {alt.blocked_reason ? (
                    <small className="block text-amber-300">{alt.blocked_reason}</small>
                  ) : alt.is_current_selection || current?.blocked_reason ? (
                    <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-[11px] text-slate-400 tabular-nums">
                      {alt.wall_clock_hours != null && <span>{formatHours(alt.wall_clock_hours)} elapsed</span>}
                      <span>
                        {chainRequest.denominator === "WallClockMax" || alt.active_hours <= 1e-12
                          ? "Elapsed" : "Active"}:{" "}
                        {Number.isFinite(alt.effective_target_xp_per_hr)
                          ? formatCompact(alt.effective_target_xp_per_hr)
                          : "—"}{" "}
                        XP/hr
                      </span>
                      {!compactLabel && (
                        <span>
                          {Number.isFinite(alt.true_net_gp_per_hr)
                            ? formatCompact(alt.true_net_gp_per_hr)
                            : "—"}{" "}
                          GP/hr
                        </span>
                      )}
                      {alt.death_probability > 0 && <span className="text-rose-300">{formatNumber(100 * alt.death_probability)}% death risk</span>}
                    </div>
                  ) : (
                    <div className="mt-1.5 flex flex-wrap items-center gap-1 tabular-nums">
                      <span
                        className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold ${deltaPillTone(
                          elapsedDelta,
                          true,
                          1 / 7200,
                        )}`}
                      >
                        Δ {alt.wall_clock_hours != null && current?.wall_clock_hours != null ? "Elapsed" : "Time"} {formatSignedHours(elapsedDelta)}
                      </span>
                      <span
                        className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold ${deltaPillTone(
                          alt.delta.delta_target_xp_per_hr,
                          false,
                          0.5,
                        )}`}
                      >
                        {formatSignedDelta(alt.delta.delta_target_xp_per_hr, "XP/hr")}
                      </span>
                      <span
                        className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold ${deltaPillTone(
                          alt.delta.delta_net_gp_per_hr,
                          false,
                          0.5,
                        )}`}
                      >
                        {formatSignedDelta(alt.delta.delta_net_gp_per_hr, "GP/hr")}
                      </span>
                      <span
                        className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold ${deltaPillTone(
                          alt.delta.delta_death_pct,
                          true,
                          0.05,
                        )}`}
                      >
                        {formatSignedDeathPct(alt.delta.delta_death_pct)}
                      </span>
                    </div>
                  )}
                </button>

                <button
                  type="button"
                  title={
                    isPref
                      ? `Remove ${alt.label} as Preferred Source for ${node.display_name}`
                      : `Save ${alt.label} as Preferred Source in Profile`
                  }
                  aria-label="Save as preferred source"
                  aria-pressed={isPref}
                  onClick={(e) => {
                    e.stopPropagation();
                    onSavePreferredSource(node.item_id, alt.source_id);
                  }}
                  className={`mt-0.5 shrink-0 rounded-md border p-1 transition ${
                    isPref
                      ? "border-amber-500/60 bg-amber-500/20 text-amber-300"
                      : "border-slate-700 bg-slate-950 text-slate-400 hover:border-amber-500/40 hover:text-amber-200"
                  }`}
                >
                  <Star
                    className={`h-3.5 w-3.5 ${isPref ? "fill-amber-400" : ""}`}
                    aria-hidden="true"
                  />
                </button>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  ) : null;

  // Currency production includes funds drawn from the wallet and side drops.
  const saleGp = node.qty_produced - node.qty_from_bank - node.qty_from_side_drops;
  const triggerIconUrl = getSourceIconUrl(catalog, node.source_kind, node.skill_id);

  return (
    <div ref={containerRef} className="relative inline-block max-w-full">
      <button
        ref={triggerRef}
        disabled={disabled}
        title={compactLabel ? node.source_label + " · " + reasonBadge.text : undefined}
        data-compare={compare}
        type="button"
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        onClick={handleToggle}
        className="group inline-flex max-w-[260px] items-center gap-1.5 rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-2.5 py-1 text-left text-xs font-medium text-[var(--mi2-text)] transition hover:border-[var(--mi2-gold-border)] hover:bg-[var(--mi2-surface-hover)]"
      >
        {!compare && triggerIconUrl && (
          <GameIcon
            iconUrl={triggerIconUrl}
            label={node.source_label}
            size={16}
            decorative
            className="mi2-sprite"
          />
        )}
        <span className="truncate">{compare ? "Compare sources" : compactLabel || node.source_label}</span>
        {!compactLabel && <span className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] font-semibold ${reasonBadge.tone}`}>
          {reasonBadge.text}
        </span>}
        {isCurrentPreferred && (
          <Star
            className="h-3 w-3 shrink-0 fill-amber-400 text-amber-400"
            aria-label="Preferred source"
          />
        )}
        <ChevronDown
          className={`h-3.5 w-3.5 shrink-0 text-slate-400 transition-transform group-hover:text-amber-300 ${
            open ? "rotate-180" : ""
          }`}
          aria-hidden="true"
        />
      </button>

      {cannotReplenish(node.source_kind) && (
        <small className="block text-amber-300">{stockWarning}</small>
      )}

      {!compare && typeof node.source_kind === "object" && "SellItem" in node.source_kind &&
        node.actions_completed > 0 && (
          <small className="block">
            Manual sale · {formatNumber(node.actions_completed)} sold for {formatNumber(saleGp)} GP
            <br />
            Newly gathered items only. Bank stock stays untouched.
          </small>
        )}

      {panel && typeof document !== "undefined" ? createPortal(panel, document.body) : panel}
    </div>
  );
}
