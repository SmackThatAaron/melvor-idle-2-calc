import {
  ChevronDown,
  Lock,
  Play,
  RefreshCw,
  Search,
  Sparkles,
  Target,
  X,
} from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import { shortEntityId } from "../../lib/format";
import {
  MAX_LIVE_SKILL_LEVEL,
  evaluateRequirementsLocal,
  type CalcMode,
  type CatalogIndexDto,
  type ChainTarget,
  type ObjectiveMetric,
  type PlayerProfile,
  type ProgressionMode,
  type Requirement,
} from "../../lib/types";
import { alternativeRewardId, isProductlessArtisanRecipe } from "./goalOutputSummary";

export type TargetCategory =
  | "all"
  | "item"
  | "recipe"
  | "enemy"
  | "dungeon"
  | "slayer"
  | "currency";

export interface TargetSearchEntry {
  key: string;
  target: ChainTarget;
  label: string;
  subtitle: string;
  iconUrl: string | null;
  category: Exclude<TargetCategory, "all">;
  skillId: string | null;
  requirements: Requirement[];
  searchHaystack: string;
  enemyId?: string;
  enemyAreaIds?: string[];
}

export interface TargetPickerProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  previewLocked: boolean;
  selectedTarget: ChainTarget | null;
  onSelectTarget: (target: ChainTarget) => void;
  mode: CalcMode;
  onChangeMode: (mode: CalcMode) => void;
  progressionMode: ProgressionMode;
  onChangeProgressionMode: (mode: ProgressionMode) => void;
  objective: ObjectiveMetric;
  onChangeObjective: (objective: ObjectiveMetric) => void;
  onRunNow: () => void;
  onFindBestForSkill?: (skillId: string) => void;
  isRunning: boolean;
}

const CATEGORY_TABS: Array<{ id: TargetCategory; label: string }> = [
  { id: "all", label: "All" },
  { id: "item", label: "Items" },
  { id: "recipe", label: "Recipes" },
  { id: "enemy", label: "Enemies" },
  { id: "dungeon", label: "Dungeons" },
  { id: "slayer", label: "Slayer" },
  { id: "currency", label: "Currencies" },
];

const OBJECTIVE_OPTIONS: Array<{ value: ObjectiveMetric; label: string }> = [
  { value: "TrueNetGpPerHr", label: "True Net GP/hr" },
  { value: "EffectiveTargetXpPerHr", label: "Effective Target XP/hr" },
  { value: "TotalXpPerHr", label: "Total Multi-Skill XP/hr" },
  { value: "FastestTime", label: "Fastest Time" },
  { value: "BestAfkSchedule", label: "Best AFK Schedule" },
];

type CalcModeKind =
  | "SteadyState"
  | "TargetQuantity"
  | "TargetLevel"
  | "TargetXp"
  | "TargetDuration"
  | "AfkSchedule"
  | "MaxFromStock";

const MODE_OPTIONS: Array<{ id: CalcModeKind; label: string }> = [
  { id: "SteadyState", label: "Steady-State" },
  { id: "TargetQuantity", label: "Target Qty" },
  { id: "TargetLevel", label: "Target Level" },
  { id: "TargetXp", label: "Target +XP" },
  { id: "TargetDuration", label: "Target Time" },
  { id: "AfkSchedule", label: "AFK Schedule" },
  { id: "MaxFromStock", label: "Max From Stock" },
];

export function isTier1DisabledEntity(
  id: string,
  label: string,
  category?: string | null,
): boolean {
  const combined = `${id} ${label} ${category ?? ""}`.toLowerCase();
  return (
    combined.includes("distillery") ||
    combined.includes("bonfire") ||
    combined.includes("miningglobalbonus") ||
    combined.includes("ringslot2") ||
    combined.includes("uniquecombatslot")
  );
}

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

export function artisanModesForRecipe(catalog: CatalogIndexDto, skillId: string, recipeId: string) {
  const recipe = catalog.recipes.find(
    (r) => r.kind === "artisan" && r.skill_id === skillId && r.id === recipeId,
  );
  if (!recipe || isTier1DisabledEntity(recipe.id, recipe.display_name, recipe.category)) return [];
  const category = recipe.category;
  return (catalog.artisan_reward_modes ?? []).filter((mode) => {
    if (mode.skill_id !== skillId) return false;
    if (category && mode.disallowed_categories.includes(category)) return false;
    return !mode.allowed_categories.length || (category != null && mode.allowed_categories.includes(category));
  });
}

function baseActivityKey(target: ChainTarget): string | null {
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

export function recipeForTarget(target: ChainTarget | null, catalog: CatalogIndexDto | null) {
  if (!catalog || !target) return undefined;
  const baseKey = baseActivityKey(target);
  if (!baseKey) return undefined;
  const exactKey = chainTargetKey(target);
  return catalog.recipes.find((r) => chainTargetKey(r.target) === exactKey)
    ?? catalog.recipes.find((r) => baseActivityKey(r.target) === baseKey);
}

function fallbackDescribeActivityTarget(
  target: ChainTarget,
  catalog: CatalogIndexDto | null,
): { label: string; subtitle: string; iconUrl: string | null } {
  if ("SkillAction" in target) {
    const sa = target.SkillAction;
    if ("Woodcutting" in sa) {
      return {
        label: shortEntityId(sa.Woodcutting.recipe_id),
        subtitle: "Woodcutting",
        iconUrl: resolveIconForEntity(catalog, sa.Woodcutting.recipe_id, "MelvorBase:Woodcutting"),
      };
    }
    if ("Mining" in sa) {
      return {
        label: shortEntityId(sa.Mining.recipe_id),
        subtitle: "Mining",
        iconUrl: resolveIconForEntity(catalog, sa.Mining.recipe_id, "MelvorBase:Mining"),
      };
    }
    if ("Fishing" in sa) {
      return {
        label: shortEntityId(sa.Fishing.recipe_id),
        subtitle: "Fishing",
        iconUrl: resolveIconForEntity(catalog, sa.Fishing.recipe_id, "MelvorBase:Fishing"),
      };
    }
    if ("Artisan" in sa) {
      const skillName =
        catalog?.skills.find((s) => s.id === sa.Artisan.skill_id)?.display_name ??
        shortEntityId(sa.Artisan.skill_id);
      return {
        label: shortEntityId(sa.Artisan.recipe_id),
        subtitle: skillName,
        iconUrl: resolveIconForEntity(catalog, sa.Artisan.recipe_id, sa.Artisan.skill_id),
      };
    }
    if ("Cooking" in sa) {
      return {
        label: shortEntityId(sa.Cooking.recipe_id),
        subtitle: "Cooking",
        iconUrl: resolveIconForEntity(catalog, sa.Cooking.recipe_id, "MelvorBase:Cooking"),
      };
    }
    if ("Herblore" in sa) {
      return {
        label: shortEntityId(sa.Herblore.recipe_id),
        subtitle: "Herblore",
        iconUrl: resolveIconForEntity(catalog, sa.Herblore.recipe_id, "MelvorBase:Herblore"),
      };
    }
    if ("Firemaking" in sa) {
      return {
        label: shortEntityId(sa.Firemaking.recipe_id),
        subtitle: "Firemaking",
        iconUrl: resolveIconForEntity(catalog, sa.Firemaking.recipe_id, "MelvorBase:Firemaking"),
      };
    }
    if ("Hunting" in sa) {
      const animal = catalog?.hunting_animals.find((a) => a.id === sa.Hunting.animal_id);
      return {
        label: animal?.display_name ?? shortEntityId(sa.Hunting.animal_id),
        subtitle: "Hunting",
        iconUrl:
          animal?.icon_url ??
          resolveIconForEntity(catalog, sa.Hunting.animal_id, "MelvorBase:Hunting"),
      };
    }
    if ("Agility" in sa) {
      const course = catalog?.agility_courses.find((c) => c.id === sa.Agility.course_id);
      const path = course?.paths.find((p) => p.id === sa.Agility.path_id);
      return {
        label: course
          ? path
            ? `${course.display_name} (${path.display_name})`
            : course.display_name
          : shortEntityId(sa.Agility.course_id),
        subtitle: "Agility",
        iconUrl:
          course?.icon_url ??
          resolveIconForEntity(catalog, sa.Agility.course_id, "MelvorBase:Agility"),
      };
    }
    if ("Thieving" in sa) {
      return {
        label: shortEntityId(sa.Thieving.recipe_id),
        subtitle: "Thieving",
        iconUrl: resolveIconForEntity(catalog, sa.Thieving.recipe_id, "MelvorBase:Thieving"),
      };
    }
    const constellation = catalog?.astrology_constellations.find(
      (c) => c.id === sa.Astrology.constellation_id,
    );
    return {
      label: constellation?.display_name ?? shortEntityId(sa.Astrology.constellation_id),
      subtitle: "Astrology",
      iconUrl:
        constellation?.icon_url ??
        resolveIconForEntity(catalog, sa.Astrology.constellation_id, "MelvorBase:Astrology"),
    };
  }
  if ("Passive" in target) {
    const pa = target.Passive;
    if ("Farming" in pa) {
      return {
        label: shortEntityId(pa.Farming.recipe_id),
        subtitle: "Farming",
        iconUrl: resolveIconForEntity(catalog, pa.Farming.recipe_id, "MelvorBase:Farming"),
      };
    }
    if ("GrainMill" in pa) {
      return {
        label: shortEntityId(pa.GrainMill.recipe_id),
        subtitle: "Grain Mill",
        iconUrl: resolveIconForEntity(catalog, pa.GrainMill.recipe_id, "MelvorBase:Farming"),
      };
    }
    const animal = catalog?.ranching_animals.find((a) => a.id === pa.Ranching.animal_id);
    return {
      label: animal?.display_name ?? shortEntityId(pa.Ranching.animal_id),
      subtitle: "Ranching",
      iconUrl:
        animal?.icon_url ??
        resolveIconForEntity(catalog, pa.Ranching.animal_id, "MelvorBase:Ranching"),
    };
  }
  return {
    label: "Activity",
    subtitle: "Activity",
    iconUrl: null,
  };
}

export function resolveIconForEntity(
  catalog: CatalogIndexDto | null,
  entityId: string | null | undefined,
  skillId?: string | null,
): string | null {
  if (!catalog) return null;
  if (entityId) {
    const direct = catalog.icon_urls[entityId];
    if (direct) return direct;
    const item = catalog.items.find((i) => i.id === entityId);
    if (item?.icon_url) return item.icon_url;
    const enemy = catalog.enemies.find((e) => e.id === entityId);
    if (enemy?.icon_url) return enemy.icon_url;
    const dungeon = catalog.dungeons.find((d) => d.id === entityId);
    if (dungeon?.icon_url) return dungeon.icon_url;
    const slayer = catalog.slayer_masters.find((m) => m.id === entityId);
    if (slayer?.icon_url) return slayer.icon_url;
    const currency = catalog.currencies.find((c) => c.id === entityId);
    if (currency?.icon_url) return currency.icon_url;
    const recipe = catalog.recipes.find((r) => r.id === entityId);
    if (recipe?.icon_url) return recipe.icon_url;
  }
  if (skillId) {
    const skill = catalog.skills.find((s) => s.id === skillId);
    if (skill?.icon_url) return skill.icon_url;
  }
  return null;
}

export function ranchingProduct(target: ChainTarget | null, catalog: CatalogIndexDto | null) {
  if (!target || !("Passive" in target) || !("Ranching" in target.Passive)) return null;
  const { animal_id, target_item_id } = target.Passive.Ranching;
  const animal = catalog?.ranching_animals.find((a) => a.id === animal_id);
  const id = target_item_id ?? animal?.products[0]?.item_id;
  if (!id) return null;
  const item = catalog?.items.find((i) => i.id === id);
  return {
    item,
    label: item?.display_name ?? shortEntityId(id),
    subtitle: `Ranching · ${animal?.display_name ?? shortEntityId(animal_id)}`,
    iconUrl: item?.icon_url ?? resolveIconForEntity(catalog, id, "MelvorBase:Ranching"),
  };
}

export function describeChainTarget(
  target: ChainTarget | null,
  catalog: CatalogIndexDto | null,
): { label: string; subtitle: string; iconUrl: string | null } {
  if (!target) {
    return { label: "Select a target…", subtitle: "", iconUrl: null };
  }
  if ("Item" in target) {
    const item = catalog?.items.find((i) => i.id === target.Item.item_id);
    return {
      label: item?.display_name ?? shortEntityId(target.Item.item_id),
      subtitle: "Item",
      iconUrl: item?.icon_url ?? resolveIconForEntity(catalog, target.Item.item_id),
    };
  }
  if ("Currency" in target) {
    const cur = catalog?.currencies.find((c) => c.id === target.Currency.currency_id);
    return {
      label: cur?.display_name ?? shortEntityId(target.Currency.currency_id),
      subtitle: "Currency",
      iconUrl: cur?.icon_url ?? resolveIconForEntity(catalog, target.Currency.currency_id),
    };
  }
  if ("Combat" in target) {
    const ct = target.Combat;
    if ("Enemy" in ct) {
      const e = catalog?.enemies.find((x) => x.id === ct.Enemy);
      return {
        label: e?.display_name ?? shortEntityId(ct.Enemy),
        subtitle: "Combat Enemy",
        iconUrl: e?.icon_url ?? resolveIconForEntity(catalog, ct.Enemy),
      };
    }
    if ("EnemyInArea" in ct) {
      const e = catalog?.enemies.find((x) => x.id === ct.EnemyInArea.enemy_id);
      const area = catalog?.combat_areas.find((a) => a.id === ct.EnemyInArea.area_id);
      return {
        label: e?.display_name ?? shortEntityId(ct.EnemyInArea.enemy_id),
        subtitle: area ? `Combat · ${area.display_name}` : "Combat Enemy",
        iconUrl: e?.icon_url ?? resolveIconForEntity(catalog, ct.EnemyInArea.enemy_id),
      };
    }
    if ("Dungeon" in ct) {
      const d = catalog?.dungeons.find((x) => x.id === ct.Dungeon);
      return {
        label: d?.display_name ?? shortEntityId(ct.Dungeon),
        subtitle: "Dungeon",
        iconUrl: d?.icon_url ?? resolveIconForEntity(catalog, ct.Dungeon),
      };
    }
    const sm = catalog?.slayer_masters.find((x) => x.id === ct.SlayerMaster);
    return {
      label: sm?.display_name ?? shortEntityId(ct.SlayerMaster),
      subtitle: "Slayer Master",
      iconUrl: sm?.icon_url ?? resolveIconForEntity(catalog, ct.SlayerMaster, "MelvorBase:Slayer"),
    };
  }
  if ("SkillAction" in target || "Passive" in target) {
    const product = ranchingProduct(target, catalog);
    if (product) return product;
    const matchingRecipe = recipeForTarget(target, catalog);
    if (matchingRecipe) {
      const skillName =
        catalog?.skills.find((s) => s.id === matchingRecipe.skill_id)?.display_name ??
        shortEntityId(matchingRecipe.skill_id);
      return {
        label: matchingRecipe.display_name,
        subtitle: skillName,
        iconUrl:
          matchingRecipe.icon_url ??
          resolveIconForEntity(catalog, matchingRecipe.id, matchingRecipe.skill_id),
      };
    }
    return fallbackDescribeActivityTarget(target, catalog);
  }
  return {
    label: "Activity",
    subtitle: "Activity",
    iconUrl: null,
  };
}

export function fuzzyScore(query: string, haystack: string): number {
  const q = query.trim().toLowerCase();
  if (!q) return 1;
  const h = haystack.toLowerCase();
  if (h === q) return 1000;
  if (h.startsWith(q)) return 800;
  const idx = h.indexOf(q);
  if (idx >= 0) {
    const atWord = idx === 0 || /[\s:_-]/.test(h[idx - 1]);
    return atWord ? 650 - idx : 500 - idx;
  }
  // Subsequence fuzzy match
  let qi = 0;
  let gapPenalty = 0;
  let lastMatch = -1;
  for (let hi = 0; hi < h.length && qi < q.length; hi += 1) {
    if (h[hi] === q[qi]) {
      if (lastMatch >= 0) gapPenalty += hi - lastMatch - 1;
      lastMatch = hi;
      qi += 1;
    }
  }
  if (qi < q.length) return 0;
  return Math.max(1, 300 - gapPenalty);
}

function getCalcModeKind(mode: CalcMode): CalcModeKind {
  if (typeof mode === "string") return mode;
  if ("TargetQuantity" in mode) return "TargetQuantity";
  if ("TargetLevel" in mode) return "TargetLevel";
  if ("TargetXp" in mode) return "TargetXp";
  return "TargetDuration";
}

export function TargetPicker({
  catalog,
  profile,
  previewLocked,
  selectedTarget,
  onSelectTarget,
  mode,
  onChangeMode,
  progressionMode,
  onChangeProgressionMode,
  objective,
  onChangeObjective,
  onRunNow,
  onFindBestForSkill,
  isRunning,
}: TargetPickerProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<TargetCategory>("all");
  const [activeIndex, setActiveIndex] = useState(0);

  const selectedProduct = ranchingProduct(selectedTarget, catalog);
  const crafts = !!alternativeRewardId(selectedTarget) ||
    isProductlessArtisanRecipe(recipeForTarget(selectedTarget, catalog));
  const [qtyInput, setQtyInput] = useState("100");
  const [levelInput, setLevelInput] = useState("60");
  const [xpInput, setXpInput] = useState("50000");
  const [durationInput, setDurationInput] = useState("4");
  const [modeSkillId, setModeSkillId] = useState<string>("");

  const containerRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const listboxId = useId();
  const inputId = useId();

  // Sync numeric controls when mode changes externally without clobbering mid-edit typing
  useEffect(() => {
    if (typeof mode === "object") {
      if ("TargetQuantity" in mode) {
        setQtyInput((prev) => (Number(prev) === mode.TargetQuantity ? prev : String(mode.TargetQuantity)));
      } else if ("TargetLevel" in mode) {
        setLevelInput((prev) =>
          Number(prev) === mode.TargetLevel.target_level
            ? prev
            : String(mode.TargetLevel.target_level),
        );
        setModeSkillId(mode.TargetLevel.skill_id ?? "");
      } else if ("TargetXp" in mode) {
        setXpInput((prev) => (Number(prev) === mode.TargetXp.xp_gain ? prev : String(mode.TargetXp.xp_gain)));
        setModeSkillId(mode.TargetXp.skill_id ?? "");
      } else if ("TargetDuration" in mode) {
        setDurationInput((prev) =>
          Number(prev) === mode.TargetDuration ? prev : String(mode.TargetDuration),
        );
      }
    }
  }, [mode]);

  // Close dropdown on click outside
  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: PointerEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    return () => document.removeEventListener("pointerdown", onPointerDown);
  }, [open]);

  const skillNameMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const s of catalog?.skills ?? []) {
      map.set(s.id, s.display_name);
    }
    return map;
  }, [catalog?.skills]);

  const combatAreaMap = useMemo(
    () => new Map((catalog?.combat_areas ?? []).map((a) => [a.id, a])),
    [catalog?.combat_areas],
  );

  const allEntries = useMemo<TargetSearchEntry[]>(() => {
    if (!catalog) return [];
    const list: TargetSearchEntry[] = [];

    for (const item of catalog.items) {
      if (isTier1DisabledEntity(item.id, item.display_name, item.bank_tags.join(" "))) continue;
      list.push({
        key: `item:${item.id}`,
        target: { Item: { item_id: item.id } },
        label: item.display_name,
        subtitle: item.bank_tags[0] ? `Item · ${item.bank_tags[0]}` : "Item",
        iconUrl: item.icon_url,
        category: "item",
        skillId: null,
        requirements: [],
        searchHaystack: `${item.display_name} ${shortEntityId(item.id)} ${item.bank_tags.join(" ")}`,
      });
    }

    for (const r of catalog.recipes) {
      if (isTier1DisabledEntity(r.id, r.display_name, r.category)) continue;
      const skillName = skillNameMap.get(r.skill_id) ?? shortEntityId(r.skill_id);
      const product = ranchingProduct(r.target, catalog);
      list.push({
        key: `recipe:${r.skill_id}:${r.id}`,
        target: r.target,
        label: product?.label ?? r.display_name,
        subtitle: product?.subtitle ?? `${skillName} · ${r.kind}`,
        iconUrl: product ? product.iconUrl : r.icon_url ?? resolveIconForEntity(catalog, r.product_item_ids[0], r.skill_id),
        category: "recipe",
        skillId: r.skill_id,
        requirements: r.requirements,
        searchHaystack: `${product?.label ?? ""} ${r.display_name} ${shortEntityId(r.id)} ${skillName} ${r.kind} ${r.category ?? ""}`,
      });
    }

    for (const enemy of catalog.enemies) {
      if (isTier1DisabledEntity(enemy.id, enemy.display_name)) continue;
      const areaId = enemy.area_ids[0];
      const target: ChainTarget = areaId
        ? { Combat: { EnemyInArea: { enemy_id: enemy.id, area_id: areaId } } }
        : { Combat: { Enemy: enemy.id } };
      list.push({
        key: `enemy:${enemy.id}`,
        target,
        label: enemy.display_name,
        subtitle: `Enemy${enemy.damage_type ? ` · ${enemy.damage_type}` : ""}`,
        iconUrl: enemy.icon_url,
        category: "enemy",
        skillId: "MelvorBase:Combat",
        requirements: enemy.requirements,
        searchHaystack: `${enemy.display_name} ${shortEntityId(enemy.id)} combat enemy ${enemy.element ?? ""}`,
        enemyId: enemy.id,
        enemyAreaIds: enemy.area_ids,
      });
    }

    for (const dungeon of catalog.dungeons) {
      if (isTier1DisabledEntity(dungeon.id, dungeon.display_name, dungeon.category)) continue;
      list.push({
        key: `dungeon:${dungeon.id}`,
        target: { Combat: { Dungeon: dungeon.id } },
        label: dungeon.display_name,
        subtitle: `Dungeon · ${dungeon.wave_count} waves`,
        iconUrl: dungeon.icon_url,
        category: "dungeon",
        skillId: "MelvorBase:Combat",
        requirements: dungeon.unlock_requirements,
        searchHaystack: `${dungeon.display_name} ${shortEntityId(dungeon.id)} dungeon ${dungeon.category}`,
      });
    }

    for (const master of catalog.slayer_masters) {
      if (isTier1DisabledEntity(master.id, master.display_name)) continue;
      list.push({
        key: `slayer:${master.id}`,
        target: { Combat: { SlayerMaster: master.id } },
        label: master.display_name,
        subtitle: `Slayer Master · ${master.enemy_ids.length} enemies`,
        iconUrl: master.icon_url,
        category: "slayer",
        skillId: "MelvorBase:Slayer",
        requirements: master.unlock_requirements,
        searchHaystack: `${master.display_name} ${shortEntityId(master.id)} slayer master`,
      });
    }

    for (const cur of catalog.currencies) {
      if (isTier1DisabledEntity(cur.id, cur.display_name)) continue;
      list.push({
        key: `currency:${cur.id}`,
        target: { Currency: { currency_id: cur.id } },
        label: cur.display_name,
        subtitle: "Currency",
        iconUrl: cur.icon_url,
        category: "currency",
        skillId: null,
        requirements: [],
        searchHaystack: `${cur.display_name} ${cur.display_name_short} ${shortEntityId(cur.id)} currency`,
      });
    }

    return list;
  }, [catalog, skillNameMap]);

  const filteredEntries = useMemo(() => {
    const scored: Array<{
      entry: TargetSearchEntry;
      unlocked: boolean;
      lockReasons: string[];
      score: number;
    }> = [];

    for (const entry of allEntries) {
      if (category !== "all" && entry.category !== category) continue;

      let resolvedEntry = entry;
      let evalReq = evaluateRequirementsLocal(entry.requirements, profile, catalog);

      // For enemies, merge area unlock requirements and prefer the first unlocked area
      if (entry.category === "enemy" && entry.enemyId && entry.enemyAreaIds?.length) {
        const areas = entry.enemyAreaIds
          .map((aid) => combatAreaMap.get(aid))
          .filter((a): a is NonNullable<typeof a> => Boolean(a));
        if (areas.length > 0) {
          let chosenArea = areas[0];
          let chosenEval = evaluateRequirementsLocal(
            [...areas[0].unlock_requirements, ...entry.requirements],
            profile,
            catalog,
          );
          if (!chosenEval.unlocked) {
            for (const candidate of areas.slice(1)) {
              const candEval = evaluateRequirementsLocal(
                [...candidate.unlock_requirements, ...entry.requirements],
                profile,
                catalog,
              );
              if (candEval.unlocked) {
                chosenArea = candidate;
                chosenEval = candEval;
                break;
              }
            }
          }
          evalReq = chosenEval;
          resolvedEntry = {
            ...entry,
            target: {
              Combat: {
                EnemyInArea: { enemy_id: entry.enemyId, area_id: chosenArea.id },
              },
            },
          };
        }
      }

      if (!previewLocked && !evalReq.unlocked) continue;
      const score = fuzzyScore(query, resolvedEntry.searchHaystack);
      if (score <= 0) continue;
      scored.push({
        entry: resolvedEntry,
        unlocked: evalReq.unlocked,
        lockReasons: evalReq.reasons,
        score: score + (evalReq.unlocked ? 50 : 0),
      });
    }

    scored.sort((a, b) => b.score - a.score || a.entry.label.localeCompare(b.entry.label));
    return scored.slice(0, 48);
  }, [allEntries, category, profile, catalog, combatAreaMap, previewLocked, query]);

  const safeActiveIndex =
    filteredEntries.length === 0
      ? -1
      : Math.min(Math.max(activeIndex, 0), filteredEntries.length - 1);

  useEffect(() => {
    if (!open || safeActiveIndex < 0) return;
    optionRefs.current[safeActiveIndex]?.scrollIntoView?.({ block: "nearest" });
  }, [open, safeActiveIndex]);

  const selectedMeta = useMemo(
    () => describeChainTarget(selectedTarget, catalog),
    [selectedTarget, catalog],
  );
  const currentModeKind = getCalcModeKind(mode);

  const handleSelectEntry = (entry: TargetSearchEntry) => {
    onSelectTarget(entry.target);
    setQuery("");
    setOpen(false);
  };

  const handleSwitchModeKind = (kind: CalcModeKind) => {
    if (kind === "SteadyState") {
      onChangeMode("SteadyState");
    } else if (kind === "TargetQuantity") {
      const n = Math.max(1, Math.round(Number(qtyInput) || 100));
      onChangeMode({ TargetQuantity: n });
    } else if (kind === "TargetLevel") {
      const lvl = Math.min(MAX_LIVE_SKILL_LEVEL, Math.max(2, Math.round(Number(levelInput) || 60)));
      onChangeMode({ TargetLevel: { skill_id: modeSkillId || null, target_level: lvl } });
    } else if (kind === "TargetXp") {
      const xp = Math.max(1, Number(xpInput) || 50000);
      onChangeMode({ TargetXp: { skill_id: modeSkillId || null, xp_gain: xp } });
    } else if (kind === "TargetDuration") {
      const hrs = Math.max(0.1, Number(durationInput) || 4);
      onChangeMode({ TargetDuration: hrs });
    } else if (kind === "AfkSchedule") {
      onChangeMode("AfkSchedule");
    } else {
      onChangeMode("MaxFromStock");
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (!open && (e.key === "ArrowDown" || e.key === "Enter")) {
      setOpen(true);
      setActiveIndex(0);
      return;
    }
    if (!open) return;
    if (e.key === "Escape") {
      e.preventDefault();
      setOpen(false);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      setActiveIndex((prev) =>
        filteredEntries.length === 0 ? 0 : Math.min(filteredEntries.length - 1, Math.max(0, prev + 1)),
      );
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActiveIndex((prev) =>
        filteredEntries.length === 0 ? 0 : Math.max(0, Math.min(filteredEntries.length - 1, prev - 1)),
      );
    } else if (e.key === "Enter" && safeActiveIndex >= 0 && filteredEntries[safeActiveIndex]) {
      e.preventDefault();
      handleSelectEntry(filteredEntries[safeActiveIndex].entry);
    }
  };

  const activeModeSkillId =
    typeof mode === "object" && "TargetLevel" in mode
      ? mode.TargetLevel.skill_id
      : typeof mode === "object" && "TargetXp" in mode
        ? mode.TargetXp.skill_id
        : null;
  const activeModeSkillName = activeModeSkillId
    ? (skillNameMap.get(activeModeSkillId) ?? shortEntityId(activeModeSkillId))
    : null;

  return (
    <section
      aria-label="Target and calculation controls"
      className="mi2-card p-3.5"
    >
      {/* Row 1: Target Combobox + Objective + Progression + Run */}
      <div className="flex flex-wrap items-center gap-2.5">
        {/* Selected Target Pill + Search Combobox */}
        <div ref={containerRef} className="relative min-w-[260px] flex-1">
          <div className="flex items-center gap-2 rounded-lg border border-[var(--mi2-border-strong)] bg-[var(--mi2-bg)] px-2.5 py-1.5 focus-within:border-[var(--mi2-gold-border)]">
            {selectedTarget ? (
              <GameIcon
                iconUrl={selectedMeta.iconUrl}
                label={selectedMeta.label}
                size={22}
                decorative
              />
            ) : (
              <Target className="h-4 w-4 shrink-0 text-amber-400" aria-hidden="true" />
            )}
            <label htmlFor={inputId} className="visually-hidden">
              Search target item, recipe, enemy, dungeon, or Slayer Master
            </label>
            <input
              ref={inputRef}
              id={inputId}
              type="text"
              role="combobox"
              aria-label="Search target"
              aria-expanded={open}
              aria-controls={listboxId}
              aria-autocomplete="list"
              aria-activedescendant={
                open && safeActiveIndex >= 0
                  ? `${listboxId}-option-${safeActiveIndex}`
                  : undefined
              }
              value={query}
              placeholder={
                selectedTarget
                  ? `${selectedMeta.label} (${selectedMeta.subtitle}) — type to switch…`
                  : activeModeSkillName
                    ? `Pick a ${activeModeSkillName} recipe/item, or click "Find Best ${activeModeSkillName}"…`
                    : "Search items, recipes, enemies, dungeons, Slayer Masters…"
              }
              onFocus={() => {
                setOpen(true);
                setActiveIndex(0);
              }}
              onChange={(e) => {
                setQuery(e.target.value);
                setOpen(true);
                setActiveIndex(0);
              }}
              onKeyDown={handleKeyDown}
              className="min-w-0 flex-1 bg-transparent text-xs font-medium text-slate-100 placeholder:text-slate-400 focus:outline-none"
            />
            {query && (
              <button
                type="button"
                aria-label="Clear target search"
                onClick={() => {
                  setQuery("");
                  setActiveIndex(0);
                }}
                className="rounded p-0.5 text-slate-400 hover:bg-slate-800 hover:text-slate-100"
              >
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            )}
            <button
              type="button"
              aria-label={open ? "Close target picker" : "Open target picker"}
              onClick={() => setOpen((v) => !v)}
              className="rounded p-0.5 text-slate-400 hover:bg-slate-800 hover:text-slate-100"
            >
              <ChevronDown
                className={`h-4 w-4 transition-transform ${open ? "rotate-180" : ""}`}
                aria-hidden="true"
              />
            </button>
          </div>

          {open && (
            <div
              id={listboxId}
              role="listbox"
              aria-label="Available targets"
              className="mi2-popover absolute left-0 right-0 top-full z-40 mt-1.5 overflow-hidden"
            >
              {/* Category Filter Pills */}
              <div className="flex flex-wrap items-center gap-1 border-b border-[var(--mi2-border)] bg-[var(--mi2-rail)] px-2.5 py-2">
                <Search className="mr-1 h-3.5 w-3.5 text-slate-500" aria-hidden="true" />
                {CATEGORY_TABS.map((cat) => (
                  <button
                    key={cat.id}
                    type="button"
                    aria-pressed={category === cat.id}
                    onClick={() => {
                      setCategory(cat.id);
                      setActiveIndex(0);
                    }}
                    className={`rounded-md px-2 py-0.5 text-[11px] font-medium transition ${
                      category === cat.id
                        ? "bg-amber-500/20 text-amber-200 ring-1 ring-amber-500/50"
                        : "text-slate-400 hover:bg-slate-800 hover:text-slate-200"
                    }`}
                  >
                    {cat.label}
                  </button>
                ))}
              </div>

              {/* Matching Results */}
              <div className="max-h-72 overflow-y-auto p-1.5">
                {filteredEntries.length === 0 ? (
                  <div className="px-3 py-6 text-center text-xs text-slate-400">
                    {catalog
                      ? "No matching unlocked targets. Try clearing filters or enabling Preview Locked."
                      : "Sync your Melvor Idle 2 Steam data to populate the target catalog."}
                  </div>
                ) : (
                  filteredEntries.map(({ entry, unlocked, lockReasons }, idx) => {
                    const isSelected =
                      selectedTarget !== null &&
                      chainTargetKey(selectedTarget) === chainTargetKey(entry.target);
                    return (
                      <button
                        key={entry.key}
                        ref={(el) => {
                          optionRefs.current[idx] = el;
                        }}
                        id={`${listboxId}-option-${idx}`}
                        type="button"
                        role="option"
                        aria-selected={isSelected}
                        onMouseEnter={() => setActiveIndex(idx)}
                        onClick={() => handleSelectEntry(entry)}
                        className={`flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition ${
                          idx === safeActiveIndex
                            ? "bg-slate-800 text-slate-100"
                            : "text-slate-200 hover:bg-slate-800/70"
                        } ${isSelected ? "ring-1 ring-amber-500/50" : ""}`}
                      >
                        <div className="flex min-w-0 items-center gap-2">
                          <GameIcon
                            iconUrl={entry.iconUrl}
                            label={entry.label}
                            size={20}
                            decorative
                          />
                          <div className="min-w-0">
                            <div className="truncate font-medium">{entry.label}</div>
                            <div className="truncate text-[11px] text-slate-400">
                              {entry.subtitle}
                            </div>
                          </div>
                        </div>
                        <div className="flex shrink-0 items-center gap-1.5">
                          {!unlocked && (
                            <span
                              title={lockReasons.join(" · ")}
                              className="inline-flex items-center gap-1 rounded border border-amber-500/40 bg-amber-500/10 px-1.5 py-0.5 text-[10px] font-semibold text-amber-300"
                            >
                              <Lock className="h-3 w-3" aria-hidden="true" />
                              {lockReasons[0] ?? "Locked"}
                            </span>
                          )}
                          {isSelected && (
                            <span className="rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-amber-200">
                              Active
                            </span>
                          )}
                        </div>
                      </button>
                    );
                  })
                )}
              </div>
            </div>
          )}
        </div>

        {/* Objective Metric Selector */}
        <div className="flex items-center gap-1.5">
          <label htmlFor="calc-objective-select" className="text-[11px] font-medium text-slate-400">
            Optimize
          </label>
          <select
            id="calc-objective-select"
            value={objective}
            onChange={(e) => onChangeObjective(e.target.value as ObjectiveMetric)}
            className="rounded-md border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs font-medium text-slate-100"
          >
            {OBJECTIVE_OPTIONS.map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>
        </div>

        {/* Dynamic Mid-Run Leveling vs Frozen Snapshot Toggle */}
        <div
          role="group"
          aria-label="Mid-run progression mode"
          className="inline-flex overflow-hidden rounded-md border border-slate-700 bg-slate-950"
        >
          <button
            type="button"
            aria-pressed={progressionMode === "Dynamic"}
            onClick={() => onChangeProgressionMode("Dynamic")}
            className={`inline-flex items-center gap-1 px-2.5 py-1.5 text-xs font-medium transition ${
              progressionMode === "Dynamic"
                ? "bg-emerald-500/20 text-emerald-200"
                : "text-slate-400 hover:text-slate-200"
            }`}
          >
            <Sparkles className="h-3 w-3" aria-hidden="true" />
            Dynamic Leveling
          </button>
          <button
            type="button"
            aria-pressed={progressionMode === "FrozenSnapshot"}
            onClick={() => onChangeProgressionMode("FrozenSnapshot")}
            className={`px-2.5 py-1.5 text-xs font-medium transition ${
              progressionMode === "FrozenSnapshot"
                ? "bg-slate-700 text-slate-100"
                : "text-slate-400 hover:text-slate-200"
            }`}
          >
            Frozen Snapshot
          </button>
        </div>

        {selectedTarget ? (
          <button
            type="button"
            disabled={isRunning}
            onClick={onRunNow}
            className="mi2-btn-gold inline-flex items-center gap-1.5 rounded-lg px-3.5 py-1.5 text-xs font-semibold disabled:cursor-not-allowed disabled:opacity-50"
          >
            {isRunning ? (
              <RefreshCw className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            ) : (
              <Play className="h-3.5 w-3.5" aria-hidden="true" />
            )}
            {isRunning ? "Simulating…" : "Simulate"}
          </button>
        ) : activeModeSkillId && onFindBestForSkill ? (
          <button
            type="button"
            onClick={() => onFindBestForSkill(activeModeSkillId)}
            title={`Rank all unlocked ${activeModeSkillName} methods to pick the best one for this goal`}
            className="mi2-btn-gold inline-flex items-center gap-1.5 rounded-lg px-3.5 py-1.5 text-xs font-semibold"
          >
            <Sparkles className="h-3.5 w-3.5" aria-hidden="true" />
            Find Best {activeModeSkillName}
          </button>
        ) : (
          <button
            type="button"
            onClick={() => {
              setOpen(true);
              setActiveIndex(0);
              inputRef.current?.focus();
            }}
            title="Select a recipe, item, enemy, dungeon, or Slayer Master first"
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--mi2-gold-border)] bg-[var(--mi2-gold-soft)] px-3 py-1.5 text-xs font-semibold text-[#f5d388] transition hover:brightness-110"
          >
            <Search className="h-3.5 w-3.5" aria-hidden="true" />
            Pick Target
          </button>
        )}
      </div>

      {/* Row 2: Calculation Mode Bar + Parameter Inputs */}
      <div className="mt-2.5 flex flex-wrap items-center gap-2 border-t border-[var(--mi2-border)] pt-2.5">
        <span className="text-[11px] font-medium text-slate-400">Mode</span>
        <div
          role="group"
          aria-label="Calculation mode"
          className="inline-flex flex-wrap overflow-hidden rounded-md border border-slate-700 bg-slate-950"
        >
          {MODE_OPTIONS.map((opt) => {
            const active = currentModeKind === opt.id;
            return (
              <button
                key={opt.id}
                type="button"
                aria-pressed={active}
                onClick={() => handleSwitchModeKind(opt.id)}
                className={`px-2.5 py-1 text-xs font-medium transition ${
                  active
                    ? "bg-amber-500/20 text-amber-200"
                    : "text-slate-400 hover:bg-slate-900 hover:text-slate-200"
                }`}
              >
                {opt.label}
              </button>
            );
          })}
        </div>

        {/* Inline Mode Parameters */}
        {currentModeKind === "TargetQuantity" && (
          <div className="flex items-center gap-1.5 text-xs">
            <label htmlFor="calc-target-qty" className="text-slate-400">
              {crafts ? "Target crafts" : selectedProduct ? `${selectedProduct.label} qty:` : "Qty:"}
            </label>
            <input
              id="calc-target-qty"
              type="number"
              min={1}
              step={10}
              value={qtyInput}
              onChange={(e) => {
                const raw = e.target.value;
                setQtyInput(raw);
                const parsed = Math.round(Number(raw));
                if (raw.trim() !== "" && Number.isFinite(parsed) && parsed >= 1) {
                  onChangeMode({ TargetQuantity: parsed });
                }
              }}
              onBlur={() => {
                const fallback =
                  typeof mode === "object" && "TargetQuantity" in mode
                    ? mode.TargetQuantity
                    : 100;
                const parsed = Math.round(Number(qtyInput));
                const next =
                  qtyInput.trim() === "" || !Number.isFinite(parsed)
                    ? fallback
                    : Math.max(1, parsed);
                setQtyInput(String(next));
                if (next !== fallback) {
                  onChangeMode({ TargetQuantity: next });
                }
              }}
              className="w-24 rounded-md border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
            />
          </div>
        )}

        {currentModeKind === "TargetLevel" && (
          <div className="flex flex-wrap items-center gap-1.5 text-xs">
            <label htmlFor="calc-target-level" className="text-slate-400">
              Level:
            </label>
            <input
              id="calc-target-level"
              type="number"
              min={2}
              max={MAX_LIVE_SKILL_LEVEL}
              aria-describedby="calc-level-limit"
              value={levelInput}
              onChange={(e) => {
                const raw = e.target.value;
                setLevelInput(raw);
                const lvl = Math.round(Number(raw));
                if (raw.trim() !== "" && Number.isFinite(lvl) && lvl >= 2 && lvl <= MAX_LIVE_SKILL_LEVEL) {
                  onChangeMode({
                    TargetLevel: { skill_id: modeSkillId || null, target_level: lvl },
                  });
                }
              }}
              onBlur={() => {
                const fallback =
                  typeof mode === "object" && "TargetLevel" in mode
                    ? mode.TargetLevel.target_level
                    : 60;
                const parsed = Math.round(Number(levelInput));
                const next =
                  levelInput.trim() === "" || !Number.isFinite(parsed)
                    ? fallback
                    : Math.min(MAX_LIVE_SKILL_LEVEL, Math.max(2, parsed));
                setLevelInput(String(next));
                if (next !== fallback) {
                  onChangeMode({
                    TargetLevel: { skill_id: modeSkillId || null, target_level: next },
                  });
                }
              }}
              className="w-20 rounded-md border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
            />
            <span id="calc-level-limit">Max {MAX_LIVE_SKILL_LEVEL}. Use Target +XP for extra XP.</span>
            <label htmlFor="calc-target-level-skill" className="visually-hidden">
              Target skill
            </label>
            <select
              id="calc-target-level-skill"
              value={modeSkillId}
              onChange={(e) => {
                setModeSkillId(e.target.value);
                const lvl = Math.min(MAX_LIVE_SKILL_LEVEL, Math.max(2, Math.round(Number(levelInput) || 60)));
                onChangeMode({
                  TargetLevel: { skill_id: e.target.value || null, target_level: lvl },
                });
              }}
              className="rounded-md border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-200"
            >
              <option value="">Target Activity Skill</option>
              {(catalog?.skills ?? []).map((s) => (
                <option key={s.id} value={s.id}>
                  {s.display_name}
                </option>
              ))}
            </select>
          </div>
        )}

        {currentModeKind === "TargetXp" && (
          <div className="flex flex-wrap items-center gap-1.5 text-xs">
            <label htmlFor="calc-target-xp" className="text-slate-400">
              +XP:
            </label>
            <input
              id="calc-target-xp"
              type="number"
              min={1}
              step={1000}
              value={xpInput}
              onChange={(e) => {
                const raw = e.target.value;
                setXpInput(raw);
                const xp = Number(raw);
                if (raw.trim() !== "" && Number.isFinite(xp) && xp >= 1) {
                  onChangeMode({ TargetXp: { skill_id: modeSkillId || null, xp_gain: xp } });
                }
              }}
              onBlur={() => {
                const fallback =
                  typeof mode === "object" && "TargetXp" in mode ? mode.TargetXp.xp_gain : 50000;
                const parsed = Number(xpInput);
                const next =
                  xpInput.trim() === "" || !Number.isFinite(parsed)
                    ? fallback
                    : Math.max(1, parsed);
                setXpInput(String(next));
                if (next !== fallback) {
                  onChangeMode({ TargetXp: { skill_id: modeSkillId || null, xp_gain: next } });
                }
              }}
              className="w-28 rounded-md border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
            />
            <label htmlFor="calc-target-xp-skill" className="visually-hidden">
              Target skill
            </label>
            <select
              id="calc-target-xp-skill"
              value={modeSkillId}
              onChange={(e) => {
                setModeSkillId(e.target.value);
                const xp = Math.max(1, Number(xpInput) || 50000);
                onChangeMode({ TargetXp: { skill_id: e.target.value || null, xp_gain: xp } });
              }}
              className="rounded-md border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-200"
            >
              <option value="">Target Activity Skill</option>
              {(catalog?.skills ?? []).map((s) => (
                <option key={s.id} value={s.id}>
                  {s.display_name}
                </option>
              ))}
            </select>
          </div>
        )}

        {currentModeKind === "TargetDuration" && (
          <div className="flex items-center gap-1.5 text-xs">
            <label htmlFor="calc-target-duration" className="text-slate-400">
              Hours:
            </label>
            <input
              id="calc-target-duration"
              type="number"
              min={0.1}
              step={0.5}
              value={durationInput}
              onChange={(e) => {
                const raw = e.target.value;
                setDurationInput(raw);
                const hrs = Number(raw);
                if (raw.trim() !== "" && Number.isFinite(hrs) && hrs >= 0.1) {
                  onChangeMode({ TargetDuration: hrs });
                }
              }}
              onBlur={() => {
                const fallback =
                  typeof mode === "object" && "TargetDuration" in mode ? mode.TargetDuration : 4;
                const parsed = Number(durationInput);
                const next =
                  durationInput.trim() === "" || !Number.isFinite(parsed)
                    ? fallback
                    : Math.max(0.1, parsed);
                setDurationInput(String(next));
                if (next !== fallback) {
                  onChangeMode({ TargetDuration: next });
                }
              }}
              className="w-20 rounded-md border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
            />
          </div>
        )}
      </div>
    </section>
  );
}
