using Newtonsoft.Json.Linq;

internal static class CompiledMaterialParameters
{
    internal static JArray Resolve(JObject authored, IReadOnlyList<JToken> parents, JArray scoped)
    {
        var hierarchy = new[] { (JToken)authored }.Concat(parents).ToArray();
        var owner = hierarchy
            .FirstOrDefault(o => o["LoadedMaterialResources"] is JArray { Count: > 0 });
        if (owner is null) return new JArray();
        // UMaterialInstance::GetDefaultTextureAtIdx searches the instance and its parents.
        var cacheOwner = hierarchy.Skip(Array.IndexOf(hierarchy, owner))
            .FirstOrDefault(o => o["CachedExpressionData"] is not null and not { Type: JTokenType.Null });
        var cache = cacheOwner?["CachedExpressionData"]?["ReferencedTextures"] as JArray;
        if (cacheOwner is not null && cache is null)
            throw new InvalidDataException("Compiled material texture cache is malformed");
        var overrides = scoped.OfType<JObject>().ToDictionary(p => Identity(p, true), p => p);
        var result = new JArray();
        foreach (var resource in (JArray)owner["LoadedMaterialResources"]!)
        {
            var map = resource["LoadedShaderMap"] ?? throw new InvalidDataException("Compiled material has no shader map");
            var uniforms = map["Content"]?["MaterialCompilationOutput"]?["UniformExpressionSet"]
                ?? throw new InvalidDataException("Compiled material has no uniform expressions");
            var numeric = new JArray();
            foreach (var parameter in RequireArray(uniforms, "UniformNumericParameters"))
            {
                var type = parameter["ParameterType"]?.Value<string>();
                var kind = type switch { "Scalar" => "ScalarParameterValues", "Vector" => "VectorParameterValues",
                    _ => throw new NotSupportedException("Unsupported compiled numeric parameter type: " + type) };
                var value = (JObject)parameter.DeepClone();
                var key = Identity(parameter, false, kind);
                value["compiled_default"] = parameter["Value"]?.DeepClone()
                    ?? throw new InvalidDataException("Compiled numeric parameter has no default");
                if (overrides.TryGetValue(key, out var replacement)) value["Value"] = replacement["value"]!.DeepClone();
                numeric.Add(value);
            }
            var textures = new JArray();
            var groups = RequireArray(uniforms, "UniformTextureParameters");
            for (var groupIndex = 0; groupIndex < groups.Count; groupIndex++)
            {
                if (groups[groupIndex] is not JArray group) throw new InvalidDataException("Compiled texture group is not an array");
                foreach (var parameter in group)
                {
                    var key = Identity(parameter, false, "TextureParameterValues");
                    if (parameter["TextureIndex"]?.Type != JTokenType.Integer)
                        throw new InvalidDataException("Compiled texture index is not an integer");
                    var index = parameter["TextureIndex"]!.Value<int>();
                    if (cache is null) throw new InvalidDataException("Compiled material owner and ancestors have no referenced texture cache");
                    if (index < 0 || index >= cache.Count) throw new InvalidDataException("Compiled texture index is outside its owner's cache: " + index);
                    var value = (JObject)parameter.DeepClone();
                    value["group_index"] = groupIndex;
                    value["compiled_default"] = cache[index].DeepClone();
                    value["value"] = overrides.TryGetValue(key, out var replacement)
                        ? replacement["value"]!.DeepClone() : cache[index].DeepClone();
                    textures.Add(value);
                }
            }
            result.Add(new JObject {
                ["owner"] = owner["Name"]?.DeepClone(), ["owner_package"] = owner["Package"]?.DeepClone(),
                ["texture_cache_owner"] = cacheOwner?["Name"]?.DeepClone(),
                ["texture_cache_owner_package"] = cacheOwner?["Package"]?.DeepClone(),
                ["shader_map_id"] = map["ShaderMapId"]?.DeepClone() ?? throw new InvalidDataException("Compiled material has no shader map identity"),
                ["resource_hash"] = map["ResourceHash"]?.DeepClone(),
                ["numeric_parameters"] = numeric, ["texture_parameters"] = textures
            });
        }
        return result;
    }

    static JArray RequireArray(JToken owner, string name) => owner[name] as JArray
        ?? throw new InvalidDataException("Compiled material mapping has no array: " + name);

    static (string Kind, string Name, string Association, int Index) Identity(JToken parameter, bool scoped, string? kind = null)
    {
        var info = scoped ? parameter : parameter["ParameterInfo"] ?? throw new InvalidDataException("Compiled parameter has no identity");
        var name = info[scoped ? "name" : "Name"]?.Value<string>() ?? throw new InvalidDataException("Parameter has no name");
        var association = info[scoped ? "association" : "Association"]?.Value<string>() ?? throw new InvalidDataException("Parameter has no association");
        association = association.Replace("EMaterialParameterAssociation::", "", StringComparison.Ordinal);
        var indexToken = info[scoped ? "index" : "Index"];
        if (indexToken?.Type != JTokenType.Integer) throw new InvalidDataException("Parameter scope index is not an integer");
        var index = indexToken.Value<int>();
        if (association is not ("GlobalParameter" or "LayerParameter" or "BlendParameter") || index < -1)
            throw new NotSupportedException("Unsupported compiled parameter identity: " + info);
        return (kind ?? parameter["kind"]!.Value<string>()!, name.ToUpperInvariant(), association, index);
    }
}
