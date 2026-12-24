using CUE4Parse.FileProvider;
using CUE4Parse.UE4.Assets;
using CUE4Parse.UE4.Assets.Exports.NavigationSystem.Detour;
using CUE4Parse.UE4.Objects.Core.Math;
using CUE4Parse.UE4.Objects.UObject;
using Newtonsoft.Json.Linq;

internal static class UnrealNavigation
{
    internal sealed record Triangle(int[] vertices, byte area, ushort flags, int polygon);
    internal sealed record Tile(int[] grid, double[][] bounds, double[][] vertices, Triangle[] triangles,
        object polygons, object off_mesh_connections, object off_mesh_segments);

    internal static object Read(DefaultFileProvider provider, string path)
    {
        ObjectTypeRegistry.RegisterClass("RecastNavMesh", typeof(PreciseNavigationOwner));
        ObjectTypeRegistry.RegisterClass("RecastNavMeshDataChunk", typeof(PreciseNavigationChunk));
        var package = provider.LoadPackage(path);
        var owners = new List<object>();
        var chunks = new List<object>();
        for (var i = 0; i < package.ExportMapLength; i++)
        {
            var entry = package.ResolvePackageIndex(new FPackageIndex(package, i + 1));
            if (entry?.Class?.Name.Text is not ("RecastNavMesh" or "RecastNavMeshDataChunk")) continue;
            var obj = package.GetExport(i) ?? throw new InvalidDataException("Missing navigation export");
            var properties = JObject.FromObject(obj)["Properties"] ?? new JObject();
            if (obj is PreciseNavigationOwner owner)
            {
                owners.Add(new { source = obj.GetPathName(), name = obj.Name, properties, parameters = owner.Parameters });
                if (owner.Tiles.Length > 0)
                    chunks.Add(new { source = obj.GetPathName(), navigation_data = obj.Name, tiles = owner.Tiles });
            }
            else if (obj is PreciseNavigationChunk chunk)
            {
                var name = properties["NavigationDataName"]?.Value<string>();
                if (string.IsNullOrWhiteSpace(name)) throw new InvalidDataException("Navigation chunk has no owner name");
                chunks.Add(new { source = obj.GetPathName(), navigation_data = name, tiles = chunk.Tiles });
            }
            else throw new InvalidDataException("Missing native navigation decoder: " + entry.Name);
        }
        return new { coordinate_space = "unreal-world", vertex_precision = "source-f64", owners, chunks };
    }

    internal static double[] ToUnreal(FVector point)
    {
        // UE5.3 RecastHelpers::Recast2UnrealPoint; Detour stores Y up and negates UE X/Y.
        double[] result = [-point.X, -point.Z, point.Y];
        if (result.Any(v => !double.IsFinite(v))) throw new InvalidDataException("Non-finite navigation coordinate");
        return result;
    }

    internal static int VertexIndex(byte index, ushort[] polygon, int polygonSize, uint detailBase, int detailCount, int vertices)
    {
        if (index < polygonSize)
        {
            var result = polygon[index];
            if (result >= vertices) throw new InvalidDataException("Navigation polygon vertex exceeds its buffer");
            return result;
        }
        var local = index - polygonSize;
        if (local >= detailCount) throw new InvalidDataException("Navigation detail vertex exceeds its polygon");
        return checked(vertices + (int)detailBase + local);
    }

    internal static Tile Normalize(DetourMeshTile tile, double[][] vertices)
    {
        var header = tile.Header;
        if (header.VertCount != tile.Vertices.Length || header.PolyCount != tile.Polys.Length
            || header.DetailVertCount != tile.DetailVertices.Length || header.DetailTriCount != tile.DetailTris.Length
            || header.DetailMeshCount != tile.DetailMeshes.Length || header.OffMeshBase != tile.DetailMeshes.Length
            || vertices.Length != tile.Vertices.Length + tile.DetailVertices.Length)
            throw new InvalidDataException("Cooked navigation tile counts disagree");
        var triangles = new List<Triangle>();
        for (var p = 0; p < tile.DetailMeshes.Length; p++)
        {
            var poly = tile.Polys[p];
            var detail = tile.DetailMeshes[p];
            if (poly.VertCount < 3 || poly.VertCount > poly.Verts.Length || poly.AreaAndType >> 6 != 0
                || (long)detail.VertBase + detail.VertCount > tile.DetailVertices.Length
                || (long)detail.TriBase + detail.TriCount > tile.DetailTris.Length)
                throw new InvalidDataException("Invalid ground navigation polygon");
            for (var t = 0; t < detail.TriCount; t++)
            {
                var tri = tile.DetailTris[detail.TriBase + t];
                if (tri.Length != 4) throw new InvalidDataException("Invalid navigation detail triangle");
                var indices = tri.Take(3).Select(v => VertexIndex(v, poly.Verts, poly.VertCount,
                    detail.VertBase, detail.VertCount, tile.Vertices.Length)).ToArray();
                if (indices.Distinct().Count() != 3) throw new InvalidDataException("Degenerate navigation triangle");
                triangles.Add(new(indices, (byte)(poly.AreaAndType & 63), poly.Flags, p));
            }
        }
        var cornerA = ToUnreal(header.BMin);
        var cornerB = ToUnreal(header.BMax);
        double[][] bounds = [Enumerable.Range(0, 3).Select(i => Math.Min(cornerA[i], cornerB[i])).ToArray(),
            Enumerable.Range(0, 3).Select(i => Math.Max(cornerA[i], cornerB[i])).ToArray()];
        return new([header.X, header.Y, header.Layer], bounds, vertices,
            triangles.ToArray(), tile.Polys, tile.OffMeshConnections, tile.OffMeshSegments);
    }
}
