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

function hasItem(profile: PlayerProfile, itemId: string): boolean {
  if (
    profile.owned_pool.owned_items.includes(itemId) ||
    (profile.owned_pool.bank_quantities[itemId] ?? 0) > 0 ||
    (profile.owned_pool.consumable_quantities[itemId] ?? 0) > 0 ||
    (profile.equipped_items[itemId] ?? 0) > 0 ||
    (profile.equipped_toolbelt_items[itemId] ?? 0) > 0
  ) {
    return true;
  }
  return Object.values(profile.skill_loadouts).some(
    (loadout) =>
      Object.values(loadout.equipment).includes(itemId) ||
      Object.values(loadout.toolbelt).includes(itemId) ||
      loadout.food?.item_id === itemId ||
      loadout.potion?.item_id === itemId ||
      loadout.bait?.item_id === itemId ||
      loadout.trap?.item_id === itemId ||
      loadout.ammo?.item_id === itemId ||
      Object.values(loadout.extra_consumables ?? {}).some(
        (c) => c?.item_id === itemId,
      ),
  );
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
  if (!Number.isFinite(targetRank.point_percent_required)) return false;
  if (targetRank.point_percent_required <= 0) return true;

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
    return Object.values(profile.skill_loadouts).some(
      (loadout) => loadout.attack_stance === stanceId,
    );
  }
  if (u.check_items && u.check_items.length > 0) {
    return u.check_items.every((itemId) => hasItem(profile, itemId));
  }
  if (u.id.startsWith("gear|")) {
    const parts = u.id.split("|");
    if (parts.length === 4) {
      return hasItem(profile, parts[3]);
    }
  }
  if (u.id.startsWith("equip:") || u.id.startsWith("food:") || u.id.startsWith("trap:")) {
    // Fallback when `check_items` is absent: trailing namespaced item ID (`ns:item`).
    const parts = u.id.split(":");
    if (parts.length >= 3) {
      const itemId = `${parts[parts.length - 2]}:${parts[parts.length - 1]}`;
      return hasItem(profile, itemId);
    }
  }
  return false;
}

function isPhaseDone(
  phase: GuidePhase,
  profile: PlayerProfile,
  enclosureUpgrades: ReadonlyMap<string, ReadonlySet<string>>,
  masteryRanks?: CatalogIndexDto["mastery_guild_ranks"],
): boolean {
  const checkpoints = Object.entries(phase.target_checkpoints);
  const advances = Object.entries(phase.skills_advanced);
  const unlocks = phase.unlocks_gained;

  if (phase.kind === "Mastery" && unlocks.length > 0) {
    return unlocks.every((u) =>
      isUnlockSatisfied(u, profile, enclosureUpgrades, masteryRanks),
    );
  }
  if (unlocks.length > 0 && checkpoints.length === 0 && advances.length === 0) {
    return unlocks.every((u) =>
      isUnlockSatisfied(u, profile, enclosureUpgrades, masteryRanks),
    );
  }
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
  const cumXp: Record<string, number> = {};
  for (const [sid, [fromLvl]] of Object.entries(phase.skills_advanced)) {
    cumXp[sid] = standardXpForLevel(fromLvl);
  }

  const rawFracs: (number | null)[] = new Array(count).fill(null);
  const stepHours: number[] = new Array(count).fill(0);

  for (let k = 0; k < count; k++) {
    const s = steps[start + k];
    const span = Math.max(0, s.finish_hours - s.start_hours);
    stepHours[k] = span > 0 ? span : Math.max(0, s.active_hours);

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

  // Back-propagate completion for untimed/0-XP prep steps preceding a step with live XP progress.
  const effectiveFracs: number[] = new Array(count).fill(0);
  let seenLaterProgress = false;
  for (let k = count - 1; k >= 0; k--) {
    const rf = rawFracs[k];
    if (rf !== null) {
      effectiveFracs[k] = rf;
      if (rf > 1e-6) seenLaterProgress = true;
    } else {
      effectiveFracs[k] = seenLaterProgress ? 1 : 0;
    }
  }

  const incompleteIndices: number[] = [];
  for (let k = 0; k < count; k++) {
    if (effectiveFracs[k] < 1 - 1e-6) {
      incompleteIndices.push(k);
    }
  }

  let selectedOffset: number;
  if (incompleteIndices.length > 0) {
    const timedOffset = incompleteIndices.find(
      (k) => steps[start + k].active_hours > 0,
    );
    selectedOffset = timedOffset ?? incompleteIndices[0];
  } else {
    let lastTimed = count - 1;
    for (let k = count - 1; k >= 0; k--) {
      if (steps[start + k].active_hours > 0) {
        lastTimed = k;
        break;
      }
    }
    selectedOffset = lastTimed;
  }

  let totalStepHours = 0;
  let completedStepHours = 0;
  for (let k = 0; k < count; k++) {
    totalStepHours += stepHours[k];
    completedStepHours += stepHours[k] * effectiveFracs[k];
  }

  const remainingRatio =
    totalStepHours > 0
      ? Math.max(0, Math.min(1, 1 - completedStepHours / totalStepHours))
      : 1;

  return {
    stepIndex: start + selectedOffset,
    step: steps[start + selectedOffset],
    stepProgress: effectiveFracs[selectedOffset],
    remainingHours: phase.duration_hours * remainingRatio,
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
    Pick<CatalogIndexDto, "ranching_enclosures" | "mastery_guild_ranks">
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
  const rawDone = strategy.macro_phases.map((p) =>
    isPhaseDone(p, profile, enclosureUpgrades, masteryRanks),
  );
  let seenLaterDone = allTargetsReached;
  const effectiveDone = new Array<boolean>(rawDone.length).fill(false);
  for (let i = rawDone.length - 1; i >= 0; i--) {
    const ph = strategy.macro_phases[i];
    const isCheckpointFree =
      Object.keys(ph.target_checkpoints).length === 0 &&
      Object.keys(ph.skills_advanced).length === 0 &&
      ph.unlocks_gained.length === 0;
    const done =
      allTargetsReached || rawDone[i] || (isCheckpointFree && seenLaterDone);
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
  if (allTargetsReached) {
    completedPhases = strategy.macro_phases.length;
    remainingHours = 0;
    activePhase = null;
    liveNextAction = null;
  } else if (activePhase) {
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
        next_interaction_hours: cardStep
          ? Math.max(0, cardStep.next_interaction_hours - cardStep.start_hours)
          : baseNext.next_interaction_hours,
        passive_directives:
          baseNext.passive_directives.length > 0
            ? baseNext.passive_directives
            : activePhase.passive_directives.length > 0
              ? activePhase.passive_directives
              : strategy.passive_summary.slice(0, 4),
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

      const nextUnlockPhase = strategy.macro_phases.find(
        (p) => phaseStatus[p.id] !== "done" && p.unlocks_gained.length > 0,
      );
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
        passive_directives:
          activePhase.passive_directives.length > 0
            ? activePhase.passive_directives
            : strategy.passive_summary.slice(0, 4),
        upcoming_unlock:
          nextUnlockPhase?.unlocks_gained[0]?.label ??
          strategy.what_to_do_next?.upcoming_unlock ??
          null,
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
        passive_directives:
          activePhase.passive_directives.length > 0
            ? activePhase.passive_directives
            : strategy.passive_summary.slice(0, 4),
        upcoming_unlock: activePhase.unlocks_gained[0]?.label ?? null,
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
      const nextUnlockPhase = strategy.macro_phases.find(
        (p) => phaseStatus[p.id] !== "done" && p.unlocks_gained.length > 0,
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
        upcoming_unlock: nextUnlockPhase?.unlocks_gained[0]?.label ?? null,
        reason:
          completedPhases > 0
            ? `Synced with your save (${completedPhases}/${strategy.macro_phases.length} phases complete) — maintain passive lanes while they grow.`
            : "Maintain concurrent passive lanes while they grow.",
      };
    }
  } else if (strategy.macro_phases.length === 0) {
    liveNextAction = strategy.what_to_do_next ?? null;
  }

  // Detect meaningful drift relative to the baseline snapshot when the guide was pinned.
  const driftReasons: string[] = [];
  if (pinnedRecord && !allTargetsReached) {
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
