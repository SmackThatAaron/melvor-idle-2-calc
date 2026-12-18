import { AlertTriangle, Search, Sliders, X } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import { formatNumber, shortEntityId } from "../../lib/format";
import type {
  AggregatedStats,
  CatalogIndexDto,
  ChainSimulationReport,
  NodeReport,
  SchemaWarning,
  StatBreakdown,
  SyncStatusDto,
} from "../../lib/types";
import { flattenNodeTree } from "./SupplyTreeTable";
import { resolveIconForEntity } from "./TargetPicker";

export interface StatInspectorDrawerProps {
  open: boolean;
  node?: NodeReport | null;
  report?: ChainSimulationReport | null;
  directStats?: AggregatedStats | null;
  directContextLabel?: string | null;
  directIconUrl?: string | null;
  catalog: CatalogIndexDto | null;
  syncStatus: SyncStatusDto | null;
  onClose: () => void;
  onSelectNode?: (node: NodeReport) => void;
}

function formatStatVal(val: number): string {
  if (!Number.isFinite(val)) return "—";
  const abs = Math.abs(val);
  if (abs === 0) return "0";
  if (abs < 10) return Number(val.toFixed(4)).toString();
  return formatNumber(val, 2);
}

function formatConditionWeight(weight: number): { label: string; tone: string } {
  if (weight >= 0.999) {
    return { label: "Active", tone: "bg-emerald-500/15 text-emerald-300" };
  }
  if (weight <= 0.001) {
    return { label: "Inactive", tone: "bg-slate-800 text-slate-400" };
  }
  return {
    label: `${Math.round(weight * 100)}% Weighted`,
    tone: "bg-sky-500/15 text-sky-200",
  };
}

function StatBreakdownCard({
  breakdown,
  defaultExpanded = false,
}: {
  breakdown: StatBreakdown;
  defaultExpanded?: boolean;
}) {
  const [expanded, setExpanded] = useState(defaultExpanded);

  return (
    <div className="rounded-xl border border-slate-800 bg-slate-950/75">
      <button
        type="button"
        aria-expanded={expanded}
        onClick={() => setExpanded((v) => !v)}
        className="flex w-full items-center justify-between gap-2 px-3 py-2 text-left text-xs hover:bg-slate-900/80"
      >
        <div className="min-w-0">
          <div className="truncate font-semibold text-slate-100">
            {shortEntityId(breakdown.stat_key)}
          </div>
          <div className="truncate font-mono text-[10px] text-slate-500">{breakdown.stat_key}</div>
        </div>

        <div className="flex shrink-0 items-center gap-2 tabular-nums">
          {breakdown.clamped_from != null && (
            <span className="rounded border border-amber-500/45 bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-amber-200">
              Clamped from {formatStatVal(breakdown.clamped_from)}
            </span>
          )}
          <span className="rounded bg-slate-800 px-2 py-0.5 font-bold text-sky-200">
            {formatStatVal(breakdown.final_value)}
          </span>
          <span className="text-[10px] text-slate-400">
            ({breakdown.contributions.length})
          </span>
        </div>
      </button>

      {expanded && (
        <div className="border-t border-slate-800/80 px-3 py-2">
          {breakdown.contributions.length === 0 ? (
            <p className="text-[11px] text-slate-500">Base value only (no active modifiers).</p>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full border-separate border-spacing-0 text-left text-[11px] tabular-nums">
                <thead className="text-[10px] text-slate-400 uppercase">
                  <tr>
                    <th scope="col" className="border-b border-slate-800 px-2 py-1">
                      Source
                    </th>
                    <th scope="col" className="border-b border-slate-800 px-2 py-1">
                      Kind
                    </th>
                    <th scope="col" className="border-b border-slate-800 px-2 py-1 text-right">
                      Base
                    </th>
                    <th scope="col" className="border-b border-slate-800 px-2 py-1 text-right">
                      Mult / Scale
                    </th>
                    <th scope="col" className="border-b border-slate-800 px-2 py-1">
                      Status
                    </th>
                    <th scope="col" className="border-b border-slate-800 px-2 py-1 text-right">
                      Effective
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {breakdown.contributions.map((c, idx) => {
                    const status = formatConditionWeight(c.condition_weight);
                    return (
                      <tr key={`${c.source_id}-${idx}`}>
                        <td className="border-b border-slate-800/50 px-2 py-1.5">
                          <div className="font-medium text-slate-100">{c.source_name}</div>
                          {c.via_stat_group && (
                            <div className="text-[10px] text-violet-300">
                              via {shortEntityId(c.via_stat_group)}
                            </div>
                          )}
                        </td>
                        <td className="border-b border-slate-800/50 px-2 py-1.5">
                          <span className="rounded bg-slate-800 px-1.5 py-0.5 text-[10px] text-slate-300">
                            {c.source_kind}
                          </span>
                        </td>
                        <td className="border-b border-slate-800/50 px-2 py-1.5 text-right text-slate-300">
                          {formatStatVal(c.base_value)}
                        </td>
                        <td className="border-b border-slate-800/50 px-2 py-1.5 text-right text-slate-400">
                          ×{formatStatVal(c.source_multiplier * c.scaling_factor)}
                        </td>
                        <td className="border-b border-slate-800/50 px-2 py-1.5">
                          <span className={`rounded px-1.5 py-0.5 text-[10px] font-semibold ${status.tone}`}>
                            {status.label}
                          </span>
                        </td>
                        <td
                          className={`border-b border-slate-800/50 px-2 py-1.5 text-right font-semibold ${
                            c.effective_value > 0
                              ? "text-emerald-300"
                              : c.effective_value < 0
                                ? "text-amber-200"
                                : "text-slate-400"
                          }`}
                        >
                          {c.effective_value > 0 ? "+" : ""}
                          {formatStatVal(c.effective_value)}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

export function StatInspectorDrawer({
  open,
  node = null,
  report = null,
  directStats = null,
  directContextLabel = null,
  directIconUrl = null,
  catalog,
  syncStatus,
  onClose,
  onSelectNode,
}: StatInspectorDrawerProps) {
  const [filterQuery, setFilterQuery] = useState("");
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const pressedOutsideRef = useRef(false);
  const titleId = useId();

  useEffect(() => {
    const dialog = dialogRef.current;
    if (open) {
      if (dialog && !dialog.open) dialog.showModal();
    } else {
      setFilterQuery("");
      if (dialog && dialog.open) dialog.close();
    }
  }, [open]);

  // Light-dismiss fallback for WebKitGTK
  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog || typeof HTMLDialogElement === "undefined" || "closedBy" in HTMLDialogElement.prototype) {
      return;
    }
    const isOutside = (e: PointerEvent) => {
      const r = dialog.getBoundingClientRect();
      return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
    };
    const onDown = (e: PointerEvent) => {
      pressedOutsideRef.current = isOutside(e);
    };
    const onUp = (e: PointerEvent) => {
      if (pressedOutsideRef.current && isOutside(e)) dialog.close();
      pressedOutsideRef.current = false;
    };
    dialog.addEventListener("pointerdown", onDown);
    dialog.addEventListener("pointerup", onUp);
    return () => {
      dialog.removeEventListener("pointerdown", onDown);
      dialog.removeEventListener("pointerup", onUp);
    };
  }, []);

  const allNodes = useMemo(
    () => (report ? flattenNodeTree(report.root) : []),
    [report],
  );
  const activeNode = node ?? report?.root ?? null;
  const stats = directStats ?? activeNode?.stat_breakdown ?? null;
  const activeNodeKey = activeNode?.node_path_key ?? directContextLabel ?? "direct";

  const combinedWarnings = useMemo<
    Array<{ warning: SchemaWarning; otherNodeNames: string[] }>
  >(() => {
    const byKey = new Map<
      string,
      { warning: SchemaWarning; otherNodeNames: Set<string> }
    >();

    const addWarning = (w: SchemaWarning, otherNodeName?: string | null) => {
      const key = `${w.kind}|${w.path}|${w.key}`;
      const existing = byKey.get(key);
      if (existing) {
        if (otherNodeName) existing.otherNodeNames.add(otherNodeName);
        return;
      }
      const names = new Set<string>();
      if (otherNodeName) names.add(otherNodeName);
      byKey.set(key, { warning: w, otherNodeNames: names });
    };

    if (allNodes.length > 0) {
      // Active node first so its warnings appear cleanly without an "other node" tag when primary
      for (const w of activeNode?.stat_breakdown?.unmodeled_modifiers ?? []) {
        addWarning(w, null);
      }
      for (const n of allNodes) {
        if (activeNode && n.node_path_key === activeNode.node_path_key) continue;
        for (const w of n.stat_breakdown?.unmodeled_modifiers ?? []) {
          addWarning(w, n.display_name);
        }
      }
    } else {
      for (const w of directStats?.unmodeled_modifiers ?? []) {
        addWarning(w, null);
      }
    }

    for (const w of catalog?.unmodeled_schema_warnings ?? []) {
      addWarning(w, null);
    }
    for (const w of syncStatus?.unmodeled_schema_warnings ?? []) {
      addWarning(w, null);
    }

    return Array.from(byKey.values()).map(({ warning, otherNodeNames }) => ({
      warning,
      otherNodeNames: Array.from(otherNodeNames),
    }));
  }, [
    allNodes,
    activeNode,
    directStats?.unmodeled_modifiers,
    catalog?.unmodeled_schema_warnings,
    syncStatus?.unmodeled_schema_warnings,
  ]);

  const statList = useMemo<Array<{ group: string; breakdown: StatBreakdown }>>(() => {
    if (!stats) return [];
    const list: Array<{ group: string; breakdown: StatBreakdown }> = [
      ...Object.values(stats.global_stats).map((breakdown) => ({ group: "global", breakdown })),
      ...Object.values(stats.component_stats).map((breakdown) => ({
        group: "component",
        breakdown,
      })),
      { group: "auto_eat", breakdown: stats.auto_eat_threshold },
      { group: "auto_eat", breakdown: stats.auto_eat_limit },
      { group: "auto_eat", breakdown: stats.auto_eat_efficiency },
    ];
    if (stats.ranching_pack_satisfaction) {
      list.push({ group: "ranching", breakdown: stats.ranching_pack_satisfaction });
    }
    const q = filterQuery.trim().toLowerCase();
    if (!q) return list;
    return list.filter(
      ({ breakdown: b }) =>
        b.stat_key.toLowerCase().includes(q) ||
        b.contributions.some(
          (c) =>
            c.source_name.toLowerCase().includes(q) ||
            c.source_kind.toLowerCase().includes(q) ||
            (c.via_stat_group?.toLowerCase().includes(q) ?? false),
        ),
    );
  }, [stats, filterQuery]);

  const closedByAny = { closedby: "any" } as Record<string, string>;

  return (
    <dialog
      ref={dialogRef}
      data-testid="stat-inspector-drawer"
      aria-labelledby={titleId}
      onClose={() => {
        if (dialogRef.current) dialogRef.current.returnValue = "";
        onClose();
      }}
      className="mi2-drawer-dialog w-full max-w-3xl text-slate-100"
      {...closedByAny}
    >
      <div className="flex h-full max-h-[calc(100vh-2rem)] flex-col">
        {/* Header */}
        <div className="flex items-center justify-between border-b border-slate-700 px-5 py-3.5">
          <div className="flex items-center gap-2">
            <Sliders className="h-4 w-4 text-sky-400" aria-hidden="true" />
            <h1 id={titleId} className="text-sm font-bold text-slate-100">
              Stat Provenance Inspector
            </h1>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close stat inspector drawer"
            className="rounded p-1 text-slate-400 hover:bg-slate-800 hover:text-slate-100"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>

        {/* Node Selector & Filter Bar */}
        <div className="flex flex-wrap items-center gap-2 border-b border-slate-800 bg-slate-900/90 px-5 py-2.5 text-xs">
          {activeNode && allNodes.length > 0 && onSelectNode ? (
            <div className="flex items-center gap-2">
              <GameIcon
                iconUrl={resolveIconForEntity(catalog, activeNode.item_id, activeNode.skill_id)}
                label={activeNode.display_name}
                size={20}
                decorative
              />
              <label htmlFor="stat-inspector-node-select" className="visually-hidden">
                Inspect chain node
              </label>
              <select
                id="stat-inspector-node-select"
                value={activeNode.node_path_key}
                onChange={(e) => {
                  const found = allNodes.find((n) => n.node_path_key === e.target.value);
                  if (found) onSelectNode(found);
                }}
                className="rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1 text-xs font-medium text-slate-100"
              >
                {allNodes.map((n) => (
                  <option key={n.node_path_key} value={n.node_path_key}>
                    {n.display_name} — {n.source_label}
                  </option>
                ))}
              </select>
            </div>
          ) : directContextLabel ? (
            <div className="flex items-center gap-2">
              <GameIcon
                iconUrl={directIconUrl}
                label={directContextLabel}
                size={20}
                decorative
              />
              <span className="font-semibold text-slate-100">{directContextLabel}</span>
            </div>
          ) : null}

          <div className="flex min-w-[200px] flex-1 items-center gap-1.5 rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1">
            <Search className="h-3.5 w-3.5 text-slate-400" aria-hidden="true" />
            <input
              type="text"
              aria-label="Filter stats and modifier sources"
              value={filterQuery}
              onChange={(e) => setFilterQuery(e.target.value)}
              placeholder="Filter stats or modifier sources…"
              className="min-w-0 flex-1 bg-transparent text-xs text-slate-100 placeholder:text-slate-500 focus:outline-none"
            />
          </div>
        </div>

        {/* Body */}
        <div className="flex-1 space-y-3 overflow-y-auto p-5">
          {!open ? null : (
            <>
              {/* Unmodeled Schema / Patch Modifier Warnings */}
          {combinedWarnings.length > 0 && (
            <div
              role="alert"
              data-testid="unmodeled-schema-warnings"
              className="rounded-xl border border-amber-500/50 bg-amber-500/10 p-3.5 text-xs text-amber-100"
            >
              <div className="mb-2 flex items-center gap-1.5 font-bold text-amber-200">
                <AlertTriangle className="h-4 w-4 text-amber-400" aria-hidden="true" />
                Unmodeled Patch Modifiers &amp; Schema Warnings ({combinedWarnings.length})
              </div>
              <ul className="space-y-1.5 text-[11px]">
                {combinedWarnings.map(({ warning: w, otherNodeNames }) => (
                  <li
                    key={`${w.kind}|${w.path}|${w.key}`}
                    className="rounded border border-amber-500/25 bg-slate-950/60 px-2.5 py-1.5"
                  >
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="rounded bg-amber-500/20 px-1.5 py-0.5 font-semibold text-amber-200">
                        {w.kind}
                      </span>
                      {otherNodeNames.length > 0 && (
                        <span className="rounded bg-sky-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-sky-200">
                          Node: {otherNodeNames.join(", ")}
                        </span>
                      )}
                      <code className="font-mono font-semibold text-amber-100">{w.key}</code>
                      <span className="font-mono text-[10px] text-slate-400">{w.path}</span>
                    </div>
                    <div className="mt-0.5 text-slate-300">{w.detail}</div>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {!stats ? (
            <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-6 text-center text-xs text-slate-400">
              No stat breakdown was recorded for this node.
            </div>
          ) : statList.length === 0 ? (
            <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-6 text-center text-xs text-slate-400">
              No stats match &ldquo;{filterQuery}&rdquo;.
            </div>
          ) : (
            <div className="space-y-2">
              {statList.map(({ group, breakdown }) => (
                <StatBreakdownCard
                  key={`${activeNodeKey}::${group}::${breakdown.stat_key}`}
                  breakdown={breakdown}
                  defaultExpanded={breakdown.contributions.length > 0}
                />
              ))}
            </div>
          )}
            </>
          )}
        </div>
      </div>
    </dialog>
  );
}
