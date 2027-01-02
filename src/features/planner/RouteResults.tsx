import { useMemo, useState } from "react";
import { MasteryIngredients } from "./MasteryIngredients";
import { AlertTriangle, Clock3, ShieldCheck } from "lucide-react";
import { ItemStats } from "../../components/ItemStats";
import { GameIcon } from "../../components/GameIcon";
import { getCatalogLookup } from "../../lib/catalogLookup";
import { formatHours, formatNumber, shortEntityId } from "../../lib/format";
import type { CatalogIndexDto, PlayerProfile } from "../../lib/types";
import type { CombatSetup, PlanStep, PlannerReport, RoutePlan } from "../../lib/planner";

const percent = (n: number) => formatNumber(n * 100, 1) + "%";
type Amounts = Record<string, number>;
function subActionLabel(step: PlanStep) {
  const count = step.sub_actions ?? 0;
  if (count <= step.actions) return null;
  const unit = {
    "MelvorBase:Woodcutting": "hit",
    "MelvorBase:Mining": "hit",
    "MelvorBase:Combat": "attack",
    "MelvorBase:Thieving": "attempt",
  }[step.skill_id] ?? "step";
  return `${formatNumber(count)} ${unit}${count === 1 ? "" : "s"}`;
}

function CombatComparison({
  report,
  c,
  catalog,
  current,
  selected,
}: {
  report: PlannerReport;
  current: CombatSetup;
  selected: boolean;
  c: CombatSetup;
  catalog: CatalogIndexDto;
}) {
  const v = c.validation;
  const lo = c.loadout;
  const lookup = getCatalogLookup(catalog);
  const item = (id: string) => lookup.itemsById.get(id);
  const name = (id: string) => item(id)?.display_name ?? shortEntityId(id);
  const supplies = (s: CombatSetup["recommended_stock"]) =>
    [
      ...Object.entries(s.items).map(
        ([id, n]) => formatNumber(n) + " " + name(id),
      ),
      ...(s.prayer_points
        ? [formatNumber(s.prayer_points) + " prayer points"]
        : []),
    ].join(", ") || "None";
  const gear = [...Object.values(lo.equipment), ...Object.values(lo.toolbelt)].filter(Boolean);
  const base = current.loadout;
  const changes: string[] = [];
  const change = (slot: string, from?: string | null, to?: string | null) => {
    if ((from ?? null) !== (to ?? null))
      changes.push(
        slot +
          " · " +
          (from ? name(from) : "None") +
          " → " +
          (to ? name(to) : "None"),
      );
  };
  for (const key of new Set([
    ...Object.keys(base.equipment),
    ...Object.keys(lo.equipment),
  ])) {
    change(shortEntityId(key), base.equipment[key], lo.equipment[key]);
  }
  for (const key of new Set([
    ...Object.keys(base.toolbelt),
    ...Object.keys(lo.toolbelt),
  ])) {
    change(shortEntityId(key), base.toolbelt[key], lo.toolbelt[key]);
  }
  change("Stance", base.attack_stance, lo.attack_stance);
  change(
    "Food",
    base.food?.enabled ? base.food.item_id : null,
    lo.food?.enabled ? lo.food.item_id : null,
  );
  change("Spell", base.magic_spell, lo.magic_spell);
  change(
    "Potion",
    base.potion?.enabled ? base.potion.item_id : null,
    lo.potion?.enabled ? lo.potion.item_id : null,
  );
  change(
    "Ammunition",
    base.ammo?.enabled ? base.ammo.item_id : null,
    lo.ammo?.enabled ? lo.ammo.item_id : null,
  );
  const [openState, setOpenState] = useState<{
    report: PlannerReport;
    c: CombatSetup;
    selected: boolean;
    open: boolean;
  }>({ report, c, selected, open: selected });
  const open =
    openState.report === report &&
    openState.c === c &&
    openState.selected === selected
      ? openState.open
      : selected;
  const perHour =
    v.average_elapsed_hours > 0 ? v.average_kills / v.average_elapsed_hours : 0;
  return (
    <details
      className="route-fight"
      open={open}
      onToggle={(e) => {
        const next = e.currentTarget.open;
        if (next !== open) {
          setOpenState({ report, c, selected, open: next });
        }
      }}
    >
      <summary>
        <span className={c.feasible ? "route-ok" : "route-warn"}>
          {c.feasible ? <ShieldCheck size={16} /> : <AlertTriangle size={16} />}{" "}
          {selected && "Selected route · "}
          {c.label}
        </span>
        <span>
          {formatNumber(v.average_kills, 1)} kills · {v.deaths} deaths in{" "}
          {v.trials} trials · {percent(v.coverage)} covered
        </span>
      </summary>
      {changes.length > 0 && (
        <>
          <h3>Changes from your current setup</h3>
          <ul>
            {changes.map((row) => (
              <li key={row}>{row}</li>
            ))}
          </ul>
        </>
      )}
      {c.duration_hours != null && (
        <p>Supplies tested for {formatHours(c.duration_hours)} of unattended combat.</p>
      )}
      <p>
        {formatNumber(perHour, 1)} kills per combat hour ·{" "}
        {formatHours(v.average_elapsed_hours)} average time in combat
      </p>
      <p>
        {lo.attack_stance && shortEntityId(lo.attack_stance) + " · "}
        {gear.map(name).join(", ") || "No equipment"}
      </p>
      {gear.length > 0 && (
        <details>
          <summary>Equipped item effects</summary>
          {Array.from(new Set(gear)).map((id) => (
            <div key={id}>
              <strong>{name(id)}</strong>
              <ItemStats item={item(id)} />
            </div>
          ))}
        </details>
      )}
      {lo.food?.enabled && (
        <div>
          <strong>{name(lo.food.item_id)}</strong>
          <ItemStats item={item(lo.food.item_id)} />
        </div>
      )}
      {(lo.magic_spell ||
        lo.potion?.enabled ||
        lo.ammo?.enabled ||
        Object.keys(lo.prayers).length > 0) && (
        <p>
          {[
            lo.magic_spell,
            lo.potion?.enabled ? lo.potion.item_id : null,
            lo.ammo?.enabled ? lo.ammo.item_id : null,
            ...Object.values(lo.prayers),
          ]
            .filter((id): id is string => !!id)
            .map(name)
            .join(" · ")}
        </p>
      )}
      <p>
        {v.lethal_hit_warning || c.calibration.lethal_hit_warning
          ? "Potential lethal hit"
          : "No lethal hit flagged"}{" "}
        · {v.hit_deaths} hit deaths · {v.food_deaths} food deaths · {v.stalled}{" "}
        stalls · {v.depleted} depleted
      </p>
      <p>
        Completed {v.covered}/{v.trials} finite blocks with enough supplies.
        Coverage interval{" "}
        {percent(v.coverage_low)}–{percent(v.coverage_high)}.
        {v.average_clears > 0 &&
          " Average clears or tasks " + formatNumber(v.average_clears, 1) + "."}
      </p>
      {c.calibration.deaths > 0 && (
        <p className="route-warn">
          {c.calibration.deaths} deaths in {c.calibration.trials} trials even
          with ample stock.
        </p>
      )}
      <p>
        <strong>Bring</strong> {supplies(c.recommended_stock)}
      </p>
      <p>
        <strong>Missing now</strong> {supplies(c.additional_stock)}
      </p>
      {c.actionable_reasons.length > 0 && (
        <>
          <h3>{c.feasible ? "Setup notes" : "What to adjust"}</h3>
          <ul>
            {c.actionable_reasons.map((reason) => (
              <li key={reason}>{reason}</li>
            ))}
          </ul>
        </>
      )}
    </details>
  );
}
function purchaseStatus(
  step: RoutePlan["steps"][number],
  kind: RoutePlan["phases"][number]["kind"],
) {
  if (step.skill_id === "MelvorBase:Ranching" && step.activity_id.startsWith("ranch:")) {
    return kind === "Upgrade" ? "Optional construction" : "Required construction";
  }
  if (step.skill_id !== "MelvorBase:Shop" || !step.activity_id.startsWith("shop:"))
    return null;
  if (kind === "Prepare") return "Required purchase";
  if (kind === "Upgrade") return "Optional purchase";
  return null;
}

function RouteChoice({
  amounts,
  plan,
  selected,
  title,
  onClick,
  other,
}: {
  amounts: (stock: Amounts) => string;
  plan: RoutePlan;
  selected: boolean;
  title: string;
  onClick: () => void;
  other?: RoutePlan;
}) {
  const saved = (other?.check_ins ?? 0) - plan.check_ins;
  return (
    <button
      type="button"
      className="route-choice"
      aria-pressed={selected}
      onClick={onClick}
    >
      <span>{title}</span>
      <b>{formatHours(plan.hours)}</b>
      <span>
        {plan.manual_switches} switches · {plan.check_ins} check-ins
      </span>
      {other && (
        <small>
          +{formatHours(plan.hours - other.hours)} ·{" "}
          {other.manual_switches - plan.manual_switches} fewer switches ·{" "}
          {Math.abs(saved)} {saved >= 0 ? "fewer" : "more"} check-ins
        </small>
      )}
      {plan.phases.map(({ kind, start, end }) =>
        plan.steps.slice(start, end).map((step, index) => {
          const status = purchaseStatus(step, kind);
          if (!status) return null;
          return (
            <small key={start + index}>
              {[status, step.label, amounts(step.inputs), amounts(step.currencies_spent)]
                .filter(Boolean)
                .join(" · ")}
            </small>
          );
        }),
      )}
    </button>
  );
}
function BackgroundReminder({ profile }: { profile: PlayerProfile }) {
  const planted = Object.values(profile.farming.plot_assignments).filter(
    (plot) => plot.recipe_id && !plot.providing_bonuses,
  );
  const plots = planted.length;
  const animals = Object.values(profile.ranching.enclosures)
    .flatMap((pen) => pen.animals)
    .reduce((sum, slot) => sum + (slot.animal_id && slot.count > 0 ? slot.count : 0), 0);
  if (!plots && !animals) return null;

  const state = planted.every((plot) => plot.is_growing) ? "growing" : "planted";
  const checks = [animals && "feed", plots && "harvests"].filter(Boolean);
  return (
    <p>
      Alongside training
      {plots > 0 && ` · ${plots} ${plots === 1 ? "plot" : "plots"} ${state}`}
      {animals > 0 && ` · ${animals} ${animals === 1 ? "animal" : "animals"} housed`}.
      Check {checks.join(" and ")}. Background XP is excluded from this estimate.
    </p>
  );
}

export function RouteResults({
  profile,
  showIngredients,
  report,
  catalog,
}: {
  profile?: PlayerProfile;
  showIngredients?: boolean;
  report: PlannerReport;
  catalog: CatalogIndexDto;
}) {
  const [simpleState, setSimpleState] = useState<{
    report: PlannerReport;
    simple: boolean;
  }>({ report, simple: true });
  const simple = simpleState.report === report ? simpleState.simple : true;
  const setSimple = (next: boolean) => setSimpleState({ report, simple: next });
  const { fastest, fewer_switches: fewer, next } = report;
  const [rejectedState, setRejectedState] = useState<{
    report: PlannerReport;
    open: boolean;
  }>({ report, open: !fastest });
  const rejectedOpen =
    rejectedState.report === report ? rejectedState.open : !fastest;
  const plan = !next && simple && fewer ? fewer : fastest;
  const upgrade = report.deep && next?.upgrade;
  const firstIndex = upgrade && plan
    ? Math.max(0, plan.steps.findIndex((step) => step.finish_hours > step.start_hours))
    : 0;
  const first = plan?.steps[firstIndex];
  const done = next && next.total > 0 && next.at_99 === next.total;
  const lookup = useMemo(() => getCatalogLookup(catalog), [catalog]);
  const items = lookup.itemsById;
  const craftRecipeIds = useMemo(
    () => new Set(plan?.crafts.map((r) => r.recipe_id) ?? []),
    [plan?.crafts],
  );
  if (done) {
    return (
      <section className="route-card route-next" role="status">
        <strong>{next.at_99} of {next.total} skills</strong>
        <h2>All skills have reached level 99</h2>
      </section>
    );
  }
  const rejected = next && !plan ? report.rejected.slice(1) : report.rejected;
  const name = (id: string) =>
    items.get(id)?.display_name ??
    lookup.currenciesById.get(id)?.display_name ??
    lookup.skillsById.get(id)?.display_name ??
    shortEntityId(id);
  const amounts = (stock: Amounts) =>
    Object.entries(stock)
      .map(([id, n]) => name(id) + " ×" + formatNumber(n))
      .join(" · ");
  // Use the same representative replay as the timeline. Byproducts such as
  // fishing junk aren't part of the collection target.
  const supplies =
    next && first && plan
      ? amounts(
          Object.fromEntries(
            Object.entries(first.outputs).filter(([id]) =>
              plan.steps.some((step, index) => index > firstIndex && step.inputs[id] > 0),
            ),
          ),
        )
      : "";
  const firstSkill = first?.skill_id && name(first.skill_id);
  return (
    <>
      {next && (
        <section className="route-card route-next" aria-live="polite">
          <strong>
            {next.at_99} of {next.total} skills at level 99 or higher
          </strong>
          {plan && first ? (
            <>
              {!report.deep && (
                <p>Provisional recommendation. The deeper search may change this step.</p>
              )}
              {report.deep && next.upgrades_checked !== undefined && next.upgrades_checked > 0 && (
                <p>
                  Screened {formatNumber(next.upgrades_checked)} upgrade {next.upgrades_checked === 1 ? "option" : "options"}.
                  {!upgrade && " No upgrade recommended within these limits."}
                </p>
              )}
              {upgrade && (
                <div className="route-upgrade">
                  <h2>Upgrade for {upgrade.affected_skills.map(name).join(", ")}</h2>
                  <ol>
                    {upgrade.labels.map((label, index) => <li key={index}>{label}</li>)}
                  </ol>
                  <p>
                    {formatHours(upgrade.saved_hours)} of training saved before setup
                    {" · "}{formatHours(upgrade.setup_hours)} setup
                    {" · "}<strong>{formatHours(upgrade.net_hours)} net saved</strong>
                  </p>
                  <p>
                    Based on estimated training rates through level 99. Switching
                    methods later may change the savings.
                  </p>
                </div>
              )}
              <h2>{upgrade ? "First timed step · " : "Start with "}{first.label}</h2>
              <p>
                {firstSkill && !first.label.startsWith(firstSkill) &&
                  `${firstSkill} · `}
                {first.skill_id === "MelvorBase:Combat" ? (
                  <>Fight for {formatHours(first.active_hours)}</>
                ) : (
                  <>
                    {first.actions > 0 &&
                      `About ${formatNumber(first.actions)} ${first.actions === 1 ? "action" : "actions"} · `}
                    Finish in {formatHours(first.finish_hours)}
                  </>
                )}
                {first.next_interaction_hours > first.finish_hours + 1e-8 &&
                  ` · Check back in ${formatHours(first.next_interaction_hours)}`}
              </p>
              {supplies && <p>Aim to collect {supplies} for the next steps.</p>}
              <h3>Full batch · {plan.label} · {formatHours(plan.hours)}</h3>
              <p>
                {Object.entries(next.useful_xp)
                  .map(([id, xp]) => `${name(id)} +${formatNumber(xp)} XP`)
                  .join(" · ")}
              </p>
              <p>
                {supplies && firstSkill && next.useful_xp[first.skill_id] > 0 &&
                  `Collecting supplies also advances ${firstSkill} toward 99. `}
                XP estimates stop at 99. After the batch, re-import your save
                for a fresh recommendation.
              </p>
              {profile && plan.steps.some((step) => step.active_hours > 0) && (
                <BackgroundReminder profile={profile} />
              )}
            </>
          ) : (
            <>
              <h2 className="route-warn">No available training batch found</h2>
              <p>{report.rejected[0] ?? "Check your supplies and unlocks."}</p>
            </>
          )}
        </section>
      )}
      {fastest && plan ? (
        <>
          {!next && (
            <div className="route-choices">
              <RouteChoice
                amounts={amounts}
                plan={fastest}
                selected={plan === fastest}
                onClick={() => setSimple(false)}
                title={
                  fewer
                    ? "Fastest found"
                    : "Fastest found · fewest switches within 5%"
                }
              />
              {fewer && (
                <RouteChoice
                  amounts={amounts}
                  plan={fewer}
                  selected={simple}
                  onClick={() => setSimple(true)}
                  title="Fewer switches · within 5%"
                  other={fastest}
                />
              )}
            </div>
          )}
          {profile && showIngredients && (
            <MasteryIngredients catalog={catalog} profile={profile} plan={plan}
              useBank partial={plan.completed === 0} />
          )}
          <section className="route-card">
            <h2>{next ? "Batch timeline" : plan.steps.length ? "What to do" : "Goal already reached"}</h2>
            <p>
              {plan.trials > 1 && (
                <>
                  Completed {plan.completed}/{plan.trials} route replays ·
                  middle 80% from {formatHours(plan.p10)} to{" "}
                  {formatHours(plan.p90)}.{" "}
                </>
              )}
              The timeline shows a run near the average. Times start now.
              {report.combat.length > 0 &&
                " Route replays vary preparation. Combat results use separate block trials."}
            </p>
            <div className="route-stats">
              <span>
                {plan.trials > 1 ? "Mean idle time" : "Idle time"} <b>{formatHours(plan.wait_hours)}</b>
              </span>
              {!next && (
                <span>
                  Optional setup <b>{formatHours(plan.setup_hours)}</b>
                  {plan.upgrade_count != null && plan.upgrade_count > 0 && (
                    <> · <b>{plan.upgrade_count}</b> {plan.upgrade_count === 1 ? "upgrade" : "upgrades"}</>
                  )}
                </span>
              )}
              <span>
                Ready for another action in{" "}
                <b>{formatHours(plan.next_interaction_hours)}</b>
              </span>
            </div>
            {Object.keys(plan.final_levels).length > 0 && (
              <p>
                Projected levels ·{" "}
                {Object.entries(plan.final_levels)
                  .map(([id, n]) => name(id) + " " + n)
                  .join(" · ")}
              </p>
            )}
            {plan.crafts.length > 0 && (
              <div className="route-buffer">
                <h3>Expected crafts and products</h3>
                <p>
                  Averages over completed routes, including preparation. The
                  range shows the fewest and most crafts observed.
                </p>
                <table>
                  <thead>
                    <tr>
                      <th>Recipe</th>
                      <th>Crafts</th>
                      <th>Range</th>
                      <th>Expected output</th>
                    </tr>
                  </thead>
                  <tbody>
                    {plan.crafts.map((c) => (
                      <tr key={c.recipe_id}>
                        <td>
                          {lookup.recipesById.get(c.recipe_id)
                            ?.display_name ?? shortEntityId(c.recipe_id)}
                        </td>
                        <td>{formatNumber(c.mean_actions, 1)}</td>
                        <td>
                          {formatNumber(c.min_actions)}–
                          {formatNumber(c.max_actions)}
                        </td>
                        <td>
                          {Object.entries(c.mean_products)
                            .map(
                              ([id, n]) => formatNumber(n, 1) + " " + name(id),
                            )
                            .join(" · ") || "—"}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
            {plan.phases.map((phase, i) => (
              <div className="route-phase" key={i}>
                <h3>
                  <span className={"route-tag tag-" + phase.kind}>
                    {phase.kind}
                  </span>{" "}
                  {phase.label}
                </h3>
                {plan.steps.slice(phase.start, phase.end).map((s, j) => {
                  const purchase = purchaseStatus(s, phase.kind);
                  const sale = s.activity_id.startsWith("sell:");
                  const icon =
                    (sale ? items.get(Object.keys(s.inputs)[0])?.icon_url : null) ??
                    lookup.skillsById.get(s.skill_id)?.icon_url ??
                    items.get(Object.keys(s.outputs)[0])?.icon_url;
                  const inventory = Object.keys(s.leftovers).length > 0;
                  const craft = craftRecipeIds.has(s.activity_id);
                  return (
                    <div className="route-step" key={j}>
                      <div className="route-time">
                        <Clock3 size={14} /> {formatHours(s.start_hours)} →{" "}
                        {formatHours(s.finish_hours)}
                      </div>
                      <div className="route-task">
                        {icon && (
                          <GameIcon
                            size={22}
                            label={sale ? s.label : name(s.skill_id)}
                            iconUrl={icon}
                            decorative
                          />
                        )}
                        <strong>
                          {!sale && s.label === phase.label
                            ? purchase ?? name(s.skill_id || s.activity_id)
                            : s.label}
                        </strong>
                        {purchase && s.label !== phase.label && <span>{purchase}</span>}
                        {!purchase && !sale && (s.sub_actions ?? 0) > s.actions && (
                          <span>{subActionLabel(s)}</span>
                        )}
                        {!purchase && !sale && s.actions > 0 && (
                          <span>
                            {formatNumber(s.actions)}{" "}
                            {craft
                              ? "crafts"
                              : s.skill_id === "MelvorBase:Combat"
                                ? "kills"
                                : "actions"}
                          </span>
                        )}
                        <span>
                          {formatHours(
                            Math.max(s.passive_hours, s.active_hours),
                          )}
                          {s.passive_hours > 0 ? " passive" : ""}
                        </span>
                      </div>
                      {s.wait_hours > 0 && (
                        <p className="route-warn">
                          Wait {formatHours(s.wait_hours)} for prerequisites or
                          the next check-in.
                        </p>
                      )}
                      {Object.keys(s.inputs).length > 0 && (
                        <p>
                          <b>{sale ? "Sell" : "Use"}</b> {amounts(s.inputs)}
                          {sale && " · Manual sale of newly gathered items only. Bank stock stays untouched."}
                        </p>
                      )}
                      {Object.keys(s.outputs).length > 0 && (
                        <p className="route-ok">
                          <b>Get</b>{" "}
                          {Object.entries(s.outputs)
                            .map(([id, n]) => {
                              const req = s.required_outputs?.[id];
                              return req && req > 0 && n > req
                                ? `${name(id)} ×${formatNumber(n)} (req ${formatNumber(req)})`
                                : `${name(id)} ×${formatNumber(n)}`;
                            })
                            .join(" · ")}
                        </p>
                      )}
                      {Object.keys(s.currencies_spent).length > 0 && (
                        <p>
                          <b>Spend</b> {amounts(s.currencies_spent)}
                        </p>
                      )}
                      {Object.keys(s.currencies_gained).length > 0 && (
                        <p>
                          <b>Earn</b> {amounts(s.currencies_gained)}
                        </p>
                      )}
                      {Object.keys(s.xp_by_skill).length > 0 && (
                        <p>
                          {Object.entries(s.xp_by_skill)
                            .map(
                              ([id, xp]) =>
                                name(id) + " +" + formatNumber(xp) + " XP",
                            )
                            .join(" · ")}
                        </p>
                      )}
                      {(inventory ||
                        Object.keys(s.bank_withdrawals).length > 0) && (
                        <details>
                          <summary>Bank and item effects</summary>
                          <p>
                            Withdrawn · {amounts(s.bank_withdrawals) || "None"}
                          </p>
                          <p>
                            Left after this step ·{" "}
                            {amounts(s.leftovers) || "None"}
                          </p>
                          {Object.keys(s.leftovers).map((id) =>
                            items.get(id)?.is_food ? (
                              <div key={id}>
                                <strong>{name(id)}</strong>
                                <ItemStats item={items.get(id)} />
                              </div>
                            ) : null,
                          )}
                        </details>
                      )}
                    </div>
                  );
                })}
              </div>
            ))}
            {plan.warnings.map((w) => (
              <p key={w} className="route-warn">
                {w}
              </p>
            ))}
          </section>
          {plan.buffers.length > 0 && (
            <section className="route-card">
              <h2>Supply safety margin</h2>
              <p>
                Target of 95% for each simulated block. A full route can include
                several blocks. Hit risk is separate.
              </p>
              {plan.bulk_prep && (
                <p>
                  <strong>One bulk order</strong> ·{" "}
                  {formatHours(plan.bulk_prep.prepared_hours)} preparation,
                  including {formatHours(plan.bulk_prep.extra_hours)} beyond
                  mean stock.
                </p>
              )}
              {plan.buffers.map((b, i) => (
                <div className="route-buffer" key={i}>
                  <h3>{b.label}</h3>
                  <p>
                    <strong>
                      {b.covered}/{b.trials} covered
                    </strong>
                    {!plan.bulk_prep && (
                      <>
                        {" "}
                        · {formatHours(b.prepared_hours)} prep, including{" "}
                        {formatHours(b.extra_hours)} extra over average stock
                      </>
                    )}
                  </p>
                  {Object.keys(b.recommended).length ? (
                    <table>
                      <thead>
                        <tr>
                          <th>Supply</th>
                          <th>Mean</th>
                          <th>Bring</th>
                          <th>Extra</th>
                        </tr>
                      </thead>
                      <tbody>
                        {Object.entries(b.recommended).map(([id, n]) => (
                          <tr key={id}>
                            <td>
                              {name(id)}
                              <ItemStats item={items.get(id)} />
                            </td>
                            <td>{formatNumber(b.mean[id] ?? 0)}</td>
                            <td>{formatNumber(n)}</td>
                            <td>+{formatNumber(n - (b.mean[id] ?? 0))}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  ) : (
                    <p>No supplies required.</p>
                  )}
                </div>
              ))}
            </section>
          )}
        </>
      ) : next ? null : (
        <section className="route-card">
          <h2 className="route-warn">No complete route found</h2>
          <p>
            {report.rejected[0] ?? "Review your target and current unlocks."}
          </p>
        </section>
      )}
      {report.combat.length > 0 && (
        <section className="route-card">
          <h2>Combat setups</h2>
          <p>
            Expand a setup for its equipment, food effects, shortfalls, and
            cause of failure.
          </p>
          {report.combat.map((c, i) => (
            <CombatComparison
              key={i}
              report={report}
              c={c}
              catalog={catalog}
              current={report.combat[0]}
              selected={
                c.feasible &&
                !!plan?.steps.some(
                  (s) =>
                    s.skill_id === "MelvorBase:Combat" && s.label === c.label,
                )
              }
            />
          ))}
        </section>
      )}
      <section className="route-card">
        {next ? (
          <>
            <h2>How batches are ranked</h2>
            <p>
              We compare the time each batch takes with the time you’d spend
              training those skills separately. Gathering ingredients can
              help twice when it earns XP you still need. Waiting for a
              check-in also counts. This estimate can’t guarantee the best
              route to all 99s.
            </p>
          </>
        ) : (
          <>
            <h2>How the routes compare</h2>
            <p>
              Search samples a limited set of methods, upgrades, and unlocks. No
              global optimum is guaranteed.
            </p>
          </>
        )}
        {report.warnings.map((w) => (
          <p key={w}>{w}</p>
        ))}
        {!next && report.alternatives.length > 0 && (
          <details>
            <summary>
              Other routes tested ({report.alternatives.length})
            </summary>
            {report.alternatives.map((a, i) => (
              <div className="route-buffer" key={i}>
                <b>
                  {formatHours(a.hours)} · {a.manual_switches} switches ·{" "}
                  {formatHours(a.setup_hours)} setup
                </b>
                <p>{a.label}</p>
              </div>
            ))}
          </details>
        )}
        {rejected.length > 0 && (
          <details
            open={rejectedOpen}
            onToggle={(e) => {
              const nextOpen = e.currentTarget.open;
              if (nextOpen !== rejectedOpen) {
                setRejectedState({ report, open: nextOpen });
              }
            }}
          >
            <summary>
              Requirements and rejected options ({rejected.length})
            </summary>
            <ul>
              {rejected.map((w, i) => (
                <li key={i}>{w}</li>
              ))}
            </ul>
          </details>
        )}
      </section>
    </>
  );
}
