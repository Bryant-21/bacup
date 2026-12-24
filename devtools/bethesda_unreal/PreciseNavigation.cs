using CUE4Parse.UE4.Assets.Exports;
using CUE4Parse.UE4.Assets.Exports.NavigationSystem;
using CUE4Parse.UE4.Assets.Exports.NavigationSystem.Detour;
using CUE4Parse.UE4.Assets.Readers;
using CUE4Parse.UE4.Objects.NavigationSystem.NavMesh;
using CUE4Parse.UE4.Readers;
using CUE4Parse.UE4.Versions;

internal static class PreciseNavigation
{
    internal static ENavMeshVersion ReadVersion(FArchive archive)
    {
        archive.CheckReadSize(sizeof(int));
        var version = archive.Read<ENavMeshVersion>();
        if (archive.Game != EGame.GAME_UE5_3 || (int)version != 26
            || archive.Ver < EUnrealEngineObjectUE5Version.LARGE_WORLD_COORDINATES)
            throw new NotSupportedException("Unverified navigation coordinate layout: " + version);
        return version;
    }

    internal static double[] ReadPoint(FArchive archive)
    {
        archive.CheckReadSize(3 * sizeof(double));
        var x = archive.Read<double>();
        var y = archive.Read<double>();
        var z = archive.Read<double>();
        double[] point = [-x, -z, y];
        if (point.Any(v => !double.IsFinite(v))) throw new InvalidDataException("Non-finite navigation coordinate");
        return point;
    }

    internal static UnrealNavigation.Tile ReadTile(FArchive archive, ENavMeshVersion version)
    {
        var start = archive.Position;
        var source = new FRecastTileData(archive, version);
        var end = archive.Position;
        var tile = source.Tile ?? throw new InvalidDataException("Missing cooked navigation tile");
        if (!source.IsValid) throw new InvalidDataException("Invalid cooked navigation tile");

        // CUE4Parse's FVector truncates world-space doubles before the target transform.
        archive.Position = start;
        archive.Read<int>();
        var sizes = new FDetourTileSizeInfo(archive);
        _ = new DetourMeshHeader(archive, version);
        var vertices = archive.ReadArray(sizes.VertCount, () => ReadPoint(archive)).ToList();
        for (var i = 0; i < sizes.PolyCount; i++) _ = new DetourPoly(archive);
        for (var i = 0; i < sizes.DetailMeshCount; i++) _ = new DetourPolyDetail(archive);
        vertices.AddRange(archive.ReadArray(sizes.DetailVertCount, () => ReadPoint(archive)));
        if (archive.Position > end) throw new InvalidDataException("Navigation coordinates exceed tile payload");
        archive.Position = end;
        var rounded = tile.Vertices.Concat(tile.DetailVertices).Select(UnrealNavigation.ToUnreal).ToArray();
        for (var i = 0; i < vertices.Count; i++)
            for (var axis = 0; axis < 3; axis++)
                if ((float)vertices[i][axis] != rounded[i][axis])
                    throw new InvalidDataException("Navigation coordinate decoder disagrees with tile layout");
        return UnrealNavigation.Normalize(tile, vertices.ToArray());
    }

    internal static void CheckEnd(FArchive archive, long end, long validPos)
    {
        if (end > validPos || archive.Position != end)
            throw new InvalidDataException("Navigation payload length mismatch");
    }
}

internal sealed class PreciseNavigationChunk : UObject
{
    public UnrealNavigation.Tile[] Tiles = [];

    public override void Deserialize(FAssetArchive archive, long validPos)
    {
        base.Deserialize(archive, validPos);
        var version = PreciseNavigation.ReadVersion(archive);
        var sizeStart = archive.Position;
        var size = archive.Read<long>();
        if (size < 12 || size > validPos - sizeStart)
            throw new InvalidDataException("Invalid navigation chunk length");
        var end = sizeStart + size;
        var count = archive.Read<int>();
        if (count < 0 || count > (end - archive.Position) / sizeof(int))
            throw new InvalidDataException("Invalid navigation tile count");
        Tiles = archive.ReadArray(count, () => PreciseNavigation.ReadTile(archive, version));
        PreciseNavigation.CheckEnd(archive, end, validPos);
    }
}

internal sealed class PreciseNavigationOwner : ANavigationData
{
    public UnrealNavigation.Tile[] Tiles = [];
    public object? Parameters;

    public override void Deserialize(FAssetArchive archive, long validPos)
    {
        base.Deserialize(archive, validPos);
        var version = PreciseNavigation.ReadVersion(archive);
        var sizeStart = archive.Position;
        var size = archive.Read<uint>();
        if (size < 4 || size > validPos - sizeStart)
            throw new InvalidDataException("Invalid navigation owner length");
        var end = sizeStart + size;
        if (size > 4)
        {
            var count = archive.Read<int>();
            if (count < 0 || count > (end - archive.Position) / sizeof(ulong))
                throw new InvalidDataException("Invalid navigation tile count");
            Parameters = new {
                Orig = archive.ReadArray<double>(3), TileWidth = archive.Read<double>(), TileHeight = archive.Read<double>(),
                MaxTiles = archive.Read<int>(), MaxPolys = archive.Read<int>(),
                WalkableHeight = archive.Read<double>(), WalkableRadius = archive.Read<double>(), WalkableClimb = archive.Read<double>(),
                ResolutionParams = archive.ReadArray(3, () => new { BvQuantFactor = archive.Read<double>() })
            };
            var tiles = new List<UnrealNavigation.Tile>();
            for (var i = 0; i < count; i++)
                if (archive.Read<ulong>() != ulong.MaxValue) tiles.Add(PreciseNavigation.ReadTile(archive, version));
            Tiles = tiles.ToArray();
        }
        PreciseNavigation.CheckEnd(archive, end, validPos);
    }
}
