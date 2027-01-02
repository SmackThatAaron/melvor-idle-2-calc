import { useEffect, useState } from "react";

import { formatInitials, normalizeGameIconUrl } from "../lib/format";

export interface GameIconProps {
  iconUrl: string | null | undefined;
  label: string;
  size?: number;
  decorative?: boolean;
  className?: string;
}

const BADGE_PALETTE = [
  "bg-amber-500/15 text-amber-300 border-amber-500/35",
  "bg-emerald-500/15 text-emerald-300 border-emerald-500/35",
  "bg-sky-500/15 text-sky-300 border-sky-500/35",
  "bg-violet-500/15 text-violet-300 border-violet-500/35",
  "bg-rose-500/15 text-rose-300 border-rose-500/35",
  "bg-teal-500/15 text-teal-300 border-teal-500/35",
] as const;

function badgeClassForLabel(label: string): string {
  let hash = 0;
  for (let i = 0; i < label.length; i += 1) {
    hash = (hash * 31 + label.charCodeAt(i)) >>> 0;
  }
  return BADGE_PALETTE[hash % BADGE_PALETTE.length];
}

export function GameIcon({
  iconUrl,
  label,
  size = 24,
  decorative = false,
  className = "",
}: GameIconProps) {
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const resolvedUrl = normalizeGameIconUrl(iconUrl);

  useEffect(() => {
    if (!resolvedUrl || (failedSrc !== null && failedSrc !== resolvedUrl)) {
      setFailedSrc(null);
    }
  }, [resolvedUrl, failedSrc]);

  if (resolvedUrl && failedSrc !== resolvedUrl) {
    return (
      <img
        src={resolvedUrl}
        alt={decorative ? "" : label}
        width={size}
        height={size}
        loading="lazy"
        decoding="async"
        onLoad={() => setFailedSrc(null)}
        onError={(e) => {
          if (e.currentTarget.getAttribute("src") === resolvedUrl) {
            setFailedSrc(resolvedUrl);
          }
        }}
        className={`shrink-0 rounded object-contain select-none ${className}`}
        style={{ width: size, height: size }}
      />
    );
  }

  const fontSize = Math.max(9, Math.round(size * 0.4));
  return (
    <span
      aria-hidden={decorative ? "true" : undefined}
      role={decorative ? undefined : "img"}
      aria-label={decorative ? undefined : label}
      className={`inline-flex shrink-0 items-center justify-center rounded border font-semibold tracking-tight select-none ${badgeClassForLabel(label)} ${className}`}
      style={{ width: size, height: size, fontSize, lineHeight: 1 }}
    >
      {formatInitials(label)}
    </span>
  );
}
