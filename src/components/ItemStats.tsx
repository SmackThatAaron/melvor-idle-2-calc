import { foodStats, gearSections } from "../lib/itemStats";
import type { ItemSummaryDto } from "../lib/types";

export function ItemStats({ item }: { item?: ItemSummaryDto | null }) {
  const food = foodStats(item);
  const gear = gearSections(item);
  if (!food && !gear.length) return null;
  return (
    <div className="mt-1 space-y-1 text-[11px] leading-relaxed text-[var(--mi2-text-muted)]">
      {food && <div>{food}</div>}
      {gear.map(({ title, lines }) => (
        <details key={title}>
          <summary className="cursor-pointer" aria-label={`${title} for ${item?.display_name} (${lines.length})`}>
            {title} ({lines.length})
          </summary>
          {title === "Special attacks" && <p>Base damage rolls before combat modifiers.</p>}
          <ul className={title === "Equipment stats" ? "grid gap-x-3 sm:grid-cols-2" : "list-disc space-y-1 pl-4 break-words"}>
            {lines.map((line, i) => <li key={i}>{line}</li>)}
          </ul>
        </details>
      ))}
    </div>
  );
}
