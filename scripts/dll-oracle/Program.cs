using System.Globalization;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.Loader;
using System.Text.Json;

// Headless ground-truth formula oracle loading GamesByMalcs.Melvor2.dll read-only.
// Usage: DOTNET_ROLL_FORWARD=Major dotnet run --project scripts/dll-oracle -- <dll-dir>
// Emits JSON ground-truth vectors on stdout for crates/mi2-sim/tests/dll_oracle.rs.

if (args.Length < 1)
{
    Console.Error.WriteLine("Usage: MelvorOracle <melvor-data-dir>");
    return 2;
}

var dllDir = args[0];
var dllPath = Path.Combine(dllDir, "GamesByMalcs.Melvor2.dll");
if (!File.Exists(dllPath))
{
    Console.Error.WriteLine($"DLL not found: {dllPath}");
    return 2;
}

var alc = new AssemblyLoadContext("MelvorOracle", isCollectible: false);
alc.Resolving += (ctx, name) =>
{
    if (string.IsNullOrEmpty(name.Name))
    {
        return null;
    }
    var candidate = Path.Combine(dllDir, name.Name + ".dll");
    return File.Exists(candidate) ? ctx.LoadFromAssemblyPath(candidate) : null;
};

var asm = alc.LoadFromAssemblyPath(dllPath);
Type[] types;
try { types = asm.GetTypes(); }
catch (ReflectionTypeLoadException ex) { types = ex.Types.Where(t => t != null).Cast<Type>().ToArray(); }

MethodInfo Require(string typeName, string methodName, Type[] paramTypes)
{
    var t = types.FirstOrDefault(x => x.FullName == typeName)
        ?? throw new InvalidOperationException($"Type not found: {typeName}");
    var m = t.GetMethod(
        methodName,
        BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.Static | BindingFlags.DeclaredOnly,
        null,
        paramTypes,
        null
    );
    return m ?? throw new InvalidOperationException($"Method not found: {typeName}.{methodName}");
}

const string CharStats = "GamesByMalcs.Melvor2.Components.Characters.CharacterStats";
const string ResStats = "GamesByMalcs.Melvor2.Entities.Combat.TargetCharacterStats+ResistanceStats";
const string FoodStats = "GamesByMalcs.Melvor2.Components.CombatFood.CombatFoodStats";
const string ThievingStats = "GamesByMalcs.Melvor2.Entities.Thieving.ThievingActionStats";
const string CookingStats = "GamesByMalcs.Melvor2.Entities.Cooking.CookingActionStats";
const string ExpStats = "GamesByMalcs.Melvor2.Components.Experience.ExperienceStats";
const string SlayerStats = "GamesByMalcs.Melvor2.Components.SlayerTasks.SlayerTasksStats";
const string PrayerExpStats = "GamesByMalcs.Melvor2.Components.Prayers.PrayerExperienceStats";
const string FishingStats = "GamesByMalcs.Melvor2.Entities.Fishing.FishingActionStats";
const string HuntingStats = "GamesByMalcs.Melvor2.Entities.Hunting.HuntingActionStats";
const string FarmingStats = "GamesByMalcs.Melvor2.Entities.Farming.FarmingActionStats";
const string HerbloreStats = "GamesByMalcs.Melvor2.Entities.Herblore.HerbloreActionStats";
const string CombatActionStats = "GamesByMalcs.Melvor2.Entities.Combat.CombatActionStats";

var mMaxHit = Require(CharStats, "ModifyMaxHit", [typeof(int), typeof(double), typeof(double), typeof(double)]);
var mMinHit = Require(CharStats, "ComputeMinHit", [typeof(int), typeof(double), typeof(double)]);
var mMaxHp = Require(CharStats, "ModifyMaxHitpoints", [typeof(int), typeof(double), typeof(double)]);
var mAtkInt = Require(CharStats, "ModifyAttackInterval", [typeof(int), typeof(double), typeof(double)]);
var mAcc = Require(CharStats, "ModifyAccuracyRating", [typeof(int), typeof(double), typeof(int)]);
var mDark = Require(CharStats, "ComputeDarknessPenalty", [typeof(int), typeof(double), typeof(double), typeof(double)]);
var mCritC = Require(CharStats, "ComputeCriticalHitChance", [typeof(double)]);
var mCritM = Require(CharStats, "ComputeCriticalHitMultiplier", [typeof(double)]);
var mAutoEat = Require(FoodStats, "ComputeAutoEatHealing", [typeof(int), typeof(double)]);
var mResist = Require(ResStats, "ComputeResistance", [typeof(int), typeof(int), typeof(double), typeof(double), typeof(double)]);
var mSpawn = Require(CombatActionStats, "ModifySpawnInterval", [typeof(int), typeof(double), typeof(double)]);
var mEva = Require(CharStats + "+EvasionRatingStats", "ModifyEvasionRating", [typeof(int), typeof(double), typeof(double), typeof(int)]);
var mStealth = Require(ThievingStats, "GetStealth", [typeof(int), typeof(double), typeof(double)]);
var mThievSucc = Require(ThievingStats, "GetSuccessChance", [typeof(double), typeof(double)]);
var mCookProf = Require(CookingStats, "GetProficiency", [typeof(int), typeof(double)]);
var mCookSucc = Require(CookingStats, "GetSuccessChance", [typeof(double), typeof(double)]);
var mFishInt = Require(FishingStats, "ModifyInterval", [typeof(double), typeof(double), typeof(double)]);
var mHuntInt = Require(HuntingStats, "ModifyInterval", [typeof(double), typeof(double), typeof(double)]);
var mHuntSteps = Require(HuntingStats, "ModifyTrackingSteps", [typeof(double), typeof(double)]);
var mBaseXp = Require(ExpStats, "ModifyBaseXP", [typeof(double), typeof(double), typeof(double)]);
var mSlayerXp = Require(SlayerStats, "ComputeBaseExperience", [typeof(int)]);
var mPrayerXp = Require(PrayerExpStats, "ComputeBaseExperience", [typeof(int), typeof(long)]);
var mFarmRegrow = Require(FarmingStats, "GetRegrows", [typeof(int), typeof(double)]);
var mPower = Require(CharStats + "+PowerRatingStats", "ModifyPowerRating", [typeof(int), typeof(double), typeof(double)]);
var mProt = Require(CharStats + "+ProtectionRatingStats", "ModifyPowerRating", [typeof(int), typeof(double), typeof(double)]);
var mModLevel = Require(CharStats + "+CombatLevelStats", "ComputeModifiedLevel", [typeof(int), typeof(double)]);
var mFarmQtyAdj = Require(FarmingStats, "GetProductQuantityAdjustment", [typeof(double), typeof(double), typeof(double), typeof(double)]);
var mHerbInt = Require(HerbloreStats, "GetInterval", [typeof(double), typeof(double), typeof(double), typeof(double)]);

Type RequireType(string fullName) =>
    types.FirstOrDefault(x => x.FullName == fullName)
        ?? throw new InvalidOperationException($"Type not found: {fullName}");

var tSlayerMaster = RequireType("GamesByMalcs.Melvor2.Components.SlayerTasks.SlayerMaster");
var mSlayerReward = Require(SlayerStats, "ComputeRewardCurrency", [tSlayerMaster, typeof(int), typeof(double), typeof(double)]);
var mSlayerMinLen = Require(SlayerStats, "ComputeMinTaskLength", [tSlayerMaster, typeof(double)]);
var mSlayerMaxLen = Require(SlayerStats, "ComputeMaxTaskLength", [tSlayerMaster, typeof(int), typeof(double)]);

void SetAutoProp(object obj, string propName, object value)
{
    var t = obj.GetType();
    var prop = t.GetProperty(propName, BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.Instance);
    var setter = prop?.GetSetMethod(true);
    if (setter != null)
    {
        setter.Invoke(obj, [value]);
        return;
    }
    var field = t.GetField($"<{propName}>k__BackingField", BindingFlags.NonPublic | BindingFlags.Instance)
        ?? throw new InvalidOperationException($"Cannot set {t.FullName}.{propName}");
    field.SetValue(obj, value);
}

object MakeSlayerMaster(int baseTaskLength)
{
    var master = RuntimeHelpers.GetUninitializedObject(tSlayerMaster);
    SetAutoProp(master, "BaseTaskLength", baseTaskLength);
    return master;
}

object MakeXpTable(string fullName, bool useDefaultProp)
{
    var t = RequireType(fullName);
    if (useDefaultProp)
    {
        var prop = t.GetProperty("Default", BindingFlags.Public | BindingFlags.Static)
            ?? throw new InvalidOperationException($"No Default property on {fullName}");
        return prop.GetValue(null)!;
    }
    return Activator.CreateInstance(t)!;
}

var rng = new Random(0x4D49_3200);
double R(double lo, double hi) => lo + rng.NextDouble() * (hi - lo);
int RI(int lo, int hi) => rng.Next(lo, hi + 1);

const int N = 100;
var payload = new Dictionary<string, object>();

T[] Sample<T>(Func<int, T> gen) => Enumerable.Range(0, N).Select(gen).ToArray();

payload["modify_max_hit"] = Sample(i =>
{
    int b = i == 0 ? 1 : RI(1, 500);
    double f = i == 0 ? -10 : Math.Round(R(-20, 100), 2);
    double p = i == 0 ? -1.5 : Math.Round(R(-0.8, 2.0), 3);
    double t = new[] { -0.25, -0.1, 0.0, 0.1, 0.25, 0.5 }[RI(0, 5)];
    return new { base_val = b, flat = f, pct = p, tri = t, expected = (int)mMaxHit.Invoke(null, [b, f, p, t])! };
});

payload["compute_min_hit"] = Sample(i =>
{
    int mh = i == 0 ? 1 : RI(1, 500);
    double f = i == 0 ? 999 : Math.Round(R(-10, 80), 2);
    double r = i == 0 ? 1.5 : Math.Round(R(-0.2, 1.2), 3);
    return new { max_hit = mh, flat = f, ratio = r, expected = (int)mMinHit.Invoke(null, [mh, f, r])! };
});

payload["modify_max_hitpoints"] = Sample(i =>
{
    int b = i == 0 ? 10 : RI(10, 1500);
    double f = i == 0 ? -500 : Math.Round(R(-200, 500), 2);
    double p = i == 0 ? -1.2 : Math.Round(R(-0.8, 2.0), 3);
    return new { base_val = b, flat = f, pct = p, expected = (int)mMaxHp.Invoke(null, [b, f, p])! };
});

payload["modify_attack_interval"] = Sample(i =>
{
    int b = i == 0 ? 100 : RI(400, 6000);
    double f = i == 0 ? -9999 : Math.Round(R(-1000, 1000), 1);
    double p = i == 0 ? -0.95 : Math.Round(R(-0.9, 1.0), 3);
    return new { base_val = b, flat = f, pct = p, expected = (double)mAtkInt.Invoke(null, [b, f, p])! };
});

payload["modify_accuracy_rating"] = Sample(i =>
{
    int b = RI(1, 200_000);
    double p = Math.Round(R(-0.9, 2.0), 3);
    int d = i == 0 ? 25 : i == 1 ? -5 : RI(0, 22);
    return new { base_val = b, pct = p, darkness = d, expected = (int)mAcc.Invoke(null, [b, p, d])! };
});

payload["modify_evasion_rating"] = Sample(i =>
{
    int b = RI(1, 200_000);
    double f = Math.Round(R(-500, 5000), 1);
    double p = Math.Round(R(-0.9, 2.0), 3);
    int d = i == 0 ? 25 : i == 1 ? -5 : RI(0, 22);
    return new { base_val = b, flat = f, pct = p, darkness = d, expected = (int)mEva.Invoke(null, [b, f, p, d])! };
});

payload["compute_darkness_penalty"] = Sample(i =>
{
    int a = i == 0 ? 0 : RI(0, 60);
    double f = Math.Round(R(-20, 40), 2);
    double p = Math.Round(R(-0.8, 1.5), 3);
    double l = Math.Round(R(0, 50), 2);
    return new { area = a, flat = f, pct = p, light = l, expected = (int)mDark.Invoke(null, [a, f, p, l])! };
});

payload["compute_crit_chance"] = Sample(i =>
{
    double f = i == 0 ? -0.5 : i == 1 ? 1.5 : Math.Round(R(-0.2, 1.2), 4);
    return new { flat = f, expected = (double)mCritC.Invoke(null, [f])! };
});

payload["compute_crit_multiplier"] = Sample(i =>
{
    double f = i == 0 ? -2.0 : Math.Round(R(-1.0, 3.0), 4);
    return new { flat = f, expected = (double)mCritM.Invoke(null, [f])! };
});

payload["compute_auto_eat_healing"] = Sample(i =>
{
    int h = i == 0 ? 1 : RI(1, 500);
    double e = i == 0 ? 0.0 : Math.Round(R(0.0, 2.0), 3);
    return new { healing = h, efficiency = e, expected = (int)mAutoEat.Invoke(null, [h, e])! };
});

payload["compute_resistance"] = Sample(i =>
{
    int atk = i == 0 ? 1 : RI(0, 5000);
    int def = i == 0 ? 0 : RI(0, 5000);
    if (atk + def == 0) atk = 1;
    double f = Math.Round(R(-0.5, 0.9), 3);
    double p = Math.Round(R(-0.5, 1.0), 3);
    double tri = new[] { -0.25, -0.15, 0.0, 0.15, 0.25, 0.5 }[RI(0, 5)];
    return new { atk, def, flat = f, pct = p, tri, expected = (double)mResist.Invoke(null, [atk, def, f, p, tri])! };
});
var zeroRes = (double)mResist.Invoke(null, [0, 0, 0.0, 0.0, 0.0])!;
if (!double.IsFinite(zeroRes))
{
    Console.Error.WriteLine($"NOTE: ComputeResistance(0, 0, 0, 0, 0) in DLL returned {zeroRes} (non-finite; mi2-sim clamps denom>=1 -> 0.0).");
}

payload["modify_spawn_interval"] = Sample(i =>
{
    int b = RI(500, 10_000);
    double p = Math.Round(R(-0.95, 1.0), 3);
    double f = Math.Round(R(-3000, 2000), 1);
    return new { base_val = b, pct = p, flat = f, expected = (int)mSpawn.Invoke(null, [b, p, f])! };
});

payload["thieving_stealth"] = Sample(i =>
{
    int lvl = RI(1, 99);
    double f = Math.Round(R(-20, 200), 2);
    double p = Math.Round(R(-0.5, 1.5), 3);
    return new { level = lvl, flat = f, pct = p, expected = (double)mStealth.Invoke(null, [lvl, f, p])! };
});

payload["thieving_success"] = Sample(i =>
{
    double perc = Math.Round(R(0, 500), 2);
    double st = Math.Round(R(0, 500), 2);
    return new { perception = perc, stealth = st, expected = (double)mThievSucc.Invoke(null, [perc, st])! };
});

payload["cooking_proficiency"] = Sample(i =>
{
    int lvl = RI(1, 99);
    double f = Math.Round(R(-20, 100), 2);
    return new { level = lvl, flat = f, expected = (double)mCookProf.Invoke(null, [lvl, f])! };
});

payload["cooking_success"] = Sample(i =>
{
    double prof = Math.Round(R(0, 200), 2);
    double diff = Math.Round(R(0, 200), 2);
    return new { proficiency = prof, difficulty = diff, expected = (double)mCookSucc.Invoke(null, [prof, diff])! };
});

payload["fishing_interval"] = Sample(i =>
{
    double b = RI(1000, 15_000);
    double f = Math.Round(R(-3000, 2000), 1);
    double p = Math.Round(R(-0.95, 1.0), 3);
    return new { base_val = b, flat = f, pct = p, expected = (double)mFishInt.Invoke(null, [b, f, p])! };
});

payload["hunting_interval"] = Sample(i =>
{
    double b = RI(1000, 15_000);
    double f = Math.Round(R(-3000, 2000), 1);
    double p = Math.Round(R(-0.95, 1.0), 3);
    return new { base_val = b, flat = f, pct = p, expected = (double)mHuntInt.Invoke(null, [b, f, p])! };
});

payload["hunting_tracking_steps"] = Sample(i =>
{
    double b = RI(1, 10);
    double f = Math.Round(R(-10, 5), 2);
    return new { base_val = b, flat = f, expected = (int)mHuntSteps.Invoke(null, [b, f])! };
});

payload["modify_base_xp"] = Sample(i =>
{
    double b = Math.Round(R(1, 1000), 2);
    double f = Math.Round(R(-50, 200), 2);
    double p = Math.Round(R(-0.9, 3.0), 3);
    return new { base_val = b, flat = f, pct = p, expected = (double)mBaseXp.Invoke(null, [b, f, p])! };
});

payload["slayer_base_xp"] = Sample(i =>
{
    int hp = RI(1, 20_000);
    return new { hp, expected = (double)mSlayerXp.Invoke(null, [hp])! };
});

payload["prayer_base_xp"] = Sample(i =>
{
    int dmg = RI(0, 5000);
    long cost = RI(0, 50);
    return new { dmg, cost, expected = (double)mPrayerXp.Invoke(null, [dmg, cost])! };
});

payload["farming_regrows"] = Sample(i =>
{
    int b = RI(0, 5);
    double f = Math.Round(R(-3, 5), 2);
    return new { base_val = b, flat = f, expected = (int)mFarmRegrow.Invoke(null, [b, f])! };
});

payload["modify_power_rating"] = Sample(i =>
{
    int b = i == 0 ? 0 : RI(0, 5000);
    double f = i == 0 ? -500 : Math.Round(R(-200, 1000), 2);
    double p = i == 0 ? -1.5 : Math.Round(R(-0.8, 2.0), 3);
    return new { base_val = b, flat = f, pct = p, expected = (int)mPower.Invoke(null, [b, f, p])! };
});

payload["modify_protection_rating"] = Sample(i =>
{
    int b = i == 0 ? 0 : RI(0, 5000);
    double f = i == 0 ? -500 : Math.Round(R(-200, 1000), 2);
    double p = i == 0 ? -1.5 : Math.Round(R(-0.8, 2.0), 3);
    return new { base_val = b, flat = f, pct = p, expected = (int)mProt.Invoke(null, [b, f, p])! };
});

payload["compute_modified_level"] = Sample(i =>
{
    int b = RI(1, 120);
    double f = i == 0 ? -50.5 : Math.Round(R(-20, 40), 2);
    return new { base_val = b, flat = f, expected = (int)mModLevel.Invoke(null, [b, f])! };
});

payload["farming_qty_adjustment"] = Sample(i =>
{
    double dv = Math.Round(R(0, 50), 2);
    double dp = Math.Round(R(0, 60), 2);
    double pv = Math.Round(R(0, 50), 2);
    double pp = Math.Round(R(0, 60), 2);
    return new { disease_value = dv, disease_prot = dp, pest_value = pv, pest_prot = pp, expected = (double)mFarmQtyAdj.Invoke(null, [dv, dp, pv, pp])! };
});

payload["herblore_total_interval"] = Sample(i =>
{
    double pr = Math.Round(R(250, 5000), 1);
    double h = Math.Round(R(250, 5000), 1);
    double s = Math.Round(R(250, 5000), 1);
    double bt = Math.Round(R(100, 2000), 1);
    return new { prep = pr, heat = h, stir = s, bottle = bt, expected = (double)mHerbInt.Invoke(null, [pr, h, s, bt])! };
});

object BuildXpSuite(string fullName, bool useDefaultProp, int maxLevel, double maxRandomXp)
{
    var table = MakeXpTable(fullName, useDefaultProp);
    var mXpForLvl = table.GetType().GetMethod("GetXpForLevel", [typeof(int)])!;
    var mLvlFromXp = table.GetType().GetMethod("GetLevelFromXp", [typeof(double)])!;
    var thresholds = Enumerable.Range(1, maxLevel)
        .Select(lvl => new { level = lvl, expected = (double)mXpForLvl.Invoke(table, [lvl])! })
        .ToArray();
    var xpProbes = new List<double> { -5.0, 0.0, 1.0 };
    foreach (var t in thresholds.Where(x => x.level <= maxLevel))
    {
        if (t.expected > 1.0) xpProbes.Add(t.expected - 1.0);
        xpProbes.Add(t.expected);
        xpProbes.Add(t.expected + 1.0);
    }
    while (xpProbes.Count < 100)
    {
        xpProbes.Add(Math.Round(R(0, maxRandomXp), 2));
    }
    var levels = xpProbes.Take(100)
        .Select(xp => new { xp, expected = (int)mLvlFromXp.Invoke(table, [xp])! })
        .ToArray();
    return new { thresholds, levels };
}

payload["standard_xp_table"] = BuildXpSuite(
    "GamesByMalcs.Melvor2.Components.Experience.StandardExperienceTable", true, 120, 15_000_000.0);
payload["agility_technique_xp_table"] = BuildXpSuite(
    "GamesByMalcs.Melvor2.Components.Experience.AgilityTechniqueExperienceTable", false, 99, 25_000_000.0);
payload["hunting_journal_xp_table"] = BuildXpSuite(
    "GamesByMalcs.Melvor2.Entities.Hunting.HuntingAnimalExperienceTable", false, 30, 100_000.0);

var dummyMaster = MakeSlayerMaster(20);
payload["slayer_reward_currency"] = Sample(i =>
{
    int hp = i == 0 ? 1 : RI(1, 20_000);
    double pct = i == 0 ? -0.95 : Math.Round(R(-0.5, 2.0), 3);
    double flat = i == 0 ? -500 : Math.Round(R(-50, 500), 2);
    var cq = mSlayerReward.Invoke(null, [dummyMaster, hp, pct, flat])!;
    var qty = (long)cq.GetType().GetProperty("Quantity")!.GetValue(cq)!;
    return new { hp, pct, flat, expected = qty };
});

payload["slayer_min_task_length"] = Sample(i =>
{
    int baseLen = RI(1, 60);
    double pct = i == 0 ? -0.99 : Math.Round(R(-0.8, 1.5), 3);
    var master = MakeSlayerMaster(baseLen);
    return new { base_len = baseLen, pct, expected = (int)mSlayerMinLen.Invoke(null, [master, pct])! };
});

payload["slayer_max_task_length"] = Sample(i =>
{
    int baseLen = RI(1, 60);
    int lvl = RI(1, 120);
    double pct = i == 0 ? -0.99 : Math.Round(R(-0.8, 1.5), 3);
    var master = MakeSlayerMaster(baseLen);
    return new { base_len = baseLen, slayer_level = lvl, pct, expected = (int)mSlayerMaxLen.Invoke(null, [master, lvl, pct])! };
});

foreach (var kv in payload)
{
    try { _ = JsonSerializer.Serialize(kv.Value); }
    catch (Exception ex)
    {
        Console.Error.WriteLine($"Non-JSON value in suite '{kv.Key}': {ex.Message}");
        return 3;
    }
}
Console.WriteLine(JsonSerializer.Serialize(payload));
return 0;
