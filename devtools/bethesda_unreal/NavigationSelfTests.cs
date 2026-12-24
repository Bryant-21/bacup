using CUE4Parse.UE4.Objects.Core.Math;
using CUE4Parse.UE4.Readers;
using CUE4Parse.UE4.Versions;

internal static class NavigationSelfTests
{
    internal static void Run()
    {
        if (!UnrealNavigation.ToUnreal(new FVector(12, 30, -8)).SequenceEqual(new double[] { -12, 8, 30 }))
            throw new Exception("Recast to Unreal axis mapping");
        ushort[] polygon = [8, 3, 5];
        if (UnrealNavigation.VertexIndex(1, polygon, 3, 4, 2, 10) != 3
            || UnrealNavigation.VertexIndex(4, polygon, 3, 4, 2, 10) != 15)
            throw new Exception("Detail triangle uses the polygon's local vertex range");
        try { UnrealNavigation.VertexIndex(5, polygon, 3, 4, 2, 10); throw new Exception("Out of range detail vertex accepted"); }
        catch (InvalidDataException) { }
        try { UnrealNavigation.ToUnreal(new FVector(float.NaN, 0, 0)); throw new Exception("Non-finite vertex accepted"); }
        catch (InvalidDataException) { }
        SourcePrecision();
    }

    private static void SourcePrecision()
    {
        double[][] source = [[-223620,13000,-202506.66666666666],[-223170,12960,-202373.33333333334],[-223000,13000,-202000]];
        double[] detail = [-223300.125,12980.333333333334,-202400.66666666666];
        using var bytes = new MemoryStream();
        using (var writer = new BinaryWriter(bytes, System.Text.Encoding.UTF8, true))
        {
            writer.Write(26);
            writer.Write(1024);
            foreach (ushort count in new ushort[] { 3,1,0,1,1,1,0,0,0,0 }) writer.Write(count);
            writer.Write((ushort)7);
            writer.Write(-88);
            writer.Write(-80);
            foreach (ushort count in new ushort[] { 0,1,3,0,1,1,1,0,0,1 }) writer.Write(count);
            writer.Write((byte)0);
            foreach (var value in source[0].Concat(source[2])) writer.Write(value);
            foreach (ushort count in new ushort[] { 0,0,0,0 }) writer.Write(count);
            foreach (var value in source.SelectMany(p => p)) writer.Write(value);
            writer.Write(uint.MaxValue);
            foreach (ushort index in new ushort[] { 0,1,2,0,0,0 }) writer.Write(index);
            foreach (ushort neighbor in new ushort[] { 0,0,0,0,0,0 }) writer.Write(neighbor);
            writer.Write((ushort)1);
            writer.Write((byte)3);
            writer.Write((byte)63);
            writer.Write((ushort)0);
            writer.Write((ushort)0);
            writer.Write((byte)1);
            writer.Write((byte)1);
            foreach (var value in detail) writer.Write(value);
            writer.Write(new byte[] { 0,1,3,21 });
            writer.Write((ushort)0);
            writer.Write(0);
        }
        using var archive = new FByteArchive("DoubleNavigation", bytes.ToArray(), new VersionContainer(EGame.GAME_UE5_3));
        var version = PreciseNavigation.ReadVersion(archive);
        var tile = PreciseNavigation.ReadTile(archive, version);
        var expected = source.Append(detail).Select(p => new double[] { -p[0],-p[2],p[1] }).ToArray();
        if (tile.vertices.Length != 4 || !tile.grid.SequenceEqual(new[] { -88,-80,0 })
            || !tile.vertices.Zip(expected).All(p => p.First.SequenceEqual(p.Second))
            || tile.vertices[0][1] == (double)(float)tile.vertices[0][1]
            || !tile.triangles.Single().vertices.SequenceEqual(new[] { 0,1,3 }))
            throw new Exception("Native navigation must preserve double precision and local detail indices");
        PreciseNavigation.CheckEnd(archive, archive.Length, archive.Length);
        try { PreciseNavigation.CheckEnd(archive, archive.Length + 1, archive.Length); throw new Exception("Navigation overrun accepted"); }
        catch (InvalidDataException) { }
        using var future = new FByteArchive("UnverifiedNavigation", BitConverter.GetBytes(27), new VersionContainer(EGame.GAME_UE5_3));
        try { PreciseNavigation.ReadVersion(future); throw new Exception("Unverified navigation layout accepted"); }
        catch (NotSupportedException) { }
        using var truncated = new FByteArchive("TruncatedNavigation", new byte[23]);
        try { PreciseNavigation.ReadPoint(truncated); throw new Exception("Truncated navigation coordinate accepted"); }
        catch (CUE4Parse.UE4.Exceptions.ParserException) { }
        using var nonFinite = new FByteArchive("InvalidNavigation", new[] { double.NaN,0,0 }.SelectMany(BitConverter.GetBytes).ToArray());
        try { PreciseNavigation.ReadPoint(nonFinite); throw new Exception("Non-finite navigation coordinate accepted"); }
        catch (InvalidDataException) { }
    }
}
