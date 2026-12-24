internal static class LandscapeSelfTests
{
    internal static void Run()
    {
        var pixels = new byte[8 * 8 * 4];
        for (var y = 0; y < 8; y++)
            for (var x = 0; x < 8; x++)
            {
                var at = (y * 8 + x) * 4;
                pixels[at] = (byte)((x == 4 ? 3 : x) + 70);
                pixels[at + 1] = (byte)(x == 4 ? 3 : x);
                pixels[at + 2] = (byte)(y == 4 ? 3 : y);
                pixels[at + 3] = 255;
            }
        var heights = UnrealLandscape.UnpackGrid(pixels, 8, 8, 1, 1, 4, 2, -1);
        var positions = new[] { 1, 2, 3, 5, 6 };
        for (var y = 0; y < 5; y++)
            for (var x = 0; x < 5; x++)
                if (System.Buffers.Binary.BinaryPrimitives.ReadUInt16LittleEndian(heights.AsSpan((y * 5 + x) * 2))
                    != positions[y] * 256 + positions[x])
                    throw new Exception("Landscape height order or subsection duplicate removal is incorrect");
        var red = UnrealLandscape.UnpackGrid(pixels, 8, 8, 1, 1, 4, 2, 0);
        var blue = UnrealLandscape.UnpackGrid(pixels, 8, 8, 1, 1, 4, 2, 2);
        var alpha = UnrealLandscape.UnpackGrid(pixels, 8, 8, 1, 1, 4, 2, 3);
        if (!red.AsSpan(0, 5).SequenceEqual(new byte[] { 1, 1, 1, 1, 1 })
            || !blue.AsSpan(0, 5).SequenceEqual(new byte[] { 71, 72, 73, 75, 76 }))
            throw new Exception("Landscape paint channel order is incorrect");
        if (alpha.Any(v => v != 255)) throw new Exception("Landscape normal Y channel order is incorrect");
        double[][] transform = [[0, -100, 0, 300], [100, 0, 0, 500], [0, 0, 200, -100]];
        var rotation = UnrealLandscape.RemoveScaling(transform);
        if (rotation[0][1] != -1 || rotation[1][0] != 1 || rotation[2][2] != 1)
            throw new Exception("Landscape normal transform retained scale");
        var bounds = Newtonsoft.Json.Linq.JObject.Parse("{\"Min\":{\"X\":0,\"Y\":0,\"Z\":-2},\"Max\":{\"X\":4,\"Y\":6,\"Z\":2}}");
        var component = Newtonsoft.Json.Linq.JObject.Parse("{\"PositiveZBoundsExtension\":10}");
        var proxy = Newtonsoft.Json.Linq.JObject.Parse("{\"NegativeZBoundsExtension\":4}");
        var center = UnrealLandscape.BoundsCenter(transform, bounds, component, proxy);
        if (!center.SequenceEqual(new double[] { 0, 700, -97 })) throw new Exception("Landscape primitive bounds center is incorrect");
        foreach (var action in new Action[] {
            () => UnrealLandscape.UnpackGrid(pixels[..^1], 8, 8, 1, 1, 4, 2, -1),
            () => UnrealLandscape.UnpackGrid(pixels, 8, 8, 4, 4, 4, 2, 0),
            () => UnrealLandscape.UnpackGrid(pixels, 8, 8, 0, 0, 5, 2, 0),
            () => UnrealLandscape.UnpackGrid(pixels, 8, 8, 0, 0, 4, 2, 4) })
        {
            try { action(); throw new Exception("Invalid landscape grid accepted"); }
            catch (InvalidDataException) { }
        }
        pixels[(1 * 8 + 4) * 4 + 1]++;
        try { UnrealLandscape.UnpackGrid(pixels, 8, 8, 1, 1, 4, 2, -1); throw new Exception("Distinct duplicated seam was discarded"); }
        catch (NotSupportedException) { }
    }
}
