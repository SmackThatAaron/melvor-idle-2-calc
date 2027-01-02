import { ItemStats } from "../../components/ItemStats";
import { alternativeRewardId, goalOutputSummary, goalShortfall, isProductlessArtisanRecipe, orderGpSummary, preparationXpSummary } from "./goalOutputSummary";
import { ChevronDown, Minus, Plus } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import { formatHours, formatNumber, normalizeGameIconUrl, shortEntityId } from "../../lib/format";
import { skillGroups } from "../../lib/skillGroups";
import { getGameUiIcon, getSkillIconUrl } from "../../lib/gameIcons";
import {
  type CalcMode,
  type CatalogIndexDto,
  type ChainSimulationReport,
  type ChainTarget,
  type PlayerProfile,
} from "../../lib/types";
import { visibleSupplyChildren } from "./SupplyTreeTable";
import { ranchingProduct, recipeForTarget, describeChainTarget } from "./TargetPicker";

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

export function defaultSkill(catalog: CatalogIndexDto, profileId: string) {
  let previous: string | null = null;
  try {
    previous = localStorage.getItem("mi2.training.skill." + profileId);
  } catch {
    /* Storage is optional. */
  }
  return (
    (
      catalog.skills.find((skill) => skill.id === previous) ??
      catalog.skills.find((skill) => skill.id === "MelvorBase:Fishing") ??
      catalog.skills.find((skill) => !skill.is_combat) ??
      catalog.skills[0]
    )?.id ?? null
  );
}

export function SkillRail({
  catalog,
  profile,
  skillId,
  onSkill,
  onSearch,
}: {
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  skillId: string | null;
  onSkill: (id: string) => void;
  onSearch: () => void;
}) {
  const list = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const rail = list.current;
    const current = rail?.querySelector<HTMLElement>('[aria-pressed="true"]');
    if (!rail || !current) return;
    const y = current.getBoundingClientRect().top - rail.getBoundingClientRect().top;
    if (y < 30 || y + current.offsetHeight > rail.clientHeight) {
      rail.scrollTop += y - rail.clientHeight * 0.32;
    }
  }, [skillId]);
  const groups = skillGroups(catalog.skills);
  return (
    <aside className="recipe-rail stone skill-rail" aria-label="Skill directory">
      <h2>Skills</h2>
      <div className="recipe-scroll" ref={list}>
        {groups.map(({ label, skills }) => (
          <section key={label}>
            <h3>{label}</h3>
            {skills.map((skill) => (
              <button
                type="button"
                key={skill.id}
                className="recipe-row"
                aria-pressed={skill.id === skillId}
                onClick={() => onSkill(skill.id)}
              >
                <GameIcon
                  iconUrl={skill.icon_url}
                  label={skill.display_name}
                  size={27}
                  decorative
                  className="mi2-sprite"
                />
                <span>{skill.display_name}</span>
                <small>Lv {profile.skills[skill.id]?.level ?? 1}</small>
              </button>
            ))}
          </section>
        ))}
      </div>
      <button className="forge-link" onClick={onSearch}>
        Plan an item <kbd>Ctrl K</kbd>
      </button>
    </aside>
  );
}

function Quantity({ value, change, crafts }: { value: number; change: (qty: number) => void; crafts: boolean }) {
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
        aria-label={crafts ? "Target crafts" : "Target quantity"}
        inputMode="numeric"
        value={draft ?? formatNumber(value)}
        onFocus={(e) => e.target.select()}
        onChange={(e) => setDraft(e.target.value.replace(/[^0-9]/g, ""))}
        onBlur={() => commit(Number(draft))}
        onKeyDown={(e) => {
          if (e.key === "Enter") e.currentTarget.blur();
          if (e.key === "Escape") setDraft(null);
          if (e.key === "ArrowUp" || e.key === "ArrowDown") {
            const base = draft !== null && draft.trim() !== "" ? Number(draft) : value;
            commit(base + (e.key === "ArrowUp" ? 1 : -1));
          }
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

function countPlanSteps(node: ChainSimulationReport["root"]): number {
  return visibleSupplyChildren(node).reduce((sum, child) => sum + countPlanSteps(child), 1);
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
  const steps = report ? countPlanSteps(report.root) : 0;
  const meta = describeChainTarget(target, catalog);
  const recipe = recipeForTarget(target, catalog);
  const skillId = report?.target_skill_id ?? recipe?.skill_id ?? report?.root.skill_id;
  const skill =
    catalog.skills.find((s) => s.id === skillId)?.display_name ?? (skillId && shortEntityId(skillId));
  const level = skillId && profile.skills[skillId]?.level;
  const ranching = ranchingProduct(target, catalog);
  const product = ranching ? ranching.item : catalog.items.find(
    (i) => i.id === (target && "Item" in target ? target.Item.item_id : recipe?.product_item_ids[0]),
  );
  const rewardId = alternativeRewardId(target);
  const crafts = !!rewardId || isProductlessArtisanRecipe(recipe) || (!stale && !!report?.output_is_actions);
  const currency = crafts ? null : product?.sells_for;
  const qty = typeof mode === "object" && "TargetQuantity" in mode ? mode.TargetQuantity : null;
  const outputSummary = report && goalOutputSummary(report);
  const shortfall = report && goalShortfall(report);
  const objectiveSummary = report && !stale && (preparationXpSummary(report) ?? orderGpSummary(report));
  const xp = report && Object.values(report.xp_by_skill).reduce((n, v) => n + v, 0);
  const targetXp = report
    ? (() => {
        const tid = report.target_skill_id;
        if (!tid) return xp ?? 0;
        if (tid === "MelvorBase:Combat") {
          const combatIds = new Set(
            catalog.skills.filter((s) => s.is_combat).map((s) => s.id),
          );
          combatIds.add("MelvorBase:Combat");
          return Object.entries(report.xp_by_skill).reduce(
            (sum, [sid, val]) => (combatIds.has(sid) ? sum + val : sum),
            0,
          );
        }
        return report.xp_by_skill[tid] ?? 0;
      })()
    : 0;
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
            {ranching?.subtitle || skill || meta.subtitle || "XP Calculator"}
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
              {qty !== null && crafts ? "Target crafts" : qty !== null && ranching ? `${ranching.label} quantity` : goalName(mode)} <ChevronDown size={14} />
            </button>
            {qty !== null || (typeof mode === "object" && "TargetLevel" in mode && !("Combat" in target)) ? (
              <div>
                {qty !== null && <Quantity value={qty} crafts={crafts} change={(n) => onMode({ TargetQuantity: n })} />}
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
              {report.denominator === "ActiveTime" ? "Active time" : "Elapsed time"}
              {shortfall && " per attempt"}
            </span>
            <strong>{formatHours(report.denominator_hours)}</strong>
            <small>
              {formatHours(report.time_hours_dist.p10)} – {formatHours(report.time_hours_dist.p90)}{" "}
              typical{" "}
            </small>
            {report.denominator === "ActiveTime" &&
              report.wall_clock_hours != null &&
              report.wall_clock_hours > report.active_hours + 1e-9 && (
                <small>Elapsed including waits · {formatHours(report.wall_clock_hours)}</small>
              )}
            {report.denominator !== "ActiveTime" && report.denominator_hours > report.active_hours + 1e-9 && (
              <small>Active time · {formatHours(report.active_hours)}</small>
            )}
          </div>
          <div>
            <span>
              <GameIcon iconUrl={getGameUiIcon(catalog, "gp")} label="GP" size={20} decorative />
              Net GP / hr
            </span>
            <strong className={report.blocked_reason || report.true_net_gp_per_hr < 0 ? "loss" : "gold"}>
              {report.blocked_reason ? "—" : formatNumber(report.true_net_gp_per_hr)}
            </strong>
            <small>
              {formatNumber(
                report.output_gp +
                  report.byproduct_gp -
                  report.direct_gp -
                  report.banked_gp -
                  report.gp_non_self_farmed_consumables,
              )}{" "}
              {report.blocked_reason ? "GP per attempt" : "GP total"}
            </small>
          </div>
          <div>
            <span>
              <GameIcon iconUrl={skillIcon} label={skill || "Target"} size={20} decorative />
              {skill || "Target"} XP / hr
            </span>
            <strong>{report.blocked_reason ? "—" : formatNumber(report.effective_target_xp_per_hr)}</strong>
            <small>
              {formatNumber(targetXp)} XP earned
            </small>
          </div>
          <div>
            <span>
              <GameIcon iconUrl={getGameUiIcon(catalog, "xp")} label="XP" size={20} decorative />
              Total XP / hr
            </span>
            <strong>{report.blocked_reason ? "—" : formatNumber(report.total_combined_xp_per_hr)}</strong>
            <small>{formatNumber(xp ?? 0)} XP across all skills</small>
          </div>
        </div>
      )}
      {rewardId && (
        <button className="plan-warning" onClick={onOptions}>
          Alternative reward · {shortEntityId(rewardId)}
        </button>
      )}
      {!crafts && product && (product.is_food || !!product.equipment_ratings?.length) && (
        <div className="px-4 pb-1"><ItemStats item={product} /></div>
      )}
      {shortfall && <p className="plan-warning loss">{shortfall}</p>}
      {outputSummary && <p className="px-4 py-2 text-sm font-semibold">{outputSummary}</p>}
      {objectiveSummary && <p className="px-4 py-2 text-sm">{objectiveSummary}</p>}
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
