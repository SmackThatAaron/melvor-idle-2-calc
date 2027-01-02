import { shortEntityId } from "./format";
import type { FoodModifier, ItemSummaryDto } from "./types";

function signed(n: number): string {
  return (n > 0 ? "+" : "") + Number(n.toFixed(3));
}

function foodEffect(m: FoodModifier): string {
  const name = m.stat.name;
  const chance = name.endsWith("Chance");
  const pct = name.startsWith("Percent") || name === "MinHitBasedOnMaxHit";
  const amount = signed(m.value * (chance || pct ? 100 : 1));
  const unit = chance ? " percentage points to" : pct ? "%" : "";
  let label = shortEntityId(name.replace(/^(Percent|Flat)/, ""));
  if (name === "MinHitBasedOnMaxHit") label = "of max hit added to minimum hit";
  if (name === "PercentXPGained") label = "XP gained";
  if (name === "PercentDamageTaken" && m.stat.stats_type === "MelvorBase:CombatEffect") {
    label = "damage from combat effects";
  }
  if (m.local_context?.DamageType) label += ` (${shortEntityId(m.local_context.DamageType)} damage)`;
  if (m.condition) {
    const where = m.condition.data?.Area || m.condition.data?.Category;
    label += where ? ` in ${shortEntityId(where)}` : ` (${shortEntityId(m.condition.kind)})`;
  }
  if (m.scaling) label += ` (scales with ${shortEntityId(m.scaling.kind)})`;
  return `${amount}${unit} ${label}`;
}

/** Catalog values, before character modifiers. The scope belongs to the bonus,
 * so food for a different skill still advertises its base healing. */
export function foodStats(item: ItemSummaryDto | null | undefined): string {
  if (!item?.is_food) return "";
  const parts = item.base_healing == null ? [] : [`${item.base_healing} base HP per portion`];
  const bonuses = item.food_modifiers?.map(foodEffect) ?? [];
  if (bonuses.length) {
    const scope = item.food_scope ? shortEntityId(item.food_scope) : "While equipped";
    parts.push(`${scope} · ${bonuses.join(", ")}`);
  }
  return parts.join(" · ");
}

export function gearSections(item: ItemSummaryDto | null | undefined) {
  const ratings = (item?.equipment_ratings ?? []).map(({ label, value, unit }) =>
    `${label} ${unit === "s" ? value : signed(value)}${unit}`,
  );
  return [
    { title: "Equipment stats", lines: ratings },
    { title: "While equipped", lines: item?.equipment_effects ?? [] },
    { title: "Special attacks", lines: item?.special_attacks ?? [] },
    { title: "On the toolbelt", lines: item?.toolbelt_effects ?? [] },
  ].filter(({ lines }) => lines.length > 0);
}

export function gearStats(item: ItemSummaryDto | null | undefined): string[] {
  return gearSections(item).flatMap(({ lines }) => lines);
}
