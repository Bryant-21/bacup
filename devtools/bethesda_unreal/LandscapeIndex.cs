using CUE4Parse.FileProvider;
using CUE4Parse.UE4.Objects.UObject;
using Newtonsoft.Json.Linq;

internal static class LandscapeIndex
{
    internal sealed record Metadata(int ExportCount, Func<int, string?> ClassName, Func<int, JObject>? Component = null);

    internal static JObject Read(DefaultFileProvider provider, string world, CancellationToken cancellation = default, bool recursive = false)
        => Scan(provider.Files.Keys, world, path => {
            var package = provider.LoadPackage(path);
            return new Metadata(package.ExportMapLength, index =>
                package.ResolvePackageIndex(new FPackageIndex(package, index + 1))?.Class?.Name.Text,
                recursive ? index => UnrealLandscape.Describe(provider, package.GetExport(index)) : null);
        }, cancellation, recursive);

    internal static JObject Scan(IEnumerable<string> paths, string world, Func<string, Metadata> read,
        CancellationToken cancellation = default, bool recursive = false)
    {
        cancellation.ThrowIfCancellationRequested();
        var root = WorldRoot(world);
        var rows = new JArray();
        var packages = paths.Select(path => (Archive: path, Package: PackagePath(path)))
            .Where(p => p.Package != null && (p.Package.Equals(root, StringComparison.OrdinalIgnoreCase)
                || p.Package.StartsWith(root + (recursive ? "/" : "/_Generated_/"), StringComparison.OrdinalIgnoreCase)))
            .OrderBy(p => p.Package, StringComparer.Ordinal).ThenBy(p => p.Archive, StringComparer.Ordinal);
        foreach (var item in packages)
        {
            cancellation.ThrowIfCancellationRequested();
            var indices = new JArray();
            var components = new JArray();
            var errors = new JArray();
            var generated = item.Package!.IndexOf("/_Generated_/", StringComparison.OrdinalIgnoreCase);
            var row = new JObject { ["package"] = item.Package,
                ["world_package"] = generated < 0 ? item.Package : item.Package[..generated], ["archive_path"] = item.Archive,
                ["component_indices"] = indices, ["components"] = components, ["errors"] = errors };
            void Failure(Exception error, int? index) => errors.Add(new JObject {
                ["export_index"] = index, ["error"] = error.Message, ["cause"] = error.GetBaseException().Message });
            try
            {
                var metadata = read(item.Archive);
                if (metadata.ExportCount < 0) throw new InvalidDataException("Negative package export count");
                row["export_count"] = metadata.ExportCount;
                for (var index = 0; index < metadata.ExportCount; index++)
                {
                    cancellation.ThrowIfCancellationRequested();
                    try
                    {
                        var name = metadata.ClassName(index)
                            ?? throw new InvalidDataException("Unresolved export class metadata");
                        if (name == "LandscapeComponent") {
                            indices.Add(index);
                            if (metadata.Component != null) {
                                var component = metadata.Component(index);
                                component["export_index"] = index;
                                components.Add(component);
                            }
                        }
                    }
                    catch (Exception error) when (error is not (OutOfMemoryException or OperationCanceledException))
                    { Failure(error, index); }
                }
            }
            catch (Exception error) when (error is not (OutOfMemoryException or OperationCanceledException))
            { Failure(error, null); }
            row["status"] = errors.Count == 0 ? "indexed" : "error";
            rows.Add(row);
            if (rows.Count % 100 == 0) Console.WriteLine("Landscape packages " + rows.Count);
        }
        cancellation.ThrowIfCancellationRequested();
        if (rows.Count == 0) throw new InvalidDataException("No world map packages match: " + root);
        return new JObject {
            ["adapter"] = "unreal-landscape-index-v1", ["canonical_world_root"] = root,
            ["recursive"] = recursive, ["packages"] = rows,
            ["counts"] = new JObject {
                ["packages"] = rows.Count, ["indexed"] = rows.Count(r => (string?)r["status"] == "indexed"),
                ["errors"] = rows.Sum(r => ((JArray)r["errors"]!).Count),
                ["landscape_packages"] = rows.Count(r => r["component_indices"]!.HasValues),
                ["components"] = rows.Sum(r => ((JArray)r["component_indices"]!).Count) } };
    }

    private static string WorldRoot(string path)
    {
        if (!path.StartsWith("/Game/", StringComparison.OrdinalIgnoreCase)
            || path.EndsWith('/') || path.Contains('\\') || path.Contains('.')
            || path.Split('/').Skip(1).Any(string.IsNullOrWhiteSpace))
            throw new InvalidDataException("Expected a canonical /Game world package path: " + path);
        return "/Game/" + path[6..];
    }

    internal static string? PackagePath(string path)
    {
        path = path.Replace('\\', '/');
        if (!path.EndsWith(".umap", StringComparison.OrdinalIgnoreCase)) return null;
        if (path.StartsWith("/Game/", StringComparison.OrdinalIgnoreCase)) return "/Game/" + path[6..^5];
        var content = path.IndexOf("/Content/", StringComparison.OrdinalIgnoreCase);
        if (content < 1 || path[..content].Contains('/') || path[..content].Equals("Engine", StringComparison.OrdinalIgnoreCase)) return null;
        return "/Game/" + path[(content + 9)..^5];
    }
}
