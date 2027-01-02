import { memo, useMemo, useState } from "react";
import { MasteryIngredients } from "./MasteryIngredients";
import {
  CheckCircle2,
  ChevronRight,
  Clock3,
  RefreshCw,
  Sparkles,
  Sprout,
  Target,
  Zap,
} from "lucide-react";
import { GameIcon } from "../../components/GameIcon";
import { ItemStats } from "../../components/ItemStats";
import { getCatalogLookup } from "../../lib/catalogLookup";
import { formatHours, formatNumber, shortEntityId } from "../../lib/format";
import { isMasteryRankSatisfied, liveMasteryLabel, masteryStepDone, syncGuideWithProfile } from "../../lib/guideSync";
import type {
  GuidePhase,
  GuideReport,
  GuideStrategy,
  PinnedGuideRecord,
  PlannerReport,
} from "../../lib/planner";
import type { CatalogIndexDto, PlayerProfile } from "../../lib/types";

type Amounts = Record<string, number>;

function TrialRange({ route }: Pick<GuideStrategy, "route">) {
  if (route.completed < 2)
    return <small>{route.completed}/{route.trials} trials finished · No reliable range</small>;
  if (route.completed < 5)
    return <small>{route.completed}/{route.trials} finished · Observed {formatHours(route.p10)}–{formatHours(route.p90)}</small>;
  return (
    <small>
      P10–P90 {formatHours(route.p10)}–{formatHours(route.p90)} (
      {route.completed}/{route.trials} trials)
    </small>
  );
}

export const GuideResults = memo(function GuideResults({
  catalog,
  profile,
  report,
  guide,
  pinnedRecord,
  isRefining = false,
  onReanchor,
}: {
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  report: PlannerReport;
  guide: GuideReport;
  pinnedRecord: PinnedGuideRecord | null;
  isRefining?: boolean;
  onReanchor: () => void;
}) {
  const pinnedSavedAtMs = pinnedRecord?.savedAtMs ?? null;
  const [strategyChoice, setStrategyChoice] = useState<{
    guide: GuideReport;
    pinnedSavedAtMs: number | null;
    preferFewerSwitches: boolean;
  }>({ guide, pinnedSavedAtMs, preferFewerSwitches: false });
  const preferFewerSwitches =
    strategyChoice.guide === guide &&
    strategyChoice.pinnedSavedAtMs === pinnedSavedAtMs
      ? strategyChoice.preferFewerSwitches
      : false;
  const setPreferFewerSwitches = (next: boolean) =>
    setStrategyChoice({ guide, pinnedSavedAtMs, preferFewerSwitches: next });

  const strategy: GuideStrategy | null =
    (preferFewerSwitches && guide.fewer_switches) || guide.fastest || null;

  const [phaseOverridesState, setPhaseOverridesState] = useState<{
    guide: GuideReport;
    pinnedSavedAtMs: number | null;
    strategy: GuideStrategy | null;
    overrides: Record<string, boolean>;
  }>({ guide, pinnedSavedAtMs, strategy, overrides: {} });
  const phaseOpenOverrides =
    phaseOverridesState.guide === guide &&
    phaseOverridesState.pinnedSavedAtMs === pinnedSavedAtMs &&
    phaseOverridesState.strategy === strategy
      ? phaseOverridesState.overrides
      : {};

  const lookup = useMemo(() => getCatalogLookup(catalog), [catalog]);
  const items = lookup.itemsById;
  const skills = lookup.skillsById;
  const currencies = lookup.currenciesById;

  const name = (id: string) =>
    items.get(id)?.display_name ??
    currencies.get(id)?.display_name ??
    skills.get(id)?.display_name ??
    shortEntityId(id);

  const amounts = (
    stock: Amounts,
    maxEntries = 6,
    required?: Amounts,
  ) =>
    Object.entries(stock)
      .slice(0, maxEntries)
      .map(([id, n]) => {
        const req = required?.[id];
        return req && req > 0 && n > req
          ? `${name(id)} ×${formatNumber(n)} (req ${formatNumber(req)})`
          : `${name(id)} ×${formatNumber(n)}`;
      })
      .join(" · ");

  const sync = useMemo(() => {
    if (!strategy) return null;
    return syncGuideWithProfile(
      strategy,
      guide.targets,
      profile,
      pinnedRecord,
      guide.mastery_targets ?? {},
      catalog,
    );
  }, [strategy, guide.targets, guide.mastery_targets, profile, pinnedRecord, catalog]);

  if (!strategy) {
    const doneCount = Object.keys(guide.already_complete).length;
    const doneMasteryCount = Object.keys(
      guide.already_complete_masteries ?? {},
    ).length;
    return (
      <section className="route-card route-next" role="status">
        {(doneCount > 0 || doneMasteryCount > 0) &&
        Object.keys(guide.targets).length === 0 &&
        Object.keys(guide.mastery_targets ?? {}).length === 0 ? (
          <>
            <strong>
              {doneCount} {doneCount === 1 ? "skill" : "skills"}
              {doneMasteryCount > 0 &&
                ` · ${doneMasteryCount} Mastery ${doneMasteryCount === 1 ? "Guild" : "Guilds"}`}{" "}
              already at target
            </strong>
            <h2>
              All selected skills
              {doneMasteryCount > 0 ? " and Mastery Guilds" : ""} have reached
              their targets
            </h2>
          </>
        ) : (
          <>
            <h2 className="route-warn">No leveling guide could be built</h2>
            <p>
              {report.rejected[0] ??
                report.warnings[0] ??
                "Check your selected skills, exclusions, and unlocks."}
            </p>
          </>
        )}
      </section>
    );
  }

  const nextCard = sync ? sync.liveNextAction : (strategy.what_to_do_next ?? null);
  const nextStep =
    nextCard && nextCard.step_index >= 0
      ? strategy.route.steps[nextCard.step_index]
      : undefined;
  const showCheckBack = nextCard
    ? nextStep
      ? nextStep.next_interaction_hours > nextStep.finish_hours + 1e-6
      : nextCard.next_interaction_hours > nextCard.active_hours + 1e-6
    : false;
  const checkBackHours = nextCard?.next_interaction_hours ?? 0;
  const incomplete = !guide.is_preview && strategy.route.completed < strategy.route.trials;
  const warnings = strategy === guide.fastest
    ? [...new Set([...report.warnings, ...strategy.route.warnings])]
    : strategy.route.warnings;
  const pctComplete =
    sync && sync.totalPhases > 0
      ? Math.round((sync.completedPhases / sync.totalPhases) * 100)
      : 0;

  const fastestSummary = guide.fastest && (
    <>
      <span>Fastest Leveling Guide</span>
      <b>{!guide.is_preview && guide.fastest.route.completed === 0 ? "Incomplete" : formatHours(guide.fastest.total_hours)}</b>
      <span>
        {guide.fastest.route.manual_switches} switches ·{" "}
        {guide.fastest.unlock_summary.length} unlocks ·{" "}
        {guide.fastest.macro_phases.length} phases
      </span>
      {!guide.is_preview && <TrialRange route={guide.fastest.route} />}
    </>
  );

  return (
    <>
      {pinnedRecord?.sessionOnly && (
        <p className="route-warn" role="status">The guide could not be saved. It is available only in this session.</p>
      )}
      {incomplete && !sync?.allTargetsReached && (
        <section className="route-card route-warn" role="status">
          <strong>{strategy.route.completed}/{strategy.route.trials} simulations reached every goal.</strong>{" "}
          {strategy.route.completed === 0
            ? "No completion estimate is available. The steps show partial progress only."
            : "The estimate averages successful runs only. The steps follow the median completed run."}
          {strategy.route.warnings[0] && <p>{strategy.route.warnings[0]}</p>}
        </section>
      )}
      {!incomplete && !guide.is_preview && strategy.route.completed > 1 && (
        <p className="route-note">
          Times average completed runs. Steps and remaining time follow the median run and can differ from that average.
        </p>
      )}
      {sync && sync.driftReasons.length > 0 && (
        <section className="route-card guide-drift" role="status">
          <div>
            <strong>Save progressed off-route</strong>
            <p>{sync.driftReasons.join(" ")}</p>
          </div>
          <button type="button" className="route-link" onClick={onReanchor}>
            <RefreshCw size={14} /> Re-anchor guide from current save
          </button>
        </section>
      )}

      {/* Top "What to do next" live action banner */}
      <section className="route-card route-next" aria-live="polite">
        <div className="guide-next-header">
          <strong>
            <Target size={15} /> What to do next
            {guide.is_preview &&
              (isRefining
                ? " · Fast Preview (refining…)"
                : " · Fast Preview")}
          </strong>
          {sync && sync.totalPhases > 0 && (
            <span className="guide-progress-pill">
              {sync.completedPhases}/{sync.totalPhases} phases ({pctComplete}%) ·{" "}
              {incomplete && strategy.route.completed === 0 && !sync.allTargetsReached ? "Partial route" : `${formatHours(sync.remainingHours)} left`}
            </span>
          )}
        </div>

        {sync?.allTargetsReached ? (
          <h2>
            <CheckCircle2 size={18} /> All targets in this guide are complete!
          </h2>
        ) : nextCard ? (
          <>
            <h2>Start with {nextCard.active_label}</h2>
            <p>
              {nextCard.active_skill_id && `${name(nextCard.active_skill_id)} · `}
              {nextCard.active_actions > 0 &&
                `${formatNumber(nextCard.active_actions)} actions · `}
              {formatHours(nextCard.active_hours)} active
              {showCheckBack && ` · Check back in ${formatHours(checkBackHours)}`}
            </p>
            {Object.keys(nextCard.collect_targets).length > 0 && (
              <p className="route-ok">
                <b>Produces / feeds later phases:</b>{" "}
                {amounts(
                  nextCard.collect_targets,
                  5,
                  nextCard.collect_required,
                )}
              </p>
            )}
            {nextCard.upcoming_unlock && (
              <p>
                <Zap size={14} /> <b>Next unlock milestone:</b>{" "}
                {nextCard.upcoming_unlock}
              </p>
            )}
            {nextCard.passive_directives.length > 0 && (
              <div className="guide-passive-box">
                <h3>
                  <Sprout size={15} /> Keep running concurrently (Passive Lane)
                </h3>
                <ul>
                  {nextCard.passive_directives.map((d, idx) => (
                    <li key={idx}>
                      <b>[{d.lane}]</b> {d.label} ({d.slots}{" "}
                      {d.slots === 1 ? "slot" : "slots"} ·{" "}
                      {formatHours(d.duration_hours)})
                      {Object.keys(d.supplies_needed).length > 0 && (
                        <> — supply: {amounts(d.supplies_needed, 3)}</>
                      )}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            <p>{nextCard.reason}</p>
          </>
        ) : null}
      </section>

      {/* Fastest vs Fewer-Switches / AFK-friendly comparison */}
      {guide.fastest && (
        <div className="route-choices">
          {guide.fewer_switches ? (
            <button type="button" className="route-choice"
              aria-pressed={strategy === guide.fastest}
              onClick={() => setPreferFewerSwitches(false)}>
              {fastestSummary}
            </button>
          ) : (
            <div className="route-choice guide-total">{fastestSummary}</div>
          )}

          {guide.fewer_switches && (
            <button
              type="button"
              className="route-choice"
              aria-pressed={strategy === guide.fewer_switches}
              onClick={() => setPreferFewerSwitches(true)}
            >
              <span>Fewer Switches / AFK-Friendly</span>
              <b>{!guide.is_preview && guide.fewer_switches.route.completed === 0 ? "Incomplete" : formatHours(guide.fewer_switches.total_hours)}</b>
              <span>
                {guide.fewer_switches.route.manual_switches} switches ·{" "}
                {guide.fewer_switches.macro_phases.length} phases
              </span>
              {(guide.is_preview || (guide.fastest.route.completed > 0 && guide.fewer_switches.route.completed > 0)) && <small>
                +
                {formatHours(
                  Math.max(
                    0,
                    guide.fewer_switches.total_hours -
                      guide.fastest.total_hours,
                  ),
                )}{" "}
                ·{" "}
                {Math.max(
                  0,
                  guide.fastest.route.manual_switches -
                    guide.fewer_switches.route.manual_switches,
                )}{" "}
                fewer switches
              </small>}
              {!guide.is_preview && <TrialRange route={guide.fewer_switches.route} />}
            </button>
          )}
        </div>
      )}

      {sync && !sync.allTargetsReached && (
        <MasteryIngredients catalog={catalog} profile={profile} strategy={strategy} sync={sync}
          useBank={guide.use_bank_stock} partial={incomplete || guide.is_preview} />
      )}

      {/* Phased Macro Roadmap with Expandable Exact Steps */}
      <section className="route-card">
        <h2>
          Route steps ({strategy.macro_phases.length}{" "}
          {strategy.macro_phases.length === 1 ? "phase" : "phases"})
        </h2>
        <div className="route-stats">
          <span>
            Active time <b>{formatHours(strategy.active_hours)}</b>
          </span>
          <span>
            Passive time <b>{formatHours(strategy.passive_hours)}</b>
          </span>
          <span>
            Surplus sales{" "}
            <b>
              {guide.allow_sell_surplus
                ? "New surplus only (bank safe)"
                : "Disabled"}
            </b>
          </span>
          <span>
            Check-ins <b>{strategy.route.check_ins}</b>
          </span>
          {!guide.is_preview && Object.keys(guide.mastery_targets ?? {}).length > 0 && (
            <span>
              Mastery Guilds{" "}
              <b>
                {
                  Object.entries(guide.mastery_targets ?? {}).filter(
                    ([sid, rid]) =>
                      isMasteryRankSatisfied(
                        strategy.final_mastery_ranks ?? {},
                        sid,
                        rid,
                        catalog.mastery_guild_ranks,
                      ),
                  ).length
                }
                /{Object.keys(guide.mastery_targets ?? {}).length} reached
              </b>
            </span>
          )}
        </div>

        {strategy.macro_phases.map((phase: GuidePhase, pIdx: number) => {
          const status = sync?.phaseStatus[phase.id] ?? "upcoming";
          const defaultOpen = status === "active" || (pIdx === 0 && status !== "done");
          const isOpen = phaseOpenOverrides[phase.id] ?? defaultOpen;
          const phaseSteps = strategy.route.steps.slice(
            phase.active_step_start,
            phase.active_step_end,
          );
          return (
            <details
              key={phase.id}
              className={`guide-phase guide-phase-${status}`}
              open={isOpen}
              onToggle={(e) => {
                const next = e.currentTarget.open;
                if (next === isOpen) return;
                setPhaseOverridesState((prev) => {
                  const base =
                    prev.guide === guide &&
                    prev.pinnedSavedAtMs === pinnedSavedAtMs &&
                    prev.strategy === strategy
                      ? prev.overrides
                      : {};
                  if (base[phase.id] === next) return prev;
                  return {
                    guide,
                    pinnedSavedAtMs,
                    strategy,
                    overrides: { ...base, [phase.id]: next },
                  };
                });
              }}
            >
              <summary className="guide-phase-summary">
                <ChevronRight size={16} aria-hidden="true" />
                <span className={`route-tag tag-${phase.kind}`}>
                  {status === "done"
                    ? "Done"
                    : status === "active"
                      ? "Current"
                      : phase.kind}
                </span>
                <strong>{phase.title}</strong>
                <span className="guide-phase-meta">
                  {formatHours(phase.start_hours)} →{" "}
                  {formatHours(phase.finish_hours)} ({formatHours(phase.duration_hours)})
                </span>
              </summary>

              <div className="guide-phase-body">
                {Object.keys(phase.skills_advanced).length > 0 && (
                  <p>
                    <b>Levels:</b>{" "}
                    {Object.entries(phase.skills_advanced)
                      .map(([sid, [lo, hi]]) => `${name(sid)} ${lo} → ${hi}`)
                      .join(" · ")}
                  </p>
                )}
                {phase.synergies.map((syn, i) => (
                  <p key={i} className="route-ok">
                    <Sparkles size={13} /> {syn}
                  </p>
                ))}
                {phase.passive_directives.length > 0 && (
                  <p>
                    <Sprout size={13} /> <b>Passive alongside:</b>{" "}
                    {phase.passive_directives
                      .map((d) => `[${d.lane}] ${d.label}`)
                      .join(" · ")}
                  </p>
                )}

                {phaseSteps.map((s, sIdx) => {
                  if (status !== "done" && masteryStepDone(s, profile)) {
                    return <p className="route-ok" key={sIdx}><CheckCircle2 size={14} /> Done · {s.label}</p>;
                  }
                  const icon =
                    skills.get(s.skill_id)?.icon_url ??
                    items.get(Object.keys(s.outputs)[0])?.icon_url;
                  return (
                    <div className="route-step" key={sIdx}>
                      <div className="route-time">
                        <Clock3 size={14} /> {formatHours(s.start_hours)} →{" "}
                        {formatHours(s.finish_hours)}
                      </div>
                      <div className="route-task">
                        {icon && (
                          <GameIcon
                            size={20}
                            label={name(s.skill_id)}
                            iconUrl={icon}
                            decorative
                          />
                        )}
                        <strong>{liveMasteryLabel(s, profile)}</strong>
                        {s.setup_key && (
                          <span className="route-tag">{s.setup_key}</span>
                        )}
                        {s.actions > 0 && (
                          <span>{formatNumber(s.actions)} actions</span>
                        )}
                        <span>
                          {formatHours(Math.max(s.passive_hours, s.active_hours))}
                          {s.passive_hours > 0 ? " passive" : ""}
                        </span>
                      </div>
                      {Object.keys(s.inputs).length > 0 && (
                        <p>
                          <b>Use</b> {amounts(s.inputs)}
                        </p>
                      )}
                      {Object.keys(s.outputs).length > 0 && (
                        <p className="route-ok">
                          <b>Get</b>{" "}
                          {amounts(s.outputs, 6, s.required_outputs)}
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
                                `${name(id)} +${formatNumber(xp)} XP`,
                            )
                            .join(" · ")}
                        </p>
                      )}
                    </div>
                  );
                })}
              </div>
            </details>
          );
        })}
      </section>

      {/* Cross-Skill Synergies & Planned Unlocks (Shop, Masteries, Astrology, Quests, Gear, Passives) */}
      {(strategy.synergy_highlights.length > 0 ||
        strategy.unlock_summary.length > 0 ||
        strategy.passive_summary.length > 0) && (
        <section className="route-card">
          <h2>
            <Sparkles size={16} /> How the plan fits together
          </h2>
          {strategy.synergy_highlights.length > 0 && (
            <details>
              <summary>Skills that work together ({strategy.synergy_highlights.length})</summary>
              <ul>
                {strategy.synergy_highlights.map((s, i) => (
                  <li key={i}>{s}</li>
                ))}
              </ul>
            </details>
          )}
          {strategy.unlock_summary.length > 0 && (
            <details>
              <summary>
                Unlocks and upgrades ({strategy.unlock_summary.length})
              </summary>
              <ul>
                {strategy.unlock_summary.map((u) => (
                  <li key={u.id}>
                    <span className="route-tag">{u.kind}</span>{" "}
                    <strong>{u.label}</strong> — setup{" "}
                    {formatHours(u.setup_hours)}
                    {u.budget_exempt && " · outside the optional upgrade budget"}
                    {u.net_hours > 0.01 && (
                      <>
                        {" "}
                        · saves{" "}
                        <b className="route-ok">
                          +{formatHours(u.net_hours)} net
                        </b>
                      </>
                    )}
                  </li>
                ))}
              </ul>
            </details>
          )}
          {strategy.passive_summary.length > 0 && (
            <details>
              <summary>
                Background activities ({strategy.passive_summary.length})
              </summary>
              <ul>
                {strategy.passive_summary.map((p, i) => (
                  <li key={i}>
                    <b>[{p.lane}]</b> {p.label} · {formatHours(p.duration_hours)}{" "}
                    ({p.slots} {p.slots === 1 ? "slot" : "slots"}) · +
                    {formatNumber(p.expected_xp)} XP
                    {Object.keys(p.supplies_needed).length > 0 && (
                      <> · needs {amounts(p.supplies_needed, 4)}</>
                    )}
                    {Object.keys(p.expected_outputs).length > 0 && (
                      <> · harvests {amounts(p.expected_outputs, 4)}</>
                    )}
                  </li>
                ))}
              </ul>
            </details>
          )}
        </section>
      )}

      {strategy.route.buffers.length > 0 && (
        <section className="route-card">
          <h2>Combat & Supply Safety Margins (95% Coverage)</h2>
          {strategy.route.buffers.map((b, i) => (
            <div className="route-buffer" key={i}>
              <h3>
                {b.label} · {b.covered}/{b.trials} covered
              </h3>
              <ul>
                {Object.entries(b.recommended).map(([id, n]) => {
                  const req = b.mean[id] ?? 0;
                  return (
                    <li key={id}>
                      <strong>
                        {name(id)} ×{formatNumber(n)}
                      </strong>
                      {req > 0 && n > req ? ` (req ${formatNumber(req)})` : ""}
                      <ItemStats item={items.get(id)} />
                    </li>
                  );
                })}
              </ul>
            </div>
          ))}
        </section>
      )}

      {warnings.length > 0 && (
        <section className="route-card">
          <details>
            <summary>Notes & Warnings ({warnings.length})</summary>
            <ul>
              {warnings.map((w, i) => (
                <li key={i} className="route-warn">
                  {w}
                </li>
              ))}
            </ul>
          </details>
        </section>
      )}
    </>
  );
});
