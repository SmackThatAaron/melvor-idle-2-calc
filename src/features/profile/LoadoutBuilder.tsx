import { AlertTriangle, RotateCcw, Sparkles, Wand2 } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { ItemStats } from "../../components/ItemStats";
import { foodStats } from "../../lib/itemStats";
import { GameIcon } from "../../components/GameIcon";
import {
  formatCompact,
  formatPercent,
  formatSignedDelta,
  shortEntityId,
} from "../../lib/format";
import { cancelSim, runAutoEquip } from "../../lib/ipc";
import { acquireForegroundSim, type ForegroundReleaseFn } from "../../lib/simScheduler";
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
import { syncLegacyEquippedMirrors } from "./legacyEquipped";

export interface LoadoutBuilderProps {
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  previewLocked: boolean;
  onChangeProfile: (next: PlayerProfile) => void;
}

const MAX_CONSUMABLE_QTY_OVERRIDE = 1_000_000;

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

function isPotionToolbeltSlot(slot: { id: string; fits_type: string }): boolean {
  return (
    slot.id.includes("Potion") ||
    slot.fits_type.includes("Potion") ||
    /potion/i.test(slot.id) ||
    /potion/i.test(slot.fits_type)
  );
}

function itemMatchesToolbeltSlot(
  item: ItemSummaryDto | undefined,
  slot: { id: string; fits_type: string },
): boolean {
  return Boolean(
    item &&
      item.is_toolbelt &&
      (item.toolbelt_slot === slot.id || item.toolbelt_slot === slot.fits_type),
  );
}

function isFallbackBait(item: ItemSummaryDto): boolean {
  return (
    !item.is_openable &&
    (item.bank_tags.some((t) => t.toLowerCase().includes("bait")) ||
      item.display_name.toLowerCase().includes("bait") ||
      (item.toolbelt_slot ?? "").toLowerCase().includes("bait"))
  );
}

function isTrap(item: ItemSummaryDto): boolean {
  if (item.is_hunting_trap !== undefined) {
    return Boolean(item.is_hunting_trap);
  }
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
  const [previousLoadout, setPreviousLoadout] = useState<{
    loadout: SkillLoadout;
    hadEnemyOverride: boolean;
  } | null>(null);

  const isMountedRef = useRef(true);
  const requestSeqRef = useRef(0);
  const autoEquippingRef = useRef(false);
  const autoEquipReleaseRef = useRef<ForegroundReleaseFn | null>(null);
  const profileRef = useRef(profile);
  profileRef.current = profile;
  const prevProfilePropRef = useRef(profile);
  const lastCommittedProfileRef = useRef(profile);

  const releaseAutoEquipSlot = useCallback(() => {
    const rel = autoEquipReleaseRef.current;
    if (rel) {
      autoEquipReleaseRef.current = null;
      rel();
    }
  }, []);

  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      const wasAutoEquipping = autoEquippingRef.current;
      isMountedRef.current = false;
      autoEquippingRef.current = false;
      requestSeqRef.current += 1;
      releaseAutoEquipSlot();
      if (wasAutoEquipping) {
        void cancelSim("auto_equip").catch(() => {});
      }
    };
  }, [releaseAutoEquipSlot]);

  const itemMap = useMemo(
    () => new Map(catalog.items.map((it) => [it.id, it])),
    [catalog.items],
  );
  const combatAreaMap = useMemo(
    () => new Map((catalog.combat_areas ?? []).map((a) => [a.id, a])),
    [catalog.combat_areas],
  );

  const isCombatContext =
    selectedSkillId === "MelvorBase:Combat" ||
    Boolean(catalog.skills.find((s) => s.id === selectedSkillId)?.is_combat);
  const loadoutSkillKey = isCombatContext ? "MelvorBase:Combat" : selectedSkillId;

  const resetAutoEquipState = useCallback(() => {
    const wasAutoEquipping = autoEquippingRef.current;
    requestSeqRef.current += 1;
    autoEquippingRef.current = false;
    setAutoEquipping(false);
    releaseAutoEquipSlot();
    setAutoEquipResult(null);
    setAutoEquipError(null);
    setPreviousLoadout(null);
    if (wasAutoEquipping) {
      void cancelSim("auto_equip").catch(() => {});
    }
  }, [releaseAutoEquipSlot]);

  // Cancel any in-flight Auto-Equip response whenever the active profile, skill, enemy, or target changes.
  useEffect(() => {
    resetAutoEquipState();
  }, [profile.id, loadoutSkillKey, enemyOverrideId, selectedTargetKey, resetAutoEquipState]);

  // Reset stale Auto-Equip Undo state whenever `profile` changes externally (e.g. same-ID .sav re-import).
  useEffect(() => {
    if (profile === prevProfilePropRef.current) return;
    prevProfilePropRef.current = profile;
    if (profile !== lastCommittedProfileRef.current) {
      lastCommittedProfileRef.current = profile;
      resetAutoEquipState();
    }
  }, [profile, resetAutoEquipState]);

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

  const emitProfileChange = (nextProfile: PlayerProfile) => {
    lastCommittedProfileRef.current = nextProfile;
    onChangeProfile(nextProfile);
  };

  const commitLoadout = (
    nextLoadout: SkillLoadout,
    options: { cancelPendingAutoEquip?: boolean; preserveAutoEquipBanner?: boolean } = {},
  ) => {
    if (options.cancelPendingAutoEquip !== false) {
      const wasAutoEquipping = autoEquippingRef.current;
      requestSeqRef.current += 1;
      autoEquippingRef.current = false;
      setAutoEquipping(false);
      releaseAutoEquipSlot();
      if (wasAutoEquipping) {
        void cancelSim("auto_equip").catch(() => {});
      }
    }
    if (!options.preserveAutoEquipBanner) {
      setAutoEquipResult(null);
      setAutoEquipError(null);
      setPreviousLoadout(null);
    }
    const latestProfile = profileRef.current;
    if (isCombatContext && enemyOverrideId) {
      emitProfileChange({
        ...latestProfile,
        slayer_preferences: {
          ...latestProfile.slayer_preferences,
          enemy_loadouts: {
            ...latestProfile.slayer_preferences.enemy_loadouts,
            [enemyOverrideId]: nextLoadout,
          },
        },
      });
      return;
    }

    emitProfileChange(
      syncLegacyEquippedMirrors(
        {
          ...latestProfile,
          skill_loadouts: {
            ...latestProfile.skill_loadouts,
            [loadoutSkillKey]: nextLoadout,
          },
        },
        latestProfile,
      ),
    );
  };

  const evaluateEnemyWithAreas = (enemy: CatalogIndexDto["enemies"][number]) => {
    const areas = (enemy.area_ids ?? [])
      .map((aid) => combatAreaMap.get(aid))
      .filter((a): a is NonNullable<typeof a> => Boolean(a));
    if (areas.length > 0) {
      let chosenArea = areas[0];
      let chosenEval = evaluateRequirementsLocal(
        [...areas[0].unlock_requirements, ...enemy.requirements],
        profile,
        catalog,
        activeLoadout,
      );
      if (!chosenEval.unlocked) {
        for (const candidate of areas.slice(1)) {
          const candEval = evaluateRequirementsLocal(
            [...candidate.unlock_requirements, ...enemy.requirements],
            profile,
            catalog,
            activeLoadout,
          );
          if (candEval.unlocked) {
            chosenArea = candidate;
            chosenEval = candEval;
            break;
          }
        }
      }
      return {
        evalRes: chosenEval,
        target: {
          Combat: { EnemyInArea: { enemy_id: enemy.id, area_id: chosenArea.id } },
        } as AutoEquipTarget,
      };
    }
    return {
      evalRes: evaluateRequirementsLocal(
        enemy.requirements,
        profile,
        catalog,
        activeLoadout,
      ),
      target: { Combat: { Enemy: enemy.id } } as AutoEquipTarget,
    };
  };

  // Build available Auto-Equip targets for the currently selected skill (respecting previewLocked).
  const targetOptions = useMemo<TargetOption[]>(() => {
    const out: TargetOption[] = [];
    if (isCombatContext) {
      for (const enemy of catalog.enemies) {
        const { evalRes, target } = evaluateEnemyWithAreas(enemy);
        if (!evalRes.unlocked && !previewLocked) continue;
        out.push({
          key: `enemy:${enemy.id}`,
          label: evalRes.unlocked ? `Enemy: ${enemy.display_name}` : `Enemy: ${enemy.display_name} [Locked]`,
          target,
          unlocked: evalRes.unlocked,
        });
      }
      for (const d of catalog.dungeons) {
        const evalRes = evaluateRequirementsLocal(
          d.unlock_requirements,
          profile,
          catalog,
          activeLoadout,
        );
        if (!evalRes.unlocked && !previewLocked) continue;
        out.push({
          key: `dungeon:${d.id}`,
          label: evalRes.unlocked ? `Dungeon: ${d.display_name}` : `Dungeon: ${d.display_name} [Locked]`,
          target: { Combat: { Dungeon: d.id } },
          unlocked: evalRes.unlocked,
        });
      }
      for (const m of catalog.slayer_masters) {
        const evalRes = evaluateRequirementsLocal(
          m.unlock_requirements,
          profile,
          catalog,
          activeLoadout,
        );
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
        const evalRes = evaluateRequirementsLocal(
          r.requirements,
          profile,
          catalog,
          activeLoadout,
        );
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
  }, [catalog, combatAreaMap, isCombatContext, loadoutSkillKey, profile, previewLocked, activeLoadout]);

  const effectiveTarget = useMemo<TargetOption | null>(() => {
    if (isCombatContext && enemyOverrideId) {
      const match = targetOptions.find((t) => t.key === `enemy:${enemyOverrideId}`);
      if (match) return match;
      const enemy = catalog.enemies.find((e) => e.id === enemyOverrideId);
      const evaluated = enemy
        ? evaluateEnemyWithAreas(enemy)
        : {
            evalRes: { unlocked: false, reasons: [] },
            target: { Combat: { Enemy: enemyOverrideId } } as AutoEquipTarget,
          };
      const displayName = enemy?.display_name ?? shortEntityId(enemyOverrideId);
      return {
        key: `enemy:${enemyOverrideId}`,
        label: evaluated.evalRes.unlocked
          ? `Enemy: ${displayName}`
          : `Enemy: ${displayName} [Locked]`,
        target: evaluated.target,
        unlocked: evaluated.evalRes.unlocked,
      };
    }
    return (
      targetOptions.find((t) => t.key === selectedTargetKey) ?? targetOptions[0] ?? null
    );
  }, [
    targetOptions,
    selectedTargetKey,
    isCombatContext,
    enemyOverrideId,
    catalog,
    combatAreaMap,
    profile,
    activeLoadout,
  ]);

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
      const evalRes = evaluateRequirementsLocal(
        slot.unlock_requirements,
        profile,
        catalog,
        activeLoadout,
      );
      return evalRes.unlocked || previewLocked;
    });
  }, [catalog, isCombatContext, loadoutSkillKey, profile, previewLocked, activeLoadout]);

  const activePotionToolbeltSlots = useMemo(
    () => skillToolbeltSlots.filter((slot) => isPotionToolbeltSlot(slot)),
    [skillToolbeltSlots],
  );

  const nonPotionToolbeltSlots = useMemo(
    () => skillToolbeltSlots.filter((slot) => !isPotionToolbeltSlot(slot)),
    [skillToolbeltSlots],
  );

  const ammoSlotId = useMemo(
    () =>
      catalog.equipment_slots.find(
        (s) => s.id === "MelvorBase:Ammo" || s.fits_type === "MelvorBase:Ammo",
      )?.id ?? "MelvorBase:Ammo",
    [catalog.equipment_slots],
  );

  const resolveValidStancesForWeapon = (weaponId: string | undefined): string[] | null => {
    if (weaponId) {
      const weapon = itemMap.get(weaponId);
      if (weapon?.weapon_type) {
        const wt = catalog.weapon_types.find((w) => w.id === weapon.weapon_type);
        if (wt && wt.stances.length > 0) return wt.stances;
      }
    }
    const meleeStances = catalog.attack_stances
      .filter((st) => st.combat_style === "MelvorBase:Melee" || st.combat_style === "Melee")
      .map((st) => st.id);
    return meleeStances.length > 0 ? meleeStances : null;
  };

  // Equip an item into an equipment slot while resolving 2-handed `occupies_slots` conflicts,
  // clearing incompatible attack stances, and keeping `equipment["MelvorBase:Ammo"]` <-> `loadout.ammo`
  // synchronized bidirectionally.
  const handleEquipmentChange = (slotId: string, itemId: string) => {
    const isAmmoSlot =
      slotId === ammoSlotId ||
      slotId === "MelvorBase:Ammo" ||
      catalog.equipment_slots.find((s) => s.id === slotId)?.fits_type === "MelvorBase:Ammo";
    const nextEquip = { ...activeLoadout.equipment };
    const nextExtra = { ...activeLoadout.extra_consumables };
    let nextAmmo = activeLoadout.ammo;
    if (!itemId) {
      const removedId = nextEquip[slotId];
      delete nextEquip[slotId];
      delete nextExtra[slotId];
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
          delete nextExtra[otherSlot];
        }
      }
      // Clear secondary slots occupied by the newly equipped item.
      const chosen = itemMap.get(itemId);
      if (chosen) {
        for (const occ of chosen.occupies_slots) {
          if (occ !== slotId) {
            delete nextEquip[occ];
            delete nextExtra[occ];
            if (occ === ammoSlotId || occ === "MelvorBase:Ammo") {
              nextAmmo = null;
            }
          }
        }
      }
      if (nextExtra[slotId] && nextExtra[slotId].item_id !== itemId) {
        delete nextExtra[slotId];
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
    let nextAttackStance = activeLoadout.attack_stance ?? null;
    if (
      nextAttackStance &&
      (slotId === "MelvorBase:Weapon" ||
        nextEquip["MelvorBase:Weapon"] !== activeLoadout.equipment["MelvorBase:Weapon"])
    ) {
      const validStances = resolveValidStancesForWeapon(nextEquip["MelvorBase:Weapon"]);
      if (validStances && !validStances.includes(nextAttackStance)) {
        nextAttackStance = null;
      }
    }
    commitLoadout({
      ...activeLoadout,
      equipment: nextEquip,
      extra_consumables: nextExtra,
      ammo: nextAmmo,
      attack_stance: nextAttackStance,
    });
  };

  const handleToolbeltChange = (slotId: string, itemId: string) => {
    const slotDef = catalog.toolbelt_slots.find((s) => s.id === slotId);
    const isPotSlot = slotDef ? isPotionToolbeltSlot(slotDef) : /potion/i.test(slotId);
    const nextTb = { ...activeLoadout.toolbelt };
    const nextExtra = { ...activeLoadout.extra_consumables };
    let nextPotion = activeLoadout.potion ?? null;
    if (!itemId) {
      const removedId = nextTb[slotId];
      delete nextTb[slotId];
      delete nextExtra[slotId];
      if (isPotSlot || (removedId && nextPotion?.item_id === removedId)) {
        nextPotion = null;
      }
    } else {
      // H5: Deduplicate sibling toolbelt slots holding the same item.
      for (const [otherSlotId, otherItemId] of Object.entries(nextTb)) {
        if (otherSlotId !== slotId && otherItemId === itemId) {
          delete nextTb[otherSlotId];
          delete nextExtra[otherSlotId];
        }
      }
      for (const [otherSlotId, otherCfg] of Object.entries(nextExtra)) {
        if (otherSlotId !== slotId && otherCfg.item_id === itemId) {
          delete nextExtra[otherSlotId];
        }
      }
      if (nextExtra[slotId] && nextExtra[slotId].item_id !== itemId) {
        delete nextExtra[slotId];
      }
      nextTb[slotId] = itemId;
      if (isPotSlot) {
        delete nextExtra[slotId];
        const samePotion = nextPotion?.item_id === itemId;
        nextPotion = {
          item_id: itemId,
          depletion_mode: nextPotion?.depletion_mode ?? "Deplete",
          quantity_override: samePotion ? (nextPotion?.quantity_override ?? null) : null,
          enabled: true,
        };
      }
    }
    commitLoadout({
      ...activeLoadout,
      toolbelt: nextTb,
      extra_consumables: nextExtra,
      potion: nextPotion,
    });
  };

  const updateConsumableSlot = (
    field: "food" | "potion" | "bait" | "trap" | "ammo",
    patch: Partial<ConsumableSlotConfig> | null,
  ) => {
    const clearPotionToolbelt = (tb: Record<string, string>, prevItemId?: string) => {
      for (const slot of activePotionToolbeltSlots) {
        delete tb[slot.id];
      }
      if (prevItemId) {
        for (const [sId, equipped] of Object.entries(tb)) {
          if (equipped === prevItemId) delete tb[sId];
        }
      }
    };

    if (patch === null) {
      if (field === "ammo") {
        const nextEquip = { ...activeLoadout.equipment };
        delete nextEquip[ammoSlotId];
        delete nextEquip["MelvorBase:Ammo"];
        commitLoadout({ ...activeLoadout, equipment: nextEquip, ammo: null });
        return;
      }
      if (field === "potion") {
        const nextTb = { ...activeLoadout.toolbelt };
        clearPotionToolbelt(nextTb, activeLoadout.potion?.item_id);
        commitLoadout({ ...activeLoadout, toolbelt: nextTb, potion: null });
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
        : field === "potion"
          ? (activePotionToolbeltSlots
              .map((s) => activeLoadout.toolbelt[s.id])
              .find((id): id is string => Boolean(id)) ?? "")
          : "");
    if (!itemId) {
      if (field === "ammo") {
        const nextEquip = { ...activeLoadout.equipment };
        delete nextEquip[ammoSlotId];
        delete nextEquip["MelvorBase:Ammo"];
        commitLoadout({ ...activeLoadout, equipment: nextEquip, ammo: null });
        return;
      }
      if (field === "potion") {
        const nextTb = { ...activeLoadout.toolbelt };
        clearPotionToolbelt(nextTb, existing?.item_id);
        commitLoadout({ ...activeLoadout, toolbelt: nextTb, potion: null });
        return;
      }
      commitLoadout({ ...activeLoadout, [field]: null });
      return;
    }
    const isSameItem = existing?.item_id === itemId;
    const nextSlot: ConsumableSlotConfig = {
      item_id: itemId,
      depletion_mode: patch.depletion_mode ?? existing?.depletion_mode ?? "Deplete",
      quantity_override:
        patch.quantity_override !== undefined
          ? patch.quantity_override
          : isSameItem
            ? (existing?.quantity_override ?? null)
            : null,
      enabled:
        patch.enabled !== undefined
          ? patch.enabled
          : isSameItem
            ? (existing?.enabled ?? true)
            : true,
    };
    if (field === "ammo") {
      const nextEquip = { ...activeLoadout.equipment };
      const nextExtra = { ...activeLoadout.extra_consumables };
      delete nextExtra[ammoSlotId];
      delete nextExtra["MelvorBase:Ammo"];
      if (nextSlot.enabled) {
        // H3: Evict weapons that occupy the ammo slot (Javelins, Boomerangs, 2H Throwing Hammers).
        for (const [otherSlot, otherItemId] of Object.entries(nextEquip)) {
          if (otherSlot === ammoSlotId || otherSlot === "MelvorBase:Ammo") continue;
          const other = itemMap.get(otherItemId);
          if (
            other?.occupies_slots.includes(ammoSlotId) ||
            other?.occupies_slots.includes("MelvorBase:Ammo")
          ) {
            delete nextEquip[otherSlot];
            delete nextExtra[otherSlot];
          }
        }
        nextEquip[ammoSlotId] = itemId;
      } else {
        delete nextEquip[ammoSlotId];
        delete nextEquip["MelvorBase:Ammo"];
      }
      let nextAttackStance = activeLoadout.attack_stance ?? null;
      if (
        nextAttackStance &&
        nextEquip["MelvorBase:Weapon"] !== activeLoadout.equipment["MelvorBase:Weapon"]
      ) {
        const validStances = resolveValidStancesForWeapon(nextEquip["MelvorBase:Weapon"]);
        if (validStances && !validStances.includes(nextAttackStance)) {
          nextAttackStance = null;
        }
      }
      commitLoadout({
        ...activeLoadout,
        equipment: nextEquip,
        extra_consumables: nextExtra,
        ammo: nextSlot,
        attack_stance: nextAttackStance,
      });
      return;
    }
    if (field === "potion") {
      const nextTb = { ...activeLoadout.toolbelt };
      const nextExtra = { ...activeLoadout.extra_consumables };
      clearPotionToolbelt(nextTb, existing?.item_id);
      for (const slot of activePotionToolbeltSlots) {
        delete nextExtra[slot.id];
      }
      if (nextSlot.enabled) {
        const itemDef = itemMap.get(itemId);
        const matchingSlot =
          activePotionToolbeltSlots.find((s) => itemMatchesToolbeltSlot(itemDef, s)) ??
          activePotionToolbeltSlots[0];
        if (matchingSlot) {
          for (const [otherSlotId, otherItemId] of Object.entries(nextTb)) {
            if (otherSlotId !== matchingSlot.id && otherItemId === itemId) {
              delete nextTb[otherSlotId];
              delete nextExtra[otherSlotId];
            }
          }
          nextTb[matchingSlot.id] = itemId;
          delete nextExtra[matchingSlot.id];
        }
      }
      commitLoadout({
        ...activeLoadout,
        toolbelt: nextTb,
        extra_consumables: nextExtra,
        potion: nextSlot,
      });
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
    const release = acquireForegroundSim();
    const prevRelease = autoEquipReleaseRef.current;
    autoEquipReleaseRef.current = release;
    prevRelease?.();
    autoEquippingRef.current = true;
    setAutoEquipping(true);
    setAutoEquipError(null);
    const snapshotBefore = activeLoadout;
    const startedProfile = profileRef.current;
    const hadEnemyOverrideBefore = Boolean(
      isCombatContext &&
        enemyOverrideId &&
        Object.prototype.hasOwnProperty.call(
          startedProfile.slayer_preferences.enemy_loadouts,
          enemyOverrideId,
        ),
    );
    let reqProfile = startedProfile;
    if (isCombatContext && !enemyOverrideId && "Combat" in effectiveTarget.target) {
      const combatTarget = effectiveTarget.target.Combat;
      const targetEnemyId =
        "Enemy" in combatTarget
          ? combatTarget.Enemy
          : "EnemyInArea" in combatTarget
            ? combatTarget.EnemyInArea.enemy_id
            : null;
      if (targetEnemyId && reqProfile.slayer_preferences.enemy_loadouts[targetEnemyId]) {
        const nextEnemyLoadouts = { ...reqProfile.slayer_preferences.enemy_loadouts };
        delete nextEnemyLoadouts[targetEnemyId];
        reqProfile = {
          ...reqProfile,
          slayer_preferences: {
            ...reqProfile.slayer_preferences,
            enemy_loadouts: nextEnemyLoadouts,
          },
        };
      }
    }
    try {
      const res = await runAutoEquip({
        profile: reqProfile,
        target: effectiveTarget.target,
        goal,
        include_consumables: includeConsumables,
      });
      if (!isMountedRef.current || seq !== requestSeqRef.current) return;
      if (profileRef.current !== startedProfile) {
        autoEquippingRef.current = false;
        setAutoEquipping(false);
        return;
      }
      autoEquippingRef.current = false;
      setAutoEquipping(false);
      setPreviousLoadout({
        loadout: snapshotBefore,
        hadEnemyOverride: hadEnemyOverrideBefore,
      });
      setAutoEquipResult(res);
      commitLoadout(res.recommended_loadout, {
        cancelPendingAutoEquip: false,
        preserveAutoEquipBanner: true,
      });
    } catch (err) {
      if (!isMountedRef.current || seq !== requestSeqRef.current) return;
      autoEquippingRef.current = false;
      setAutoEquipping(false);
      if (profileRef.current !== startedProfile) return;
      const msg = err instanceof Error ? err.message : String(err);
      if (/cancelled/i.test(msg)) return;
      setAutoEquipError(msg);
    } finally {
      if (autoEquipReleaseRef.current === release) {
        autoEquipReleaseRef.current = null;
      }
      release();
    }
  };

  // Active Equipment & Toolbelt Set Bonuses computed live against equipped items.
  const activeSetBonuses = useMemo(() => {
    const equippedSet = new Set(Object.values(activeLoadout.equipment));
    const toolbeltSet = new Set(Object.values(activeLoadout.toolbelt));
    if (activeLoadout.potion?.enabled && activeLoadout.potion.item_id) {
      toolbeltSet.add(activeLoadout.potion.item_id);
    }
    for (const cfg of Object.values(activeLoadout.extra_consumables)) {
      if (cfg.enabled && cfg.item_id) {
        toolbeltSet.add(cfg.item_id);
      }
    }
    return catalog.equipment_set_bonuses
      .map((sb) => {
        const eqCount = sb.items.filter((id) => equippedSet.has(id)).length;
        const tbCount = sb.items.filter((id) => toolbeltSet.has(id)).length;
        const count = Math.max(eqCount, tbCount);
        const maxTier = Math.max(...sb.tier_counts, 0);
        const activeTier = Math.max(0, ...sb.tier_counts.filter((t) => count >= t));
        return { sb, count, maxTier, activeTier };
      })
      .filter((entry) => entry.count > 0);
  }, [
    catalog.equipment_set_bonuses,
    activeLoadout.equipment,
    activeLoadout.toolbelt,
    activeLoadout.potion,
    activeLoadout.extra_consumables,
  ]);

  const huntingPreferredBaitSet = useMemo(() => {
    const set = new Set<string>();
    for (const animal of catalog.hunting_animals) {
      if (animal.preferred_bait) set.add(animal.preferred_bait);
    }
    return set;
  }, [catalog.hunting_animals]);

  const consumableLists = useMemo(() => {
    const potionSlotKeys = new Set<string>();
    for (const slot of activePotionToolbeltSlots) {
      potionSlotKeys.add(slot.id);
      potionSlotKeys.add(slot.fits_type);
    }
    const currentPotionId =
      activeLoadout.potion?.item_id ??
      activePotionToolbeltSlots
        .map((s) => activeLoadout.toolbelt[s.id])
        .find((id): id is string => Boolean(id)) ??
      "";
    const currentAmmoId =
      activeLoadout.ammo?.item_id ??
      activeLoadout.equipment[ammoSlotId] ??
      activeLoadout.equipment["MelvorBase:Ammo"] ??
      "";

    const potion = catalog.items
      .filter((it) => {
        if (!it.is_toolbelt || !it.toolbelt_slot) return false;
        if (!potionSlotKeys.has(it.toolbelt_slot)) return false;
        const req = evaluateRequirementsLocal(
          it.toolbelt_requirements,
          profile,
          catalog,
          activeLoadout,
        );
        return req.unlocked || previewLocked || it.id === currentPotionId;
      })
      .map((it) => ({
        item: it,
        unlocked: evaluateRequirementsLocal(
          it.toolbelt_requirements,
          profile,
          catalog,
          activeLoadout,
        ).unlocked,
      }));

    const bait = catalog.items
      .filter((it) => {
        if (it.is_openable) return false;
        if (loadoutSkillKey === "MelvorBase:Fishing") {
          if (it.is_fishing_bait !== undefined) return Boolean(it.is_fishing_bait);
          return isFallbackBait(it);
        }
        if (loadoutSkillKey === "MelvorBase:Hunting") {
          if (huntingPreferredBaitSet.has(it.id)) return true;
          if (huntingPreferredBaitSet.size === 0 && it.is_fishing_bait === undefined) {
            return isFallbackBait(it);
          }
          return false;
        }
        const fishingBait =
          it.is_fishing_bait !== undefined ? Boolean(it.is_fishing_bait) : isFallbackBait(it);
        return fishingBait || huntingPreferredBaitSet.has(it.id);
      })
      .map((item) => ({ item, unlocked: true }));

    const ammo = catalog.items
      .filter((it) => isAmmo(it))
      .map((item) => ({
        item,
        unlocked: evaluateRequirementsLocal(
          item.equipment_requirements,
          profile,
          catalog,
          activeLoadout,
        ).unlocked,
      }))
      .filter((entry) => entry.unlocked || previewLocked || entry.item.id === currentAmmoId);

    return {
      food: catalog.items.filter((i) => i.is_food).map((item) => ({ item, unlocked: true })),
      potion,
      bait,
      trap: catalog.items.filter((i) => isTrap(i)).map((item) => ({ item, unlocked: true })),
      ammo,
    };
  }, [
    catalog,
    profile,
    previewLocked,
    activeLoadout,
    activePotionToolbeltSlots,
    ammoSlotId,
    loadoutSkillKey,
    huntingPreferredBaitSet,
  ]);

  const extraConsumableCandidates = useMemo(() => {
    const usedItemIds = new Set(
      Object.values(activeLoadout.extra_consumables).map((c) => c.item_id),
    );
    return catalog.items
      .filter((it) => {
        if (!(it.is_consumable || it.can_equip_quantity)) return false;
        if (!it.is_toolbelt || !it.toolbelt_slot) return false;
        if (usedItemIds.has(it.id)) return false;
        const matchesActiveSlot = nonPotionToolbeltSlots.some((s) =>
          itemMatchesToolbeltSlot(it, s),
        );
        if (!matchesActiveSlot) return false;
        const req = evaluateRequirementsLocal(
          it.toolbelt_requirements,
          profile,
          catalog,
          activeLoadout,
        );
        return req.unlocked || previewLocked;
      })
      .map((item) => ({
        item,
        unlocked: evaluateRequirementsLocal(
          item.toolbelt_requirements,
          profile,
          catalog,
          activeLoadout,
        ).unlocked,
      }));
  }, [catalog, profile, previewLocked, nonPotionToolbeltSlots, activeLoadout]);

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
                    {catalog.enemies
                      .map((en) => ({
                        en,
                        unlocked: evaluateEnemyWithAreas(en).evalRes.unlocked,
                      }))
                      .filter(
                        ({ en, unlocked }) =>
                          unlocked || previewLocked || en.id === enemyOverrideId,
                      )
                      .map(({ en, unlocked }) => (
                        <option key={en.id} value={en.id}>
                          {en.display_name}
                          {profile.slayer_preferences.enemy_loadouts[en.id] ? " (Custom)" : ""}
                          {unlocked ? "" : " [Locked]"}
                        </option>
                      ))}
                  </select>
                  {enemyOverrideId &&
                    profile.slayer_preferences.enemy_loadouts[enemyOverrideId] && (
                      <button
                        type="button"
                        onClick={() => {
                          resetAutoEquipState();
                          const latestProfile = profileRef.current;
                          const next = { ...latestProfile.slayer_preferences.enemy_loadouts };
                          delete next[enemyOverrideId];
                          emitProfileChange({
                            ...latestProfile,
                            slayer_preferences: {
                              ...latestProfile.slayer_preferences,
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
              {isCombatContext && enemyOverrideId && (
                <span className="ml-1 text-[10px] text-amber-300">(Per-Enemy Override)</span>
              )}
            </label>
            <select
              id="auto-equip-target"
              aria-label="Auto-equip target"
              disabled={isCombatContext && Boolean(enemyOverrideId)}
              title={
                isCombatContext && enemyOverrideId
                  ? "Locked to the selected Per-Enemy Combat Override"
                  : undefined
              }
              value={effectiveTarget?.key ?? ""}
              onChange={(e) => setSelectedTargetKey(e.target.value)}
              className="mt-1 max-w-xs rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 disabled:cursor-not-allowed disabled:opacity-70"
            >
              {!effectiveTarget && targetOptions.length === 0 ? (
                <option value="">No unlocked targets</option>
              ) : (
                <>
                  {effectiveTarget &&
                    !targetOptions.some((opt) => opt.key === effectiveTarget.key) && (
                      <option value={effectiveTarget.key}>{effectiveTarget.label}</option>
                    )}
                  {targetOptions.map((opt) => (
                    <option key={opt.key} value={opt.key}>
                      {opt.label}
                    </option>
                  ))}
                </>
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
                    if (isCombatContext && enemyOverrideId && !previousLoadout.hadEnemyOverride) {
                      const latestProfile = profileRef.current;
                      const nextEnemyLoadouts = {
                        ...latestProfile.slayer_preferences.enemy_loadouts,
                      };
                      delete nextEnemyLoadouts[enemyOverrideId];
                      emitProfileChange({
                        ...latestProfile,
                        slayer_preferences: {
                          ...latestProfile.slayer_preferences,
                          enemy_loadouts: nextEnemyLoadouts,
                        },
                      });
                      setPreviousLoadout(null);
                      setAutoEquipResult(null);
                      return;
                    }
                    commitLoadout(previousLoadout.loadout);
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
              const slotReq = evaluateRequirementsLocal(
                slot.unlock_requirements,
                profile,
                catalog,
                activeLoadout,
              );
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
                  const req = evaluateRequirementsLocal(
                    it.equipment_requirements,
                    profile,
                    catalog,
                    activeLoadout,
                  );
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
                  <ItemStats item={equippedItem} />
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
                  const isPotSlot = isPotionToolbeltSlot(slot);
                  const equippedId =
                    activeLoadout.toolbelt[slot.id] ??
                    (isPotSlot &&
                    activeLoadout.potion?.enabled &&
                    itemMatchesToolbeltSlot(itemMap.get(activeLoadout.potion.item_id), slot)
                      ? activeLoadout.potion.item_id
                      : "");
                  const equippedItem = equippedId ? itemMap.get(equippedId) : undefined;
                  const candidates = catalog.items
                    .filter((it) => itemMatchesToolbeltSlot(it, slot))
                    .map((it) => {
                      const req = evaluateRequirementsLocal(
                        it.toolbelt_requirements,
                        profile,
                        catalog,
                        activeLoadout,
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
                      <ItemStats item={equippedItem} />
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
                      .map((sp) => ({
                        sp,
                        unlocked: evaluateRequirementsLocal(
                          sp.unlock_requirements,
                          profile,
                          catalog,
                          activeLoadout,
                        ).unlocked,
                      }))
                      .filter(
                        ({ sp, unlocked }) =>
                          previewLocked || sp.id === activeLoadout.magic_spell || unlocked,
                      )
                      .map(({ sp, unlocked }) => (
                        <option key={sp.id} value={sp.id}>
                          {sp.display_name} ({sp.element})
                          {unlocked ? "" : " [Locked]"}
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
                      .map((im) => ({
                        im,
                        unlocked: evaluateRequirementsLocal(
                          im.unlock_requirements,
                          profile,
                          catalog,
                          activeLoadout,
                        ).unlocked,
                      }))
                      .filter(
                        ({ im, unlocked }) =>
                          previewLocked || im.id === activeLoadout.magic_imbuement || unlocked,
                      )
                      .map(({ im, unlocked }) => (
                        <option key={im.id} value={im.id}>
                          {im.display_name} ({im.element})
                          {unlocked ? "" : " [Locked]"}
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
                        activeLoadout,
                      );
                      if (!psReq.unlocked && !previewLocked) return null;
                      const chosenPrayer = activeLoadout.prayers[ps.id] ?? "";
                      const prayersForSlot = catalog.prayers
                        .filter((p) => p.fits_in_slot === ps.fits_type || p.fits_in_slot === ps.id)
                        .map((p) => ({
                          p,
                          unlocked: evaluateRequirementsLocal(
                            p.unlock_requirements,
                            profile,
                            catalog,
                            activeLoadout,
                          ).unlocked,
                        }))
                        .filter(
                          ({ p, unlocked }) => previewLocked || p.id === chosenPrayer || unlocked,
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
                            {prayersForSlot.map(({ p, unlocked }) => (
                              <option key={p.id} value={p.id}>
                                {p.display_name}
                                {unlocked ? "" : " [Locked]"}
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
            const equippedFallbackId =
              field === "ammo"
                ? (activeLoadout.equipment[ammoSlotId] ??
                  activeLoadout.equipment["MelvorBase:Ammo"] ??
                  "")
                : field === "potion"
                  ? (activePotionToolbeltSlots
                      .map((s) => activeLoadout.toolbelt[s.id])
                      .find((id): id is string => Boolean(id)) ?? "")
                  : "";
            const cfg: ConsumableSlotConfig | null | undefined =
              rawCfg ??
              (equippedFallbackId
                ? {
                    item_id: equippedFallbackId,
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
                  {options.map(({ item: it, unlocked }) => {
                    const qty = getEffectiveConsumableQty(profile.owned_pool, it.id);
                    return (
                      <option key={it.id} value={it.id}>
                        {it.display_name}
                        {field === "food" && foodStats(it) ? ` · ${foodStats(it)}` : ""}
                        {qty > 0 ? ` (${formatCompact(qty)})` : ""}
                        {unlocked ? "" : " [Locked]"}
                      </option>
                    );
                  })}
                </select>

                {cfg && field === "food" && (
                  <div>
                    <ItemStats item={itemMap.get(cfg.item_id)} />
                    {itemMap.get(cfg.item_id)?.food_modifiers?.length ? (
                      <p className="mt-1 text-[11px] text-slate-400">
                        Bonuses apply in the listed skill while selected and in stock.
                      </p>
                    ) : null}
                  </div>
                )}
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
                        max={MAX_CONSUMABLE_QTY_OVERRIDE}
                        placeholder="Pool"
                        value={cfg.quantity_override ?? ""}
                        onChange={(e) => {
                          const raw = e.target.value.trim();
                          if (raw === "") {
                            updateConsumableSlot(field, { quantity_override: null });
                          } else {
                            const num = Number(raw);
                            if (Number.isFinite(num) && num >= 0) {
                              const parsed = Math.trunc(num);
                              updateConsumableSlot(field, {
                                quantity_override: Math.min(MAX_CONSUMABLE_QTY_OVERRIDE, parsed),
                              });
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
                  const chosenItem = itemMap.get(itemId);
                  const matchingSlots = nonPotionToolbeltSlots.filter((s) =>
                    itemMatchesToolbeltSlot(chosenItem, s),
                  );
                  const chosenSlot =
                    matchingSlots.find(
                      (s) => !activeLoadout.extra_consumables[s.id] && !activeLoadout.toolbelt[s.id],
                    ) ??
                    matchingSlots.find((s) => !activeLoadout.extra_consumables[s.id]) ??
                    matchingSlots[0];
                  if (!chosenSlot) return;
                  const nextTb = { ...activeLoadout.toolbelt };
                  const nextExtra = { ...activeLoadout.extra_consumables };
                  for (const [otherSlotId, otherItemId] of Object.entries(nextTb)) {
                    if (otherSlotId !== chosenSlot.id && otherItemId === itemId) {
                      delete nextTb[otherSlotId];
                    }
                  }
                  for (const [otherSlotId, otherCfg] of Object.entries(nextExtra)) {
                    if (otherSlotId !== chosenSlot.id && otherCfg.item_id === itemId) {
                      delete nextExtra[otherSlotId];
                    }
                  }
                  nextTb[chosenSlot.id] = itemId;
                  nextExtra[chosenSlot.id] = {
                    item_id: itemId,
                    depletion_mode: "Deplete",
                    quantity_override: null,
                    enabled: true,
                  };
                  commitLoadout({
                    ...activeLoadout,
                    toolbelt: nextTb,
                    extra_consumables: nextExtra,
                  });
                }}
                className="rounded border border-slate-700 bg-slate-950 px-2 py-1 text-[11px] text-slate-200"
              >
                <option value="">+ Add extra consumable…</option>
                {extraConsumableCandidates.map(({ item: it, unlocked }) => (
                  <option key={it.id} value={it.id}>
                    {it.display_name}
                    {unlocked ? "" : " [Locked]"}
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
                const slotDef = catalog.toolbelt_slots.find((s) => s.id === slotKey);
                const slotLabel = slotDef?.display_name ?? shortEntityId(slotKey);
                const updateExtra = (patch: Partial<ConsumableSlotConfig>) =>
                  commitLoadout({
                    ...activeLoadout,
                    extra_consumables: {
                      ...activeLoadout.extra_consumables,
                      [slotKey]: { ...cfg, ...patch },
                    },
                  });
                return (
                  <div
                    key={slotKey}
                    className="space-y-2 rounded border border-slate-800 bg-slate-950/60 px-3 py-2 text-xs"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <GameIcon iconUrl={it?.icon_url} label={label} size={18} decorative />
                        <div>
                          <span className="font-medium text-slate-200">{label}</span>
                          <span className="ml-1.5 rounded bg-slate-800 px-1.5 py-0.5 text-[10px] text-slate-400">
                            {slotLabel}
                          </span>
                        </div>
                      </div>
                      <button
                        type="button"
                        aria-label={`Remove ${label}`}
                        onClick={() => {
                          const nextExtra = { ...activeLoadout.extra_consumables };
                          delete nextExtra[slotKey];
                          const nextTb = { ...activeLoadout.toolbelt };
                          if (nextTb[slotKey] === cfg.item_id) {
                            delete nextTb[slotKey];
                          }
                          const nextEquip = { ...activeLoadout.equipment };
                          if (nextEquip[slotKey] === cfg.item_id) {
                            delete nextEquip[slotKey];
                          }
                          commitLoadout({
                            ...activeLoadout,
                            equipment: nextEquip,
                            toolbelt: nextTb,
                            extra_consumables: nextExtra,
                          });
                        }}
                        className="rounded border border-slate-700 bg-slate-900 px-2 py-0.5 text-[11px] text-rose-300 hover:bg-rose-500/15"
                      >
                        Remove
                      </button>
                    </div>
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <select
                        aria-label={`${label} depletion mode`}
                        value={cfg.depletion_mode}
                        onChange={(e) =>
                          updateExtra({ depletion_mode: e.target.value as DepletionMode })
                        }
                        className="rounded border border-slate-700 bg-slate-900 px-1.5 py-0.5 text-[11px] text-slate-200"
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
                          aria-label={`Enable ${label}`}
                          checked={cfg.enabled}
                          onChange={(e) => updateExtra({ enabled: e.target.checked })}
                        />
                        <span>Enabled</span>
                      </label>
                      <div className="flex items-center gap-1.5">
                        <label
                          htmlFor={`extra-consumable-override-${slotKey}`}
                          className="text-[10px] text-slate-400"
                        >
                          Qty
                        </label>
                        <input
                          id={`extra-consumable-override-${slotKey}`}
                          aria-label={`${label} quantity override`}
                          type="number"
                          min={0}
                          max={MAX_CONSUMABLE_QTY_OVERRIDE}
                          placeholder="Pool"
                          value={cfg.quantity_override ?? ""}
                          onChange={(e) => {
                            const raw = e.target.value.trim();
                            if (raw === "") {
                              updateExtra({ quantity_override: null });
                            } else {
                              const num = Number(raw);
                              if (Number.isFinite(num) && num >= 0) {
                                const parsed = Math.trunc(num);
                                updateExtra({
                                  quantity_override: Math.min(MAX_CONSUMABLE_QTY_OVERRIDE, parsed),
                                });
                              }
                            }
                          }}
                          className="w-20 rounded border border-slate-700 bg-slate-900 px-1.5 py-0.5 text-right text-[11px] text-slate-100 tabular-nums placeholder:text-slate-500"
                        />
                      </div>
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
