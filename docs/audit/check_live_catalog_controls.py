"""Run negative controls against a real, in-memory catalog dump without changing reports."""

import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

from raw_acquisition import checked, raw_objects
from refresh_live_catalog_audit import build_live_dump, expected_coverage, validate_and_write


def main(filename):
    data = json.loads(filename.read_text(encoding="utf-8-sig"))
    namespace = data["Namespace"]
    objects = raw_objects(data)
    items = {f"{namespace}:{key}": row for key, row in objects["Item"].items()}
    expected = expected_coverage(objects, data["EntityConfig"], namespace)
    dump = build_live_dump(filename)
    families = {}
    numeric = conditional = None
    for line in dump.splitlines():
        if not line.startswith("source\t"):
            continue
        _, item, source, quantity, _ = line.split("\t")
        if source == "bank_stock":
            continue
        parts = source.split(":")
        family = parts[0]
        if family in {"recipe", "passive", "reward_mode", "gather"}:
            family += ":" + parts[2]
        families.setdefault(family, line)
        if quantity:
            numeric = line
        else:
            conditional = line

    with TemporaryDirectory() as temp:
        def reject(modified, reason):
            try:
                validate_and_write(items, expected, modified, Path(temp))
            except ValueError as error:
                if reason not in str(error):
                    raise
            else:
                raise AssertionError(f"Expected rejection: {reason}")

        validate_and_write(items, expected, dump, Path(temp))
        checked(len(families) == 26, f"Unexpected producer families: {sorted(families)}")
        for line in families.values():
            reject(dump.replace(line + "\n", "", 1), "Source coverage mismatch: missing [('")
        reject(dump + numeric + "\n", "Duplicate acquisition pair")
        for (item, source), (base, conditions) in expected.items():
            if base == 0 and not conditions:
                reject(dump + f"source\t{item}\t{source}\t1\ttrue\n", "extra [('")
        for line, value in ((numeric, ""), (numeric, str(float(numeric.split("\t")[3]) + 1)), (conditional, "1")):
            fields = line.split("\t")
            fields[3] = value
            reject(dump.replace(line, "\t".join(fields), 1), "Yield mismatch")
        for kind in ("live", "stripped"):
            line = next(row for row in dump.splitlines() if row.startswith(kind + "\t"))
            reject(dump.replace(line, kind + "\tunknown", 1), "mismatch")
    print(f"Passed omissions across {len(families)} families, duplicates, spurious routes, quantities and IDs")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
