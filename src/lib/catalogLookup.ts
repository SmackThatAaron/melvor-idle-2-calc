import type {
  AgilityCourseSummaryDto,
  AstrologyConstellationSummaryDto,
  CatalogIndexDto,
  ChainTarget,
  CombatAreaSummaryDto,
  CurrencySummaryDto,
  DungeonSummaryDto,
  EnemySummaryDto,
  HuntingAnimalSummaryDto,
  ItemSummaryDto,
  RanchingAnimalSummaryDto,
  RecipeSummaryDto,
  SkillSummaryDto,
  SlayerMasterSummaryDto,
} from "./types";

type ArtisanRewardModeSummary = NonNullable<CatalogIndexDto["artisan_reward_modes"]>[number];

export function chainTargetKey(target: ChainTarget): string {
  if ("Item" in target) return `Item:${target.Item.item_id}`;
  if ("Currency" in target) return `Currency:${target.Currency.currency_id}`;
  if ("Combat" in target) {
    const ct = target.Combat;
    if ("Enemy" in ct) return `Combat:Enemy:${ct.Enemy}`;
    if ("EnemyInArea" in ct) {
      return `Combat:EnemyInArea:${ct.EnemyInArea.enemy_id}:${ct.EnemyInArea.area_id}`;
    }
    if ("Dungeon" in ct) return `Combat:Dungeon:${ct.Dungeon}`;
    return `Combat:SlayerMaster:${ct.SlayerMaster}`;
  }
  if ("SkillAction" in target) {
    const sa = target.SkillAction;
    if ("Woodcutting" in sa) return `SkillAction:Woodcutting:${sa.Woodcutting.recipe_id}`;
    if ("Mining" in sa) return `SkillAction:Mining:${sa.Mining.recipe_id}`;
    if ("Fishing" in sa) {
      return `SkillAction:Fishing:${sa.Fishing.recipe_id}:${sa.Fishing.priority_product_id ?? ""}`;
    }
    if ("Artisan" in sa) {
      return `SkillAction:Artisan:${sa.Artisan.skill_id}:${sa.Artisan.recipe_id}:${sa.Artisan.alternative_reward_mode_id ?? ""}`;
    }
    if ("Cooking" in sa) return `SkillAction:Cooking:${sa.Cooking.recipe_id}`;
    if ("Herblore" in sa) return `SkillAction:Herblore:${sa.Herblore.recipe_id}`;
    if ("Firemaking" in sa) return `SkillAction:Firemaking:${sa.Firemaking.recipe_id}`;
    if ("Hunting" in sa) return `SkillAction:Hunting:${sa.Hunting.animal_id}`;
    if ("Agility" in sa) return `SkillAction:Agility:${sa.Agility.course_id}:${sa.Agility.path_id}`;
    if ("Thieving" in sa) return `SkillAction:Thieving:${sa.Thieving.recipe_id}`;
    return `SkillAction:Astrology:${sa.Astrology.constellation_id}`;
  }
  const pa = target.Passive;
  if ("Farming" in pa) return `Passive:Farming:${pa.Farming.recipe_id}`;
  if ("GrainMill" in pa) return `Passive:GrainMill:${pa.GrainMill.recipe_id}`;
  return `Passive:Ranching:${pa.Ranching.animal_id}:${pa.Ranching.target_item_id ?? ""}`;
}

export function baseActivityKey(target: ChainTarget): string | null {
  if ("SkillAction" in target) {
    const sa = target.SkillAction;
    if ("Woodcutting" in sa) return `sa:Woodcutting:${sa.Woodcutting.recipe_id}`;
    if ("Mining" in sa) return `sa:Mining:${sa.Mining.recipe_id}`;
    if ("Fishing" in sa) return `sa:Fishing:${sa.Fishing.recipe_id}`;
    if ("Artisan" in sa) return `sa:Artisan:${sa.Artisan.skill_id}:${sa.Artisan.recipe_id}`;
    if ("Cooking" in sa) return `sa:Cooking:${sa.Cooking.recipe_id}`;
    if ("Herblore" in sa) return `sa:Herblore:${sa.Herblore.recipe_id}`;
    if ("Firemaking" in sa) return `sa:Firemaking:${sa.Firemaking.recipe_id}`;
    if ("Hunting" in sa) return `sa:Hunting:${sa.Hunting.animal_id}`;
    if ("Agility" in sa) return `sa:Agility:${sa.Agility.course_id}:${sa.Agility.path_id}`;
    if ("Thieving" in sa) return `sa:Thieving:${sa.Thieving.recipe_id}`;
    return `sa:Astrology:${sa.Astrology.constellation_id}`;
  }
  if ("Passive" in target) {
    const pa = target.Passive;
    if ("Farming" in pa) return `pa:Farming:${pa.Farming.recipe_id}`;
    if ("GrainMill" in pa) return `pa:GrainMill:${pa.GrainMill.recipe_id}`;
    return `pa:Ranching:${pa.Ranching.animal_id}`;
  }
  return null;
}

export interface CatalogLookup {
  itemsById: Map<string, ItemSummaryDto>;
  skillsById: Map<string, SkillSummaryDto>;
  enemiesById: Map<string, EnemySummaryDto>;
  dungeonsById: Map<string, DungeonSummaryDto>;
  slayerMastersById: Map<string, SlayerMasterSummaryDto>;
  currenciesById: Map<string, CurrencySummaryDto>;
  combatAreasById: Map<string, CombatAreaSummaryDto>;
  ranchingAnimalsById: Map<string, RanchingAnimalSummaryDto>;
  huntingAnimalsById: Map<string, HuntingAnimalSummaryDto>;
  agilityCoursesById: Map<string, AgilityCourseSummaryDto>;
  astrologyConstellationsById: Map<string, AstrologyConstellationSummaryDto>;
  recipesById: Map<string, RecipeSummaryDto>;
  artisanRecipesBySkillAndId: Map<string, RecipeSummaryDto>;
  recipesByExactTargetKey: Map<string, RecipeSummaryDto>;
  recipesByBaseActivityKey: Map<string, RecipeSummaryDto>;
  artisanRewardModesBySkill: Map<string, ArtisanRewardModeSummary[]>;
}

const CATALOG_ARRAY_KEYS = [
  "items",
  "skills",
  "enemies",
  "dungeons",
  "slayer_masters",
  "currencies",
  "combat_areas",
  "ranching_animals",
  "hunting_animals",
  "agility_courses",
  "astrology_constellations",
  "recipes",
  "artisan_reward_modes",
] as const;

interface CachedLookupEntry {
  refs: Array<readonly unknown[] | undefined>;
  lengths: number[];
  lookup: CatalogLookup;
}

function catalogMatchesSnapshot(catalog: CatalogIndexDto, cached: CachedLookupEntry): boolean {
  for (let i = 0; i < CATALOG_ARRAY_KEYS.length; i += 1) {
    const arr = catalog[CATALOG_ARRAY_KEYS[i]];
    if (arr !== cached.refs[i] || (arr?.length ?? 0) !== cached.lengths[i]) {
      return false;
    }
  }
  return true;
}

const lookupCache = new WeakMap<CatalogIndexDto, CachedLookupEntry>();

function buildCatalogLookup(catalog: CatalogIndexDto): CatalogLookup {
  const itemsById = new Map<string, ItemSummaryDto>();
  for (const item of catalog.items ?? []) {
    if (!itemsById.has(item.id)) itemsById.set(item.id, item);
  }

  const skillsById = new Map<string, SkillSummaryDto>();
  for (const skill of catalog.skills ?? []) {
    if (!skillsById.has(skill.id)) skillsById.set(skill.id, skill);
  }

  const enemiesById = new Map<string, EnemySummaryDto>();
  for (const enemy of catalog.enemies ?? []) {
    if (!enemiesById.has(enemy.id)) enemiesById.set(enemy.id, enemy);
  }

  const dungeonsById = new Map<string, DungeonSummaryDto>();
  for (const dungeon of catalog.dungeons ?? []) {
    if (!dungeonsById.has(dungeon.id)) dungeonsById.set(dungeon.id, dungeon);
  }

  const slayerMastersById = new Map<string, SlayerMasterSummaryDto>();
  for (const master of catalog.slayer_masters ?? []) {
    if (!slayerMastersById.has(master.id)) slayerMastersById.set(master.id, master);
  }

  const currenciesById = new Map<string, CurrencySummaryDto>();
  for (const cur of catalog.currencies ?? []) {
    if (!currenciesById.has(cur.id)) currenciesById.set(cur.id, cur);
  }

  const combatAreasById = new Map<string, CombatAreaSummaryDto>();
  for (const area of catalog.combat_areas ?? []) {
    if (!combatAreasById.has(area.id)) combatAreasById.set(area.id, area);
  }

  const ranchingAnimalsById = new Map<string, RanchingAnimalSummaryDto>();
  for (const animal of catalog.ranching_animals ?? []) {
    if (!ranchingAnimalsById.has(animal.id)) ranchingAnimalsById.set(animal.id, animal);
  }

  const huntingAnimalsById = new Map<string, HuntingAnimalSummaryDto>();
  for (const animal of catalog.hunting_animals ?? []) {
    if (!huntingAnimalsById.has(animal.id)) huntingAnimalsById.set(animal.id, animal);
  }

  const agilityCoursesById = new Map<string, AgilityCourseSummaryDto>();
  for (const course of catalog.agility_courses ?? []) {
    if (!agilityCoursesById.has(course.id)) agilityCoursesById.set(course.id, course);
  }

  const astrologyConstellationsById = new Map<string, AstrologyConstellationSummaryDto>();
  for (const constellation of catalog.astrology_constellations ?? []) {
    if (!astrologyConstellationsById.has(constellation.id)) {
      astrologyConstellationsById.set(constellation.id, constellation);
    }
  }

  const recipesById = new Map<string, RecipeSummaryDto>();
  const artisanRecipesBySkillAndId = new Map<string, RecipeSummaryDto>();
  const recipesByExactTargetKey = new Map<string, RecipeSummaryDto>();
  const recipesByBaseActivityKey = new Map<string, RecipeSummaryDto>();
  for (const recipe of catalog.recipes ?? []) {
    if (!recipesById.has(recipe.id)) {
      recipesById.set(recipe.id, recipe);
    }
    if (recipe.kind === "artisan") {
      const artisanKey = `${recipe.skill_id}::${recipe.id}`;
      if (!artisanRecipesBySkillAndId.has(artisanKey)) {
        artisanRecipesBySkillAndId.set(artisanKey, recipe);
      }
    }
    const exactKey = chainTargetKey(recipe.target);
    if (!recipesByExactTargetKey.has(exactKey)) {
      recipesByExactTargetKey.set(exactKey, recipe);
    }
    const baseKey = baseActivityKey(recipe.target);
    if (baseKey && !recipesByBaseActivityKey.has(baseKey)) {
      recipesByBaseActivityKey.set(baseKey, recipe);
    }
  }

  const artisanRewardModesBySkill = new Map<string, ArtisanRewardModeSummary[]>();
  for (const mode of catalog.artisan_reward_modes ?? []) {
    let list = artisanRewardModesBySkill.get(mode.skill_id);
    if (!list) {
      list = [];
      artisanRewardModesBySkill.set(mode.skill_id, list);
    }
    list.push(mode);
  }

  return {
    itemsById,
    skillsById,
    enemiesById,
    dungeonsById,
    slayerMastersById,
    currenciesById,
    combatAreasById,
    ranchingAnimalsById,
    huntingAnimalsById,
    agilityCoursesById,
    astrologyConstellationsById,
    recipesById,
    artisanRecipesBySkillAndId,
    recipesByExactTargetKey,
    recipesByBaseActivityKey,
    artisanRewardModesBySkill,
  };
}

export function getCatalogLookup(catalog: CatalogIndexDto): CatalogLookup {
  const cached = lookupCache.get(catalog);
  if (cached && catalogMatchesSnapshot(catalog, cached)) {
    return cached.lookup;
  }
  const lookup = buildCatalogLookup(catalog);
  const refs: Array<readonly unknown[] | undefined> = new Array(CATALOG_ARRAY_KEYS.length);
  const lengths: number[] = new Array(CATALOG_ARRAY_KEYS.length);
  for (let i = 0; i < CATALOG_ARRAY_KEYS.length; i += 1) {
    const arr = catalog[CATALOG_ARRAY_KEYS[i]];
    refs[i] = arr;
    lengths[i] = arr?.length ?? 0;
  }
  lookupCache.set(catalog, { refs, lengths, lookup });
  return lookup;
}
