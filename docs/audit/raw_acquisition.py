"""Enumerate item producers from raw MelvorBase definitions and registration lists."""


def checked(condition, message):
    if not condition:
        raise ValueError(message)


def raw_objects(data):
    objects = {}
    for group, rows in data["Objects"].items():
        entries = {}
        for row in rows:
            key = row["Id"]
            checked(key and ":" not in key and key not in entries, f"Invalid or duplicate {group} ID {key}")
            entries[key] = row
        objects[group] = entries
    return objects


def raw_pairs(objects, config, namespace):
    prefix = namespace + ":"
    pairs = set()
    inspected = set()
    registered = set()

    def resolve(group, ref):
        checked(ref.startswith(prefix), f"Unexpected {group} reference {ref}")
        key = ref[len(prefix):]
        registered.add((group, key))
        return objects[group][key]

    def entries(skill, field, group):
        seen = set()
        for ref in config[prefix + skill][field]:
            key = ref["Id"]
            checked(key not in seen, f"Duplicate {skill}.{field} reference {key}")
            seen.add(key)
            yield resolve(group, key)

    def add(source, item):
        resolve("Item", item)
        pairs.add((item, source))

    def products(source, rows):
        for row in rows:
            inspected.add(id(row))
            add(source, row["Item"])

    for entity, settings in config.items():
        for field, refs in settings.items():
            if refs and (field.endswith("Items") or field == "RewardModes"):
                allowed = {
                    prefix + "Mining": {"BarItems", "StoneItems", "EssenceItems"},
                    prefix + "Smithing": {"RewardModes"},
                    prefix + "Beastcrafting": {"RewardModes"},
                }
                checked(field in allowed.get(entity, set()), f"Unclassified pool {entity}.{field}")

    events = list(entries("Firemaking", "Events", "FiremakingEvent"))
    artisans = {"Smithing", "Fletching", "Crafting", "Runecrafting", "Beastcrafting"}
    for entity, settings in config.items():
        if "Recipes" not in settings:
            continue
        skill = entity.removeprefix(prefix)
        group = "ArtisanRecipe" if skill in artisans else skill + "Recipe"
        for row in entries(skill, "Recipes", group):
            key = f"{entity}:{prefix}{row['Id']}"
            source = "gather:" + key
            if skill == "Mining":
                products(source, [row["Product"], *row["RandomProductsPerHit"]])
                for field in ("BarItem", "StoneItem", "EssenceItem"):
                    if row[field] is not None:
                        add(source, row[field])
                    for ref in settings.get(field + "s", []):
                        add(source, ref["Id"])
            elif skill == "Fishing":
                add(source, row["JunkItem"])
                products(source, row["RandomProducts"] + row["SpecialProducts"])
            elif skill == "Woodcutting":
                products(source, [row["Product"], *row["RandomProductsPerCut"], *row["RandomProductsPerHit"]])
            elif skill == "Thieving":
                for tier in ("Common", "Rare", "Completion"):
                    products(source, row[tier + "DropTable"])
            elif skill == "Farming":
                product = row["Product"]
                if row["Category"] == prefix + "Flowers" and product["Quantity"] == 0:
                    checked(product["Item"] == prefix + "NormalLog" and row["BonusesWhenGrown"],
                            f"Unexpected flower placeholder {key}")
                    inspected.add(id(product))
                else:
                    products("passive:" + key, [product])
            else:
                source = "recipe:" + key
                products(source, row["Products"])
                if skill == "Firemaking":
                    for event in events:
                        if event["Category"] and event["Category"] != row["Category"]:
                            continue
                        suffix = f":event:{prefix}{event['Id']}" if event["Requirements"] else ""
                        products(source + suffix, [event["Reward"]])

    for row in entries("Farming", "GrainMillRecipes", "GrainMillRecipe"):
        products(f"recipe:{prefix}Farming:GrainMill:{prefix}{row['Id']}", [row["Product"]])
    for row in entries("Ranching", "Animals", "RanchingAnimal"):
        products(f"passive:{prefix}Ranching:{prefix}{row['Id']}", row["Products"])
    for row in entries("Hunting", "Animals", "HuntingAnimal"):
        source = f"gather:{prefix}Hunting:{prefix}{row['Id']}"
        products(source, row["Products"] + row["SurveyingProducts"])
        for ref in row["RareSpecies"]:
            variant = resolve("HuntingAnimalSpecies", ref["Species"])
            suffix = ":" + ref["Species"] if variant["Requirements"] else ""
            products(source + suffix, variant["ExtraProducts"])
    for event in entries("Astrology", "GlobalEvents", "AstrologyItemEvent"):
        products(f"gather:{prefix}Astrology:{prefix}{event['Id']}", [event])
    for skill, group, field in (
        ("Smithing", "SacrificialAnvilRewardMode", "Collectables"),
        ("Beastcrafting", "AstralOfferingsRewardMode", "Rewards"),
    ):
        for row in entries(skill, "RewardModes", group):
            products(f"reward_mode:{prefix}{skill}:{prefix}{row['Id']}", row[field])
    for course in entries("Agility", "Courses", "AgilityCourse"):
        source = f"agility:{prefix}{course['Id']}"
        if course["CompletionRewards"]:
            products(source, course["CompletionRewards"]["Items"])
        for reward in course["TimedCompletionRewards"] or []:
            products(source + ":timed", reward["Items"])
        for path in course["Paths"]:
            products(source + ":" + path, resolve("AgilityCoursePath", path)["RandomObstacleProducts"])
    for row in entries("Shop", "Purchases", "ShopPurchase"):
        products(f"shop:{prefix}{row['Id']}", row["Provides"]["Items"])
    for row in entries("Quests", "Quests", "Quest"):
        products(f"quest:{prefix}{row['Id']}", row["Rewards"]["Items"])
    for group, field in (("Enemy", "Drops"), ("Dungeon", "Rewards")):
        for key, row in objects[group].items():
            source = f"{group.lower()}:{prefix}{key}"
            products(source, row[field]["FixedItems"])
            for table in row[field]["ItemTables"]:
                products(source, table["Table"])
    for key, row in objects["ItemUpgrade"].items():
        add("upgrade:" + prefix + key, row["UpgradedItem"])
    for key, row in objects["Item"].items():
        box = row["Capabilities"].get(prefix + "Openable")
        if box:
            products("openable:" + prefix + key, box["AlwaysDrops"] + box["DropTable"])

    # Check all raw Item fields, including those outside the known producer groups.
    # Only skip documented non-output paths and counted, unregistered definitions.
    inactive = {"ArtisanRecipe": 8, "ShopPurchase": 38, "Quest": 20, "AgilityCoursePath": 4}
    for group, count in inactive.items():
        unused = [key for key in objects[group] if (group, key) not in registered]
        checked(len(unused) == count, f"Unexpected inactive {group}: {unused}")

    def inspect(value, path, active):
        if isinstance(value, list):
            for child in value:
                inspect(child, path, active)
        elif isinstance(value, dict):
            if "Item" in value and id(value) not in inspected:
                checked(not active, f"Unclassified item reference at {path}: {value['Item']}")
                resolve("Item", value["Item"])
            for field, child in value.items():
                if field in {"Ingredients", "Costs", "AutomationCosts", "EntryCost", "RuneCosts",
                             "Eats", "Treats", "LocalContext", "FromContext", "ConsumesOn",
                             "Goal", "Goals", "ConditionGoal", "TriggerGoal"} or field.endswith("Requirements"):
                    continue
                inspect(child, path + "." + field, active)

    special_fields = {
        "MiningRecipe": {"BarItem", "StoneItem", "EssenceItem"},
        "FishingRecipe": {"JunkItem"},
        "ItemUpgrade": {"UpgradedItem", "RootItems"},
        "GrainMill": {"StorageItems"},
        "EquipmentSetBonus": {"Items"},
    }
    for group, rows in objects.items():
        for key, row in rows.items():
            for field in row:
                if field != "Item" and field.endswith(("Item", "Items")):
                    checked(field in special_fields.get(group, set()), f"Unclassified {group}.{field}")
            inspect(row, group + "." + key, group not in inactive or (group, key) in registered)
    return pairs
