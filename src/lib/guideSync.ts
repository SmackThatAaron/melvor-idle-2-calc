import type {
  GuidePhase,
  GuideStrategy,
  NextActionCard,
  PinnedGuideRecord,
  UnlockMilestone,
} from "./planner";
import type { PlayerProfile } from "./types";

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
      loadout.ammo?.item_id === itemId,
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

function isUnlockSatisfied(u: UnlockMilestone, profile: PlayerProfile): boolean {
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
    return Object.values(profile.mastery_guild_ranks).some((ranks) =>
      ranks.includes(rankId),
    );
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
    // Handles both `ranch:<kind>:<land>:<target>` and legacy `ranch:ranch:<kind>:<land>:<target>`.
    let rest = u.id.slice("ranch:".length);
    if (rest.startsWith("ranch:")) {
      rest = rest.slice("ranch:".length);
    }
    const kindSep = rest.indexOf(":");
    if (kindSep > 0) {
      const subkind = rest.slice(0, kindSep);
      const pair = splitTwoNamespacedIds(rest.slice(kindSep + 1));
      if (pair) {
        const [landId, targetId] = pair;
        const enc = profile.ranching.enclosures[landId];
        if (subkind === "enclosure_upgrade") {
          return Boolean(enc?.active_upgrades.includes(targetId));
        }
        if (subkind === "build" || subkind === "upgrade_enclosure") {
          return (
            enc?.enclosure_id === targetId ||
            profile.unlocked_ranching_enclosures[landId] === targetId
          );
        }
        if (subkind === "land_build") {
          const landUnlocked =
            profile.ranching.unlocked_lands.includes(landId) ||
            profile.unlocked_ranching_lands.includes(landId);
          return (
            landUnlocked &&
            (enc?.enclosure_id === targetId ||
              profile.unlocked_ranching_enclosures[landId] === targetId)
          );
        }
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

function isPhaseDone(phase: GuidePhase, profile: PlayerProfile): boolean {
  const checkpoints = Object.entries(phase.target_checkpoints);
  const advances = Object.entries(phase.skills_advanced);
  const unlocks = phase.unlocks_gained;

  if (phase.kind === "Mastery" && unlocks.length > 0) {
    return unlocks.every((u) => isUnlockSatisfied(u, profile));
  }
  if (unlocks.length > 0 && checkpoints.length === 0 && advances.length === 0) {
    return unlocks.every((u) => isUnlockSatisfied(u, profile));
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
  const masteriesMet = Object.entries(masteryTargets).every(([sid, rankId]) =>
    (profile.mastery_guild_ranks[sid] ?? []).includes(rankId),
  );
  const allTargetsReached =
    (hasLevelTargets || hasMasteryTargets) && levelsMet && masteriesMet;

  const rawDone = strategy.macro_phases.map((p) => isPhaseDone(p, profile));
  let seenLaterDone = allTargetsReached;
  const effectiveDone = new Array<boolean>(rawDone.length).fill(false);
  for (let i = rawDone.length - 1; i >= 0; i--) {
    const ph = strategy.macro_phases[i];
    const isCheckpointFreeSupport =
      ph.kind === "PassiveSupport" &&
      Object.keys(ph.target_checkpoints).length === 0 &&
      Object.keys(ph.skills_advanced).length === 0 &&
      ph.unlocks_gained.length === 0;
    const done = rawDone[i] || (isCheckpointFreeSupport && seenLaterDone);
    effectiveDone[i] = done;
    if (rawDone[i]) seenLaterDone = true;
  }

  for (let i = 0; i < strategy.macro_phases.length; i++) {
    const phase = strategy.macro_phases[i];
    if (effectiveDone[i]) {
      phaseStatus[phase.id] = "done";
      completedPhases += 1;
    } else if (!activePhase) {
      phaseStatus[phase.id] = "active";
      activePhase = phase;
      remainingHours += phase.duration_hours;
    } else {
      phaseStatus[phase.id] = "upcoming";
      remainingHours += phase.duration_hours;
    }
  }

  // Build live "What to do next" anchored to the active phase's first step (or instant
  // unlock/mastery claim when the active phase has 0 timed steps).
  let liveNextAction: NextActionCard | null = strategy.what_to_do_next ?? null;
  if (activePhase) {
    const firstStep =
      activePhase.active_step_end > activePhase.active_step_start
        ? strategy.route.steps[activePhase.active_step_start]
        : undefined;
    if (firstStep) {
      const nextUnlockPhase = strategy.macro_phases.find(
        (p) => phaseStatus[p.id] !== "done" && p.unlocks_gained.length > 0,
      );
      liveNextAction = {
        phase_id: activePhase.id,
        step_index: activePhase.active_step_start,
        active_label: firstStep.label,
        active_skill_id: firstStep.skill_id,
        active_actions: firstStep.actions,
        active_hours: firstStep.active_hours,
        next_interaction_hours: firstStep.next_interaction_hours,
        collect_targets: firstStep.outputs,
        collect_required: firstStep.required_outputs,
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
        step_index: activePhase.active_step_start,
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
    }
  } else if (allTargetsReached) {
    liveNextAction = null;
  }

  // Detect meaningful drift relative to the baseline snapshot when the guide was pinned.
  const driftReasons: string[] = [];
  if (pinnedRecord && !allTargetsReached) {
    let offRouteLevels = 0;
    for (const [sid, prog] of Object.entries(profile.skills)) {
      const baseLvl = pinnedRecord.baselineLevels[sid] ?? 1;
      const delta = prog.level - baseLvl;
      if (delta >= 5 && !(sid in targets) && !(sid in masteryTargets)) {
        offRouteLevels += 1;
      }
    }
    if (offRouteLevels > 0) {
      driftReasons.push(
        `${offRouteLevels} non-target ${offRouteLevels === 1 ? "skill" : "skills"} gained 5+ levels since this guide was generated.`,
      );
    }

    // Check if key supplies needed by the active phase dropped below baseline stock.
    if (activePhase && activePhase.active_step_end > activePhase.active_step_start) {
      const activeStep = strategy.route.steps[activePhase.active_step_start];
      if (activeStep) {
        let depletedSupplies = 0;
        for (const [itemId, needed] of Object.entries(activeStep.inputs)) {
          if (needed <= 0) continue;
          const baseQty = pinnedRecord.baselineBank[itemId] ?? 0;
          const curQty = profile.owned_pool.bank_quantities[itemId] ?? 0;
          if (baseQty >= needed * 0.5 && curQty < baseQty * 0.5 && curQty < needed) {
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
