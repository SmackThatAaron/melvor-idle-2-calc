# Live item and acquisition coverage

The installed package defines **1,811 item IDs**. The current catalog retains **1,792** and strips **19** at Tier 1. Every retained item has a positive or conditional non-bank acquisition route. The reports use the extracted game catalog and an empty profile.

- [Item report](2026-12-19-live-items.csv) records the raw item name, sell value, completion flag, availability and source counts for every ID.
- [Source report](2026-12-19-live-sources.csv) records **3,682** live item/source pairs and **7** verified zero-yield pairs that the index now excludes. There are **3,593** positive base yields, five of which also have a conditional Mining proc, and **89** conditional-only routes.
- The raw Mining configuration yields 84 real recipe/item pairs for Stone, Rune Essence and Pure Essence. The source report preserves a positive base yield when a Mining recipe can also award the same item through a proc. A conditional-only route leaves its numeric fields blank and identifies the modifier that enables it.

Run from the repository root with Python 3.10+, Cargo and Rust installed.

```sh
python docs/audit/refresh_live_catalog_audit.py /path/to/extracted/MelvorBase.json
python docs/audit/check_live_catalog_controls.py /path/to/extracted/MelvorBase.json
```

Use `--output /path/to/report-directory` to keep generated reports separate. The script builds the current catalog library offline, uses a temporary listing helper, and checks coverage before writing either CSV. It rejects missing, extra or duplicate IDs and source pairs, unexpected zero-yield routes, and numeric yield mismatches.

## Independent coverage

[Raw enumeration](raw_acquisition.py) reads the installed definitions and registration lists without using the historical CSVs or the Rust live set. It checks duplicate raw object IDs, resolves producer and output references, and checks raw Item fields for unclassified outputs after excluding inputs, requirements, goals and modifier contexts. It also checks the separate item fields for Mining, Fishing and upgrades. For this build, the union of items with positive or conditional output exactly matches the live IDs. Its complement matches all 19 stripped IDs. Bank stock is checked separately for every live item.

The 26 families count each skill and source kind separately. Enumeration includes all configured gathering and production recipes, Firemaking events, Hunting species, Astrology item events, both reward modes, Farming crops and mill products, Ranching, Agility completion, timed and path rewards, enemy and dungeon drops, openables, upgrades, shop purchases and quest rewards. Repeated payouts merge by item and source. Requirement-gated species and events keep separate source IDs.

- Eight Artisan recipes, 38 purchases, 20 quests and four Agility paths are outside their registration lists or course paths. The audit checks these exclusion counts. Six registered flower recipes grant growing bonuses and carry a zero Normal Log placeholder. They have no harvest product.
- Five Fishing locations have a 100% fish chance and cannot give Junk at base rates. Ship Sail Repair and Ship Keel Repair list zero Normal Logs. These seven candidate pairs remain visible in the report and must be absent from the index.
- [Negative controls](check_live_catalog_controls.py) validate the original dump, delete one route per family, insert each unavailable pair, duplicate a route, substitute live and stripped IDs, change or erase a numeric yield and assign a number to a conditional-only route. The controls write only to a temporary directory.
- The legacy command `python docs/audit/verify_source_yields.py /path/to/extracted/MelvorBase.json` still checks the historical source table only. It reports 3,600 numeric matches and 13 conditional entries. The live audit reuses the quantity formulas and handles conditional Mining pools separately.

The default-profile columns track catalog requirements only. The source audit measures base yields per the indexed action, reward, purchase or open. Actual setup success, modified yield, input stock and elapsed time are covered by separate simulator checks.
