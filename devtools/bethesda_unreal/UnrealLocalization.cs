using System.Security.Cryptography;
using CUE4Parse.FileProvider;
using CUE4Parse.UE4.Localization;
using CUE4Parse.UE4.Readers;
using Newtonsoft.Json.Linq;

internal static class UnrealLocalization
{
    internal static JObject Read(DefaultFileProvider provider, string resource)
    {
        if (!resource.EndsWith(".locres", StringComparison.OrdinalIgnoreCase))
            throw new InvalidDataException("Localization requires an exact .locres archive path");
        var bytes = provider.SaveAsset(resource);
        using var archive = new FByteArchive(resource, bytes, provider.Versions);
        var localization = new FTextLocalizationResource(archive);
        var namespaces = localization.Entries.ToDictionary(pair => pair.Key.Str,
            pair => pair.Value.Where(entry => entry.Key.Str.StartsWith("LOC_", StringComparison.Ordinal))
                .ToDictionary(entry => entry.Key.Str, entry => entry.Value.LocalizedString, StringComparer.Ordinal), StringComparer.Ordinal);
        var strings = UnambiguousStrings(namespaces);
        if (!strings.HasValues) throw new InvalidDataException("Localization resource contains no unambiguous Bethesda LOC_ keys: " + resource);
        return new JObject {
            ["adapter"] = "bethesda-unreal-localization-v1", ["resource"] = resource,
            ["sha256"] = Convert.ToHexString(SHA256.HashData(bytes)),
            ["strings"] = strings, ["namespaces"] = JObject.FromObject(namespaces)
        };
    }

    private static JObject UnambiguousStrings(Dictionary<string, Dictionary<string, string>> namespaces)
    {
        var strings = new JObject();
        foreach (var group in namespaces.Values.SelectMany(entries => entries).GroupBy(entry => entry.Key, StringComparer.Ordinal).OrderBy(group => group.Key, StringComparer.Ordinal))
        {
            var values = group.Select(entry => entry.Value).Distinct(StringComparer.Ordinal).ToArray();
            if (values.Length == 1) strings[group.Key] = values[0];
        }
        return strings;
    }

    internal static void SelfTest()
    {
        var namespaces = new Dictionary<string, Dictionary<string, string>> {
            ["Books"] = new() { ["LOC_BOOK"] = "A book", ["LOC_CONFLICT"] = "First" },
            ["Other"] = new() { ["LOC_BOOK"] = "A book", ["LOC_CONFLICT"] = "Second", ["LOC_BOOK_lower"] = "Different key" }
        };
        var text = UnambiguousStrings(namespaces);
        if (text.Count != 2 || (string?)text["LOC_BOOK"] != "A book" || text.ContainsKey("LOC_CONFLICT"))
            throw new Exception("Ambiguous localization token accepted");
    }
}
