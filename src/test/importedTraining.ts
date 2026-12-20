import type { CatalogIndexDto, PlayerProfile } from "../lib/types";

export interface ObservedTraining {
  xp: number;
  hours: number;
  combatClock: boolean;
}

interface Reading {
  xp: number;
  ms: number;
  clock: string;
  interval?: ObservedTraining;
}

/** Test-only helper for comparing counters across two synthetic imports.
 * Never import this module from production code; production uses one save. */
export interface TrainingImports {
  identity: string;
  skills: Map<string, Reading>;
}

function identity(profile: PlayerProfile, catalog: CatalogIndexDto | null) {
  const version = catalog?.fingerprint?.melvor_base_md5;
  if (!version || profile.source_save_version == null || !/^save_.+/.test(profile.id)) return null;
  return JSON.stringify([profile.id, profile.gamemode, profile.is_demo, profile.source_save_version, version]);
}

/** Test-only counter delta helper. In-game TotalTimeSpent advances in
 * milliseconds on both online and offline action ticks. */
export function recordTrainingImport(
  previous: TrainingImports | null,
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
): TrainingImports | null {
  const key = identity(profile, catalog);
  if (!key || !catalog || !profile.simple_statistics) return null;
  const prior = previous?.identity === key ? previous.skills : null;
  const skills = new Map<string, Reading>();
  let rollback = false;
  let changed = false;
  for (const { id, is_combat } of catalog.skills) {
    const clock = is_combat ? "MelvorBase:CombatTotalTimeSpent" : id + "TotalTimeSpent";
    const ms = profile.simple_statistics[clock];
    const xp = profile.skills[id]?.xp;
    if (!Number.isFinite(ms) || ms < 0 || !Number.isFinite(xp) || xp < 0) continue;
    skills.set(id, { ms, xp, clock });
    const old = prior?.get(id);
    if (!old || ms !== old.ms || xp !== old.xp) changed = true;
    if (old && (ms < old.ms || xp < old.xp || old.clock !== clock)) rollback = true;
  }
  if (!skills.size) return null;
  if (prior && !rollback && skills.size === prior.size) {
    // A refresh of identical counters must not erase a measured interval.
    if (!changed) return previous;
    for (const [id, reading] of skills) {
      const old = prior.get(id);
      if (!old) continue;
      const xp = reading.xp - old.xp;
      const hours = (reading.ms - old.ms) / 3_600_000;
      if (xp > 0 && hours > 0 && Number.isFinite(xp / hours)) {
        reading.interval = { xp, hours, combatClock: reading.clock === "MelvorBase:CombatTotalTimeSpent" };
      }
    }
  }
  return { identity: key, skills };
}

export function observedTraining(
  imports: TrainingImports | null | undefined,
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
  skillId: string,
): ObservedTraining | undefined {
  if (!imports || identity(profile, catalog) !== imports.identity) return;
  if (skillId === "MelvorBase:Combat" && catalog) {
    // The aggregate tab counts all combat XP over a single shared clock.
    // Require complete, unedited readings for every participating skill.
    let xp = 0;
    let hours = 0;
    for (const skill of catalog.skills) {
      if (!skill.is_combat || skill.id === skillId) continue;
      const sample = imports.skills.get(skill.id);
      if (!sample || profile.skills[skill.id]?.xp !== sample.xp ||
          profile.simple_statistics?.[sample.clock] !== sample.ms) return;
      if (!sample.interval) continue;
      if (hours && hours !== sample.interval.hours) return;
      xp += sample.interval.xp;
      hours = sample.interval.hours;
    }
    if (hours > 0 && Number.isFinite(xp / hours)) return { xp, hours, combatClock: true };
    return;
  }
  const sample = imports.skills.get(skillId);
  if (sample && profile.skills[skillId]?.xp === sample.xp &&
      profile.simple_statistics?.[sample.clock] === sample.ms) return sample.interval;
}
