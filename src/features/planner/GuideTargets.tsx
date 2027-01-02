import { useState } from "react";
import { Check, Pencil, Search } from "lucide-react";
import { GameIcon } from "../../components/GameIcon";
import type { GuideGoal } from "../../lib/planner";
import {
  MAX_LIVE_SKILL_LEVEL as MAX,
  type CatalogIndexDto,
  type PlayerProfile,
} from "../../lib/types";

export type GuidePreset =
  "all" | "skilling" | "combat" | "custom" | "masteries";

type Props = {
  compact: boolean;
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  goal: GuideGoal;
  preset: GuidePreset;
  ranks: Map<string, CatalogIndexDto["mastery_guild_ranks"]>;
  update: (preset: GuidePreset, patch: Partial<GuideGoal>) => void;
};

const scopes = [
  ["all", "All skills"],
  ["skilling", "Skilling"],
  ["combat", "Combat"],
  ["masteries", "Masteries only"],
  ["custom", "Custom"],
] as const;

export function GuideTargets({
  compact,
  catalog,
  profile,
  goal,
  preset,
  ranks,
  update,
}: Props) {
  const [search, setSearch] = useState("");
  const [editing, setEditing] = useState(
    !compact && (preset === "custom" || preset === "masteries"),
  );
  const [selectedOnly, setSelectedOnly] = useState(false);
  const mastery = preset === "masteries";
  const skills = catalog.skills.filter((s) => !mastery || ranks.has(s.id));
  // Only the all-skills preset may submit the engine's empty-map shortcut.
  const implicit = preset === "all" && !Object.keys(goal.targets).length;
  const targets = implicit
    ? Object.fromEntries(skills.map((s) => [s.id, MAX]))
    : goal.targets;
  const ids = Object.keys(targets);
  const count = ids.length;
  const levels = new Set(Object.values(targets));
  const common = levels.size === 1 ? targets[ids[0]] : undefined;
  const [level, setLevel] = useState<number>(!mastery && common ? common : MAX);
  const rankCount = goal.max_all_masteries
    ? ids.filter((id) => ranks.has(id)).length
    : Object.keys(goal.mastery_targets ?? {}).length;
  const query = search.trim().toLowerCase();
  const visible = skills.filter(
    (s) =>
      (!selectedOnly || s.id in targets) &&
      s.display_name.toLowerCase().includes(query),
  );
  const topRank = (id: string) => ranks.get(id)?.at(-1)?.id;
  const edit = (open: boolean) => {
    setEditing(open);
    setSearch("");
    setSelectedOnly(false);
  };
  const choose = (next: GuidePreset) => {
    if (next === preset) {
      edit(true);
      return;
    }
    edit(next === "masteries" || next === "custom");
    const bulk = mastery ? MAX : level;
    setLevel(bulk);
    const keepGuilds = next === "masteries" && ids.some((id) => ranks.has(id));
    const group = catalog.skills.filter((s) => {
      switch (next) {
        case "all":
          return bulk !== MAX;
        case "masteries":
          return ranks.has(s.id) && (!keepGuilds || s.id in targets);
        case "skilling":
          return !s.is_combat;
        case "combat":
          return s.is_combat;
        case "custom":
          return false;
      }
    });
    const keptRanks = keepGuilds
      ? Object.fromEntries(
          Object.entries(goal.mastery_targets ?? {}).filter(
            ([id]) => ranks.has(id) && id in targets,
          ),
        )
      : {};
    update(next, {
      targets: Object.fromEntries(
        group.map((s) => [s.id, next === "masteries" ? 1 : bulk]),
      ),
      mastery_targets: keptRanks,
      max_all_masteries: next === "masteries" && !Object.keys(keptRanks).length,
    });
  };

  function changeSkills(next: Record<string, number>) {
    const nextRanks = { ...goal.mastery_targets };
    for (const id of Object.keys(nextRanks)) {
      if (!(id in next)) delete nextRanks[id];
    }
    // A newly selected guild skill needs a real rank, even after a manual override.
    if (mastery && !goal.max_all_masteries) {
      for (const id of Object.keys(next)) {
        const rank = topRank(id);
        if (!(id in targets) && rank) nextRanks[id] = rank;
      }
    }
    if (!Object.keys(next).length) setSelectedOnly(false);
    update(mastery ? "masteries" : "custom", {
      targets: next,
      mastery_targets: nextRanks,
    });
  }

  function changeRank(id: string, rank: string) {
    const next = { ...goal.mastery_targets };
    if (goal.max_all_masteries) {
      for (const key of ids) {
        const top = topRank(key);
        if (top) next[key] = top;
      }
    }
    if (rank) next[id] = rank;
    else delete next[id];
    update(mastery ? "masteries" : "custom", {
      targets,
      mastery_targets: next,
      max_all_masteries: false,
    });
  }

  const applyLevel = (n: number) => {
    setLevel(n);
    if (count)
      update(preset, {
        targets:
          preset === "all" && n === MAX
            ? {}
            : Object.fromEntries(ids.map((id) => [id, n])),
      });
  };

  return (
    <>
      <div className="guide-presets" role="group" aria-label="Skill presets">
        {scopes.map(([key, label]) => (
          <button
            key={key}
            type="button"
            aria-pressed={key === preset}
            disabled={
              (key === "masteries" && !ranks.size) ||
              (key === "combat" && !catalog.skills.some((s) => s.is_combat)) ||
              (key === "skilling" && !catalog.skills.some((s) => !s.is_combat))
            }
            onClick={() => choose(key)}
          >
            {label}
          </button>
        ))}
      </div>
      <div className="route-targets">
        <div className="route-target-summary">
          <div aria-live="polite">
            <strong>
              {mastery
                ? rankCount + (rankCount === 1 ? " guild rank" : " guild ranks")
                : count
                  ? count + (count === 1 ? " skill" : " skills")
                  : "Choose skills"}
              {count > 0 &&
                !mastery &&
                (common ? " to level " + common : " · Mixed levels")}
            </strong>
            <p>
              {mastery
                ? "Train only as needed for guild ranks."
                : count && count <= 3
                  ? skills
                      .filter((s) => s.id in targets)
                      .map((s) => s.display_name)
                      .join(", ")
                  : "Set one level or edit individual targets."}
            </p>
          </div>
          {!mastery && (
            <label>
              Target level
              <input
                type="number"
                min={1}
                max={MAX}
                placeholder="Mixed"
                value={count ? common || "" : level || ""}
                onFocus={(e) => e.target.select()}
                onChange={(e) => {
                  const raw = e.target.value.trim();
                  if (raw === "") {
                    applyLevel(0);
                    return;
                  }
                  const parsed = Number(raw);
                  if (!Number.isFinite(parsed)) return;
                  applyLevel(Math.min(MAX, Math.max(0, Math.trunc(parsed))));
                }}
                onBlur={() => {
                  if (!(count ? (common ?? 1) : level)) applyLevel(MAX);
                }}
              />
            </label>
          )}
          <button
            type="button"
            className="route-link"
            disabled={editing && !count}
            aria-expanded={editing}
            onClick={() => edit(!editing)}
          >
            {editing ? <Check size={15} /> : <Pencil size={15} />}
            {editing ? "Done" : "Edit skills"}
          </button>
        </div>
        {!mastery && ranks.size > 0 && (
          <label className="route-check">
            <input
              type="checkbox"
              checked={Boolean(goal.max_all_masteries)}
              onChange={(e) =>
                update(preset, {
                  max_all_masteries: e.target.checked,
                  mastery_targets: {},
                })
              }
            />
            Include max guild ranks
            {rankCount > 0 && !goal.max_all_masteries
              ? " (" + rankCount + " custom ranks)"
              : ""}
          </label>
        )}
        {editing && (
          <>
            <div className="route-skill-tools">
              <label>
                <Search size={15} aria-hidden="true" />
                <input
                  type="search"
                  aria-label="Search skills"
                  placeholder="Search skills"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") e.preventDefault();
                  }}
                />
              </label>
              <button
                type="button"
                disabled={!count}
                aria-pressed={selectedOnly}
                onClick={() => {
                  setSearch("");
                  setSelectedOnly(!selectedOnly);
                }}
              >
                Selected ({count})
              </button>
              <button
                type="button"
                disabled={
                  Boolean(query) && !visible.some((s) => !(s.id in targets))
                }
                onClick={() => {
                  const next = { ...targets };
                  for (const skill of query ? visible : skills) {
                    next[skill.id] ??= mastery ? 1 : level;
                  }
                  changeSkills(next);
                  edit(true);
                }}
              >
                {query ? "Add matches" : "Select all"}
              </button>
              <button
                type="button"
                disabled={!count}
                onClick={() => {
                  changeSkills({});
                  edit(true);
                }}
              >
                Clear all
              </button>
            </div>
            <div className="guide-skill-grid">
              {!visible.length && (
                <p>
                  No matching skills. Try another search or clear the filter.
                </p>
              )}
              {visible.map((s) => {
                const selected = s.id in targets;
                const skillRanks = ranks.get(s.id) ?? [];
                const current = profile.skills[s.id]?.level ?? 1;
                return (
                  <div
                    key={s.id}
                    className="guide-skill-row"
                    data-selected={selected}
                  >
                    <label className="route-check">
                      <input
                        type="checkbox"
                        checked={selected}
                        onChange={() => {
                          const next = { ...targets };
                          if (selected) delete next[s.id];
                          else next[s.id] = mastery ? 1 : level;
                          changeSkills(next);
                        }}
                      />
                      <GameIcon
                        iconUrl={s.icon_url}
                        label={s.display_name}
                        decorative
                        size={23}
                      />
                      {s.display_name} <small>({current})</small>
                    </label>
                    {selected && !mastery && (
                      <input
                        type="number"
                        min={1}
                        max={MAX}
                        aria-label={s.display_name + " target level"}
                        value={targets[s.id] || ""}
                        onFocus={(e) => e.target.select()}
                        onChange={(e) => {
                          const raw = e.target.value.trim();
                          if (raw === "") {
                            changeSkills({ ...targets, [s.id]: 0 });
                            return;
                          }
                          const parsed = Number(raw);
                          if (!Number.isFinite(parsed)) return;
                          changeSkills({
                            ...targets,
                            [s.id]: Math.min(MAX, Math.max(0, Math.trunc(parsed))),
                          });
                        }}
                        onBlur={() => {
                          if (!targets[s.id])
                            changeSkills({ ...targets, [s.id]: level });
                        }}
                      />
                    )}
                    {selected && skillRanks.length > 0 && (
                      <select
                        aria-label={s.display_name + " mastery rank"}
                        className="guide-mastery-select"
                        value={
                          goal.max_all_masteries
                            ? topRank(s.id)
                            : (goal.mastery_targets?.[s.id] ?? "")
                        }
                        onChange={(e) => changeRank(s.id, e.target.value)}
                      >
                        <option value="">No mastery</option>
                        {skillRanks.map((r, i) => (
                          <option key={r.id} value={r.id}>
                            {i === skillRanks.length - 1
                              ? "Max (" + r.display_name + ")"
                              : r.display_name}
                          </option>
                        ))}
                      </select>
                    )}
                  </div>
                );
              })}
            </div>
          </>
        )}
        {(!count || (mastery && !rankCount)) && (
          <p className="route-warn" role="status">
            {mastery
              ? "Choose at least one skill and a guild rank."
              : "Choose at least one skill to build your guide."}
          </p>
        )}
      </div>
    </>
  );
}
