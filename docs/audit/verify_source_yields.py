"""Recalculate the expected base quantity for each audited source from MelvorBase.json.

Run with Python 3.10+ and the extracted catalog as the sole argument.
No access to saves or the simulation code is needed. Only the source IDs
recorded for this game build are checked. This does not test modified rates.
"""
import csv
import json
import math
import sys
from pathlib import Path


def average(row):
    if "Quantity" in row:
        return row["Quantity"]
    return (row["MinQuantity"] + row["MaxQuantity"]) / 2


def verify(objects, item, source):
    kind, *parts = source.split(":")
    entry = parts[0]
    get = lambda group, key=entry: objects[group][key]

    def fixed(rows):
        return sum(average(r) * r.get("Chance", 1) for r in rows if r["Item"] == item)

    def table(rows):
        den = sum(r["Weight"] for r in rows)
        if not den:
            return 0
        return sum(average(r) * r["Weight"] for r in rows if r["Item"] == item) / den

    if kind in ("enemy", "dungeon"):
        rewards = get("Enemy")["Drops"] if kind == "enemy" else get("Dungeon")["Rewards"]
        return fixed(rewards["FixedItems"]) + sum(
            t["Chance"] * table(t["Table"]) for t in rewards["ItemTables"]
        )
    if kind == "openable":
        box = get("Item")["Capabilities"]["MelvorBase:Openable"]
        return fixed(box["AlwaysDrops"]) + table(box["DropTable"])
    if kind == "shop":
        return fixed(get("ShopPurchase")["Provides"]["Items"])
    if kind == "quest":
        return fixed(get("Quest")["Rewards"]["Items"])
    if kind == "upgrade":
        upgrade = get("ItemUpgrade")
        assert upgrade["UpgradedItem"] == item
        return upgrade["QuantityPerUpgrade"]
    if kind == "agility":
        course = get("AgilityCourse")
        if len(parts) == 1:
            return fixed(course["CompletionRewards"]["Items"])
        if parts[1] == "timed":
            return max(t["Chance"] * fixed(t["Items"]) for t in course["TimedCompletionRewards"])
        assert "MelvorBase:" + parts[1] in course["Paths"]
        return fixed(get("AgilityCoursePath", parts[1])["RandomObstacleProducts"])
    skill, key, *suffix = parts
    if skill == "Farming":
        product = get("GrainMillRecipe", suffix[0]) if suffix else get("FarmingRecipe", key)
        return fixed([product["Product"]])
    if skill == "Ranching":
        return fixed(get("RanchingAnimal", key)["Products"])
    if kind == "reward_mode":
        if skill == "Beastcrafting":
            return fixed(get("AstralOfferingsRewardMode", key)["Rewards"])
        mode = get("SacrificialAnvilRewardMode", key)
        weights = mode["CollectableWeight"] + mode["BonusXpWeight"] + mode["BonusSaleValueWeight"]
        return mode["CollectableWeight"] * table(mode["Collectables"]) / weights
    if kind == "recipe":
        group = skill if skill in ("Firemaking", "Cooking", "Herblore") else "Artisan"
        recipe = get(group + "Recipe", key)
        result = 0 if suffix else fixed(recipe["Products"])
        if skill == "Firemaking":
            for event in objects["FiremakingEvent"].values():
                if event["Category"] and event["Category"] != recipe["Category"]:
                    continue
                if (["event", event["Id"]] if event["Requirements"] else []) != suffix:
                    continue
                reward = event["Reward"]
                if reward["Item"] == item:
                    amount = max(1, reward["Quantity"] * recipe["BaseInterval"] // 1000)
                    result += amount * event["Chance"]
        return result
    if skill == "Astrology":
        event = get("AstrologyItemEvent", key)
        assert item == event["Item"]
        return event["BaseQuantity"] * event["Chance"]
    if skill == "Hunting":
        animal = get("HuntingAnimal", key)
        total = 0 if suffix else fixed(animal["Products"] + animal["SurveyingProducts"])
        species = animal["RareSpecies"]
        divisor = sum(x["Weight"] for x in species)
        for ref in species:
            variant = get("HuntingAnimalSpecies", ref["Species"].split(":")[-1])
            if ([variant["Id"]] if variant["Requirements"] else []) == suffix:
                total += (animal["BaseRareSpeciesChance"] * ref["Weight"] / divisor
                          * fixed(variant["ExtraProducts"]))
        return total
    if skill == "Mining" and key == "GlobalBonus":
        return None
    recipe = get(skill + "Recipe", key)
    if skill == "Woodcutting":
        return (fixed([recipe["Product"]]) + fixed(recipe["RandomProductsPerCut"])
                + recipe["BaseMaxHealth"] * fixed(recipe["RandomProductsPerHit"]))
    if skill == "Mining":
        if item in (recipe["BarItem"], recipe["StoneItem"], recipe["EssenceItem"]):
            return None
        # A failed hit reaches the pity threshold after this many rolls.
        p = recipe["BaseProductChance"]
        limit = math.ceil(0.9999 / p)
        hits = (1 - (1 - p) ** limit) / p
        return fixed([recipe["Product"]]) + hits * fixed(recipe["RandomProductsPerHit"])
    if skill == "Fishing":
        result = recipe["FishChance"] * table(recipe["RandomProducts"])
        if recipe["JunkItem"] == item:
            result += 1 - recipe["FishChance"]
        return result + fixed(recipe["SpecialProducts"])
    if skill == "Thieving":
        per_stage = sum(recipe["Base" + tier + "LootChance"] * table(recipe[tier + "DropTable"])
                        for tier in ("Common", "Rare"))
        return per_stage * max(1, recipe["Stages"]) + table(recipe["CompletionDropTable"])
    raise ValueError(source)


def main(filename):
    data = json.loads(Path(filename).read_text(encoding="utf-8-sig"))
    objects = {key: {v["Id"]: v for v in rows if "Id" in v}
               for key, rows in data["Objects"].items() if isinstance(rows, list)}
    checked = conditional = errors = 0
    with Path(__file__).with_name("2026-12-19-sources.csv").open() as f:
        for row in csv.DictReader(f):
            item, source = row["item_id"], row["source_id"]
            actual = verify(objects, item, source)
            expected = row["catalog_expected_units_per_action"]
            if actual is None and expected == "":
                conditional += 1
            elif actual is not None and expected and math.isclose(actual, float(expected), rel_tol=1e-10):
                checked += 1
            else:
                print(item, source, expected, actual)
                errors += 1
    print(checked, "numeric matches,", conditional, "conditional,", errors, "discrepancies")
    return bool(errors)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
