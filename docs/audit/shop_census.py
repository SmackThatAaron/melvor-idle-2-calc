"""Print the base shop census to stdout. Pass an extracted MelvorBase.json."""
import csv
import json
import sys
from collections import defaultdict

with open(sys.argv[1], encoding="utf-8") as source:
    package = json.load(source)
objects = package["Objects"]
config = package["EntityConfig"]["MelvorBase:Shop"]


def index(rows):
    return {row["Id"].removeprefix("MelvorBase:"): row for row in rows}


def compact(value):
    return json.dumps(value, separators=(",", ":")).replace("MelvorBase:", "")


def conditions(value):
    if isinstance(value, dict):
        if value.get("Type") == "MelvorBase:ShopPurchase":
            yield value["Data"]
        for child in value.values():
            yield from conditions(child)
    elif isinstance(value, list):
        for child in value:
            yield from conditions(child)


purchases = index(config["Purchases"])
categories = index(objects["ShopCategory"])
subcategories = index(objects["ShopSubcategory"])
uses = defaultdict(list)
linked = {}
for kind, records in objects.items():
    for record in records:
        if kind == "ThievingDistraction" and record.get("LinkedShopPurchase"):
            linked[record["LinkedShopPurchase"]] = record["Id"]
        for field, value in record.items():
            for condition in conditions(value):
                uses[condition["ShopPurchase"]].append(
                    f'{kind}.{record["Id"]}.{field} x{condition["Amount"]}'
                )

writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow("id name status kind category subcategory limit bulk costs provides requirements display category_requirements category_display distraction raw_consumers".split())
for row in objects["ShopPurchase"]:
    key = row["Id"]
    sub = row["Subcategory"].split(":")[-1]
    cat = subcategories[sub]["Category"].split(":")[-1]
    status = "detached"
    if key in purchases:
        assert sub in index(config["Subcategories"]) and cat in index(config["Categories"])
        levels = [c["Data"]["Level"] for c in row["Requirements"] + row["DisplayRequirements"]
                  if c["Type"] == "MelvorBase:Level"]
        status = "disabled" if key == "UnlockBonfire" or max(levels, default=0) > 99 else "live"
    provides = row["Provides"]
    bundle = provides.get("Bonuses")
    kind = "items" if provides["Items"] else "counter"
    if bundle is not None:
        kind = "modifiers" if any(bundle.values()) else "empty_bundle"
    full_id = "MelvorBase:" + key
    writer.writerow([key, row["DisplayName"], status, kind, cat, sub, row["DefaultBuyLimit"],
                     row["AllowBulkPurchase"], compact(row["Costs"]), compact(provides),
                     compact(row["Requirements"]), compact(row["DisplayRequirements"]),
                     compact(categories[cat]["Requirements"]), compact(categories[cat]["DisplayRequirements"]),
                     linked.get(full_id, ""), " | ".join(uses[full_id])])
