import { stableStringify } from "./stableStringify";
import { PROFILE_SCHEMA_VERSION } from "./types";
import type { CatalogIndexDto, PlayerProfile } from "./types";

type StatTable = Record<string, Record<string, number>> | undefined;
type StatTargets = Record<string, string[]>;
type SkillLoadout = PlayerProfile["skill_loadouts"][string];

interface HashCheckpoint {
  h1: number;
  h2: number;
  len: number;
}

/** Deterministic 64-bit dual FNV-1a hash encoded in base36 for compact cache keys. */
export function fastHash(input: string): string {
  let h1 = 0x811c9dc5;
  let h2 = 0x01000193;
  for (let i = 0; i < input.length; i += 1) {
    const c = input.charCodeAt(i);
    h1 ^= c;
    h1 = Math.imul(h1, 0x01000193);
    h2 ^= c + ((i & 0xff) << 1);
    h2 = Math.imul(h2, 0x85ebca6b);
  }
  return `${(h1 >>> 0).toString(36)}_${(h2 >>> 0).toString(36)}_${input.length.toString(36)}`;
}

export function sortedStrings(arr: readonly string[] | null | undefined): string[] {
  if (!arr || arr.length === 0) return [];
  return [...arr].sort();
}

function isAlreadySorted(arr: readonly string[]): boolean {
  for (let i = 1; i < arr.length; i += 1) {
    if (arr[i - 1] > arr[i]) return false;
  }
  return true;
}

function sortedKeys(obj: Record<string, unknown>): string[] {
  const keys = Object.keys(obj);
  if (keys.length > 1 && !isAlreadySorted(keys)) {
    keys.sort();
  }
  return keys;
}

/**
 * Streaming dual FNV-1a hasher that produces the exact same digest as
 * `fastHash(stableStringify(value))` without building intermediate string trees.
 */
export class StableHasher {
  private h1 = 0x811c9dc5;
  private h2 = 0x01000193;
  private len = 0;

  writeRaw(s: string): void {
    let h1 = this.h1;
    let h2 = this.h2;
    let len = this.len;
    for (let i = 0; i < s.length; i += 1) {
      const c = s.charCodeAt(i);
      h1 = Math.imul(h1 ^ c, 0x01000193);
      h2 = Math.imul(h2 ^ (c + ((len & 0xff) << 1)), 0x85ebca6b);
      len += 1;
    }
    this.h1 = h1;
    this.h2 = h2;
    this.len = len;
  }

  writeChar(c: number): void {
    const len = this.len;
    this.h1 = Math.imul(this.h1 ^ c, 0x01000193);
    this.h2 = Math.imul(this.h2 ^ (c + ((len & 0xff) << 1)), 0x85ebca6b);
    this.len = len + 1;
  }

  writeJsonString(s: string): void {
    for (let i = 0; i < s.length; i += 1) {
      const c = s.charCodeAt(i);
      if (c < 0x20 || c === 0x22 || c === 0x5c || (c >= 0xd800 && c <= 0xdfff)) {
        this.writeRaw(JSON.stringify(s));
        return;
      }
    }
    let h1 = this.h1;
    let h2 = this.h2;
    let len = this.len;
    h1 = Math.imul(h1 ^ 0x22, 0x01000193);
    h2 = Math.imul(h2 ^ (0x22 + ((len & 0xff) << 1)), 0x85ebca6b);
    len += 1;
    for (let i = 0; i < s.length; i += 1) {
      const c = s.charCodeAt(i);
      h1 = Math.imul(h1 ^ c, 0x01000193);
      h2 = Math.imul(h2 ^ (c + ((len & 0xff) << 1)), 0x85ebca6b);
      len += 1;
    }
    h1 = Math.imul(h1 ^ 0x22, 0x01000193);
    h2 = Math.imul(h2 ^ (0x22 + ((len & 0xff) << 1)), 0x85ebca6b);
    len += 1;
    this.h1 = h1;
    this.h2 = h2;
    this.len = len;
  }

  writeValue(value: unknown): void {
    if (value === null || value === undefined) {
      this.writeRaw("null");
      return;
    }
    const t = typeof value;
    if (t === "string") {
      this.writeJsonString(value as string);
      return;
    }
    if (t === "number") {
      this.writeRaw(Number.isFinite(value as number) ? String(value) : "null");
      return;
    }
    if (t === "boolean") {
      this.writeRaw(value ? "true" : "false");
      return;
    }
    if (t !== "object") {
      this.writeRaw(String(JSON.stringify(value)));
      return;
    }
    if (Array.isArray(value)) {
      this.writeChar(0x5b); // '['
      for (let i = 0; i < value.length; i += 1) {
        if (i > 0) this.writeChar(0x2c); // ','
        this.writeValue(value[i]);
      }
      this.writeChar(0x5d); // ']'
      return;
    }
    const obj = value as Record<string, unknown>;
    const keys = sortedKeys(obj);
    this.writeChar(0x7b); // '{'
    let first = true;
    for (let i = 0; i < keys.length; i += 1) {
      const k = keys[i];
      const v = obj[k];
      if (v === undefined) continue;
      if (!first) this.writeChar(0x2c); // ','
      first = false;
      this.writeJsonString(k);
      this.writeChar(0x3a); // ':'
      this.writeValue(v);
    }
    this.writeChar(0x7d); // '}'
  }

  writeSortedStrings(arr: readonly string[] | null | undefined): void {
    if (!arr || arr.length === 0) {
      this.writeRaw("[]");
      return;
    }
    const list = arr.length > 1 && !isAlreadySorted(arr) ? [...arr].sort() : arr;
    this.writeChar(0x5b); // '['
    for (let i = 0; i < list.length; i += 1) {
      if (i > 0) this.writeChar(0x2c); // ','
      this.writeJsonString(list[i]);
    }
    this.writeChar(0x5d); // ']'
  }

  writeNormalizedMasteryRanks(ranks: Record<string, string[]> | null | undefined): void {
    if (!ranks) {
      this.writeRaw("{}");
      return;
    }
    const keys = sortedKeys(ranks);
    this.writeChar(0x7b); // '{'
    for (let i = 0; i < keys.length; i += 1) {
      const k = keys[i];
      if (i > 0) this.writeChar(0x2c); // ','
      this.writeJsonString(k);
      this.writeChar(0x3a); // ':'
      this.writeSortedStrings(ranks[k]);
    }
    this.writeChar(0x7d); // '}'
  }

  writeProjectedBank(
    bank: Record<string, number>,
    consumables: Record<string, number>,
    baseOutputOnly: ReadonlySet<string>,
    excluded: ReadonlySet<string>,
    extraExcluded?: ReadonlySet<string> | null,
    targetExcluded?: string | null,
  ): void {
    const keys = sortedKeys(bank);
    this.writeChar(0x7b); // '{'
    let first = true;
    for (let i = 0; i < keys.length; i += 1) {
      const k = keys[i];
      let v = bank[k];
      if (v === undefined) continue;
      if (
        v > 0 &&
        k !== targetExcluded &&
        baseOutputOnly.has(k) &&
        !excluded.has(k) &&
        (!extraExcluded || !extraExcluded.has(k)) &&
        consumables[k] === undefined
      ) {
        v = 1;
      }
      if (!first) this.writeChar(0x2c); // ','
      first = false;
      this.writeJsonString(k);
      this.writeChar(0x3a); // ':'
      this.writeRaw(Number.isFinite(v) ? String(v) : "null");
    }
    this.writeChar(0x7d); // '}'
  }

  snapshot(): HashCheckpoint {
    return { h1: this.h1, h2: this.h2, len: this.len };
  }

  restore(cp: HashCheckpoint): void {
    this.h1 = cp.h1;
    this.h2 = cp.h2;
    this.len = cp.len;
  }

  digest(): string {
    return `${(this.h1 >>> 0).toString(36)}_${(this.h2 >>> 0).toString(36)}_${this.len.toString(36)}`;
  }
}

export function stableHash(value: unknown): string {
  const hasher = new StableHasher();
  hasher.writeValue(value);
  return hasher.digest();
}

// A prewarm pass builds this once for all its jobs. Standalone calls
// use fresh metadata, including same-size edits to a mutable catalog.
function getCatalogBaseOutputOnly(catalog: CatalogIndexDto): Set<string> {
  const outputs = new Set(catalog.planner_output_only);
  for (const item of catalog.items ?? []) {
    if (item.is_consumable) outputs.delete(item.id);
  }
  return outputs;
}

// ==================== Projection Helpers ====================

function addLoadoutItemIds(out: Set<string>, lo: SkillLoadout): void {
  if (lo.potion) out.add(lo.potion.item_id);
  if (lo.trap) out.add(lo.trap.item_id);
  if (lo.bait) out.add(lo.bait.item_id);
  if (lo.ammo) out.add(lo.ammo.item_id);
  if (lo.food) out.add(lo.food.item_id);
  const extras = lo.extra_consumables;
  if (extras) {
    for (const k in extras) {
      const slot = extras[k];
      if (slot) out.add(slot.item_id);
    }
  }
  const eq = lo.equipment;
  if (eq) {
    for (const k in eq) {
      const id = eq[k];
      if (id !== undefined) out.add(id);
    }
  }
  const tb = lo.toolbelt;
  if (tb) {
    for (const k in tb) {
      const id = tb[k];
      if (id !== undefined) out.add(id);
    }
  }
}

function collectProfileOutputExcluded(
  profile: PlayerProfile,
  target?: string | null,
  override?: SkillLoadout | null,
): Set<string> {
  const excluded = new Set<string>();
  if (target) excluded.add(target);
  const pref = profile.preferred_sources;
  if (pref) {
    for (const id in pref) excluded.add(id);
  }
  const eq = profile.equipped_items;
  if (eq) {
    for (const id in eq) excluded.add(id);
  }
  const tb = profile.equipped_toolbelt_items;
  if (tb) {
    for (const id in tb) excluded.add(id);
  }
  const farming = profile.farming;
  if (farming?.default_compost_item) excluded.add(farming.default_compost_item);
  const plots = farming?.plot_assignments;
  if (plots) {
    for (const k in plots) {
      const plot = plots[k];
      if (plot.compost_item_id) excluded.add(plot.compost_item_id);
      if (plot.selected_compost_item_id) excluded.add(plot.selected_compost_item_id);
    }
  }
  const loadouts = profile.skill_loadouts;
  if (loadouts) {
    for (const k in loadouts) addLoadoutItemIds(excluded, loadouts[k]);
  }
  const enemyLoadouts = profile.slayer_preferences?.enemy_loadouts;
  if (enemyLoadouts) {
    for (const k in enemyLoadouts) addLoadoutItemIds(excluded, enemyLoadouts[k]);
  }
  if (override) addLoadoutItemIds(excluded, override);
  return excluded;
}

function selectStatTable(
  source: StatTable,
  gates: StatTargets,
  tasks: StatTargets | null,
): Record<string, Record<string, number>> {
  if (!source) return {};
  const result: Record<string, Record<string, number>> = {};
  for (const id in source) {
    const counters = source[id];
    const g = gates[id];
    const t = tasks ? tasks[id] : undefined;
    if (!g && !t) continue;
    let bucket: Record<string, number> | undefined;
    if (g) {
      for (let i = 0; i < g.length; i += 1) {
        const target = g[i];
        const n = counters[target];
        if (n !== undefined) {
          (bucket ??= {})[target] = n;
        }
      }
    }
    if (t) {
      for (let i = 0; i < t.length; i += 1) {
        const target = t[i];
        const n = counters[target];
        if (n !== undefined) {
          (bucket ??= {})[target] = n;
        }
      }
    }
    if (bucket) result[id] = bucket;
  }
  return result;
}

function hasTaskCountersInTable(source: StatTable, tasks: StatTargets | null): boolean {
  if (!source || !tasks) return false;
  for (const id in source) {
    const t = tasks[id];
    if (!t || t.length === 0) continue;
    const counters = source[id];
    for (let i = 0; i < t.length; i += 1) {
      if (counters[t[i]] !== undefined) return true;
    }
  }
  return false;
}

function resolveCatalogPayload(catalog: CatalogIndexDto | null): unknown {
  if (!catalog) return null;
  if (catalog.fingerprint) {
    return { namespace: catalog.namespace, ...catalog.fingerprint };
  }
  return stableHash(catalog);
}

function resolveMgTasks(profile: PlayerProfile, taskScope?: string | null): unknown {
  if (taskScope === undefined) return profile.mastery_guild_task_progress ?? null;
  if (taskScope === null) return null;
  return profile.mastery_guild_task_progress?.[taskScope] ?? null;
}

function canProjectStats(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
  mastery?: string | null,
): { gates: StatTargets; tasks: StatTargets | null } | null {
  const usage = catalog?.statistic_inputs;
  if (
    !usage ||
    catalog?.unmodeled_schema_warnings?.length ||
    profile.schema_version !== PROFILE_SCHEMA_VERSION
  ) {
    return null;
  }
  if (mastery === null) {
    const tasks: StatTargets = Object.create(null);
    for (const skill of Object.values(usage.mastery)) {
      for (const [id, counters] of Object.entries(skill)) {
        (tasks[id] ??= []).push(...counters);
      }
    }
    return { gates: usage.gates, tasks };
  }
  const tasks = mastery === undefined ? null : usage.mastery[mastery];
  if (mastery !== undefined && !tasks) return null;
  return { gates: usage.gates, tasks: tasks ?? null };
}

// Keep imported simple_statistics intact on the profile; omit an activity
// timer from cache keys only if this catalog has proved it is unused.
function selectedSimpleStats(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
  project: boolean,
) {
  const source = profile.simple_statistics;
  const unused = catalog?.statistic_inputs?.unreferenced_activity_timers;
  if (!project || !source || !unused?.length) return source ?? null;
  const result = { ...source };
  for (const id of unused) delete result[id];
  return result;
}

function canProjectBank(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
): boolean {
  return Boolean(
    catalog?.planner_output_only?.length &&
      !catalog.unmodeled_schema_warnings?.length &&
      profile.schema_version === PROFILE_SCHEMA_VERSION,
  );
}

// ==================== Standalone Fingerprint Builder ====================

export interface FingerprintProjectionOptions {
  projectOutputStock?: boolean;
  target?: string | null;
  override?: SkillLoadout | null;
  /** null includes all rank dependencies of funded routes. */
  mastery?: string | null;
  taskScope?: string | null;
  scheduleSensitive?: boolean;
}

function writeField(
  hasher: StableHasher,
  first: boolean,
  keyJsonColon: string,
  value: unknown,
): boolean {
  if (value === undefined) return first;
  if (!first) hasher.writeChar(0x2c); // ','
  hasher.writeRaw(keyJsonColon);
  hasher.writeValue(value);
  return false;
}

function writeSortedStringsField(
  hasher: StableHasher,
  first: boolean,
  keyJsonColon: string,
  arr: readonly string[] | null | undefined,
): boolean {
  if (!first) hasher.writeChar(0x2c);
  hasher.writeRaw(keyJsonColon);
  hasher.writeSortedStrings(arr);
  return false;
}

function writeStatField(
  hasher: StableHasher,
  first: boolean,
  keyJsonColon: string,
  source: StatTable,
  statProj: { gates: StatTargets; tasks: StatTargets | null } | null,
): boolean {
  if (!first) hasher.writeChar(0x2c);
  hasher.writeRaw(keyJsonColon);
  if (statProj) {
    hasher.writeValue(selectStatTable(source, statProj.gates, statProj.tasks));
  } else {
    hasher.writeValue(source ?? null);
  }
  return false;
}

/**
 * Computes the deterministic `<payloadHash>.<compatibleHash>` fingerprint directly via
 * streaming FNV-1a hashing without cloning `profile` or `bank_quantities`.
 * Output is bit-for-bit identical to the legacy `fastHash(stableStringify(...))` scheme.
 */
export function buildProfileCatalogFingerprintInternal(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
  cacheVersion: number,
  opts: FingerprintProjectionOptions = {},
): string {
  const {
    projectOutputStock = false,
    target,
    override,
    mastery,
    taskScope,
    scheduleSensitive = true,
  } = opts;

  const catalogPayload = resolveCatalogPayload(catalog);
  const mgTasks = resolveMgTasks(profile, taskScope);
  const statProj = projectOutputStock ? canProjectStats(profile, catalog, mastery) : null;
  const projectBank = projectOutputStock && canProjectBank(profile, catalog);
  const baseOutputOnly = projectBank ? getCatalogBaseOutputOnly(catalog!) : null;
  const excluded = projectBank ? collectProfileOutputExcluded(profile, target, override) : null;

  // 1. Stream `payload` in exact sorted key order: {"catalog":...,"profile":{...},"v":...}
  const ph = new StableHasher();
  ph.writeRaw('{"catalog":');
  ph.writeValue(catalogPayload);
  ph.writeRaw(',"profile":{');

  let f = true;
  f = writeField(ph, f, '"afk":', profile.afk_schedule);
  f = writeField(ph, f, '"agilityCourse":', profile.active_agility_course ?? null);
  f = writeStatField(ph, f, '"agilityCourseStats":', profile.agility_course_statistics, statProj);
  f = writeField(ph, f, '"agilityPath":', profile.active_agility_path ?? null);
  f = writeSortedStringsField(ph, f, '"agilityShortcuts":', profile.agility_shortcuts);
  f = writeField(ph, f, '"agilityTech":', profile.agility_techniques);
  f = writeField(ph, f, '"astro":', profile.astrology_constellations);
  f = writeField(ph, f, '"astroEv":', profile.active_astrology_bonus_event ?? null);
  f = writeStatField(ph, f, '"astroEventStats":', profile.astrology_event_statistics, statProj);
  f = writeSortedStringsField(ph, f, '"bankPlaceholders":', profile.bank_placeholders);
  if (profile.claimable_quests?.length) {
    f = writeSortedStringsField(ph, f, '"claimableQuests":', profile.claimable_quests);
  }
  f = writeStatField(ph, f, '"currencyStats":', profile.currency_statistics, statProj);
  f = writeField(ph, f, '"demo":', profile.is_demo);
  f = writeSortedStringsField(ph, f, '"discovered":', profile.discovered_items);
  f = writeStatField(ph, f, '"dungeonStats":', profile.dungeon_statistics, statProj);
  f = writeStatField(ph, f, '"enemyStats":', profile.enemy_statistics, statProj);
  f = writeField(ph, f, '"eq":', profile.equipped_items);
  f = writeSortedStringsField(ph, f, '"farmPlots":', profile.unlocked_farming_plots);
  f = writeStatField(ph, f, '"farmRecipeStats":', profile.farming_recipe_statistics, statProj);
  f = writeField(ph, f, '"farming":', profile.farming);
  f = writeField(ph, f, '"gamemode":', profile.gamemode);
  f = writeField(ph, f, '"health":', profile.current_hp ?? null);
  f = writeStatField(ph, f, '"huntAnimalStats":', profile.hunting_animal_statistics, statProj);
  f = writeField(ph, f, '"huntAutoSwap":', profile.hunting_auto_swap ?? false);
  f = writeField(ph, f, '"huntCollectablesFound":', profile.hunting_unique_collectables_found ?? 0);
  f = writeField(ph, f, '"huntConfigs":', profile.hunting_animal_configs ?? {});
  f = writeField(ph, f, '"huntJournal":', profile.hunting_journal);
  f = writeField(ph, f, '"huntRareFound":', profile.hunting_unique_rare_species_found ?? 0);
  f = writeField(ph, f, '"huntSelected":', profile.hunting_selected_animal ?? null);
  f = writeField(ph, f, '"huntSpeciesStats":', profile.hunting_species_statistics ?? null);
  f = writeField(ph, f, '"huntSurveyBlocked":', profile.hunting_survey_blocked ?? false);
  f = writeField(ph, f, '"id":', profile.id);
  f = writeStatField(ph, f, '"itemStats":', profile.item_statistics, statProj);
  f = writeSortedStringsField(ph, f, '"keepItems":', profile.keep_items);
  f = writeField(ph, f, '"loadouts":', profile.skill_loadouts);
  f = writeSortedStringsField(ph, f, '"locks":', profile.locked_bank_items);
  f = writeSortedStringsField(ph, f, '"mgBonuses":', profile.mastery_guild_bonuses);

  if (!f) ph.writeChar(0x2c);
  f = false;
  ph.writeRaw('"mgRanks":');
  ph.writeNormalizedMasteryRanks(profile.mastery_guild_ranks);

  f = writeField(ph, f, '"mgTasks":', mgTasks);
  f = writeField(ph, f, '"offlineCap":', profile.offline_cap_hours ?? null);

  f = writeField(ph, f, '"overgrowth":', profile.woodcutting_overgrowth ?? {});
  // ownedPool: sorted keys bank_quantities, consumable_quantities, currencies, owned_items
  if (!f) ph.writeChar(0x2c);
  f = false;
  ph.writeRaw('"ownedPool":{"bank_quantities":');
  const pool = profile.owned_pool;
  const bank = pool?.bank_quantities ?? {};
  const consumables = pool?.consumable_quantities ?? {};
  if (projectBank && baseOutputOnly && excluded) {
    ph.writeProjectedBank(bank, consumables, baseOutputOnly, excluded);
  } else {
    ph.writeValue(bank);
  }
  ph.writeRaw(',"consumable_quantities":');
  ph.writeValue(consumables);
  ph.writeRaw(',"currencies":');
  ph.writeValue(pool?.currencies ?? {});
  ph.writeRaw(',"owned_items":');
  ph.writeSortedStrings(pool?.owned_items);
  ph.writeChar(0x7d); // '}'

  f = writeSortedStringsField(ph, f, '"pets":', profile.owned_pets);
  f = writeField(ph, f, '"prefSources":', profile.preferred_sources);
  if (
    profile.active_quest_step_progress &&
    Object.keys(profile.active_quest_step_progress).length > 0
  ) {
    f = writeField(ph, f, '"questStepProgress":', profile.active_quest_step_progress);
  }
  f = writeField(ph, f, '"questSteps":', profile.active_quest_steps);
  f = writeSortedStringsField(ph, f, '"quests":', profile.completed_quests);
  f = writeStatField(ph, f, '"ranchAnimalStats":', profile.ranching_animal_statistics, statProj);
  f = writeField(ph, f, '"ranchEnc":', profile.unlocked_ranching_enclosures);
  f = writeSortedStringsField(ph, f, '"ranchLands":', profile.unlocked_ranching_lands);
  f = writeField(ph, f, '"ranching":', profile.ranching);
  f = writeField(ph, f, '"rareEv":', profile.active_rare_bonus_events ?? null);
  f = writeField(ph, f, '"rareTimer":', profile.rare_bonus_timer_ticks ?? null);
  f = writeField(ph, f, '"schema":', profile.schema_version);
  f = writeField(ph, f, '"shop":', profile.shop_purchases);
  f = writeField(ph, f, '"simpleStats":', selectedSimpleStats(profile, catalog, !!statProj));
  f = writeField(ph, f, '"skills":', profile.skills);
  f = writeField(ph, f, '"slayer":', profile.slayer_preferences);
  f = writeSortedStringsField(ph, f, '"slayerExtended":', profile.slayer_current_task_extended ?? []);
  f = writeStatField(ph, f, '"slayerStats":', profile.slayer_master_statistics, statProj);
  f = writeField(ph, f, '"tb":', profile.equipped_toolbelt_items);
  f = writeSortedStringsField(ph, f, '"thievDist":', profile.thieving_distractions);
  f = writeSortedStringsField(ph, f, '"thievHeist":', profile.thieving_heist_bonuses);
  f = writeField(ph, f, '"weather":', profile.time_weather);

  ph.writeRaw(`},"v":${cacheVersion}}`);

  // 2. Stream `compatible` in exact sorted key order:
  // catalog, eq, gamemode, loadouts, locks, mgBonuses, mgRanks, mgTasks, overgrowth, [schedule], schema, shop, tb, weather
  const ch = new StableHasher();
  ch.writeChar(0x7b); // '{'
  let cf = true;
  cf = writeField(ch, cf, '"catalog":', catalogPayload);
  cf = writeField(ch, cf, '"eq":', profile.equipped_items);
  cf = writeField(ch, cf, '"gamemode":', profile.gamemode);
  cf = writeField(ch, cf, '"health":', profile.current_hp ?? null);
  cf = writeField(ch, cf, '"loadouts":', profile.skill_loadouts);
  cf = writeSortedStringsField(ch, cf, '"locks":', profile.locked_bank_items);
  cf = writeSortedStringsField(ch, cf, '"mgBonuses":', profile.mastery_guild_bonuses);

  if (!cf) ch.writeChar(0x2c);
  cf = false;
  ch.writeRaw('"mgRanks":');
  ch.writeNormalizedMasteryRanks(profile.mastery_guild_ranks);

  cf = writeField(ch, cf, '"mgTasks":', mgTasks);
  cf = writeField(ch, cf, '"overgrowth":', profile.woodcutting_overgrowth ?? {});
  if (scheduleSensitive) {
    if (!cf) ch.writeChar(0x2c);
    cf = false;
    ch.writeRaw('"schedule":{');
    let sf = true;
    sf = writeField(ch, sf, '"afk":', profile.afk_schedule);
    writeField(ch, sf, '"offlineCap":', profile.offline_cap_hours ?? null);
    ch.writeChar(0x7d);
  }
  cf = writeField(ch, cf, '"schema":', profile.schema_version);
  cf = writeField(ch, cf, '"shop":', profile.shop_purchases);
  cf = writeField(ch, cf, '"tb":', profile.equipped_toolbelt_items);
  writeField(ch, cf, '"weather":', profile.time_weather);
  ch.writeChar(0x7d); // '}'

  return `${ph.digest()}.${ch.digest()}`;
}

// ==================== Scoped Prewarm Fingerprint Plan ====================

function pushField(parts: string[], keyJsonColon: string, value: unknown): void {
  if (value === undefined) return;
  parts.push(`${keyJsonColon}${stableStringify(value)}`);
}

function pushSortedStringsField(
  parts: string[],
  keyJsonColon: string,
  arr: readonly string[] | null | undefined,
): void {
  parts.push(`${keyJsonColon}${stableStringify(sortedStrings(arr))}`);
}

function serializeNormalizedMasteryRanks(
  ranks: Record<string, string[]> | null | undefined,
): string {
  if (!ranks) return "{}";
  const keys = sortedKeys(ranks);
  const items: string[] = [];
  for (let i = 0; i < keys.length; i += 1) {
    const k = keys[i];
    items.push(`${JSON.stringify(k)}:${stableStringify(sortedStrings(ranks[k]))}`);
  }
  return `{${items.join(",")}}`;
}

function serializeProjectedBank(
  bank: Record<string, number>,
  consumables: Record<string, number>,
  baseOutputOnly: ReadonlySet<string>,
  excluded: ReadonlySet<string>,
): string {
  const keys = sortedKeys(bank);
  const items: string[] = [];
  for (let i = 0; i < keys.length; i += 1) {
    const k = keys[i];
    let v = bank[k];
    if (v === undefined) continue;
    if (
      v > 0 &&
      baseOutputOnly.has(k) &&
      !excluded.has(k) &&
      consumables[k] === undefined
    ) {
      v = 1;
    }
    items.push(`${JSON.stringify(k)}:${Number.isFinite(v) ? String(v) : "null"}`);
  }
  return `{${items.join(",")}}`;
}

/**
 * Ephemeral fingerprint plan scoped strictly to one synchronous prewarm key-planning pass.
 * Never persisted or shared across mutable profile/catalog snapshots.
 */
export interface FingerprintPlan {
  fingerprint(opts?: FingerprintProjectionOptions): string;
}

const STAT_TABLE_KEYS = [
  "agility_course_statistics",
  "astrology_event_statistics",
  "currency_statistics",
  "dungeon_statistics",
  "enemy_statistics",
  "farming_recipe_statistics",
  "hunting_animal_statistics",
  "item_statistics",
  "ranching_animal_statistics",
  "slayer_master_statistics",
] as const;

export function createFingerprintPlan(
  profile: PlayerProfile,
  catalog: CatalogIndexDto | null,
  cacheVersion: number,
): FingerprintPlan {
  const catalogPayload = resolveCatalogPayload(catalog);
  const catalogJson = stableStringify(catalogPayload);
  const locksJson = stableStringify(sortedStrings(profile.locked_bank_items));
  const mgRanksJson = serializeNormalizedMasteryRanks(profile.mastery_guild_ranks);
  const mgBonusesJson = stableStringify(sortedStrings(profile.mastery_guild_bonuses));

  const pool = profile.owned_pool;
  const bank = pool?.bank_quantities ?? {};
  const consumables = pool?.consumable_quantities ?? {};

  const statProjectionBase = canProjectStats(profile, catalog);
  const bankProjectionActive = canProjectBank(profile, catalog);
  const baseOutputOnly = bankProjectionActive ? getCatalogBaseOutputOnly(catalog!) : null;
  const profileExcluded = bankProjectionActive ? collectProfileOutputExcluded(profile) : null;

  // Pre-build static chunks of `payload` around the 12 variable fields (10 stat tables, mgTasks, bank).
  // Chunk 0: prefix up through "agilityCourseStats": (hashed once into cp0!)
  const p0: string[] = [];
  pushField(p0, '"afk":', profile.afk_schedule);
  pushField(p0, '"agilityCourse":', profile.active_agility_course ?? null);
  const prefix0 = `{"catalog":${catalogJson},"profile":{${p0.join(",")}${p0.length ? "," : ""}"agilityCourseStats":`;
  const baseHasher = new StableHasher();
  baseHasher.writeRaw(prefix0);
  const cp0 = baseHasher.snapshot();

  const p1: string[] = [];
  pushField(p1, '"agilityPath":', profile.active_agility_path ?? null);
  pushSortedStringsField(p1, '"agilityShortcuts":', profile.agility_shortcuts);
  pushField(p1, '"agilityTech":', profile.agility_techniques);
  pushField(p1, '"astro":', profile.astrology_constellations);
  pushField(p1, '"astroEv":', profile.active_astrology_bonus_event ?? null);
  const chunk1 = `,${p1.join(",")},"astroEventStats":`;

  const p2: string[] = [];
  pushSortedStringsField(p2, '"bankPlaceholders":', profile.bank_placeholders);
  if (profile.claimable_quests?.length) {
    pushSortedStringsField(p2, '"claimableQuests":', profile.claimable_quests);
  }
  const chunk2 = `,${p2.join(",")},"currencyStats":`;

  const p3: string[] = [];
  pushField(p3, '"demo":', profile.is_demo);
  pushSortedStringsField(p3, '"discovered":', profile.discovered_items);
  const chunk3 = `,${p3.join(",")},"dungeonStats":`;

  const chunk4 = `,"enemyStats":`;

  const p5: string[] = [];
  pushField(p5, '"eq":', profile.equipped_items);
  pushSortedStringsField(p5, '"farmPlots":', profile.unlocked_farming_plots);
  const chunk5 = `,${p5.join(",")},"farmRecipeStats":`;

  const p6: string[] = [];
  pushField(p6, '"farming":', profile.farming);
  pushField(p6, '"gamemode":', profile.gamemode);
  pushField(p6, '"health":', profile.current_hp ?? null);
  const chunk6 = `,${p6.join(",")},"huntAnimalStats":`;

  const p7: string[] = [];
  pushField(p7, '"huntAutoSwap":', profile.hunting_auto_swap ?? false);
  pushField(p7, '"huntCollectablesFound":', profile.hunting_unique_collectables_found ?? 0);
  pushField(p7, '"huntConfigs":', profile.hunting_animal_configs ?? {});
  pushField(p7, '"huntJournal":', profile.hunting_journal);
  pushField(p7, '"huntRareFound":', profile.hunting_unique_rare_species_found ?? 0);
  pushField(p7, '"huntSelected":', profile.hunting_selected_animal ?? null);
  pushField(p7, '"huntSpeciesStats":', profile.hunting_species_statistics ?? null);
  pushField(p7, '"huntSurveyBlocked":', profile.hunting_survey_blocked ?? false);
  pushField(p7, '"id":', profile.id);
  const chunk7 = `,${p7.join(",")},"itemStats":`;

  const p8: string[] = [];
  pushSortedStringsField(p8, '"keepItems":', profile.keep_items);
  pushField(p8, '"loadouts":', profile.skill_loadouts);
  p8.push(`"locks":${locksJson}`);
  p8.push(`"mgBonuses":${mgBonusesJson}`);
  p8.push(`"mgRanks":${mgRanksJson}`);
  const chunk8 = `,${p8.join(",")},"mgTasks":`;

  const overgrowthJson = stableStringify(profile.woodcutting_overgrowth ?? {});
  const chunk9 = `,"offlineCap":${stableStringify(profile.offline_cap_hours ?? null)},"overgrowth":${overgrowthJson},"ownedPool":{"bank_quantities":`;

  const p10: string[] = [];
  p10.push(`"consumable_quantities":${stableStringify(consumables)}`);
  p10.push(`"currencies":${stableStringify(pool?.currencies ?? {})}`);
  p10.push(`"owned_items":${stableStringify(sortedStrings(pool?.owned_items))}`);
  const p10AfterPool: string[] = [];
  pushSortedStringsField(p10AfterPool, '"pets":', profile.owned_pets);
  pushField(p10AfterPool, '"prefSources":', profile.preferred_sources);
  if (
    profile.active_quest_step_progress &&
    Object.keys(profile.active_quest_step_progress).length > 0
  ) {
    pushField(p10AfterPool, '"questStepProgress":', profile.active_quest_step_progress);
  }
  pushField(p10AfterPool, '"questSteps":', profile.active_quest_steps);
  pushSortedStringsField(p10AfterPool, '"quests":', profile.completed_quests);
  const chunk10 = `,${p10.join(",")}},${p10AfterPool.join(",")},"ranchAnimalStats":`;

  const p11: string[] = [];
  pushField(p11, '"ranchEnc":', profile.unlocked_ranching_enclosures);
  pushSortedStringsField(p11, '"ranchLands":', profile.unlocked_ranching_lands);
  pushField(p11, '"ranching":', profile.ranching);
  pushField(p11, '"rareEv":', profile.active_rare_bonus_events ?? null);
  pushField(p11, '"rareTimer":', profile.rare_bonus_timer_ticks ?? null);
  pushField(p11, '"schema":', profile.schema_version);
  pushField(p11, '"shop":', profile.shop_purchases);
  const buildChunk11 = (stats: PlayerProfile["simple_statistics"] | null) => {
    const parts = p11.slice();
    pushField(parts, '"simpleStats":', stats);
    pushField(parts, '"skills":', profile.skills);
    pushField(parts, '"slayer":', profile.slayer_preferences);
    pushSortedStringsField(parts, '"slayerExtended":', profile.slayer_current_task_extended ?? []);
    return `,${parts.join(",")},"slayerStats":`;
  };
  const rawStats = profile.simple_statistics ?? null;
  const selectedStats = selectedSimpleStats(profile, catalog, !!statProjectionBase);
  const chunk11 = buildChunk11(rawStats);
  const projectedChunk11 = selectedStats === rawStats ? chunk11 : buildChunk11(selectedStats);

  const p12: string[] = [];
  pushField(p12, '"tb":', profile.equipped_toolbelt_items);
  pushSortedStringsField(p12, '"thievDist":', profile.thieving_distractions);
  pushSortedStringsField(p12, '"thievHeist":', profile.thieving_heist_bonuses);
  pushField(p12, '"weather":', profile.time_weather);
  const chunk12 = `${p12.length ? `,${p12.join(",")}` : ""}},"v":${cacheVersion}}`;

  // Pre-build `compatible` prefix checkpoint up through "mgTasks": and its two suffixes.
  const cPre: string[] = [];
  cPre.push(`"catalog":${catalogJson}`);
  pushField(cPre, '"eq":', profile.equipped_items);
  pushField(cPre, '"gamemode":', profile.gamemode);
  pushField(cPre, '"health":', profile.current_hp ?? null);
  pushField(cPre, '"loadouts":', profile.skill_loadouts);
  cPre.push(`"locks":${locksJson}`);
  cPre.push(`"mgBonuses":${mgBonusesJson}`);
  cPre.push(`"mgRanks":${mgRanksJson}`);
  const compatPrefixHasher = new StableHasher();
  compatPrefixHasher.writeRaw(`{${cPre.join(",")},"mgTasks":`);
  const compatPrefixCp = compatPrefixHasher.snapshot();

  const cPostBase: string[] = [];
  pushField(cPostBase, '"schema":', profile.schema_version);
  pushField(cPostBase, '"shop":', profile.shop_purchases);
  pushField(cPostBase, '"tb":', profile.equipped_toolbelt_items);
  pushField(cPostBase, '"weather":', profile.time_weather);
  const compatOvergrowth = `,"overgrowth":${overgrowthJson}`;
  const compatTail = `${cPostBase.length ? `,${cPostBase.join(",")}` : ""}}`;
  const compatTailNoSchedule = compatOvergrowth + compatTail;

  const schedParts: string[] = [];
  pushField(schedParts, '"afk":', profile.afk_schedule);
  pushField(schedParts, '"offlineCap":', profile.offline_cap_hours ?? null);
  const compatTailWithSchedule = `${compatOvergrowth},"schedule":{${schedParts.join(",")}}${compatTail}`;

  // Lazily populated caches scoped strictly to this plan.
  let baseProjectedBankJson: string | null = null;
  let gatesStatsJson: string[] | null = null;
  let cpGatesBeforeItemStats: HashCheckpoint | null = null;

  const payloadHashMemo = new Map<string, string>();
  const compatHashMemo = new Map<string, string>();

  function getBaseProjectedBankJson(): string {
    if (baseProjectedBankJson === null) {
      baseProjectedBankJson =
        bankProjectionActive && baseOutputOnly && profileExcluded
          ? serializeProjectedBank(bank, consumables, baseOutputOnly, profileExcluded)
          : stableStringify(bank);
    }
    return baseProjectedBankJson;
  }

  function getGatesStatsJson(): string[] {
    if (!gatesStatsJson) {
      const gates = statProjectionBase!.gates;
      gatesStatsJson = STAT_TABLE_KEYS.map((k) =>
        stableStringify(selectStatTable(profile[k], gates, null)),
      );
    }
    return gatesStatsJson;
  }

  const reusableHasher = new StableHasher();

  function getCpGatesBeforeItemStats(): HashCheckpoint {
    if (!cpGatesBeforeItemStats) {
      const g = getGatesStatsJson();
      reusableHasher.restore(cp0);
      reusableHasher.writeRaw(g[0]); // agilityCourseStats
      reusableHasher.writeRaw(chunk1);
      reusableHasher.writeRaw(g[1]); // astroEventStats
      reusableHasher.writeRaw(chunk2);
      reusableHasher.writeRaw(g[2]); // currencyStats
      reusableHasher.writeRaw(chunk3);
      reusableHasher.writeRaw(g[3]); // dungeonStats
      reusableHasher.writeRaw(chunk4);
      reusableHasher.writeRaw(g[4]); // enemyStats
      reusableHasher.writeRaw(chunk5);
      reusableHasher.writeRaw(g[5]); // farmRecipeStats
      reusableHasher.writeRaw(chunk6);
      reusableHasher.writeRaw(g[6]); // huntAnimalStats
      reusableHasher.writeRaw(chunk7);
      cpGatesBeforeItemStats = reusableHasher.snapshot();
    }
    return cpGatesBeforeItemStats;
  }

  function getCompatHash(taskScope: string | null | undefined, scheduleSensitive: boolean): string {
    const mgTasks = resolveMgTasks(profile, taskScope);
    const scopeKey =
      mgTasks === null
        ? "\0n"
        : taskScope === undefined
          ? "\0u"
          : taskScope;
    const key = `${scopeKey}\0${scheduleSensitive ? "1" : "0"}`;
    const hit = compatHashMemo.get(key);
    if (hit !== undefined) return hit;

    reusableHasher.restore(compatPrefixCp);
    reusableHasher.writeValue(mgTasks);
    reusableHasher.writeRaw(scheduleSensitive ? compatTailWithSchedule : compatTailNoSchedule);
    const digest = reusableHasher.digest();
    compatHashMemo.set(key, digest);
    return digest;
  }

  return {
    fingerprint(opts: FingerprintProjectionOptions = {}): string {
      const {
        projectOutputStock = false,
        target,
        override,
        mastery,
        taskScope,
        scheduleSensitive = true,
      } = opts;

      // Resolve taskScope key (collapse missing skill progress to null!)
      const mgTasks = resolveMgTasks(profile, taskScope);
      const taskScopeKey =
        mgTasks === null
          ? "\0n"
          : taskScope === undefined
            ? "\0u"
            : taskScope;

      // Resolve stats projection mode
      const statProj = projectOutputStock ? canProjectStats(profile, catalog, mastery) : null;
      let statsKey: string;
      let masteryTasks: StatTargets | null = null;
      if (!statProj) {
        statsKey = "raw";
      } else if (!statProj.tasks) {
        statsKey = "gates";
      } else {
        // Check if mastery tasks actually match any counter present in the 10 stat tables.
        let anyTaskMatch = false;
        for (let i = 0; i < STAT_TABLE_KEYS.length; i += 1) {
          if (hasTaskCountersInTable(profile[STAT_TABLE_KEYS[i]], statProj.tasks)) {
            anyTaskMatch = true;
            break;
          }
        }
        if (!anyTaskMatch) {
          statsKey = "gates";
        } else {
          statsKey = mastery === null ? "all" : `m:${mastery}`;
          masteryTasks = statProj.tasks;
        }
      }

      // Resolve bank projection mode
      let bankKey: string;
      let extraExcluded: Set<string> | null = null;
      let targetExcluded: string | null = null;
      if (!projectOutputStock || !bankProjectionActive || !baseOutputOnly || !profileExcluded) {
        bankKey = "raw";
      } else {
        const targetChangesBank = Boolean(
          target &&
            baseOutputOnly.has(target) &&
            !profileExcluded.has(target) &&
            (bank[target] ?? 0) > 1 &&
            consumables[target] === undefined,
        );
        if (targetChangesBank) {
          targetExcluded = target!;
        }
        if (override) {
          const ovSet = new Set<string>();
          addLoadoutItemIds(ovSet, override);
          for (const id of ovSet) {
            if (
              id !== targetExcluded &&
              baseOutputOnly.has(id) &&
              !profileExcluded.has(id) &&
              (bank[id] ?? 0) > 1 &&
              consumables[id] === undefined
            ) {
              (extraExcluded ??= new Set<string>()).add(id);
            }
          }
        }
        if (!targetExcluded && !extraExcluded) {
          bankKey = "base";
        } else if (targetExcluded && !extraExcluded) {
          bankKey = `t:${targetExcluded}`;
        } else {
          // Rare override case: compute directly without stringifying override as cache key.
          bankKey = "";
        }
      }

      const payloadMemoKey = bankKey ? `${statsKey}\0${taskScopeKey}\0${bankKey}` : "";
      let payloadHash = payloadMemoKey ? payloadHashMemo.get(payloadMemoKey) : undefined;

      if (payloadHash === undefined) {
        const isRawStats = statsKey === "raw";
        const gates = statProj?.gates;
        const gatesStats = isRawStats ? null : getGatesStatsJson();

        const writeStat = (idx: number) => {
          if (isRawStats) {
            reusableHasher.writeValue(profile[STAT_TABLE_KEYS[idx]] ?? null);
          } else if (
            masteryTasks &&
            gates &&
            hasTaskCountersInTable(profile[STAT_TABLE_KEYS[idx]], masteryTasks)
          ) {
            reusableHasher.writeValue(
              selectStatTable(profile[STAT_TABLE_KEYS[idx]], gates, masteryTasks),
            );
          } else {
            reusableHasher.writeRaw(gatesStats![idx]);
          }
        };

        let touchesPreItemTable = isRawStats;
        if (!touchesPreItemTable && masteryTasks) {
          for (let i = 0; i < 7; i += 1) {
            if (hasTaskCountersInTable(profile[STAT_TABLE_KEYS[i]], masteryTasks)) {
              touchesPreItemTable = true;
              break;
            }
          }
        }

        if (!touchesPreItemTable) {
          reusableHasher.restore(getCpGatesBeforeItemStats());
        } else {
          reusableHasher.restore(cp0);
          writeStat(0); // agilityCourseStats
          reusableHasher.writeRaw(chunk1);
          writeStat(1); // astroEventStats
          reusableHasher.writeRaw(chunk2);
          writeStat(2); // currencyStats
          reusableHasher.writeRaw(chunk3);
          writeStat(3); // dungeonStats
          reusableHasher.writeRaw(chunk4);
          writeStat(4); // enemyStats
          reusableHasher.writeRaw(chunk5);
          writeStat(5); // farmRecipeStats
          reusableHasher.writeRaw(chunk6);
          writeStat(6); // huntAnimalStats
          reusableHasher.writeRaw(chunk7);
        }

        writeStat(7); // itemStats
        reusableHasher.writeRaw(chunk8);
        reusableHasher.writeValue(mgTasks);
        reusableHasher.writeRaw(chunk9);

        if (bankKey === "raw") {
          reusableHasher.writeValue(bank);
        } else if (bankKey === "base") {
          reusableHasher.writeRaw(getBaseProjectedBankJson());
        } else {
          reusableHasher.writeProjectedBank(
            bank,
            consumables,
            baseOutputOnly!,
            profileExcluded!,
            extraExcluded,
            targetExcluded,
          );
        }

        reusableHasher.writeRaw(chunk10);
        writeStat(8); // ranchAnimalStats
        reusableHasher.writeRaw(statProj ? projectedChunk11 : chunk11);
        writeStat(9); // slayerStats
        reusableHasher.writeRaw(chunk12);

        payloadHash = reusableHasher.digest();
        if (payloadMemoKey) {
          payloadHashMemo.set(payloadMemoKey, payloadHash);
        }
      }

      const compatHash = getCompatHash(taskScope, scheduleSensitive);
      return `${payloadHash}.${compatHash}`;
    },
  };
}
