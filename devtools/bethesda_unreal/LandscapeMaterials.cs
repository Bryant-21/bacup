using CUE4Parse.FileProvider;
using CUE4Parse.UE4.Assets.Exports.Material;
using CUE4Parse.UE4.Assets.Exports.Texture;
using CUE4Parse.UE4.Shaders;
using Newtonsoft.Json.Linq;

internal static class LandscapeMaterials
{
    internal static JArray Read(DefaultFileProvider provider, IEnumerable<string> materials, Dictionary<string, byte[]>? files)
    {
        var archives = provider.Files.Keys.Where(p => p.EndsWith(".ushaderbytecode", StringComparison.OrdinalIgnoreCase)
            && p.Contains("PCD3D_SM6", StringComparison.OrdinalIgnoreCase)).Select(path => {
                using var reader = provider.CreateReader(path);
                return new FShaderCodeArchive(reader).SerializedShaders as FIoStoreShaderCodeArchive
                    ?? throw new NotSupportedException("Landscape requires an IoStore shader archive");
            }).ToArray();
        var cache = new Dictionary<string, object>(StringComparer.OrdinalIgnoreCase);
        var recipes = new JArray();
        var inspected = 0;
        foreach (var path in materials)
        {
            try {
            var material = UnrealLandscape.Load(provider, new JObject { ["ObjectPath"] = path }) as UMaterialInstanceConstant
                ?? throw new InvalidDataException("Landscape material is not an instance: " + path);
            var authored = JObject.FromObject(material);
            var parents = new List<JToken>();
            var seen = new HashSet<string>();
            var parent = material.Parent?.Load<UMaterialInterface>();
            while (parent != null)
            {
                if (!seen.Add(parent.GetPathName())) throw new InvalidDataException("Landscape material parent cycle");
                parents.Add(JObject.FromObject(parent));
                parent = (parent as UMaterialInstanceConstant)?.Parent?.Load<UMaterialInterface>();
            }
            var scoped = MaterialParameters.Resolve(authored, parents);
            var compiled = CompiledMaterialParameters.Resolve(authored, parents, scoped);
            var owner = new[] { (JToken)authored }.Concat(parents)
                .FirstOrDefault(o => o["LoadedMaterialResources"] is JArray { Count: > 0 })
                ?? throw new InvalidDataException("Landscape material has no compiled shader");
            JObject? recipe = null;
            var resourceIndex = 0;
            foreach (var resource in owner["LoadedMaterialResources"]!)
            {
                var map = resource["LoadedShaderMap"]!;
                var resourceHash = map["ResourceHash"]!.Value<string>()!;
                var hashes = new HashSet<string>();
                foreach (var archive in archives)
                {
                    var mapIndex = Array.FindIndex(archive.ShaderMapHashes, h => h.ToString().Equals(resourceHash, StringComparison.OrdinalIgnoreCase));
                    if (mapIndex < 0) continue;
                    var entry = archive.ShaderMapEntries[mapIndex];
                    foreach (var mesh in map["Content"]?["OrderedMeshShaderMaps"] ?? new JArray())
                        foreach (var shader in mesh["Shaders"] ?? new JArray())
                        {
                            if (mesh["VertexFactoryTypeName"]?.Value<string>() != "FLandscapeVertexFactory"
                                || shader["Type"]?.Value<string>() != "TBasePassPSFNoLightMapPolicy") continue;
                            var index = shader["ResourceIndex"]!.Value<uint>();
                            if (index >= entry.NumShaders) throw new InvalidDataException("Landscape shader index exceeds its map");
                            hashes.Add(archive.ShaderHashes[archive.ShaderIndices[entry.ShaderIndicesOffset + index]].ToString());
                        }
                }
                if (hashes.Count != 1) throw new InvalidDataException("Landscape shader identity is missing or ambiguous: " + path);
                var values = compiled[resourceIndex++];
                if (values["resource_hash"]!.Value<string>() != resourceHash)
                    throw new InvalidDataException("Landscape compiled resource order changed");
                var numeric = new JObject();
                foreach (var parameter in values["numeric_parameters"]!)
                    numeric.Add(GlobalName(parameter), parameter["Value"]!.DeepClone());
                var textures = new JObject();
                var slots = new Dictionary<int, int>();
                foreach (var parameter in values["texture_parameters"]!)
                {
                    var group = parameter["group_index"]!.Value<int>();
                    var slot = slots.GetValueOrDefault(group);
                    slots[group] = slot + 1;
                    var name = GlobalName(parameter);
                    if (name == "None") name = $"UniformTexture{group}_{slot}";
                    if (!name.EndsWith("_Albedo", StringComparison.Ordinal) && !name.EndsWith("_NNRD", StringComparison.Ordinal)
                        && !name.StartsWith("UniformTexture", StringComparison.Ordinal)) continue;
                    if (files == null) textures.Add(name, parameter["value"]?.DeepClone());
                    else {
                        var texture = UnrealLandscape.Load(provider, parameter["value"]) as UTexture2D;
                        textures.Add(name, JObject.FromObject(UnrealExport.ExportTexture(texture, files, cache)));
                    }
                }
                var candidate = new JObject { ["material"] = path, ["shader_hash"] = hashes.Single(),
                    ["parameters"] = numeric, ["textures"] = textures };
                if (files == null) { candidate["resource_hash"] = resourceHash; candidate["resource_index"] = resourceIndex - 1; recipes.Add(candidate); continue; }
                if (recipe != null && !JToken.DeepEquals(recipe, candidate))
                    throw new NotSupportedException("Landscape quality levels have different recipes: " + path);
                recipe = candidate;
            }
            if (files != null) recipes.Add(recipe ?? throw new InvalidDataException("Landscape has no material recipe: " + path));
            }
            catch (Exception error) when (files == null && error is not (OutOfMemoryException or OperationCanceledException)) {
                recipes.Add(new JObject { ["material"] = path, ["error"] = error.Message });
            }
            if (++inspected % 100 == 0) Console.WriteLine("Landscape materials " + inspected);
        }
        return recipes;
    }

    private static string GlobalName(JToken parameter)
    {
        var info = parameter["ParameterInfo"] ?? throw new InvalidDataException("Landscape parameter lacks identity");
        if (info["Association"]?.Value<string>()?.Replace("EMaterialParameterAssociation::", "") != "GlobalParameter"
            || info["Index"]?.Value<int>() != -1)
            throw new NotSupportedException("Landscape parameter is not global: " + info);
        return info["Name"]?.Value<string>() ?? throw new InvalidDataException("Landscape parameter lacks name");
    }
}
