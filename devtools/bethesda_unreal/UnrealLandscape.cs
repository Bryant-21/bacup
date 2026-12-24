using System.Buffers.Binary;
using CUE4Parse.FileProvider;
using CUE4Parse.UE4.Assets.Exports;
using CUE4Parse.UE4.Assets.Exports.Component.Landscape;
using CUE4Parse.UE4.Assets.Exports.Texture;
using CUE4Parse.UE4.Objects.Core.Math;
using CUE4Parse.UE4.Objects.UObject;
using Newtonsoft.Json.Linq;

internal static class UnrealLandscape
{
    internal static JObject Describe(DefaultFileProvider provider, UObject? export)
    {
        var component = export as ULandscapeComponent ?? throw new InvalidDataException("Landscape has no native decoder");
        var props = JObject.FromObject(component)["Properties"] ?? throw new InvalidDataException("Landscape has no properties");
        var proxy = Load(provider, JObject.FromObject(component)["Outer"]);
        var proxyProps = JObject.FromObject(proxy)["Properties"] ?? throw new InvalidDataException("Landscape has no proxy");
        return JObject.FromObject(new {
            source = component.GetPathName(), size_quads = component.ComponentSizeQuads,
            section_base = new[] { component.SectionBaseX, component.SectionBaseY },
            local_to_unreal = WorldTransform(provider, component, new()), landscape_guid = proxyProps["LandscapeGuid"],
            material_instances = props["MaterialInstances"], cached_local_box = props["CachedLocalBox"],
            grass_types = (component.GrassData?.WeightOffsets ?? []).Keys.Select(g => g.Load()?.GetPathName()
                ?? throw new InvalidDataException("Unresolved landscape grass type")).ToArray()
        });
    }

    internal static object Read(DefaultFileProvider provider, string path, Dictionary<string, byte[]> files)
    {
        var package = provider.LoadPackage(path);
        var components = new List<object>();
        var grasses = new SortedDictionary<string, JObject>(StringComparer.Ordinal);
        var layerInfos = new SortedDictionary<string, JObject>(StringComparer.Ordinal);
        var materials = new SortedSet<string>(StringComparer.Ordinal);
        for (var i = 0; i < package.ExportMapLength; i++)
        {
            var entry = package.ResolvePackageIndex(new FPackageIndex(package, i + 1));
            if (entry?.Class?.Name.Text != "LandscapeComponent") continue;
            if (package.GetExport(i) is not ULandscapeComponent component)
                throw new InvalidDataException("Landscape export has no native decoder: " + entry.Name);
            var props = JObject.FromObject(component)["Properties"] ?? throw new InvalidDataException("No landscape properties");
            if (UnrealScene.PathOf(props["XYOffsetmapTexture"]) != null)
                throw new NotSupportedException("Landscape XY displacement requires displaced-grid conversion");
            var quads = component.ComponentSizeQuads;
            var subquads = component.SubsectionSizeQuads;
            if (quads < 1 || quads > 2048 || subquads < 1 || component.NumSubsections is not (1 or 2)
                || quads != subquads * component.NumSubsections)
                throw new InvalidDataException("Invalid landscape component dimensions");
            var side = quads + 1;
            var heightTexture = component.GetHeightmap() ?? throw new InvalidDataException("Missing landscape heightmap");
            var heights = ReadGrid(heightTexture, component.HeightmapScaleBias, quads, subquads, -1);
            var heightFile = Add(files, heights, "height");
            var normalX = ReadGrid(heightTexture, component.HeightmapScaleBias, quads, subquads, 2);
            var normalY = ReadGrid(heightTexture, component.HeightmapScaleBias, quads, subquads, 3);
            var normalBytes = new byte[side * side * 2];
            for (var p = 0; p < side * side; p++)
            {
                normalBytes[p * 2] = normalX[p];
                normalBytes[p * 2 + 1] = normalY[p];
            }
            var normalFile = Add(files, normalBytes, "normal");
            var weights = component.GetWeightmapTextures();
            var layers = new List<object>();
            foreach (var allocation in props["WeightmapLayerAllocations"] ?? new JArray())
            {
                var layer = Load(provider, allocation["LayerInfo"]);
                var source = layer.GetPathName();
                var index = allocation["WeightmapTextureIndex"]?.Value<int>() ?? -1;
                var channel = allocation["WeightmapTextureChannel"]?.Value<int>() ?? -1;
                if (index < 0 || index >= weights.Length || channel < 0 || channel > 3)
                    throw new InvalidDataException("Landscape weight allocation exceeds its texture/channel");
                var pixels = ReadGrid(weights[index], component.WeightmapScaleBias, quads, subquads, channel);
                var layerObject = JObject.FromObject(layer);
                layerInfos.TryAdd(source, layerObject);
                layers.Add(new { source, layer_name = layerObject["Properties"]?["LayerName"]?.Value<string>() ?? layer.Name,
                    weights_file = Add(files, pixels, "weight") });
            }
            var grass = new List<object>();
            var grassData = component.GrassData ?? throw new InvalidDataException("Missing cooked landscape grass data");
            if (grassData.NumElements < 0 || (grassData.NumElements != 0 && grassData.NumElements != side * side))
                throw new InvalidDataException("Cooked grass grid differs from landscape grid");
            var cooked = grassData.HeightWeightData ?? [];
            var grassHeightsMatch = true;
            string? grassHeightFile = null;
            if (grassData.NumElements != 0)
            {
                if (cooked.Length < heights.Length) throw new InvalidDataException("Truncated cooked grass heights");
                grassHeightsMatch = cooked.AsSpan(0, heights.Length).SequenceEqual(heights);
                grassHeightFile = grassHeightsMatch ? heightFile : Add(files, cooked.AsSpan(0, heights.Length).ToArray(), "grass_height");
                foreach (var (reference, offset) in grassData.WeightOffsets ?? [])
                {
                    if (offset < heights.Length || offset > cooked.Length - side * side)
                        throw new InvalidDataException("Cooked grass weight offset exceeds its payload");
                    var definition = reference.Load() ?? throw new InvalidDataException("Missing cooked grass type");
                    var source = definition.GetPathName();
                    grasses.TryAdd(source, JObject.FromObject(definition));
                    grass.Add(new { source, weights_file = Add(files, cooked.AsSpan(offset, side * side).ToArray(), "grass") });
                }
            }
            foreach (var material in props["MaterialInstances"] ?? new JArray())
                materials.Add(UnrealScene.PathOf(material) ?? throw new InvalidDataException("Missing landscape material reference"));
            var proxy = Load(provider, JObject.FromObject(component)["Outer"]);
            var proxyProps = JObject.FromObject(proxy)["Properties"] ?? throw new InvalidDataException("No landscape proxy properties");
            var transform = WorldTransform(provider, component, new());
            var cachedBox = props["CachedLocalBox"] ?? throw new InvalidDataException("Landscape lacks its primitive bounds");
            var center = BoundsCenter(transform, cachedBox, props, proxyProps);
            var noScaling = RemoveScaling(transform);
            var root = Load(provider, proxyProps["RootComponent"]);
            var rootProperties = JObject.FromObject(root)["Properties"] ?? throw new InvalidDataException("Landscape proxy root lacks properties");
            var rootTransform = WorldTransform(provider, root, new());
            var rootRotation = RemoveScaling(rootTransform);
            var rootNoScale = Enumerable.Range(0, 3).Select(r => rootRotation[r].Append(rootTransform[r][3]).ToArray()).ToArray();
            components.Add(new { source = path + "." + i, landscape_guid = proxyProps["LandscapeGuid"],
                section_base = new[] { component.SectionBaseX, component.SectionBaseY }, size_quads = quads,
                local_to_unreal = transform, local_to_unreal_no_scaling = noScaling,
                layer_uv_origin = new[] { component.SectionBaseX, component.SectionBaseY }, layer_uv_scale = new[] { 1, 1 },
                primitive_bounds_center_unreal = center,
                heights = new { file = heightFile, encoding = "u16le", side },
                normals = new { file = normalFile, encoding = "unorm8_xy", side },
                cached_local_box = cachedBox,
                grass_placement = new { component_name = component.Name, proxy_name = proxy.Name,
                    proxy_root_to_unreal = rootTransform, proxy_root_to_unreal_no_scaling = rootNoScale,
                    proxy_root_draw_scale = rootProperties["RelativeScale3D"] ?? JObject.FromObject(new { X = 1, Y = 1, Z = 1 }),
                    landscape_section_offset = proxyProps["LandscapeSectionOffset"] ?? JObject.FromObject(new { X = 0, Y = 0 }) },
                layers, grass, grass_heights_match = grassHeightsMatch, grass_heights_file = grassHeightFile,
                material_instances = props["MaterialInstances"], nanite = proxyProps["bEnableNanite"]?.Value<bool>() ?? false });
        }
        if (components.Count == 0) throw new InvalidDataException("Package contains no native LandscapeComponent exports: " + path);
        return new { coordinate_space = "unreal-world", height_midpoint = 32768, height_scale = 1.0 / 128.0,
            components, layer_infos = layerInfos, grass_types = grasses, material_refs = materials,
            material_recipes = LandscapeMaterials.Read(provider, materials, files) };
    }

    internal static double[][] RemoveScaling(double[][] matrix)
    {
        var lengths = Enumerable.Range(0, 3).Select(c => Math.Sqrt(Enumerable.Range(0, 3).Sum(r => matrix[r][c] * matrix[r][c]))).ToArray();
        if (lengths.Any(v => !double.IsFinite(v) || v <= 0)) throw new InvalidDataException("Invalid landscape basis");
        return Enumerable.Range(0, 3).Select(r => Enumerable.Range(0, 3).Select(c => matrix[r][c] / lengths[c]).ToArray()).ToArray();
    }

    internal static double[] BoundsCenter(double[][] matrix, JToken bounds, JToken component, JToken proxy)
    {
        var center = new[] { "X", "Y", "Z" }.Select(axis =>
            ((bounds["Min"]?[axis]?.Value<double>() ?? throw new InvalidDataException("Missing landscape bounds"))
            + (bounds["Max"]?[axis]?.Value<double>() ?? throw new InvalidDataException("Missing landscape bounds"))) * 0.5).ToArray();
        var result = Enumerable.Range(0, 3).Select(r => matrix[r][3] + Enumerable.Range(0, 3).Sum(c => matrix[r][c] * center[c])).ToArray();
        foreach (var props in new[] { component, proxy })
            result[2] += ((props["PositiveZBoundsExtension"]?.Value<double>() ?? 0) - (props["NegativeZBoundsExtension"]?.Value<double>() ?? 0)) * 0.5;
        if (result.Any(v => !double.IsFinite(v))) throw new InvalidDataException("Non-finite landscape bounds");
        return result;
    }

    private static string Add(Dictionary<string, byte[]> files, byte[] bytes, string kind)
    {
        var name = $"{kind}_{files.Count:D5}.bin";
        files.Add(name, bytes);
        return name;
    }

    internal static UObject Load(DefaultFileProvider provider, JToken? reference)
    {
        var path = UnrealScene.PathOf(reference) ?? throw new InvalidDataException("Missing landscape object reference");
        var dot = path.LastIndexOf('.');
        if (dot < 1) throw new InvalidDataException("Landscape reference lacks an export: " + path);
        var package = provider.LoadPackage(path[..dot]);
        return (int.TryParse(path[(dot + 1)..], out var index) ? package.GetExport(index) : package.GetExport(path[(dot + 1)..]))
            ?? throw new InvalidDataException("Unresolved landscape reference: " + path);
    }

    private static double[][] WorldTransform(DefaultFileProvider provider, UObject component, HashSet<string> seen)
    {
        if (!seen.Add(component.GetPathName())) throw new InvalidDataException("Landscape transform cycle");
        var props = JObject.FromObject(component)["Properties"] ?? new JObject();
        if (new[] { "bAbsoluteLocation", "bAbsoluteRotation", "bAbsoluteScale" }.Any(k => props[k]?.Value<bool>() == true)
            || props["AttachSocketName"]?.Value<string>() is not (null or "" or "None"))
            throw new NotSupportedException("Landscape has an absolute or socket transform");
        var location = props["RelativeLocation"]?.ToObject<FVector>() ?? new FVector(0, 0, 0);
        var rotation = props["RelativeRotation"]?.ToObject<FRotator>() ?? new FRotator(0, 0, 0);
        var scale = props["RelativeScale3D"]?.ToObject<FVector>() ?? new FVector(1, 1, 1);
        var local = InstanceTransformConverter.Affine(new FTransform(rotation.Quaternion(), location, scale).ToMatrixWithScale())
            .Select(row => row.Select(v => (double)v).ToArray()).ToArray();
        if (UnrealScene.PathOf(props["AttachParent"]) == null) return local;
        var parent = WorldTransform(provider, Load(provider, props["AttachParent"]), seen);
        return Enumerable.Range(0, 3).Select(r => Enumerable.Range(0, 4)
            .Select(c => (c == 3 ? parent[r][3] : 0) + Enumerable.Range(0, 3).Sum(k => parent[r][k] * local[k][c])).ToArray()).ToArray();
    }

    private static byte[] ReadGrid(UTexture2D texture, FVector4 scaleBias, int quads, int subquads, int channel)
    {
        var mip = texture.GetMip(0) ?? throw new InvalidDataException("Missing landscape texture mip");
        if (texture.Format.ToString() != "PF_B8G8R8A8" || texture.SRGB || mip.SizeZ != 1)
            throw new NotSupportedException("Landscape maps require linear BGRA8: " + texture.GetPathName());
        var pixels = mip.BulkData?.Data ?? throw new InvalidDataException("Missing landscape texture pixels");
        var x = mip.SizeX * scaleBias.Z;
        var y = mip.SizeY * scaleBias.W;
        if (!float.IsFinite(x) || !float.IsFinite(y) || x < 0 || y < 0 || x > mip.SizeX || y > mip.SizeY)
            throw new InvalidDataException("Invalid landscape texture atlas offset");
        return UnpackGrid(pixels, mip.SizeX, mip.SizeY, (int)x, (int)y, quads, subquads, channel);
    }

    internal static byte[] UnpackGrid(byte[] bgra, int width, int height, int offsetX, int offsetY, int quads, int subquads, int channel)
    {
        if (width <= 0 || height <= 0 || width > 8192 || height > 8192 || bgra.Length != (long)width * height * 4
            || quads < 1 || subquads < 1 || quads % subquads != 0 || quads / subquads is not (1 or 2)
            || offsetX < 0 || offsetY < 0 || channel < -1 || channel > 3)
            throw new InvalidDataException("Invalid landscape grid buffers");
        var side = checked(quads + 1);
        var result = new byte[checked(side * side * (channel < 0 ? 2 : 1))];
        var channelOffset = channel < 0 ? 0 : new[] { 2, 1, 0, 3 }[channel];
        bool EqualPixel(int a, int b) => channel < 0
            ? bgra[a + 2] == bgra[b + 2] && bgra[a + 1] == bgra[b + 1]
            : bgra[a + channelOffset] == bgra[b + channelOffset];
        for (var y = 0; y < side; y++)
            for (var x = 0; x < side; x++)
            {
                var tx = offsetX + x + (x == 0 ? 0 : (x - 1) / subquads);
                var ty = offsetY + y + (y == 0 ? 0 : (y - 1) / subquads);
                if (tx >= width || ty >= height) throw new InvalidDataException("Landscape grid exceeds its texture atlas");
                var at = (ty * width + tx) * 4;
                if (quads != subquads && ((x == subquads && (tx + 1 >= width || !EqualPixel(at, at + 4)))
                    || (y == subquads && (ty + 1 >= height || !EqualPixel(at, at + width * 4)))))
                    throw new NotSupportedException("Landscape subsection duplicates disagree; cannot discard a distinct seam value");
                if (channel < 0) BinaryPrimitives.WriteUInt16LittleEndian(result.AsSpan((y * side + x) * 2), (ushort)(bgra[at + 2] * 256 + bgra[at + 1]));
                else result[y * side + x] = bgra[at + channelOffset];
            }
        return result;
    }
}
