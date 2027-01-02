import { Search } from "lucide-react";
import { type InputHTMLAttributes, useMemo, useState } from "react";

import { ItemStats } from "../../components/ItemStats";
import { foodStats, gearStats } from "../../lib/itemStats";
import { GameIcon } from "../../components/GameIcon";
import { formatGp, shortEntityId } from "../../lib/format";
import {
  currencyBalance,
  getEffectiveConsumableQty,
  isItemOwnedInPool,
  type CatalogIndexDto,
  type ItemSummaryDto,
  type PlayerProfile,
} from "../../lib/types";
import { unequipRemovedOwnedItem } from "./legacyEquipped";

export interface OwnedItemsPanelProps {
  catalog: CatalogIndexDto;
  profile: PlayerProfile;
  onChangeProfile: (next: PlayerProfile) => void;
}

type ItemCategory =
  | "all"
  | "equipment"
  | "toolbelt"
  | "potions"
  | "food"
  | "bait_traps"
  | "runes_ammo"
  | "consumables"
  | "bank";

const PAGE_SIZE = 60;

function isPotionItem(item: ItemSummaryDto): boolean {
  return (
    item.bank_tags.some((t) => t.toLowerCase().includes("potion")) ||
    (item.toolbelt_slot ?? "").toLowerCase().includes("potion") ||
    item.display_name.toLowerCase().includes("potion")
  );
}

function isBaitOrTrap(item: ItemSummaryDto, huntingPreferredBaits?: Set<string>): boolean {
  if (item.is_openable) return false;
  if (huntingPreferredBaits?.has(item.id)) return true;
  const lower = item.display_name.toLowerCase();
  const tb = (item.toolbelt_slot ?? "").toLowerCase();
  const isTrap =
    item.is_hunting_trap !== undefined
      ? Boolean(item.is_hunting_trap)
      : lower.includes("trap") ||
        tb.includes("trap") ||
        item.bank_tags.some((t) => /trap/i.test(t));
  const isBait =
    item.is_fishing_bait !== undefined
      ? Boolean(item.is_fishing_bait)
      : lower.includes("bait") ||
        tb.includes("bait") ||
        item.bank_tags.some((t) => /bait/i.test(t));
  return isTrap || isBait;
}

function isRuneOrAmmo(item: ItemSummaryDto): boolean {
  return (
    item.equipment_slot_type === "MelvorBase:Ammo" ||
    (!item.is_weapon && item.ammo_type !== null) ||
    (!item.is_equipment &&
      !item.is_toolbelt &&
      item.is_consumable &&
      (/\brune\b/i.test(item.display_name) ||
        item.bank_tags.some(
          (t) => /rune|ammo|arrow|bolt/i.test(t) && !/runecrafting/i.test(t),
        )))
  );
}

function isProfessionConsumable(
  item: ItemSummaryDto,
  huntingPreferredBaits?: Set<string>,
): boolean {
  if (
    item.is_consumable ||
    item.is_food ||
    item.can_equip_quantity ||
    isPotionItem(item) ||
    isBaitOrTrap(item, huntingPreferredBaits) ||
    isRuneOrAmmo(item)
  ) {
    return true;
  }
  return /\b(feed|charcoal|compost|coal|treat)\b/i.test(item.display_name);
}

function matchesCategory(
  item: ItemSummaryDto,
  category: ItemCategory,
  huntingPreferredBaits?: Set<string>,
): boolean {
  switch (category) {
    case "all":
      return true;
    case "equipment":
      return item.is_equipment;
    case "toolbelt":
      return item.is_toolbelt;
    case "potions":
      return isPotionItem(item);
    case "food":
      return item.is_food;
    case "bait_traps":
      return isBaitOrTrap(item, huntingPreferredBaits);
    case "runes_ammo":
      return isRuneOrAmmo(item);
    case "consumables":
      return isProfessionConsumable(item, huntingPreferredBaits);
    case "bank":
      return !item.is_equipment && !item.is_toolbelt;
  }
}

function DraftQuantityInput({
  value,
  onCommit,
  ...rest
}: {
  value: number;
  onCommit: (next: number) => void;
} & Omit<InputHTMLAttributes<HTMLInputElement>, "value" | "onChange" | "type" | "min">) {
  const [draft, setDraft] = useState<string | null>(null);
  const displayed = draft !== null ? draft : String(value);

  return (
    <input
      {...rest}
      type="number"
      min={0}
      value={displayed}
      onChange={(e) => {
        const raw = e.target.value;
        setDraft(raw);
        const trimmed = raw.trim();
        if (trimmed === "") return;
        const num = Number(trimmed);
        if (!Number.isFinite(num) || num < 0) return;
        const parsed = Math.trunc(num);
        onCommit(Math.min(parsed, Number.MAX_SAFE_INTEGER));
      }}
      onBlur={() => {
        if (draft !== null && draft.trim() === "") {
          onCommit(0);
        }
        setDraft(null);
      }}
    />
  );
}

export function OwnedItemsPanel({
  catalog,
  profile,
  onChangeProfile,
}: OwnedItemsPanelProps) {
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<ItemCategory>("all");
  const [tagFilter, setTagFilter] = useState<string>("all");
  const [ownedOnly, setOwnedOnly] = useState(false);
  const [visibleLimit, setVisibleLimit] = useState(PAGE_SIZE);

  const huntingPreferredBaits = useMemo(() => {
    const set = new Set<string>();
    for (const animal of catalog.hunting_animals) {
      if (animal.preferred_bait) set.add(animal.preferred_bait);
    }
    return set;
  }, [catalog.hunting_animals]);

  const allBankTags = useMemo(() => {
    const tags = new Set<string>();
    for (const it of catalog.items) {
      for (const tag of it.bank_tags) {
        tags.add(tag);
      }
    }
    return Array.from(tags).sort();
  }, [catalog.items]);

  const filteredItems = useMemo(() => {
    const q = query.trim().toLowerCase();
    return catalog.items.filter((item) => {
      if (!matchesCategory(item, category, huntingPreferredBaits)) return false;
      if (tagFilter !== "all" && !item.bank_tags.includes(tagFilter)) return false;
      if (ownedOnly && !isItemOwnedInPool(profile.owned_pool, item.id)) return false;
      if (
        q &&
        !item.display_name.toLowerCase().includes(q) &&
        !item.id.toLowerCase().includes(q) &&
        !(item.description ?? "").toLowerCase().includes(q) &&
        !foodStats(item).toLowerCase().includes(q) &&
        !gearStats(item).some((line) => line.toLowerCase().includes(q))
      ) {
        return false;
      }
      return true;
    });
  }, [
    catalog.items,
    category,
    tagFilter,
    ownedOnly,
    query,
    profile.owned_pool,
    huntingPreferredBaits,
  ]);

  const displayedItems = filteredItems.slice(0, visibleLimit);

  const withDiscoveredItem = (itemId: string): string[] => {
    const existing = profile.discovered_items ?? [];
    if (existing.includes(itemId)) return existing;
    return Array.from(new Set([...existing, itemId])).sort();
  };

  const setOwnedItem = (itemId: string, owned: boolean) => {
    const set = new Set(profile.owned_pool.owned_items);
    const nextBank = { ...profile.owned_pool.bank_quantities };
    const nextConsumables = { ...profile.owned_pool.consumable_quantities };
    if (owned) {
      set.add(itemId);
      onChangeProfile({
        ...profile,
        discovered_items: withDiscoveredItem(itemId),
        owned_pool: {
          ...profile.owned_pool,
          owned_items: Array.from(set).sort(),
          bank_quantities: nextBank,
          consumable_quantities: nextConsumables,
        },
      });
      return;
    }
    set.delete(itemId);
    delete nextBank[itemId];
    delete nextConsumables[itemId];
    const unequipped = unequipRemovedOwnedItem(profile, itemId);
    onChangeProfile({
      ...profile,
      ...unequipped,
      owned_pool: {
        ...profile.owned_pool,
        owned_items: Array.from(set).sort(),
        bank_quantities: nextBank,
        consumable_quantities: nextConsumables,
      },
    });
  };

  const setConsumableQuantity = (itemId: string, qty: number) => {
    const next = { ...profile.owned_pool.consumable_quantities };
    const bankQty = profile.owned_pool.bank_quantities[itemId] ?? 0;
    if (qty <= 0) {
      if (bankQty > 0) {
        next[itemId] = 0;
      } else {
        delete next[itemId];
      }
    } else {
      next[itemId] = qty;
    }
    onChangeProfile({
      ...profile,
      ...(qty > 0 ? { discovered_items: withDiscoveredItem(itemId) } : {}),
      owned_pool: {
        ...profile.owned_pool,
        consumable_quantities: next,
      },
    });
  };

  const setBankQuantity = (itemId: string, qty: number) => {
    const nextBank = { ...profile.owned_pool.bank_quantities };
    const nextConsumables = { ...profile.owned_pool.consumable_quantities };
    if (qty <= 0) {
      delete nextBank[itemId];
      if (nextConsumables[itemId] === 0) {
        delete nextConsumables[itemId];
      }
    } else {
      nextBank[itemId] = qty;
    }
    onChangeProfile({
      ...profile,
      ...(qty > 0 ? { discovered_items: withDiscoveredItem(itemId) } : {}),
      owned_pool: {
        ...profile.owned_pool,
        bank_quantities: nextBank,
        consumable_quantities: nextConsumables,
      },
    });
  };

  const setCurrencyQuantity = (currencyId: string, qty: number) => {
    const nextCurrencies = {
      ...profile.owned_pool.currencies,
      [currencyId]: qty,
    };
    if (currencyId === "MelvorBase:GoldPieces" && "MelvorBase:GP" in nextCurrencies) {
      delete nextCurrencies["MelvorBase:GP"];
    } else if (currencyId === "MelvorBase:GP" && "MelvorBase:GoldPieces" in nextCurrencies) {
      delete nextCurrencies["MelvorBase:GoldPieces"];
    }
    onChangeProfile({
      ...profile,
      owned_pool: {
        ...profile.owned_pool,
        currencies: nextCurrencies,
      },
    });
  };

  return (
    <div className="space-y-4">
      {/* Currency Balances */}
      {catalog.currencies.length > 0 && (
        <section className="rounded-lg border border-slate-800 bg-slate-900/60 p-3.5">
          <h2 className="mb-2.5 text-xs font-semibold tracking-wider text-slate-400 uppercase">
            Currency Balances
          </h2>
          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
            {catalog.currencies.map((cur) => {
              const val = currencyBalance(profile.owned_pool, cur.id) ?? 0;
              return (
                <div
                  key={cur.id}
                  className="flex items-center justify-between gap-2 rounded border border-slate-800 bg-slate-950/70 px-2.5 py-2"
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <GameIcon
                      iconUrl={cur.icon_url}
                      label={cur.display_name}
                      size={20}
                      decorative
                    />
                    <label
                      htmlFor={`currency-${cur.id}`}
                      className="truncate text-xs font-medium text-slate-200"
                    >
                      {cur.display_name}
                    </label>
                  </div>
                  <DraftQuantityInput
                    id={`currency-${cur.id}`}
                    value={val}
                    onCommit={(qty) => setCurrencyQuantity(cur.id, qty)}
                    className="w-28 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-right text-xs text-amber-200 tabular-nums"
                  />
                </div>
              );
            })}
          </div>
        </section>
      )}

      {/* Search & Filters */}
      <div
        role="search"
        className="flex flex-wrap items-center justify-between gap-2.5 rounded-lg border border-slate-800 bg-slate-900/60 p-3"
      >
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative">
            <Search
              className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-slate-500"
              aria-hidden="true"
            />
            <label htmlFor="owned-items-search" className="visually-hidden">
              Search items
            </label>
            <input
              id="owned-items-search"
              type="search"
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                setVisibleLimit(PAGE_SIZE);
              }}
              placeholder="Search items or stats…"
              className="w-60 rounded-md border border-slate-700 bg-slate-950 py-1.5 pr-3 pl-8 text-xs text-slate-100 placeholder:text-slate-500"
            />
          </div>

          <div className="flex flex-wrap gap-1" role="group" aria-label="Item category">
            {(
              [
                ["all", "All"],
                ["equipment", "Equipment"],
                ["toolbelt", "Toolbelt"],
                ["potions", "Potions"],
                ["food", "Food"],
                ["bait_traps", "Bait & Traps"],
                ["runes_ammo", "Runes & Ammo"],
                ["consumables", "Consumables"],
                ["bank", "Bank / Materials"],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                aria-pressed={category === id}
                onClick={() => {
                  setCategory(id);
                  setVisibleLimit(PAGE_SIZE);
                }}
                className={`rounded px-2.5 py-1 text-xs font-medium transition ${
                  category === id
                    ? "bg-amber-500/20 text-amber-200 ring-1 ring-amber-500/50"
                    : "border border-slate-800 bg-slate-950 text-slate-400 hover:text-slate-100"
                }`}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-3 text-xs">
          <div className="flex items-center gap-1.5">
            <label htmlFor="owned-tag-filter" className="text-slate-400">
              Tag
            </label>
            <select
              id="owned-tag-filter"
              value={tagFilter}
              onChange={(e) => {
                setTagFilter(e.target.value);
                setVisibleLimit(PAGE_SIZE);
              }}
              className="rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100"
            >
              <option value="all">All Tags</option>
              {allBankTags.map((tag) => (
                <option key={tag} value={tag}>
                  {shortEntityId(tag)}
                </option>
              ))}
            </select>
          </div>

          <label className="inline-flex items-center gap-1.5 text-slate-300">
            <input
              type="checkbox"
              checked={ownedOnly}
              onChange={(e) => {
                setOwnedOnly(e.target.checked);
                setVisibleLimit(PAGE_SIZE);
              }}
            />
            <span>Owned / Stocked Only</span>
          </label>

          <span className="text-slate-400 tabular-nums">
            {filteredItems.length} item{filteredItems.length === 1 ? "" : "s"}
          </span>
        </div>
      </div>

      {/* Item Table */}
      <div className="overflow-x-auto rounded-lg border border-slate-800 bg-slate-900/50">
        <table className="w-full text-left text-xs">
          <caption className="visually-hidden">
            Owned equipment, toolbelt gear, consumable stocks, and bank item quantities
          </caption>
          <thead className="border-b border-slate-800 bg-slate-950/90 text-[11px] text-slate-400">
            <tr>
              <th scope="col" className="px-3 py-2.5">
                Item
              </th>
              <th scope="col" className="px-3 py-2.5">
                Type
              </th>
              <th scope="col" className="px-3 py-2.5 text-right">
                Sell Value
              </th>
              <th scope="col" className="px-3 py-2.5 text-center">
                Owned
              </th>
              <th scope="col" className="px-3 py-2.5 text-right">
                Consumable Qty
              </th>
              <th scope="col" className="px-3 py-2.5 text-right">
                Bank Stock Qty
              </th>
            </tr>
          </thead>
          <tbody className="divide-y divide-slate-800/70">
            {displayedItems.map((item) => {
              const checked = isItemOwnedInPool(profile.owned_pool, item.id);
              const showConsumableInput = isProfessionConsumable(item, huntingPreferredBaits);
              const consumableQty = getEffectiveConsumableQty(profile.owned_pool, item.id);
              const bankQty = profile.owned_pool.bank_quantities[item.id] ?? 0;

              const badges: string[] = [];
              if (item.is_equipment) badges.push("Equip");
              if (item.is_toolbelt) badges.push("Toolbelt");
              if (isPotionItem(item)) badges.push("Potion");
              if (item.is_food) badges.push("Food");
              if (item.is_consumable && !isPotionItem(item) && !item.is_food) {
                badges.push("Consumable");
              }

              return (
                <tr key={item.id} className="hover:bg-slate-800/35">
                  <td className="px-3 py-2">
                    <div className="flex items-center gap-2.5">
                      <GameIcon
                        iconUrl={item.icon_url}
                        label={item.display_name}
                        size={24}
                        decorative
                      />
                      <div className="min-w-0 max-w-md">
                        <div className="font-medium text-slate-100">{item.display_name}</div>
                        {item.description && (
                          <div title={item.description} className="max-w-md truncate text-[11px] text-slate-400">
                            {item.description}
                          </div>
                        )}
                        <ItemStats item={item} />
                        {!!item.food_modifiers?.length && (
                          <p className="text-[11px] text-slate-400">
                            Bonuses apply in the listed skill while selected and in stock.
                          </p>
                        )}
                      </div>
                    </div>
                  </td>

                  <td className="px-3 py-2">
                    <div className="flex flex-wrap gap-1">
                      {badges.length > 0 ? (
                        badges.map((b) => (
                          <span
                            key={b}
                            className="rounded bg-slate-800 px-1.5 py-0.5 text-[10px] font-medium text-slate-300"
                          >
                            {b}
                          </span>
                        ))
                      ) : (
                        <span className="text-[11px] text-slate-500">Material</span>
                      )}
                    </div>
                  </td>

                  <td className="px-3 py-2 text-right text-slate-300 tabular-nums">
                    {item.sells_for.quantity > 0 ? formatGp(item.sells_for.quantity) : "—"}
                  </td>

                  <td className="px-3 py-2 text-center">
                    <input
                      type="checkbox"
                      aria-label={`Own ${item.display_name}`}
                      checked={checked}
                      onChange={(e) => setOwnedItem(item.id, e.target.checked)}
                    />
                  </td>

                  <td className="px-3 py-2 text-right">
                    {showConsumableInput ? (
                      <DraftQuantityInput
                        aria-label={`${item.display_name} consumable quantity`}
                        value={consumableQty}
                        onCommit={(qty) => setConsumableQuantity(item.id, qty)}
                        className="w-24 rounded border border-slate-700 bg-slate-950 px-2 py-1 text-right text-xs text-emerald-200 tabular-nums"
                      />
                    ) : (
                      <span className="text-slate-600">—</span>
                    )}
                  </td>

                  <td className="px-3 py-2 text-right">
                    <DraftQuantityInput
                      aria-label={`${item.display_name} bank quantity`}
                      value={bankQty}
                      onCommit={(qty) => setBankQuantity(item.id, qty)}
                      className="w-24 rounded border border-slate-700 bg-slate-950 px-2 py-1 text-right text-xs text-slate-100 tabular-nums"
                    />
                  </td>
                </tr>
              );
            })}

            {displayedItems.length === 0 && (
              <tr>
                <td colSpan={6} className="px-4 py-8 text-center text-xs text-slate-400">
                  No items match the current search and filter criteria.
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>

      {filteredItems.length > displayedItems.length && (
        <div className="flex justify-center">
          <button
            type="button"
            onClick={() => setVisibleLimit((n) => n + PAGE_SIZE)}
            className="rounded-md border border-slate-700 bg-slate-800 px-4 py-1.5 text-xs font-semibold text-slate-200 hover:bg-slate-700"
          >
            Show More ({filteredItems.length - displayedItems.length} remaining)
          </button>
        </div>
      )}
    </div>
  );
}
