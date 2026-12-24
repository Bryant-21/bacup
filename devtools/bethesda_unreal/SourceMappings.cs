using CUE4Parse.MappingsProvider;

internal static class SourceMappings
{
    internal const string OblivionReleaseHash = "8DB7A6D90C4797DCCE0A6602EDCCC68B19AF14377A281ADC7FA6C89803FC08CC";

    internal static string? Apply(TypeMappings mappings, string? game, string hash)
    {
        if (game != "oblivionremastered" || hash != OblivionReleaseHash) return null;
        var body = mappings.Types["BodyInstance"];
        if (body.PropertyCount != 39 || body.Properties[21].Name != "CollisionProfileName"
            || body.Properties[24].Name != "CollisionResponses")
            throw new InvalidDataException("Unexpected BodyInstance layout in the Oblivion release mapping");
        var localMap = mappings.Types["LocalMapComponent"];
        if (localMap.SuperType != "ActorComponent" || localMap.PropertyCount != 4
            || localMap.Properties[2].Name != "OriginalMaterials" || localMap.Properties[3].Name != "OwnerStaticMeshes")
            throw new InvalidDataException("Unexpected LocalMapComponent layout in the Oblivion release mapping");
        var character = mappings.Types["VPairedCharacter"];
        if (character.SuperType != "VPairedPawn" || character.PropertyCount != 26
            || character.Properties[23].Name != "bHasUndockingQueued" || character.Properties[23].MappingType.Type != "BoolProperty"
            || character.Properties[24].Name != "InitialEquipmentMap" || character.Properties[25].Name != "RefreshMergedMeshTimerHandle")
            throw new InvalidDataException("Unexpected VPairedCharacter layout in the Oblivion release mapping");
        if (mappings.Types.ContainsKey("EmissiveLightComponent") || mappings.Enums.ContainsKey("EEmissiveLightType")
            || !mappings.Types.TryGetValue("StaticMeshComponent", out var staticMesh) || staticMesh.PropertyCount != 33)
            throw new InvalidDataException("Unexpected EmissiveLightComponent layout in the Oblivion release mapping");

        // Native FProperty tables from executable SHA256 B7BE7E6EBE9424F6FDF274F5E7A59372DE103E043AB5B66C60E021C0C89DF457:
        // BodyInstance 0x77479B8, LocalMapComponent 0x7B40C80, VPairedCharacter 0x7CE9B90, EmissiveLightComponent 0x7FAB3C0.
        body.Properties = body.Properties.ToDictionary(p => p.Key >= 21 ? p.Key + 3 : p.Key, p => p.Value);
        body.Properties[21] = new(0, "bOneWayInteraction", new("BoolProperty"));
        body.Properties[22] = new(0, "bOverrideSolverAsyncDeltaTime", new("BoolProperty"));
        body.Properties[23] = new(0, "SolverAsyncDeltaTime", new("FloatProperty"));
        body.PropertyCount += 3;
        localMap.Properties = localMap.Properties.ToDictionary(p => p.Key >= 2 ? p.Key + 1 : p.Key, p => p.Value);
        localMap.Properties[2] = new(0, "LocalMapManager", new("ObjectProperty"));
        localMap.PropertyCount++;
        character.Properties = character.Properties.Where(p => p.Key != 23)
            .ToDictionary(p => p.Key > 23 ? p.Key - 1 : p.Key, p => p.Value);
        character.PropertyCount--;
        mappings.Enums["EEmissiveLightType"] = new() { [0] = "Plane", [1] = "Sphere" };
        mappings.Types["EmissiveLightComponent"] = new(mappings, "EmissiveLightComponent", "StaticMeshComponent",
            new() {
                [0] = new(0, "LightType", new("EnumProperty") { EnumName = "EEmissiveLightType", InnerType = new("ByteProperty") }),
                [1] = new(0, "MaxDrawDistance", new("FloatProperty")),
                [2] = new(0, "MaxIntersectionDistance", new("FloatProperty")),
                [3] = new(0, "bEnable", new("BoolProperty"))
            }, 4);
        return "oblivion-release-mappings-v2";
    }
}
