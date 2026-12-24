using Newtonsoft.Json.Linq;

internal static class MaterialParameters
{
    internal static JArray Resolve(JObject material, IEnumerable<JToken> parents)
    {
        var values = new Dictionary<(string Kind, string Name, string Association, int Index), JObject>();
        foreach (var owner in parents.Reverse().Append(material))
            foreach (var kind in new[] { "ScalarParameterValues", "VectorParameterValues", "TextureParameterValues" })
                foreach (var parameter in owner["Properties"]?[kind] ?? new JArray())
                {
                    var info = parameter["ParameterInfo"] ?? throw new InvalidDataException("Material parameter has no identity");
                    var name = info["Name"]?.Value<string>() ?? throw new InvalidDataException("Material parameter has no name");
                    var association = info["Association"]?.Value<string>() ?? throw new InvalidDataException("Material parameter has no association");
                    var index = info["Index"]?.Value<int>() ?? throw new InvalidDataException("Material parameter has no index");
                    if (association is not ("EMaterialParameterAssociation::GlobalParameter" or "EMaterialParameterAssociation::LayerParameter" or "EMaterialParameterAssociation::BlendParameter") || index < -1)
                        throw new NotSupportedException("Unknown material parameter identity: " + info);
                    values[(kind, name.ToUpperInvariant(), association, index)] = new JObject {
                        ["kind"] = kind, ["name"] = name, ["association"] = association, ["index"] = index,
                        ["value"] = parameter["ParameterValue"]?.DeepClone() ?? JValue.CreateNull(),
                        ["owner"] = owner["Name"]?.DeepClone()
                    };
                }
        return new JArray(values.OrderBy(p => p.Key.Kind, StringComparer.Ordinal)
            .ThenBy(p => p.Key.Association, StringComparer.Ordinal).ThenBy(p => p.Key.Index)
            .ThenBy(p => p.Key.Name, StringComparer.Ordinal).Select(p => p.Value));
    }
}
