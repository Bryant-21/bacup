using CUE4Parse.FileProvider;
using CUE4Parse.MappingsProvider;
using CUE4Parse.UE4.Assets;
using CUE4Parse.UE4.Assets.Exports;
using CUE4Parse.UE4.Assets.Objects;
using CUE4Parse.UE4.Assets.Objects.Properties;
using CUE4Parse.UE4.Assets.Readers;
using CUE4Parse.UE4.Objects.UObject;
using CUE4Parse.UE4.Readers;
using CUE4Parse.UE4.Versions;

internal static class MappingSelfTests
{
    internal static void Run()
    {
        static void Check(bool condition, string message) { if (!condition) throw new Exception(message); }
        var mappings = Fixture();
        var body = mappings.Types["BodyInstance"];
        Check(SourceMappings.Apply(mappings, "another-game", SourceMappings.OblivionReleaseHash) == null
            && SourceMappings.Apply(mappings, "oblivionremastered", "new-mapping") == null && body.PropertyCount == 39,
            "Mapping compatibility must be specific to the game and exact source mapping");
        using (var oldBodyData = new FAssetArchive(new FByteArchive("UncorrectedBodyInstance", [1, 0, 0, 0, 0, 63], new VersionContainer(EGame.GAME_UE5_3)), new FixturePackage(mappings)))
        {
            try { Read(oldBodyData, body, 21); throw new Exception("Obsolete name mapping accepted native boolean/float payload"); }
            catch (CUE4Parse.UE4.Exceptions.ParserException) { }
        }
        foreach (var type in new[] { "BodyInstance", "LocalMapComponent", "VPairedCharacter", "StaticMeshComponent" })
        {
            var unexpected = Fixture();
            unexpected.Types[type].PropertyCount++;
            try { SourceMappings.Apply(unexpected, "oblivionremastered", SourceMappings.OblivionReleaseHash); throw new Exception("Unexpected mapping layout accepted: " + type); }
            catch (InvalidDataException) { }
            Check(unexpected.Types["BodyInstance"].Properties[21].Name == "CollisionProfileName"
                && !unexpected.Types.ContainsKey("EmissiveLightComponent"), "Layout rejection must precede all mutations");
        }
        Check(SourceMappings.Apply(mappings, "oblivionremastered", SourceMappings.OblivionReleaseHash) == "oblivion-release-mappings-v2",
            "Mapping correction provenance");
        Check(body.PropertyCount == 42 && body.Properties[24].Name == "CollisionProfileName"
            && body.Properties[27].Name == "CollisionResponses" && body.Properties[23].MappingType.Type == "FloatProperty"
            && body.TryGetValue(42, out var inherited) && inherited.Name == "bSimulatePhysics", "Corrected BodyInstance inheritance");
        var localMap = mappings.Types["LocalMapComponent"];
        Check(localMap.PropertyCount == 5 && localMap.Properties[2].MappingType.Type == "ObjectProperty"
            && localMap.Properties[3].Name == "OriginalMaterials" && localMap.Properties[4].Name == "OwnerStaticMeshes"
            && localMap.TryGetValue(5, out inherited) && inherited.Name == "UCSSerializationIndex", "Corrected LocalMapComponent inheritance");
        var character = mappings.Types["VPairedCharacter"];
        Check(character.PropertyCount == 25 && character.Properties[23].Name == "InitialEquipmentMap"
            && character.Properties[24].Name == "RefreshMergedMeshTimerHandle"
            && character.TryGetValue(25, out inherited) && inherited.Name == "PawnMarker", "Obsolete native character field removed without shifting parent data");
        var emissive = mappings.Types["EmissiveLightComponent"];
        Check(emissive.SuperType == "StaticMeshComponent" && emissive.PropertyCount == 4
            && emissive.TryGetValue(4, out inherited) && inherited.Name == "ForcedLodModel", "Native emissive component superclass");

        var owner = new FixturePackage(mappings);
        using var bodyData = new FAssetArchive(new FByteArchive("BodyInstance", [1, 0, 0, 0, 0, 63], new VersionContainer(EGame.GAME_UE5_3)), owner);
        Check((bool)Read(bodyData, body, 21) && !(bool)Read(bodyData, body, 22) && (float)Read(bodyData, body, 23) == 0.5f
            && bodyData.Position == 6, "BodyInstance typed fields consume two bytes and one float");
        using var localData = new FAssetArchive(new FByteArchive("LocalMapComponent", [0, 0, 0, 0, 17, 0, 0, 0], new VersionContainer(EGame.GAME_UE5_3)), owner);
        Check(((FPackageIndex)Read(localData, localMap, 2)).IsNull && (int)Read(localData, localMap, 5) == 17
            && localData.Position == 8, "Local-map object index and inherited integer retain byte alignment");
        using var lightData = new FAssetArchive(new FByteArchive("EmissiveLightComponent", [1, 0, 0, 250, 68, 0, 0, 122, 68, 1, 3, 0, 0, 0], new VersionContainer(EGame.GAME_UE5_3)), owner);
        Check(((FName)Read(lightData, emissive, 0)).Text == "EEmissiveLightType::Sphere"
            && (float)Read(lightData, emissive, 1) == 2000 && (float)Read(lightData, emissive, 2) == 1000
            && (bool)Read(lightData, emissive, 3) && (int)Read(lightData, emissive, 4) == 3 && lightData.Position == 14,
            "Native emissive enum, floats, boolean and inherited value consume the complete payload");
    }

    private static object Read(FAssetArchive archive, Struct type, int index)
    {
        if (!type.TryGetValue(index, out var property)) throw new Exception("Missing test property");
        return new FPropertyTag(archive, property, ReadType.NORMAL).Tag?.GenericValue ?? throw new Exception("Null test property");
    }

    private static TypeMappings Fixture()
    {
        var mappings = new TypeMappings();
        mappings.Types["BodyInstance"] = new(mappings, "BodyInstance", "BodyInstanceCore",
            new() { [21] = new(0, "CollisionProfileName", new("NameProperty")), [24] = new(0, "CollisionResponses", new("StructProperty", "CollisionResponse")) }, 39);
        mappings.Types["BodyInstanceCore"] = new(mappings, "BodyInstanceCore", null, new() { [0] = new(0, "bSimulatePhysics", new("BoolProperty")) }, 1);
        mappings.Types["LocalMapComponent"] = new(mappings, "LocalMapComponent", "ActorComponent",
            new() { [2] = new(0, "OriginalMaterials", new("MapProperty")), [3] = new(0, "OwnerStaticMeshes", new("ArrayProperty")) }, 4);
        mappings.Types["ActorComponent"] = new(mappings, "ActorComponent", null, new() { [0] = new(0, "UCSSerializationIndex", new("IntProperty")) }, 1);
        mappings.Types["VPairedCharacter"] = new(mappings, "VPairedCharacter", "VPairedPawn",
            new() { [23] = new(0, "bHasUndockingQueued", new("BoolProperty")), [24] = new(0, "InitialEquipmentMap", new("MapProperty")), [25] = new(0, "RefreshMergedMeshTimerHandle", new("StructProperty", "TimerHandle")) }, 26);
        mappings.Types["VPairedPawn"] = new(mappings, "VPairedPawn", null, new() { [0] = new(0, "PawnMarker", new("IntProperty")) }, 1);
        mappings.Types["StaticMeshComponent"] = new(mappings, "StaticMeshComponent", null, new() { [0] = new(0, "ForcedLodModel", new("IntProperty")) }, 33);
        return mappings;
    }

    private sealed class FixturePackage(TypeMappings mappings) : IPackage
    {
        public string Name { get; set; } = "MappingFixture";
        public TypeMappings Mappings => mappings;
        public IFileProvider? Provider => null;
        public FPackageFileSummary Summary => throw new NotSupportedException();
        public FNameEntrySerialized[] NameMap => [];
        public int ImportMapLength => 0;
        public int ExportMapLength => 0;
        public Lazy<UObject>[] ExportsLazy => [];
        public bool IsFullyLoaded => true;
        public bool CanDeserialize => true;
        public bool HasFlags(EPackageFlags flags) => flags == EPackageFlags.PKG_UnversionedProperties;
        public int GetExportIndex(string name, StringComparison comparisonType = StringComparison.Ordinal) => -1;
        public ResolvedObject? ResolvePackageIndex(FPackageIndex? index) => null;
    }
}
