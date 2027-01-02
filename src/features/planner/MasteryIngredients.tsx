import { memo, useEffect, useMemo, useRef, useState } from "react";
import { ArrowUpRight, Check, ClipboardList, Copy } from "lucide-react";
import { GameIcon } from "../../components/GameIcon";
import { getCatalogLookup } from "../../lib/catalogLookup";
import { formatNumber, shortEntityId } from "../../lib/format";
import type { GuideSyncState } from "../../lib/guideSync";
import { remainingMasterySteps, routeIngredients, rushIngredients } from "../../lib/masteryIngredients";
import type { GuideStrategy, RoutePlan } from "../../lib/planner";
import type { CatalogIndexDto, ChainTarget, MasteryRushReport, PlayerProfile } from "../../lib/types";

type Props = {
  catalog: CatalogIndexDto | null;
  useBank: boolean;
  partial: boolean;
  onOpen?: (target: ChainTarget) => void;
} & (
  | { rush: MasteryRushReport }
  | { plan: RoutePlan; profile: PlayerProfile }
  | { strategy: GuideStrategy; sync: GuideSyncState; profile: PlayerProfile }
);

export const MasteryIngredients = memo(function MasteryIngredients(props: Props) {
  const { catalog, partial, useBank, onOpen } = props;
  const rush = "rush" in props ? props.rush : null;
  const plan = "plan" in props ? props.plan : null;
  const profile = "profile" in props ? props.profile : null;
  const strategy = "strategy" in props ? props.strategy : null;
  const sync = "sync" in props ? props.sync : null;
  const [showAll, setShowAll] = useState(false);
  const [copy, setCopy] = useState<{ text: string; success: boolean } | null>(null);
  const fallbackTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const rows = useMemo(() => {
    if (rush) return rushIngredients(rush.recommended_steps);
    if (!profile || !catalog) return [];
    const steps = strategy && sync ? remainingMasterySteps(strategy, sync, profile) : plan?.steps;
    if (!steps?.length) return [];
    const items = getCatalogLookup(catalog).itemsById;
    return routeIngredients(steps, profile, useBank).map(row => ({
      ...row,
      name: items.get(row.id)?.display_name ?? shortEntityId(row.id),
      icon: items.get(row.id)?.icon_url,
    }));
  }, [rush, plan, profile, strategy, sync, catalog, useBank]);

  const missingQty = (n: number) => (Number.isFinite(n) && n > 0 ? Math.ceil(n) : 0);
  const labelFor = (row: (typeof rows)[number]) => row.name || shortEntityId(row.id);

  const missing = rows.filter(row => missingQty(row.missing) > 0);
  const shown = showAll ? rows : missing;
  const text = missing
    .map(row => `${formatNumber(missingQty(row.missing))} × ${labelFor(row)} — ${[...row.sources].join(" / ") || "Supply"}`)
    .join("\n");

  useEffect(() => {
    if (copy && !copy.success && copy.text === text) {
      fallbackTextareaRef.current?.focus();
      fallbackTextareaRef.current?.select();
    }
  }, [copy, text]);

  if (!rows.length) return null;

  async function copyMissing() {
    try {
      await navigator.clipboard.writeText(text);
      setCopy({ text, success: true });
    } catch {
      setCopy({ text, success: false });
      fallbackTextareaRef.current?.focus();
      fallbackTextareaRef.current?.select();
    }
  }
  const button = "rounded border border-[var(--mi2-border-strong)] px-2.5 py-1.5 text-xs font-semibold hover:bg-white/5 aria-pressed:border-amber-400/50 aria-pressed:bg-amber-400/10 aria-pressed:text-amber-200";
  return (
    <section className="mi2-card min-w-0 overflow-hidden" aria-label="Mastery ingredients">
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
        <div>
          <h2 className="flex items-center gap-2 text-sm font-semibold">
            <ClipboardList size={17} className="text-[var(--mi2-gold)]" aria-hidden="true" />
            Mastery ingredients
          </h2>
          <p className="mt-1 text-xs text-[var(--mi2-text-muted)]">
            {partial ? "Partial route" : rush ? "Suggested route" : "Planned steps"} · {useBank ? "Bank stock applied" : "Bank stock ignored"}
            {strategy && " · Re-anchor after partial crafts to refresh quantities"}
          </p>
        </div>
        <div className="flex flex-wrap gap-1.5">
          <button type="button" className={button} aria-pressed={!showAll} onClick={() => setShowAll(false)}>Missing ({missing.length})</button>
          <button type="button" className={button} aria-pressed={showAll} onClick={() => setShowAll(true)}>All inputs ({rows.length})</button>
          {text && <button type="button" onClick={copyMissing} className={button + " flex items-center gap-1.5"}>
            {copy?.text === text && copy.success ? <><Check size={13} /> Copied</> : <><Copy size={13} /> Copy missing</>}
          </button>}
        </div>
      </div>
      {copy?.text === text && !copy.success && (
        <textarea ref={fallbackTextareaRef} readOnly aria-label="Copy missing ingredients manually"
          className="w-full border-t border-[var(--mi2-border)] bg-[#1b1917] p-3 text-xs text-[var(--mi2-text)]" value={text}
          onFocus={event => event.target.select()} autoFocus />
      )}
      {!shown.length ? (
        <p className="px-4 pb-3 text-xs text-emerald-300">All listed ingredients are covered.</p>
      ) : (
        <div className="max-h-80 overflow-auto">
          <table className="w-full text-left text-xs tabular-nums">
            <thead className="sticky top-0 z-10 bg-[#312f28] text-[var(--mi2-text-muted)]">
              <tr>
                <th className="px-4 py-2 text-left">Ingredient</th>
                <th className="px-3 py-2 text-right">Total</th>
                <th className="px-3 py-2 text-right" title="Allocated bank stock and supplies provided by earlier tasks">Covered</th>
                <th className="whitespace-nowrap px-4 py-2 text-right">Still needed</th>
              </tr>
            </thead>
            <tbody>
              {shown.map(row => {
                const label = labelFor(row);
                const src = [...row.sources].join(" / ");
                const target = row.target;
                const stillNeeded = missingQty(row.missing);
                const covered = Number.isFinite(row.covered) && row.covered > 0 ? Math.round(row.covered) : 0;
                const total = stillNeeded + covered;
                return (
                  <tr key={row.id} className="border-t border-[var(--mi2-border)] hover:bg-white/[.03]">
                    <th scope="row" className="px-4 py-2 text-left font-medium">
                      <div className="flex items-center gap-2.5">
                        <GameIcon iconUrl={row.icon} label={label} size={26} decorative />
                        <div>
                          {target && onOpen && stillNeeded > 0 ?
                            <button type="button" className="flex items-center gap-1 text-left hover:text-amber-200"
                              aria-label={`Open ${label} in calculator`} onClick={() => onOpen(target)}>
                              {label} <ArrowUpRight size={13} className="text-sky-300" />
                            </button> : label}
                          {src && <div className="text-[11px] font-normal text-[var(--mi2-text-muted)]">{src}</div>}
                        </div>
                      </div>
                    </th>
                    <td className="px-3 py-2 text-right">{formatNumber(total)}</td>
                    <td className="px-3 py-2 text-right text-[var(--mi2-text-muted)]">{formatNumber(covered)}</td>
                    <td className="px-4 py-2 text-right text-sm font-bold text-[#f5d388]">
                      {stillNeeded > 0 ? formatNumber(stillNeeded) : <span className="text-xs text-emerald-300">Ready</span>}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
});
