using CUE4Parse.FileProvider;
using CUE4Parse.UE4.Assets.Exports.Material;
using CUE4Parse.UE4.Assets.Exports.Nanite;
using CUE4Parse.UE4.Assets.Exports.StaticMesh;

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
        nanite.LoadAllPages();
        if (nanite.LoadedPages.Any(page => page == null)) throw new InvalidDataException("Nanite pages failed to decode: " + package);
        // Only the finest level has a negative edge length; the other clusters are its simplified parents.
        var clusters = nanite.LoadedPages.SelectMany(page => page!.Clusters).Where(cluster => cluster.EdgeLength < 0).ToArray();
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

    private static IEnumerable<(uint Material, uint Start, uint Length)> Ranges(FCluster cluster) => cluster.ShouldUseMaterialTable()
        ? cluster.MaterialRanges.Select(range => (range.MaterialIndex, range.TriStart, range.TriLength))
        : [(cluster.Material0Index, 0, cluster.Material0Length), (cluster.Material1Index, cluster.Material0Length, cluster.Material1Length),
            (cluster.Material2Index, cluster.Material0Length + cluster.Material1Length, cluster.NumTris - cluster.Material0Length - cluster.Material1Length)];
}
