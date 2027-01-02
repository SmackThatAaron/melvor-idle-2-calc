import {
  AlertTriangle,
  Archive,
  ChevronDown,
  ChevronRight,
  Coins,
  Link2,
  Lock,
  Package,
  Pin,
  RefreshCw,
  Shield,
  Sliders,
  Wand2,
} from "lucide-react";
import { Fragment, useId, useMemo, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import {
  formatCompact,
  formatHours,
  shortEntityId,
} from "../../lib/format";
import { getGameUiIcon } from "../../lib/gameIcons";
import type {
  AutoEquipTarget,
  CatalogIndexDto,
  ChainNodeOverride,
  ChainRequest,
  ChainSimulationReport,
  ChainTarget,
  CombatTarget,
  DepletionMode,
  NodeReport,
  PlayerProfile,
  SourceKind,
} from "../../lib/types";
import { SourceDropdown } from "./SourceDropdown";
import { StepGp } from "./StepGp";
import { resolveIconForEntity } from "./TargetPicker";

export interface SupplyTreeTableProps {
  report: ChainSimulationReport;
  chainRequest: ChainRequest;
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  previewLocked: boolean;
  reportMatchesRequest?: boolean;
  nodeOverrides: Record<string, ChainNodeOverride>;
  keepByproducts: string[];
  autoEquippingPathKey: string | null;
  onSwapSource: (node: NodeReport, sourceId: string) => void;
  onResetSourceOverride?: (nodePathKey: string) => void;
  onSavePreferredSource: (itemId: string, sourceId: string, nodePathKey?: string) => void;
  onToggleBankFirst: (node: NodeReport, useBankFirst: boolean) => void;
  onChangeConsumableMode: (node: NodeReport, itemId: string, mode: DepletionMode) => void;
  onToggleKeepByproduct: (node: NodeReport, byproductItemIds: string[], keep: boolean) => void;
  onToggleDropKeep?: (itemId: string, keep: boolean) => void;
  onToggleGlobalKeepItem?: (itemId: string) => void;
  onAutoEquipNode: (node: NodeReport) => void;
  onInspectNodeStats: (node: NodeReport) => void;
  onOpenCombatLab: (target: CombatTarget) => void;
}

const DEPLETION_MODES: Array<{ value: DepletionMode; label: string }> = [
  { value: "Deplete", label: "Deplete" },
  { value: "SelfSustain", label: "Self-Sustain" },
  { value: "Infinite", label: "Infinite" },
];

export function flattenNodeTree(root: NodeReport): NodeReport[] {
  const result: NodeReport[] = [];
  const visit = (node: NodeReport) => {
    result.push(node);
    for (const child of node.children) {
      visit(child);
    }
  };
  visit(root);
  return result;
}

export function sourceKindToCombatTarget(
  kind: SourceKind,
  catalog: CatalogIndexDto | null,
): CombatTarget | null {
  if (typeof kind !== "object") return null;
  if ("CombatDrop" in kind) {
    const areaId = kind.CombatDrop.area_ids[0];
    if (areaId) {
      return {
        EnemyInArea: { enemy_id: kind.CombatDrop.enemy_id, area_id: areaId },
      };
    }
    return { Enemy: kind.CombatDrop.enemy_id };
  }
  if ("DungeonReward" in kind) {
    return { Dungeon: kind.DungeonReward.dungeon_id };
  }
  if ("SlayerMaster" in kind) {
    return { SlayerMaster: kind.SlayerMaster.master_id };
  }
  if ("CombatAreaReward" in kind) {
    const area = catalog?.combat_areas.find((a) => a.id === kind.CombatAreaReward.area_id);
    const enemyId = area?.enemies[0];
    if (enemyId) {
      return {
        EnemyInArea: { enemy_id: enemyId, area_id: kind.CombatAreaReward.area_id },
      };
    }
  }
  return null;
}

export function sourceKindToAutoEquipTarget(
  node: NodeReport,
  catalog: CatalogIndexDto | null,
  chainTarget?: ChainTarget | null,
): AutoEquipTarget | null {
  const kind = node.source_kind;
  const combatTarget = sourceKindToCombatTarget(kind, catalog);
  if (combatTarget) {
    return { Combat: combatTarget };
  }
  if (typeof kind !== "object") {
    return null;
  }
  const isRootLevel = node.node_path.length <= 1;
  if ("Gathering" in kind) {
    const { skill_id, recipe_id } = kind.Gathering;
    if (skill_id === "MelvorBase:Woodcutting") {
      return { SkillAction: { Woodcutting: { recipe_id } } };
    }
    if (skill_id === "MelvorBase:Mining") {
      return { SkillAction: { Mining: { recipe_id } } };
    }
    if (skill_id === "MelvorBase:Fishing") {
      const targetFishing =
        isRootLevel &&
        chainTarget &&
        "SkillAction" in chainTarget &&
        "Fishing" in chainTarget.SkillAction &&
        chainTarget.SkillAction.Fishing.recipe_id === recipe_id
          ? chainTarget.SkillAction.Fishing
          : null;
      return {
        SkillAction: {
          Fishing: {
            recipe_id,
            priority_product_id: targetFishing
              ? (targetFishing.priority_product_id ?? null)
              : node.item_id,
          },
        },
      };
    }
    if (skill_id === "MelvorBase:Hunting") {
      return { SkillAction: { Hunting: { animal_id: recipe_id } } };
    }
    if (skill_id === "MelvorBase:Thieving") {
      return { SkillAction: { Thieving: { recipe_id } } };
    }
    if (skill_id === "MelvorBase:Astrology") {
      if (catalog?.astrology_constellations.some((c) => c.id === recipe_id)) {
        return { SkillAction: { Astrology: { constellation_id: recipe_id } } };
      }
      const matchingRecipe = catalog?.recipes.find(
        (r) =>
          r.skill_id === "MelvorBase:Astrology" &&
          (r.id === recipe_id || r.product_item_ids.includes(node.item_id)),
      );
      if (
        matchingRecipe &&
        "SkillAction" in matchingRecipe.target &&
        "Astrology" in matchingRecipe.target.SkillAction
      ) {
        return { SkillAction: matchingRecipe.target.SkillAction };
      }
      return null;
    }
    return null;
  }
  if ("Recipe" in kind) {
    const { skill_id, recipe_id } = kind.Recipe;
    if (skill_id === "MelvorBase:Cooking") {
      return { SkillAction: { Cooking: { recipe_id } } };
    }
    if (skill_id === "MelvorBase:Herblore") {
      return { SkillAction: { Herblore: { recipe_id } } };
    }
    if (skill_id === "MelvorBase:Firemaking") {
      return { SkillAction: { Firemaking: { recipe_id } } };
    }
    if (skill_id === "MelvorBase:Farming") {
      return { Passive: { GrainMill: { recipe_id } } };
    }
    if (skill_id === "MelvorBase:ItemUpgrade") {
      return null;
    }
    const targetArtisan =
      isRootLevel &&
      chainTarget &&
      "SkillAction" in chainTarget &&
      "Artisan" in chainTarget.SkillAction &&
      chainTarget.SkillAction.Artisan.skill_id === skill_id &&
      chainTarget.SkillAction.Artisan.recipe_id === recipe_id
        ? chainTarget.SkillAction.Artisan
        : null;
    return {
      SkillAction: {
        Artisan: {
          skill_id,
          recipe_id,
          alternative_reward_mode_id: targetArtisan?.alternative_reward_mode_id ?? null,
        },
      },
    };
  }
  if ("Passive" in kind) {
    const { skill_id, recipe_id } = kind.Passive;
    if (skill_id === "MelvorBase:Farming") {
      return { Passive: { Farming: { recipe_id } } };
    }
    if (skill_id === "MelvorBase:Ranching") {
      return { Passive: { Ranching: { animal_id: recipe_id, target_item_id: node.item_id } } };
    }
    return null;
  }
  if ("AgilityReward" in kind) {
    const course = catalog?.agility_courses.find((c) => c.id === kind.AgilityReward.course_id);
    const pathId = kind.AgilityReward.path_id ?? course?.paths[0]?.id;
    if (pathId) {
      return {
        SkillAction: {
          Agility: { course_id: kind.AgilityReward.course_id, path_id: pathId },
        },
      };
    }
    return null;
  }
  if ("RewardMode" in kind) {
    const { skill_id, reward_mode_id } = kind.RewardMode;
    const artisanRec = catalog?.recipes.find(
      (r) => r.skill_id === skill_id && r.kind === "artisan",
    );
    if (artisanRec) {
      return {
        SkillAction: {
          Artisan: {
            skill_id,
            recipe_id: artisanRec.id,
            alternative_reward_mode_id: reward_mode_id,
          },
        },
      };
    }
    return null;
  }
  return null;
}

export function ranchingInputLabel(parent: NodeReport | undefined, itemId: string, catalog: CatalogIndexDto | null) {
  const kind = parent?.source_kind;
  if (typeof kind !== "object" || !("Passive" in kind) || kind.Passive.skill_id !== "MelvorBase:Ranching") return undefined;
  const animal = catalog?.ranching_animals.find((a) => a.id === kind.Passive.recipe_id);
  if (animal?.eats?.some((i) => i.item_id === itemId)) return "Required feed";
  if (animal?.treats?.some((i) => i.item_id === itemId)) return "Optional treat";
  return undefined;
}

export function coveredByStock(node: NodeReport) {
  const supplied = node.qty_from_bank + node.qty_from_side_drops;
  // Per-trial averages can differ by rounding even when stock covered every draw.
  return node.qty_demanded > 0 && supplied > 0 && supplied >= node.qty_demanded * (1 - 1e-9)
    && node.qty_farmed === 0 && node.actions_completed === 0
    && node.active_hours === 0 && node.passive_wall_hours === 0;
}

function unusedBranch(node: NodeReport): boolean {
  return node.qty_demanded === 0 && node.qty_from_bank === 0 && node.qty_from_side_drops === 0
    && node.qty_farmed === 0 && node.qty_produced === 0 && node.actions_completed === 0
    && node.active_hours === 0 && node.passive_wall_hours === 0
    && node.direct_gp_cost === 0 && node.banked_gp_cost === 0 && node.non_self_farmed_consumable_gp_cost === 0
    && (node.earned_gp ?? 0) === 0 && (node.surplus_gp ?? 0) === 0
    && !node.cycle_detected && !node.lethal_oneshot_warning && node.death_probability === 0
    && node.requirement_status === "Unlocked"
    && Object.values(node.xp_by_skill).every((xp) => xp === 0)
    && Object.values(node.byproducts_produced).every((qty) => qty === 0)
    && (node.drops ?? []).every((drop) => drop.total_qty === 0)
    && node.consumables.every((c) => c.total_consumed === 0 && !c.depleted_mid_run)
    && node.children.every(unusedBranch);
}

export function visibleSupplyChildren(node: NodeReport) {
  const covered = coveredByStock(node);
  return node.children.filter((child) =>
    !(covered || child.selection_reason === "StockSupplement") || !unusedBranch(child),
  );
}

interface FlatTreeRow {
  parent?: NodeReport;
  node: NodeReport;
  depth: number;
}

export function SupplyTreeTable({
  report,
  chainRequest,
  catalog,
  profile,
  previewLocked,
  reportMatchesRequest = false,
  nodeOverrides,
  keepByproducts,
  autoEquippingPathKey,
  onSwapSource,
  onResetSourceOverride,
  onSavePreferredSource,
  onToggleBankFirst,
  onChangeConsumableMode,
  onToggleKeepByproduct,
  onToggleDropKeep,
  onToggleGlobalKeepItem,
  onAutoEquipNode,
  onInspectNodeStats,
  onOpenCombatLab,
}: SupplyTreeTableProps) {
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set());
  const [dropPoolToggles, setDropPoolToggles] = useState<Record<string, boolean>>({});
  const captionId = useId();

  const skillNameMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const s of catalog?.skills ?? []) {
      map.set(s.id, s.display_name);
    }
    return map;
  }, [catalog?.skills]);

  const itemNameMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const item of catalog?.items ?? []) {
      map.set(item.id, item.display_name);
    }
    return map;
  }, [catalog?.items]);

  const rows = useMemo<FlatTreeRow[]>(() => {
    const out: FlatTreeRow[] = [];
    const visit = (node: NodeReport, depth: number, parent?: NodeReport) => {
      out.push({ node, depth, parent });
      if (!collapsed.has(node.node_path_key)) {
        for (const child of visibleSupplyChildren(node)) {
          visit(child, depth + 1, node);
        }
      }
    };
    visit(report.root, 0);
    return out;
  }, [report.root, collapsed]);

  const allCollapsibleKeys = useMemo(() => {
    const keys: string[] = [];
    const walk = (node: NodeReport) => {
      const children = visibleSupplyChildren(node);
      if (children.length > 0) {
        keys.push(node.node_path_key);
        for (const c of children) walk(c);
      }
    };
    walk(report.root);
    return keys;
  }, [report.root]);

  const toggleCollapse = (pathKey: string) => {
    setCollapsed((prev) => {
      const next = new Set(prev);
      if (next.has(pathKey)) next.delete(pathKey);
      else next.add(pathKey);
      return next;
    });
  };

  const keepSet = useMemo(() => new Set(keepByproducts), [keepByproducts]);
  const globalKeepSet = useMemo(() => new Set(profile.keep_items ?? []), [profile.keep_items]);
  const bankIconUrl = getGameUiIcon(catalog, "bank");
  const gpIconUrl = getGameUiIcon(catalog, "gp");

  return (
    <div className="space-y-2.5">
      {/* Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <div className="flex flex-wrap items-center gap-2 text-slate-400">
          <span>
            <strong className="text-slate-200 tabular-nums">{rows.length}</strong> visible step(s)
          </span>
          {report.any_cycle_detected && (
            <span className="inline-flex items-center gap-1 rounded border border-rose-500/45 bg-rose-500/15 px-2 py-0.5 text-[11px] font-semibold text-rose-200">
              <AlertTriangle className="h-3.5 w-3.5" aria-hidden="true" />
              Cycle Detected (broken safely via fallback)
            </span>
          )}
        </div>

        {allCollapsibleKeys.length > 0 && (
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => setCollapsed(new Set())}
              className="rounded border border-slate-700 bg-slate-900 px-2 py-1 text-[11px] font-medium text-slate-300 hover:bg-slate-800 hover:text-slate-100"
            >
              Expand All
            </button>
            <button
              type="button"
              onClick={() => setCollapsed(new Set(allCollapsibleKeys))}
              className="rounded border border-slate-700 bg-slate-900 px-2 py-1 text-[11px] font-medium text-slate-300 hover:bg-slate-800 hover:text-slate-100"
            >
              Collapse All
            </button>
          </div>
        )}
      </div>

      {report.warnings.length > 0 && (
        <ul aria-label="Supply warnings" className="space-y-1 rounded border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-200">
          {[...new Set(report.warnings)].map((warning) => <li key={warning}>{warning}</li>)}
        </ul>
      )}

      {/* Active Player Buffs Strip (strictly what the player actually has equipped/unlocked) */}
      {(report.active_buffs?.length ?? 0) > 0 && (
        <div
          data-testid="active-player-buffs-strip"
          className="flex flex-wrap items-center gap-1.5 rounded-lg border border-emerald-500/20 bg-emerald-500/5 px-3 py-1.5 text-[11px]"
        >
          <span className="text-[10px] font-semibold tracking-wider text-emerald-300/90 uppercase">
            Your Active Buffs:
          </span>
          {report.active_buffs!.map((b) => (
            <span
              key={b.category}
              title={`${b.category}: ${b.sources.join(", ")}`}
              className="inline-flex items-center gap-1 rounded border border-emerald-500/25 bg-slate-900/80 px-2 py-0.5 text-[10px] text-emerald-200"
            >
              <span className="font-semibold">{b.category}</span>
              <span className="text-emerald-300/75">({b.sources.length})</span>
            </span>
          ))}
        </div>
      )}

      {/* Responsive Semantic Tree Table (Modern Web Guidance) */}
      <div
        tabIndex={0}
        role="region"
        aria-labelledby={captionId}
        className="mi2-table-wrapper rounded-xl border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/60"
      >
        <table className="w-full min-w-[920px] border-separate border-spacing-0 text-left text-xs">
          <caption id={captionId} className="visually-hidden">
            Supply-chain breakdown table showing recursive dependencies, acquisition sources,
            consumable depletion controls, time, XP, and net GP
          </caption>
          <thead className="sticky top-0 z-10 bg-[var(--mi2-rail)] text-[10.5px] font-semibold tracking-wider text-[var(--mi2-text-dim)] uppercase">
            <tr>
              <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2.5">
                Item / Step
              </th>
              <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2.5 text-right">
                Qty Needed
              </th>
              <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2.5">
                Source (Inline Δ)
              </th>
              <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2.5">
                Loadout / Consumables / Controls
              </th>
              <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2.5 text-right">
                Active / Passive
              </th>
              <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2.5 text-right">
                Skill XP
              </th>
              <th scope="col" className="border-b border-[var(--mi2-border)] px-3 py-2.5 text-right">
                Net GP
              </th>
            </tr>
          </thead>

          <tbody>
            {rows.map(({ node, depth, parent }) => {
              const hasChildren = visibleSupplyChildren(node).length > 0;
              const inputLabel = ranchingInputLabel(parent, node.item_id, catalog);
              const isCollapsed = collapsed.has(node.node_path_key);
              const override = nodeOverrides[node.node_path_key];
              const iconUrl = resolveIconForEntity(catalog, node.item_id, node.skill_id);
              const combatTarget = sourceKindToCombatTarget(node.source_kind, catalog);
              const extraBatch = node.selection_reason === "StockSupplement";
              const autoEquipTarget =
                !extraBatch && sourceKindToAutoEquipTarget(node, catalog, chainRequest.target);

              const byproductIds = Object.keys(node.byproducts_produced).filter(
                (id) => (node.byproducts_produced[id] ?? 0) > 0,
              );
              const keptByproductCount = byproductIds.filter(
                (bid) =>
                  nodeOverrides[bid]?.keep_byproduct ??
                  (keepSet.has(bid) || globalKeepSet.has(bid)),
              ).length;
              const allByproductsKept =
                byproductIds.length > 0 && keptByproductCount === byproductIds.length;
              const partialByproductsKept =
                keptByproductCount > 0 && keptByproductCount < byproductIds.length;

              const isUseBankStock = node.source_kind === "UseBankStock" || (report.mode === "MaxFromStock" && depth > 0);
              const noBank = Boolean(chainRequest.no_bank_consumables);
              const bankFirstDefault = depth > 0 && (report.mode === "SteadyState"
                ? !!chainRequest.use_bank_for_submaterials
                : !chainRequest.self_supply_quantity);
              const bankFirstActive = isUseBankStock
                ? true
                : (!noBank && (override?.use_bank_first ?? (node.qty_from_bank > 0 || bankFirstDefault)));

              const totalXp = Object.values(node.xp_by_skill).reduce((a, b) => a + b, 0);

              const isLocked = node.requirement_status !== "Unlocked";
              const isAutoEquipping = autoEquippingPathKey === node.node_path_key;

              const nodeDrops = node.drops ?? [];
              const hasDropPool = nodeDrops.length > 0;
              const defaultDropsOpen = depth === 0 && nodeDrops.length > 1;
              const isDropPoolOpen =
                hasDropPool && (dropPoolToggles[node.node_path_key] ?? defaultDropsOpen);

              return (
                <Fragment key={node.node_path_key}>
                <tr
                  data-testid={`tree-row-${node.node_path_key}`}
                  className="border-b border-slate-800/70 align-top transition hover:bg-slate-800/35"
                >
                  {/* Column 1: Item & Tree Indentation & Badges */}
                  <th
                    scope="row"
                    className="border-b border-slate-800/70 px-3 py-2.5 font-normal"
                  >
                    <div
                      className="flex items-start gap-1.5"
                      style={{ paddingLeft: `${depth * 18}px` }}
                    >
                      {hasChildren ? (
                        <button
                          type="button"
                          aria-expanded={!isCollapsed}
                          aria-label={`${isCollapsed ? "Expand" : "Collapse"} ${node.display_name} ingredients`}
                          onClick={() => toggleCollapse(node.node_path_key)}
                          className="mt-0.5 rounded p-0.5 text-slate-400 hover:bg-slate-800 hover:text-slate-100"
                        >
                          {isCollapsed ? (
                            <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                          ) : (
                            <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                          )}
                        </button>
                      ) : (
                        <span className="mt-1 inline-block h-3.5 w-4 shrink-0 border-b border-l border-slate-700/70" aria-hidden="true" />
                      )}

                      <GameIcon
                        iconUrl={iconUrl}
                        label={node.display_name}
                        size={22}
                        decorative
                        className="mi2-sprite"
                      />

                      <div className="min-w-0">
                        <div className="font-semibold text-slate-100">{node.display_name}</div>
                        <div className="mt-0.5 flex flex-wrap items-center gap-1">
                          {inputLabel && <span className="text-sky-200">{inputLabel}</span>}
                          {node.is_self_sustain_consumable && (
                            <span className="rounded bg-violet-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-violet-200">
                              Self-Sustain
                            </span>
                          )}
                          {node.cycle_detected && (
                            <span
                              title={node.cycle_note ?? "Cycle detected and broken via fallback"}
                              className="inline-flex items-center gap-0.5 rounded border border-rose-500/45 bg-rose-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-rose-200"
                            >
                              <AlertTriangle className="h-3 w-3" aria-hidden="true" />
                              Cycle Detected
                            </span>
                          )}
                          {node.shared_stock_items.length > 0 && (
                            <span
                              title={`Shared stock across nodes: ${node.shared_stock_items
                                .map((id) => itemNameMap.get(id) ?? shortEntityId(id))
                                .join(", ")}`}
                              className="inline-flex items-center gap-0.5 rounded border border-sky-500/40 bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-sky-200"
                            >
                              <Link2 className="h-3 w-3" aria-hidden="true" />
                              Shared Stock ({node.shared_stock_items.length})
                            </span>
                          )}
                          {isLocked && (
                            <span className="inline-flex items-center gap-0.5 rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-amber-200">
                              <Lock className="h-3 w-3" aria-hidden="true" />
                              Locked
                            </span>
                          )}
                          {node.lethal_oneshot_warning && (
                            <span className="rounded bg-rose-600/30 px-1.5 py-0.5 text-[10px] font-bold text-rose-200">
                              Lethal
                            </span>
                          )}
                        </div>
                      </div>
                    </div>
                  </th>

                  {/* Column 2: Qty Needed */}
                  <td className="border-b border-slate-800/70 px-3 py-2.5 text-right tabular-nums">
                    <div className="font-semibold text-slate-100">
                      {formatCompact(node.qty_demanded)}
                    </div>
                    <div className="mt-0.5 space-y-0.5 text-[10px] text-slate-400">
                      {node.qty_from_bank > 0 && (
                        <div className="text-sky-300">Bank used: {formatCompact(node.qty_from_bank)}</div>
                      )}
                      {node.qty_from_side_drops > 0 && (
                        <div className="text-emerald-300">
                          Drops: {formatCompact(node.qty_from_side_drops)}
                        </div>
                      )}
                      {node.qty_farmed > 0 && (
                        <div>To source: {formatCompact(node.qty_farmed)}</div>
                      )}
                    </div>
                  </td>

                  {/* Column 3: Interactive SourceDropdown or Static TargetActivity Badge */}
                  <td className="border-b border-slate-800/70 px-3 py-2.5">
                    {coveredByStock(node) && <div className="mb-1 text-sky-300">Stock covers all · source unused</div>}
                    {node.selection_reason === "TargetActivity" ? (
                      <div
                        data-testid={`static-source-badge-${node.node_path_key}`}
                        className="inline-flex max-w-[260px] items-center gap-1.5 rounded-lg border border-emerald-500/30 bg-slate-950/75 px-2.5 py-1 text-xs font-medium text-slate-100"
                      >
                        <span className="truncate">{node.source_label}</span>
                        <span className="shrink-0 rounded bg-emerald-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-200">
                          Target
                        </span>
                      </div>
                    ) : (
                      <SourceDropdown
                        node={node}
                        chainRequest={chainRequest}
                        catalog={catalog}
                        previewLocked={previewLocked}
                        preferredSourceId={profile.preferred_sources[node.item_id]}
                        onSelectSource={(sourceId) => onSwapSource(node, sourceId)}
                        onResetSourceOverride={
                          onResetSourceOverride
                            ? () => onResetSourceOverride(node.node_path_key)
                            : undefined
                        }
                        onSavePreferredSource={(itemId, sourceId) =>
                          onSavePreferredSource(itemId, sourceId, node.node_path_key)
                        }
                      />
                    )}
                  </td>

                  {/* Column 4: Loadout / Consumables / Depletion / Quick Controls */}
                  <td className="border-b border-slate-800/70 px-3 py-2.5">
                    <div className="space-y-2">
                      {/* Per-consumable depletion switch + burn rate & runtime */}
                      {node.consumables.map((cons) => {
                        const effectiveMode: DepletionMode = reportMatchesRequest
                          ? cons.depletion_mode
                          : (override?.consumable_modes?.[cons.item_id] ?? cons.depletion_mode);
                        const stockRuntimeLabel =
                          effectiveMode === "SelfSustain"
                            ? "Self-farmed"
                            : effectiveMode === "Infinite"
                              ? "∞ stock"
                              : cons.stock_runtime_hours != null &&
                                  Number.isFinite(cons.stock_runtime_hours)
                                ? `${formatHours(cons.stock_runtime_hours)} stock`
                                : cons.starting_stock === 0
                                  ? "0s stock"
                                  : "—";
                        return (
                          <div
                            key={cons.item_id}
                            className="rounded-lg border border-slate-800 bg-slate-950/75 p-1.5"
                          >
                            <div className="flex flex-wrap items-center justify-between gap-1 text-[11px]">
                              <span className="font-medium text-slate-200">
                                {cons.display_name}
                              </span>
                              <span className="text-slate-400 tabular-nums">
                                {formatCompact(cons.burn_rate_per_hr)}/hr ·{" "}
                                <span
                                  className={
                                    effectiveMode === "Deplete" && cons.depleted_mid_run
                                      ? "font-semibold text-amber-300"
                                      : effectiveMode === "SelfSustain"
                                        ? "font-medium text-violet-300"
                                        : "text-slate-300"
                                  }
                                >
                                  {stockRuntimeLabel}
                                </span>
                              </span>
                            </div>
                            <div
                              role="group"
                              aria-label={`${cons.display_name} depletion mode`}
                              className="mt-1 inline-flex overflow-hidden rounded border border-slate-700 bg-slate-900"
                            >
                              {DEPLETION_MODES.map((dm) => {
                                const active = effectiveMode === dm.value;
                                return (
                                  <button
                                    key={dm.value}
                                    type="button"
                                    aria-pressed={active}
                                    disabled={extraBatch}
                                    onClick={() =>
                                      onChangeConsumableMode(node, cons.item_id, dm.value)
                                    }
                                    className={`px-2 py-0.5 text-[10px] font-semibold transition ${
                                      active
                                        ? dm.value === "SelfSustain"
                                          ? "bg-violet-500/30 text-violet-100"
                                          : dm.value === "Infinite"
                                            ? "bg-sky-500/25 text-sky-100"
                                            : "bg-amber-500/25 text-amber-100"
                                        : "text-slate-400 hover:bg-slate-800 hover:text-slate-200"
                                    }`}
                                  >
                                    {dm.label}
                                  </button>
                                );
                              })}
                            </div>
                          </div>
                        );
                      })}

                      {/* Per-node inline switches & actions */}
                      <div className="flex flex-wrap items-center gap-1.5">
                        <button
                          type="button"
                          disabled={isUseBankStock || report.mode === "MaxFromStock" || noBank}
                          title={
                            report.mode === "MaxFromStock"
                              ? "Max From Stock uses the materials you already have"
                              : isUseBankStock
                              ? "Already using bank stock as this node's active source"
                              : noBank
                              ? "Bank stock is disabled in self-supply / no-bank mode"
                              : undefined
                          }
                          aria-pressed={bankFirstActive}
                          onClick={() => onToggleBankFirst(node, !bankFirstActive)}
                          className={`inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] font-medium transition disabled:cursor-not-allowed disabled:opacity-60 ${
                            bankFirstActive
                              ? "border-sky-500/45 bg-sky-500/15 text-sky-200"
                              : "border-slate-700 bg-slate-900 text-slate-400 hover:text-slate-200"
                          }`}
                        >
                          {bankIconUrl ? (
                            <GameIcon
                              iconUrl={bankIconUrl}
                              label="Bank"
                              size={13}
                              decorative
                              className="mi2-sprite"
                            />
                          ) : (
                            <Archive className="h-3 w-3" aria-hidden="true" />
                          )}
                          Use Bank First
                        </button>

                        {hasDropPool && (
                          <button
                            type="button"
                            aria-expanded={isDropPoolOpen}
                            onClick={() =>
                              setDropPoolToggles((prev) => ({
                                ...prev,
                                [node.node_path_key]: !isDropPoolOpen,
                              }))
                            }
                            className={`inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] font-medium transition ${
                              isDropPoolOpen
                                ? "border-amber-500/45 bg-amber-500/15 text-amber-200"
                                : "border-slate-700 bg-slate-900 text-slate-300 hover:border-amber-500/40 hover:text-amber-200"
                            }`}
                          >
                            <Package className="h-3 w-3" aria-hidden="true" />
                            Drop Pool ({nodeDrops.length})
                          </button>
                        )}

                        {byproductIds.length > 0 && (
                          <button
                            type="button"
                            aria-pressed={
                              allByproductsKept ? true : partialByproductsKept ? "mixed" : false
                            }
                            onClick={() =>
                              onToggleKeepByproduct(node, byproductIds, !allByproductsKept)
                            }
                            className={`inline-flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] font-medium transition ${
                              allByproductsKept
                                ? "border-violet-500/45 bg-violet-500/15 text-violet-200"
                                : partialByproductsKept
                                  ? "border-amber-500/45 bg-amber-500/15 text-amber-200"
                                  : "border-emerald-500/40 bg-emerald-500/10 text-emerald-200"
                            }`}
                          >
                            {gpIconUrl ? (
                              <GameIcon
                                iconUrl={gpIconUrl}
                                label="GP"
                                size={13}
                                decorative
                                className="mi2-sprite"
                              />
                            ) : (
                              <Coins className="h-3 w-3" aria-hidden="true" />
                            )}
                            Byproducts:{" "}
                            {allByproductsKept
                              ? "Keep"
                              : partialByproductsKept
                                ? "Mixed"
                                : "Sell"}{" "}
                            ({byproductIds.length})
                          </button>
                        )}

                        {autoEquipTarget && (
                          <button
                            type="button"
                            disabled={isAutoEquipping}
                            onClick={() => onAutoEquipNode(node)}
                            className="inline-flex items-center gap-1 rounded border border-amber-500/40 bg-amber-500/10 px-2 py-0.5 text-[11px] font-semibold text-amber-200 transition hover:bg-amber-500/20 disabled:opacity-50"
                          >
                            {isAutoEquipping ? (
                              <RefreshCw className="h-3 w-3 animate-spin" aria-hidden="true" />
                            ) : (
                              <Wand2 className="h-3 w-3" aria-hidden="true" />
                            )}
                            Auto-Equip
                          </button>
                        )}

                        <button
                          type="button"
                          onClick={() => onInspectNodeStats(node)}
                          className="inline-flex items-center gap-1 rounded border border-slate-700 bg-slate-900 px-2 py-0.5 text-[11px] font-medium text-slate-300 transition hover:border-sky-500/50 hover:text-sky-200"
                        >
                          <Sliders className="h-3 w-3" aria-hidden="true" />
                          Inspect Stats
                        </button>

                        {combatTarget && (
                          <button
                            type="button"
                            onClick={() => onOpenCombatLab(combatTarget)}
                            className="inline-flex items-center gap-1 rounded border border-rose-500/45 bg-rose-500/15 px-2 py-0.5 text-[11px] font-semibold text-rose-200 transition hover:bg-rose-500/25"
                          >
                            <Shield className="h-3 w-3" aria-hidden="true" />
                            Combat Lab
                          </button>
                        )}
                      </div>
                    </div>
                  </td>

                  {/* Column 5: Active / Passive Time */}
                  <td className="border-b border-slate-800/70 px-3 py-2.5 text-right tabular-nums">
                    <div className="font-semibold text-slate-100">
                      {formatHours(node.active_hours)}
                    </div>
                    {node.passive_wall_hours > 0 && (
                      <div className="mt-0.5 text-[11px] text-emerald-300">
                        Passive: {formatHours(node.passive_wall_hours)}
                        {node.passive_slots_allocated > 0 && ` (${node.passive_slots_allocated} plots)`}
                      </div>
                    )}
                  </td>

                  {/* Column 6: Skill XP */}
                  <td className="border-b border-slate-800/70 px-3 py-2.5 text-right tabular-nums">
                    <div className="font-semibold text-emerald-300">
                      {totalXp > 0 ? `+${formatCompact(totalXp)}` : "—"}
                    </div>
                    <div className="mt-0.5 space-y-0.5 text-[10px] text-slate-400">
                      {Object.entries(node.xp_by_skill).map(([sid, xp]) => (
                        <div key={sid}>
                          {skillNameMap.get(sid) ?? shortEntityId(sid)}: {formatCompact(xp)}
                        </div>
                      ))}
                    </div>
                  </td>

                  {/* Column 7: Net GP */}
                  <td className="border-b border-slate-800/70 px-3 py-2.5 text-right tabular-nums">
                    <StepGp node={node} report={report} />
                  </td>
                </tr>
                {isDropPoolOpen && (() => {
                  const resolvedDrops = nodeDrops.map((d) => {
                    const globalKept = (profile.keep_items ?? []).includes(d.item_id);
                    const itemOverride = nodeOverrides[d.item_id]?.keep_byproduct;
                    const effectiveKept =
                      itemOverride !== undefined && itemOverride !== null
                        ? itemOverride
                        : keepSet.has(d.item_id) || d.kept;
                    return { drop: d, globalKept, effectiveKept };
                  });
                  const grossLootGpPerHr = resolvedDrops.reduce(
                    (acc, { drop, effectiveKept }) => acc + (effectiveKept ? 0 : drop.gp_per_hr),
                    0,
                  );
                  return (
                  <tr
                    data-testid={`drop-pool-row-${node.node_path_key}`}
                    className="bg-slate-950/75"
                  >
                    <td
                      colSpan={7}
                      className="border-b border-slate-800/80 px-4 py-2.5"
                    >
                      <div className="mb-1.5 flex flex-wrap items-center justify-between gap-2">
                        <span className="text-[10px] font-semibold tracking-wider text-slate-400 uppercase">
                          {node.display_name} — Drop Pool ({nodeDrops.length} drops)
                        </span>
                        <span className="mi2-mono text-[10px] text-amber-300">
                          Gross Loot Value:{" "}
                          {formatCompact(grossLootGpPerHr)}{" "}
                          GP/hr
                        </span>
                      </div>
                      <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2 lg:grid-cols-3">
                        {resolvedDrops.map(({ drop: d, globalKept, effectiveKept }) => {
                          return (
                            <div
                              key={d.item_id}
                              className={`flex items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5 text-[11px] ${
                                effectiveKept
                                  ? "border-slate-800 bg-slate-900/40 text-slate-500"
                                  : "border-slate-800/90 bg-slate-900/85 text-slate-200"
                              }`}
                            >
                              <div className="flex min-w-0 items-center gap-2">
                                <GameIcon
                                  iconUrl={resolveIconForEntity(catalog, d.item_id, node.skill_id)}
                                  label={d.display_name}
                                  size={18}
                                  decorative
                                  className="mi2-sprite shrink-0"
                                />
                                <div className="min-w-0">
                                  <div className="flex items-center gap-1">
                                    <span className="truncate font-medium">{d.display_name}</span>
                                    {d.is_openable_ev && (
                                      <span
                                        title="Expected opened loot value (EV) including drop table weights & nested openables"
                                        className="rounded border border-amber-500/40 bg-amber-500/15 px-1 text-[9px] font-semibold text-amber-300"
                                      >
                                        EV
                                      </span>
                                    )}
                                  </div>
                                  <div className="mi2-mono text-[10px] text-slate-400">
                                    {formatCompact(d.qty_per_hr)}/hr · {formatCompact(d.unit_gp)}{" "}
                                    GP ea
                                  </div>
                                </div>
                              </div>
                              <div className="flex shrink-0 items-center gap-1.5">
                                <span
                                  className={`mi2-mono font-semibold ${
                                    effectiveKept
                                      ? "text-slate-500 line-through"
                                      : d.gp_per_hr > 0
                                        ? "text-amber-300"
                                        : "text-slate-500"
                                  }`}
                                >
                                  {formatCompact(d.gp_per_hr)} GP/hr
                                </span>
                                {!d.is_currency && (
                                  <>
                                    <button
                                      type="button"
                                      aria-pressed={effectiveKept}
                                      title={
                                        effectiveKept
                                          ? "Kept for this simulation run (click to sell)"
                                          : "Sold in this simulation run (click to keep)"
                                      }
                                      onClick={() => {
                                        if (onToggleDropKeep) {
                                          onToggleDropKeep(d.item_id, !effectiveKept);
                                        } else {
                                          onToggleKeepByproduct(node, [d.item_id], !effectiveKept);
                                        }
                                      }}
                                      className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold transition ${
                                        effectiveKept
                                          ? "border-violet-500/45 bg-violet-500/15 text-violet-200"
                                          : "border-emerald-500/40 bg-emerald-500/10 text-emerald-200"
                                      }`}
                                    >
                                      {effectiveKept ? "Keep" : "Sell"}
                                    </button>
                                    {onToggleGlobalKeepItem && (
                                      <button
                                        type="button"
                                        aria-pressed={globalKept}
                                        title={
                                          globalKept
                                            ? "Pinned globally on your Profile (excluded from Money Making Guide too)"
                                            : "Pin globally to your Profile Keep List"
                                        }
                                        onClick={() => onToggleGlobalKeepItem(d.item_id)}
                                        className={`rounded border p-1 transition ${
                                          globalKept
                                            ? "border-amber-500/50 bg-amber-500/20 text-amber-200"
                                            : "border-slate-700 bg-slate-900 text-slate-400 hover:text-slate-200"
                                        }`}
                                      >
                                        <Pin className="h-2.5 w-2.5" aria-hidden="true" />
                                      </button>
                                    )}
                                  </>
                                )}
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    </td>
                  </tr>
                  );
                })()}
                </Fragment>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}
