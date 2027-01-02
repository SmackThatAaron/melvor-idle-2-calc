import {
  currencyBalance,
  evaluateRequirementsLocal,
  type CatalogIndexDto,
  type CombatLabReport,
  type CombatLabRequest,
  type SlayerMasterConfig,
} from "../../lib/types";

export interface SlayerAlternative {
  id: string;
  label: string;
  order: CombatLabRequest;
  fee: number;
  block?: string;
  reroll?: string;
}

export interface SlayerComparison {
  id: string;
  label: string;
  net: number;
  xp: number;
  risk: boolean;
  fee: number;
}

// Shortlist low-yield opponents and frequent paid skips. Always run the actual
// engine again to measure a policy. Per-enemy averages cannot tell us whether
// a reroll is affordable when the next assignment is made.
export function slayerAlternatives(
  catalog: CatalogIndexDto,
  request: CombatLabRequest,
  report: CombatLabReport,
): SlayerAlternative[] {
  if (!("SlayerMaster" in request.target)) return [];
  const id = request.target.SlayerMaster;
  const master = catalog.slayer_masters.find((m) => m.id === id);
  if (!master) return [];
  const profile = request.profile;
  const prefs = profile.slayer_preferences;
  const current: SlayerMasterConfig = prefs.masters[id] ?? {
    blocked_enemies: [], skipped_enemies: [], extended_enemies: [],
    auto_slayer: false, current_task_length: 0, current_task_progress: 0,
  };
  const blocked = report.slayer_blocked_enemies ?? [];
  const available = new Set(report.slayer_available_enemies ?? []);
  const names = new Map(catalog.enemies.map((e) => [e.id, e.display_name]));
  const name = (eid: string) => names.get(eid) ?? eid;
  const slots =
    master.block_slot_requirements && master.block_slot_requirements.length > 0
      ? master.block_slot_requirements.filter((reqs) =>
          evaluateRequirementsLocal(reqs, profile, catalog).unlocked,
        ).length
      : master.block_slot_count;
  const currency = master.block_cost.currency_id;
  const balance = currencyBalance(profile.owned_pool, currency) ?? 0;
  const price = report.slayer_effective_block_cost;
  const skipped = new Set([...prefs.global_skip_enemies, ...current.skipped_enemies]);
  const rows = Object.values(report.slayer_per_enemy).filter((e) => available.has(e.enemy_id));
  const paidSkip = rows.filter((e) => e.tasks_skipped > 0)
    .sort((a, b) => b.tasks_skipped - a.tasks_skipped)[0]?.enemy_id;
  const slow = rows.filter((e) => e.elapsed_hours > 0 && !skipped.has(e.enemy_id))
    .sort((a, b) => b.deaths - a.deaths
      || a.slayer_coins_gross / a.elapsed_hours - b.slayer_coins_gross / b.elapsed_hours)
    .map((e) => e.enemy_id);
  const alternatives: SlayerAlternative[] = [];
  const seenIds = new Set<string>();
  function add(label: string, block?: string, reroll?: string, removeSkips = false) {
    if (block && reroll && block === reroll) return;
    const altId = removeSkips
      ? "remove-skips"
      : [block ? `block:${block}` : "", reroll ? `reroll:${reroll}` : ""]
          .filter(Boolean)
          .join("|");
    if (!altId || seenIds.has(altId)) return;
    const fee = block ? price : 0;
    if (fee == null || (block && (fee <= 0 || balance < fee || slots <= blocked.length
      || currency !== master?.reward_currency))) return;
    const overrides = removeSkips ? [] : [...current.skipped_enemies];
    if (reroll) overrides.push(reroll);
    const skips = new Set([...prefs.global_skip_enemies, ...overrides]);
    if (![...available].some((e) => e !== block && !skips.has(e))) return;
    const next = {
      ...current,
      blocked_enemies: block ? [...blocked, block] : [...blocked],
      skipped_enemies: overrides,
    };
    seenIds.add(altId);
    alternatives.push({
      id: altId, label, block, reroll, fee,
      order: {
        ...request,
        profile: {
          ...profile,
          owned_pool: fee ? {
            ...profile.owned_pool,
            currencies: { ...profile.owned_pool.currencies, [currency]: balance - fee },
          } : profile.owned_pool,
          slayer_preferences: { ...prefs, masters: { ...prefs.masters, [id]: next } },
        },
      },
    });
  }
  if (current.skipped_enemies.some((e) => !prefs.global_skip_enemies.includes(e)))
    add("Remove master rerolls", undefined, undefined, true);
  if (paidSkip) add(`Block ${name(paidSkip)}`, paidSkip);
  if (slow[0]) {
    add(`Reroll ${name(slow[0])}`, undefined, slow[0]);
    add(`Block ${name(slow[0])}`, slow[0]);
    if (slow[1]) add(`Block ${name(slow[0])} · reroll ${name(slow[1])}`, slow[0], slow[1]);
    if (paidSkip) add(`Block ${name(paidSkip)} · reroll ${name(slow[0])}`, paidSkip, slow[0]);
  }
  return alternatives;
}

export function slayerComparison(
  report: CombatLabReport,
  alternative?: SlayerAlternative,
): SlayerComparison | null {
  const hours = report.window?.duration_hours;
  if (!hours || hours <= 0) return null;
  if (alternative?.block && !report.slayer_blocked_enemies?.includes(alternative.block)) return null;
  const fee = alternative?.fee ?? 0;
  return {
    id: alternative?.id ?? "current",
    label: alternative?.label ?? "Current rules",
    net: report.slayer_coins_per_hr - fee / hours,
    xp: report.xp_per_hr["MelvorBase:Slayer"] ?? 0,
    risk: report.death_probability > 0 || report.lethal_oneshot_warning
      || (report.window?.stalled_trials ?? 0) > 0,
    fee,
  };
}
