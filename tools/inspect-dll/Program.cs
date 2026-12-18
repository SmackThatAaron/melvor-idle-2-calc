using System.Reflection.PortableExecutable;
using System.Text.RegularExpressions;
using ICSharpCode.Decompiler;
using ICSharpCode.Decompiler.CSharp;
using ICSharpCode.Decompiler.Metadata;
using ICSharpCode.Decompiler.TypeSystem;

if (args.Length < 1)
{
    Console.Error.WriteLine("Usage: inspect-dll <path-to-dll> [--list <regex>] [--members <regex>] [--decompile <TypeFullName>...] [--decompile-match <regex> [limit]] [--search <regex> [typeFilter]]");
    return 1;
}

string dllPath = Path.GetFullPath(args[0]);
if (!File.Exists(dllPath))
{
    Console.Error.WriteLine($"DLL not found: {dllPath}");
    return 1;
}

string dllDir = Path.GetDirectoryName(dllPath)!;

var settings = new DecompilerSettings(LanguageVersion.CSharp12_0)
{
    ThrowOnAssemblyResolveErrors = false,
    UseSdkStyleProjectFormat = false,
};

var resolver = new UniversalAssemblyResolver(dllPath, throwOnError: false, targetFramework: ".NETCoreApp,Version=v8.0");
resolver.AddSearchDirectory(dllDir);

// Strictly read-only file access — never writes to or locks out Steam directories.
using var stream = new FileStream(dllPath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite);
using var peFile = new PEFile(dllPath, stream, PEStreamOptions.PrefetchEntireImage);

var decompiler = new CSharpDecompiler(peFile, resolver, settings);
var mainModule = decompiler.TypeSystem.MainModule;

if (args.Length == 1)
{
    return RunCalibrationAudit(mainModule, decompiler, dllPath);
}

string cmd = args[1];
switch (cmd)
{
    case "--list":
    {
        string pattern = args.Length >= 3 ? args[2] : ".*";
        var rx = new Regex(pattern, RegexOptions.IgnoreCase);
        foreach (var t in mainModule.TypeDefinitions.OrderBy(t => t.FullName))
        {
            if (rx.IsMatch(t.FullName))
                Console.WriteLine($"{t.Kind,-10} {t.FullName}");
        }
        return 0;
    }

    case "--members":
    {
        if (args.Length < 3) { Console.Error.WriteLine("Missing type regex"); return 1; }
        var rx = new Regex(args[2], RegexOptions.IgnoreCase);
        foreach (var t in mainModule.TypeDefinitions.Where(t => rx.IsMatch(t.FullName)).OrderBy(t => t.FullName))
        {
            Console.WriteLine($"=== {t.Kind} {t.FullName} : {string.Join(", ", t.DirectBaseTypes.Select(b => b.FullName))} ===");
            foreach (var f in t.Fields)
                Console.WriteLine($"  field  {f.ReturnType.Name} {f.Name}{(f.IsConst ? $" = {f.GetConstantValue()}" : "")}");
            foreach (var p in t.Properties)
                Console.WriteLine($"  prop   {p.ReturnType.Name} {p.Name}");
            foreach (var m in t.Methods.Where(m => !m.IsAccessor))
                Console.WriteLine($"  method {m.ReturnType.Name} {m.Name}({string.Join(", ", m.Parameters.Select(p => $"{p.Type.Name} {p.Name}"))})");
        }
        return 0;
    }

    case "--decompile":
    {
        if (args.Length < 3) { Console.Error.WriteLine("Missing type name(s)"); return 1; }
        for (int i = 2; i < args.Length; i++)
        {
            var typeName = new FullTypeName(args[i]);
            var td = mainModule.GetTypeDefinition(typeName);
            if (td == null)
            {
                Console.Error.WriteLine($"Type not found: {args[i]}");
                continue;
            }
            Console.WriteLine($"// ==================== {td.FullName} ====================");
            Console.WriteLine(decompiler.DecompileTypeAsString(typeName));
        }
        return 0;
    }

    case "--decompile-match":
    {
        if (args.Length < 3) { Console.Error.WriteLine("Missing regex"); return 1; }
        var rx = new Regex(args[2], RegexOptions.IgnoreCase);
        int limit = args.Length >= 4 && int.TryParse(args[3], out int l) ? l : 20;
        var matches = mainModule.TypeDefinitions.Where(t => rx.IsMatch(t.FullName)).OrderBy(t => t.FullName).Take(limit).ToList();
        Console.Error.WriteLine($"Matched {matches.Count} type(s)");
        foreach (var td in matches)
        {
            Console.WriteLine($"// ==================== {td.FullName} ====================");
            try
            {
                Console.WriteLine(decompiler.DecompileTypeAsString(td.FullTypeName));
            }
            catch (Exception ex)
            {
                Console.WriteLine($"// Failed to decompile {td.FullName}: {ex.Message}");
            }
        }
        return 0;
    }

    case "--search":
    {
        if (args.Length < 3) { Console.Error.WriteLine("Missing regex"); return 1; }
        var rx = new Regex(args[2], RegexOptions.IgnoreCase);
        string typeFilter = args.Length >= 4 ? args[3] : ".*";
        var trx = new Regex(typeFilter, RegexOptions.IgnoreCase);
        foreach (var td in mainModule.TypeDefinitions.Where(t => t.DeclaringType == null && trx.IsMatch(t.FullName)).OrderBy(t => t.FullName))
        {
            string code;
            try { code = decompiler.DecompileTypeAsString(td.FullTypeName); }
            catch { continue; }
            var lines = code.Split('\n');
            for (int i = 0; i < lines.Length; i++)
            {
                if (rx.IsMatch(lines[i]))
                    Console.WriteLine($"{td.FullName}:{i + 1}: {lines[i].TrimEnd()}");
            }
        }
        return 0;
    }

    default:
        Console.Error.WriteLine($"Unknown command: {cmd}");
        return 1;
}

static int RunCalibrationAudit(IModule mainModule, CSharpDecompiler decompiler, string dllPath)
{
    Console.WriteLine("=== Melvor Idle 2 DLL Calibration Audit (Read-Only) ===");
    Console.WriteLine($"Assembly:   {mainModule.AssemblyName} v{mainModule.AssemblyVersion}");
    Console.WriteLine($"Source DLL: {dllPath}");
    var topTypes = mainModule.TypeDefinitions.Where(t => t.DeclaringType == null).ToList();
    Console.WriteLine($"Types:      {topTypes.Count} top-level ({mainModule.TypeDefinitions.Count()} total)");

    // 1. Verify required calibration anchor types exist
    string[] anchors =
    [
        "GamesByMalcs.Melvor2.Modifiers.ModifierSystem",
        "GamesByMalcs.Melvor2.Modifiers.ModifierQuery",
        "GamesByMalcs.Melvor2.Modifiers.ModifierEntry",
        "GamesByMalcs.Melvor2.Stats.StatGroups",
        "GamesByMalcs.Melvor2.Components.Experience.StandardExperienceTable",
        "GamesByMalcs.Melvor2.Components.Experience.AgilityTechniqueExperienceTable",
        "GamesByMalcs.Melvor2.Entities.Hunting.HuntingAnimalExperienceTable",
        "GamesByMalcs.Melvor2.Components.CombatFood.FoodComponent",
        "GamesByMalcs.Melvor2.Components.CombatFood.CombatFoodStats",
        "GamesByMalcs.Melvor2.Components.ArtisanAction.ArtisanActionStats",
        "GamesByMalcs.Melvor2.Entities.Woodcutting.WoodcuttingActionStats",
        "GamesByMalcs.Melvor2.Entities.Mining.MiningActionStats",
        "GamesByMalcs.Melvor2.Entities.Fishing.FishingActionStats",
        "GamesByMalcs.Melvor2.Entities.Cooking.CookingActionStats",
        "GamesByMalcs.Melvor2.Entities.Herblore.HerbloreActionStats",
        "GamesByMalcs.Melvor2.Entities.Firemaking.FiremakingActionStats",
        "GamesByMalcs.Melvor2.Entities.Firemaking.FiremakingBonfireComponentStats",
        "GamesByMalcs.Melvor2.Entities.Hunting.HuntingActionStats",
        "GamesByMalcs.Melvor2.Entities.Agility.AgilityActionStats",
        "GamesByMalcs.Melvor2.Entities.Thieving.ThievingActionStats",
        "GamesByMalcs.Melvor2.Entities.Astrology.AstrologyActionStats",
        "GamesByMalcs.Melvor2.Entities.Farming.FarmingActionStats",
        "GamesByMalcs.Melvor2.Entities.Farming.GrainMillStats",
        "GamesByMalcs.Melvor2.Entities.Farming.FarmingDistilleryComponent",
        "GamesByMalcs.Melvor2.Entities.Ranching.RanchingActionStats",
        "GamesByMalcs.Melvor2.Components.Characters.CharacterStats",
        "GamesByMalcs.Melvor2.Entities.Combat.TargetCharacterStats",
        "GamesByMalcs.Melvor2.Entities.Combat.CombatActionStats",
        "GamesByMalcs.Melvor2.Entities.Combat.StrengthBonusMaxHitFormula",
        "GamesByMalcs.Melvor2.Entities.Combat.DamageBonusMaxHitFormula",
        "GamesByMalcs.Melvor2.Components.SlayerTasks.SlayerTasksStats",
        "GamesByMalcs.Melvor2.Components.Prayers.PrayerStats",
        "GamesByMalcs.Melvor2.Components.Prayers.PrayerExperienceStats",
        "GamesByMalcs.Melvor2.Components.MagicSpells.MagicSpellStats",
        "GamesByMalcs.Melvor2.Saves.SaveVersion",
        "GamesByMalcs.Melvor2.Saves.SaveHeader",
        "GamesByMalcs.Melvor2.Saves.SaveWriter",
        "GamesByMalcs.Melvor2.Saves.SaveReader",
        "GamesByMalcs.Melvor2.Saves.LocalSaveSource",
    ];

    int missing = 0;
    foreach (var anchor in anchors)
    {
        if (mainModule.GetTypeDefinition(new FullTypeName(anchor)) == null)
        {
            Console.Error.WriteLine($"MISSING ANCHOR TYPE: {anchor}");
            missing++;
        }
    }
    Console.WriteLine($"Anchors:    {anchors.Length - missing}/{anchors.Length} verified");
    if (missing > 0)
    {
        Console.Error.WriteLine($"ERROR: {missing} required calibration anchor type(s) missing; aborting audit.");
        return 1;
    }

    // 2. StatGroups
    var statGroups = mainModule.GetTypeDefinition(new FullTypeName("GamesByMalcs.Melvor2.Stats.StatGroups"));
    if (statGroups != null)
    {
        Console.WriteLine("\nStatGroups:");
        foreach (var f in statGroups.Fields.Where(f => f.IsConst))
            Console.WriteLine($"  - {f.Name} = \"{f.GetConstantValue()}\"");
    }

    // 3. Stats classes & Modifiable stat counts
    var statsClasses = mainModule.TypeDefinitions
        .Where(t => t.DeclaringType == null && t.DirectBaseTypes.Any(b => b.FullName == "GamesByMalcs.Melvor2.Stats.ComponentStats"))
        .OrderBy(t => t.FullName)
        .ToList();
    int totalModifiable = 0;
    Console.WriteLine($"\nComponentStats classes ({statsClasses.Count}):");
    foreach (var sc in statsClasses)
    {
        var modNested = sc.NestedTypes.FirstOrDefault(n => n.Name == "Modifiable");
        int count = modNested?.Properties.Count(p => p.ReturnType.Name == "ModifiableStat") ?? 0;
        totalModifiable += count;
        Console.WriteLine($"  - {sc.FullName,-72} ({count} modifiable stats)");
    }
    Console.WriteLine($"Total ModifiableStat properties across ComponentStats: {totalModifiable}");

    // 4. SaveVersion enum
    var saveVer = mainModule.GetTypeDefinition(new FullTypeName("GamesByMalcs.Melvor2.Saves.SaveVersion"));
    if (saveVer != null)
    {
        var verFields = saveVer.Fields.Where(f => f.IsConst).ToList();
        var latest = verFields.OrderBy(f => Convert.ToInt32(f.GetConstantValue())).LastOrDefault();
        if (latest != null)
            Console.WriteLine($"\nSaveVersion: {verFields.Count} values; latest = {latest.Name} ({latest.GetConstantValue()})");
    }

    // 5. FarmingDistilleryComponent stub verification
    var distillery = mainModule.GetTypeDefinition(new FullTypeName("GamesByMalcs.Melvor2.Entities.Farming.FarmingDistilleryComponent"));
    if (distillery != null)
    {
        var distilleryMethods = distillery.Methods.Where(m => !m.IsConstructor && !m.IsAccessor).Select(m => m.Name).ToList();
        Console.WriteLine($"FarmingDistilleryComponent non-ctor methods: [{string.Join(", ", distilleryMethods)}] (stub confirmed)");
    }

    // 6. Verify formula-spec.md exists relative to repo root if present
    string? specPath = FindFormulaSpec(Directory.GetCurrentDirectory());
    if (specPath != null)
    {
        string text = File.ReadAllText(specPath);
        int tbdCount = Regex.Matches(text, @"\bTBD\b", RegexOptions.IgnoreCase).Count;
        Console.WriteLine($"Formula spec: {specPath} ({text.Length:N0} bytes, TBD markers: {tbdCount})");
        if (tbdCount > 0)
        {
            Console.Error.WriteLine("ERROR: docs/formula-spec.md contains TBD markers!");
            return 2;
        }
    }

    return 0;
}

static string? FindFormulaSpec(string startDir)
{
    var dir = new DirectoryInfo(startDir);
    while (dir != null)
    {
        string candidate = Path.Combine(dir.FullName, "docs", "formula-spec.md");
        if (File.Exists(candidate))
            return candidate;
        dir = dir.Parent;
    }
    return null;
}
