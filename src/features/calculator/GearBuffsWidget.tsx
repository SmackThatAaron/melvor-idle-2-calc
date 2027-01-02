import { RefreshCw, Sliders, Wand2 } from "lucide-react";
import { useMemo } from "react";

import { GameIcon } from "../../components/GameIcon";
import { formatCompact, shortEntityId } from "../../lib/format";
import { getGameUiIcon, getSkillIconUrl } from "../../lib/gameIcons";
import type {
  CatalogIndexDto,
  ChainSimulationReport,
  NodeReport,
  PlayerProfile,
} from "../../lib/types";
import { sourceKindToAutoEquipTarget } from "./SupplyTreeTable";

export interface GearBuffsWidgetProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  activeSkillId: string | null;
  report: ChainSimulationReport | null;
  autoEquippingPathKey: string | null;
  onAutoEquipNode: (node: NodeReport) => void;
  onInspectNodeStats: (node: NodeReport) => void;
}

export function GearBuffsWidget({
  catalog,
  profile,
  activeSkillId,
  report,
  autoEquippingPathKey,
  onAutoEquipNode,
  onInspectNodeStats,
}: GearBuffsWidgetProps) {
  const rootNode = report?.root ?? null;
  const skillId = rootNode?.skill_id ?? activeSkillId ?? null;

  const skillSummary = useMemo(
    () => catalog?.skills.find((s) => s.id === skillId) ?? null,
    [catalog?.skills, skillId],
  );

  const itemById = useMemo(() => {
    const map = new Map<string, CatalogIndexDto["items"][number]>();
    for (const item of catalog?.items ?? []) {
      map.set(item.id, item);
    }
    return map;
  }, [catalog?.items]);

  const loadoutKey = skillSummary?.is_combat ? "MelvorBase:Combat" : (skillId ?? "MelvorBase:Combat");
  const loadout = rootNode?.loadout_used ?? profile.skill_loadouts[loadoutKey];

  const equippedEntries = useMemo(() => {
    if (!loadout) return [];
    const list: Array<{ slot: string; itemId: string; name: string; iconUrl: string | null; kind: string }> = [];
    for (const [slotId, itemId] of Object.entries(loadout.equipment)) {
      if (!itemId) continue;
      const item = itemById.get(itemId);
      list.push({
        slot: shortEntityId(slotId),
        itemId,
        name: item?.display_name ?? shortEntityId(itemId),
        iconUrl: item?.icon_url ?? null,
        kind: "Gear",
      });
    }
    for (const [slotId, itemId] of Object.entries(loadout.toolbelt)) {
      if (!itemId) continue;
      const item = itemById.get(itemId);
      list.push({
        slot: shortEntityId(slotId),
        itemId,
        name: item?.display_name ?? shortEntityId(itemId),
        iconUrl: item?.icon_url ?? null,
        kind: "Toolbelt",
      });
    }
    if (loadout.potion?.enabled && loadout.potion.item_id) {
      const item = itemById.get(loadout.potion.item_id);
      list.push({
        slot: "Potion",
        itemId: loadout.potion.item_id,
        name: item?.display_name ?? shortEntityId(loadout.potion.item_id),
        iconUrl: item?.icon_url ?? null,
        kind: "Consumable",
      });
    }
    if (loadout.food?.enabled && loadout.food.item_id) {
      const item = itemById.get(loadout.food.item_id);
      list.push({
        slot: "Food",
        itemId: loadout.food.item_id,
        name: item?.display_name ?? shortEntityId(loadout.food.item_id),
        iconUrl: item?.icon_url ?? null,
        kind: "Consumable",
      });
    }
    return list;
  }, [loadout, itemById]);

  const canAutoEquip = Boolean(
    rootNode && sourceKindToAutoEquipTarget(rootNode, catalog, report?.target),
  );
  const isAutoEquipping = Boolean(rootNode && autoEquippingPathKey === rootNode.node_path_key);
  const sb = rootNode?.stat_breakdown ?? null;

  const topActiveModifiers = useMemo(() => {
    if (!sb) return [];
    const all = [
      ...Object.values(sb.component_stats),
      ...Object.values(sb.global_stats),
    ].filter((st) => Math.abs(st.final_value) > 1e-6 && st.contributions.length > 0);
    return all.slice(0, 4);
  }, [sb]);

  return (
    <div className="p-4 space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--mi2-border)] pb-3">
        <div className="flex items-center gap-2">
          <GameIcon
            iconUrl={
              skillSummary?.icon_url ??
              getSkillIconUrl(catalog, skillId) ??
              getGameUiIcon(catalog, "bank")
            }
            label="Equipped Gear & Buffs"
            size={22}
            decorative
            className="mi2-sprite"
          />
          <div>
            <h2 className="text-[13.5px] font-semibold text-[var(--mi2-text)]">
              Equipped Gear &amp; Buffs
            </h2>
            <p className="text-[11px] text-[var(--mi2-text-dim)]">
              {skillSummary ? `${skillSummary.display_name} Loadout` : "Active Skill Loadout"}
            </p>
          </div>
        </div>

        <div className="flex items-center gap-1.5">
          {rootNode && canAutoEquip && (
            <button
              type="button"
              disabled={isAutoEquipping}
              onClick={() => onAutoEquipNode(rootNode)}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-2.5 py-1 text-[11px] font-semibold text-[#f5d388] hover:brightness-110 disabled:opacity-50"
            >
              {isAutoEquipping ? (
                <RefreshCw className="h-3 w-3 animate-spin" aria-hidden="true" />
              ) : (
                <Wand2 className="h-3 w-3" aria-hidden="true" />
              )}
              <span>Auto-Equip Best</span>
            </button>
          )}
          {rootNode && (
            <button
              type="button"
              onClick={() => onInspectNodeStats(rootNode)}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-surface-elevated)] px-2.5 py-1 text-[11px] font-medium text-[var(--mi2-text)] hover:bg-[var(--mi2-surface-hover)]"
            >
              <Sliders className="h-3 w-3" aria-hidden="true" />
              <span>1:1 Provenance</span>
            </button>
          )}
        </div>
      </div>

      {/* Equipped Items Grid */}
      {equippedEntries.length === 0 ? (
        <div className="rounded-lg border border-dashed border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)]/50 px-3 py-4 text-center text-xs text-[var(--mi2-text-muted)]">
          No gear, toolbelt items, or potions equipped for this skill yet. Configure in{" "}
          <strong className="text-[var(--mi2-text)]">Profile &amp; Loadouts</strong> or click{" "}
          <strong className="text-[#f5d388]">Auto-Equip Best</strong> after selecting a method.
        </div>
      ) : (
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
          {equippedEntries.map((entry) => (
            <div
              key={`${entry.kind}:${entry.slot}:${entry.itemId}`}
              className="flex items-center gap-2 rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/75 px-2.5 py-2"
            >
              <GameIcon
                iconUrl={entry.iconUrl}
                label={entry.name}
                size={22}
                decorative
                className="mi2-sprite"
              />
              <div className="min-w-0">
                <div className="truncate text-[11.5px] font-medium text-[var(--mi2-text)]">
                  {entry.name}
                </div>
                <div className="truncate text-[10px] text-[var(--mi2-text-dim)]">{entry.slot}</div>
              </div>
            </div>
          ))}
        </div>
      )}

      {/* Live 1:1 Stat Summary from Active Simulation */}
      {topActiveModifiers.length > 0 && (
        <div className="grid grid-cols-2 gap-2 border-t border-[var(--mi2-border)] pt-3 text-[11px] sm:grid-cols-4">
          {topActiveModifiers.map((st) => (
            <div
              key={st.stat_key}
              className="rounded-lg border border-[var(--mi2-border)] bg-[var(--mi2-bg)]/60 px-2.5 py-1.5"
            >
              <div className="truncate text-[10px] text-[var(--mi2-text-dim)]" title={st.stat_key}>
                {shortEntityId(st.stat_key)}
              </div>
              <div className="mi2-mono font-semibold text-[var(--mi2-gold)]">
                {st.final_value >= 0 ? "+" : ""}
                {formatCompact(st.final_value)}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
