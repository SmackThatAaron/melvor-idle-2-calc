import {
  Background,
  Controls,
  Handle,
  MarkerType,
  MiniMap,
  Position,
  ReactFlow,
  useReactFlow,
  type Edge,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { AlertTriangle, Link2, Shield, Sliders } from "lucide-react";
import { useEffect, useMemo, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import { formatCompact, formatGp, formatHours, formatPercent } from "../../lib/format";
import type {
  CatalogIndexDto,
  ChainRequest,
  ChainSimulationReport,
  CombatTarget,
  NodeReport,
  PlayerProfile,
} from "../../lib/types";
import { SourceDropdown } from "./SourceDropdown";
import { flattenNodeTree, sourceKindToCombatTarget } from "./SupplyTreeTable";
import { resolveIconForEntity } from "./TargetPicker";

export interface DagGraphTabProps {
  report: ChainSimulationReport;
  chainRequest: ChainRequest;
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  previewLocked: boolean;
  onSwapSource: (node: NodeReport, sourceId: string) => void;
  onResetSourceOverride?: (nodePathKey: string) => void;
  onSavePreferredSource: (itemId: string, sourceId: string, nodePathKey?: string) => void;
  onInspectNodeStats: (node: NodeReport) => void;
  onOpenCombatLab: (target: CombatTarget) => void;
}

interface SupplyDagNodeData extends Record<string, unknown> {
  nodeReport: NodeReport;
  iconUrl: string | null;
  totalXp: number;
  totalCostGp: number;
  isRoot: boolean;
  isSelected: boolean;
}

type SupplyDagNode = Node<SupplyDagNodeData, "supplyNode">;

function SupplyChainNodeCard({ data }: NodeProps<SupplyDagNode>) {
  const { nodeReport, iconUrl, totalXp, totalCostGp, isRoot, isSelected } = data;
  return (
    <div
      className={`w-[236px] rounded-xl border bg-[#0f172a] p-2.5 text-xs shadow-lg transition ${
        isSelected
          ? "border-amber-400 ring-2 ring-amber-500/35"
          : isRoot
            ? "border-emerald-500/60"
            : "border-slate-700 hover:border-slate-500"
      }`}
    >
      <Handle type="target" position={Position.Left} className="!h-2.5 !w-2.5 !bg-amber-400" />
      <Handle type="source" position={Position.Right} className="!h-2.5 !w-2.5 !bg-sky-400" />

      <div className="flex items-start gap-2">
        <GameIcon iconUrl={iconUrl} label={nodeReport.display_name} size={24} decorative />
        <div className="min-w-0 flex-1">
          <div className="truncate font-semibold text-slate-100">{nodeReport.display_name}</div>
          <div className="truncate text-[11px] text-slate-400">{nodeReport.source_label}</div>
        </div>
        <span className="shrink-0 rounded bg-slate-800 px-1.5 py-0.5 text-[10px] font-semibold text-slate-200 tabular-nums">
          ×{formatCompact(nodeReport.qty_demanded)}
        </span>
      </div>

      <div className="mt-2 flex flex-wrap items-center gap-1 text-[10px] tabular-nums">
        <span className="rounded bg-sky-500/15 px-1.5 py-0.5 font-semibold text-sky-200">
          {formatHours(nodeReport.active_hours)}
        </span>
        {nodeReport.passive_wall_hours > 0 && (
          <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 font-semibold text-emerald-200">
            P: {formatHours(nodeReport.passive_wall_hours)}
          </span>
        )}
        {totalXp > 0 && (
          <span className="rounded bg-emerald-500/10 px-1.5 py-0.5 font-medium text-emerald-300">
            +{formatCompact(totalXp)} XP
          </span>
        )}
        {totalCostGp > 0 && (
          <span className="rounded bg-amber-500/15 px-1.5 py-0.5 font-medium text-amber-200">
            -{formatGp(totalCostGp)}
          </span>
        )}
      </div>

      {(nodeReport.cycle_detected ||
        nodeReport.shared_stock_items.length > 0 ||
        nodeReport.death_probability > 0) && (
        <div className="mt-1.5 flex flex-wrap items-center gap-1 text-[10px]">
          {nodeReport.cycle_detected && (
            <span className="inline-flex items-center gap-0.5 rounded bg-rose-500/20 px-1.5 py-0.5 font-semibold text-rose-200">
              <AlertTriangle className="h-2.5 w-2.5" aria-hidden="true" />
              Cycle
            </span>
          )}
          {nodeReport.shared_stock_items.length > 0 && (
            <span className="inline-flex items-center gap-0.5 rounded bg-sky-500/20 px-1.5 py-0.5 font-semibold text-sky-200">
              <Link2 className="h-2.5 w-2.5" aria-hidden="true" />
              Shared
            </span>
          )}
          {nodeReport.death_probability > 0 && (
            <span className="rounded bg-rose-500/20 px-1.5 py-0.5 font-semibold text-rose-200 tabular-nums">
              {formatPercent(nodeReport.death_probability, 1)} death
            </span>
          )}
        </div>
      )}
    </div>
  );
}

const NODE_TYPES = {
  supplyNode: SupplyChainNodeCard,
};

function DagFitViewSync({ topologyKey }: { topologyKey: string }) {
  const { fitView } = useReactFlow();
  useEffect(() => {
    void fitView({ padding: 0.2 });
  }, [fitView, topologyKey]);
  return null;
}

function buildLayeredDag(
  root: NodeReport,
  catalog: CatalogIndexDto | null,
  selectedPathKey: string,
): { nodes: SupplyDagNode[]; edges: Edge[] } {
  const depthMap = new Map<string, number>();
  let maxDepth = 0;

  const measureDepth = (node: NodeReport, depth: number) => {
    depthMap.set(node.node_path_key, depth);
    if (depth > maxDepth) maxDepth = depth;
    for (const child of node.children) {
      measureDepth(child, depth + 1);
    }
  };
  measureDepth(root, 0);

  // Place inputs on the left (col = maxDepth - depth), root target on the right (col = maxDepth)
  const columns = new Map<number, NodeReport[]>();
  const edges: Edge[] = [];

  const collect = (node: NodeReport) => {
    const depth = depthMap.get(node.node_path_key) ?? 0;
    const col = maxDepth - depth;
    let list = columns.get(col);
    if (!list) {
      list = [];
      columns.set(col, list);
    }
    list.push(node);

    for (const child of node.children) {
      edges.push({
        id: `${child.node_path_key}->${node.node_path_key}`,
        source: child.node_path_key,
        target: node.node_path_key,
        label: `×${formatCompact(child.qty_demanded)}`,
        animated: child.is_self_sustain_consumable,
        markerEnd: { type: MarkerType.ArrowClosed, color: "#64748b" },
        style: {
          stroke: child.cycle_detected
            ? "#f43f5e"
            : child.is_self_sustain_consumable
              ? "#a78bfa"
              : "#475569",
          strokeWidth: 1.75,
        },
        labelStyle: { fill: "#cbd5e1", fontSize: 10, fontWeight: 600 },
        labelBgStyle: { fill: "#0f172a", fillOpacity: 0.9 },
      });
      collect(child);
    }
  };
  collect(root);

  const COL_SPACING = 300;
  const ROW_SPACING = 148;
  const nodes: SupplyDagNode[] = [];

  for (const [col, colNodes] of columns.entries()) {
    const colHeight = (colNodes.length - 1) * ROW_SPACING;
    colNodes.forEach((nodeReport, rowIdx) => {
      const totalXp = Object.values(nodeReport.xp_by_skill).reduce((a, b) => a + b, 0);
      const totalCostGp =
        nodeReport.direct_gp_cost +
        nodeReport.banked_gp_cost +
        nodeReport.non_self_farmed_consumable_gp_cost;
      nodes.push({
        id: nodeReport.node_path_key,
        type: "supplyNode",
        position: {
          x: col * COL_SPACING + 24,
          y: rowIdx * ROW_SPACING - colHeight / 2 + 180,
        },
        data: {
          nodeReport,
          iconUrl: resolveIconForEntity(catalog, nodeReport.item_id, nodeReport.skill_id),
          totalXp,
          totalCostGp,
          isRoot: nodeReport.node_path_key === root.node_path_key,
          isSelected: nodeReport.node_path_key === selectedPathKey,
        },
      });
    });
  }

  return { nodes, edges };
}

export function DagGraphTab({
  report,
  chainRequest,
  catalog,
  profile,
  previewLocked,
  onSwapSource,
  onResetSourceOverride,
  onSavePreferredSource,
  onInspectNodeStats,
  onOpenCombatLab,
}: DagGraphTabProps) {
  const allNodes = useMemo(() => flattenNodeTree(report.root), [report.root]);
  const [selectedPathKey, setSelectedPathKey] = useState<string>(report.root.node_path_key);

  useEffect(() => {
    if (!allNodes.some((n) => n.node_path_key === selectedPathKey)) {
      setSelectedPathKey(report.root.node_path_key);
    }
  }, [allNodes, report.root.node_path_key, selectedPathKey]);

  const selectedNode = useMemo(
    () => allNodes.find((n) => n.node_path_key === selectedPathKey) ?? report.root,
    [allNodes, report.root, selectedPathKey],
  );

  const { nodes, edges } = useMemo(
    () => buildLayeredDag(report.root, catalog, selectedNode.node_path_key),
    [report.root, catalog, selectedNode.node_path_key],
  );

  const topologyKey = useMemo(() => nodes.map((n) => n.id).join("|"), [nodes]);
  const combatTarget = sourceKindToCombatTarget(selectedNode.source_kind, catalog);

  return (
    <div data-testid="dag-graph-panel" className="space-y-3">
      {/* Selected Node Interactive Action Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-xl border border-slate-800 bg-slate-900/80 px-3.5 py-2.5 text-xs">
        <div className="flex flex-wrap items-center gap-2.5">
          <GameIcon
            iconUrl={resolveIconForEntity(catalog, selectedNode.item_id, selectedNode.skill_id)}
            label={selectedNode.display_name}
            size={22}
            decorative
          />
          <div>
            <div className="font-semibold text-slate-100">{selectedNode.display_name}</div>
            <div className="text-[11px] text-slate-400 tabular-nums">
              Qty {formatCompact(selectedNode.qty_demanded)} · Active{" "}
              {formatHours(selectedNode.active_hours)}
            </div>
          </div>

          {selectedNode.selection_reason === "TargetActivity" ? (
            <div
              data-testid={`dag-static-source-badge-${selectedNode.node_path_key}`}
              className="inline-flex max-w-[260px] items-center gap-1.5 rounded-lg border border-emerald-500/30 bg-slate-950/75 px-2.5 py-1 text-xs font-medium text-slate-100"
            >
              <span className="truncate">{selectedNode.source_label}</span>
              <span className="shrink-0 rounded bg-emerald-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-200">
                Target
              </span>
            </div>
          ) : (
            <SourceDropdown
              key={selectedNode.node_path_key}
              node={selectedNode}
              chainRequest={chainRequest}
              catalog={catalog}
              previewLocked={previewLocked}
              preferredSourceId={profile.preferred_sources[selectedNode.item_id]}
              onSelectSource={(sourceId) => onSwapSource(selectedNode, sourceId)}
              onResetSourceOverride={
                onResetSourceOverride
                  ? () => onResetSourceOverride(selectedNode.node_path_key)
                  : undefined
              }
              onSavePreferredSource={(itemId, sourceId) =>
                onSavePreferredSource(itemId, sourceId, selectedNode.node_path_key)
              }
            />
          )}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onClick={() => onInspectNodeStats(selectedNode)}
            className="inline-flex items-center gap-1 rounded-md border border-slate-700 bg-slate-800 px-2.5 py-1 text-xs font-medium text-slate-200 hover:border-sky-500/50 hover:text-sky-200"
          >
            <Sliders className="h-3.5 w-3.5 text-sky-400" aria-hidden="true" />
            Inspect Stats
          </button>

          {combatTarget && (
            <button
              type="button"
              onClick={() => onOpenCombatLab(combatTarget)}
              className="inline-flex items-center gap-1 rounded-md border border-rose-500/45 bg-rose-500/15 px-2.5 py-1 text-xs font-semibold text-rose-200 hover:bg-rose-500/25"
            >
              <Shield className="h-3.5 w-3.5" aria-hidden="true" />
              Open in Combat Lab
            </button>
          )}
        </div>
      </div>

      {/* React Flow Interactive DAG Canvas */}
      <div className="h-[520px] w-full overflow-hidden rounded-xl border border-slate-800 bg-[#070b13]">
        <ReactFlow
          nodes={nodes}
          edges={edges}
          nodeTypes={NODE_TYPES}
          nodesDraggable={false}
          fitView
          fitViewOptions={{ padding: 0.2 }}
          minZoom={0.35}
          maxZoom={1.75}
          onNodeClick={(_evt, node) => setSelectedPathKey(node.id)}
          proOptions={{ hideAttribution: true }}
        >
          <DagFitViewSync topologyKey={topologyKey} />
          <Background color="#1e293b" gap={20} />
          <Controls className="!border-slate-700 !bg-slate-900 !text-slate-200" />
          <MiniMap
            nodeColor={(n) => (n.id === report.root.node_path_key ? "#10b981" : "#334155")}
            maskColor="rgba(8, 12, 20, 0.72)"
            className="!border-slate-800 !bg-slate-950"
          />
        </ReactFlow>
      </div>
    </div>
  );
}
