import { AlertTriangle, RotateCcw, Sparkles, Wand2 } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import {
  formatCompact,
  formatPercent,
  formatSignedDelta,
  shortEntityId,
} from "../../lib/format";
import { runAutoEquip } from "../../lib/ipc";
import {
  createEmptySkillLoadout,
  evaluateRequirementsLocal,
  getEffectiveConsumableQty,
  isItemOwnedInPool,
  type AutoEquipGoal,
  type AutoEquipResult,
  type AutoEquipTarget,
  type CatalogIndexDto,
  type ConsumableSlotConfig,
  type DepletionMode,
  type ItemSummaryDto,
  type PlayerProfile,
  type SkillLoadout,
} from "../../lib/types";

export interface LoadoutBuilderProps {
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  previewLocked: boolean;
  onChangeProfile: (next: PlayerProfile) => void;
}

const DEPLETION_MODES: Array<{ value: DepletionMode; label: string }> = [
  { value: "Deplete", label: "Deplete (Stock)" },
  { value: "SelfSustain", label: "Self-Sustain" },
  { value: "Infinite", label: "Infinite (Preview)" },
];

const AUTO_EQUIP_GOALS: Array<{ value: AutoEquipGoal; label: string }> = [
  { value: "MaxXpPerHr", label: "Max XP/hr" },
  { value: "MaxNetGpPerHr", label: "Max Net GP/hr" },
  { value: "FastestActionSpeed", label: "Fastest Action Speed" },
  { value: "BestCombatSafeAutoEat", label: "Best Combat Safe Auto-Eat" },
];

interface TargetOption {
  key: string;
  label: string;
  target: AutoEquipTarget;
  unlocked: boolean;
}

function isPotion(item: ItemSummaryDto): boolean {
  return (
    item.bank_tags.some((t) => t.toLowerCase().includes("potion")) ||
    (item.toolbelt_slot ?? "").toLowerCase().includes("potion") ||
    item.display_name.toLowerCase().includes("potion")
  );
}

function isBait(item: ItemSummaryDto): boolean {
  return (
    item.bank_tags.some((t) => t.toLowerCase().includes("bait")) ||
    item.display_name.toLowerCase().includes("bait") ||
    (item.toolbelt_slot ?? "").toLowerCase().includes("bait")
  );
}

function isTrap(item: ItemSummaryDto): boolean {
  return (
    item.bank_tags.some((t) => t.toLowerCase().includes("trap")) ||
    item.display_name.toLowerCase().includes("trap") ||
    (item.toolbelt_slot ?? "").toLowerCase().includes("trap")
  );
}

function isAmmo(item: ItemSummaryDto): boolean {
  return (
    item.equipment_slot_type === "MelvorBase:Ammo" ||
    (!item.is_weapon && item.ammo_type !== null)
  );
}

export function LoadoutBuilder({
  catalog,
  profile,
  previewLocked,
  onChangeProfile,
}: LoadoutBuilderProps) {
  const loadoutSkillOptions = useMemo(() => {
    const hasCombat =
      catalog.skills.some((s) => s.is_combat || s.id === "MelvorBase:Combat") ||
      catalog.enemies.length > 0 ||
      catalog.dungeons.length > 0;
    const options: Array<{ id: string; display_name: string }> = [];
    if (hasCombat) {
      options.push({ id: "MelvorBase:Combat", display_name: "Combat" });
    }
    for (const s of catalog.skills) {
      if (s.is_combat || s.id === "MelvorBase:Combat") continue;
      options.push({ id: s.id, display_name: s.display_name });
    }
    return options;
  }, [catalog.skills, catalog.enemies.length, catalog.dungeons.length]);

  const defaultSkillId = loadoutSkillOptions[0]?.id ?? "MelvorBase:Combat";

  const [selectedSkillId, setSelectedSkillId] = useState<string>(defaultSkillId);
  const [enemyOverrideId, setEnemyOverrideId] = useState<string>("");
  const [goal, setGoal] = useState<AutoEquipGoal>("MaxXpPerHr");
  const [includeConsumables, setIncludeConsumables] = useState(false);
  const [selectedTargetKey, setSelectedTargetKey] = useState<string>("");
  const [autoEquipping, setAutoEquipping] = useState(false);
  const [autoEquipError, setAutoEquipError] = useState<string | null>(null);
  const [autoEquipResult, setAutoEquipResult] = useState<AutoEquipResult | null>(null);
  const [previousLoadout, setPreviousLoadout] = useState<SkillLoadout | null>(null);

  const isMountedRef = useRef(true);
  const requestSeqRef = useRef(0);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      isMountedRef.current = false;
      requestSeqRef.current += 1;
    };
  }, []);

  const itemMap = useMemo(
    () => new Map(catalog.items.map((it) => [it.id, it])),
    [catalog.items],
  );

  const isCombatContext =
    selectedSkillId === "MelvorBase:Combat" ||
    Boolean(catalog.skills.find((s) => s.id === selectedSkillId)?.is_combat);
  const loadoutSkillKey = isCombatContext ? "MelvorBase:Combat" : selectedSkillId;

  // Cancel any in-flight Auto-Equip response whenever the active profile, skill, or enemy changes.
  useEffect(() => {
    requestSeqRef.current += 1;
    setAutoEquipping(false);
    setAutoEquipResult(null);
    setAutoEquipError(null);
    setPreviousLoadout(null);
  }, [profile.id, loadoutSkillKey, enemyOverrideId]);

  const activeLoadout: SkillLoadout = useMemo(() => {
    if (isCombatContext && enemyOverrideId) {
      return (
        profile.slayer_preferences.enemy_loadouts[enemyOverrideId] ??
        profile.skill_loadouts["MelvorBase:Combat"] ??
        createEmptySkillLoadout()
      );
    }
    return profile.skill_loadouts[loadoutSkillKey] ?? createEmptySkillLoadout();
  }, [profile, loadoutSkillKey, enemyOverrideId, isCombatContext]);

  const commitLoadout = (nextLoadout: SkillLoadout) => {
    if (isCombatContext && enemyOverrideId) {
      onChangeProfile({
        ...profile,
        slayer_preferences: {
          ...profile.slayer_preferences,
          enemy_loadouts: {
            ...profile.slayer_preferences.enemy_loadouts,
            [enemyOverrideId]: nextLoadout,
          },
        },
      });
      return;
    }

    onChangeProfile({
      ...profile,
      skill_loadouts: {
        ...profile.skill_loadouts,
        [loadoutSkillKey]: nextLoadout,
      },
    });
  };

  // Build available Auto-Equip targets for the currently selected skill (respecting previewLocked).
  const targetOptions = useMemo<TargetOption[]>(() => {
    const out: TargetOption[] = [];
    if (isCombatContext) {
      for (const enemy of catalog.enemies) {
        const evalRes = evaluateRequirementsLocal(enemy.requirements, profile, catalog);
        if (!evalRes.unlocked && !previewLocked) continue;
        out.push({
          key: `enemy:${enemy.id}`,
          label: evalRes.unlocked ? `Enemy: ${enemy.display_name}` : `Enemy: ${enemy.display_name} [Locked]`,
          target: { Combat: { Enemy: enemy.id } },
          unlocked: evalRes.unlocked,
        });
      }
      for (const d of catalog.dungeons) {
        const evalRes = evaluateRequirementsLocal(d.unlock_requirements, profile, catalog);
        if (!evalRes.unlocked && !previewLocked) continue;
        out.push({
          key: `dungeon:${d.id}`,
          label: evalRes.unlocked ? `Dungeon: ${d.display_name}` : `Dungeon: ${d.display_name} [Locked]`,
          target: { Combat: { Dungeon: d.id } },
          unlocked: evalRes.unlocked,
        });
      }
      for (const m of catalog.slayer_masters) {
        const evalRes = evaluateRequirementsLocal(m.unlock_requirements, profile, catalog);
        if (!evalRes.unlocked && !previewLocked) continue;
        out.push({
          key: `slayer:${m.id}`,
          label: evalRes.unlocked
            ? `Slayer: ${m.display_name}`
            : `Slayer: ${m.display_name} [Locked]`,
          target: { Combat: { SlayerMaster: m.id } },
          unlocked: evalRes.unlocked,
        });
      }
    } else {
      for (const r of catalog.recipes) {
        if (r.skill_id !== loadoutSkillKey) continue;
        const evalRes = evaluateRequirementsLocal(r.requirements, profile, catalog);
        if (!evalRes.unlocked && !previewLocked) continue;
        let autoTarget: AutoEquipTarget | null = null;
        if ("SkillAction" in r.target) {
          autoTarget = { SkillAction: r.target.SkillAction };
        } else if ("Passive" in r.target) {
          autoTarget = { Passive: r.target.Passive };
        }
        if (!autoTarget) continue;
        out.push({
          key: `recipe:${r.id}`,
          label: evalRes.unlocked ? r.display_name : `${r.display_name} [Locked]`,
          target: autoTarget,
          unlocked: evalRes.unlocked,
        });
      }
    }
    return out;
  }, [catalog, isCombatContext, loadoutSkillKey, profile, previewLocked]);

  const effectiveTarget = useMemo(() => {
    if (isCombatContext && enemyOverrideId) {
      const match = targetOptions.find((t) => t.key === `enemy:${enemyOverrideId}`);
      if (match) return match;
    }
    return (
      targetOptions.find((t) => t.key === selectedTargetKey) ?? targetOptions[0] ?? null
    );
  }, [targetOptions, selectedTargetKey, isCombatContext, enemyOverrideId]);

  const ammoSlotId = useMemo(
    () =>
      catalog.equipment_slots.find(
        (s) => s.id === "MelvorBase:Ammo" || s.fits_type === "MelvorBase:Ammo",
      )?.id ?? "MelvorBase:Ammo",
    [catalog.equipment_slots],
  );

  // Equip an item into an equipment slot while resolving 2-handed `occupies_slots` conflicts
  // and keeping `equipment["MelvorBase:Ammo"]` <-> `loadout.ammo` synchronized bidirectionally.
  const handleEquipmentChange = (slotId: string, itemId: string) => {
    const isAmmoSlot =
      slotId === ammoSlotId ||
      slotId === "MelvorBase:Ammo" ||
      catalog.equipment_slots.find((s) => s.id === slotId)?.fits_type === "MelvorBase:Ammo";
    const nextEquip = { ...activeLoadout.equipment };
    let nextAmmo = activeLoadout.ammo;
    if (!itemId) {
      const removedId = nextEquip[slotId];
      delete nextEquip[slotId];
      if (isAmmoSlot || (removedId && nextAmmo?.item_id === removedId)) {
        nextAmmo = null;
      }
    } else {
      // Remove any existing item that occupies `slotId`.
      for (const [otherSlot, otherItemId] of Object.entries(nextEquip)) {
        if (otherSlot === slotId) continue;
        const other = itemMap.get(otherItemId);
        if (other?.occupies_slots.includes(slotId)) {
          delete nextEquip[otherSlot];
        }
      }
      // Clear secondary slots occupied by the newly equipped item.
      const chosen = itemMap.get(itemId);
      if (chosen) {
        for (const occ of chosen.occupies_slots) {
          if (occ !== slotId) {
            delete nextEquip[occ];
            if (occ === ammoSlotId || occ === "MelvorBase:Ammo") {
              nextAmmo = null;
            }
          }
        }
      }
      nextEquip[slotId] = itemId;
      if (isAmmoSlot) {
        const sameAmmo = nextAmmo?.item_id === itemId;
        nextAmmo = {
          item_id: itemId,
          depletion_mode: nextAmmo?.depletion_mode ?? "Deplete",
          quantity_override: sameAmmo ? (nextAmmo?.quantity_override ?? null) : null,
          enabled: true,
        };
      }
    }
    commitLoadout({ ...activeLoadout, equipment: nextEquip, ammo: nextAmmo });
  };

  const handleToolbeltChange = (slotId: string, itemId: string) => {
    const nextTb = { ...activeLoadout.toolbelt };
    if (!itemId) delete nextTb[slotId];
    else nextTb[slotId] = itemId;
    commitLoadout({ ...activeLoadout, toolbelt: nextTb });
  };

  const updateConsumableSlot = (
    field: "food" | "potion" | "bait" | "trap" | "ammo",
    patch: Partial<ConsumableSlotConfig> | null,
  ) => {
    if (patch === null) {
      if (field === "ammo") {
        const nextEquip = { ...activeLoadout.equipment };
        delete nextEquip[ammoSlotId];
        delete nextEquip["MelvorBase:Ammo"];
        commitLoadout({ ...activeLoadout, equipment: nextEquip, ammo: null });
        return;
      }
      commitLoadout({ ...activeLoadout, [field]: null });
      return;
    }
    const existing = activeLoadout[field];
    const itemId =
      patch.item_id ??
      existing?.item_id ??
      (field === "ammo"
        ? (activeLoadout.equipment[ammoSlotId] ?? activeLoadout.equipment["MelvorBase:Ammo"] ?? "")
        : "");
    if (!itemId) {
      if (field === "ammo") {
        const nextEquip = { ...activeLoadout.equipment };
        delete nextEquip[ammoSlotId];
        delete nextEquip["MelvorBase:Ammo"];
        commitLoadout({ ...activeLoadout, equipment: nextEquip, ammo: null });
        return;
      }
      commitLoadout({ ...activeLoadout, [field]: null });
      return;
    }
    const nextSlot: ConsumableSlotConfig = {
      item_id: itemId,
      depletion_mode: patch.depletion_mode ?? existing?.depletion_mode ?? "Deplete",
      quantity_override:
        patch.quantity_override !== undefined
          ? patch.quantity_override
          : (existing?.quantity_override ?? null),
      enabled: patch.enabled ?? existing?.enabled ?? true,
    };
    if (field === "ammo") {
      const nextEquip = { ...activeLoadout.equipment };
      if (nextSlot.enabled) {
        nextEquip[ammoSlotId] = itemId;
      } else {
        delete nextEquip[ammoSlotId];
        delete nextEquip["MelvorBase:Ammo"];
      }
      commitLoadout({ ...activeLoadout, equipment: nextEquip, ammo: nextSlot });
      return;
    }
    commitLoadout({
      ...activeLoadout,
      [field]: nextSlot,
    });
  };

  const handleRunAutoEquip = async () => {
    if (!effectiveTarget) {
      setAutoEquipError("No unlocked target available for Auto-Equip on this skill.");
      return;
    }
    const seq = ++requestSeqRef.current;
    setAutoEquipping(true);
    setAutoEquipError(null);
    const snapshotBefore = activeLoadout;
    try {
      const res = await runAutoEquip({
        profile,
        target: effectiveTarget.target,
        goal,
        include_consumables: includeConsumables,
      });
      if (!isMountedRef.current || seq !== requestSeqRef.current) return;
      setAutoEquipping(false);
      setPreviousLoadout(snapshotBefore);
      setAutoEquipResult(res);
      commitLoadout(res.recommended_loadout);
    } catch (err) {
      if (!isMountedRef.current || seq !== requestSeqRef.current) return;
      setAutoEquipping(false);
      setAutoEquipError(err instanceof Error ? err.message : String(err));
    }
  };

  // Active Equipment Set Bonuses computed live against equipped items.
  const activeSetBonuses = useMemo(() => {
    const equippedSet = new Set(Object.values(activeLoadout.equipment));
    return catalog.equipment_set_bonuses
      .map((sb) => {
        const count = sb.items.filter((id) => equippedSet.has(id)).length;
        const maxTier = Math.max(...sb.tier_counts, 0);
        const activeTier = sb.tier_counts.filter((t) => count >= t).pop() ?? 0;
        return { sb, count, maxTier, activeTier };
      })
      .filter((entry) => entry.count > 0);
  }, [catalog.equipment_set_bonuses, activeLoadout.equipment]);

  const skillToolbeltSlots = useMemo(() => {
    return catalog.toolbelt_slots.filter((slot) => {
      if (slot.skill_id) {
        if (isCombatContext) {
          const slotIsCombatSkill =
            slot.skill_id === "MelvorBase:Combat" ||
            Boolean(catalog.skills.find((s) => s.id === slot.skill_id)?.is_combat);
          if (!slotIsCombatSkill) return false;
        } else if (slot.skill_id !== loadoutSkillKey) {
          return false;
        }
      }
      const evalRes = evaluateRequirementsLocal(slot.unlock_requirements, profile, catalog);
      return evalRes.unlocked || previewLocked;
    });
  }, [catalog, isCombatContext, loadoutSkillKey, profile, previewLocked]);

  const consumableLists = useMemo(() => {
    return {
      food: catalog.items.filter((i) => i.is_food),
      potion: catalog.items.filter((i) => isPotion(i)),
      bait: catalog.items.filter((i) => isBait(i)),
      trap: catalog.items.filter((i) => isTrap(i)),
      ammo: catalog.items.filter((i) => isAmmo(i)),
    };
  }, [catalog.items]);

  const equippedWeapon = useMemo(() => {
    const directId = activeLoadout.equipment["MelvorBase:Weapon"];
    if (directId) {
      const direct = itemMap.get(directId);
      if (direct) return direct;
    }
    for (const itemId of Object.values(activeLoadout.equipment)) {
      const it = itemMap.get(itemId);
      if (it?.is_weapon) return it;
    }
    return undefined;
  }, [activeLoadout.equipment, itemMap]);

  const availableStances = useMemo(() => {
    if (!equippedWeapon?.weapon_type) return catalog.attack_stances;
    const wt = catalog.weapon_types.find((w) => w.id === equippedWeapon.weapon_type);
    if (!wt || wt.stances.length === 0) return catalog.attack_stances;
    return catalog.attack_stances.filter((st) => wt.stances.includes(st.id));
  }, [catalog.attack_stances, catalog.weapon_types, equippedWeapon]);

  return (
    <div className="space-y-5">
      {/* Skill & Enemy Override Selector + 1-Click Auto-Equip Bar */}
      <div className="space-y-3 rounded-lg border border-slate-800 bg-slate-900/70 p-4">
        <div className="flex flex-wrap items-end justify-between gap-3">
          <div className="flex flex-wrap items-end gap-3">
            <div>
              <label htmlFor="loadout-skill-select" className="block text-[11px] text-slate-400">
                Loadout skill
              </label>
              <select
                id="loadout-skill-select"
                aria-label="Loadout skill"
                value={loadoutSkillKey}
                onChange={(e) => {
                  requestSeqRef.current += 1;
                  setSelectedSkillId(e.target.value);
                  setEnemyOverrideId("");
                  setSelectedTargetKey("");
                  setAutoEquipping(false);
                  setAutoEquipResult(null);
                  setAutoEquipError(null);
                  setPreviousLoadout(null);
                }}
                className="mt-1 rounded-md border border-slate-700 bg-slate-950 px-3 py-1.5 text-xs font-semibold text-slate-100"
              >
                {loadoutSkillOptions.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.display_name}
                  </option>
                ))}
              </select>
            </div>

            {isCombatContext && catalog.enemies.length > 0 && (
              <div>
                <label htmlFor="loadout-enemy-override" className="block text-[11px] text-slate-400">
                  Per-Enemy Combat Override
                </label>
                <div className="mt-1 flex items-center gap-1.5">
                  <select
                    id="loadout-enemy-override"
                    value={enemyOverrideId}
                    onChange={(e) => {
                      requestSeqRef.current += 1;
                      setEnemyOverrideId(e.target.value);
                      setAutoEquipping(false);
                      setAutoEquipResult(null);
                      setAutoEquipError(null);
                      setPreviousLoadout(null);
                    }}
                    className="rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100"
                  >
                    <option value="">Default Combat Loadout</option>
                    {catalog.enemies.map((en) => (
                      <option key={en.id} value={en.id}>
                        {en.display_name}
                        {profile.slayer_preferences.enemy_loadouts[en.id] ? " (Custom)" : ""}
                      </option>
                    ))}
                  </select>
                  {enemyOverrideId &&
                    profile.slayer_preferences.enemy_loadouts[enemyOverrideId] && (
                      <button
                        type="button"
                        onClick={() => {
                          const next = { ...profile.slayer_preferences.enemy_loadouts };
                          delete next[enemyOverrideId];
                          onChangeProfile({
                            ...profile,
                            slayer_preferences: {
                              ...profile.slayer_preferences,
                              enemy_loadouts: next,
                            },
                          });
                        }}
                        className="rounded border border-slate-700 bg-slate-800 px-2 py-1.5 text-[11px] text-slate-300 hover:bg-slate-700"
                      >
                        Reset Override
                      </button>
                    )}
                </div>
              </div>
            )}
          </div>

          {activeSetBonuses.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              {activeSetBonuses.map(({ sb, count, maxTier, activeTier }) => (
                <span
                  key={sb.id}
                  className={`rounded-md border px-2 py-1 text-[11px] font-medium tabular-nums ${
                    activeTier > 0
                      ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-200"
                      : "border-slate-700 bg-slate-800 text-slate-400"
                  }`}
                >
                  {sb.display_name} ({count}/{maxTier})
                </span>
              ))}
            </div>
          )}
        </div>

        {/* Auto-Equip Best Owned Controls */}
        <div className="flex flex-wrap items-end gap-3 border-t border-slate-800 pt-3">
          <div>
            <label htmlFor="auto-equip-target" className="block text-[11px] text-slate-400">
              Auto-equip target
            </label>
            <select
              id="auto-equip-target"
              aria-label="Auto-equip target"
              value={effectiveTarget?.key ?? ""}
              onChange={(e) => setSelectedTargetKey(e.target.value)}
              className="mt-1 max-w-xs rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100"
            >
              {targetOptions.length === 0 ? (
                <option value="">No unlocked targets</option>
              ) : (
                targetOptions.map((opt) => (
                  <option key={opt.key} value={opt.key}>
                    {opt.label}
                  </option>
                ))
              )}
            </select>
          </div>

          <div>
            <label htmlFor="auto-equip-goal" className="block text-[11px] text-slate-400">
              Optimization goal
            </label>
            <select
              id="auto-equip-goal"
              aria-label="Auto-equip goal"
              value={goal}
              onChange={(e) => setGoal(e.target.value as AutoEquipGoal)}
              className="mt-1 rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100"
            >
              {AUTO_EQUIP_GOALS.map((g) => (
                <option key={g.value} value={g.value}>
                  {g.label}
                </option>
              ))}
            </select>
          </div>

          <label className="inline-flex items-center gap-1.5 pb-1.5 text-xs text-slate-200">
            <input
              type="checkbox"
              checked={includeConsumables}
              onChange={(e) => setIncludeConsumables(e.target.checked)}
            />
            <span>Also suggest best owned food/potion</span>
          </label>

          <button
            type="button"
            disabled={autoEquipping || !effectiveTarget}
            onClick={() => void handleRunAutoEquip()}
            className="inline-flex items-center gap-1.5 rounded-md bg-amber-500 px-3.5 py-1.5 text-xs font-semibold text-slate-950 transition hover:bg-amber-400 disabled:cursor-not-allowed disabled:opacity-50"
          >
            <Wand2 className="h-3.5 w-3.5" aria-hidden="true" />
            {autoEquipping ? "Optimizing…" : "Auto-Equip Best Owned"}
          </button>
        </div>

        {autoEquipError && (
          <div
            role="alert"
            className="rounded border border-rose-500/40 bg-rose-500/10 px-3 py-2 text-xs text-rose-300"
          >
            {autoEquipError}
          </div>
        )}

        {autoEquipResult && (
          <div
            role="status"
            className="space-y-2 rounded-lg border border-emerald-500/35 bg-emerald-500/10 p-3 text-xs"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2 font-semibold text-emerald-200">
                <Sparkles className="h-4 w-4 text-emerald-400" aria-hidden="true" />
                <span>
                  Auto-Equip Applied ({autoEquipResult.candidates_evaluated} combinations evaluated)
                </span>
              </div>
              {previousLoadout && (
                <button
                  type="button"
                  onClick={() => {
                    commitLoadout(previousLoadout);
                    setPreviousLoadout(null);
                    setAutoEquipResult(null);
                  }}
                  className="inline-flex items-center gap-1 rounded border border-slate-700 bg-slate-900 px-2.5 py-1 text-[11px] font-medium text-slate-200 hover:bg-slate-800"
                >
                  <RotateCcw className="h-3 w-3" aria-hidden="true" />
                  Undo
                </button>
              )}
            </div>

            <div className="flex flex-wrap gap-3 text-slate-200 tabular-nums">
              <span>
                XP/hr:{" "}
                <strong
                  className={
                    autoEquipResult.delta_xp_per_hr >= 0 ? "text-emerald-300" : "text-rose-300"
                  }
                >
                  {formatSignedDelta(autoEquipResult.delta_xp_per_hr, "XP/hr")}
                </strong>
              </span>
              <span>
                Net GP/hr:{" "}
                <strong
                  className={
                    autoEquipResult.delta_net_gp_per_hr >= 0 ? "text-emerald-300" : "text-rose-300"
                  }
                >
                  {formatSignedDelta(autoEquipResult.delta_net_gp_per_hr, "GP/hr")}
                </strong>
              </span>
              <span>
                Actions/hr:{" "}
                <strong className="text-sky-300">
                  {formatSignedDelta(autoEquipResult.delta_actions_per_hr)}
                </strong>
              </span>
              {autoEquipResult.recommended_death_probability > 0 && (
                <span className="text-amber-300">
                  Death Risk: {formatPercent(autoEquipResult.recommended_death_probability)}
                </span>
              )}
            </div>

            {autoEquipResult.slot_diffs.length > 0 && (
              <ul className="flex flex-wrap gap-1.5 pt-1">
                {autoEquipResult.slot_diffs.map((d, idx) => (
                  <li
                    key={`${d.slot_id}-${idx}`}
                    className="rounded border border-slate-700/80 bg-slate-950/70 px-2 py-0.5 text-[11px] text-slate-300"
                  >
                    <span className="text-slate-400">{shortEntityId(d.slot_id)}:</span>{" "}
                    {d.previous_item_id
                      ? (itemMap.get(d.previous_item_id)?.display_name ??
                        shortEntityId(d.previous_item_id))
                      : "Empty"}{" "}
                    →{" "}
                    <strong className="text-emerald-200">
                      {d.recommended_item_id
                        ? (itemMap.get(d.recommended_item_id)?.display_name ??
                          shortEntityId(d.recommended_item_id))
                        : "Empty"}
                    </strong>
                  </li>
                ))}
              </ul>
            )}

            {autoEquipResult.warnings.length > 0 && (
              <div className="flex items-start gap-1.5 text-amber-300">
                <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>{autoEquipResult.warnings.join(" · ")}</span>
              </div>
            )}
          </div>
        )}
      </div>

      {/* Equipment Slots + Skill Toolbelt Slots */}
      <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
        {/* 12 Live Equipment Slots */}
        <section className="space-y-2.5 rounded-lg border border-slate-800 bg-slate-900/50 p-4">
          <h2 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
            Equipment Slots ({catalog.equipment_slots.length})
          </h2>
          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
            {catalog.equipment_slots.map((slot) => {
              const slotReq = evaluateRequirementsLocal(slot.unlock_requirements, profile, catalog);
              if (!slotReq.unlocked && !previewLocked) return null;

              const isAmmoSlot = slot.id === ammoSlotId || slot.fits_type === "MelvorBase:Ammo";
              const equippedId =
                activeLoadout.equipment[slot.id] ??
                (isAmmoSlot && activeLoadout.ammo?.enabled ? activeLoadout.ammo.item_id : "");
              const equippedItem = equippedId ? itemMap.get(equippedId) : undefined;

              const candidates = catalog.items
                .filter(
                  (it) => it.is_equipment && it.equipment_slot_type === slot.fits_type,
                )
                .map((it) => {
                  const req = evaluateRequirementsLocal(it.equipment_requirements, profile, catalog);
                  const owned = isItemOwnedInPool(profile.owned_pool, it.id);
                  return { item: it, unlocked: req.unlocked, owned };
                })
                .filter((entry) => entry.unlocked || previewLocked || entry.item.id === equippedId)
                .sort((a, b) => Number(b.owned) - Number(a.owned) || a.item.display_name.localeCompare(b.item.display_name));

              return (
                <div
                  key={slot.id}
                  className="flex flex-col gap-1.5 rounded border border-slate-800 bg-slate-950/60 p-2.5"
                >
                  <div className="flex items-center gap-2">
                    <GameIcon
                      iconUrl={equippedItem?.icon_url}
                      label={equippedItem?.display_name ?? slot.display_name}
                      size={20}
                      decorative
                    />
                    <label
                      htmlFor={`equip-slot-${slot.id}`}
                      className="text-[11px] font-semibold text-slate-300"
                    >
                      {slot.display_name}
                    </label>
                  </div>
                  <select
                    id={`equip-slot-${slot.id}`}
                    aria-label={`${slot.display_name} slot`}
                    value={equippedId}
                    onChange={(e) => handleEquipmentChange(slot.id, e.target.value)}
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100"
                  >
                    <option value="">Empty</option>
                    {candidates.map(({ item, unlocked, owned }) => (
                      <option key={item.id} value={item.id}>
                        {item.display_name}
                        {owned ? "" : " (Unowned)"}
                        {unlocked ? "" : " [Locked]"}
                      </option>
                    ))}
                  </select>
                </div>
              );
            })}
          </div>
        </section>

        {/* Skill Toolbelt + Combat/Hunting Controls */}
        <div className="space-y-4">
          <section className="space-y-2.5 rounded-lg border border-slate-800 bg-slate-900/50 p-4">
            <h2 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
              Skill Toolbelt Slots ({skillToolbeltSlots.length})
            </h2>
            {skillToolbeltSlots.length === 0 ? (
              <p className="text-xs text-slate-500">
                No dedicated toolbelt slots for this skill.
              </p>
            ) : (
              <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                {skillToolbeltSlots.map((slot) => {
                  const equippedId = activeLoadout.toolbelt[slot.id] ?? "";
                  const equippedItem = equippedId ? itemMap.get(equippedId) : undefined;
                  const candidates = catalog.items
                    .filter(
                      (it) =>
                        it.is_toolbelt &&
                        (it.toolbelt_slot === slot.id || it.toolbelt_slot === slot.fits_type),
                    )
                    .map((it) => {
                      const req = evaluateRequirementsLocal(
                        it.toolbelt_requirements,
                        profile,
                        catalog,
                      );
                      const owned = isItemOwnedInPool(profile.owned_pool, it.id);
                      return { item: it, unlocked: req.unlocked, owned };
                    })
                    .filter(
                      (entry) => entry.unlocked || previewLocked || entry.item.id === equippedId,
                    )
                    .sort(
                      (a, b) =>
                        Number(b.owned) - Number(a.owned) ||
                        a.item.display_name.localeCompare(b.item.display_name),
                    );

                  return (
                    <div
                      key={slot.id}
                      className="flex flex-col gap-1.5 rounded border border-slate-800 bg-slate-950/60 p-2.5"
                    >
                      <div className="flex items-center gap-2">
                        <GameIcon
                          iconUrl={equippedItem?.icon_url}
                          label={equippedItem?.display_name ?? slot.display_name}
                          size={20}
                          decorative
                        />
                        <label
                          htmlFor={`toolbelt-slot-${slot.id}`}
                          className="text-[11px] font-semibold text-slate-300"
                        >
                          {slot.display_name}
                        </label>
                      </div>
                      <select
                        id={`toolbelt-slot-${slot.id}`}
                        aria-label={`${slot.display_name} toolbelt slot`}
                        value={equippedId}
                        onChange={(e) => handleToolbeltChange(slot.id, e.target.value)}
                        className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100"
                      >
                        <option value="">Empty</option>
                        {candidates.map(({ item, unlocked, owned }) => (
                          <option key={item.id} value={item.id}>
                            {item.display_name}
                            {owned ? "" : " (Unowned)"}
                            {unlocked ? "" : " [Locked]"}
                          </option>
                        ))}
                      </select>
                    </div>
                  );
                })}
              </div>
            )}

            {loadoutSkillKey === "MelvorBase:Hunting" && (
              <label className="mt-2 inline-flex items-center gap-2 text-xs text-slate-200">
                <input
                  type="checkbox"
                  checked={activeLoadout.trapless_enabled}
                  onChange={(e) =>
                    commitLoadout({ ...activeLoadout, trapless_enabled: e.target.checked })
                  }
                />
                <span>Trapless Hunting Mode</span>
              </label>
            )}
          </section>

          {/* Combat Stance, Magic Spell/Imbuement, Prayers */}
          {isCombatContext && (
            <section className="space-y-3 rounded-lg border border-slate-800 bg-slate-900/50 p-4">
              <h2 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
                Combat Style, Spells &amp; Prayers
              </h2>
              <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                <div>
                  <label htmlFor="combat-stance-select" className="block text-[11px] text-slate-400">
                    Attack Stance
                  </label>
                  <select
                    id="combat-stance-select"
                    value={activeLoadout.attack_stance ?? ""}
                    onChange={(e) =>
                      commitLoadout({ ...activeLoadout, attack_stance: e.target.value || null })
                    }
                    className="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100"
                  >
                    <option value="">Auto / Default</option>
                    {availableStances.map((st) => (
                      <option key={st.id} value={st.id}>
                        {st.display_name} ({st.combat_style})
                      </option>
                    ))}
                  </select>
                </div>

                <div>
                  <label htmlFor="combat-spell-select" className="block text-[11px] text-slate-400">
                    Magic Spell
                  </label>
                  <select
                    id="combat-spell-select"
                    value={activeLoadout.magic_spell ?? ""}
                    onChange={(e) =>
                      commitLoadout({ ...activeLoadout, magic_spell: e.target.value || null })
                    }
                    className="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100"
                  >
                    <option value="">None</option>
                    {catalog.magic_spells
                      .filter(
                        (sp) =>
                          previewLocked ||
                          sp.id === activeLoadout.magic_spell ||
                          evaluateRequirementsLocal(sp.unlock_requirements, profile, catalog)
                            .unlocked,
                      )
                      .map((sp) => (
                        <option key={sp.id} value={sp.id}>
                          {sp.display_name} ({sp.element})
                        </option>
                      ))}
                  </select>
                </div>

                <div>
                  <label
                    htmlFor="combat-imbuement-select"
                    className="block text-[11px] text-slate-400"
                  >
                    Magic Imbuement
                  </label>
                  <select
                    id="combat-imbuement-select"
                    value={activeLoadout.magic_imbuement ?? ""}
                    onChange={(e) =>
                      commitLoadout({ ...activeLoadout, magic_imbuement: e.target.value || null })
                    }
                    className="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100"
                  >
                    <option value="">None</option>
                    {catalog.imbuements
                      .filter(
                        (im) =>
                          previewLocked ||
                          im.id === activeLoadout.magic_imbuement ||
                          evaluateRequirementsLocal(im.unlock_requirements, profile, catalog)
                            .unlocked,
                      )
                      .map((im) => (
                        <option key={im.id} value={im.id}>
                          {im.display_name} ({im.element})
                        </option>
                      ))}
                  </select>
                </div>

                <div>
                  <label htmlFor="rune-depletion-mode" className="block text-[11px] text-slate-400">
                    Rune Depletion Mode
                  </label>
                  <select
                    id="rune-depletion-mode"
                    value={activeLoadout.rune_depletion_mode}
                    onChange={(e) =>
                      commitLoadout({
                        ...activeLoadout,
                        rune_depletion_mode: e.target.value as DepletionMode,
                      })
                    }
                    className="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100"
                  >
                    {DEPLETION_MODES.map((m) => (
                      <option key={m.value} value={m.value}>
                        {m.label}
                      </option>
                    ))}
                  </select>
                </div>
              </div>

              {catalog.prayer_slots.length > 0 && (
                <div className="space-y-2 border-t border-slate-800 pt-2.5">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[11px] font-semibold text-slate-400">Active Prayers</span>
                    <div className="flex items-center gap-1.5">
                      <label htmlFor="prayer-depletion-mode" className="text-[11px] text-slate-400">
                        Prayer Mode
                      </label>
                      <select
                        id="prayer-depletion-mode"
                        value={activeLoadout.prayer_depletion_mode}
                        onChange={(e) =>
                          commitLoadout({
                            ...activeLoadout,
                            prayer_depletion_mode: e.target.value as DepletionMode,
                          })
                        }
                        className="rounded border border-slate-700 bg-slate-950 px-2 py-0.5 text-[11px] text-slate-100"
                      >
                        {DEPLETION_MODES.map((m) => (
                          <option key={m.value} value={m.value}>
                            {m.label}
                          </option>
                        ))}
                      </select>
                    </div>
                  </div>

                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                    {catalog.prayer_slots.map((ps) => {
                      const psReq = evaluateRequirementsLocal(
                        ps.unlock_requirements,
                        profile,
                        catalog,
                      );
                      if (!psReq.unlocked && !previewLocked) return null;
                      const chosenPrayer = activeLoadout.prayers[ps.id] ?? "";
                      const prayersForSlot = catalog.prayers.filter(
                        (p) =>
                          (p.fits_in_slot === ps.fits_type || p.fits_in_slot === ps.id) &&
                          (previewLocked ||
                            p.id === chosenPrayer ||
                            evaluateRequirementsLocal(p.unlock_requirements, profile, catalog)
                              .unlocked),
                      );
                      return (
                        <div key={ps.id}>
                          <label
                            htmlFor={`prayer-slot-${ps.id}`}
                            className="block text-[10px] text-slate-400"
                          >
                            {shortEntityId(ps.id)}
                          </label>
                          <select
                            id={`prayer-slot-${ps.id}`}
                            value={chosenPrayer}
                            onChange={(e) => {
                              const nextPrayers = { ...activeLoadout.prayers };
                              if (!e.target.value) delete nextPrayers[ps.id];
                              else nextPrayers[ps.id] = e.target.value;
                              commitLoadout({ ...activeLoadout, prayers: nextPrayers });
                            }}
                            className="mt-0.5 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100"
                          >
                            <option value="">None</option>
                            {prayersForSlot.map((p) => (
                              <option key={p.id} value={p.id}>
                                {p.display_name}
                              </option>
                            ))}
                          </select>
                        </div>
                      );
                    })}
                  </div>
                </div>
              )}
            </section>
          )}
        </div>
      </div>

      {/* Active Consumables & Per-Consumable Depletion Modes */}
      <section className="space-y-3 rounded-lg border border-slate-800 bg-slate-900/50 p-4">
        <h2 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
          Active Consumables &amp; Depletion Policies
        </h2>
        <div className="grid grid-cols-1 gap-2.5 md:grid-cols-2 xl:grid-cols-3">
          {(
            [
              ["food", "Food (Combat / Thieving / Agility)", consumableLists.food],
              ["potion", "Active Potion", consumableLists.potion],
              ["bait", "Fishing / Hunting Bait", consumableLists.bait],
              ["trap", "Hunting Trap", consumableLists.trap],
              ["ammo", "Ranged Ammo", consumableLists.ammo],
            ] as const
          ).map(([field, label, options]) => {
            const rawCfg = activeLoadout[field];
            const equippedAmmoFallback =
              field === "ammo"
                ? (activeLoadout.equipment[ammoSlotId] ??
                  activeLoadout.equipment["MelvorBase:Ammo"] ??
                  "")
                : "";
            const cfg: ConsumableSlotConfig | null | undefined =
              rawCfg ??
              (equippedAmmoFallback
                ? {
                    item_id: equippedAmmoFallback,
                    depletion_mode: "Deplete",
                    quantity_override: null,
                    enabled: true,
                  }
                : null);
            const poolQty = cfg ? getEffectiveConsumableQty(profile.owned_pool, cfg.item_id) : 0;
            return (
              <div
                key={field}
                className="space-y-2 rounded-lg border border-slate-800 bg-slate-950/60 p-3 text-xs"
              >
                <div className="flex items-center justify-between gap-2">
                  <label
                    htmlFor={`consumable-item-${field}`}
                    className="font-semibold text-slate-200"
                  >
                    {label}
                  </label>
                  {cfg && (
                    <span className="text-[11px] text-emerald-300 tabular-nums">
                      Stock: {formatCompact(poolQty)}
                    </span>
                  )}
                </div>

                <select
                  id={`consumable-item-${field}`}
                  value={cfg?.item_id ?? ""}
                  onChange={(e) => {
                    const id = e.target.value;
                    if (!id) updateConsumableSlot(field, null);
                    else updateConsumableSlot(field, { item_id: id });
                  }}
                  className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100"
                >
                  <option value="">None</option>
                  {options.map((it) => {
                    const qty = getEffectiveConsumableQty(profile.owned_pool, it.id);
                    return (
                      <option key={it.id} value={it.id}>
                        {it.display_name} {qty > 0 ? `(${formatCompact(qty)})` : ""}
                      </option>
                    );
                  })}
                </select>

                {cfg && (
                  <div className="space-y-2 pt-1">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <select
                        aria-label={`${label} depletion mode`}
                        value={cfg.depletion_mode}
                        onChange={(e) =>
                          updateConsumableSlot(field, {
                            depletion_mode: e.target.value as DepletionMode,
                          })
                        }
                        className="rounded border border-slate-700 bg-slate-900 px-2 py-1 text-[11px] text-slate-200"
                      >
                        {DEPLETION_MODES.map((m) => (
                          <option key={m.value} value={m.value}>
                            {m.label}
                          </option>
                        ))}
                      </select>

                      <label className="inline-flex items-center gap-1 text-[11px] text-slate-300">
                        <input
                          type="checkbox"
                          checked={cfg.enabled}
                          onChange={(e) =>
                            updateConsumableSlot(field, { enabled: e.target.checked })
                          }
                        />
                        <span>Enabled</span>
                      </label>
                    </div>

                    <div className="flex items-center justify-between gap-2">
                      <label
                        htmlFor={`consumable-override-${field}`}
                        className="text-[10px] text-slate-400"
                      >
                        Qty override (blank = pool)
                      </label>
                      <input
                        id={`consumable-override-${field}`}
                        type="number"
                        min={0}
                        placeholder="Pool"
                        value={cfg.quantity_override ?? ""}
                        onChange={(e) => {
                          const raw = e.target.value.trim();
                          if (raw === "") {
                            updateConsumableSlot(field, { quantity_override: null });
                          } else {
                            const parsed = Number.parseInt(raw, 10);
                            if (Number.isFinite(parsed) && parsed >= 0) {
                              updateConsumableSlot(field, { quantity_override: parsed });
                            }
                          }
                        }}
                        className="w-24 rounded border border-slate-700 bg-slate-900 px-2 py-0.5 text-right text-[11px] text-slate-100 tabular-nums placeholder:text-slate-500"
                      />
                    </div>
                  </div>
                )}
              </div>
            );
          })}
        </div>

        {/* Extra Consumables (toolbelt utility charges, charcoal, feed, etc.) */}
        <div className="space-y-2 border-t border-slate-800 pt-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h3 className="text-[11px] font-semibold text-slate-300">
              Extra Consumables ({Object.keys(activeLoadout.extra_consumables).length})
            </h3>
            <div className="flex items-center gap-2">
              <label htmlFor="add-extra-consumable" className="visually-hidden">
                Add extra consumable item
              </label>
              <select
                id="add-extra-consumable"
                defaultValue=""
                onChange={(e) => {
                  const itemId = e.target.value;
                  if (!itemId) return;
                  e.target.value = "";
                  const key = itemId;
                  commitLoadout({
                    ...activeLoadout,
                    extra_consumables: {
                      ...activeLoadout.extra_consumables,
                      [key]: {
                        item_id: itemId,
                        depletion_mode: "Deplete",
                        quantity_override: null,
                        enabled: true,
                      },
                    },
                  });
                }}
                className="rounded border border-slate-700 bg-slate-950 px-2 py-1 text-[11px] text-slate-200"
              >
                <option value="">+ Add extra consumable…</option>
                {catalog.items
                  .filter(
                    (it) =>
                      (it.is_consumable || it.can_equip_quantity) &&
                      !activeLoadout.extra_consumables[it.id],
                  )
                  .map((it) => (
                    <option key={it.id} value={it.id}>
                      {it.display_name}
                    </option>
                  ))}
              </select>
            </div>
          </div>

          {Object.keys(activeLoadout.extra_consumables).length > 0 && (
            <div className="grid grid-cols-1 gap-2 md:grid-cols-2">
              {Object.entries(activeLoadout.extra_consumables).map(([slotKey, cfg]) => {
                const it = itemMap.get(cfg.item_id);
                const label = it?.display_name ?? shortEntityId(cfg.item_id);
                return (
                  <div
                    key={slotKey}
                    className="flex flex-wrap items-center justify-between gap-2 rounded border border-slate-800 bg-slate-950/60 px-3 py-2 text-xs"
                  >
                    <div className="flex items-center gap-2">
                      <GameIcon iconUrl={it?.icon_url} label={label} size={18} decorative />
                      <span className="font-medium text-slate-200">{label}</span>
                    </div>
                    <div className="flex items-center gap-2">
                      <select
                        aria-label={`${label} depletion mode`}
                        value={cfg.depletion_mode}
                        onChange={(e) =>
                          commitLoadout({
                            ...activeLoadout,
                            extra_consumables: {
                              ...activeLoadout.extra_consumables,
                              [slotKey]: {
                                ...cfg,
                                depletion_mode: e.target.value as DepletionMode,
                              },
                            },
                          })
                        }
                        className="rounded border border-slate-700 bg-slate-900 px-1.5 py-0.5 text-[11px] text-slate-200"
                      >
                        {DEPLETION_MODES.map((m) => (
                          <option key={m.value} value={m.value}>
                            {m.label}
                          </option>
                        ))}
                      </select>
                      <button
                        type="button"
                        aria-label={`Remove ${label}`}
                        onClick={() => {
                          const next = { ...activeLoadout.extra_consumables };
                          delete next[slotKey];
                          commitLoadout({ ...activeLoadout, extra_consumables: next });
                        }}
                        className="rounded border border-slate-700 bg-slate-900 px-2 py-0.5 text-[11px] text-rose-300 hover:bg-rose-500/15"
                      >
                        Remove
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </section>
    </div>
  );
}
