import type { CatalogIndexDto, SourceKind } from "./types";

export type GameUiIconKey =
  | "guide"
  | "xp"
  | "time"
  | "mastery"
  | "quests"
  | "bank"
  | "completion"
  | "gp"
  | "crafting"
  | "combat"
  | "slayer"
  | "mining"
  | "smithing"
  | "thieving"
  | "farming"
  | "ranching"
  | "woodcutting"
  | "fishing"
  | "cooking"
  | "herblore"
  | "firemaking"
  | "agility"
  | "hunting"
  | "astrology";

const UI_ICON_PATHS: Record<GameUiIconKey, string[]> = {
  guide: ["res://Assets/Icons/GuideBook.png"],
  xp: ["res://Assets/Icons/XP_Icon_64.png"],
  time: ["res://Assets/Icons/TimeInterval_48.png"],
  mastery: ["res://Assets/Icons/Mastery_Icon.png", "res://Assets/Icons/Mastery_Icon_48.png"],
  quests: [
    "res://Assets/Icons/Quests.png",
    "res://Assets/Icons/Quest.png",
    "res://Assets/Icons/CompletionLog.png",
  ],
  bank: ["res://Assets/Icons/Bank.png", "res://Assets/Icons/Bank_64.png"],
  completion: ["res://Assets/Icons/CompletionLog.png", "res://Assets/Icons/Completion_64.png"],
  gp: ["res://Assets/Currencies/GoldPieces.svg"],
  crafting: ["res://Assets/Icons/Crafting.png"],
  combat: ["res://Assets/Icons/Combat.png", "res://Assets/Icons/Combat_64.png"],
  slayer: ["res://Assets/Icons/Slayer.png"],
  mining: ["res://Assets/Icons/Mining.png"],
  smithing: ["res://Assets/Icons/Smithing.png"],
  thieving: ["res://Assets/Icons/Thieving.png"],
  farming: ["res://Assets/Icons/Farming.png"],
  ranching: ["res://Assets/Icons/AnimalHusbandry.png"],
  woodcutting: ["res://Assets/Icons/Woodcutting.png"],
  fishing: ["res://Assets/Icons/Fishing.png"],
  cooking: ["res://Assets/Icons/Cooking.png"],
  herblore: ["res://Assets/Icons/Herblore.png"],
  firemaking: ["res://Assets/Icons/Firemaking.png"],
  agility: ["res://Assets/Icons/Agility.png"],
  hunting: ["res://Assets/Icons/Hunting.png"],
  astrology: ["res://Assets/Icons/Astrology.png"],
};

export function getGameUiIcon(
  catalog: CatalogIndexDto | null,
  key: GameUiIconKey,
): string | null {
  if (!catalog) return null;
  if (key === "gp") {
    const gpCurr = catalog.currencies.find(
      (c) => c.id === "MelvorBase:GP" || c.id === "MelvorBase:GoldPieces",
    );
    if (gpCurr?.icon_url) return gpCurr.icon_url;
  }
  const map = catalog.icon_urls;
  if (map) {
    for (const path of UI_ICON_PATHS[key]) {
      const hit = map[path];
      if (hit) return hit;
    }
  }
  // Fallback: match skill summary icon_url for skill keys
  const skillMatch = catalog.skills.find(
    (s) =>
      s.id.toLowerCase().endsWith(`:${key}`) ||
      s.display_name.toLowerCase() === key ||
      (key === "ranching" && s.id.toLowerCase().includes("ranch")),
  );
  return skillMatch?.icon_url ?? null;
}

export function getSkillIconUrl(
  catalog: CatalogIndexDto | null,
  skillId: string | null | undefined,
): string | null {
  if (!catalog || !skillId) return null;
  if (skillId === "MelvorBase:Combat") {
    return getGameUiIcon(catalog, "combat");
  }
  const sk = catalog.skills.find((s) => s.id === skillId);
  if (sk?.icon_url) return sk.icon_url;
  const short = skillId.replace(/^[^:]+:/, "").toLowerCase() as GameUiIconKey;
  if (short in UI_ICON_PATHS) {
    return getGameUiIcon(catalog, short);
  }
  return null;
}

export function getSourceIconUrl(
  catalog: CatalogIndexDto | null,
  sourceKind: SourceKind | null | undefined,
  skillId?: string | null,
): string | null {
  if (!catalog) return null;
  if (sourceKind === "UseBankStock") {
    return getGameUiIcon(catalog, "bank");
  }
  if (sourceKind && typeof sourceKind === "object") {
    if ("SellItem" in sourceKind) {
      return catalog.items.find((i) => i.id === sourceKind.SellItem.item_id)?.icon_url ?? null;
    }
    if ("ShopPurchase" in sourceKind) {
      return getGameUiIcon(catalog, "gp");
    }
    if ("CombatDrop" in sourceKind) {
      const enemy = catalog.enemies.find((e) => e.id === sourceKind.CombatDrop.enemy_id);
      return enemy?.icon_url ?? getGameUiIcon(catalog, "combat");
    }
    if ("DungeonReward" in sourceKind) {
      const dungeon = catalog.dungeons.find((d) => d.id === sourceKind.DungeonReward.dungeon_id);
      return dungeon?.icon_url ?? getGameUiIcon(catalog, "combat");
    }
    if ("CombatAreaReward" in sourceKind) {
      const area = catalog.combat_areas.find((a) => a.id === sourceKind.CombatAreaReward.area_id);
      return area?.icon_url ?? getGameUiIcon(catalog, "combat");
    }
    if ("SlayerMaster" in sourceKind) {
      const m = catalog.slayer_masters.find(
        (x) => x.id === sourceKind.SlayerMaster.master_id,
      );
      return m?.icon_url ?? getGameUiIcon(catalog, "slayer");
    }
    if ("Openable" in sourceKind) {
      const it = catalog.items.find((i) => i.id === sourceKind.Openable.container_item_id);
      return it?.icon_url ?? getGameUiIcon(catalog, "bank");
    }
    if ("AgilityReward" in sourceKind) {
      return getGameUiIcon(catalog, "agility");
    }
    if ("QuestReward" in sourceKind) {
      return getGameUiIcon(catalog, "quests");
    }
    if ("Gathering" in sourceKind) {
      return getSkillIconUrl(catalog, sourceKind.Gathering.skill_id);
    }
    if ("Recipe" in sourceKind) {
      return getSkillIconUrl(catalog, sourceKind.Recipe.skill_id);
    }
    if ("Passive" in sourceKind) {
      return getSkillIconUrl(catalog, sourceKind.Passive.skill_id);
    }
    if ("MasteryGuildReward" in sourceKind) {
      return getGameUiIcon(catalog, "mastery");
    }
    if ("RewardMode" in sourceKind) {
      return getSkillIconUrl(catalog, sourceKind.RewardMode.skill_id);
    }
    if ("BuryItem" in sourceKind) {
      const it = catalog.items.find((i) => i.id === sourceKind.BuryItem.item_id);
      return it?.icon_url ?? getSkillIconUrl(catalog, "MelvorBase:Prayer");
    }
  }
  return getSkillIconUrl(catalog, skillId);
}
