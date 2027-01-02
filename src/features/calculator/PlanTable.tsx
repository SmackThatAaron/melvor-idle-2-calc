import { ChevronDown, ChevronRight, Shield } from "lucide-react";
import { useState } from "react";
import { GameIcon } from "../../components/GameIcon";
import { formatHours, formatNumber } from "../../lib/format";
import { getSourceIconUrl } from "../../lib/gameIcons";
import { SourceDropdown } from "./SourceDropdown";
import { StepGp } from "./StepGp";
import {
  coveredByStock,
  flattenNodeTree,
  ranchingInputLabel,
  sourceKindToCombatTarget,
  visibleSupplyChildren,
  type SupplyTreeTableProps,
} from "./SupplyTreeTable";
import { resolveIconForEntity } from "./TargetPicker";
import { currencyBalance, getEffectiveConsumableQty, type NodeReport } from "../../lib/types";

const quantity = (value: number) =>
  value > 0 && value < 1 ? (value < 0.01 ? "<0.01" : formatNumber(value, 2)) : formatNumber(value);

export function PlanTable({
  report,
  profile,
  catalog,
  chainRequest,
  previewLocked,
  nodeOverrides,
  onSwapSource,
  onToggleBankFirst,
  onResetSourceOverride,
  onSavePreferredSource,
  onOpenCombatLab,
  onInspectNodeStats,
  reportMatchesRequest,
}: SupplyTreeTableProps) {
  const [closed, setClosed] = useState<Set<string>>(new Set());
  const rows: { node: NodeReport; depth: number; parent?: NodeReport }[] = [];
  function visit(node: NodeReport, depth: number, parent?: NodeReport) {
    rows.push({ node, depth, parent });
    if (!closed.has(node.node_path_key)) visibleSupplyChildren(node).forEach((child) => visit(child, depth + 1, node));
  }
  visit(report.root, 0);
  const mostTime = flattenNodeTree(report.root)
    .filter((n) => n.selection_reason !== "TargetActivity" && n.selection_reason !== "StockSupplement" && n.active_hours > 0)
    .sort((a, b) => b.active_hours - a.active_hours)[0];

  function source(node: NodeReport, compare = false) {
    const path = node.node_path_key;
    const skill = catalog?.skills.find((s) => s.id === node.skill_id);
    const kind = node.source_kind;
    const name =
      typeof kind === "object" && ("Recipe" in kind || "Gathering" in kind) && skill
        ? skill.display_name
        : node.source_label;
    const locked = !reportMatchesRequest;
    if (node.selection_reason === "TargetActivity")
      return (
        <span className="step-name">
          <GameIcon
            iconUrl={getSourceIconUrl(catalog, kind, node.skill_id)}
            label={name}
            size={20}
            decorative
          />
          {name}
        </span>
      );
    return (
      <SourceDropdown
        node={node}
        chainRequest={chainRequest}
        catalog={catalog}
        previewLocked={previewLocked}
        compactLabel={name}
        compare={compare}
        disabled={locked}
        preferredSourceId={profile.preferred_sources[node.item_id]}
        onSelectSource={(id) => onSwapSource(node, id)}
        onResetSourceOverride={() => onResetSourceOverride?.(path)}
        onSavePreferredSource={(item, id) => onSavePreferredSource(item, id, path)}
      />
    );
  }
  return (
    <>
      <div className="plan-overflow mi2-table-wrapper">
        <table className="plan-table">
          <caption className="visually-hidden">
            Ingredients, stock, sources and step contributions
          </caption>
          <thead>
            <tr>
              <th>Item</th>
              <th>Needed</th>
              <th>In bank</th>
              <th>Source</th>
              <th>Active time</th>
              <th>XP gained</th>
              <th>Net GP</th>
            </tr>
          </thead>
          <tbody>
            {rows.map(({ node, depth, parent }) => {
              const inputLabel = ranchingInputLabel(parent, node.item_id, catalog);
              const path = node.node_path_key;
              const combat = sourceKindToCombatTarget(node.source_kind, catalog);
              const xp = Object.values(node.xp_by_skill).reduce((n, v) => n + v, 0);
              const bank = Math.max(
                0,
                currencyBalance(profile.owned_pool, node.item_id) ??
                  getEffectiveConsumableQty(profile.owned_pool, node.item_id),
              );
              const stock = (
                <>
                  {formatNumber(bank)}
                  {node.qty_from_bank > 0 && <small> {quantity(node.qty_from_bank)} used</small>}
                </>
              );
              const noBank = Boolean(chainRequest.no_bank_consumables);
              const bankFirst =
                !noBank &&
                (nodeOverrides[path]?.use_bank_first ??
                  (report.mode === "SteadyState"
                    ? !!chainRequest.use_bank_for_submaterials
                    : !chainRequest.self_supply_quantity));
              const toggleBank =
                !noBank &&
                depth > 0 && report.mode !== "MaxFromStock" &&
                node.source_kind !== "UseBankStock" &&
                (bank > 0 || (bankFirst && node.qty_from_bank > 0));
              const pct =
                report.active_hours > 0
                  ? Math.min(100, (100 * node.active_hours) / report.active_hours)
                  : 0;
              return (
                <tr key={path}>
                  <td>
                    <div className="plan-item" style={{ paddingLeft: Math.min(depth, 5) * 16 }}>
                      {visibleSupplyChildren(node).length > 0 ? (
                        <button
                          aria-label={(closed.has(path) ? "Expand " : "Collapse ") + node.display_name}
                          aria-expanded={!closed.has(path)}
                          onClick={() => {
                            const next = new Set(closed);
                            if (!next.delete(path)) next.add(path);
                            setClosed(next);
                          }}
                        >
                          {closed.has(path) ? <ChevronRight size={14} /> : <ChevronDown size={14} />}
                        </button>
                      ) : (
                        depth > 0 && <i />
                      )}
                      <button
                        className="inspect-step"
                        title={"Inspect " + node.display_name}
                        onClick={() => onInspectNodeStats(node)}
                      >
                        <GameIcon
                          label={node.display_name}
                          iconUrl={resolveIconForEntity(catalog, node.item_id, node.skill_id)}
                          size={29}
                          decorative
                          className="mi2-sprite"
                        />
                        <span>
                          {node.display_name}
                          {inputLabel && <small>{inputLabel}</small>}
                          {node.requirement_status !== "Unlocked" && <small>Locked</small>}
                          {node.lethal_oneshot_warning && <small className="loss">Lethal hit</small>}
                          {node.cycle_detected && <small className="loss">Supply cycle</small>}
                          {node.qty_from_side_drops > 0 && (
                            <small>{quantity(node.qty_from_side_drops)} from drops</small>
                          )}
                        </span>
                      </button>
                      {combat && (
                        <button
                          aria-label={`Open ${node.display_name} in Combat Lab`}
                          title="Open in Combat lab"
                          onClick={() => onOpenCombatLab(combat)}
                        >
                          <Shield size={16} />
                        </button>
                      )}
                    </div>
                  </td>
                  <td>{quantity(node.qty_demanded)}</td>
                  <td>
                    {toggleBank ? (
                      <button
                        className="bank-option"
                        disabled={!reportMatchesRequest}
                        aria-pressed={bankFirst}
                        aria-label={`Use banked ${node.display_name} first`}
                        title={
                          bankFirst
                            ? "Click to source without using stock"
                            : "Click to use bank stock first"
                        }
                        onClick={() => onToggleBankFirst(node, !bankFirst)}
                      >
                        {stock}
                      </button>
                    ) : stock}
                  </td>
                  <td>
                    {coveredByStock(node) && <small>Stock covers all · source unused</small>}
                    {depth > 0 && node.qty_farmed > 0 && <small>{quantity(node.qty_farmed)} to source</small>}
                    {source(node)}
                    {node.selection_reason === "ExplicitOverride" && <small>Custom source</small>}
                  </td>
                  <td>
                    <div className="time-share">
                      <i>
                        <b style={{ width: pct + "%" }} />
                      </i>
                      {formatHours(node.active_hours)}
                    </div>
                    {node.passive_wall_hours > 0 && (
                      <small>+{formatHours(node.passive_wall_hours)} passive</small>
                    )}
                  </td>
                  <td>{xp ? formatNumber(xp) : "—"}</td>
                  <td>
                    <StepGp node={node} report={report} />
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {mostTime && (
        <div className="plan-insight">
          <GameIcon
            label={mostTime.display_name}
            iconUrl={resolveIconForEntity(catalog, mostTime.item_id, mostTime.skill_id)}
            size={26}
            decorative
            className="mi2-sprite"
          />
          <span>
            <strong>{mostTime.display_name}</strong>
            {report.active_hours > 0
              ? ` takes ${formatNumber((100 * mostTime.active_hours) / report.active_hours)}% of active time.`
              : " has other sourcing options."}
          </span>
          {source(mostTime, true)}
        </div>
      )}
    </>
  );
}
