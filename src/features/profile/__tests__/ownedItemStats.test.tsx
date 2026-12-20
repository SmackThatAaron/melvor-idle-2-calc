import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import type { CatalogIndexDto, PlayerProfile } from "../../../lib/types";
import { OwnedItemsPanel } from "../OwnedItemsPanel";

it("finds food and gear by stat and keeps per-portion effects independent of stock", () => {
  const id = "MelvorBase:Cheeseburger";
  const common = { bank_tags: [], sells_for: { quantity: 1 }, icon_url: null };
  const catalog = {
    hunting_animals: [],
    currencies: [],
    items: [
      {
        ...common, id, display_name: "Cheeseburger", is_food: true, base_healing: 887,
        food_scope: "MelvorBase:Combat",
        food_modifiers: [
          { stat: { name: "PercentMaxHit", stats_type: "MelvorBase:Character" }, value: 0.01 },
          { stat: { name: "MinHitBasedOnMaxHit", stats_type: "MelvorBase:Character" }, value: 0.01 },
          { stat: { name: "PercentAccuracyRating", stats_type: "MelvorBase:Character" }, value: 0.05 },
        ],
      },
      {
        ...common, id: "shield", display_name: "Shield", is_equipment: true,
        equipment_effects: ["On hit · 10% Poison → Target"],
        special_attacks: ["20% · Toxic Razors"],
        toolbelt_effects: ["Spend 1 charge on mining"],
        equipment_ratings: [{ label: "Normal Protection", value: 15, unit: "" }],
      },
    ],
  } as unknown as CatalogIndexDto;
  const panel = (quantity: number) => (
    <OwnedItemsPanel catalog={catalog} onChangeProfile={vi.fn()} profile={{
      owned_pool: {
        owned_items: [], consumable_quantities: { [id]: quantity },
        bank_quantities: { [id]: 12 }, currencies: {},
      },
    } as unknown as PlayerProfile} />
  );
  const { rerender } = render(panel(0));
  const search = screen.getByPlaceholderText(/Search items/);
  fireEvent.change(search, { target: { value: "accuracy" } });
  const effects = "887 base HP per portion · Combat · +1% Max Hit, +1% of max hit added to minimum hit, +5% Accuracy Rating";
  expect(screen.getByText(effects)).toBeInTheDocument();
  expect(screen.getByText(/while selected and in stock/i)).toBeInTheDocument();
  expect(screen.getByLabelText("Cheeseburger consumable quantity")).toHaveValue(0);
  rerender(panel(3));
  expect(screen.getByLabelText("Cheeseburger consumable quantity")).toHaveValue(3);
  expect(screen.getByText(effects)).toBeInTheDocument();
  fireEvent.change(search, { target: { value: "protection" } });
  expect(screen.getByText("Normal Protection +15")).toBeInTheDocument();
  expect(screen.queryByText(effects)).toBeNull();
  for (const [query, title, line] of [
    ["poison", "While equipped", "On hit · 10% Poison → Target"],
    ["razors", "Special attacks", "20% · Toxic Razors"],
    ["charge", "On the toolbelt", "Spend 1 charge on mining"],
  ]) {
    fireEvent.change(search, { target: { value: query } });
    const summary = screen.getByLabelText(`${title} for Shield (1)`);
    fireEvent.click(summary);
    expect(screen.getByText(line)).toBeVisible();
  }
});
