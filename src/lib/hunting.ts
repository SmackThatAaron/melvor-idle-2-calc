import { createEmptySkillLoadout } from "./types";
import type { CatalogIndexDto, ConsumableSlotConfig, PlayerProfile, SkillLoadout } from "./types";

function importedSlot(item?: string | null): ConsumableSlotConfig | null {
  return item ? { item_id: item, enabled: true, depletion_mode: "Deplete", quantity_override: null } : null;
}

function matchesSlot(actual?: ConsumableSlotConfig | null, saved?: ConsumableSlotConfig | null) {
  if (!actual || !saved) return !actual && !saved;
  return actual.enabled && actual.item_id === saved.item_id &&
    actual.depletion_mode === saved.depletion_mode && actual.quantity_override == null;
}

// Match skills::hunting::default_loadout. A user-edited skill kit takes
// precedence over the imported trap and bait on a different animal.
export function defaultHuntingLoadout(
  catalog: Pick<CatalogIndexDto, "hunting_animals">,
  profile: PlayerProfile,
  animalId: string,
): SkillLoadout {
  const kit = profile.skill_loadouts["MelvorBase:Hunting"] ?? createEmptySkillLoadout();
  const saved = (id?: string | null) => {
    const config = id && profile.hunting_animal_configs?.[id];
    const animal = config && catalog.hunting_animals.find(a => a.id === id);
    return config && animal ? {
      trap: importedSlot(config.selected_trap),
      bait: importedSlot(config.use_bait ? animal.preferred_bait : null),
      trapless_enabled: config.trapless_enabled,
    } : undefined;
  };
  const selected = saved(animalId);
  const imported = saved(profile.hunting_selected_animal);
  if (!selected || !matchesSlot(kit.trap, imported?.trap) ||
      !matchesSlot(kit.bait, imported?.bait) ||
      !!kit.trapless_enabled !== !!imported?.trapless_enabled) return kit;
  return { ...kit, ...selected };
}
