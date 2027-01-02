import type { PlayerProfile, SkillLoadout } from "../../lib/types";

const KNOWN_EQUIPMENT_SLOT_LOCALS = new Set([
  "Head",
  "Helmet",
  "HelmetSlot",
  "Torso",
  "Body",
  "Platebody",
  "Legs",
  "Platelegs",
  "Feet",
  "Boots",
  "Hands",
  "Gloves",
  "Back",
  "Cape",
  "Neck",
  "Amulet",
  "Ring",
  "Ring1",
  "Ring2",
  "RingSlot1",
  "RingSlot2",
  "Weapon",
  "WeaponSlot",
  "Offhand",
  "OffhandSlot",
  "Shield",
  "Ammo",
  "AmmoSlot",
  "Quiver",
  "Passive",
]);

function isToolbeltExtraSlot(loadout: SkillLoadout, slotId: string): boolean {
  if (Object.prototype.hasOwnProperty.call(loadout.equipment, slotId)) {
    return false;
  }
  if (Object.prototype.hasOwnProperty.call(loadout.toolbelt, slotId)) {
    return true;
  }
  const idx = slotId.lastIndexOf(":");
  const local = idx >= 0 ? slotId.slice(idx + 1) : slotId;
  return !KNOWN_EQUIPMENT_SLOT_LOCALS.has(local);
}

function hasAnySkillToolbelts(profile: PlayerProfile): boolean {
  return Object.values(profile.skill_loadouts).some(
    (loadout) =>
      Boolean(loadout) &&
      (Object.values(loadout.toolbelt ?? {}).some(Boolean) ||
        loadout.potion != null ||
        Object.keys(loadout.extra_consumables ?? {}).some((slotId) =>
          isToolbeltExtraSlot(loadout, slotId),
        )),
  );
}

/**
 * Rebuilds legacy `equipped_items` (from `skill_loadouts["MelvorBase:Combat"].equipment`)
 * and `equipped_toolbelt_items` (from all `skill_loadouts[*].toolbelt`) to match
 * `crates/mi2-data/src/profile.rs` mirror semantics.
 *
 * When neither `profile` nor `previousProfile` owns any per-skill toolbelt entries,
 * legacy `equipped_toolbelt_items` is preserved intact so non-toolbelt edits on legacy
 * profiles never wipe toolbelt unlocks.
 */
export function syncLegacyEquippedMirrors(
  profile: PlayerProfile,
  previousProfile?: PlayerProfile,
): PlayerProfile {
  const combatLoadout = profile.skill_loadouts["MelvorBase:Combat"];
  const equippedItems: Record<string, number> = combatLoadout
    ? {}
    : { ...profile.equipped_items };
  if (combatLoadout) {
    for (const itemId of Object.values(combatLoadout.equipment)) {
      if (!itemId) continue;
      equippedItems[itemId] = (equippedItems[itemId] ?? 0) + 1;
    }
  }

  const shouldRebuildToolbelt =
    hasAnySkillToolbelts(profile) ||
    (previousProfile != null && hasAnySkillToolbelts(previousProfile));

  const equippedToolbeltItems: Record<string, number> = shouldRebuildToolbelt
    ? {}
    : { ...profile.equipped_toolbelt_items };
  if (shouldRebuildToolbelt) {
    for (const loadout of Object.values(profile.skill_loadouts)) {
      if (!loadout?.toolbelt) continue;
      for (const itemId of Object.values(loadout.toolbelt)) {
        if (!itemId) continue;
        equippedToolbeltItems[itemId] = (equippedToolbeltItems[itemId] ?? 0) + 1;
      }
    }
  }

  return {
    ...profile,
    equipped_items: equippedItems,
    equipped_toolbelt_items: equippedToolbeltItems,
  };
}

function stripItemFromLoadout(loadout: SkillLoadout, itemId: string): SkillLoadout {
  let changed = false;

  const nextEquipment: Record<string, string> = {};
  for (const [slot, id] of Object.entries(loadout.equipment)) {
    if (id === itemId) {
      changed = true;
    } else {
      nextEquipment[slot] = id;
    }
  }

  const nextToolbelt: Record<string, string> = {};
  for (const [slot, id] of Object.entries(loadout.toolbelt)) {
    if (id === itemId) {
      changed = true;
    } else {
      nextToolbelt[slot] = id;
    }
  }

  const nextExtra: SkillLoadout["extra_consumables"] = {};
  for (const [slot, cfg] of Object.entries(loadout.extra_consumables)) {
    if (cfg.item_id === itemId) {
      changed = true;
    } else {
      nextExtra[slot] = cfg;
    }
  }

  const nextFood = loadout.food?.item_id === itemId ? ((changed = true), null) : loadout.food;
  const nextPotion =
    loadout.potion?.item_id === itemId ? ((changed = true), null) : loadout.potion;
  const nextBait = loadout.bait?.item_id === itemId ? ((changed = true), null) : loadout.bait;
  const nextTrap = loadout.trap?.item_id === itemId ? ((changed = true), null) : loadout.trap;
  const nextAmmo = loadout.ammo?.item_id === itemId ? ((changed = true), null) : loadout.ammo;

  if (!changed) return loadout;
  return {
    ...loadout,
    equipment: nextEquipment,
    toolbelt: nextToolbelt,
    food: nextFood,
    potion: nextPotion,
    bait: nextBait,
    trap: nextTrap,
    ammo: nextAmmo,
    extra_consumables: nextExtra,
  };
}

/**
 * Unequips `itemId` from legacy equipped mirrors, all `skill_loadouts`,
 * `slayer_preferences.enemy_loadouts`, and `hunting_animal_configs[*].selected_trap`
 * when an item is marked unowned.
 */
export function unequipRemovedOwnedItem(
  profile: PlayerProfile,
  itemId: string,
): Pick<
  PlayerProfile,
  | "equipped_items"
  | "equipped_toolbelt_items"
  | "skill_loadouts"
  | "slayer_preferences"
  | "hunting_animal_configs"
> {
  const nextEquippedItems = { ...profile.equipped_items };
  delete nextEquippedItems[itemId];

  const nextEquippedToolbeltItems = { ...profile.equipped_toolbelt_items };
  delete nextEquippedToolbeltItems[itemId];

  let skillLoadoutsChanged = false;
  const nextSkillLoadouts: Record<string, SkillLoadout> = {};
  for (const [skillId, loadout] of Object.entries(profile.skill_loadouts)) {
    const stripped = stripItemFromLoadout(loadout, itemId);
    if (stripped !== loadout) skillLoadoutsChanged = true;
    nextSkillLoadouts[skillId] = stripped;
  }

  let enemyLoadoutsChanged = false;
  const nextEnemyLoadouts: Record<string, SkillLoadout> = {};
  for (const [enemyId, loadout] of Object.entries(
    profile.slayer_preferences.enemy_loadouts,
  )) {
    const stripped = stripItemFromLoadout(loadout, itemId);
    if (stripped !== loadout) enemyLoadoutsChanged = true;
    nextEnemyLoadouts[enemyId] = stripped;
  }

  let huntingConfigsChanged = false;
  const nextHuntingConfigs: NonNullable<PlayerProfile["hunting_animal_configs"]> = {};
  if (profile.hunting_animal_configs) {
    for (const [animalId, cfg] of Object.entries(profile.hunting_animal_configs)) {
      if (cfg.selected_trap === itemId) {
        huntingConfigsChanged = true;
        nextHuntingConfigs[animalId] = { ...cfg, selected_trap: null };
      } else {
        nextHuntingConfigs[animalId] = cfg;
      }
    }
  }

  return {
    equipped_items: nextEquippedItems,
    equipped_toolbelt_items: nextEquippedToolbeltItems,
    skill_loadouts: skillLoadoutsChanged ? nextSkillLoadouts : profile.skill_loadouts,
    slayer_preferences: enemyLoadoutsChanged
      ? {
          ...profile.slayer_preferences,
          enemy_loadouts: nextEnemyLoadouts,
        }
      : profile.slayer_preferences,
    hunting_animal_configs: huntingConfigsChanged
      ? nextHuntingConfigs
      : profile.hunting_animal_configs,
  };
}
