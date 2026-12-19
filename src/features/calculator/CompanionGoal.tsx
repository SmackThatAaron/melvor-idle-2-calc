import { goalOutputSummary } from "./goalOutputSummary";
import { Check, ChevronDown, Lock, Minus, Plus, Search } from "lucide-react";
import { memo, useEffect, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import { formatHours, formatNumber, normalizeGameIconUrl, shortEntityId } from "../../lib/format";
import { getGameUiIcon, getSkillIconUrl } from "../../lib/gameIcons";
import {
  evaluateRequirementsLocal,
  skillRequirementLevel,
  type CalcMode,
  type CatalogIndexDto,
  type ChainSimulationReport,
  type ChainTarget,
  type PlayerProfile,
  type RecipeSummaryDto,
} from "../../lib/types";
import {
  recipeForTarget,
  chainTargetKey,
  describeChainTarget,
  isTier1DisabledEntity,
  resolveIconForEntity,
} from "./TargetPicker";

function level(recipe: RecipeSummaryDto) {
  return skillRequirementLevel(recipe.requirements, recipe.skill_id);
}

export function starterRecipe(catalog: CatalogIndexDto, profile: PlayerProfile) {
  const candidates = catalog.recipes.filter(
    (r) =>
      r.skill_id === "MelvorBase:Smithing" &&
      !isTier1DisabledEntity(r.id, r.display_name, r.category) &&
      evaluateRequirementsLocal(r.requirements, profile, catalog).unlocked,
  );
  const equipment = new Set(catalog.items.filter((item) => item.is_equipment).map((item) => item.id));
  return candidates.sort(
    (a, b) =>
      Number(equipment.has(b.product_item_ids[0])) - Number(equipment.has(a.product_item_ids[0])) ||
      level(b) - level(a),
  )[0];
}

export function sceneUrl(catalog: CatalogIndexDto | null, skillId?: string | null) {
  const skill = skillId?.split(":").pop()?.toLowerCase();
  const scene =
    skill === "fishing"
      ? "Fishing/FishingBackground_Day"
      : skill === "farming"
        ? "Farming/FarmingBackground_Day"
        : skill === "ranching" || skill === "animalhusbandry"
          ? "AnimalHusbandry/RanchingBackground_Day"
          : "Smithing/Smithingbackground_day";
  const url = normalizeGameIconUrl(catalog?.icon_urls?.[`res://Assets/Skills/${scene}.png`]);
  return url ? `url("${url}")` : "none";
}

interface GameContext {
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  target: ChainTarget | null;
}

export const RecipeRail = memo(function RecipeRail({
  catalog,
  profile,
  target,
  previewLocked,
  onSelect,
  skill,
  onSkill,
  onSearch,
}: GameContext & {
  previewLocked: boolean;
  onSelect: (target: ChainTarget) => void;
  skill?: string | null;
  onSkill?: (skill: string | null) => void;
  onSearch: () => void;
}) {
  const [filter, setFilter] = useState("");
  const current = recipeForTarget(target, catalog);
  const list = useRef<HTMLDivElement>(null);
  const choices = useMemo(() => {
    const groupMap = new Map<string, { recipe: RecipeSummaryDto; locked: boolean }[]>();
    const query = filter.trim().toLowerCase();
    const names = new Map(catalog.skills.map((s) => [s.id, s.display_name]));
    for (const recipe of catalog.recipes) {
      if (skill && recipe.skill_id !== skill) continue;
      const name = names.get(recipe.skill_id) ?? shortEntityId(recipe.skill_id);
      if (query && ![name, recipe.display_name, recipe.category].join(" ").toLowerCase().includes(query))
        continue;
      if (isTier1DisabledEntity(recipe.id, recipe.display_name, recipe.category)) continue;
      const locked = !evaluateRequirementsLocal(recipe.requirements, profile, catalog).unlocked;
      if (locked && !previewLocked) continue;
      const groupName =
        recipe.skill_id === "MelvorBase:Smithing" && recipe.category
          ? shortEntityId(recipe.category).replace(/([a-z])([A-Z])/g, "$1 $2")
          : name;
      const group = groupMap.get(groupName) ?? [];
      group.push({ recipe, locked });
      groupMap.set(groupName, group);
    }
    return [...groupMap]
      .map(([name, entries]) => ({
        name,
        entries: entries.sort(
          (a, b) =>
            level(a.recipe) - level(b.recipe) ||
            a.recipe.display_name.localeCompare(b.recipe.display_name),
        ),
      }))
      .sort((a, b) => a.name.localeCompare(b.name));
  }, [catalog, skill, filter, previewLocked, profile]);

  useEffect(() => {
    const selected = list.current?.querySelector<HTMLElement>('[aria-pressed="true"]');
    const reveal = () => {
      const container = list.current;
      if (!container) return;
      const preceding = selected?.previousElementSibling as HTMLElement | null;
      const row = (selected?.offsetHeight ?? 0) + 2;
      const offset = Math.floor((container.clientHeight * 0.32) / row) * row;
      const heading = selected?.parentElement?.querySelector("h3")?.offsetHeight ?? 0;
      container.scrollTop =
        selected && preceding ? Math.max(0, selected.offsetTop - offset - heading - 2) : 0;
    };
    reveal();
    const resize = new ResizeObserver(reveal);
    if (list.current) resize.observe(list.current);
    return () => resize.disconnect();
  }, [current, skill, filter, catalog]);
  return (
    <aside className="recipe-rail stone" aria-label="Recipe directory">
      <h2>Choose recipe</h2>
      <label className="recipe-filter">
        <Search size={16} />
        <input
          type="search"
          placeholder="Filter recipes"
          aria-label="Filter recipes"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
        />
      </label>
      <select
        className="skill-filter"
        aria-label="Filter by skill"
        value={skill ?? ""}
        onChange={(e) => onSkill?.(e.target.value || null)}
      >
        <option value="">All skills</option>
        {catalog.skills
          .filter((s) => catalog.recipes.some((r) => r.skill_id === s.id))
          .map((s) => (
            <option key={s.id} value={s.id}>
              {s.display_name}
            </option>
          ))}
      </select>
      <div className="recipe-scroll" ref={list}>
        {choices.map(({ name, entries }) => (
          <section key={name}>
            <h3>
              <GameIcon
                iconUrl={
                  entries[0].recipe.skill_id === "MelvorBase:Smithing"
                    ? entries[0].recipe.icon_url
                    : getSkillIconUrl(catalog, entries[0].recipe.skill_id)
                }
                label={name}
                size={20}
                decorative
              />
              {name}
            </h3>
            {entries.map(({ recipe: r, locked }) => {
              const key = chainTargetKey(r.target);
              const active = r === current;
              return (
                <button
                  key={key}
                  className="recipe-row"
                  title={r.display_name}
                  aria-pressed={active}
                  onClick={() => onSelect(r.target)}
                >
                  <GameIcon
                    iconUrl={
                      r.icon_url ?? resolveIconForEntity(catalog, r.product_item_ids[0], r.skill_id)
                    }
                    label={r.display_name}
                    size={28}
                    decorative
                    className="mi2-sprite"
                  />
                  <span>{r.display_name}</span>
                  {active ? (
                    <Check size={15} />
                  ) : (
                    <small>
                      {locked && <Lock size={12} />} Lv {level(r)}
                    </small>
                  )}
                </button>
              );
            })}
          </section>
        ))}
        {!choices.length && <p>No matching {previewLocked ? "" : "unlocked "}recipes.</p>}
      </div>
      <button className="forge-link" onClick={onSearch}>
        Search all targets <kbd>Ctrl K</kbd>
      </button>
    </aside>
  );
});

function Quantity({ value, change }: { value: number; change: (qty: number) => void }) {
  const [draft, setDraft] = useState<string | null>(null);
  const commit = (n: number) => {
    setDraft(null);
    if (Number.isSafeInteger(n) && n >= 1 && n !== value) change(n);
  };
  return (
    <div className="goal-step">
      <button disabled={value <= 1} aria-label="Decrease quantity" onClick={() => commit(value - 1)}>
        <Minus size={16} />
      </button>
      <input
        aria-label="Target quantity"
        inputMode="numeric"
        value={draft ?? formatNumber(value)}
        onFocus={(e) => e.target.select()}
        onChange={(e) => setDraft(e.target.value.replace(/[^0-9]/g, ""))}
        onBlur={() => commit(Number(draft))}
        onKeyDown={(e) => {
          if (e.key === "Enter") e.currentTarget.blur();
          if (e.key === "Escape") setDraft(null);
          if (e.key === "ArrowUp" || e.key === "ArrowDown")
            commit(Number(draft ?? value) + (e.key === "ArrowUp" ? 1 : -1));
        }}
      />
      <button aria-label="Increase quantity" onClick={() => commit(value + 1)}>
        <Plus size={16} />
      </button>
    </div>
  );
}

function goalName(mode: CalcMode) {
  if (mode === "SteadyState") return "Hourly rates";
  if (mode === "MaxFromStock") return "Max from stock";
  if (mode === "AfkSchedule") return "AFK schedule";
  if ("TargetLevel" in mode) return "Level " + mode.TargetLevel.target_level;
  if ("TargetDuration" in mode) return formatHours(mode.TargetDuration);
  if ("TargetXp" in mode) return formatNumber(mode.TargetXp.xp_gain) + " XP";
  return "Target quantity";
}

export function CompanionGoal({
  catalog,
  profile,
  target,
  report,
  mode,
  onMode,
  selfSupply,
  onSupply,
  onOptions,
  steps,
  stale,
}: GameContext & {
  report: ChainSimulationReport | null;
  mode: CalcMode;
  onMode: (mode: CalcMode) => void;
  selfSupply: boolean;
  onSupply: (value: boolean) => void;
  onOptions: () => void;
  steps: number;
  stale: boolean;
}) {
  const meta = describeChainTarget(target, catalog);
  const recipe = recipeForTarget(target, catalog);
  const skillId = report?.target_skill_id ?? recipe?.skill_id ?? report?.root.skill_id;
  const skill =
    catalog.skills.find((s) => s.id === skillId)?.display_name ?? (skillId && shortEntityId(skillId));
  const level = skillId && profile.skills[skillId]?.level;
  const product = catalog.items.find(
    (i) => i.id === (target && "Item" in target ? target.Item.item_id : recipe?.product_item_ids[0]),
  );
  const currency = product?.sells_for;
  const qty = typeof mode === "object" && "TargetQuantity" in mode ? mode.TargetQuantity : null;
  const outputSummary = report && goalOutputSummary(report);
  const xp = report && Object.values(report.xp_by_skill).reduce((n, v) => n + v, 0);
  const skillIcon = getSkillIconUrl(catalog, skillId);
  return (
    <section className="goal-panel stone" aria-label="Current plan">
      <div
        className="goal-hero"
        style={{ "--scene": sceneUrl(catalog, skillId) } as React.CSSProperties}
      >
        <div className="item-medal">
          <GameIcon
            iconUrl={meta.iconUrl ?? product?.icon_url ?? getGameUiIcon(catalog, "smithing")}
            label={meta.label}
            size={66}
            decorative
            className="mi2-sprite"
          />
        </div>
        <div className="goal-title">
          <div>
            {skillIcon && <GameIcon iconUrl={skillIcon} label={skill ?? "Skill"} size={20} decorative />}
            {skill || meta.subtitle || "Calculator"}
            {level ? " · Level " + level : ""}
          </div>
          <h1>{target ? meta.label : "Choose an activity"}</h1>
          <div>
            {currency && /:(GP|GoldPieces)$/.test(currency.currency_id) && (
              <>
                <GameIcon label="GP" iconUrl={getGameUiIcon(catalog, "gp")} size={20} decorative />
                {formatNumber(currency.quantity)} GP
              </>
            )}
            {recipe && recipe.base_experience > 0 && (
              <>
                <GameIcon label="XP" iconUrl={getGameUiIcon(catalog, "xp")} size={20} decorative />+
                {formatNumber(recipe.base_experience)} XP
              </>
            )}
            {report && (
              <span>
                {steps} {steps === 1 ? "step" : "steps"}
              </span>
            )}
            {!target && "Pick a recipe or search for an item, enemy or dungeon."}
          </div>
        </div>
        {target && (
          <div className="goal-controls">
            <button className="goal-kind" onClick={onOptions} title="Change goal or simulation options">
              {goalName(mode)} <ChevronDown size={14} />
            </button>
            {qty !== null ? (
              <div>
                <Quantity value={qty} change={(n) => onMode({ TargetQuantity: n })} />
                <select
                  aria-label="Ingredient supply"
                  value={selfSupply ? "self" : "bank"}
                  onChange={(e) => onSupply(e.target.value === "self")}
                >
                  <option value="bank">Bank first</option>
                  <option value="self">Self-supply</option>
                </select>
              </div>
            ) : (
              <button className="forge-btn" onClick={() => onMode({ TargetQuantity: 100 })}>
                Set a quantity
              </button>
            )}
          </div>
        )}
      </div>
      {report && (
        <div className="plan-rates" aria-label="Headline simulation KPIs">
          <div>
            <span>
              <GameIcon iconUrl={getGameUiIcon(catalog, "time")} label="Time" size={20} decorative />
              {report.denominator === "ActiveTime" ? "Active time" : "Wall-clock time"}
            </span>
            <strong>{formatHours(report.denominator_hours)}</strong>
            <small>
              {formatHours(report.time_hours_dist.p10)} – {formatHours(report.time_hours_dist.p90)}{" "}
              typical
            </small>
          </div>
          <div>
            <span>
              <GameIcon iconUrl={getGameUiIcon(catalog, "gp")} label="GP" size={20} decorative />
              Net GP / hr
            </span>
            <strong className={report.true_net_gp_per_hr < 0 ? "loss" : "gold"}>
              {formatNumber(report.true_net_gp_per_hr)}
            </strong>
            <small>
              {formatNumber(
                report.output_gp +
                  report.byproduct_gp -
                  report.direct_gp -
                  report.banked_gp -
                  report.gp_non_self_farmed_consumables,
              )}{" "}
              GP total
            </small>
          </div>
          <div>
            <span>
              <GameIcon iconUrl={skillIcon} label={skill || "Target"} size={20} decorative />
              {skill || "Target"} XP / hr
            </span>
            <strong>{formatNumber(report.effective_target_xp_per_hr)}</strong>
            <small>
              {formatNumber(report.effective_target_xp_per_hr * report.denominator_hours)} XP earned
            </small>
          </div>
          <div>
            <span>
              <GameIcon iconUrl={getGameUiIcon(catalog, "xp")} label="XP" size={20} decorative />
              Total XP / hr
            </span>
            <strong>{formatNumber(report.total_combined_xp_per_hr)}</strong>
            <small>{formatNumber(xp ?? 0)} XP across all skills</small>
          </div>
        </div>
      )}
      {target &&
        "SkillAction" in target &&
        "Artisan" in target.SkillAction &&
        target.SkillAction.Artisan.alternative_reward_mode_id && (
          <button className="plan-warning" onClick={onOptions}>
            Alternative reward · {shortEntityId(target.SkillAction.Artisan.alternative_reward_mode_id)}
          </button>
        )}
      {outputSummary && <p className="px-4 py-2 text-sm font-semibold">{outputSummary}</p>}
      {report && (stale || report.stage === 1) && (
        <p className="plan-warning">
          {stale
            ? "Showing the previous estimate. Recalculate to apply changes."
            : "Preliminary estimate"}
        </p>
      )}
      {report?.lethal_oneshot_warning && (
        <p className="plan-warning loss">
          A single hit can kill your character. Check your loadout in Combat lab.
        </p>
      )}
      {report && report.death_probability > 0 && (
        <p className="plan-warning loss">
          Death risk · {formatNumber(report.death_probability * 100, 2)}%
        </p>
      )}
      {report?.warnings.map((warning, i) => (
        <p className="plan-warning" key={i}>
          {warning}
        </p>
      ))}
    </section>
  );
}
