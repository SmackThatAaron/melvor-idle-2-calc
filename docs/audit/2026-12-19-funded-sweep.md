# Funded acquisition sweep at level 99

The installed catalog passed all 3,682 non-bank pins across 1,792 items on the default chain seed, 42 and 123456789. Each run delivered 3,630 repeatable results and 52 finite grants. All 89 conditional-only pins were included. The earlier level-99 fixture had 88 deaths on the default seed and left 27 items without a successful source.

Each pin requests one unit with the target removed from stock and loadouts. Other inputs and currencies are stocked, progression is frozen and access is previewed. The fixture uses the highest-healing food (Whale), shop Auto-Eat tiers and Vale Major 4. Together the upgrades raise the threshold to 40% of 990 HP. At 35%, Palace Vault's 353 maximum damage killed the player on both alternate seeds.

Combat uses Silver Diamond jewellery, Griffin Cloak, Blood Heart Gloves and Defiance with a style prayer in the two ordinary combat slots. Food, arrows and prayer points deplete. The default Dawnsteel sword and armour retain a lit Dragonrune lantern for darkness. Blood Sanctum uses a Dragonrune greatsword and armour. Both use Piety. Ranged vulnerabilities, Blood Summoner, Kelsarin Warmage, Drowned Overmind and Talm use Rigour, Kelsarin Bow, Dragon Bone Arrows and Drowned armour. Magic vulnerability uses Augury, Fire Fury Wand, upgraded Fire Wizard armour and Fire Torrent.

Run `cargo test --offline --release -p mi2-sim --test catalog_funded -- --ignored --nocapture` with the game installed. Set `MI2_FUNDED_SEED` for another seed and `MI2_FUNDED_DIAGNOSTICS=1` for per-pin JSONL. Each run samples one trial per stage. Successful delivery does not establish AFK safety, realistic supply budgets, progression feasibility or ETA accuracy.
