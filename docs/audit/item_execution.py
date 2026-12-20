"""Join the live catalog audit with synthetic execution diagnostics.

Run python docs/audit/item_execution.py DIAGNOSTICS_ROOT, where the root
contains the three catalog sweep directories and both funded seed directories.
The CSV is regenerated beside this script after validation. Funded counts are
counts of pairs confirmed in both seeds. Sweep results describe one synthetic
trial per level and item. Gate types are aggregated across the item's sources.
"""
import argparse
import csv
import json
from collections import Counter, defaultdict
from pathlib import Path

AUDIT = Path(__file__).resolve().parent
LEVELS = (1, 50, 99)
SEEDS = (42, 123456789)
FUNDED_RESULTS = {"delivered", "finite_grant"}
EXECUTABLE = {"positive", "positive_with_conditional", "conditional"}
OUTCOMES = {
    "completed", "unavailable", "input_shortfall", "shortfall_with_cycle_flag",
    "died_before_completion", "no_executable_route", "no_action", "other_shortfall",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def index(rows, label):
    result = {}
    for key, row in rows:
        require(key not in result, f"{label}: duplicate {key}")
        result[key] = row
    return result


def exact_keys(actual, expected, label):
    missing = expected - actual.keys()
    extra = actual.keys() - expected
    require(
        not missing and not extra,
        f"{label}: {len(missing)} missing, {len(extra)} extra"
        f" (examples: {sorted(missing)[:3]}, {sorted(extra)[:3]})",
    )


def catalog_rows(kind):
    with (AUDIT / f"2026-12-19-live-{kind}.csv").open(encoding="utf-8", newline="") as stream:
        yield from csv.DictReader(stream)


def diagnostics(path):
    with path.open(encoding="utf-8") as stream:
        for line_number, line in enumerate(stream, 1):
            try:
                yield json.loads(line)
            except json.JSONDecodeError as exc:
                raise ValueError(f"{path.name}:{line_number}: {exc.msg}") from exc


def load_funded(root, expected):
    by_seed = {}
    for seed in SEEDS:
        label = f"funded seed {seed}"
        files = sorted((root / str(seed)).glob("mi2-funded-*/sources.jsonl"))
        require(len(files) == 1, f"{label}: expected one diagnostics file, found {len(files)}")
        rows = []
        for number, row in enumerate(diagnostics(files[0]), 1):
            require(
                isinstance(row, list) and len(row) == 4
                and all(isinstance(field, str) for field in row),
                f"{label}: invalid array on line {number}",
            )
            item, source, outcome, reason = row
            require(outcome in FUNDED_RESULTS and reason == "",
                    f"{label}: unsuccessful pin {item} / {source}: {outcome} {reason}")
            rows.append(((item, source), outcome))
        by_seed[seed] = index(rows, label)
        exact_keys(by_seed[seed], expected, label)

    first, second = (by_seed[seed] for seed in SEEDS)
    counts = defaultdict(Counter)
    for (item, source), outcome in first.items():
        require(second[item, source] == outcome, f"Funded seeds disagree: {item} / {source}")
        counts[item][outcome] += 1
    return counts


def load_sweeps(root, live, executable):
    by_level = {}
    files = sorted(root.glob("mi2-catalog-sweep-*/items.jsonl"))
    require(len(files) == len(LEVELS), f"Expected three sweep files, found {len(files)}")
    source_counts = Counter(item for item, _ in executable)
    for file in files:
        rows = list(diagnostics(file))
        require(rows, f"{file.parent.name}: empty sweep")
        for row in rows:
            require(isinstance(row, dict), f"{file.parent.name}: expected a sweep object")
            require("error" not in row,
                    f"{file.parent.name}: execution error for {row.get('item')}: {row.get('error')}")
        level = rows[0]["level"]
        require(level in LEVELS and level not in by_level,
                f"{file.parent.name}: unexpected or duplicate sweep level {level}")
        label = f"level {level}"
        for row in rows:
            item = row["item"]
            case = f"{label}: {item}"
            require(row["level"] == level, f"{case}: mismatched level")
            replays = row["alternative_replays"]
            exact_keys(replays, set(row["successful_alternatives"]), f"{case} replays")
            for alternate, replay in replays.items():
                require((item, alternate) in executable and alternate != row["source"],
                        f"{case}: wrong alternative {alternate}")
                require(replay["trials"] == 128 and 0 <= replay["completed"] < 128
                        and 0 < replay["death_probability"] <= 1,
                        f"{case}: investigate successful alternative {alternate}, {replay}")
            require(row["locked_production"] is None, f"{case}: locked production")
            require(row["bank_draw_item"] is None, f"{case}: empty-bank draw")
            require(row["indexed_nonbank_sources"] == source_counts[item],
                    f"{case}: indexed source count differs from catalog")
            source = row["source"]
            require(source == "bank_stock" or (item, source) in executable,
                    f"{case}: selected unknown or unavailable source {source}")
            outcome = row["outcome"]
            require(outcome in OUTCOMES, f"{case}: unexpected outcome {outcome}")
            completed = outcome == "completed"
            require(row["completed"] is completed and row["trials"] == 1
                    and row["completed_trials"] == int(completed),
                    f"{case}: inconsistent completion")
            if completed:
                require(source != "bank_stock" and row["output"] >= 1
                        and row["first_short_input"] is None and row["death_probability"] == 0,
                        f"{case}: invalid completed delivery")
        by_level[level] = index(((row["item"], row) for row in rows), label)
        exact_keys(by_level[level], live, label)
    return by_level


def blocking_reason(row):
    outcome = row["outcome"]
    if outcome == "completed":
        return ""
    reasons = []
    if outcome == "unavailable":
        gates = ", ".join(row["unmet_requirements"])
        if gates:
            reasons.append(f"unmet source gates ({gates})")
    if row["death_probability"] > 0:
        reasons.append("trial died")
    for source, replay in row["alternative_replays"].items():
        short = replay["first_short_input"]
        reasons.append(
            f"{source} passed 2/2, completed {replay['completed']}/{replay['trials']} "
            f"on replay ({replay['death_probability']:.1%} deaths)"
            + (f", short {short}" if short else "")
        )
    if row["cycle"]:
        reasons.append("cycle flagged")
    short = row["first_short_input"]
    if short is not None:
        reasons.append(
            f"short {short['item']} ({short['supply']:.6g}/{short['demand']:.6g}"
            f" via {short['source']})"
        )
    passive_warnings = [
        warning
        for warning in row["warnings"]
        if " has no usable passive slot." in warning
    ]
    reasons.extend(dict.fromkeys(passive_warnings))
    if "Lethal Auto-Eat one-shot risk detected in chain." in row["warnings"]:
        reasons.append("lethal Auto-Eat risk")
    for warning in row["warnings"]:
        if " has a 0% chance to produce " in warning:
            reasons.append(warning.split(" with this setup.", 1)[0] + " with this setup")
    return " | ".join(reasons) or "no specific blocker reported"


def run(root):
    items = index(((row["item_id"], row) for row in catalog_rows("items")), "catalog items")
    sources = index(
        (((row["item_id"], row["source_id"]), row["availability"])
         for row in catalog_rows("sources")),
        "catalog sources",
    )
    item_counts = Counter(row["availability"] for row in items.values())
    require(item_counts == {"live": 1792, "tier1_stripped": 19},
            f"Unexpected catalog item counts: {dict(item_counts)}")
    live = {item for item, row in items.items() if row["availability"] == "live"}
    require(set(sources.values()) <= EXECUTABLE | {"unavailable_zero_yield"},
            "Unexpected catalog source availability")
    require(all(item in live for item, _ in sources), "Catalog source references a non-live item")
    executable = {pair for pair, availability in sources.items() if availability in EXECUTABLE}
    zero_yield = Counter(item for item, _ in sources.keys() - executable)
    require(len(executable) == 3682 and zero_yield.total() == 7, "Unexpected catalog pair counts")
    require({item for item, _ in executable} == live, "Executable sources do not cover live items")

    funded = load_funded(root, executable)
    sweeps = load_sweeps(root, live, executable)
    header = [
        "item_id", "name", "availability", "funded_repeatable_sources",
        "funded_finite_sources", "unavailable_zero_yield_sources",
    ]
    for level in LEVELS:
        header.extend(f"level_{level}_{field}" for field in ("outcome", "source", "blocker"))
    lines = []
    for item, row in sorted(items.items()):
        line = [
            item, row["name"], row["availability"], funded[item]["delivered"],
            funded[item]["finite_grant"], zero_yield[item],
        ]
        for level in LEVELS:
            if item in live:
                sweep = sweeps[level][item]
                line.extend((sweep["outcome"], sweep["source"], blocking_reason(sweep)))
            else:
                line.extend(("excluded", "", "tier1_stripped"))
        lines.append(line)

    output = AUDIT / "2026-12-20-item-execution.csv"
    with output.open("w", encoding="utf-8", newline="") as stream:
        writer = csv.writer(stream, lineterminator="\n")
        writer.writerow(header)
        writer.writerows(lines)

    totals = sum(funded.values(), Counter())
    print(f"{len(items)} items ({len(live)} live, {item_counts['tier1_stripped']} excluded)")
    print(f"Both funded seeds: {totals['delivered']} delivered, {totals['finite_grant']} finite grants"
          f" ({zero_yield.total()} zero-yield pairs excluded)")
    for level in LEVELS:
        outcomes = Counter(row["outcome"] for row in sweeps[level].values())
        print(f"Level {level}: " + ", ".join(f"{k}={v}" for k, v in sorted(outcomes.items())))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="root containing sweep runs and funded seed directories")
    args = parser.parse_args()
    try:
        run(args.root)
    except (OSError, KeyError, TypeError, ValueError) as exc:
        parser.exit(1, f"Audit failed: {exc}\n")


if __name__ == "__main__":
    main()
