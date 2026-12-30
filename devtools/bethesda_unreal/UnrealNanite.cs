using CUE4Parse.FileProvider;
using CUE4Parse.UE4.Assets.Exports.Material;
using CUE4Parse.UE4.Assets.Exports.Nanite;
using CUE4Parse.UE4.Assets.Exports.StaticMesh;
using CUE4Parse.UE4.Objects.Core.Math;

// A static mesh at full Nanite detail. Trees keep only a token fallback mesh (310 triangles for a white pine of
// 1.2 million), so their foliage has to be read from the clusters. Geometry goes to a binary file: as JSON it would be
// hundreds of megabytes. Little endian: per vertex position, normal, UV0 as f32; then per triangle material, a, b, c as u32.
internal static class UnrealNanite
{
    internal static object Read(DefaultFileProvider provider, string package, Dictionary<string, byte[]> files)
    {
        var mesh = provider.LoadPackage(package).GetExports().OfType<UStaticMesh>().Single();
        var nanite = mesh.RenderData?.NaniteResources;
        if (nanite == null || nanite.PageStreamingStates.Length == 0) throw new NotSupportedException("Mesh has no Nanite data: " + package);
        var clusters = Clusters(nanite, package).Where(IsFinest).ToArray();
        var vertexCount = clusters.Sum(cluster => cluster.Vertices.Length);
        var triangleCount = clusters.Sum(cluster => cluster.TriIndices.Length);
        if (triangleCount != nanite.NumInputTriangles)
            throw new InvalidDataException($"Nanite decode returned {triangleCount} of {nanite.NumInputTriangles} triangles: {package}");
        using var buffer = new MemoryStream(vertexCount * 32 + triangleCount * 16);
        using var writer = new BinaryWriter(buffer);
        foreach (var vertex in clusters.SelectMany(cluster => cluster.Vertices))
        {
            var attributes = vertex!.Attributes!;
            writer.Write(vertex.Pos.X); writer.Write(vertex.Pos.Y); writer.Write(vertex.Pos.Z);
            writer.Write(attributes.Normal.X); writer.Write(attributes.Normal.Y); writer.Write(attributes.Normal.Z);
            writer.Write(attributes.UVs[0].X); writer.Write(attributes.UVs[0].Y);
        }
        uint first = 0;
        var written = 0u;
        foreach (var cluster in clusters)
        {
            foreach (var (material, start, length) in Ranges(cluster))
                for (var index = start; index < start + length; index++, written++)
                {
                    var triangle = cluster.TriIndices[index];
                    writer.Write(material); writer.Write(first + triangle.X); writer.Write(first + triangle.Y); writer.Write(first + triangle.Z);
                }
            first += (uint)cluster.Vertices.Length;
        }
        if (written != triangleCount) throw new InvalidDataException("Nanite material ranges do not cover every triangle: " + package);
        nanite.UnloadAllPages();
        files["geometry.bin"] = buffer.ToArray();
        return new { coordinate_space = "unreal-local", vertices = vertexCount, triangles = triangleCount, file = "geometry.bin",
            materials = mesh.Materials.Select(m => m?.Load<UMaterialInterface>()?.GetPathName()) };
    }

    private const int MaxTriangles = 50_000;

    internal sealed record Level(float Error, float ParentError, int Triangles, double Area);

    /// The geometry to use in place of a stand-in mesh with `standInArea` of surface, or null when the stand-in is good.
    /// Unreal only draws the stand-in where Nanite is off, and a wall of separate stones or a fine lattice collapses in it.
    internal static object? Replacement(UStaticMesh mesh, double standInArea, int uvSets, bool colors, string package)
    {
        var nanite = mesh.RenderData?.NaniteResources;
        if (nanite == null || nanite.PageStreamingStates.Length == 0) return null;
        var clusters = Clusters(nanite, package);
        var parentErrors = new Dictionary<FCluster, float>(ReferenceEqualityComparer.Instance);
        foreach (var fixup in nanite.LoadedPages.SelectMany(page => page!.FixupChunk.HierarchyFixups))
        {
            var slice = nanite.HierarchyNodes[fixup.NodeIndex].Slices[fixup.ChildIndex];
            for (var i = 0u; i < slice.NumChildren; i++)
                parentErrors[nanite.LoadedPages[fixup.PageIndex]!.Clusters[fixup.ClusterGroupPartStartIndex + i]] = slice.MaxParentLODError;
        }
        var levels = clusters.Select(cluster => new Level(IsFinest(cluster) ? 0 : cluster.LODError, parentErrors[cluster], cluster.TriIndices.Length,
            cluster.TriIndices.Sum(t => TriangleArea(cluster.Vertices[t.X]!.Pos, cluster.Vertices[t.Y]!.Pos, cluster.Vertices[t.Z]!.Pos)))).ToArray();
        var error = ReplacementError(levels, standInArea);
        var cut = clusters.Where((_, i) => levels[i].Error <= error && levels[i].ParentError > error).ToArray();
        nanite.UnloadAllPages();
        if (error == null) return null;
        var vertices = cut.SelectMany(cluster => cluster.Vertices).Select(vertex => (vertex!.Pos, Attributes: vertex.Attributes!)).ToArray();
        var triangles = new List<(uint Material, uint A, uint B, uint C)>();
        uint first = 0;
        foreach (var cluster in cut)
        {
            foreach (var (material, start, length) in Ranges(cluster))
                foreach (var t in cluster.TriIndices.AsSpan((int)start, (int)length)) triangles.Add((material, first + t.X, first + t.Y, first + t.Z));
            first += (uint)cluster.Vertices.Length;
        }
        var sections = new List<object>();
        var next = 0;
        foreach (var section in triangles.GroupBy(t => t.Material).OrderBy(g => g.Key))
        {
            sections.Add(new { MaterialIndex = section.Key, FirstIndex = next, NumTriangles = section.Count() });
            next += section.Count() * 3;
        }
        return new {
            coordinate_space = "unreal-local", nanite_error = error,
            positions = vertices.Select(v => new[] { v.Pos.X, v.Pos.Y, v.Pos.Z }),
            normals = vertices.Select(v => new[] { v.Attributes.Normal.X, v.Attributes.Normal.Y, v.Attributes.Normal.Z }),
            vertex_colors = colors ? vertices.Select(v => new[] { v.Attributes.Color.R, v.Attributes.Color.G, v.Attributes.Color.B, v.Attributes.Color.A }).ToArray() : [],
            uv_sets = Enumerable.Range(0, uvSets).Select(i => vertices.Select(v => new[] { v.Attributes.UVs[i].X, v.Attributes.UVs[i].Y })),
            indices = triangles.OrderBy(t => t.Material).SelectMany(t => new[] { t.A, t.B, t.C }), sections,
            materials = mesh.Materials.Select(m => m?.Load<UMaterialInterface>()?.GetPathName())
        };
    }

    /// The Nanite error whose cut replaces the stand-in: the coarsest that keeps the surface, or the finest that fits.
    internal static float? ReplacementError(IEnumerable<Level> clusters, double standInArea)
    {
        // A cluster belongs to every cut from its own error up to its parents'.
        var cuts = new List<(float Error, int Triangles, double Area)>();
        var (triangles, area) = (0, 0.0);
        foreach (var change in clusters.SelectMany(c => new[] { (c.Error, c.Triangles, c.Area), (Error: c.ParentError, -c.Triangles, -c.Area) })
            .GroupBy(c => c.Error).OrderBy(g => g.Key).TakeWhile(g => float.IsFinite(g.Key)))
        {
            triangles += change.Sum(c => c.Item2);
            area += change.Sum(c => c.Item3);
            cuts.Add((change.Key, triangles, area));
        }
        var full = cuts[0].Area;
        if (standInArea >= full * 0.8) return null;
        var kept = cuts.TakeWhile(cut => Math.Abs(cut.Area - full) <= full * 0.01).Last();
        return kept.Triangles <= MaxTriangles ? kept.Error : cuts.First(cut => cut.Triangles <= MaxTriangles).Error;
    }

    internal static double TriangleArea(FVector a, FVector b, FVector c) => ((b - a) ^ (c - a)).Size() / 2.0;

    // The finest level has a negative edge length; the other clusters are its simplified parents.
    private static bool IsFinest(FCluster cluster) => cluster.EdgeLength < 0;

    private static FCluster[] Clusters(FNaniteResources nanite, string package)
    {
        nanite.LoadAllPages();
        if (nanite.LoadedPages.Any(page => page == null)) throw new InvalidDataException("Nanite pages failed to decode: " + package);
        return nanite.LoadedPages.SelectMany(page => page!.Clusters).ToArray();
    }

    private static IEnumerable<(uint Material, uint Start, uint Length)> Ranges(FCluster cluster) => cluster.ShouldUseMaterialTable()
        ? cluster.MaterialRanges.Select(range => (range.MaterialIndex, range.TriStart, range.TriLength))
        : [(cluster.Material0Index, 0, cluster.Material0Length), (cluster.Material1Index, cluster.Material0Length, cluster.Material1Length),
            (cluster.Material2Index, cluster.Material0Length + cluster.Material1Length, cluster.NumTris - cluster.Material0Length - cluster.Material1Length)];
}
