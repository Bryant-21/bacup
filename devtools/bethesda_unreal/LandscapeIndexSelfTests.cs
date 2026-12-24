using Newtonsoft.Json.Linq;

internal static class LandscapeIndexSelfTests
{
    internal static void Run()
    {
        const string root = "/Game/Maps/World/L_Tamriel";
        string[] paths = [
            "OblivionRemastered/Content/Maps/World/L_Tamriel.umap",
            "OblivionRemastered/Content/maps/world/l_tamriel/_generated_/A/B.UMAP",
            "OblivionRemastered/Content/Maps/World/L_Tamriel/_Generated_/Empty.umap",
            "OblivionRemastered/Content/Maps/World/L_Tamriel2/_Generated_/Wrong.umap",
            "OblivionRemastered/Content/Maps/World/L_Tamriel/_Generated_Other/Wrong.umap",
            "OblivionRemastered/Content/Maps/World/L_Tamriel/Other/Wrong.umap",
            "OblivionRemastered/Content/Maps/World/L_Tamriel/_Generated_/Wrong.uasset",
            "Engine/Content/Maps/World/L_Tamriel.umap",
            "OblivionRemastered/Plugins/Foo/Content/Maps/World/L_Tamriel.umap" ];
        var visited = new List<string>();
        var result = LandscapeIndex.Scan(paths, root, path => {
            visited.Add(path);
            return path.EndsWith("Empty.umap") ? new(0, _ => throw new Exception("No exports expected"))
                : new(3, i => i == 1 ? "LandscapeComponent" : "LandscapeStreamingProxy");
        });
        Check((string?)result["canonical_world_root"] == root && visited.Count == 3, "Exact world subtree boundary");
        Check((int?)result["counts"]?["components"] == 2 && (int?)result["counts"]?["landscape_packages"] == 2,
            "Landscape class selection and empty-package retention");
        Check(result["packages"]!.All(r => ((JArray)r["component_indices"]!).Count == 0
            || r["component_indices"]!.Values<int>().SequenceEqual([1])), "Zero-based component indices");
        var catalog = LandscapeIndex.Scan(paths, "/Game/Maps", _ => new(1, _ => "LandscapeComponent"), recursive: true);
        Check((int?)catalog["counts"]?["packages"] == 6, "Catalog includes sibling worlds and non-partitioned sublevels");
        Check(catalog["packages"]!.Any(r => (string?)r["world_package"] == "/Game/Maps/World/L_Tamriel2"),
            "Partition package retains its owning world");
        Check(catalog["packages"]!.Any(r => (string?)r["world_package"] == "/Game/Maps/World/L_Tamriel/Other/Wrong"),
            "Non-partitioned sublevel identity is preserved");
        var details = LandscapeIndex.Scan(paths[..1], root, _ => new(1, _ => "LandscapeComponent",
            i => new JObject { ["source"] = "component", ["size_quads"] = 254 }));
        Check((int?)details["packages"]![0]!["components"]![0]!["export_index"] == 0, "Component metadata retains export identity");
        var failedDetails = LandscapeIndex.Scan(paths[..1], root, _ => new(1, _ => "LandscapeComponent",
            _ => throw new IOException("Broken component")));
        Check((int?)failedDetails["counts"]?["components"] == 1 && (int?)failedDetails["counts"]?["errors"] == 1,
            "Unreadable component remains in coverage counts and fails the package");
        Check((int?)LandscapeIndex.Scan(["/game/maps/world/l_tamriel.umap"], root,
            _ => new(1, _ => "landscapecomponent"))["counts"]?["components"] == 0, "Exact class name, case-insensitive package path");
        var failures = LandscapeIndex.Scan(paths[..3], root, path => {
            if (path.EndsWith("L_Tamriel.umap")) throw new IOException("Package read failed");
            return new(3, i => i == 0 ? throw new IOException("Class read failed")
                : i == 1 ? null : "LandscapeComponent");
        });
        Check((int?)failures["counts"]?["packages"] == 3 && (int?)failures["counts"]?["errors"] == 5
            && (int?)failures["counts"]?["components"] == 2, "All package and class failures reported without dropping later entries");
        Check(failures["packages"]!.All(r => (string?)r["status"] == "error"), "Partial package cannot claim successful indexing");
        using var cancellation = new CancellationTokenSource();
        cancellation.Cancel();
        Reject<OperationCanceledException>(() => LandscapeIndex.Scan(paths, root,
            _ => throw new Exception("Cancelled scan read a package"), cancellation.Token));
        using var during = new CancellationTokenSource();
        Reject<OperationCanceledException>(() => LandscapeIndex.Scan(paths, root,
            _ => new(2, i => { during.Cancel(); return "LandscapeComponent"; }), during.Token));
        Reject<OperationCanceledException>(() => LandscapeIndex.Scan(paths, root,
            _ => throw new OperationCanceledException()));
        Reject<InvalidDataException>(() => LandscapeIndex.Scan([], root, _ => new(0, _ => null)));
        foreach (var invalid in new[] { "Maps/World/L_Tamriel", root + "/", root + ".umap", "/Game/../World", "/Game//World" })
            Reject<InvalidDataException>(() => LandscapeIndex.Scan(paths, invalid, _ => new(0, _ => null)));
    }

    private static void Check(bool value, string reason)
    {
        if (!value) throw new Exception("Landscape index: " + reason);
    }

    private static void Reject<T>(Action action) where T : Exception
    {
        try { action(); }
        catch (T) { return; }
        throw new Exception("Landscape index accepted " + typeof(T).Name);
    }
}
