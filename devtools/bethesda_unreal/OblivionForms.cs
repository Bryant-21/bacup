using CUE4Parse.FileProvider;
using Newtonsoft.Json.Linq;

internal static class OblivionForms
{
    internal static object Read(DefaultFileProvider provider, string filter)
    {
        var packages = provider.Files.Keys.Where(p => p.Contains("/Content/Forms/", StringComparison.OrdinalIgnoreCase)
            && p.EndsWith(".uasset", StringComparison.OrdinalIgnoreCase)
            && !Path.GetFileName(p).StartsWith("BP_", StringComparison.OrdinalIgnoreCase)
            && p.Contains(filter, StringComparison.OrdinalIgnoreCase)).OrderBy(p => p, StringComparer.Ordinal).ToArray();
        if (packages.Length == 0) throw new InvalidDataException("No Oblivion Form packages match: " + filter);
        var rows = new JArray();
        var ids = new Dictionary<uint, JObject>();
        for (var i = 0; i < packages.Length; i++)
        {
            var package = packages[i];
            var row = new JObject { ["package"] = package };
            try
            {
                var scene = new UnrealScene(p => UnrealScene.LoadExports(provider, p));
                var forms = scene.Package(package).OfType<JObject>().Where(o => o["Properties"]?["m_formID"] != null).ToArray();
                if (forms.Length != 1) throw new InvalidDataException("Expected one TES Form export, found " + forms.Length);
                var form = forms[0];
                var props = form["Properties"]!;
                var id = props["m_formID"]!.Value<uint>();
                row["form_id"] = id;
                row["editor_id"] = props["m_formEditorID"]?.DeepClone();
                row["type"] = form["Type"]?.DeepClone();
                row["properties"] = props.DeepClone();
                if (!ids.TryAdd(id, row))
                {
                    var error = "Duplicate TES FormID: " + id.ToString("X8");
                    ids[id]["status"] = "error";
                    ids[id]["error"] = error;
                    throw new InvalidDataException(error);
                }
                if (props["BlueprintClass"] is not JToken blueprint || UnrealScene.PathOf(blueprint) is null or "None")
                {
                    if (props["Foliage"] is JToken foliage && UnrealScene.PathOf(foliage) is not (null or "None"))
                    {
                        row["scene"] = scene.ReadFoliage(foliage);
                        row["status"] = "resolved-components";
                    }
                    else row["status"] = "no-blueprint";
                }
                else
                {
                    var binding = scene.Read(blueprint);
                    row["scene"] = binding;
                    row["status"] = binding["issues"]!.HasValues ? "unsupported" : "resolved-components";
                }
            }
            catch (Exception error) when (error is not (OutOfMemoryException or OperationCanceledException))
            {
                row["status"] = "error";
                row["error"] = error.Message;
                row["cause"] = error.GetBaseException().Message;
            }
            rows.Add(row);
            if ((i + 1) % 100 == 0) Console.WriteLine($"Forms {i + 1}/{packages.Length}");
        }
        return new { adapter = "oblivion-remastered-forms-v2", forms = rows,
            counts = rows.GroupBy(r => (string)r["status"]!).ToDictionary(g => g.Key, g => g.Count()) };
    }
}
