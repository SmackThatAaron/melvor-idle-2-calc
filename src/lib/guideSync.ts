import { guideConditions } from "./planner";
import type {
  GuidePhase,
  GuideStrategy,
  NextActionCard,
  PinnedGuideRecord,
  PlanStep,
  UnlockMilestone,
} from "./planner";
import {
  getEffectiveConsumableQty,
  standardXpForLevel,
  type CatalogIndexDto,
  type PlayerProfile,
  type ConsumableSlotConfig,
  type SkillLoadout,
} from "./types";

export type PhaseSyncStatus = "done" | "active" | "upcoming";

export interface GuideSyncState {
  phaseStatus: Record<string, PhaseSyncStatus>;
  completedPhases: number;
  totalPhases: number;
  remainingHours: number;
  activePhase: GuidePhase | null;
  liveNextAction: NextActionCard | null;
  driftReasons: string[];
  allTargetsReached: boolean;
}

function usableSlot(profile: PlayerProfile, slot: ConsumableSlotConfig | null | undefined, itemId: string) {
  if (!slot?.enabled || slot.item_id !== itemId) return false;
  if (slot.quantity_override != null) return slot.quantity_override > 0;
  return slot.depletion_mode !== "Deplete" || getEffectiveConsumableQty(profile.owned_pool, itemId) > 0;
}

function equipped(
  profile: PlayerProfile,
  loadout: SkillLoadout | undefined,
  item: string,
  slot?: string,
): boolean {
  if (!loadout) return false;
  if (slot) {
    if (loadout.equipment[slot] === item || loadout.toolbelt[slot] === item) return true;
    if (slot === "food") return usableSlot(profile, loadout.food, item);
    return usableSlot(profile, loadout.extra_consumables?.[slot], item) ||
      usableSlot(profile, loadout.potion, item) ||
      usableSlot(profile, loadout.ammo, item) ||
      usableSlot(profile, loadout.bait, item) ||
      usableSlot(profile, loadout.trap, item);
  }
  return Object.values(loadout.equipment).includes(item) ||
    Object.values(loadout.toolbelt).includes(item) ||
    [loadout.food, loadout.potion, loadout.bait, loadout.trap, loadout.ammo,
      ...Object.values(loadout.extra_consumables ?? {})].some(cfg => usableSlot(profile, cfg, item));
}

function hasItem(profile: PlayerProfile, itemId: string): boolean {
  return profile.owned_pool.owned_items.includes(itemId) ||
    getEffectiveConsumableQty(profile.owned_pool, itemId) > 0 ||
    (profile.equipped_items[itemId] ?? 0) > 0 ||
    (profile.equipped_toolbelt_items[itemId] ?? 0) > 0 ||
    Object.values(profile.skill_loadouts).some(loadout => equipped(profile, loadout, itemId));
}

/** Splits a pair of namespaced IDs (`ns:a:ns:b`) into `[ns:a, ns:b]`. */
function splitTwoNamespacedIds(rest: string): [string, string] | null {
  const parts = rest.split(":");
  if (parts.length === 4) {
    return [`${parts[0]}:${parts[1]}`, `${parts[2]}:${parts[3]}`];
  }
  if (parts.length === 2) {
    return [parts[0], parts[1]];
  }
  return null;
}

function parseRanchUnlock(
  unlockId: string,
): { subkind: string; landId: string; targetId: string } | null {
  if (!unlockId.startsWith("ranch:")) return null;
  // Handles both `ranch:<kind>:<land>:<target>` and legacy `ranch:ranch:<kind>:<land>:<target>`.
  let rest = unlockId.slice("ranch:".length);
  if (rest.startsWith("ranch:")) {
    rest = rest.slice("ranch:".length);
  }
  const kindSep = rest.indexOf(":");
  if (kindSep <= 0) return null;
  const subkind = rest.slice(0, kindSep);
  const pair = splitTwoNamespacedIds(rest.slice(kindSep + 1));
  if (!pair) return null;
  return { subkind, landId: pair[0], targetId: pair[1] };
}

function buildEnclosureUpgradeGraph(
  strategy: GuideStrategy,
  catalog?: Partial<Pick<CatalogIndexDto, "ranching_enclosures">> | null,
): Map<string, Set<string>> {
  const graph = new Map<string, Set<string>>();
  const addEdge = (fromId: string, toId: string) => {
    if (!fromId || !toId || fromId === toId) return;
    let nexts = graph.get(fromId);
    if (!nexts) {
      nexts = new Set<string>();
      graph.set(fromId, nexts);
    }
    nexts.add(toId);
  };

  for (const enc of catalog?.ranching_enclosures ?? []) {
    if (enc.upgrades_to) {
      addEdge(enc.id, enc.upgrades_to);
    }
  }

  // Also infer per-land upgrade transitions from the guide's own ordered phases
  // so callers without `catalog` still treat upgraded enclosures as satisfying earlier builds.
  const lastEnclosureByLand = new Map<string, string>();
  for (const phase of strategy.macro_phases) {
    for (const u of phase.unlocks_gained) {
      const parsed = parseRanchUnlock(u.id);
      if (!parsed) continue;
      if (parsed.subkind === "build" || parsed.subkind === "land_build") {
        lastEnclosureByLand.set(parsed.landId, parsed.targetId);
      } else if (parsed.subkind === "upgrade_enclosure") {
        const prev = lastEnclosureByLand.get(parsed.landId);
        if (prev && prev !== parsed.targetId) {
          addEdge(prev, parsed.targetId);
        }
        lastEnclosureByLand.set(parsed.landId, parsed.targetId);
      }
    }
  }

  return graph;
}

function enclosureSatisfiesTarget(
  currentId: string | undefined,
  targetId: string,
  upgradeGraph: ReadonlyMap<string, ReadonlySet<string>>,
): boolean {
  if (!currentId) return false;
  if (currentId === targetId) return true;
  const visited = new Set<string>([targetId]);
  const queue: string[] = [targetId];
  while (queue.length > 0) {
    const id = queue.shift()!;
    const nexts = upgradeGraph.get(id);
    if (!nexts) continue;
    for (const nextId of nexts) {
      if (nextId === currentId) return true;
      if (!visited.has(nextId)) {
        visited.add(nextId);
        queue.push(nextId);
      }
    }
  }
  return false;
}

export function isMasteryRankSatisfied(
  ranksSource: Pick<PlayerProfile, "mastery_guild_ranks"> | Record<string, string[]>,
  skillId: string | null,
  rankId: string,
  masteryRanks?: CatalogIndexDto["mastery_guild_ranks"],
): boolean {
  const rankMap: Record<string, string[]> =
    "mastery_guild_ranks" in ranksSource &&
    ranksSource.mastery_guild_ranks != null &&
    typeof ranksSource.mastery_guild_ranks === "object" &&
    !Array.isArray(ranksSource.mastery_guild_ranks)
      ? ranksSource.mastery_guild_ranks
      : (ranksSource as Record<string, string[]>);

  const targetRank = masteryRanks?.find((r) => r.id === rankId);
  const resolvedSkillId = skillId ?? targetRank?.skill_id ?? null;

  const owned = resolvedSkillId
    ? (rankMap[resolvedSkillId] ?? [])
    : Object.values(rankMap).flat();

  if (owned.includes(rankId)) return true;
  if (!masteryRanks || !targetRank || !resolvedSkillId) return false;
  if (targetRank.skill_id && targetRank.skill_id !== resolvedSkillId) return false;
  if (!Number.isFinite(targetRank.point_percent_required) || targetRank.point_percent_required < 0) {
    return false;
  }
  if (targetRank.point_percent_required === 0) return true;

  for (const ownedId of owned) {
    const ownedRank = masteryRanks.find((r) => r.id === ownedId);
    if (
      ownedRank &&
      (!ownedRank.skill_id || ownedRank.skill_id === resolvedSkillId) &&
      ownedRank.point_percent_required >= targetRank.point_percent_required
    ) {
      return true;
    }
  }
  return false;
}

function isUnlockSatisfied(
  u: UnlockMilestone,
  profile: PlayerProfile,
  enclosureUpgrades: ReadonlyMap<string, ReadonlySet<string>>,
  combatSkills: ReadonlySet<string>,
  masteryRanks?: CatalogIndexDto["mastery_guild_ranks"],
): boolean {
  if (u.id.startsWith("shop:")) {
    // Format: shop:<purchase_id>:<count>
    const lastColon = u.id.lastIndexOf(":");
    if (lastColon > 5) {
      const pid = u.id.slice(5, lastColon);
      const count = Number(u.id.slice(lastColon + 1)) || 1;
      return (profile.shop_purchases[pid] ?? 0) >= count;
    }
  }
  if (u.id.startsWith("shortcut:")) {
    const shortcutId = u.id.slice("shortcut:".length);
    return profile.agility_shortcuts.includes(shortcutId);
  }
  if (u.id.startsWith("guild:")) {
    const rankId = u.id.slice("guild:".length);
    const targetRank = masteryRanks?.find((r) => r.id === rankId);
    const inferredSkillId =
      targetRank?.skill_id ??
      (targetRank && u.affected_skills.length === 1 ? u.affected_skills[0] : null);
    return isMasteryRankSatisfied(profile, inferredSkillId, rankId, masteryRanks);
  }
  if (u.id.startsWith("quest:")) {
    const qid = u.id.slice("quest:".length);
    return profile.completed_quests.includes(qid);
  }
  if (u.id.startsWith("farming_plot:")) {
    const plotId = u.id.slice("farming_plot:".length);
    return (
      profile.farming.unlocked_plots.includes(plotId) ||
      profile.unlocked_farming_plots.includes(plotId)
    );
  }
  if (u.id.startsWith("astrology:")) {
    const pair = splitTwoNamespacedIds(u.id.slice("astrology:".length));
    if (pair) {
      const [constId, nodeId] = pair;
      const st = profile.astrology_constellations[constId];
      return Boolean(
        st &&
          (st.unlocked_minor_nodes.includes(nodeId) ||
            st.unlocked_major_nodes.includes(nodeId)),
      );
    }
  }
  if (u.id.startsWith("ranch:")) {
    const parsed = parseRanchUnlock(u.id);
    if (parsed) {
      const { subkind, landId, targetId } = parsed;
      const enc = profile.ranching.enclosures[landId];
      if (subkind === "enclosure_upgrade") {
        return Boolean(enc?.active_upgrades.includes(targetId));
      }
      const enclosureMatches =
        enclosureSatisfiesTarget(enc?.enclosure_id, targetId, enclosureUpgrades) ||
        enclosureSatisfiesTarget(
          profile.unlocked_ranching_enclosures[landId],
          targetId,
          enclosureUpgrades,
        );
      if (subkind === "build" || subkind === "upgrade_enclosure") {
        return enclosureMatches;
      }
      if (subkind === "land_build") {
        const landUnlocked =
          profile.ranching.unlocked_lands.includes(landId) ||
          profile.unlocked_ranching_lands.includes(landId);
        return landUnlocked && enclosureMatches;
      }
    }
  }
  if (u.id.startsWith("trapless:")) {
    return Boolean(profile.skill_loadouts["MelvorBase:Hunting"]?.trapless_enabled);
  }
  if (u.id.startsWith("stance:")) {
    const stanceId = u.id.slice("stance:".length);
    return profile.skill_loadouts["MelvorBase:Combat"]?.attack_stance === stanceId;
  }
  if (u.id.startsWith("food:")) {
    const pair = splitTwoNamespacedIds(u.id.slice(5));
    return !!pair && usableSlot(profile, profile.skill_loadouts[pair[0]]?.food, pair[1]);
  }
  if (u.id.startsWith("trap:")) {
    const pair = splitTwoNamespacedIds(u.id.slice(5));
    const hunting = profile.skill_loadouts["MelvorBase:Hunting"];
    return !!pair && !hunting?.trapless_enabled && usableSlot(profile, hunting?.trap, pair[1]);
  }
  if (u.id.startsWith("gear|")) {
    const [, skill, slot, item] = u.id.split("|");
    return !!(skill && slot && item) && equipped(profile, profile.skill_loadouts[skill], item, slot);
  }
  if (/^(equip|acquire|set):/.test(u.id)) {
    const parts = u.id.split(":");
    // Upgrade IDs carry the exact skill and slot:
    // - equip:{skill}:{slot}:{item}
    // - acquire:{skill}:{slot}:{item}:{source_id}
    // Set milestones and old single-item records only carry the list of affected skills.
    if (parts[0] !== "set" && parts.length >= 6) {
      const skill = parts.slice(1, 3).join(":");
      const slot = parts[3] === "food" ? "food" : parts.slice(3, 5).join(":");
      const itemStart = parts[3] === "food" ? 4 : 5;
      const fallbackItem =
        parts.length >= itemStart + 2
          ? parts.slice(itemStart, itemStart + 2).join(":")
          : parts.slice(-2).join(":");
      const items = u.check_items?.length ? u.check_items : [fallbackItem];
      return items.every(item => equipped(profile, profile.skill_loadouts[skill], item, slot));
    }
    const items = u.check_items?.length ? u.check_items : [parts.slice(-2).join(":")];
    return u.affected_skills.length > 0 && u.affected_skills.every(sid => {
      const skill = combatSkills.has(sid) ? "MelvorBase:Combat" : sid;
      return items.every(item => equipped(profile, profile.skill_loadouts[skill], item));
    });
  }
  return !!u.check_items?.length && u.check_items.every(item => hasItem(profile, item));
}

function isPhaseDone(
  phase: GuidePhase,
  profile: PlayerProfile,
  satisfied: (unlock: UnlockMilestone) => boolean,
): boolean {
  const checkpoints = Object.entries(phase.target_checkpoints);
  const advances = Object.entries(phase.skills_advanced);
  const unlocks = phase.unlocks_gained;

  if (phase.kind === "Mastery") {
    // A different weapon, supply source or plot can reach the same rank.
    // Only the guild awards are required once they appear in the phase.
    const ranks = unlocks.filter((u) => u.id.startsWith("guild:"));
    if (ranks.length > 0) {
      return ranks.every(satisfied);
    }
  }
  const onlyUnlocks = checkpoints.length === 0 && advances.length === 0;
  if (unlocks.length && onlyUnlocks) return unlocks.every(satisfied);
  // Levels can outlast an interim kit but never prove a required purchase.
  const required = phase.kind === "Unlock" || phase.kind === "Upgrade"
    ? unlocks
    : unlocks.filter(u => /^(shop|guild|quest|shortcut|ranch|farming_plot|astrology):/.test(u.id));
  if (!required.every(satisfied)) return false;
  if (checkpoints.length > 0) {
    return checkpoints.every(
      ([sid, lvl]) => (profile.skills[sid]?.level ?? 1) >= lvl,
    );
  }
  if (advances.length > 0) {
    return advances.every(
      ([sid, [, toLvl]]) => (profile.skills[sid]?.level ?? 1) >= toLvl,
    );
  }
  return false;
}

export function masteryStepDone(step: PlanStep, profile: PlayerProfile): boolean {
  const guild = step.mastery;
  if (!guild?.task_ids.length) return false;
  const saved = profile.mastery_guild_task_progress?.[guild.skill_id];
  return guild.task_ids.every(id => saved?.[id]?.completed);
}

export function liveMasteryLabel(step: PlanStep, profile: PlayerProfile): string {
  const guild = step.mastery;
  const titles = guild?.bundle_titles;
  if (!guild || !titles?.length || titles.length !== guild.task_ids.length) return step.label;
  const saved = profile.mastery_guild_task_progress?.[guild.skill_id];
  const pending = titles.filter((_, i) => !saved?.[guild.task_ids[i]]?.completed);
  if (!pending.length || pending.length === titles.length) return step.label;
  // Keep activity, loadout and resupply instructions around the exact title list.
  return step.label.replace(titles.join(" + "), () => pending.join(" + "));
}

interface ActivePhaseProgress {
  stepIndex: number | null;
  step: PlanStep | null;
  stepProgress: number;
  remainingHours: number;
}

function evaluateActivePhaseProgress(
  phase: GuidePhase,
  steps: PlanStep[],
  profile: PlayerProfile,
  baselineXp?: Record<string, number>,
): ActivePhaseProgress {
  const start = Math.max(0, phase.active_step_start);
  const end = Math.min(phase.active_step_end, steps.length);
  if (end <= start) {
    return {
      stepIndex: null,
      step: null,
      stepProgress: 0,
      remainingHours: phase.duration_hours,
    };
  }

  const count = end - start;
  // Anchor each skill at the planning snapshot, including XP earned before this phase.
  const cumXp: Record<string, number> = {};
  if (baselineXp) {
    for (let i = 0; i < start; ++i) {
      for (const [sid, xp] of Object.entries(steps[i].xp_by_skill)) {
        cumXp[sid] = (cumXp[sid] ?? baselineXp[sid] ?? 0) + xp;
      }
    }
  }
  for (const [sid, [fromLvl]] of Object.entries(phase.skills_advanced)) {
    cumXp[sid] = Math.max(standardXpForLevel(fromLvl), cumXp[sid] ?? baselineXp?.[sid] ?? 0);
  }

  const rawFracs: (number | null)[] = new Array(count).fill(null);
  const stepHours: number[] = new Array(count).fill(0);

  for (let k = 0; k < count; k++) {
    const s = steps[start + k];
    const span = Math.max(0, s.finish_hours - s.start_hours);
    stepHours[k] = span > 0 ? span : Math.max(0, s.active_hours);

    if (baselineXp) {
      for (const sid of Object.keys(s.xp_by_skill)) cumXp[sid] ??= baselineXp[sid] ?? 0;
    }
    const trackedGains = Object.entries(s.xp_by_skill).filter(
      ([sid, xp]) => xp > 0 && Object.prototype.hasOwnProperty.call(cumXp, sid),
    );
    if (trackedGains.length > 0) {
      let minFrac = 1;
      for (const [sid, xpGain] of trackedGains) {
        const before = cumXp[sid];
        const live = Math.max(
          profile.skills[sid]?.xp ?? 0,
          standardXpForLevel(profile.skills[sid]?.level ?? 1),
        );
        const frac = Math.max(0, Math.min(1, (live - before) / xpGain));
        if (frac < minFrac) minFrac = frac;
        cumXp[sid] = before + xpGain;
      }
      rawFracs[k] = minFrac;
    }
  }

  // Back-propagate completion for untimed/0-XP prep steps preceding a step with live XP progress,
  // and for non-mastery prep steps immediately preceding a completed mastery task in a Mastery phase.
  const effectiveFracs: number[] = new Array(count).fill(0);
  let seenLaterProgress = false;
  let nextMasteryCompleted = false;
  const laterTasks = new Set<string>();
  for (let k = count - 1; k >= 0; k--) {
    const step = steps[start + k];
    const guild = step.mastery;
    let rf = rawFracs[k];
    if (guild?.task_ids.length) {
      // Completion can precede expected XP. XP alone cannot finish the last
      // leg, but can still advance earlier training and resupply segments.
      if (masteryStepDone(step, profile)) {
        rf = 1;
        nextMasteryCompleted = true;
      } else {
        nextMasteryCompleted = false;
        if (!guild.task_ids.every(id => laterTasks.has(id))) rf = 0;
      }
      for (const id of guild.task_ids) laterTasks.add(id);
    } else if (phase.kind === "Mastery" && nextMasteryCompleted) {
      rf = 1;
    }
    if (rf !== null) {
      effectiveFracs[k] = rf;
      if (rf > 1e-6) seenLaterProgress = true;
    } else {
      effectiveFracs[k] = seenLaterProgress && stepHours[k] === 0 ? 1 : 0;
    }
  }

  const incompleteIndices: number[] = [];
  for (let k = 0; k < count; k++) {
    if (effectiveFracs[k] < 1 - 1e-6) {
      incompleteIndices.push(k);
    }
  }

  const isTimedStep = (k: number) =>
    steps[start + k].active_hours > 0 ||
    steps[start + k].passive_hours > 0 ||
    stepHours[k] > 0;

  let selectedOffset: number | null;
  if (incompleteIndices.length > 0) {
    const timedOffset = incompleteIndices.find(isTimedStep);
    selectedOffset = timedOffset ?? incompleteIndices[0];
  } else if (steps.slice(start, end).some(step => step.mastery?.task_ids.length)) {
    // A missing rank may require a different task. Don't repeat the last
    // confirmed task or go back to its preparation step.
    selectedOffset = null;
  } else {
    let lastTimed = count - 1;
    for (let k = count - 1; k >= 0; k--) {
      if (isTimedStep(k)) {
        lastTimed = k;
        break;
      }
    }
    selectedOffset = lastTimed;
  }

  // Credit overlapping spans only once. A completed one-hour active task
  // can account for at most one hour of a concurrent two-hour grow.
  const spans = stepHours.map((hours, k) => {
    const from = steps[start + k].start_hours;
    return { from, to: from + hours * effectiveFracs[k] };
  }).sort((a, b) => a.from - b.from);
  let credited = 0;
  let through = 0;
  for (const { from, to } of spans) {
    credited += Math.max(0, to - Math.max(from, through));
    through = Math.max(through, to);
  }

  return {
    stepIndex: selectedOffset === null ? null : start + selectedOffset,
    step: selectedOffset === null ? null : steps[start + selectedOffset],
    stepProgress: selectedOffset === null ? 0 : effectiveFracs[selectedOffset],
    remainingHours: Math.max(0, phase.duration_hours - credited),
  };
}

/**
 * Reconcile a saved/computed `GuideStrategy` against the live character `.sav` profile.
 * Automatically checks off completed phases, advances the top "What to do next" banner,
 * and flags meaningful off-route drift so the player can re-anchor in 1 click.
 */
export function syncGuideWithProfile(
  strategy: GuideStrategy,
  targets: Record<string, number>,
  profile: PlayerProfile,
  pinnedRecord: PinnedGuideRecord | null,
  masteryTargets: Record<string, string> = {},
  catalog?: Partial<
    Pick<CatalogIndexDto, "ranching_enclosures" | "mastery_guild_ranks" | "fingerprint" | "skills">
  > | null,
): GuideSyncState {
  const phaseStatus: Record<string, PhaseSyncStatus> = {};
  let completedPhases = 0;
  let remainingHours = 0;
  let activePhase: GuidePhase | null = null;

  const hasLevelTargets = Object.keys(targets).length > 0;
  const hasMasteryTargets = Object.keys(masteryTargets).length > 0;
  const levelsMet = Object.entries(targets).every(
    ([sid, lvl]) => (profile.skills[sid]?.level ?? 1) >= lvl,
  );
  const masteryRanks = catalog?.mastery_guild_ranks;
  const masteriesMet = Object.entries(masteryTargets).every(([sid, rankId]) =>
    isMasteryRankSatisfied(profile, sid, rankId, masteryRanks),
  );
  const allTargetsReached =
    (hasLevelTargets || hasMasteryTargets) && levelsMet && masteriesMet;

  const enclosureUpgrades = buildEnclosureUpgradeGraph(strategy, catalog);
  const combatSkills = new Set(catalog?.skills?.filter(s => s.is_combat).map(s => s.id));
  const satisfied = (u: UnlockMilestone) =>
    isUnlockSatisfied(u, profile, enclosureUpgrades, combatSkills, masteryRanks);
  const rawDone = strategy.macro_phases.map(p => isPhaseDone(p, profile, satisfied));
  let seenLaterDone = allTargetsReached;
  const effectiveDone = new Array<boolean>(rawDone.length).fill(false);
  for (let i = rawDone.length - 1; i >= 0; i--) {
    const ph = strategy.macro_phases[i];
    const isCheckpointFree =
      Object.keys(ph.target_checkpoints).length === 0 &&
      Object.keys(ph.skills_advanced).length === 0 &&
      ph.unlocks_gained.length === 0;
    // Later XP or an unrelated purchase cannot prove a timed gather. For
    // checkpoint-free preparation, confirm the required output is available.
    let prepReady = false;
    if (!strategy.is_preview && isCheckpointFree && ph.kind === "Prepare") {
      const netOutputs: Record<string, number> = {};
      for (const step of strategy.route.steps.slice(ph.active_step_start, ph.active_step_end)) {
        for (const [id, qty] of Object.entries(step.inputs)) {
          if (qty > 0 && netOutputs[id] != null) {
            netOutputs[id] = Math.max(0, netOutputs[id] - qty);
          }
        }
        for (const [id, qty] of Object.entries(step.outputs)) {
          if (qty > 0) netOutputs[id] = (netOutputs[id] ?? 0) + qty;
        }
      }
      const entries = Object.entries(netOutputs).filter(([, qty]) => qty > 1e-9);
      prepReady = entries.length > 0 && entries.every(([id, qty]) =>
        getEffectiveConsumableQty(profile.owned_pool, id) >= qty + (pinnedRecord?.baselineBank[id] ?? 0) - 1e-9);
    }
    const done = allTargetsReached || rawDone[i] || prepReady ||
      (isCheckpointFree && ph.duration_hours <= 0 && seenLaterDone);
    effectiveDone[i] = done;
    if (done) seenLaterDone = true;
  }

  let activeProgress: ActivePhaseProgress | null = null;
  for (let i = 0; i < strategy.macro_phases.length; i++) {
    const phase = strategy.macro_phases[i];
    if (effectiveDone[i]) {
      phaseStatus[phase.id] = "done";
      completedPhases += 1;
    } else if (!activePhase) {
      phaseStatus[phase.id] = "active";
      activePhase = phase;
      activeProgress = evaluateActivePhaseProgress(
        phase,
        strategy.route.steps,
        profile,
        pinnedRecord?.baselineXp ?? (strategy.is_preview
          ? Object.fromEntries(Object.entries(profile.skills).map(([sid, skill]) => [sid, skill.xp]))
          : undefined),
      );
      remainingHours += activeProgress.remainingHours;
    } else {
      phaseStatus[phase.id] = "upcoming";
      remainingHours += phase.duration_hours;
    }
  }

  // Build live "What to do next" anchored to the active phase's current step (or instant
  // unlock/mastery claim / passive growth directive when the active phase has 0 timed steps).
  let liveNextAction: NextActionCard | null = null;
  const pendingUnlock = strategy.macro_phases
    .filter(p => phaseStatus[p.id] !== "done")
    .flatMap(p => p.unlocks_gained)
    .find(u => !satisfied(u));
  const exhaustedMastery = activePhase && activeProgress?.stepIndex === null &&
    strategy.route.steps.slice(activePhase.active_step_start, activePhase.active_step_end)
      .some(step => step.mastery?.task_ids.length);
  if (allTargetsReached) {
    completedPhases = strategy.macro_phases.length;
    remainingHours = 0;
    activePhase = null;
    liveNextAction = null;
  } else if (activePhase && !exhaustedMastery) {
    const activeStep = activeProgress?.step ?? null;
    const activeStepIndex = activeProgress?.stepIndex ?? activePhase.active_step_start;
    const baseNext = strategy.what_to_do_next ?? null;

    if (
      completedPhases === 0 &&
      baseNext &&
      baseNext.phase_id === activePhase.id &&
      (activeProgress?.stepIndex == null ||
        activeProgress.stepIndex === baseNext.step_index)
    ) {
      const cardStep = strategy.route.steps[baseNext.step_index];
      liveNextAction = {
        ...baseNext,
        upcoming_unlock: pendingUnlock?.label ?? null,
        next_interaction_hours: cardStep
          ? Math.max(0, cardStep.next_interaction_hours - cardStep.start_hours)
          : baseNext.next_interaction_hours,
        passive_directives:
          baseNext.passive_directives.length > 0
            ? baseNext.passive_directives
            : activePhase.passive_directives.slice(0, 4),
      };
    } else if (activeStep) {
      const laterConsumed = new Set<string>();
      for (let si = activeStepIndex + 1; si < strategy.route.steps.length; si++) {
        for (const [itemId, qty] of Object.entries(
          strategy.route.steps[si].inputs,
        )) {
          if (qty > 0) laterConsumed.add(itemId);
        }
      }
      for (const p of strategy.macro_phases) {
        if (phaseStatus[p.id] === "done") continue;
        for (const d of p.passive_directives) {
          for (const [itemId, qty] of Object.entries(d.supplies_needed)) {
            if (qty > 0) laterConsumed.add(itemId);
          }
        }
      }
      const collectTargets: Record<string, number> = {};
      for (const [itemId, qty] of Object.entries(activeStep.outputs)) {
        if (qty > 0 && laterConsumed.has(itemId)) {
          collectTargets[itemId] = qty;
        }
      }
      const collectRequired: Record<string, number> = {};
      for (const [itemId, qty] of Object.entries(
        activeStep.required_outputs ?? {},
      )) {
        if (qty > 0 && Object.prototype.hasOwnProperty.call(collectTargets, itemId)) {
          collectRequired[itemId] = qty;
        }
      }

      liveNextAction = {
        phase_id: activePhase.id,
        step_index: activeStepIndex,
        active_label: activeStep.label,
        active_skill_id: activeStep.skill_id,
        active_actions: activeStep.actions,
        active_hours: activeStep.active_hours,
        next_interaction_hours: Math.max(
          0,
          activeStep.next_interaction_hours - activeStep.start_hours,
        ),
        collect_targets: collectTargets,
        collect_required: collectRequired,
        passive_directives: activePhase.passive_directives.slice(0, 4),
        upcoming_unlock: pendingUnlock?.label ?? null,
        reason:
          completedPhases > 0
            ? `Synced with your save (${completedPhases}/${strategy.macro_phases.length} phases complete).`
            : strategy.what_to_do_next?.reason ??
              "Optimal opening step across your selected skills and shared supplies.",
      };
    } else if (activePhase.unlocks_gained.length > 0) {
      liveNextAction = {
        phase_id: activePhase.id,
        step_index: -1,
        active_label: `Claim ${activePhase.title}`,
        active_skill_id: activePhase.unlocks_gained[0]?.affected_skills[0] ?? "",
        active_actions: 0,
        active_hours: 0,
        next_interaction_hours: 0,
        collect_targets: {},
        collect_required: {},
        passive_directives: activePhase.passive_directives.slice(0, 4),
        upcoming_unlock: pendingUnlock?.label ?? null,
        reason: `Synced with your save (${completedPhases}/${strategy.macro_phases.length} phases complete) — claim ready milestone.`,
      };
    } else if (activePhase.passive_directives.length > 0) {
      const firstDir = activePhase.passive_directives[0];
      const passiveSkillId =
        Object.keys(activePhase.target_checkpoints)[0] ??
        Object.keys(activePhase.skills_advanced)[0] ??
        (firstDir.lane === "Farming"
          ? "MelvorBase:Farming"
          : firstDir.lane === "Ranching"
            ? "MelvorBase:Ranching"
            : "");
      const passiveHours = Math.max(
        activePhase.duration_hours,
        ...activePhase.passive_directives.map((d) => d.duration_hours),
      );
      liveNextAction = {
        phase_id: activePhase.id,
        step_index: -1,
        active_label:
          activePhase.title || `Maintain ${firstDir.lane}: ${firstDir.label}`,
        active_skill_id: passiveSkillId,
        active_actions: 0,
        active_hours: 0,
        next_interaction_hours: passiveHours,
        collect_targets: {},
        collect_required: {},
        passive_directives: activePhase.passive_directives,
        upcoming_unlock: pendingUnlock?.label ?? null,
        reason:
          completedPhases > 0
            ? `Synced with your save (${completedPhases}/${strategy.macro_phases.length} phases complete) — maintain passive lanes while they grow.`
            : "Maintain concurrent passive lanes while they grow.",
      };
    }
  } else if (strategy.macro_phases.length === 0) {
    liveNextAction = strategy.what_to_do_next ?? null;
  }

  if (liveNextAction && activeProgress?.step?.mastery?.bundle_titles) {
    liveNextAction.active_label = liveMasteryLabel(activeProgress.step, profile);
  }
  if (liveNextAction && activeProgress?.step && activeProgress.stepProgress > 0) {
    const done = activeProgress.stepProgress;
    const card = liveNextAction;
    card.active_actions = Math.max(0, Math.ceil(card.active_actions * (1 - done) - 1e-9));
    card.next_interaction_hours = Math.max(0, card.next_interaction_hours - card.active_hours * done);
    card.active_hours *= 1 - done;
    // Keep planned material requirements explicit. XP progress does not
    // establish that a random or conditional output has been delivered.
  }

  // Detect meaningful drift relative to the baseline snapshot when the guide was pinned.
  const driftReasons: string[] = [];
  if (exhaustedMastery) {
    driftReasons.push("The planned tasks are complete but the rank is still pending. Recalculate from your latest save.");
  }
  if (pinnedRecord && !allTargetsReached) {
    if (!pinnedRecord.conditions || !pinnedRecord.baselineXp) {
      driftReasons.push("This older guide has no exact starting XP or simulation settings. Recalculate to update its estimates.");
    } else if (guideConditions(profile, catalog?.fingerprint) !== pinnedRecord.conditions) {
      driftReasons.push("The game data, simulator, schedule, loadout or supply settings changed. Recalculate before following the remaining steps.");
    }
    const plannedFinalLevels: Record<string, number> = {};
    for (const [sid, lvl] of Object.entries(strategy.route.final_levels)) {
      plannedFinalLevels[sid] = Math.max(plannedFinalLevels[sid] ?? 0, lvl);
    }
    for (const ph of strategy.macro_phases) {
      for (const [sid, [, toLvl]] of Object.entries(ph.skills_advanced)) {
        plannedFinalLevels[sid] = Math.max(plannedFinalLevels[sid] ?? 0, toLvl);
      }
      for (const [sid, lvl] of Object.entries(ph.target_checkpoints)) {
        plannedFinalLevels[sid] = Math.max(plannedFinalLevels[sid] ?? 0, lvl);
      }
    }

    let offRouteLevels = 0;
    for (const [sid, prog] of Object.entries(profile.skills)) {
      if (sid in targets || sid in masteryTargets) continue;
      const baseLvl = pinnedRecord.baselineLevels[sid] ?? 1;
      const delta = prog.level - baseLvl;
      if (delta < 5) continue;
      const plannedFinal = plannedFinalLevels[sid];
      if (plannedFinal != null && prog.level <= plannedFinal + 4) {
        continue;
      }
      offRouteLevels += 1;
    }
    if (offRouteLevels > 0) {
      driftReasons.push(
        `${offRouteLevels} non-target ${offRouteLevels === 1 ? "skill" : "skills"} gained 5+ levels since this guide was generated.`,
      );
    }

    // Check if key supplies needed for the remaining portion of the active step dropped
    // below what is needed (accounting for partial step progress and consumable stock).
    const activeStep = activeProgress?.step ?? null;
    if (activeStep) {
      const progress = activeProgress?.stepProgress ?? 0;
      let depletedSupplies = 0;
      for (const [itemId, needed] of Object.entries(activeStep.inputs)) {
        if (needed <= 0) continue;
        const remainingNeeded = needed * (1 - progress);
        if (remainingNeeded <= 1e-6) continue;
        const baseQty = pinnedRecord.baselineBank[itemId] ?? 0;
        const curQty = getEffectiveConsumableQty(profile.owned_pool, itemId);
        const expectedRemainingStock = Math.max(0, baseQty - needed * progress);
        if (
          baseQty >= needed * 0.5 &&
          curQty < remainingNeeded - 1e-6 &&
          curQty < expectedRemainingStock * 0.5
        ) {
          depletedSupplies += 1;
        }
      }
      if (depletedSupplies > 0) {
        driftReasons.push(
          `Bank stock for ${depletedSupplies} planned ${depletedSupplies === 1 ? "supply" : "supplies"} dropped noticeably.`,
        );
      }
    }
  }

  return {
    phaseStatus,
    completedPhases,
    totalPhases: strategy.macro_phases.length,
    remainingHours,
    activePhase,
    liveNextAction,
    driftReasons,
    allTargetsReached,
  };
}
