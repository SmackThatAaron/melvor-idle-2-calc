"""Rebuild live item and acquisition-pair reports from an extracted MelvorBase.json."""

import argparse
from collections import Counter
import csv
import json
import math
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from raw_acquisition import checked, raw_objects, raw_pairs
from verify_source_yields import verify

AUDIT = Path(__file__).resolve().parent
REPO = AUDIT.parents[1]
LIVE_ITEMS = "2026-12-19-live-items.csv"
LIVE_SOURCES = "2026-12-19-live-sources.csv"


def build_live_dump(filename):
    output = subprocess.check_output(
        ["cargo", "build", "--offline", "-p", "mi2-data", "--message-format=json"],
        cwd=REPO,
        text=True,
    )
    artifacts = [
        Path(name)
        for line in output.splitlines()
        if (message := json.loads(line)).get("reason") == "compiler-artifact"
        and message["target"]["name"] == "mi2_data"
        for name in message["filenames"]
        if name.endswith(".rlib")
    ]
    checked(len(artifacts) == 1, f"Expected one mi2-data artifact, found {artifacts}")
    library = artifacts[0]
    with TemporaryDirectory(prefix="mi2-live-catalog-") as temp:
        binary = Path(temp) / "dump_live_catalog"
        subprocess.run(
            [
                "rustc", "--edition=2024", str(AUDIT / "dump_live_catalog.rs"),
                "--extern", f"mi2_data={library}",
                "-L", f"dependency={library.parent / 'deps'}",
                "-o", str(binary),
            ],
            cwd=REPO,
            check=True,
        )
        return subprocess.check_output([binary, filename], text=True)


def read_live_dump(output):
    counts = ()
    live = set()
    stripped = set()
    pairs = {}
    for line in output.splitlines():
        kind, *fields = line.split("\t")
        if kind == "counts":
            counts = tuple(map(int, fields))
        elif kind in ("live", "stripped"):
            target = live if kind == "live" else stripped
            item, = fields
            checked(item not in target, f"Duplicate {kind} item: {item}")
            target.add(item)
        elif kind == "source":
            item, source, quantity, unlocked = fields
            pair = item, source
            checked(pair not in pairs, f"Duplicate acquisition pair: {pair}")
            checked(unlocked in ("true", "false"), f"Unexpected unlock status: {line}")
            pairs[pair] = float(quantity) if quantity else None, unlocked
        else:
            raise ValueError(f"Unknown row in live dump: {line}")
    checked(counts == (len(live | stripped), len(live)), f"Item count mismatch: {counts}")
    checked(not (live & stripped), f"Live and stripped overlap: {live & stripped}")
    return live, stripped, pairs


def mining_info(objects, mining_config, item, source):
    rock_id = source.split(":")[-1]
    rock = objects["MiningRecipe"][rock_id]
    conditions = []
    for field, stat in (
        ("BarItem", "BarItemChance"),
        ("StoneItem", "StoneItemChance"),
        ("EssenceItem", "EssenceItemChance"),
    ):
        global_items = {row["Id"] for row in mining_config.get(field + "s", [])}
        if rock[field] == item or item in global_items:
            conditions.append(stat)
    p = rock["BaseProductChance"]
    hits = (1 - (1 - p) ** math.ceil(0.9999 / p)) / p if p > 0 else 1
    base = rock["Product"]["Quantity"] if rock["Product"]["Item"] == item else 0
    base += hits * sum(
        row["Quantity"] * row["Chance"]
        for row in rock["RandomProductsPerHit"]
        if row["Item"] == item
    )
    return base if base or not conditions else None, conditions


def verify_pair(objects, config, namespace, item, source):
    short = source.replace(f"{namespace}:", "")
    if short.startswith("gather:Mining:"):
        return mining_info(objects, config[f"{namespace}:Mining"], item, source)
    return verify(objects, item, short), []


def expected_coverage(objects, config, namespace):
    return {
        pair: verify_pair(objects, config, namespace, *pair)
        for pair in raw_pairs(objects, config, namespace)
    }


def write_csv(path, fields, rows):
    with path.open("w", newline="", encoding="utf-8") as file:
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(fields)
        writer.writerows(rows)


def refresh(filename, output):
    data = json.loads(filename.read_text(encoding="utf-8-sig"))
    namespace = data["Namespace"]
    objects = raw_objects(data)
    item_rows = {f"{namespace}:{key}": row for key, row in objects["Item"].items()}
    verified = expected_coverage(objects, data["EntityConfig"], namespace)
    validate_and_write(item_rows, verified, build_live_dump(filename), output)


def validate_and_write(item_rows, verified, dump, output):
    live, stripped, indexed = read_live_dump(dump)
    expected_live = {item for (item, _), (base, conditions) in verified.items() if base or conditions}
    checked(live == expected_live, f"Live item set mismatch: {sorted(live ^ expected_live)}")
    checked(live | stripped == item_rows.keys(), f"Item coverage mismatch: {sorted((live | stripped) ^ item_rows.keys())}")
    checked((len(item_rows), len(live), len(stripped)) == (1811, 1792, 19), "Unexpected installed-build item counts")
    checked(
        {item for item, source in indexed if source == "bank_stock"} == live,
        "Bank stock pseudo-routes must cover exactly the live items",
    )
    for (item, source), values in indexed.items():
        if source == "bank_stock":
            checked(values == (1.0, "true"), f"Unexpected bank pseudo-route for {item}: {values}")
    indexed = {pair: values for pair, values in indexed.items() if pair[1] != "bank_stock"}
    unavailable = {pair for pair, (base, conditions) in verified.items() if base == 0 and not conditions}
    checked(len(unavailable) == 7, f"Unexpected zero-yield pairs: {sorted(unavailable)}")
    positive = verified.keys() - unavailable
    checked(indexed.keys() == positive, f"Source coverage mismatch: missing {sorted(positive - indexed.keys())}; extra {sorted(indexed.keys() - positive)}")

    source_rows = []
    per_item = Counter()
    statuses = Counter()
    for pair, (base, conditions) in sorted(verified.items()):
        item, source = pair
        quantity, unlocked = indexed.get(pair, (None, ""))
        if pair in unavailable:
            status = "unavailable_zero_yield"
        else:
            matching = (quantity is None and base is None) or (
                quantity is not None and base is not None
                and math.isclose(quantity, base, rel_tol=1e-10, abs_tol=1e-14)
            )
            checked(matching, f"Yield mismatch for {pair}: catalog={quantity}, game={base}")
            if base is None:
                checked(bool(conditions), f"Missing conditional explanation: {pair}")
                status = "conditional"
            else:
                checked(
                    quantity > 0 and base > 0,
                    f"Indexed numeric yield must be positive: {pair}: catalog={quantity}, game={base}",
                )
                status = "positive_with_conditional" if conditions else "positive"
        statuses[status] += 1
        per_item[item, status] += 1
        per_item[item, "default_unlocked"] += unlocked == "true"
        source_rows.append((item, source, status, quantity, base, "|".join(conditions), unlocked))

    normalized_items = []
    for item, row in sorted(item_rows.items()):
        is_live = item in live
        unconditional = per_item[item, "positive"] + per_item[item, "positive_with_conditional"]
        conditional = per_item[item, "conditional"]
        unavailable_count = per_item[item, "unavailable_zero_yield"]
        checked(is_live == (unconditional + conditional > 0), f"Live/source status mismatch: {item}")
        normalized_items.append((
            item, row["DisplayName"]["Singular"], "live" if is_live else "tier1_stripped",
            row["SellsFor"]["Currency"], row["SellsFor"]["Quantity"],
            row["IgnoreCompletion"], unconditional, conditional, unavailable_count,
            per_item[item, "default_unlocked"],
        ))

    output.mkdir(parents=True, exist_ok=True)
    write_csv(output / LIVE_ITEMS, (
        "item_id", "name", "availability", "sell_currency_id", "sell_quantity",
        "ignore_completion", "positive_sources", "conditional_only_sources",
        "unavailable_sources", "default_profile_requirement_eligible_sources",
    ), normalized_items)
    write_csv(output / LIVE_SOURCES, (
        "item_id", "source_id", "availability", "catalog_expected_units_per_action",
        "game_base_units_per_action", "conditional_modifiers", "default_profile_requirements_met",
    ), source_rows)
    print(f"{len(item_rows)} items, {len(live)} live, {len(stripped)} stripped")
    print(", ".join(f"{count} {name}" for name, count in sorted(statuses.items())))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("catalog", type=Path, help="extracted MelvorBase.json")
    parser.add_argument("--output", type=Path, default=AUDIT)
    args = parser.parse_args()
    refresh(args.catalog.resolve(), args.output.resolve())


if __name__ == "__main__":
    main()
