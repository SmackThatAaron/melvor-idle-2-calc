import {
  AlertTriangle,
  ArrowRight,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Clock,
  Coins,
  Filter,
  Lock,
  Package,
  RefreshCw,
  Search,
  ShoppingBag,
  Sparkles,
  Sprout,
  Swords,
  Trash2,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { GameIcon } from "../../components/GameIcon";
import {
  ThievingAdvisoryBadge,
  ThievingMinSuccessFilterBar,
} from "../../components/ThievingAdvisoryCard";
import { formatCompact, formatHours, formatNumber } from "../../lib/format";
import { getGameUiIcon, getSkillIconUrl } from "../../lib/gameIcons";
import { cancelSim, listFarmingSeeds, planSeedFinder } from "../../lib/ipc";
import {
  buildSeedFinderCacheKey,
  formatCacheAge,
  getCachedOrPriorSeedFinder,
  setCachedSeedFinder,
} from "../../lib/simCache";
import { acquireForegroundSim, type ForegroundReleaseFn } from "../../lib/simScheduler";
import type {
  CatalogIndexDto,
  ChainTarget,
  CombatTarget,
  PlayerProfile,
  SeedCatalogEntry,
  SeedFinderReport,
  SeedFinderRequest,
  SeedPlanStep,
} from "../../lib/types";

export interface SeedFinderViewProps {
  catalog: CatalogIndexDto | null;
  profile: PlayerProfile;
  onOpenTargetInCalculator: (target: ChainTarget) => void;
  onOpenCombatTarget: (target: CombatTarget) => void;
}

const DEFAULT_QUANTITY_PRESETS = [10, 25, 50, 100, 250, 500] as const;

const CATEGORY_ORDER = [
  "Allotments",
  "Herbs",
  "Flowers",
  "Trees",
  "Orchard",
  "Grain Mill",
];

function formatQty(n: number): string {
  if (!Number.isFinite(n)) return "0";
  if (n >= 10_000) return formatCompact(n);
  if (n >= 10 || Math.abs(n - Math.round(n)) < 0.05) {
    return formatNumber(Math.round(n), 0);
  }
  return n.toFixed(1);
}

function formatRatePerHr(rate: number): string {
  if (!Number.isFinite(rate) || rate <= 0) return "0/hr";
  if (rate >= 1000) return `${formatCompact(rate)}/hr`;
  if (rate >= 10) return `${rate.toFixed(1)}/hr`;
  return `${rate.toFixed(2)}/hr`;
}

const MAX_SEED_QTY = 1_000_000;

function clampSeedQty(qty: number): number {
  if (!Number.isFinite(qty)) return 1;
  return Math.max(1, Math.min(MAX_SEED_QTY, Math.round(qty)));
}

function parseSeedQtyDraft(raw: string): number | null {
  const trimmed = raw.trim();
  if (trimmed === "") return null;
  const num = Number(trimmed);
  if (!Number.isFinite(num) || num <= 0) return null;
  const parsed = Math.trunc(num);
  if (parsed <= 0) return null;
  return clampSeedQty(parsed);
}

export function SeedFinderView({
  catalog,
  profile,
  onOpenTargetInCalculator,
  onOpenCombatTarget,
}: SeedFinderViewProps) {
  const [seeds, setSeeds] = useState<SeedCatalogEntry[]>([]);
  const [loadingCatalog, setLoadingCatalog] = useState(false);
  const [catalogError, setCatalogError] = useState<string | null>(null);

  const [searchQuery, setSearchQuery] = useState("");
  const [activeCategory, setActiveCategory] = useState<string>("All");
  const [defaultQty, setDefaultQty] = useState<number>(50);
  const [defaultQtyDraft, setDefaultQtyDraft] = useState<string | null>(null);
  const [selectedQtyById, setSelectedQtyById] = useState<Record<string, number>>({});
  const [seedQtyDrafts, setSeedQtyDrafts] = useState<Record<string, string>>({});

  const [useBankStock, setUseBankStock] = useState(true);
  const [allowShopPurchases, setAllowShopPurchases] = useState(false);
  const [includeLocked, setIncludeLocked] = useState(false);
  const [minThievingSuccess, setMinThievingSuccess] = useState(0.85);

  const [reportBundle, setReportBundle] = useState<{
    cacheKey: string;
    profileId: string;
    report: SeedFinderReport;
    cachedAtMs: number | null;
    isPrior: boolean;
  } | null>(null);
  const [solving, setSolving] = useState(false);
  const [solveError, setSolveError] = useState<string | null>(null);
  const [showAlternatives, setShowAlternatives] = useState(false);

  const isMountedRef = useRef(true);
  const catalogReqSeqRef = useRef(0);
  const solveReqSeqRef = useRef(0);
  const foregroundReleaseRef = useRef<ForegroundReleaseFn | null>(null);

  const releaseForegroundSlot = useCallback(() => {
    if (foregroundReleaseRef.current) {
      const release = foregroundReleaseRef.current;
      foregroundReleaseRef.current = null;
      release();
    }
  }, []);

  const solvingRef = useRef(false);
  useEffect(() => {
    isMountedRef.current = true;
    return () => {
      const wasSolving = solvingRef.current;
      isMountedRef.current = false;
      solvingRef.current = false;
      catalogReqSeqRef.current += 1;
      solveReqSeqRef.current += 1;
      releaseForegroundSlot();
      if (wasSolving) {
        void cancelSim("seed_finder").catch(() => {});
      }
    };
  }, [releaseForegroundSlot]);

  // Load all plantable Farming seeds + current bank stock from backend
  useEffect(() => {
    const seq = ++catalogReqSeqRef.current;
    if (!catalog) {
      setSeeds([]);
      setLoadingCatalog(false);
      setCatalogError(null);
      return;
    }
    setLoadingCatalog(true);
    setCatalogError(null);
    void listFarmingSeeds(profile)
      .then((list) => {
        if (!isMountedRef.current || seq !== catalogReqSeqRef.current) return;
        setSeeds(list);
      })
      .catch((err) => {
        if (!isMountedRef.current || seq !== catalogReqSeqRef.current) return;
        setCatalogError(err instanceof Error ? err.message : String(err));
      })
      .finally(() => {
        if (isMountedRef.current && seq === catalogReqSeqRef.current) {
          setLoadingCatalog(false);
        }
      });
  }, [profile, catalog]);

  const categories = useMemo(() => {
    const counts = new Map<string, { total: number; selected: number }>();
    for (const s of seeds) {
      const entry = counts.get(s.category_name) ?? { total: 0, selected: 0 };
      entry.total += 1;
      if ((selectedQtyById[s.item_id] ?? 0) > 0) {
        entry.selected += 1;
      }
      counts.set(s.category_name, entry);
    }
    const ordered = [...counts.keys()].sort((a, b) => {
      const ia = CATEGORY_ORDER.indexOf(a);
      const ib = CATEGORY_ORDER.indexOf(b);
      if (ia !== -1 && ib !== -1) return ia - ib;
      if (ia !== -1) return -1;
      if (ib !== -1) return 1;
      return a.localeCompare(b);
    });
    return ordered.map((name) => ({
      name,
      ...(counts.get(name) ?? { total: 0, selected: 0 }),
    }));
  }, [seeds, selectedQtyById]);

  const visibleSeeds = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return seeds.filter((s) => {
      if (activeCategory !== "All" && s.category_name !== activeCategory) {
        return false;
      }
      if (!q) return true;
      return (
        s.display_name.toLowerCase().includes(q) ||
        s.crop_name.toLowerCase().includes(q) ||
        s.category_name.toLowerCase().includes(q)
      );
    });
  }, [seeds, activeCategory, searchQuery]);

  const selectedTargets = useMemo(() => {
    return Object.entries(selectedQtyById)
      .filter(([, qty]) => Number.isFinite(qty) && qty > 0)
      .map(([item_id, quantity]) => ({ item_id, quantity: Math.max(1, Math.round(quantity)) }))
      .sort((a, b) => a.item_id.localeCompare(b.item_id));
  }, [selectedQtyById]);

  const seedFinderRequest: SeedFinderRequest | null = useMemo(() => {
    if (selectedTargets.length === 0) return null;
    return {
      profile,
      targets: selectedTargets,
      use_bank_stock: useBankStock,
      allow_shop_purchases: allowShopPurchases,
      include_locked: includeLocked,
      min_thieving_success_chance: minThievingSuccess,
    };
  }, [
    profile,
    selectedTargets,
    useBankStock,
    allowShopPurchases,
    includeLocked,
    minThievingSuccess,
  ]);

  const cacheKey = useMemo(() => {
    if (!catalog || !seedFinderRequest) return null;
    return buildSeedFinderCacheKey(seedFinderRequest, catalog);
  }, [seedFinderRequest, catalog]);

  const matchedBundle =
    cacheKey &&
    reportBundle &&
    reportBundle.cacheKey === cacheKey &&
    reportBundle.profileId === profile.id
      ? reportBundle
      : null;
  const report = matchedBundle?.report ?? null;
  const cachedAtMs = matchedBundle?.cachedAtMs ?? null;
  const isPriorCache = matchedBundle?.isPrior ?? false;

  const runSolver = useCallback(
    async (forceRefresh = false) => {
      if (!catalog || !seedFinderRequest || !cacheKey) {
        const wasSolving = solvingRef.current;
        solveReqSeqRef.current += 1;
        solvingRef.current = false;
        if (wasSolving) {
          void cancelSim("seed_finder").catch(() => {});
        }
        releaseForegroundSlot();
        setReportBundle(null);
        setSolving(false);
        setSolveError(null);
        return;
      }

      const lookup = getCachedOrPriorSeedFinder(cacheKey, profile.id);
      if (!forceRefresh && lookup && !lookup.isPrior) {
        const wasSolving = solvingRef.current;
        solveReqSeqRef.current += 1;
        solvingRef.current = false;
        if (wasSolving) {
          void cancelSim("seed_finder").catch(() => {});
        }
        releaseForegroundSlot();
        setReportBundle({
          cacheKey,
          profileId: profile.id,
          report: lookup.entry.value,
          cachedAtMs: lookup.entry.savedAtMs,
          isPrior: false,
        });
        setSolving(false);
        setSolveError(null);
        return;
      }

      if (lookup) {
        setReportBundle({
          cacheKey,
          profileId: profile.id,
          report: lookup.entry.value,
          cachedAtMs: lookup.entry.savedAtMs,
          isPrior: lookup.isPrior,
        });
      } else {
        setReportBundle(null);
      }

      const seq = ++solveReqSeqRef.current;
      solvingRef.current = true;
      setSolving(true);
      setSolveError(null);
      const release = acquireForegroundSim();
      const prevRelease = foregroundReleaseRef.current;
      foregroundReleaseRef.current = release;
      prevRelease?.();
      try {
        if (!isMountedRef.current || seq !== solveReqSeqRef.current) return;
        const fresh = await planSeedFinder(seedFinderRequest);
        if (!isMountedRef.current || seq !== solveReqSeqRef.current) return;
        solvingRef.current = false;
        const saved = setCachedSeedFinder(cacheKey, profile.id, fresh);
        setReportBundle({
          cacheKey,
          profileId: profile.id,
          report: fresh,
          cachedAtMs: saved.savedAtMs,
          isPrior: false,
        });
        setSolving(false);
      } catch (err) {
        if (!isMountedRef.current || seq !== solveReqSeqRef.current) return;
        const msg = err instanceof Error ? err.message : String(err);
        setReportBundle((prev) => (prev?.isPrior ? null : prev));
        if (!msg.toLowerCase().includes("cancel")) {
          setSolveError(msg);
        }
      } finally {
        if (foregroundReleaseRef.current === release) {
          foregroundReleaseRef.current = null;
        }
        release();
        if (isMountedRef.current && seq === solveReqSeqRef.current) {
          solvingRef.current = false;
          setSolving(false);
        }
      }
    },
    [catalog, seedFinderRequest, cacheKey, profile.id, releaseForegroundSlot],
  );

  // Auto-solve with a light debounce whenever the selected seeds or filters change
  useEffect(() => {
    if (!catalog || !seedFinderRequest || !cacheKey) {
      const wasSolving = solvingRef.current;
      solveReqSeqRef.current += 1;
      solvingRef.current = false;
      if (wasSolving) {
        void cancelSim("seed_finder").catch(() => {});
      }
      releaseForegroundSlot();
      setReportBundle(null);
      setSolveError(null);
      setSolving(false);
      return;
    }

    const lookup = getCachedOrPriorSeedFinder(cacheKey, profile.id);
    if (lookup && !lookup.isPrior) {
      const wasSolving = solvingRef.current;
      solveReqSeqRef.current += 1;
      solvingRef.current = false;
      if (wasSolving) {
        void cancelSim("seed_finder").catch(() => {});
      }
      releaseForegroundSlot();
      setReportBundle({
        cacheKey,
        profileId: profile.id,
        report: lookup.entry.value,
        cachedAtMs: lookup.entry.savedAtMs,
        isPrior: false,
      });
      setSolveError(null);
      setSolving(false);
      return;
    }

    const wasSolving = solvingRef.current;
    solveReqSeqRef.current += 1;
    solvingRef.current = false;
    if (wasSolving) {
      void cancelSim("seed_finder").catch(() => {});
    }
    releaseForegroundSlot();
    setSolveError(null);
    if (lookup) {
      setReportBundle({
        cacheKey,
        profileId: profile.id,
        report: lookup.entry.value,
        cachedAtMs: lookup.entry.savedAtMs,
        isPrior: true,
      });
    } else {
      setReportBundle(null);
    }
    setSolving(false);

    const timer = window.setTimeout(() => {
      void runSolver(false);
    }, 180);
    return () => window.clearTimeout(timer);
  }, [catalog, seedFinderRequest, cacheKey, profile.id, runSolver, releaseForegroundSlot]);

  const toggleSeed = (itemId: string) => {
    setSeedQtyDrafts((prev) => {
      if (!(itemId in prev)) return prev;
      const next = { ...prev };
      delete next[itemId];
      return next;
    });
    setSelectedQtyById((prev) => {
      const next = { ...prev };
      if ((next[itemId] ?? 0) > 0) {
        delete next[itemId];
      } else {
        next[itemId] = clampSeedQty(defaultQty || 1);
      }
      return next;
    });
  };

  const setSeedQty = (itemId: string, qty: number) => {
    setSelectedQtyById((prev) => {
      const next = { ...prev };
      if (!Number.isFinite(qty) || qty <= 0) {
        delete next[itemId];
      } else {
        next[itemId] = clampSeedQty(qty);
      }
      return next;
    });
  };

  const applyDefaultQtyToAllSelected = (qty: number) => {
    const safeQty = clampSeedQty(qty || 1);
    setDefaultQty(safeQty);
    setDefaultQtyDraft(null);
    setSeedQtyDrafts({});
    setSelectedQtyById((prev) => {
      const next: Record<string, number> = {};
      for (const id of Object.keys(prev)) {
        if ((prev[id] ?? 0) > 0) {
          next[id] = safeQty;
        }
      }
      return next;
    });
  };

  const selectAllVisible = () => {
    const safeQty = clampSeedQty(defaultQty || 1);
    setSelectedQtyById((prev) => {
      const next = { ...prev };
      for (const s of visibleSeeds) {
        if (!(next[s.item_id] > 0)) {
          next[s.item_id] = safeQty;
        }
      }
      return next;
    });
  };

  const clearSelection = () => {
    setSeedQtyDrafts({});
    setSelectedQtyById({});
  };

  const selectPreset = (kind: "allotments" | "herbs" | "trees" | "unlocked") => {
    const farmingLvl = profile.skills["MelvorBase:Farming"]?.level ?? 1;
    const next: Record<string, number> = {};
    const qty = Math.max(1, Math.round(defaultQty || 50));
    for (const s of seeds) {
      if (kind === "allotments" && s.category_name === "Allotments" && s.farming_level <= Math.max(farmingLvl, 20)) {
        next[s.item_id] = qty;
      } else if (kind === "herbs" && s.category_name === "Herbs") {
        next[s.item_id] = qty;
      } else if (kind === "trees" && (s.category_name === "Trees" || s.category_name === "Orchard")) {
        next[s.item_id] = qty;
      } else if (kind === "unlocked" && s.farming_level <= farmingLvl) {
        next[s.item_id] = qty;
      }
    }
    setSeedQtyDrafts({});
    setSelectedQtyById(next);
  };

  const farmingIcon = getGameUiIcon(catalog, "farming");
  const gpIcon = getGameUiIcon(catalog, "gp");

  const coveredSeedCount = useMemo(() => {
    if (!report) return 0;
    return report.seed_summaries.filter(
      (s) => s.needed_quantity === 0 || s.expected_obtained >= s.needed_quantity - 0.01,
    ).length;
  }, [report]);

  const renderStepCard = (step: SeedPlanStep, index: number, isAlternative = false) => {
    const skillIcon = getSkillIconUrl(catalog, step.skill_id);
    return (
      <div
        key={`${isAlternative ? "alt" : "step"}-${step.activity_id}-${index}`}
        className={`rounded-xl border p-3.5 transition ${
          step.is_shop_purchase
            ? "border-amber-500/35 bg-amber-950/15"
            : step.safety_warning
              ? "border-rose-500/35 bg-rose-950/15"
              : "border-slate-800 bg-slate-900/75 hover:border-slate-700"
        }`}
      >
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex min-w-0 items-center gap-3">
            {!isAlternative && (
              <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border border-emerald-500/40 bg-emerald-500/15 font-mono text-xs font-bold text-emerald-200">
                {index + 1}
              </div>
            )}
            <div className="relative flex h-10 w-10 shrink-0 items-center justify-center rounded-lg border border-slate-700/70 bg-slate-950/80">
              {step.is_shop_purchase ? (
                <ShoppingBag className="h-5 w-5 text-amber-300" />
              ) : (
                <GameIcon iconUrl={step.icon} label={step.activity_name} size={28} />
              )}
              {skillIcon && !step.is_shop_purchase && (
                <span className="absolute -bottom-1 -right-1 rounded-full border border-slate-800 bg-slate-950 p-0.5">
                  <GameIcon iconUrl={skillIcon} label={step.skill_name} size={13} decorative />
                </span>
              )}
            </div>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <h4 className="truncate text-sm font-semibold text-slate-100">
                  {step.activity_name}
                </h4>
                <span className="rounded-md border border-slate-700/80 bg-slate-800/80 px-1.5 py-0.5 text-[11px] font-medium text-slate-300">
                  {step.skill_name}
                </span>
                {!step.is_unlocked && (
                  <span
                    className="inline-flex items-center gap-1 rounded-md border border-amber-500/40 bg-amber-500/10 px-1.5 py-0.5 text-[11px] text-amber-200"
                    title={step.lock_reason ?? "Locked activity"}
                  >
                    <Lock className="h-3 w-3" />
                    {step.lock_reason ?? "Locked"}
                  </span>
                )}
              </div>
              {step.safety_warning && (
                <div className="mt-1 flex items-center gap-1.5 text-xs text-rose-300">
                  <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                  <span>{step.safety_warning}</span>
                </div>
              )}
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-2">
            {step.is_shop_purchase ? (
              <div className="rounded-lg border border-amber-500/40 bg-amber-500/15 px-2.5 py-1 text-right">
                <div className="flex items-center gap-1 font-mono text-xs font-bold text-amber-200">
                  {gpIcon ? (
                    <GameIcon iconUrl={gpIcon} label="GP" size={13} decorative />
                  ) : (
                    <Coins className="h-3.5 w-3.5" />
                  )}
                  {formatCompact(step.shop_gp_cost)} GP
                </div>
                <div className="text-[10px] text-amber-300/80">Instant Shop Buy</div>
              </div>
            ) : (
              <div className="rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1 text-right">
                <div className="flex items-center gap-1 font-mono text-sm font-bold text-emerald-200">
                  <Clock className="h-3.5 w-3.5" />
                  {isAlternative ? "1h ref" : formatHours(step.hours)}
                </div>
                <div className="text-[10px] text-emerald-300/75">
                  {isAlternative ? "Per-hour rates" : "Optimal share"}
                </div>
              </div>
            )}

            {step.target && (
              <button
                type="button"
                onClick={() => onOpenTargetInCalculator(step.target!)}
                className="inline-flex items-center gap-1 rounded-lg border border-slate-700 bg-slate-800/80 px-2.5 py-1.5 text-xs font-medium text-slate-200 transition hover:border-sky-500/50 hover:bg-sky-500/15 hover:text-sky-100"
                title="Open activity in XP Calculator"
              >
                XP Calculator
                <ArrowRight className="h-3 w-3" />
              </button>
            )}
            {step.combat_target && (
              <button
                type="button"
                onClick={() => onOpenCombatTarget(step.combat_target!)}
                className="inline-flex items-center gap-1 rounded-lg border border-slate-700 bg-slate-800/80 px-2.5 py-1.5 text-xs font-medium text-slate-200 transition hover:border-rose-500/50 hover:bg-rose-500/15 hover:text-rose-100"
                title="Open encounter in Combat Lab"
              >
                <Swords className="h-3 w-3" />
                Lab
              </button>
            )}
          </div>
        </div>

        {/* Seed Yields Grid */}
        {step.yields.length > 0 && (
          <div className="mt-3 flex flex-wrap gap-1.5">
            {step.yields.map((y) => (
              <div
                key={`${step.activity_id}-${y.item_id}`}
                className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700/70 bg-slate-950/70 px-2 py-1 text-xs"
              >
                <GameIcon iconUrl={y.icon} label={y.display_name} size={16} decorative />
                <span className="font-medium text-slate-200">{y.display_name}</span>
                <span className="font-mono font-semibold text-emerald-300">
                  +{formatQty(y.expected_quantity)}
                </span>
                {!step.is_shop_purchase && y.rate_per_hr > 0 && (
                  <span className="font-mono text-[11px] text-slate-400">
                    ({formatRatePerHr(y.rate_per_hr)})
                  </span>
                )}
                {y.via_container && (
                  <span className="inline-flex items-center gap-0.5 rounded bg-indigo-500/20 px-1.5 py-0.5 text-[10px] font-medium text-indigo-200">
                    <Package className="h-2.5 w-2.5" />
                    via {y.via_container}
                  </span>
                )}
              </div>
            ))}
          </div>
        )}

        {step.thieving_advisory && (
          <div className="mt-2.5">
            <ThievingAdvisoryBadge advisory={step.thieving_advisory} />
          </div>
        )}
      </div>
    );
  };

  return (
    <div className="flex flex-col gap-4">
      {/* Header Banner */}
      <div className="rounded-xl border border-slate-800 bg-slate-900/80 p-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-3">
            <div className="flex h-10 w-10 items-center justify-center rounded-xl border border-emerald-500/35 bg-emerald-500/15">
              {farmingIcon ? (
                <GameIcon iconUrl={farmingIcon} label="Seed Finder" size={24} decorative />
              ) : (
                <Sprout className="h-5 w-5 text-emerald-300" />
              )}
            </div>
            <div>
              <h2 className="text-base font-bold text-slate-100">
                Seed finder
              </h2>
              <p className="text-xs text-slate-400">
                Choose seeds and quantities to find the fastest way to gather them together.
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {cachedAtMs !== null && !solving && !isPriorCache && (
              <span className="rounded-md border border-slate-700/80 bg-slate-950/70 px-2 py-1 text-[11px] text-slate-400">
                {`Cached ${formatCacheAge(cachedAtMs)}`}
              </span>
            )}
            <button
              type="button"
              disabled={selectedTargets.length === 0 || solving}
              onClick={() => void runSolver(true)}
              className="inline-flex items-center gap-1.5 rounded-lg border border-emerald-500/50 bg-emerald-500/20 px-3 py-1.5 text-xs font-semibold text-emerald-100 transition hover:bg-emerald-500/30 disabled:cursor-not-allowed disabled:opacity-50"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${solving ? "animate-spin" : ""}`} />
              {solving ? "Optimizing..." : "Re-Sim"}
            </button>
          </div>
        </div>

        {/* Filter & Solver Options */}
        <div className="mt-3.5 flex flex-wrap items-center gap-2.5 border-t border-slate-800/80 pt-3">
          <label className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-slate-700/80 bg-slate-950/60 px-2.5 py-1 text-xs text-slate-200 hover:border-slate-600">
            <input
              type="checkbox"
              checked={useBankStock}
              onChange={(e) => setUseBankStock(e.target.checked)}
              className="accent-emerald-500"
            />
            Subtract Banked Seeds
          </label>

          <label className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-slate-700/80 bg-slate-950/60 px-2.5 py-1 text-xs text-slate-200 hover:border-slate-600">
            <input
              type="checkbox"
              checked={allowShopPurchases}
              onChange={(e) => setAllowShopPurchases(e.target.checked)}
              className="accent-amber-500"
            />
            Allow Shop Purchases
          </label>

          <label className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-slate-700/80 bg-slate-950/60 px-2.5 py-1 text-xs text-slate-200 hover:border-slate-600">
            <input
              type="checkbox"
              checked={includeLocked}
              onChange={(e) => setIncludeLocked(e.target.checked)}
              className="accent-sky-500"
            />
            Include Locked Sources
          </label>

          <div className="ml-auto">
            <ThievingMinSuccessFilterBar
              value={minThievingSuccess}
              onChange={setMinThievingSuccess}
              compact
            />
          </div>
        </div>
      </div>

      {/* Main 2-Column Workspace: Seed Picker (left) + Optimal Schedule Results (right) */}
      <div className="grid grid-cols-1 gap-4 xl:grid-cols-12">
        {/* LEFT: Multi-Choice Seed Picker */}
        <div className="flex flex-col gap-3 rounded-xl border border-slate-800 bg-slate-900/75 p-4 xl:col-span-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Filter className="h-4 w-4 text-emerald-400" />
              <h3 className="text-sm font-semibold text-slate-100">
                Choose Seeds ({selectedTargets.length} selected)
              </h3>
            </div>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={selectAllVisible}
                disabled={visibleSeeds.length === 0}
                className="rounded-md border border-slate-700 bg-slate-800/80 px-2 py-1 text-[11px] font-medium text-slate-200 transition hover:border-emerald-500/40 hover:text-emerald-200 disabled:opacity-40"
              >
                Select Visible ({visibleSeeds.length})
              </button>
              <button
                type="button"
                onClick={clearSelection}
                disabled={selectedTargets.length === 0}
                className="inline-flex items-center gap-1 rounded-md border border-slate-700 bg-slate-800/80 px-2 py-1 text-[11px] font-medium text-slate-300 transition hover:border-rose-500/40 hover:text-rose-200 disabled:opacity-40"
              >
                <Trash2 className="h-3 w-3" />
                Clear
              </button>
            </div>
          </div>

          {/* Quantity X Controls */}
          <div className="rounded-lg border border-slate-800 bg-slate-950/70 p-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <label className="flex items-center gap-2 text-xs font-medium text-slate-300">
                <span>Target Qty (X):</span>
                <input
                  type="number"
                  min={1}
                  max={MAX_SEED_QTY}
                  step={1}
                  value={defaultQtyDraft ?? String(defaultQty)}
                  onChange={(e) => {
                    const raw = e.target.value;
                    setDefaultQtyDraft(raw);
                    const parsed = parseSeedQtyDraft(raw);
                    if (parsed !== null) {
                      setDefaultQty(parsed);
                    }
                  }}
                  onBlur={() => {
                    if (defaultQtyDraft !== null) {
                      const parsed = parseSeedQtyDraft(defaultQtyDraft);
                      if (parsed !== null) {
                        setDefaultQty(parsed);
                      }
                      setDefaultQtyDraft(null);
                    }
                  }}
                  aria-label="Target quantity X for selected seeds"
                  className="w-20 rounded-md border border-slate-700 bg-slate-900 px-2 py-1 text-right font-mono text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
                />
              </label>
              <button
                type="button"
                disabled={selectedTargets.length === 0}
                onClick={() => applyDefaultQtyToAllSelected(defaultQty)}
                className="rounded-md border border-emerald-500/40 bg-emerald-500/15 px-2 py-1 text-[11px] font-semibold text-emerald-200 transition hover:bg-emerald-500/25 disabled:opacity-40"
              >
                Apply {defaultQty} to All Selected
              </button>
            </div>
            <div className="mt-2 flex flex-wrap items-center gap-1">
              <span className="mr-1 text-[11px] text-slate-500">Quick X:</span>
              {DEFAULT_QUANTITY_PRESETS.map((preset) => (
                <button
                  key={preset}
                  type="button"
                  onClick={() => applyDefaultQtyToAllSelected(preset)}
                  className={`rounded px-1.5 py-0.5 font-mono text-[11px] transition ${
                    defaultQty === preset
                      ? "bg-emerald-500/25 text-emerald-200 ring-1 ring-emerald-400/40"
                      : "bg-slate-800/80 text-slate-400 hover:bg-slate-700 hover:text-slate-200"
                  }`}
                >
                  {preset}
                </button>
              ))}
            </div>
          </div>

          {/* Search + Category Pills */}
          <div className="relative">
            <Search className="pointer-events-none absolute left-2.5 top-2.5 h-3.5 w-3.5 text-slate-500" />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder="Search seeds or crops (e.g. Oak, Sourweed, Potato)..."
              aria-label="Search farming seeds"
              className="w-full rounded-lg border border-slate-700/80 bg-slate-950/75 py-1.5 pl-8 pr-3 text-xs text-slate-100 placeholder:text-slate-500 focus:border-emerald-500 focus:outline-none"
            />
          </div>

          <div className="flex flex-wrap gap-1">
            <button
              type="button"
              onClick={() => setActiveCategory("All")}
              className={`rounded-md px-2 py-1 text-[11px] font-medium transition ${
                activeCategory === "All"
                  ? "bg-emerald-500/20 text-emerald-200 ring-1 ring-emerald-400/40"
                  : "bg-slate-800/80 text-slate-400 hover:bg-slate-800 hover:text-slate-200"
              }`}
            >
              All ({seeds.length})
            </button>
            {categories.map((cat) => (
              <button
                key={cat.name}
                type="button"
                onClick={() => setActiveCategory(cat.name)}
                className={`rounded-md px-2 py-1 text-[11px] font-medium transition ${
                  activeCategory === cat.name
                    ? "bg-emerald-500/20 text-emerald-200 ring-1 ring-emerald-400/40"
                    : "bg-slate-800/80 text-slate-400 hover:bg-slate-800 hover:text-slate-200"
                }`}
              >
                {cat.name}
                {cat.selected > 0 ? ` (${cat.selected}/${cat.total})` : ` (${cat.total})`}
              </button>
            ))}
          </div>

          {/* Multi-Choice Seed Checklist */}
          {catalogError && (
            <div className="rounded-lg border border-rose-500/40 bg-rose-950/30 p-3 text-xs text-rose-200">
              Failed to load Farming seeds: {catalogError}
            </div>
          )}

          {loadingCatalog && seeds.length === 0 ? (
            <div className="py-10 text-center text-xs text-slate-400">
              Loading Melvor Idle 2 Farming seeds...
            </div>
          ) : (
            <div
              className="grid max-h-[560px] grid-cols-1 gap-1.5 overflow-y-auto pr-1 sm:grid-cols-2 xl:grid-cols-1"
              role="group"
              aria-label="Farming seed checklist"
            >
              {visibleSeeds.map((seed) => {
                const qty = selectedQtyById[seed.item_id] ?? 0;
                const isSelected = qty > 0;
                return (
                  <div
                    key={seed.item_id}
                    role="checkbox"
                    aria-checked={isSelected}
                    tabIndex={0}
                    onClick={() => toggleSeed(seed.item_id)}
                    onKeyDown={(e) => {
                      if (e.target !== e.currentTarget) return;
                      if (e.key === " " || e.key === "Enter") {
                        e.preventDefault();
                        toggleSeed(seed.item_id);
                      }
                    }}
                    className={`flex cursor-pointer items-center justify-between gap-2 rounded-lg border px-2.5 py-2 transition ${
                      isSelected
                        ? "border-emerald-500/60 bg-emerald-500/12 text-slate-100"
                        : "border-slate-800 bg-slate-950/60 text-slate-300 hover:border-slate-700 hover:bg-slate-800/60"
                    }`}
                  >
                    <div className="flex min-w-0 items-center gap-2.5">
                      <span
                        className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border transition ${
                          isSelected
                            ? "border-emerald-400 bg-emerald-500 text-slate-950"
                            : "border-slate-600 bg-slate-900"
                        }`}
                      >
                        {isSelected && <Check className="h-3 w-3 stroke-[3]" />}
                      </span>
                      <GameIcon iconUrl={seed.icon} label={seed.display_name} size={22} decorative />
                      <div className="min-w-0">
                        <div className="truncate text-xs font-semibold text-slate-100">
                          {seed.display_name}
                        </div>
                        <div className="flex flex-wrap items-center gap-1.5 text-[10px] text-slate-400">
                          <span>Lv.{seed.farming_level}</span>
                          <span>·</span>
                          <span className="truncate">{seed.category_name}</span>
                          {seed.bank_quantity > 0 && (
                            <span className="rounded bg-slate-800 px-1 text-sky-300">
                              Bank: {formatQty(seed.bank_quantity)}
                            </span>
                          )}
                          {seed.shop_gp_per_seed != null && (
                            <span className="rounded bg-amber-500/15 px-1 text-amber-300">
                              Shop {formatCompact(seed.shop_gp_per_seed)} GP
                            </span>
                          )}
                        </div>
                      </div>
                    </div>

                    {isSelected && (
                      <div
                        className="flex shrink-0 items-center gap-1"
                        onClick={(e) => e.stopPropagation()}
                        onKeyDown={(e) => e.stopPropagation()}
                      >
                        <span className="text-[10px] text-slate-400">×</span>
                        <input
                          type="number"
                          min={1}
                          max={MAX_SEED_QTY}
                          step={1}
                          value={seedQtyDrafts[seed.item_id] ?? String(qty)}
                          onChange={(e) => {
                            const raw = e.target.value;
                            setSeedQtyDrafts((prev) => ({ ...prev, [seed.item_id]: raw }));
                            const parsed = parseSeedQtyDraft(raw);
                            if (parsed !== null) {
                              setSeedQty(seed.item_id, parsed);
                            }
                          }}
                          onBlur={() => {
                            const draft = seedQtyDrafts[seed.item_id];
                            if (draft !== undefined) {
                              const parsed = parseSeedQtyDraft(draft);
                              if (parsed !== null) {
                                setSeedQty(seed.item_id, parsed);
                              }
                              setSeedQtyDrafts((prev) => {
                                if (!(seed.item_id in prev)) return prev;
                                const next = { ...prev };
                                delete next[seed.item_id];
                                return next;
                              });
                            }
                          }}
                          aria-label={`Quantity for ${seed.display_name}`}
                          className="w-16 rounded border border-emerald-500/50 bg-slate-950 px-1.5 py-0.5 text-right font-mono text-xs text-emerald-200 focus:outline-none"
                        />
                      </div>
                    )}
                  </div>
                );
              })}
              {visibleSeeds.length === 0 && (
                <div className="py-6 text-center text-xs text-slate-500">
                  No seeds match "{searchQuery}".
                </div>
              )}
            </div>
          )}
        </div>

        {/* RIGHT: Optimal Combined Acquisition Plan */}
        <div className="flex flex-col gap-4 xl:col-span-7">
          {selectedTargets.length === 0 ? (
            <div className="flex flex-col items-center justify-center rounded-xl border border-dashed border-slate-700/80 bg-slate-900/40 px-6 py-12 text-center">
              <Sprout className="mb-3 h-10 w-10 text-emerald-400/80" />
              <h3 className="text-sm font-semibold text-slate-100">
                Pick one or more seeds to calculate the fastest combined path
              </h3>
              <p className="mt-1 max-w-md text-xs text-slate-400">
                When you choose multiple seeds, the solver automatically bundles overlapping drop
                tables (like Bird Nests, Market Seed Stall, Herb Seed Packs, Harvest Farm Chest,
                and Survey Findings) to minimize total real-time hours.
              </p>
              {seeds.length > 0 && (
                <div className="mt-5 flex flex-wrap justify-center gap-2">
                  <button
                    type="button"
                    onClick={() => selectPreset("allotments")}
                    className="rounded-lg border border-emerald-500/40 bg-emerald-500/15 px-3 py-1.5 text-xs font-medium text-emerald-200 transition hover:bg-emerald-500/25"
                  >
                    Starter Allotments ({defaultQty}×)
                  </button>
                  <button
                    type="button"
                    onClick={() => selectPreset("herbs")}
                    className="rounded-lg border border-sky-500/40 bg-sky-500/15 px-3 py-1.5 text-xs font-medium text-sky-200 transition hover:bg-sky-500/25"
                  >
                    All Herbs ({defaultQty}×)
                  </button>
                  <button
                    type="button"
                    onClick={() => selectPreset("trees")}
                    className="rounded-lg border border-amber-500/40 bg-amber-500/15 px-3 py-1.5 text-xs font-medium text-amber-200 transition hover:bg-amber-500/25"
                  >
                    Trees &amp; Orchard ({defaultQty}×)
                  </button>
                  <button
                    type="button"
                    onClick={() => selectPreset("unlocked")}
                    className="rounded-lg border border-indigo-500/40 bg-indigo-500/15 px-3 py-1.5 text-xs font-medium text-indigo-200 transition hover:bg-indigo-500/25"
                  >
                    All Unlocked Seeds ({defaultQty}×)
                  </button>
                </div>
              )}
            </div>
          ) : (
            <>
              {solveError && (
                <div className="rounded-xl border border-rose-500/40 bg-rose-950/30 p-3.5 text-xs text-rose-200">
                  <div className="flex items-center gap-2 font-semibold">
                    <AlertTriangle className="h-4 w-4" />
                    Seed Finder simulation error
                  </div>
                  <p className="mt-1 text-rose-300/90">{solveError}</p>
                </div>
              )}

              {/* Hero KPI Row */}
              {report && (
                <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
                  <div className="rounded-xl border border-emerald-500/35 bg-emerald-950/20 p-3">
                    <div className="flex items-center gap-1.5 text-[11px] font-medium text-emerald-300/90">
                      <Clock className="h-3.5 w-3.5" />
                      Fastest Combined Time
                    </div>
                    <div className="mt-1 font-mono text-xl font-bold text-emerald-100">
                      {report.total_hours > 0
                        ? formatHours(report.total_hours)
                        : coveredSeedCount < report.seed_summaries.length
                          ? report.steps.length === 0
                            ? "Unavailable"
                            : "Incomplete"
                          : "Instant"}
                    </div>
                    <div className="mt-0.5 text-[10px] text-emerald-300/70">
                      {report.steps.length} {report.steps.length === 1 ? "step" : "steps"} scheduled
                    </div>
                  </div>

                  <div className="rounded-xl border border-slate-800 bg-slate-900/75 p-3">
                    <div className="flex items-center gap-1.5 text-[11px] font-medium text-slate-400">
                      <Sparkles className="h-3.5 w-3.5 text-amber-300" />
                      Saved by Bundling
                    </div>
                    <div
                      className={`mt-1 font-mono text-xl font-bold ${
                        report.hours_saved_by_bundling > 0.005
                          ? "text-amber-200"
                          : "text-slate-300"
                      }`}
                    >
                      {report.hours_saved_by_bundling > 0.005
                        ? `-${formatHours(report.hours_saved_by_bundling)}`
                        : "0m"}
                    </div>
                    <div className="mt-0.5 text-[10px] text-slate-400">
                      vs {formatHours(report.naive_separate_hours)} farmed separately
                    </div>
                  </div>

                  <div className="rounded-xl border border-slate-800 bg-slate-900/75 p-3">
                    <div className="flex items-center gap-1.5 text-[11px] font-medium text-slate-400">
                      <CheckCircle2 className="h-3.5 w-3.5 text-sky-400" />
                      Seeds Covered
                    </div>
                    <div className="mt-1 font-mono text-xl font-bold text-slate-100">
                      {coveredSeedCount}/{report.seed_summaries.length}
                    </div>
                    <div className="mt-0.5 text-[10px] text-slate-400">
                      {useBankStock ? "Bank stock subtracted" : "Ignoring bank stock"}
                    </div>
                  </div>

                  <div className="rounded-xl border border-slate-800 bg-slate-900/75 p-3">
                    <div className="flex items-center gap-1.5 text-[11px] font-medium text-slate-400">
                      <Coins className="h-3.5 w-3.5 text-amber-400" />
                      Shop GP Spent
                    </div>
                    <div className="mt-1 font-mono text-xl font-bold text-slate-100">
                      {report.total_shop_gp_cost > 0
                        ? `${formatCompact(report.total_shop_gp_cost)} GP`
                        : "0 GP"}
                    </div>
                    <div className="mt-0.5 text-[10px] text-slate-400">
                      {allowShopPurchases ? "Shop buys enabled" : "Drops only"}
                    </div>
                  </div>
                </div>
              )}

              {/* Optimal Steps Schedule */}
              <div className="rounded-xl border border-slate-800 bg-slate-900/65 p-4">
                <div className="mb-3 flex items-center justify-between gap-2">
                  <h3 className="text-sm font-semibold text-slate-100">
                    Optimal Farming &amp; Drop Schedule
                  </h3>
                  {solving && (
                    <span className="inline-flex items-center gap-1.5 text-xs text-emerald-300">
                      <RefreshCw className="h-3.5 w-3.5 animate-spin" />
                      Solving minimum-time plan...
                    </span>
                  )}
                </div>

                {!report && solving ? (
                  <div className="py-10 text-center text-xs text-slate-400">
                    Evaluating exact Woodcutting, Thieving, Combat, Dungeon &amp; Hunting drop
                    rates...
                  </div>
                ) : report && report.steps.length === 0 ? (
                  <div className="rounded-lg border border-emerald-500/30 bg-emerald-950/20 p-4 text-center text-xs text-emerald-200">
                    {report.seed_summaries.every((s) => s.needed_quantity === 0)
                      ? "You already have all requested seeds in your bank! Uncheck 'Subtract Banked Seeds' or raise Target Qty (X) to plan more."
                      : "No eligible drop source found under your current filters. Try enabling 'Include Locked Sources', 'Allow Shop Purchases', or lowering the Thieving Min Success filter."}
                  </div>
                ) : (
                  <div className="flex flex-col gap-2.5">
                    {report?.steps.map((step, i) => renderStepCard(step, i, false))}
                  </div>
                )}
              </div>

              {/* Per-Seed Summary Breakdown */}
              {report && report.seed_summaries.length > 0 && (
                <div className="rounded-xl border border-slate-800 bg-slate-900/65 p-4">
                  <h3 className="mb-3 text-sm font-semibold text-slate-100">
                    Per-Seed Target Breakdown
                  </h3>
                  <div className="overflow-x-auto">
                    <table className="w-full text-left text-xs">
                      <thead>
                        <tr className="border-b border-slate-800 text-[11px] uppercase tracking-wider text-slate-400">
                          <th className="pb-2 pr-3 font-medium">Seed</th>
                          <th className="pb-2 px-2 text-right font-medium">Target</th>
                          <th className="pb-2 px-2 text-right font-medium">Bank</th>
                          <th className="pb-2 px-2 text-right font-medium">Needed</th>
                          <th className="pb-2 px-2 text-right font-medium">Expected</th>
                          <th className="pb-2 pl-3 font-medium">Best Single Source</th>
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-slate-800/70">
                        {report.seed_summaries.map((s) => {
                          const bonus = Math.max(0, s.expected_obtained - s.needed_quantity);
                          const fulfilled =
                            s.needed_quantity === 0 ||
                            s.expected_obtained >= s.needed_quantity - 0.05;
                          return (
                            <tr key={s.item_id} className="hover:bg-slate-800/35">
                              <td className="py-2 pr-3">
                                <div className="flex items-center gap-2">
                                  <GameIcon iconUrl={s.icon} label={s.display_name} size={18} decorative />
                                  <span className="font-medium text-slate-100">
                                    {s.display_name}
                                  </span>
                                </div>
                              </td>
                              <td className="py-2 px-2 text-right font-mono text-slate-300">
                                {formatQty(s.requested_quantity)}
                              </td>
                              <td className="py-2 px-2 text-right font-mono text-sky-300">
                                {formatQty(s.bank_quantity)}
                              </td>
                              <td className="py-2 px-2 text-right font-mono font-semibold text-slate-100">
                                {formatQty(s.needed_quantity)}
                              </td>
                              <td className="py-2 px-2 text-right font-mono">
                                {s.needed_quantity === 0 ? (
                                  <span className="text-emerald-300">Banked ✓</span>
                                ) : fulfilled ? (
                                  <span className="text-emerald-300">
                                    {formatQty(s.expected_obtained)}
                                    {bonus >= 1 && (
                                      <span className="ml-1 text-[10px] text-emerald-400/80">
                                        (+{formatQty(bonus)} bonus)
                                      </span>
                                    )}
                                  </span>
                                ) : (
                                  <span
                                    className={
                                      s.expected_obtained > 0 ? "text-amber-300" : "text-rose-300"
                                    }
                                  >
                                    {formatQty(Math.max(0, s.expected_obtained))}
                                  </span>
                                )}
                              </td>
                              <td className="py-2 pl-3 text-slate-300">
                                {s.unobtainable_reason ? (
                                  <span className="text-[11px] text-amber-300">
                                    {s.unobtainable_reason}
                                  </span>
                                ) : s.best_single_source_name ? (
                                  <span>
                                    {s.best_single_source_name}{" "}
                                    <span className="font-mono text-[11px] text-slate-400">
                                      ({formatRatePerHr(s.best_single_source_rate_per_hr)}
                                      {s.best_single_source_hours != null && s.needed_quantity > 0
                                        ? ` · ${formatHours(s.best_single_source_hours)}`
                                        : ""}
                                      )
                                    </span>
                                  </span>
                                ) : (
                                  <span className="text-slate-500">—</span>
                                )}
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}

              {/* Collapsible Alternative Sources Comparison */}
              {report && report.alternative_sources.length > 0 && (
                <div className="rounded-xl border border-slate-800 bg-slate-900/65 p-4">
                  <button
                    type="button"
                    onClick={() => setShowAlternatives((v) => !v)}
                    className="flex w-full items-center justify-between text-left"
                  >
                    <div>
                      <h3 className="text-sm font-semibold text-slate-100">
                        Top Candidate Sources Compared ({report.alternative_sources.length})
                      </h3>
                      <p className="text-[11px] text-slate-400">
                        Hourly drop rates across all selected seeds for every top-ranked activity
                      </p>
                    </div>
                    {showAlternatives ? (
                      <ChevronUp className="h-4 w-4 text-slate-400" />
                    ) : (
                      <ChevronDown className="h-4 w-4 text-slate-400" />
                    )}
                  </button>
                  {showAlternatives && (
                    <div className="mt-3 flex flex-col gap-2">
                      {report.alternative_sources.map((alt, i) => renderStepCard(alt, i, true))}
                    </div>
                  )}
                </div>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}
