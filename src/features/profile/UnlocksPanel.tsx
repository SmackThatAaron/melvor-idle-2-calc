import { Lock, Search } from "lucide-react";
import { type InputHTMLAttributes, useMemo, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import { formatHours, shortEntityId } from "../../lib/format";
import {
  agilityTechniqueLevelFromXp,
  agilityTechniqueXpForLevel,
  evaluateRequirementsLocal,
  HUNTING_JOURNAL_LEVEL_CAP,
  huntingJournalLevelFromXp,
  huntingJournalXpForLevel,
  MAX_LIVE_SKILL_LEVEL,
  standardLevelFromXp,
  standardXpForLevel,
  type CatalogIndexDto,
  type FarmingCrop,
  type FarmingPlotAssignment,
  type PlayerProfile,
  type RanchingEnclosureAssignment,
  type SlayerMasterConfig,
} from "../../lib/types";

function importedCropStatus(crop: FarmingCrop): string {
  if (crop.state === "ready") return `Ready to harvest ×${crop.quantity}`;
  const state = crop.state === "growing" ? "Growing" : "Regrowing";
  const seconds = Math.ceil(crop.ticks_left / 60);
  return `${state} · ${formatHours(seconds / 3600)} left`;
}

export interface UnlocksPanelProps {
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  previewLocked: boolean;
  onChangeProfile: (next: PlayerProfile) => void;
}

type UnlockSection =
  | "skills"
  | "hunting"
  | "agility"
  | "astrology"
  | "shop"
  | "mastery"
  | "quests_pets"
  | "farming"
  | "ranching"
  | "slayer_thieving";

const SECTIONS: Array<{ id: UnlockSection; label: string }> = [
  { id: "skills", label: "Skills & Levels" },
  { id: "hunting", label: "Hunting Journal" },
  { id: "agility", label: "Agility Techniques" },
  { id: "astrology", label: "Astrology" },
  { id: "shop", label: "Shop Purchases" },
  { id: "mastery", label: "Mastery Guild" },
  { id: "quests_pets", label: "Quests & Pets" },
  { id: "farming", label: "Farming" },
  { id: "ranching", label: "Ranching" },
  { id: "slayer_thieving", label: "Slayer & Thieving" },
];

function toggleInList(list: string[], id: string, include: boolean): string[] {
  const set = new Set(list);
  if (include) {
    set.add(id);
  } else {
    set.delete(id);
  }
  return Array.from(set).sort();
}

function formatFloatInputValue(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Number.isInteger(value) ? value : Number(value.toFixed(2));
}

function DraftNumberInput({
  value,
  min,
  max,
  step,
  integer = true,
  onCommit,
  ...rest
}: {
  value: number;
  min?: number;
  max?: number;
  step?: number | string;
  integer?: boolean;
  onCommit: (next: number) => void;
} & Omit<
  InputHTMLAttributes<HTMLInputElement>,
  "value" | "onChange" | "type" | "min" | "max" | "step"
>) {
  const [draft, setDraft] = useState<string | null>(null);
  const displayed = draft !== null ? draft : String(value);
  const resolvedStep = step ?? (integer ? 1 : "any");

  return (
    <input
      {...rest}
      type="number"
      min={min}
      max={max}
      step={resolvedStep}
      value={displayed}
      onChange={(e) => {
        const raw = e.target.value;
        setDraft(raw);
        const trimmed = raw.trim();
        if (trimmed === "") return;
        const num = Number(trimmed);
        if (!Number.isFinite(num)) return;
        const parsed = integer ? Math.trunc(num) : num;
        let clamped = parsed;
        if (min !== undefined && clamped < min) clamped = min;
        if (max !== undefined && clamped > max) clamped = max;
        onCommit(clamped);
      }}
      onBlur={() => {
        if (draft !== null && draft.trim() === "" && min !== undefined) {
          onCommit(min);
        }
        setDraft(null);
      }}
    />
  );
}

export function UnlocksPanel({
  catalog,
  profile,
  previewLocked,
  onChangeProfile,
}: UnlocksPanelProps) {
  const [section, setSection] = useState<UnlockSection>("skills");
  const [search, setSearch] = useState("");
  const [shopCategory, setShopCategory] = useState<string>("all");
  const [masterySkillFilter, setMasterySkillFilter] = useState<string>("all");
  const [selectedSlayerMasterId, setSelectedSlayerMasterId] = useState<string>(
    catalog.slayer_masters[0]?.id ?? "",
  );

  const astrologyNodeMap = useMemo(() => {
    const map = new Map(catalog.astrology_nodes.map((n) => [n.id, n]));
    return map;
  }, [catalog.astrology_nodes]);

  const farmingCategoryMap = useMemo(
    () => new Map(catalog.farming_categories.map((c) => [c.id, c])),
    [catalog.farming_categories],
  );

  const farmingRecipes = useMemo(
    () => catalog.recipes.filter((r) => r.kind === "farming"),
    [catalog.recipes],
  );

  const compostItems = useMemo(
    () => catalog.items.filter((it) => it.is_compost),
    [catalog.items],
  );

  const enemyMap = useMemo(
    () => new Map(catalog.enemies.map((e) => [e.id, e])),
    [catalog.enemies],
  );

  const normalizedQuery = search.trim().toLowerCase();

  const updateSkill = (skillId: string, patch: { level?: number; xp?: number }) => {
    const prev =
      profile.skills[skillId] ??
      (skillId === "MelvorBase:Hitpoints" ? { level: 10, xp: 1154 } : { level: 1, xp: 0 });
    let nextLevel = prev.level;
    let nextXp = prev.xp;
    if (patch.xp !== undefined) {
      nextXp = Math.max(0, patch.xp);
      nextLevel = standardLevelFromXp(nextXp, MAX_LIVE_SKILL_LEVEL);
    } else if (patch.level !== undefined) {
      nextLevel = Math.min(MAX_LIVE_SKILL_LEVEL, Math.max(1, Math.floor(patch.level)));
      const minXp = standardXpForLevel(nextLevel);
      const maxXpExclusive =
        nextLevel < MAX_LIVE_SKILL_LEVEL ? standardXpForLevel(nextLevel + 1) : Infinity;
      if (prev.xp < minXp || prev.xp >= maxXpExclusive) {
        nextXp = minXp;
      }
    }
    onChangeProfile({
      ...profile,
      skills: {
        ...profile.skills,
        [skillId]: {
          level: nextLevel,
          xp: nextXp,
        },
      },
    });
  };

  const setAllSkillLevels = (level: number) => {
    const nextSkills = { ...profile.skills };
    const clampedLevel = Math.min(MAX_LIVE_SKILL_LEVEL, Math.max(1, Math.floor(level)));
    const minXp = standardXpForLevel(clampedLevel);
    const maxXpExclusive =
      clampedLevel < MAX_LIVE_SKILL_LEVEL ? standardXpForLevel(clampedLevel + 1) : Infinity;
    for (const s of catalog.skills) {
      const prevXp = nextSkills[s.id]?.xp ?? 0;
      const nextXp = prevXp < minXp || prevXp >= maxXpExclusive ? minXp : prevXp;
      nextSkills[s.id] = {
        level: clampedLevel,
        xp: nextXp,
      };
    }
    onChangeProfile({ ...profile, skills: nextSkills });
  };

  const updateHuntingAnimal = (
    animalId: string,
    patch: Partial<{ discovered: boolean; journal_level: number; journal_xp: number }>,
  ) => {
    const prev = profile.hunting_journal[animalId] ?? {
      discovered: false,
      journal_level: 1,
      journal_xp: 0,
    };
    const next = { ...prev, ...patch };
    if (patch.journal_xp !== undefined && patch.journal_level === undefined) {
      next.journal_xp = Math.max(0, patch.journal_xp);
      next.journal_level = huntingJournalLevelFromXp(
        next.journal_xp,
        HUNTING_JOURNAL_LEVEL_CAP,
      );
    } else if (patch.journal_level !== undefined && patch.journal_xp === undefined) {
      const lvl = Math.min(
        HUNTING_JOURNAL_LEVEL_CAP,
        Math.max(1, Math.floor(patch.journal_level)),
      );
      next.journal_level = lvl;
      const minXp = huntingJournalXpForLevel(lvl);
      const maxXpExclusive =
        lvl < HUNTING_JOURNAL_LEVEL_CAP ? huntingJournalXpForLevel(lvl + 1) : Infinity;
      if (prev.journal_xp < minXp || prev.journal_xp >= maxXpExclusive) {
        next.journal_xp = minXp;
      }
    }
    if (patch.discovered === undefined && (next.journal_xp > 0 || next.journal_level > 1)) {
      next.discovered = true;
    }
    onChangeProfile({
      ...profile,
      hunting_journal: {
        ...profile.hunting_journal,
        [animalId]: next,
      },
    });
  };

  const updateAgilityTechnique = (
    techId: string,
    patch: Partial<{ level: number; xp: number }>,
  ) => {
    const techCap =
      catalog.agility_techniques.find((t) => t.id === techId)?.level_cap ?? MAX_LIVE_SKILL_LEVEL;
    const prev = profile.agility_techniques[techId] ?? { level: 1, xp: 0 };
    const next = { ...prev, ...patch };
    if (patch.xp !== undefined && patch.level === undefined) {
      next.xp = Math.max(0, patch.xp);
      next.level = agilityTechniqueLevelFromXp(next.xp, techCap);
    } else if (patch.level !== undefined && patch.xp === undefined) {
      const lvl = Math.min(techCap, Math.max(1, Math.floor(patch.level)));
      next.level = lvl;
      const minXp = agilityTechniqueXpForLevel(lvl);
      const maxXpExclusive = lvl < techCap ? agilityTechniqueXpForLevel(lvl + 1) : Infinity;
      if (prev.xp < minXp || prev.xp >= maxXpExclusive) {
        next.xp = minXp;
      }
    }
    onChangeProfile({
      ...profile,
      agility_techniques: {
        ...profile.agility_techniques,
        [techId]: next,
      },
    });
  };

  const updateConstellation = (
    constellationId: string,
    updater: (cur: {
      knowledge: number;
      unlocked_minor_nodes: string[];
      unlocked_major_nodes: string[];
    }) => {
      knowledge: number;
      unlocked_minor_nodes: string[];
      unlocked_major_nodes: string[];
    },
  ) => {
    const cur = profile.astrology_constellations[constellationId] ?? {
      knowledge: 0,
      unlocked_minor_nodes: [],
      unlocked_major_nodes: [],
    };
    onChangeProfile({
      ...profile,
      astrology_constellations: {
        ...profile.astrology_constellations,
        [constellationId]: updater(cur),
      },
    });
  };

  const updateFarmingPlotUnlocked = (plotId: string, unlocked: boolean) => {
    const union = Array.from(
      new Set([...profile.farming.unlocked_plots, ...profile.unlocked_farming_plots]),
    );
    const nextUnlocked = toggleInList(union, plotId, unlocked);
    const nextAssignments = { ...profile.farming.plot_assignments };
    let nextBonusTicksLeft = profile.farming.bonus_ticks_left;
    if (!unlocked) {
      delete nextAssignments[plotId];
      if (nextBonusTicksLeft && Object.prototype.hasOwnProperty.call(nextBonusTicksLeft, plotId)) {
        nextBonusTicksLeft = { ...nextBonusTicksLeft };
        delete nextBonusTicksLeft[plotId];
      }
    }
    onChangeProfile({
      ...profile,
      unlocked_farming_plots: nextUnlocked,
      farming: {
        ...profile.farming,
        ...(nextBonusTicksLeft !== undefined ? { bonus_ticks_left: nextBonusTicksLeft } : {}),
        unlocked_plots: nextUnlocked,
        plot_assignments: nextAssignments,
      },
    });
  };

  const updateFarmingAssignment = (
    plotId: string,
    patch: Partial<FarmingPlotAssignment>,
  ) => {
    const cur: FarmingPlotAssignment = profile.farming.plot_assignments[plotId] ?? {
      recipe_id: null,
      providing_bonuses: false,
      compost_item_id: null,
      auto_plant: false,
      auto_harvest: false,
      auto_compost: false,
      auto_water: false,
    };
    const next: FarmingPlotAssignment = { ...cur, ...patch };
    if ("compost_item_id" in patch) {
      next.selected_compost_item_id = next.compost_item_id;
    }
    if (next.recipe_id !== cur.recipe_id) {
      delete next.crop;
      delete next.is_growing;
      delete next.is_watered;
      next.selected_recipe_id = next.recipe_id;
    }
    let nextBonusTicksLeft = profile.farming.bonus_ticks_left;
    if (
      (next.recipe_id !== cur.recipe_id || patch.providing_bonuses === false) &&
      nextBonusTicksLeft &&
      Object.prototype.hasOwnProperty.call(nextBonusTicksLeft, plotId)
    ) {
      nextBonusTicksLeft = { ...nextBonusTicksLeft };
      delete nextBonusTicksLeft[plotId];
    }
    onChangeProfile({
      ...profile,
      farming: {
        ...profile.farming,
        ...(nextBonusTicksLeft !== undefined ? { bonus_ticks_left: nextBonusTicksLeft } : {}),
        plot_assignments: {
          ...profile.farming.plot_assignments,
          [plotId]: next,
        },
      },
    });
  };

  const updateRanchingLandUnlocked = (landId: string, unlocked: boolean) => {
    const union = Array.from(
      new Set([...profile.ranching.unlocked_lands, ...profile.unlocked_ranching_lands]),
    );
    const nextLands = toggleInList(union, landId, unlocked);
    const nextEnclosures = { ...profile.ranching.enclosures };
    const nextMirrors = { ...profile.unlocked_ranching_enclosures };
    if (!unlocked) {
      delete nextEnclosures[landId];
      delete nextMirrors[landId];
    }
    onChangeProfile({
      ...profile,
      unlocked_ranching_lands: nextLands,
      unlocked_ranching_enclosures: nextMirrors,
      ranching: {
        ...profile.ranching,
        unlocked_lands: nextLands,
        enclosures: nextEnclosures,
      },
    });
  };

  const updateRanchingEnclosure = (
    landId: string,
    updater: (cur: RanchingEnclosureAssignment | undefined) => RanchingEnclosureAssignment | null,
  ) => {
    const nextEnclosures = { ...profile.ranching.enclosures };
    const nextMirrors = { ...profile.unlocked_ranching_enclosures };
    const updated = updater(nextEnclosures[landId]);
    if (updated) {
      nextEnclosures[landId] = updated;
      nextMirrors[landId] = updated.enclosure_id;
    } else {
      delete nextEnclosures[landId];
      delete nextMirrors[landId];
    }
    onChangeProfile({
      ...profile,
      unlocked_ranching_enclosures: nextMirrors,
      ranching: {
        ...profile.ranching,
        enclosures: nextEnclosures,
      },
    });
  };

  const updateSlayerMaster = (
    masterId: string,
    updater: (cur: SlayerMasterConfig) => SlayerMasterConfig,
  ) => {
    const cur: SlayerMasterConfig = profile.slayer_preferences.masters[masterId] ?? {
      blocked_enemies: [],
      skipped_enemies: [],
      extended_enemies: [],
      auto_slayer: false,
      current_task_enemy: null,
      current_task_length: 0,
      current_task_progress: 0,
    };
    onChangeProfile({
      ...profile,
      slayer_preferences: {
        ...profile.slayer_preferences,
        masters: {
          ...profile.slayer_preferences.masters,
          [masterId]: updater(cur),
        },
      },
    });
  };

  const visibleSlayerMasters = useMemo(() => {
    return catalog.slayer_masters
      .map((m) => {
        const req = evaluateRequirementsLocal(m.unlock_requirements, profile, catalog);
        const cfg = profile.slayer_preferences.masters[m.id];
        const hasConfig = Boolean(
          cfg &&
            (cfg.auto_slayer ||
              cfg.blocked_enemies.length > 0 ||
              cfg.skipped_enemies.length > 0 ||
              cfg.extended_enemies.length > 0),
        );
        return { master: m, unlocked: req.unlocked, hasConfig };
      })
      .filter(({ unlocked, hasConfig }) => unlocked || previewLocked || hasConfig);
  }, [catalog, profile, previewLocked]);

  const activeMaster =
    visibleSlayerMasters.find((m) => m.master.id === selectedSlayerMasterId)?.master ??
    visibleSlayerMasters[0]?.master ??
    null;

  return (
    <div className="space-y-4">
      {/* Section Navigation Pills */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-800 pb-3">
        <div className="flex flex-wrap gap-1.5" role="group" aria-label="Unlock categories">
          {SECTIONS.map((s) => (
            <button
              key={s.id}
              type="button"
              aria-pressed={section === s.id}
              onClick={() => {
                setSection(s.id);
                setSearch("");
              }}
              className={`rounded-md px-2.5 py-1.5 text-xs font-semibold transition ${
                section === s.id
                  ? "bg-amber-500/20 text-amber-200 ring-1 ring-amber-500/50"
                  : "border border-slate-800 bg-slate-900/70 text-slate-400 hover:bg-slate-800 hover:text-slate-100"
              }`}
            >
              {s.label}
            </button>
          ))}
        </div>

        {(section === "shop" ||
          section === "quests_pets" ||
          section === "hunting" ||
          section === "mastery") && (
          <div role="search" className="relative">
            <Search
              className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-slate-500"
              aria-hidden="true"
            />
            <label htmlFor="unlocks-search" className="visually-hidden">
              Filter unlocks
            </label>
            <input
              id="unlocks-search"
              type="search"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Filter…"
              className="w-48 rounded-md border border-slate-700 bg-slate-950 py-1 pr-2.5 pl-8 text-xs text-slate-100 placeholder:text-slate-500"
            />
          </div>
        )}
      </div>

      {/* 1. Skills & Levels */}
      {section === "skills" && (
        <div className="space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-3">
              <span className="text-xs text-slate-400">
                Live skill cap: <strong className="text-slate-200">Lv {MAX_LIVE_SKILL_LEVEL}</strong>. Extra XP is retained.
              </span>
              <label className="inline-flex items-center gap-1.5 text-xs text-slate-300">
                <input
                  type="checkbox"
                  checked={profile.is_demo}
                  onChange={(e) => onChangeProfile({ ...profile, is_demo: e.target.checked })}
                />
                <span>Demo Mode</span>
              </label>
            </div>
            <div className="flex flex-wrap gap-1.5">
              <button
                type="button"
                onClick={() => setAllSkillLevels(1)}
                className="rounded border border-slate-700 bg-slate-900 px-2.5 py-1 text-xs text-slate-300 hover:bg-slate-800"
              >
                Reset All to 1
              </button>
              <button
                type="button"
                onClick={() => setAllSkillLevels(MAX_LIVE_SKILL_LEVEL)}
                className="rounded border border-slate-700 bg-slate-900 px-2.5 py-1 text-xs text-slate-300 hover:bg-slate-800"
              >
                Set All {MAX_LIVE_SKILL_LEVEL}
              </button>
            </div>
          </div>

          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
            {catalog.skills.map((skill) => {
              const prog =
                profile.skills[skill.id] ??
                (skill.id === "MelvorBase:Hitpoints"
                  ? { level: 10, xp: 1154 }
                  : { level: 1, xp: 0 });
              const levelInputId = `skill-level-${skill.id}`;
              const xpInputId = `skill-xp-${skill.id}`;
              return (
                <div
                  key={skill.id}
                  className="flex flex-col gap-2 rounded-lg border border-slate-800 bg-slate-900/70 p-3"
                >
                  <div className="flex items-center gap-2.5">
                    <GameIcon iconUrl={skill.icon_url} label={skill.display_name} size={24} decorative />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-xs font-semibold text-slate-100">
                        {skill.display_name}
                      </div>
                      <div className="text-[10px] text-slate-500">
                        {skill.is_combat ? "Combat" : (skill.category ?? "Skill")}
                      </div>
                    </div>
                  </div>
                  <div className="grid grid-cols-2 gap-2">
                    <div>
                      <label htmlFor={levelInputId} className="block text-[10px] text-slate-400">
                        Level
                      </label>
                      <DraftNumberInput
                        id={levelInputId}
                        aria-label={`${skill.display_name} level`}
                        min={1}
                        max={MAX_LIVE_SKILL_LEVEL}
                        value={prog.level}
                        onCommit={(lvl) => updateSkill(skill.id, { level: lvl })}
                        className="mt-0.5 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
                      />
                    </div>
                    <div>
                      <label htmlFor={xpInputId} className="block text-[10px] text-slate-400">
                        XP
                      </label>
                      <DraftNumberInput
                        id={xpInputId}
                        aria-label={`${skill.display_name} XP`}
                        min={0}
                        step="any"
                        integer={false}
                        value={formatFloatInputValue(prog.xp)}
                        onCommit={(xp) => updateSkill(skill.id, { xp })}
                        className="mt-0.5 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
                      />
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* 2. Hunting Journal */}
      {section === "hunting" && (
        <div className="space-y-3">
          <p className="text-xs text-slate-400">
            Configure per-animal Hunting Journal proficiency (levels 1–{HUNTING_JOURNAL_LEVEL_CAP})
            used by Hunting tracking/trapping modifiers and mid-run dynamic leveling.
          </p>
          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
            {catalog.hunting_animals
              .filter(
                (a) =>
                  !normalizedQuery ||
                  a.display_name.toLowerCase().includes(normalizedQuery) ||
                  a.location.toLowerCase().includes(normalizedQuery),
              )
              .map((animal) => {
                const entry = profile.hunting_journal[animal.id] ?? {
                  discovered: false,
                  journal_level: 1,
                  journal_xp: 0,
                };
                const hasProgress =
                  entry.discovered || entry.journal_level > 1 || entry.journal_xp > 0;
                const reqEval = evaluateRequirementsLocal(animal.requirements, profile, catalog);
                if (!reqEval.unlocked && !previewLocked && !hasProgress) return null;
                return (
                  <div
                    key={animal.id}
                    className={`space-y-2 rounded-lg border p-3 ${
                      reqEval.unlocked
                        ? "border-slate-800 bg-slate-900/70"
                        : "border-amber-500/35 bg-amber-500/5"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2">
                        <GameIcon
                          iconUrl={animal.icon_url}
                          label={animal.display_name}
                          size={24}
                          decorative
                        />
                        <div className="min-w-0">
                          <div className="truncate text-xs font-semibold text-slate-100">
                            {animal.display_name}
                          </div>
                          <div className="text-[10px] text-slate-400">
                            {shortEntityId(animal.location)}
                          </div>
                        </div>
                      </div>
                      {!reqEval.unlocked && (
                        <span
                          className="inline-flex items-center gap-1 rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-amber-300"
                          title={reqEval.reasons.join(", ")}
                        >
                          <Lock className="h-2.5 w-2.5" aria-hidden="true" />
                          Locked
                        </span>
                      )}
                    </div>

                    <div className="flex flex-wrap items-center gap-3">
                      <label className="inline-flex items-center gap-1.5 text-xs text-slate-300">
                        <input
                          type="checkbox"
                          checked={entry.discovered}
                          onChange={(e) =>
                            updateHuntingAnimal(animal.id, { discovered: e.target.checked })
                          }
                        />
                        <span>Discovered</span>
                      </label>

                      <div className="flex items-center gap-1.5">
                        <label
                          htmlFor={`hunting-lvl-${animal.id}`}
                          className="text-[11px] text-slate-400"
                        >
                          Journal Lv
                        </label>
                        <DraftNumberInput
                          id={`hunting-lvl-${animal.id}`}
                          aria-label={`${animal.display_name} journal level`}
                          min={1}
                          max={HUNTING_JOURNAL_LEVEL_CAP}
                          value={entry.journal_level}
                          onCommit={(lvl) =>
                            updateHuntingAnimal(animal.id, {
                              journal_level: lvl,
                              discovered: true,
                            })
                          }
                          className="w-16 rounded border border-slate-700 bg-slate-950 px-2 py-0.5 text-xs text-slate-100 tabular-nums"
                        />
                      </div>

                      <div className="flex items-center gap-1.5">
                        <label
                          htmlFor={`hunting-xp-${animal.id}`}
                          className="text-[11px] text-slate-400"
                        >
                          XP
                        </label>
                        <DraftNumberInput
                          id={`hunting-xp-${animal.id}`}
                          aria-label={`${animal.display_name} journal XP`}
                          min={0}
                          integer={false}
                          value={formatFloatInputValue(entry.journal_xp)}
                          onCommit={(xp) =>
                            updateHuntingAnimal(animal.id, {
                              journal_xp: xp,
                              ...(xp > 0 ? { discovered: true } : {}),
                            })
                          }
                          className="w-20 rounded border border-slate-700 bg-slate-950 px-2 py-0.5 text-xs text-slate-100 tabular-nums"
                        />
                      </div>
                    </div>
                  </div>
                );
              })}
          </div>
        </div>
      )}

      {/* 3. Agility Techniques & Shortcuts */}
      {section === "agility" && (
        <div className="space-y-4">
          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
            {catalog.agility_techniques.map((tech) => {
              const prog = profile.agility_techniques[tech.id] ?? { level: 1, xp: 0 };
              const hasProgress = prog.level > 1 || prog.xp > 0;
              const reqEval = evaluateRequirementsLocal(tech.unlock_requirements, profile, catalog);
              if (!reqEval.unlocked && !previewLocked && !hasProgress) return null;
              return (
                <div
                  key={tech.id}
                  className={`space-y-2 rounded-lg border p-3 ${
                    reqEval.unlocked
                      ? "border-slate-800 bg-slate-900/70"
                      : "border-amber-500/35 bg-amber-500/5"
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <GameIcon
                        iconUrl={tech.icon_url}
                        label={tech.display_name}
                        size={22}
                        decorative
                      />
                      <div>
                        <div className="text-xs font-semibold text-slate-100">
                          {tech.display_name}
                        </div>
                        <div className="text-[10px] text-slate-400">Cap Lv {tech.level_cap}</div>
                      </div>
                    </div>
                    {!reqEval.unlocked && (
                      <span className="rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] text-amber-300">
                        Locked
                      </span>
                    )}
                  </div>
                  <div className="grid grid-cols-2 gap-2">
                    <div>
                      <label
                        htmlFor={`agil-tech-lvl-${tech.id}`}
                        className="block text-[10px] text-slate-400"
                      >
                        Level
                      </label>
                      <DraftNumberInput
                        id={`agil-tech-lvl-${tech.id}`}
                        aria-label={`${tech.display_name} technique level`}
                        min={1}
                        max={tech.level_cap}
                        value={prog.level}
                        onCommit={(lvl) => updateAgilityTechnique(tech.id, { level: lvl })}
                        className="mt-0.5 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
                      />
                    </div>
                    <div>
                      <label
                        htmlFor={`agil-tech-xp-${tech.id}`}
                        className="block text-[10px] text-slate-400"
                      >
                        XP
                      </label>
                      <DraftNumberInput
                        id={`agil-tech-xp-${tech.id}`}
                        aria-label={`${tech.display_name} technique XP`}
                        min={0}
                        integer={false}
                        value={formatFloatInputValue(prog.xp)}
                        onCommit={(xp) => updateAgilityTechnique(tech.id, { xp })}
                        className="mt-0.5 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
                      />
                    </div>
                  </div>
                </div>
              );
            })}
          </div>

          {catalog.agility_courses.length > 0 && (
            <div className="grid grid-cols-1 gap-3 rounded-lg border border-slate-800 bg-slate-900/50 p-3.5 sm:grid-cols-2">
              <div>
                <label htmlFor="active-agility-course" className="block text-xs text-slate-400">
                  Active Agility Course
                </label>
                <select
                  id="active-agility-course"
                  value={profile.active_agility_course ?? ""}
                  onChange={(e) => {
                    const courseId = e.target.value || null;
                    const course = catalog.agility_courses.find((c) => c.id === courseId);
                    onChangeProfile({
                      ...profile,
                      active_agility_course: courseId,
                      active_agility_path: course?.paths[0]?.id ?? null,
                    });
                  }}
                  className="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100"
                >
                  <option value="">None</option>
                  {catalog.agility_courses
                    .map((c) => ({
                      c,
                      unlocked: evaluateRequirementsLocal(c.requirements, profile, catalog)
                        .unlocked,
                    }))
                    .filter(
                      ({ c, unlocked }) =>
                        unlocked || previewLocked || c.id === profile.active_agility_course,
                    )
                    .map(({ c, unlocked }) => (
                      <option key={c.id} value={c.id}>
                        {c.display_name}
                        {unlocked ? "" : " [Locked]"}
                      </option>
                    ))}
                </select>
              </div>
              <div>
                <label htmlFor="active-agility-path" className="block text-xs text-slate-400">
                  Active Course Path
                </label>
                <select
                  id="active-agility-path"
                  value={profile.active_agility_path ?? ""}
                  onChange={(e) =>
                    onChangeProfile({
                      ...profile,
                      active_agility_path: e.target.value || null,
                    })
                  }
                  className="mt-1 w-full rounded border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100"
                >
                  <option value="">None</option>
                  {(
                    catalog.agility_courses.find((c) => c.id === profile.active_agility_course)
                      ?.paths ?? []
                  ).map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.display_name}
                    </option>
                  ))}
                </select>
              </div>
            </div>
          )}

          {catalog.agility_obstacles.some((o) => o.has_shortcut) && (
            <div className="space-y-2">
              <h3 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
                Unlocked Obstacle Shortcuts
              </h3>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
                {catalog.agility_obstacles
                  .filter((o) => o.has_shortcut)
                  .map((obs) => {
                    const checked = profile.agility_shortcuts.includes(obs.id);
                    return (
                      <label
                        key={obs.id}
                        className="flex items-center gap-2 rounded border border-slate-800 bg-slate-900/60 px-3 py-2 text-xs text-slate-200"
                      >
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={(e) =>
                            onChangeProfile({
                              ...profile,
                              agility_shortcuts: toggleInList(
                                profile.agility_shortcuts,
                                obs.id,
                                e.target.checked,
                              ),
                            })
                          }
                        />
                        <span>{obs.display_name}</span>
                      </label>
                    );
                  })}
              </div>
            </div>
          )}
        </div>
      )}

      {/* 4. Astrology */}
      {section === "astrology" && (
        <div className="space-y-4">
          {/* Active Astrology Bonus Event (Aurora, Blue Moon, Blood Moon) */}
          {(catalog.astrology_bonuses_events?.length ?? 0) > 0 && (
            <div className="space-y-2.5 rounded-lg border border-slate-800 bg-slate-900/70 p-3.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h3 className="text-xs font-semibold text-slate-100">
                    Active Astrology Bonus Event
                  </h3>
                  <p className="text-[11px] text-slate-400">
                    Simulate an activated Aurora (non-combat interval), Blue Moon (darkness &amp;
                    combat XP), or Blood Moon (spawn speed) with remaining charges.
                  </p>
                </div>
                {profile.active_astrology_bonus_event && (
                  <button
                    type="button"
                    onClick={() =>
                      onChangeProfile({
                        ...profile,
                        active_astrology_bonus_event: null,
                      })
                    }
                    className="rounded border border-slate-700 bg-slate-800 px-2 py-1 text-[11px] text-slate-300 hover:bg-slate-700"
                  >
                    Clear Event
                  </button>
                )}
              </div>
              <div className="flex flex-wrap items-center gap-3">
                <select
                  aria-label="Active Astrology bonus event"
                  value={profile.active_astrology_bonus_event?.event_id ?? ""}
                  onChange={(e) => {
                    const eventId = e.target.value;
                    if (!eventId) {
                      onChangeProfile({ ...profile, active_astrology_bonus_event: null });
                      return;
                    }
                    const def = catalog.astrology_bonuses_events?.find((x) => x.id === eventId);
                    onChangeProfile({
                      ...profile,
                      active_astrology_bonus_event: {
                        event_id: eventId,
                        charges_left: def?.charges ?? 100,
                        is_activated: true,
                      },
                    });
                  }}
                  className="rounded border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100"
                >
                  <option value="">None</option>
                  {(catalog.astrology_bonuses_events ?? [])
                    .map((ev) => ({
                      ev,
                      unlocked: evaluateRequirementsLocal(ev.requirements, profile, catalog)
                        .unlocked,
                    }))
                    .filter(
                      ({ ev, unlocked }) =>
                        unlocked ||
                        previewLocked ||
                        ev.id === profile.active_astrology_bonus_event?.event_id,
                    )
                    .map(({ ev, unlocked }) => (
                      <option key={ev.id} value={ev.id}>
                        {ev.display_name} ({ev.charges} base charges)
                        {unlocked ? "" : " [Locked]"}
                      </option>
                    ))}
                </select>

                {profile.active_astrology_bonus_event && (
                  <>
                    <label className="flex items-center gap-1.5 text-xs text-slate-200">
                      <input
                        type="checkbox"
                        checked={profile.active_astrology_bonus_event.is_activated}
                        onChange={(e) =>
                          onChangeProfile({
                            ...profile,
                            active_astrology_bonus_event: {
                              ...profile.active_astrology_bonus_event!,
                              is_activated: e.target.checked,
                            },
                          })
                        }
                      />
                      Activated
                    </label>
                    <div className="flex items-center gap-1.5">
                      <label htmlFor="astro-bonus-charges" className="text-[11px] text-slate-400">
                        Charges Left
                      </label>
                      <DraftNumberInput
                        id="astro-bonus-charges"
                        aria-label="Active Astrology bonus event charges left"
                        min={1}
                        max={10000}
                        value={profile.active_astrology_bonus_event.charges_left}
                        onCommit={(charges_left) =>
                          onChangeProfile({
                            ...profile,
                            active_astrology_bonus_event: {
                              ...profile.active_astrology_bonus_event!,
                              charges_left,
                            },
                          })
                        }
                        className="w-20 rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
                      />
                    </div>
                  </>
                )}
              </div>
            </div>
          )}

          {/* Active Rare Skill Auroras (16 Skills) */}
          {(catalog.rare_bonuses_events?.length ?? 0) > 0 && (
            <div className="space-y-2.5 rounded-lg border border-slate-800 bg-slate-900/70 p-3.5">
              <div>
                <h3 className="text-xs font-semibold text-slate-100">
                  Active Skill Auroras (Rare Bonus Events)
                </h3>
                <p className="text-[11px] text-slate-400">
                  Each active Skill Aurora drains 1 charge per minute (60s) of active skill/combat
                  time.
                </p>
              </div>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
                {(catalog.rare_bonuses_events ?? []).map((ev) => {
                  const skillKey = ev.skill_id ?? ev.id;
                  const reqEval = evaluateRequirementsLocal(ev.requirements, profile, catalog);
                  const active = profile.active_rare_bonus_events?.[skillKey];
                  const isChecked = Boolean(
                    active && active.event_id === ev.id && active.is_activated && active.charges_left > 0,
                  );
                  if (!reqEval.unlocked && !previewLocked && !isChecked) return null;
                  return (
                    <div
                      key={ev.id}
                      className={`flex items-center justify-between gap-2 rounded border px-2.5 py-2 text-xs ${
                        isChecked
                          ? "border-sky-500/50 bg-sky-500/10"
                          : reqEval.unlocked
                            ? "border-slate-800 bg-slate-950/60"
                            : "border-amber-500/35 bg-amber-500/5"
                      }`}
                    >
                      <label className="flex min-w-0 flex-1 items-center gap-2 text-slate-200">
                        <input
                          type="checkbox"
                          checked={isChecked}
                          onChange={(e) => {
                            const nextMap = { ...(profile.active_rare_bonus_events ?? {}) };
                            if (e.target.checked) {
                              nextMap[skillKey] = {
                                event_id: ev.id,
                                charges_left:
                                  active && active.event_id === ev.id && active.charges_left > 0
                                    ? active.charges_left
                                    : ev.charges,
                                is_activated: true,
                              };
                            } else {
                              delete nextMap[skillKey];
                            }
                            onChangeProfile({
                              ...profile,
                              active_rare_bonus_events: nextMap,
                            });
                          }}
                        />
                        <GameIcon iconUrl={ev.icon_url} label={ev.display_name} size={18} decorative />
                        <span className="truncate font-medium">
                          {ev.display_name}
                          {!reqEval.unlocked && (
                            <span className="ml-1 text-[10px] text-amber-300">[Locked]</span>
                          )}
                        </span>
                      </label>
                      {isChecked && active && (
                        <DraftNumberInput
                          aria-label={`${ev.display_name} charges left`}
                          min={1}
                          max={10000}
                          value={active.charges_left}
                          onCommit={(charges_left) => {
                            const nextMap = { ...(profile.active_rare_bonus_events ?? {}) };
                            nextMap[skillKey] = {
                              ...active,
                              charges_left,
                            };
                            onChangeProfile({
                              ...profile,
                              active_rare_bonus_events: nextMap,
                            });
                          }}
                          className="w-16 rounded border border-slate-700 bg-slate-950 px-1.5 py-0.5 text-right text-[11px] text-slate-100 tabular-nums"
                        />
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
          {catalog.astrology_constellations.map((c) => {
            const state = profile.astrology_constellations[c.id] ?? {
              knowledge: 0,
              unlocked_minor_nodes: [],
              unlocked_major_nodes: [],
            };
            const hasProgress =
              state.knowledge > 0 ||
              state.unlocked_minor_nodes.length > 0 ||
              state.unlocked_major_nodes.length > 0;
            const reqEval = evaluateRequirementsLocal(c.requirements, profile, catalog);
            if (!reqEval.unlocked && !previewLocked && !hasProgress) return null;
            return (
              <div
                key={c.id}
                className={`space-y-3 rounded-lg border p-3.5 ${
                  reqEval.unlocked
                    ? "border-slate-800 bg-slate-900/70"
                    : "border-amber-500/35 bg-amber-500/5"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <GameIcon iconUrl={c.icon_url} label={c.display_name} size={24} decorative />
                    <span className="text-sm font-semibold text-slate-100">{c.display_name}</span>
                  </div>
                  <div className="flex items-center gap-2">
                    <label htmlFor={`astro-k-${c.id}`} className="text-[11px] text-slate-400">
                      Knowledge
                    </label>
                    <DraftNumberInput
                      id={`astro-k-${c.id}`}
                      aria-label={`${c.display_name} knowledge`}
                      min={0}
                      integer={false}
                      value={formatFloatInputValue(state.knowledge)}
                      onCommit={(knowledge) =>
                        updateConstellation(c.id, (cur) => ({ ...cur, knowledge }))
                      }
                      className="w-24 rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
                    />
                  </div>
                </div>

                {c.minor_nodes.length > 0 && (
                  <div className="space-y-1.5">
                    <div className="text-[11px] font-semibold text-slate-400">Minor Stars</div>
                    <div className="space-y-1">
                      {c.minor_nodes.map((nodeId, idx) => {
                        const node = astrologyNodeMap.get(nodeId);
                        const checked = state.unlocked_minor_nodes.includes(nodeId);
                        const nodeReq = node
                          ? evaluateRequirementsLocal(node.unlock_requirements, profile, catalog)
                          : { unlocked: true, reasons: [] };
                        if (!nodeReq.unlocked && !previewLocked && !checked) return null;
                        const threshold = c.minor_node_unlock_knowledge[idx];
                        return (
                          <label
                            key={nodeId}
                            className="flex items-start gap-2 rounded bg-slate-950/60 px-2.5 py-1.5 text-xs text-slate-200"
                          >
                            <input
                              type="checkbox"
                              checked={checked}
                              onChange={(e) =>
                                updateConstellation(c.id, (cur) => ({
                                  ...cur,
                                  unlocked_minor_nodes: toggleInList(
                                    cur.unlocked_minor_nodes,
                                    nodeId,
                                    e.target.checked,
                                  ),
                                }))
                              }
                            />
                            <span className="flex-1">
                              <span className="font-medium">
                                {node?.display_name ?? shortEntityId(nodeId)}
                              </span>
                              {!nodeReq.unlocked && (
                                <span className="ml-1.5 text-[10px] text-amber-300">[Locked]</span>
                              )}
                              {threshold != null && (
                                <span className="ml-1.5 text-[10px] text-slate-400 tabular-nums">
                                  ({threshold} Knowledge)
                                </span>
                              )}
                              {node?.description && (
                                <span className="block text-[11px] text-slate-400">
                                  {node.description}
                                </span>
                              )}
                            </span>
                          </label>
                        );
                      })}
                    </div>
                  </div>
                )}

                {c.major_nodes.length > 0 && (
                  <div className="space-y-1.5">
                    <div className="text-[11px] font-semibold text-amber-300">Major Star Nodes</div>
                    <div className="space-y-1">
                      {c.major_nodes.map((nodeId) => {
                        const node = astrologyNodeMap.get(nodeId);
                        const checked = state.unlocked_major_nodes.includes(nodeId);
                        const nodeReq = node
                          ? evaluateRequirementsLocal(node.unlock_requirements, profile, catalog)
                          : { unlocked: true, reasons: [] };
                        if (!nodeReq.unlocked && !previewLocked && !checked) return null;
                        return (
                          <label
                            key={nodeId}
                            className="flex items-start gap-2 rounded border border-amber-500/20 bg-amber-500/5 px-2.5 py-1.5 text-xs text-slate-200"
                          >
                            <input
                              type="checkbox"
                              checked={checked}
                              onChange={(e) =>
                                updateConstellation(c.id, (cur) => ({
                                  ...cur,
                                  unlocked_major_nodes: toggleInList(
                                    cur.unlocked_major_nodes,
                                    nodeId,
                                    e.target.checked,
                                  ),
                                }))
                              }
                            />
                            <span className="flex-1">
                              <span className="font-medium text-amber-200">
                                {node?.display_name ?? shortEntityId(nodeId)}
                              </span>
                              {!nodeReq.unlocked && (
                                <span className="ml-1.5 text-[10px] text-amber-300">[Locked]</span>
                              )}
                              {node?.description && (
                                <span className="block text-[11px] text-slate-400">
                                  {node.description}
                                </span>
                              )}
                            </span>
                          </label>
                        );
                      })}
                    </div>
                  </div>
                )}
              </div>
            );
          })}
          </div>
        </div>
      )}

      {/* 5. Shop Purchases */}
      {section === "shop" && (
        <div className="space-y-3">
          <div className="flex flex-wrap items-center gap-2">
            <label htmlFor="shop-cat-filter" className="text-xs text-slate-400">
              Category
            </label>
            <select
              id="shop-cat-filter"
              value={shopCategory}
              onChange={(e) => setShopCategory(e.target.value)}
              className="rounded border border-slate-700 bg-slate-950 px-2.5 py-1 text-xs text-slate-100"
            >
              <option value="all">All Categories</option>
              {catalog.shop_categories.map((cat) => (
                <option key={cat.id} value={cat.id}>
                  {cat.display_name}
                </option>
              ))}
            </select>
          </div>

          <p className="text-xs text-slate-400">
            Record purchases already made. Available means requirements are met, regardless of cost.
          </p>
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
            {catalog.shop_purchases
              .filter((sp) => shopCategory === "all" || sp.category_id === shopCategory)
              .filter(
                (sp) =>
                  !normalizedQuery ||
                  sp.display_name.toLowerCase().includes(normalizedQuery) ||
                  (sp.description ?? "").toLowerCase().includes(normalizedQuery),
              )
              .map((sp) => {
                const reqEval = evaluateRequirementsLocal(sp.requirements, profile, catalog);
                const count = profile.shop_purchases[sp.id] ?? 0;
                if (!count && !reqEval.unlocked && !previewLocked) return null;
                const isSingle = sp.default_buy_limit === 1;
                const atLimit = sp.default_buy_limit > 0 && count >= sp.default_buy_limit;
                const status = count === 0
                  ? reqEval.unlocked ? "Available" : "Locked"
                  : isSingle ? "Purchased"
                  : `Purchased ${count}${sp.default_buy_limit > 0 ? `/${sp.default_buy_limit}` : ""}`;
                return (
                  <div
                    key={sp.id}
                    className={`flex items-start justify-between gap-2 rounded-lg border p-2.5 ${
                      reqEval.unlocked
                        ? "border-slate-800 bg-slate-900/70"
                        : "border-amber-500/35 bg-amber-500/5"
                    }`}
                  >
                    <div className="flex min-w-0 items-start gap-2">
                      <GameIcon
                        iconUrl={sp.icon_url}
                        label={sp.display_name}
                        size={22}
                        decorative
                      />
                      <div className="min-w-0">
                        <div className="truncate text-xs font-semibold text-slate-100">
                          {sp.display_name}
                        </div>
                        <div className={count ? "text-xs text-emerald-400" : "text-xs text-slate-400"}>
                          {status}
                          {count > 0 && !atLimit && reqEval.unlocked && " · More available"}
                        </div>
                        {!reqEval.unlocked && (
                          <div className="text-[11px] text-amber-400">
                            Requirements unmet · {reqEval.reasons.join(", ")}
                          </div>
                        )}
                        {sp.description && (
                          <div className="line-clamp-2 text-[11px] text-slate-400">
                            {sp.description}
                          </div>
                        )}
                      </div>
                    </div>

                    {isSingle ? (
                      <input
                        type="checkbox"
                        aria-label={`Purchased ${sp.display_name}`}
                        checked={count > 0}
                        onChange={(e) => {
                          const next = { ...profile.shop_purchases };
                          if (e.target.checked) next[sp.id] = 1;
                          else delete next[sp.id];
                          onChangeProfile({ ...profile, shop_purchases: next });
                        }}
                      />
                    ) : (
                      <DraftNumberInput
                        aria-label={`${sp.display_name} count`}
                        min={0}
                        max={sp.default_buy_limit > 0 ? sp.default_buy_limit : 0xffff_ffff}
                        value={count}
                        onCommit={(qty) => {
                          const next = { ...profile.shop_purchases };
                          if (qty > 0) next[sp.id] = qty;
                          else delete next[sp.id];
                          onChangeProfile({ ...profile, shop_purchases: next });
                        }}
                        className="w-16 shrink-0 rounded border border-slate-700 bg-slate-950 px-2 py-0.5 text-xs text-slate-100 tabular-nums"
                      />
                    )}
                  </div>
                );
              })}
          </div>
        </div>
      )}

      {/* 6. Mastery Guild */}
      {section === "mastery" && (
        <div className="space-y-4">
          <div className="flex items-center gap-2">
            <label htmlFor="mastery-skill-filter" className="text-xs text-slate-400">
              Skill
            </label>
            <select
              id="mastery-skill-filter"
              value={masterySkillFilter}
              onChange={(e) => setMasterySkillFilter(e.target.value)}
              className="rounded border border-slate-700 bg-slate-950 px-2.5 py-1 text-xs text-slate-100"
            >
              <option value="all">All Skills</option>
              {catalog.skills.map((s) => (
                <option key={s.id} value={s.id}>
                  {s.display_name}
                </option>
              ))}
            </select>
          </div>

          <div className="space-y-2">
            <h3 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
              Mastery Guild Ranks
            </h3>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
              {catalog.mastery_guild_ranks
                .filter(
                  (r) => masterySkillFilter === "all" || r.skill_id === masterySkillFilter,
                )
                .filter(
                  (r) => !normalizedQuery || r.display_name.toLowerCase().includes(normalizedQuery),
                )
                .map((rank) => {
                  const sid = rank.skill_id ?? "MelvorBase:Global";
                  const unlocked = (profile.mastery_guild_ranks[sid] ?? []).includes(rank.id);
                  const pctDisplay =
                    rank.point_percent_required <= 1
                      ? Math.round(rank.point_percent_required * 100)
                      : rank.point_percent_required;
                  return (
                    <label
                      key={rank.id}
                      className="flex items-center justify-between gap-2 rounded-lg border border-slate-800 bg-slate-900/70 px-3 py-2 text-xs text-slate-200"
                    >
                      <span className="flex items-center gap-2">
                        <input
                          type="checkbox"
                          checked={unlocked}
                          onChange={(e) => {
                            const cur = profile.mastery_guild_ranks[sid] ?? [];
                            onChangeProfile({
                              ...profile,
                              mastery_guild_ranks: {
                                ...profile.mastery_guild_ranks,
                                [sid]: toggleInList(cur, rank.id, e.target.checked),
                              },
                            });
                          }}
                        />
                        <span>{rank.display_name}</span>
                      </span>
                      <span className="text-[11px] text-slate-400 tabular-nums">
                        {pctDisplay}%
                      </span>
                    </label>
                  );
                })}
            </div>
          </div>

          <div className="space-y-2">
            <h3 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
              Mastery Guild Bonuses
            </h3>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
              {catalog.mastery_guild_bonuses
                .filter(
                  (b) => masterySkillFilter === "all" || b.skill_id === masterySkillFilter,
                )
                .filter(
                  (b) =>
                    !normalizedQuery ||
                    b.display_name.toLowerCase().includes(normalizedQuery) ||
                    (b.custom_description ?? "").toLowerCase().includes(normalizedQuery),
                )
                .map((bonus) => {
                  const reqEval = evaluateRequirementsLocal(bonus.requirements, profile, catalog);
                  const explicit = profile.mastery_guild_bonuses.includes(bonus.id);
                  const derivedActive = bonus.requirements.length > 0 && reqEval.unlocked;
                  if (!reqEval.unlocked && !previewLocked && !explicit) return null;
                  const isActive = explicit || derivedActive;
                  return (
                    <label
                      key={bonus.id}
                      className={`flex items-start gap-2 rounded-lg border px-3 py-2 text-xs ${
                        reqEval.unlocked
                          ? "border-slate-800 bg-slate-900/70 text-slate-200"
                          : "border-amber-500/35 bg-amber-500/5 text-amber-200"
                      }`}
                    >
                      <input
                        type="checkbox"
                        checked={isActive}
                        disabled={derivedActive && !explicit}
                        title={
                          derivedActive && !explicit
                            ? "Auto-active because all Mastery Guild requirements are met"
                            : undefined
                        }
                        onChange={(e) =>
                          onChangeProfile({
                            ...profile,
                            mastery_guild_bonuses: toggleInList(
                              profile.mastery_guild_bonuses,
                              bonus.id,
                              e.target.checked,
                            ),
                          })
                        }
                      />
                      <span>
                        <span className="font-medium">{bonus.display_name}</span>
                        {derivedActive && (
                          <span className="ml-1.5 rounded bg-emerald-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-300">
                            Auto-active
                          </span>
                        )}
                        {!reqEval.unlocked && (
                          <span className="ml-1.5 text-[10px] text-amber-300">[Locked]</span>
                        )}
                        {bonus.custom_description && (
                          <span className="block text-[11px] text-slate-400">
                            {bonus.custom_description}
                          </span>
                        )}
                      </span>
                    </label>
                  );
                })}
            </div>
          </div>
        </div>
      )}

      {/* 7. Quests & Pets */}
      {section === "quests_pets" && (
        <div className="grid grid-cols-1 gap-5 lg:grid-cols-2">
          <div className="space-y-2">
            <h3 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
              Completed Quests ({profile.completed_quests.length}/{catalog.quests.length})
            </h3>
            <div className="max-h-96 space-y-1.5 overflow-y-auto pr-1">
              {catalog.quests
                .filter(
                  (q) => !normalizedQuery || q.display_name.toLowerCase().includes(normalizedQuery),
                )
                .map((quest) => {
                  const done = profile.completed_quests.includes(quest.id);
                  const claimable = Boolean(profile.claimable_quests?.includes(quest.id));
                  const reqEval = evaluateRequirementsLocal(quest.requirements, profile, catalog);
                  if (!reqEval.unlocked && !previewLocked && !done && !claimable) return null;
                  return (
                    <label
                      key={quest.id}
                      className="flex items-center justify-between gap-2 rounded-lg border border-slate-800 bg-slate-900/70 px-3 py-2 text-xs text-slate-200"
                    >
                      <span className="flex items-center gap-2">
                        <input
                          type="checkbox"
                          checked={done}
                          onChange={(e) => {
                            const nextActiveSteps = { ...profile.active_quest_steps };
                            const nextActiveProg = profile.active_quest_step_progress
                              ? { ...profile.active_quest_step_progress }
                              : undefined;
                            if (e.target.checked) {
                              delete nextActiveSteps[quest.id];
                              if (nextActiveProg) delete nextActiveProg[quest.id];
                            }
                            onChangeProfile({
                              ...profile,
                              ...(e.target.checked
                                ? {
                                    active_quest_steps: nextActiveSteps,
                                    ...(nextActiveProg
                                      ? { active_quest_step_progress: nextActiveProg }
                                      : {}),
                                  }
                                : {}),
                              ...(e.target.checked && profile.claimable_quests?.includes(quest.id)
                                ? { claimable_quests: profile.claimable_quests.filter((id) => id !== quest.id) }
                                : {}),
                              completed_quests: toggleInList(
                                profile.completed_quests,
                                quest.id,
                                e.target.checked,
                              ),
                            });
                          }}
                        />
                        <span className="font-medium">{quest.display_name}</span>
                        {profile.claimable_quests?.includes(quest.id) && (
                          <span className="text-violet-200">Check after claiming in game</span>
                        )}
                      </span>
                      {quest.category && (
                        <span className="text-[11px] text-slate-400">{quest.category}</span>
                      )}
                    </label>
                  );
                })}
            </div>
          </div>

          <div className="space-y-2">
            <h3 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
              Owned Pets ({profile.owned_pets.length}/{catalog.pets.length})
            </h3>
            <div className="max-h-96 space-y-1.5 overflow-y-auto pr-1">
              {catalog.pets
                .filter(
                  (p) =>
                    !normalizedQuery ||
                    p.display_name.toLowerCase().includes(normalizedQuery) ||
                    (p.description ?? "").toLowerCase().includes(normalizedQuery),
                )
                .map((pet) => {
                  const owned = profile.owned_pets.includes(pet.id);
                  return (
                    <label
                      key={pet.id}
                      className="flex items-start gap-2.5 rounded-lg border border-slate-800 bg-slate-900/70 px-3 py-2 text-xs text-slate-200"
                    >
                      <input
                        type="checkbox"
                        checked={owned}
                        onChange={(e) =>
                          onChangeProfile({
                            ...profile,
                            owned_pets: toggleInList(profile.owned_pets, pet.id, e.target.checked),
                          })
                        }
                      />
                      <GameIcon iconUrl={pet.icon_url} label={pet.display_name} size={22} decorative />
                      <span className="min-w-0 flex-1">
                        <span className="font-medium">{pet.display_name}</span>
                        {pet.description && (
                          <span className="block text-[11px] text-slate-400">{pet.description}</span>
                        )}
                      </span>
                    </label>
                  );
                })}
            </div>
          </div>
        </div>
      )}

      {/* 8. Farming */}
      {section === "farming" && (
        <div className="space-y-4">
          <div className="flex flex-wrap items-center gap-4 rounded-lg border border-slate-800 bg-slate-900/60 p-3 text-xs">
            <label className="inline-flex items-center gap-1.5 text-slate-200">
              <input
                type="checkbox"
                checked={profile.farming.default_water_plots}
                onChange={(e) =>
                  onChangeProfile({
                    ...profile,
                    farming: { ...profile.farming, default_water_plots: e.target.checked },
                  })
                }
              />
              <span>Water plots by default</span>
            </label>

            <label className="inline-flex items-center gap-1.5 text-slate-200">
              <input
                type="checkbox"
                checked={profile.farming.displace_global_buffs}
                onChange={(e) =>
                  onChangeProfile({
                    ...profile,
                    farming: { ...profile.farming, displace_global_buffs: e.target.checked },
                  })
                }
              />
              <span>Allow supply chains to displace global-buff plots</span>
            </label>

            <div className="flex items-center gap-1.5">
              <label htmlFor="farming-checkin-lag" className="text-slate-400">
                Manual check-in lag (h)
              </label>
              <DraftNumberInput
                id="farming-checkin-lag"
                min={0}
                step="0.25"
                integer={false}
                value={profile.farming.manual_checkin_lag_hours}
                onCommit={(lag) =>
                  onChangeProfile({
                    ...profile,
                    farming: {
                      ...profile.farming,
                      manual_checkin_lag_hours: lag,
                    },
                  })
                }
                className="w-20 rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
              />
            </div>
          </div>

          <div className="grid grid-cols-1 gap-2.5 lg:grid-cols-2">
            {catalog.farming_plots.map((plot) => {
              const reqEval = evaluateRequirementsLocal(plot.requirements, profile, catalog);
              const isUnlocked =
                profile.farming.unlocked_plots.includes(plot.id) ||
                profile.unlocked_farming_plots.includes(plot.id);
              if (!reqEval.unlocked && !previewLocked && !isUnlocked) return null;
              const assign = profile.farming.plot_assignments[plot.id];
              const plotCategory = farmingCategoryMap.get(plot.category);
              const canCompost = plotCategory ? plotCategory.can_compost : true;
              const canWater = plotCategory ? plotCategory.can_water : true;
              const matchingCrops = farmingRecipes
                .filter((r) => !r.category || r.category === plot.category)
                .map((crop) => ({
                  crop,
                  unlocked: evaluateRequirementsLocal(crop.requirements, profile, catalog).unlocked,
                }))
                .filter(
                  ({ crop, unlocked }) =>
                    unlocked || previewLocked || crop.id === assign?.recipe_id,
                );
              const plotToggles: Array<
                readonly [
                  "providing_bonuses" | "auto_plant" | "auto_harvest" | "auto_compost" | "auto_water",
                  string,
                ]
              > = [
                ["providing_bonuses", "Grown Bonus Active"],
                ["auto_plant", "Auto Plant"],
                ["auto_harvest", "Auto Harvest"],
                ...(canCompost ? ([["auto_compost", "Auto Compost"]] as const) : []),
                ...(canWater ? ([["auto_water", "Auto Water"]] as const) : []),
              ];
              return (
                <div
                  key={plot.id}
                  className="space-y-2 rounded-lg border border-slate-800 bg-slate-900/70 p-3 text-xs"
                >
                  <div className="flex items-center justify-between gap-2">
                    <label className="inline-flex items-center gap-2 font-semibold text-slate-100">
                      <input
                        type="checkbox"
                        checked={isUnlocked}
                        onChange={(e) => updateFarmingPlotUnlocked(plot.id, e.target.checked)}
                      />
                      <span>
                        {plot.display_name}
                        {!reqEval.unlocked && (
                          <span className="ml-1.5 text-[10px] text-amber-300">[Locked]</span>
                        )}
                      </span>
                    </label>
                    <span className="text-[11px] text-slate-400">
                      {shortEntityId(plot.category)}
                    </span>
                  </div>

                  {isUnlocked && (
                    <div className="space-y-2 border-t border-slate-800/80 pt-2">
                      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                        <div>
                          <label
                            htmlFor={`plot-crop-${plot.id}`}
                            className="block text-[10px] text-slate-400"
                          >
                            Planted Crop
                          </label>
                          <select
                            id={`plot-crop-${plot.id}`}
                            value={assign?.recipe_id ?? ""}
                            onChange={(e) =>
                              updateFarmingAssignment(plot.id, {
                                recipe_id: e.target.value || null,
                              })
                            }
                            className="mt-0.5 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100"
                          >
                            <option value="">Empty</option>
                            {matchingCrops.map(({ crop, unlocked }) => (
                              <option key={crop.id} value={crop.id}>
                                {crop.display_name}
                                {unlocked ? "" : " [Locked]"}
                              </option>
                            ))}
                          </select>
                          {assign?.crop && (
                            <p className="mt-1 text-[11px] text-slate-400">
                              At import · {importedCropStatus(assign.crop)}
                            </p>
                          )}
                        </div>

                        {canCompost && (
                          <div>
                            <label
                              htmlFor={`plot-compost-${plot.id}`}
                              className="block text-[10px] text-slate-400"
                            >
                              Compost
                            </label>
                            <select
                              id={`plot-compost-${plot.id}`}
                              value={assign?.compost_item_id ?? ""}
                              onChange={(e) =>
                                updateFarmingAssignment(plot.id, {
                                  compost_item_id: e.target.value || null,
                                })
                              }
                              className="mt-0.5 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100"
                            >
                              <option value="">None</option>
                              {compostItems.map((it) => (
                                <option key={it.id} value={it.id}>
                                  {it.display_name}
                                </option>
                              ))}
                            </select>
                          </div>
                        )}
                      </div>

                      <div className="flex flex-wrap gap-3 text-[11px] text-slate-300">
                        {plotToggles.map(([field, label]) => (
                          <label key={field} className="inline-flex items-center gap-1">
                            <input
                              type="checkbox"
                              checked={Boolean(assign?.[field])}
                              onChange={(e) =>
                                updateFarmingAssignment(plot.id, { [field]: e.target.checked })
                              }
                            />
                            <span>{label}</span>
                          </label>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* 9. Ranching */}
      {section === "ranching" && (
        <div className="space-y-4">
          <div className="flex flex-wrap items-center gap-4 rounded-lg border border-slate-800 bg-slate-900/60 p-3 text-xs">
            <label className="inline-flex items-center gap-1.5 text-slate-200">
              <input
                type="checkbox"
                checked={profile.ranching.displace_global_buffs}
                onChange={(e) =>
                  onChangeProfile({
                    ...profile,
                    ranching: { ...profile.ranching, displace_global_buffs: e.target.checked },
                  })
                }
              />
              <span>Allow supply chains to replace stocked animals, including variants with global bonuses</span>
            </label>
            <div className="flex items-center gap-1.5">
              <label htmlFor="ranching-checkin-lag" className="text-slate-400">
                Manual check-in lag (h)
              </label>
              <DraftNumberInput
                id="ranching-checkin-lag"
                min={0}
                step="0.25"
                integer={false}
                value={profile.ranching.manual_checkin_lag_hours}
                onCommit={(lag) =>
                  onChangeProfile({
                    ...profile,
                    ranching: {
                      ...profile.ranching,
                      manual_checkin_lag_hours: lag,
                    },
                  })
                }
                className="w-20 rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100 tabular-nums"
              />
            </div>
          </div>

          <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
            {catalog.ranching_lands.map((land) => {
              const reqEval = evaluateRequirementsLocal(land.requirements, profile, catalog);
              const unlocked =
                profile.ranching.unlocked_lands.includes(land.id) ||
                profile.unlocked_ranching_lands.includes(land.id);
              if (!reqEval.unlocked && !previewLocked && !unlocked) return null;
              const encAssign = profile.ranching.enclosures[land.id];
              const visibleEnclosures = catalog.ranching_enclosures
                .map((enc) => ({
                  enc,
                  unlocked: evaluateRequirementsLocal(enc.requirements, profile, catalog).unlocked,
                }))
                .filter(
                  ({ enc, unlocked: encUnlocked }) =>
                    encUnlocked || previewLocked || enc.id === encAssign?.enclosure_id,
                );
              return (
                <div
                  key={land.id}
                  className="space-y-2.5 rounded-lg border border-slate-800 bg-slate-900/70 p-3 text-xs"
                >
                  <div className="flex items-center justify-between gap-2">
                    <label className="inline-flex items-center gap-2 font-semibold text-slate-100">
                      <input
                        type="checkbox"
                        checked={unlocked}
                        onChange={(e) => updateRanchingLandUnlocked(land.id, e.target.checked)}
                      />
                      <GameIcon
                        iconUrl={land.icon_url}
                        label={land.display_name}
                        size={20}
                        decorative
                      />
                      <span>
                        {land.display_name}
                        {!reqEval.unlocked && (
                          <span className="ml-1.5 text-[10px] text-amber-300">[Locked]</span>
                        )}
                      </span>
                    </label>
                  </div>

                  {unlocked && (
                    <div className="space-y-2 border-t border-slate-800/80 pt-2">
                      <div>
                        <label
                          htmlFor={`ranch-enc-${land.id}`}
                          className="block text-[10px] text-slate-400"
                        >
                          Constructed Enclosure
                        </label>
                        <select
                          id={`ranch-enc-${land.id}`}
                          value={encAssign?.enclosure_id ?? ""}
                          onChange={(e) => {
                            const encId = e.target.value;
                            updateRanchingEnclosure(land.id, (cur) => {
                              if (!encId) return null;
                              const nextEncDef = catalog.ranching_enclosures.find(
                                (enc) => enc.id === encId,
                              );
                              const allowedSet =
                                nextEncDef && nextEncDef.animals.length > 0
                                  ? new Set(nextEncDef.animals)
                                  : null;
                              const filtered = (cur?.animals ?? []).filter(
                                (a) => !allowedSet || allowedSet.has(a.animal_id),
                              );
                              const limit = nextEncDef?.animal_limit ?? Infinity;
                              let remaining = limit;
                              const clampedAnimals: typeof filtered = [];
                              for (const slot of filtered) {
                                if (remaining <= 0) break;
                                const count = Math.min(Math.max(1, slot.count), remaining);
                                clampedAnimals.push({ ...slot, count });
                                remaining -= count;
                              }
                              return {
                                enclosure_id: encId,
                                active_upgrades: cur?.active_upgrades ?? [],
                                animals: clampedAnimals,
                                auto_buy_animals: (cur?.auto_buy_animals ?? []).filter(
                                  (id) => !allowedSet || allowedSet.has(id),
                                ),
                              };
                            });
                          }}
                          className="mt-0.5 w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100"
                        >
                          <option value="">None</option>
                          {visibleEnclosures.map(({ enc, unlocked: encUnlocked }) => (
                            <option key={enc.id} value={enc.id}>
                              {enc.display_name} (max {enc.animal_limit})
                              {encUnlocked ? "" : " [Locked]"}
                            </option>
                          ))}
                        </select>
                      </div>

                      {encAssign && catalog.ranching_enclosure_upgrades.length > 0 && (
                        <div className="flex flex-wrap gap-2">
                          {catalog.ranching_enclosure_upgrades
                            .map((upg) => ({
                              upg,
                              unlocked: evaluateRequirementsLocal(
                                upg.requirements,
                                profile,
                                catalog,
                              ).unlocked,
                            }))
                            .filter(
                              ({ upg, unlocked: upgUnlocked }) =>
                                upgUnlocked ||
                                previewLocked ||
                                encAssign.active_upgrades.includes(upg.id),
                            )
                            .map(({ upg, unlocked: upgUnlocked }) => (
                              <label
                                key={upg.id}
                                className="inline-flex items-center gap-1 text-[11px] text-slate-300"
                              >
                                <input
                                  type="checkbox"
                                  checked={encAssign.active_upgrades.includes(upg.id)}
                                  onChange={(e) =>
                                    updateRanchingEnclosure(land.id, (cur) =>
                                      cur
                                        ? {
                                            ...cur,
                                            active_upgrades: toggleInList(
                                              cur.active_upgrades,
                                              upg.id,
                                              e.target.checked,
                                            ),
                                          }
                                        : null,
                                    )
                                  }
                                />
                                <span>
                                  {upg.display_name}
                                  {upgUnlocked ? "" : " [Locked]"}
                                </span>
                              </label>
                            ))}
                        </div>
                      )}

                      {encAssign && (() => {
                        const encDef = catalog.ranching_enclosures.find(
                          (e) => e.id === encAssign.enclosure_id,
                        );
                        const limit = encDef?.animal_limit ?? 20;
                        const totalCount = encAssign.animals.reduce((s, a) => s + a.count, 0);
                        const encAnimals = catalog.ranching_animals
                          .filter(
                            (a) =>
                              !encDef ||
                              encDef.animals.length === 0 ||
                              encDef.animals.includes(a.id),
                          )
                          .map((a) => ({
                            animal: a,
                            unlocked: evaluateRequirementsLocal(a.requirements, profile, catalog)
                              .unlocked,
                          }));
                        const addableAnimals = encAnimals.filter(
                          ({ unlocked: aUnlocked }) => aUnlocked || previewLocked,
                        );
                        return (
                          <div className="space-y-1.5 border-t border-slate-800/70 pt-2">
                            <div className="flex items-center justify-between">
                              <span className="text-[10px] font-semibold text-slate-400">
                                Housed Animals ({totalCount}/{encDef?.animal_limit ?? "?"})
                              </span>
                              {addableAnimals.length > 0 && (
                                <button
                                  type="button"
                                  disabled={totalCount >= limit}
                                  onClick={() =>
                                    updateRanchingEnclosure(land.id, (cur) => {
                                      if (!cur) return null;
                                      const curTotal = cur.animals.reduce(
                                        (s, a) => s + a.count,
                                        0,
                                      );
                                      if (curTotal >= limit) return cur;
                                      return {
                                        ...cur,
                                        animals: [
                                          ...cur.animals,
                                          {
                                            animal_id: addableAnimals[0].animal.id,
                                            variant_id: null,
                                            count: 1,
                                          },
                                        ],
                                      };
                                    })
                                  }
                                  className="rounded border border-slate-700 bg-slate-800 px-2 py-0.5 text-[10px] font-medium text-slate-200 hover:bg-slate-700 disabled:cursor-not-allowed disabled:opacity-50"
                                >
                                  + Add Animal
                                </button>
                              )}
                            </div>

                            {encAssign.animals.map((slot, slotIdx) => {
                              const animalDef = catalog.ranching_animals.find(
                                (a) => a.id === slot.animal_id,
                              );
                              const rowAnimals = encAnimals.filter(
                                ({ animal, unlocked: aUnlocked }) =>
                                  aUnlocked || previewLocked || animal.id === slot.animal_id,
                              );
                              const variants = catalog.ranching_animal_variants
                                .filter(
                                  (v) =>
                                    !animalDef ||
                                    animalDef.variants.length === 0 ||
                                    animalDef.variants.includes(v.id),
                                )
                                .map((v) => ({
                                  variant: v,
                                  unlocked: evaluateRequirementsLocal(
                                    v.requirements,
                                    profile,
                                    catalog,
                                  ).unlocked,
                                }))
                                .filter(
                                  ({ variant, unlocked: vUnlocked }) =>
                                    vUnlocked || previewLocked || variant.id === slot.variant_id,
                                );
                              const otherRowsCount = totalCount - slot.count;
                              const rowMax = Math.max(1, limit - otherRowsCount);
                              return (
                                <div
                                  key={`${slot.animal_id}-${slot.variant_id ?? "base"}-${slotIdx}`}
                                  className="flex flex-wrap items-center gap-1.5 rounded bg-slate-950/70 p-1.5"
                                >
                                  <select
                                    aria-label={`Animal ${slotIdx + 1} species`}
                                    value={slot.animal_id}
                                    onChange={(e) => {
                                      const nextId = e.target.value;
                                      updateRanchingEnclosure(land.id, (cur) => {
                                        if (!cur) return null;
                                        const animals = [...cur.animals];
                                        animals[slotIdx] = {
                                          ...animals[slotIdx],
                                          animal_id: nextId,
                                          variant_id: null,
                                        };
                                        return { ...cur, animals };
                                      });
                                    }}
                                    className="rounded border border-slate-700 bg-slate-900 px-1.5 py-0.5 text-[11px] text-slate-100"
                                  >
                                    {rowAnimals.map(({ animal: a, unlocked: aUnlocked }) => (
                                      <option key={a.id} value={a.id}>
                                        {a.display_name}
                                        {aUnlocked ? "" : " [Locked]"}
                                      </option>
                                    ))}
                                  </select>

                                  {variants.length > 0 && (
                                    <select
                                      aria-label={`Animal ${slotIdx + 1} variant`}
                                      value={slot.variant_id ?? ""}
                                      onChange={(e) =>
                                        updateRanchingEnclosure(land.id, (cur) => {
                                          if (!cur) return null;
                                          const animals = [...cur.animals];
                                          animals[slotIdx] = {
                                            ...animals[slotIdx],
                                            variant_id: e.target.value || null,
                                          };
                                          return { ...cur, animals };
                                        })
                                      }
                                      className="rounded border border-slate-700 bg-slate-900 px-1.5 py-0.5 text-[11px] text-slate-100"
                                    >
                                      <option value="">Base</option>
                                      {variants.map(({ variant: v, unlocked: vUnlocked }) => (
                                        <option key={v.id} value={v.id}>
                                          {v.display_name}
                                          {vUnlocked ? "" : " [Locked]"}
                                        </option>
                                      ))}
                                    </select>
                                  )}

                                  <DraftNumberInput
                                    aria-label={`Animal ${slotIdx + 1} count`}
                                    min={1}
                                    max={rowMax}
                                    value={slot.count}
                                    onCommit={(count) =>
                                      updateRanchingEnclosure(land.id, (cur) => {
                                        if (!cur) return null;
                                        const animals = [...cur.animals];
                                        const others = cur.animals.reduce(
                                          (sum, a, idx) => (idx === slotIdx ? sum : sum + a.count),
                                          0,
                                        );
                                        const maxForRow = Math.max(1, limit - others);
                                        animals[slotIdx] = {
                                          ...animals[slotIdx],
                                          count: Math.min(Math.max(1, count), maxForRow),
                                        };
                                        return { ...cur, animals };
                                      })
                                    }
                                    className="w-14 rounded border border-slate-700 bg-slate-900 px-1.5 py-0.5 text-right text-[11px] text-slate-100 tabular-nums"
                                  />

                                  <button
                                    type="button"
                                    onClick={() =>
                                      updateRanchingEnclosure(land.id, (cur) =>
                                        cur
                                          ? {
                                              ...cur,
                                              animals: cur.animals.filter((_, i) => i !== slotIdx),
                                            }
                                          : null,
                                      )
                                    }
                                    className="ml-auto rounded px-1.5 py-0.5 text-[10px] text-rose-300 hover:bg-rose-500/15"
                                  >
                                    Remove
                                  </button>
                                </div>
                              );
                            })}
                          </div>
                        );
                      })()}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* 10. Slayer Master Block/Skip & Thieving Unlocks */}
      {section === "slayer_thieving" && (
        <div className="space-y-5">
          {catalog.slayer_masters.length > 0 && (
            <div className="space-y-3 rounded-lg border border-slate-800 bg-slate-900/60 p-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <h3 className="text-xs font-semibold tracking-wider text-slate-300 uppercase">
                  Slayer Master Block / Skip / Extend Rules
                </h3>
                <div className="flex items-center gap-2">
                  <label htmlFor="slayer-master-select" className="text-xs text-slate-400">
                    Master
                  </label>
                  <select
                    id="slayer-master-select"
                    value={activeMaster?.id ?? ""}
                    onChange={(e) => setSelectedSlayerMasterId(e.target.value)}
                    className="rounded border border-slate-700 bg-slate-950 px-2.5 py-1 text-xs text-slate-100"
                  >
                    {visibleSlayerMasters.length === 0 ? (
                      <option value="">No unlocked masters</option>
                    ) : (
                      visibleSlayerMasters.map(({ master: m, unlocked }) => (
                        <option key={m.id} value={m.id}>
                          {m.display_name}
                          {unlocked ? "" : " [Locked]"}
                        </option>
                      ))
                    )}
                  </select>
                </div>
              </div>

              {activeMaster && (() => {
                const cfg: SlayerMasterConfig = profile.slayer_preferences.masters[
                  activeMaster.id
                ] ?? {
                  blocked_enemies: [],
                  skipped_enemies: [],
                  extended_enemies: [],
                  auto_slayer: false,
                  current_task_enemy: null,
                  current_task_length: 0,
                  current_task_progress: 0,
                };
                const unlockedBlockSlots =
                  previewLocked ||
                  !activeMaster.block_slot_requirements ||
                  activeMaster.block_slot_requirements.length === 0
                    ? activeMaster.block_slot_count
                    : activeMaster.block_slot_requirements.filter(
                        (reqs) => evaluateRequirementsLocal(reqs, profile, catalog).unlocked,
                      ).length;
                const hasBlockSlotLimit =
                  activeMaster.block_slot_count > 0 ||
                  (activeMaster.block_slot_requirements?.length ?? 0) > 0;
                return (
                  <div className="space-y-3">
                    <div className="flex flex-wrap items-center gap-4 text-xs">
                      <label className="inline-flex items-center gap-1.5 text-slate-200">
                        <input
                          type="checkbox"
                          checked={cfg.auto_slayer}
                          onChange={(e) =>
                            updateSlayerMaster(activeMaster.id, (cur) => ({
                              ...cur,
                              auto_slayer: e.target.checked,
                            }))
                          }
                        />
                        <span>Auto-Slayer Enabled</span>
                      </label>
                      <span className="text-slate-400 tabular-nums">
                        Blocked: {cfg.blocked_enemies.length}/{unlockedBlockSlots} ·
                        Skipped: {cfg.skipped_enemies.length} · Extended:{" "}
                        {cfg.extended_enemies.length}
                      </span>
                    </div>

                    {cfg.current_task_enemy && cfg.current_task_length > cfg.current_task_progress && (
                      <label className="flex flex-wrap items-center gap-2 text-xs text-slate-200">
                        <input
                          type="checkbox"
                          checked={!!cfg.resume_current_task}
                          onChange={(e) => updateSlayerMaster(activeMaster.id, (cur) => ({
                            ...cur, resume_current_task: e.target.checked,
                          }))}
                        />
                        <span>
                          Resume {enemyMap.get(cfg.current_task_enemy)?.display_name ?? shortEntityId(cfg.current_task_enemy)}
                          {" "}({cfg.current_task_progress}/{cfg.current_task_length}
                          {profile.slayer_current_task_extended?.includes(activeMaster.id) ? ", extended" : ""})
                        </span>
                        <span className="text-slate-400">
                          Matching kills in finite fights also count. A fixed enemy order assumes you stay on that enemy after reassignment. Rate estimates use fresh tasks.
                        </span>
                      </label>
                    )}

                    <div className="max-h-72 overflow-y-auto rounded border border-slate-800">
                      <table className="w-full text-left text-xs">
                        <thead className="sticky top-0 bg-slate-950 text-[11px] text-slate-400">
                          <tr>
                            <th scope="col" className="px-3 py-2">
                              Enemy
                            </th>
                            <th scope="col" className="px-3 py-2 text-center">
                              Block
                            </th>
                            <th scope="col" className="px-3 py-2 text-center">
                              Skip (Reroll)
                            </th>
                            <th scope="col" className="px-3 py-2 text-center">
                              Extend
                            </th>
                          </tr>
                        </thead>
                        <tbody className="divide-y divide-slate-800/70">
                          {activeMaster.enemy_ids.map((eid) => {
                            const enemy = enemyMap.get(eid);
                            const name = enemy?.display_name ?? shortEntityId(eid);
                            const isBlocked = cfg.blocked_enemies.includes(eid);
                            const isSkipped = cfg.skipped_enemies.includes(eid);
                            const isExtended = cfg.extended_enemies.includes(eid);
                            return (
                              <tr key={eid} className="hover:bg-slate-800/40">
                                <td className="px-3 py-1.5 font-medium text-slate-200">
                                  <div className="flex items-center gap-2">
                                    <GameIcon
                                      iconUrl={enemy?.icon_url}
                                      label={name}
                                      size={18}
                                      decorative
                                    />
                                    <span>{name}</span>
                                  </div>
                                </td>
                                <td className="px-3 py-1.5 text-center">
                                  <input
                                    type="checkbox"
                                    aria-label={`Block ${name}`}
                                    checked={isBlocked}
                                    disabled={
                                      !isBlocked &&
                                      hasBlockSlotLimit &&
                                      cfg.blocked_enemies.length >= unlockedBlockSlots
                                    }
                                    onChange={(e) =>
                                      updateSlayerMaster(activeMaster.id, (cur) => ({
                                        ...cur,
                                        blocked_enemies: toggleInList(
                                          cur.blocked_enemies,
                                          eid,
                                          e.target.checked,
                                        ),
                                      }))
                                    }
                                  />
                                </td>
                                <td className="px-3 py-1.5 text-center">
                                  <input
                                    type="checkbox"
                                    aria-label={`Skip ${name}`}
                                    checked={isSkipped}
                                    onChange={(e) =>
                                      updateSlayerMaster(activeMaster.id, (cur) => ({
                                        ...cur,
                                        skipped_enemies: toggleInList(
                                          cur.skipped_enemies,
                                          eid,
                                          e.target.checked,
                                        ),
                                      }))
                                    }
                                  />
                                </td>
                                <td className="px-3 py-1.5 text-center">
                                  <input
                                    type="checkbox"
                                    aria-label={`Extend ${name}`}
                                    checked={isExtended}
                                    onChange={(e) =>
                                      updateSlayerMaster(activeMaster.id, (cur) => ({
                                        ...cur,
                                        extended_enemies: toggleInList(
                                          cur.extended_enemies,
                                          eid,
                                          e.target.checked,
                                        ),
                                      }))
                                    }
                                  />
                                </td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    </div>
                  </div>
                );
              })()}
            </div>
          )}

          {(catalog.thieving_distractions.length > 0 ||
            catalog.thieving_heist_bonuses.length > 0) && (
            <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
              <div className="space-y-2">
                <h3 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
                  Thieving Distractions
                </h3>
                <div className="space-y-1.5">
                  {catalog.thieving_distractions.map((d) => {
                    const reqEval = evaluateRequirementsLocal(d.requirements, profile, catalog);
                    const linkedOwned =
                      !d.linked_shop_purchase ||
                      (profile.shop_purchases[d.linked_shop_purchase] ?? 0) > 0;
                    const isUnlocked = reqEval.unlocked && linkedOwned;
                    const explicit = profile.thieving_distractions.includes(d.id);
                    const derivedActive =
                      (d.requirements.length > 0 || d.linked_shop_purchase != null) && isUnlocked;
                    if (!isUnlocked && !previewLocked && !explicit) return null;
                    return (
                      <label
                        key={d.id}
                        className={`flex items-center gap-2 rounded border px-3 py-2 text-xs ${
                          isUnlocked
                            ? "border-slate-800 bg-slate-900/70 text-slate-200"
                            : "border-amber-500/35 bg-amber-500/5 text-amber-200"
                        }`}
                      >
                        <input
                          type="checkbox"
                          checked={explicit || derivedActive}
                          disabled={derivedActive && !explicit}
                          title={
                            derivedActive && !explicit
                              ? "Auto-active because unlock requirements and shop purchase are met"
                              : undefined
                          }
                          onChange={(e) =>
                            onChangeProfile({
                              ...profile,
                              thieving_distractions: toggleInList(
                                profile.thieving_distractions,
                                d.id,
                                e.target.checked,
                              ),
                            })
                          }
                        />
                        <span>
                          {d.display_name}
                          {derivedActive && (
                            <span className="ml-1.5 rounded bg-emerald-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-300">
                              Auto-active
                            </span>
                          )}
                          {!isUnlocked && (
                            <span className="ml-1.5 text-[10px] text-amber-300">[Locked]</span>
                          )}
                        </span>
                      </label>
                    );
                  })}
                </div>
              </div>

              <div className="space-y-2">
                <h3 className="text-xs font-semibold tracking-wider text-slate-400 uppercase">
                  Thieving Heist Bonuses
                </h3>
                <div className="space-y-1.5">
                  {catalog.thieving_heist_bonuses.map((h) => {
                    const reqEval = evaluateRequirementsLocal(h.requirements, profile, catalog);
                    const explicit = profile.thieving_heist_bonuses.includes(h.id);
                    const derivedActive = h.requirements.length > 0 && reqEval.unlocked;
                    if (!reqEval.unlocked && !previewLocked && !explicit) return null;
                    return (
                      <label
                        key={h.id}
                        className={`flex items-center gap-2 rounded border px-3 py-2 text-xs ${
                          reqEval.unlocked
                            ? "border-slate-800 bg-slate-900/70 text-slate-200"
                            : "border-amber-500/35 bg-amber-500/5 text-amber-200"
                        }`}
                      >
                        <input
                          type="checkbox"
                          checked={explicit || derivedActive}
                          disabled={derivedActive && !explicit}
                          title={
                            derivedActive && !explicit
                              ? "Auto-active because all requirements are met"
                              : undefined
                          }
                          onChange={(e) =>
                            onChangeProfile({
                              ...profile,
                              thieving_heist_bonuses: toggleInList(
                                profile.thieving_heist_bonuses,
                                h.id,
                                e.target.checked,
                              ),
                            })
                          }
                        />
                        <span>
                          {h.display_name}
                          {derivedActive && (
                            <span className="ml-1.5 rounded bg-emerald-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-300">
                              Auto-active
                            </span>
                          )}
                          {!reqEval.unlocked && (
                            <span className="ml-1.5 text-[10px] text-amber-300">[Locked]</span>
                          )}
                        </span>
                      </label>
                    );
                  })}
                </div>
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
