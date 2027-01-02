import { ArrowDown, ArrowUp, ArrowUpDown, ChevronRight, Lock, RefreshCw, Search, Square } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { GameIcon } from "../../components/GameIcon";
import { getCatalogLookup } from "../../lib/catalogLookup";
import { formatHours, formatNumber } from "../../lib/format";
import { getGameUiIcon } from "../../lib/gameIcons";
import {
  MAX_LIVE_SKILL_LEVEL,
  skillRequirementLevel,
  standardXpForLevel,
  type CatalogIndexDto,
  type PlayerProfile,
  type SkillRankingRow,
} from "../../lib/types";
import { recipeForTarget, resolveIconForEntity, chainTargetKey } from "./TargetPicker";
import { sceneUrl } from "./CompanionGoal";
import { estimateTrainingGoal, trainingXp } from "./trainingRates";
import { StockEstimateLine } from "./StockEstimateLine";

export type TrainingSort = { key: "xp" | "gp" | "level" | "time"; descending: boolean };

export interface TrainingSetup {
  skillId: string;
  sort: TrainingSort;
  onSort: (sort: TrainingSort) => void;
  bank: boolean;
  onChangeBank: (bank: boolean) => void;
  showLocked: boolean;
  onShowLocked: (show: boolean) => void;
  level: number;
  onLevel: (level: number) => void;
  onPlan: (row: SkillRankingRow) => void;
  onMastery: () => void;
  onSeeds?: () => void;
}

interface TrainingProps extends TrainingSetup {
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  rows: SkillRankingRow[];
  pending: boolean;
  error: string | null;
  cancelled: boolean;
  onRefresh: () => void;
  onCancel: () => void;
  search: string;
  onSearch: (query: string) => void;
}

function Rate({ value, max, gold }: { value: number; max: number; gold?: boolean }) {
  if (!Number.isFinite(value)) return <>—</>;
  return (
    <span className="training-rate" data-color={value < 0 ? "loss" : gold ? "gp" : "xp"}>
      {formatNumber(value)}
      <span aria-hidden="true">
        <i style={{ width: (max > 0 ? (100 * Math.abs(value)) / max : 0) + "%" }} />
      </span>
    </span>
  );
}

export const TRAINING_PAGE_SIZE = 80;

export function TrainingMethods({
  skillId,
  sort: { key: sort, descending },
  onSort,
  catalog,
  profile,
  rows,
  bank,
  onChangeBank,
  showLocked,
  onShowLocked,
  level,
  onLevel,
  onPlan,
  onMastery,
  onSeeds,
  pending,
  cancelled,
  error,
  onRefresh,
  onCancel,
  search,
  onSearch,
}: TrainingProps) {
  const [draft, setDraft] = useState<string | null>(null);
  const [visibleLimit, setVisibleLimit] = useState(TRAINING_PAGE_SIZE);
  useEffect(() => {
    setVisibleLimit(TRAINING_PAGE_SIZE);
  }, [skillId, search, sort, descending, bank, showLocked]);

  const lookup = useMemo(() => getCatalogLookup(catalog), [catalog]);
  const skill = lookup.skillsById.get(skillId);
  const player = profile.skills[skillId];
  const current = player?.level ?? 1;
  const xp = Math.max(standardXpForLevel(current), player?.xp ?? 0);
  const remaining = Math.max(0, standardXpForLevel(level) - xp);
  const next = Math.min(MAX_LIVE_SKILL_LEVEL, current + 1);
  const floor = standardXpForLevel(current);
  const progress =
    current >= MAX_LIVE_SKILL_LEVEL
      ? 100
      : Math.min(100, (100 * (xp - floor)) / Math.max(1, standardXpForLevel(next) - floor));
  const { group, bestXp, maxGold } = useMemo(() => {
    const items = rows.map((row) => {
      const recipe = recipeForTarget(row.target, catalog);
      const estimate = estimateTrainingGoal(row, skillId, remaining);
      const required = recipe ? skillRequirementLevel(recipe.requirements, skillId) : 0;
      const area =
        "Combat" in row.target && "EnemyInArea" in row.target.Combat
          ? row.target.Combat.EnemyInArea.area_id
          : null;
      return {
        row,
        recipe,
        estimate,
        time: estimate.limited ? Infinity : estimate.hours ?? Infinity,
        level: required,
        xp: trainingXp(row, skillId),
        gp: row.true_net_gp_per_hr,
        area: area && lookup.combatAreasById.get(area)?.display_name,
      };
    });
    items.sort(
      (a, b) =>
        Number(!!a.row.blocked_reason) - Number(!!b.row.blocked_reason) ||
        (sort === "time" && Number(!Number.isFinite(a.time)) - Number(!Number.isFinite(b.time))) ||
        (descending ? b[sort] - a[sort] : a[sort] - b[sort]) ||
        b.xp - a.xp ||
        b.gp - a.gp ||
        a.row.display_name.localeCompare(b.row.display_name),
    );
    let maxXp = 0;
    let maxGp = 0;
    for (const r of items) {
      if (r.row.blocked_reason) continue;
      if (Number.isFinite(r.xp) && r.xp > maxXp) maxXp = r.xp;
      const absGp = Math.abs(r.gp);
      if (Number.isFinite(absGp) && absGp > maxGp) maxGp = absGp;
    }
    return { group: items, bestXp: maxXp, maxGold: maxGp };
  }, [rows, catalog, lookup, skillId, remaining, sort, descending]);

  if (!skill) return null;
  const displayedGroup = group.length > visibleLimit ? group.slice(0, visibleLimit) : group;
  const colCount = (skill.is_combat ? 0 : 1) + (current < MAX_LIVE_SKILL_LEVEL ? 1 : 0) + 4;
  const commitLevel = () => {
    if (draft != null && draft.trim() && Number.isFinite(Number(draft))) {
      onLevel(Math.min(MAX_LIVE_SKILL_LEVEL, Math.max(next, Math.trunc(Number(draft)))));
    }
    setDraft(null);
  };
  const heading = (key: TrainingSort["key"], label: string, icon?: string | null) => {
    const Arrow = key !== sort ? ArrowUpDown : descending ? ArrowDown : ArrowUp;
    return (
      <th aria-sort={key !== sort ? "none" : descending ? "descending" : "ascending"} scope="col">
        <button
          onClick={() => onSort({ key, descending: key === sort ? !descending : key !== "level" && key !== "time" })}
        >
          {icon && <GameIcon iconUrl={icon} label="" size={18} decorative />}
          {label}
          <Arrow size={14} />
        </button>
      </th>
    );
  };
  return (
    <>
      <section className="goal-panel stone train-banner">
        <div
          className="goal-hero"
          style={{ "--scene": sceneUrl(catalog, skillId) } as React.CSSProperties}
        >
          <div className="item-medal">
            <GameIcon
              iconUrl={skill.icon_url}
              label={skill.display_name}
              decorative
              size={62}
              className="mi2-sprite"
            />
          </div>
          <div className="goal-title">
            <h1>{skill.display_name}</h1>
            <div>
              Level {current} <span>· {formatNumber(xp)} XP</span>
            </div>
            <div
              className="training-meter"
              role="progressbar"
              aria-label={current >= MAX_LIVE_SKILL_LEVEL ? "Maximum skill level reached" : "Progress to level " + next}
              aria-valuenow={Math.round(progress)}
              aria-valuemin={0}
              aria-valuemax={100}
            >
              <i style={{ width: progress + "%" }} />
            </div>
          </div>
          {current >= MAX_LIVE_SKILL_LEVEL ? (
            <span role="status">Maximum level reached. You can still earn XP.</span>
          ) : (
            <div className="level-goal">
              <label>
                Target level
                <input
                  type="number"
                  aria-label="Target level"
                  min={next}
                  max={MAX_LIVE_SKILL_LEVEL}
                  value={draft ?? level}
                  onChange={(e) => setDraft(e.target.value)}
                  onBlur={commitLevel}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") e.currentTarget.blur();
                    if (e.key === "Escape") setDraft(null);
                  }}
                />
              </label>
              <span>{formatNumber(remaining)} XP to go</span>
            </div>
          )}
        </div>
      </section>
      <section className="stone training-panel" aria-label={skill.display_name + " training methods"}>
        <div className="training-controls">
          <strong>Training methods</strong>
          <label className="recipe-filter">
            <Search size={16} />
            <input
              type="search"
              value={search}
              onChange={(e) => onSearch(e.target.value)}
              placeholder="Filter methods"
              aria-label="Filter methods"
            />
          </label>
          <label className="training-locked">
            <input
              type="checkbox"
              checked={showLocked}
              onChange={(event) => onShowLocked(event.target.checked)}
            />
            Show locked items
          </label>
          <select
            aria-label="Training supplies"
            value={bank ? "bank" : "self"}
            onChange={(e) => onChangeBank(e.target.value === "bank")}
          >
            <option value="bank">Use bank</option>
            <option value="self">Self-supply</option>
          </select>
          <button className="forge-btn" onClick={onMastery}>
            Mastery
          </button>
          {skillId === "MelvorBase:Farming" && onSeeds && (
            <button className="forge-btn" onClick={onSeeds}>
              Seed finder
            </button>
          )}
        </div>
        {error && (
          <p className="plan-warning" role="alert">
            {error}
          </p>
        )}
        {group.length > 0 && skill.is_combat && bestXp === 0 && !pending && (
          <p className="plan-warning">
            No {skill.display_name} XP with the current combat setup. Check your loadout and stance.
          </p>
        )}
        <div
          className="training-scroll"
          onScroll={(e) => {
            if (visibleLimit >= group.length) return;
            const el = e.currentTarget;
            if (el.scrollTop + el.clientHeight >= el.scrollHeight - 400) {
              setVisibleLimit((prev) => Math.min(group.length, prev + TRAINING_PAGE_SIZE));
            }
          }}
        >
          <table aria-label={skill.display_name + " XP and gold per hour"}>
            <thead>
              <tr>
                <th scope="col">Method</th>
                {!skill.is_combat && heading("level", "Level")}
                {heading("xp", "XP/hr", getGameUiIcon(catalog, "xp"))}
                {heading("gp", "Net GP/hr", getGameUiIcon(catalog, "gp"))}
                {current < MAX_LIVE_SKILL_LEVEL && heading("time", `To level ${level}`)}
                <th aria-label="Open method" scope="col" />
              </tr>
            </thead>
            <tbody>
              {displayedGroup.map(({ row, recipe, estimate, level: required, xp: rate, gp, area }) => {
                const { hours, limited, basis } = estimate;
                const status = row.requirement_status;
                const locked = status !== "Unlocked";
                const requirements = locked
                  ? status.Locked.map((r) => r.description).filter(Boolean).join(" · ")
                  : "";
                const crafts = recipe &&
                  ["artisan", "cooking", "herblore", "grain_mill"].includes(recipe.kind)
                  ? estimate.actions
                  : null;
                const priorityFish =
                  "SkillAction" in row.target && "Fishing" in row.target.SkillAction
                    ? row.target.SkillAction.Fishing.priority_product_id
                    : null;
                const icon =
                  (priorityFish && lookup.itemsById.get(priorityFish)?.icon_url) ||
                  recipe?.icon_url ||
                  catalog.icon_urls?.[row.icon] ||
                  (row.icon && !row.icon.startsWith("res://")
                    ? row.icon
                    : resolveIconForEntity(catalog, row.target_id, skillId));
                return (
                  <tr key={chainTargetKey(row.target)} onClick={() => onPlan(row)}>
                    <th scope="row">
                      <button
                        aria-label={(locked ? "Preview " : "Open ") + row.display_name + (area ? " in " + area : "")}
                        onClick={(e) => {
                          e.stopPropagation();
                          onPlan(row);
                        }}
                      >
                        <GameIcon
                          iconUrl={icon}
                          label={row.display_name}
                          decorative
                          size={30}
                          className="mi2-sprite"
                        />
                        <span>
                          {row.display_name}
                          {area && <small>{area}</small>}
                          {row.auto_selected_badge && <small>{row.auto_selected_badge}</small>}
                          {"Combat" in row.target && !row.calculator_settings && !locked && !row.lethal_oneshot_warning && (
                            <small>Preliminary combat estimate</small>
                          )}
                          {row.blocked_reason && <small className="loss">{row.blocked_reason}</small>}
                          {row.stock_warning && <small className="loss">{row.stock_warning}</small>}
                          {locked && (
                            <small className="training-lock-reason">
                              <Lock size={12} aria-hidden="true" /> Locked · Preview
                              {requirements && " · " + requirements}
                            </small>
                          )}
                          {row.lethal_oneshot_warning ? (
                            <small className="loss">Lethal hit possible</small>
                          ) : (
                            row.death_probability > 0 && <small className="loss">Death risk</small>
                          )}
                          {row.thieving_advisory && (
                            <small>
                              {formatNumber(row.thieving_advisory.success_chance * 100, 1)}% success
                            </small>
                          )}
                        </span>
                      </button>
                    </th>
                    {!skill.is_combat && <td>{required || "—"}</td>}
                    <td>
                      {row.blocked_reason ? "—" : <Rate value={rate} max={bestXp} />}
                      {row.skill_id === skillId && row.stock_estimate &&
                        <StockEstimateLine estimate={row.stock_estimate} metric="xp" />}
                    </td>
                    <td>
                      {row.blocked_reason ? "—" : <Rate value={gp} max={maxGold} gold />}
                      {row.stock_estimate && <StockEstimateLine estimate={row.stock_estimate} />}
                    </td>
                    {current < MAX_LIVE_SKILL_LEVEL && (
                      <td title={(locked ? "After unlocking. " : "") + (basis
                        ? "Estimated from simulated orders, including when supplies run out and the XP from making more. Open the method to simulate this level."
                        : "Estimated at the displayed rate")}>
                        {row.blocked_reason ? "Unavailable" : limited ? (
                          <span title={row.stock_warning ?? "The current stock runs out before this level"}>
                            {row.stock_warning ? "Quoted batch" : "Restock"}
                            <small>{!row.stock_warning && "after "}{formatHours(row.sustainable_hours!)}</small>
                          </span>
                        ) : hours != null ? (
                          <>{basis && "≈ "}{formatHours(hours)}{basis && <small>{basis}</small>}</>
                        ) : (
                          "—"
                        )}
                        {crafts != null && crafts > 0 && (
                          <small>≈ {formatNumber(crafts)} {crafts === 1 ? "craft" : "crafts"}</small>
                        )}
                      </td>
                    )}
                    <td>
                      <ChevronRight size={16} />
                    </td>
                  </tr>
                );
              })}
              {group.length > displayedGroup.length && (
                <tr className="training-load-more">
                  <td colSpan={colCount}>
                    <div className="flex flex-wrap items-center justify-center gap-2">
                      <span>
                        Showing {formatNumber(displayedGroup.length)} of {formatNumber(group.length)} methods
                      </span>
                      <button
                        type="button"
                        className="forge-btn"
                        onClick={() =>
                          setVisibleLimit((prev) => Math.min(group.length, prev + 100))
                        }
                      >
                        Load {formatNumber(Math.min(100, group.length - displayedGroup.length))} more
                      </button>
                      <button
                        type="button"
                        className="forge-btn"
                        onClick={() => setVisibleLimit(group.length)}
                      >
                        Show all ({formatNumber(group.length)})
                      </button>
                    </div>
                  </td>
                </tr>
              )}
            </tbody>
          </table>
          {group.length === 0 && !error && (
            <p className="training-empty">
              {pending
                ? "Calculating " + skill.display_name + " methods…"
                : cancelled
                  ? "Calculation stopped."
                  : search
                    ? "No matching methods."
                    : showLocked
                      ? "No methods for this skill."
                      : "No unlocked methods for this skill. Select Show locked items to see later unlocks."}
            </p>
          )}
        </div>
        <div className="training-note">
          <span role="status">
            {pending ? "Calculating… " : cancelled ? "Stopped · " : ""}
            {group.length} {group.length === 1 ? "method" : "methods"}
          </span>
          <span>{skill.display_name} XP and net GP per hour · Best owned gear</span>
          <button onClick={pending ? onCancel : onRefresh}>
            {pending ? <Square size={13} /> : <RefreshCw size={13} />}
            {pending ? "Stop" : "Recalculate"}
          </button>
        </div>
      </section>
    </>
  );
}
