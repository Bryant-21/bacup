using System.Security.Cryptography;
using CUE4Parse.FileProvider;
using CUE4Parse.MappingsProvider.Usmap;
using CUE4Parse.UE4.Assets.Exports.Material;
using CUE4Parse.UE4.Assets.Exports.StaticMesh;
using CUE4Parse.UE4.Assets.Exports.Texture;
using CUE4Parse.UE4.Versions;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

internal sealed record ExportRequest(int Schema, string Paks, string Usmap, string Engine,
    string Operation, string Package, string Output, string? Game = null,
    [property: JsonProperty("source_stamp")] JToken? SourceStamp = null,
    [property: JsonProperty("texture_store")] string? TextureStore = null,
    // Planning requests: material textures without pixels, meshes without geometry.
    [property: JsonProperty("metadata")] bool Metadata = false);

internal static class UnrealExport
{
    private sealed record Mounted(string Key, DefaultFileProvider Provider, string MappingHash, string? Compatibility);

    internal static void Run(string requestPath)
    {
        var request = Parse(File.ReadAllText(requestPath));
        var mounted = Mount(request);
        using (mounted.Provider) Export(request, mounted);
    }

    // One process mounts the archives once and answers one JSON request per stdin line with one JSON result line,
    // so a failed asset reports its error and the next request reuses the mounted provider.
    internal static void Serve()
    {
        var protocol = Console.Out;
        Console.SetOut(Console.Error);
        Mounted? mounted = null;
        string? line;
        while ((line = Console.In.ReadLine()) != null)
        {
            string? error = null;
            try
            {
                var request = Parse(line);
                if (mounted?.Key != MountKey(request))
                {
                    mounted?.Provider.Dispose();
                    mounted = null;
                    mounted = Mount(request);
                }
                Export(request, mounted);
            }
            catch (Exception failure) when (failure is not OutOfMemoryException)
            {
                error = Describe(failure);
            }
            protocol.WriteLine(JsonConvert.SerializeObject(new { ok = error == null, error }, Formatting.None));
            protocol.Flush();
        }
        mounted?.Provider.Dispose();
    }

    internal static string Describe(Exception error) => error.GetType().Name + ": " + error.Message
        + (error.GetBaseException() is var cause && cause != error ? " (cause: " + cause.Message + ")" : "");

    private static ExportRequest Parse(string json)
    {
        var request = JsonConvert.DeserializeObject<ExportRequest>(json)
            ?? throw new InvalidDataException("Missing export request");
        if (request.Schema != 1 || !Enum.TryParse<EGame>(request.Engine, out var engine) ||
            !Enum.IsDefined(engine) || !request.Engine.StartsWith("GAME_UE"))
            throw new InvalidDataException("Unsupported request schema or Unreal engine version");
        if (!Directory.Exists(request.Paks) || !File.Exists(request.Usmap))
            throw new FileNotFoundException("The archive directory and matching .usmap are required");
        if (request.Operation is not ("inventory" or "metadata" or "material" or "mesh" or "nanite-mesh" or "scene" or "oblivion-forms" or "landscape" or "landscape-index" or "landscape-catalog" or "localization" or "navigation" or "maps" or "skeleton" or "animation" or "skeletal-mesh" or "raw"))
            throw new InvalidDataException("Unknown export operation: " + request.Operation);
        var output = Path.GetFullPath(request.Output);
        if (Directory.Exists(output) || File.Exists(output))
            throw new IOException("Export output must be a new directory: " + output);
        var archives = Path.GetFullPath(request.Paks).TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar;
        if ((output + Path.DirectorySeparatorChar).StartsWith(archives, StringComparison.OrdinalIgnoreCase))
            throw new IOException("Output must be outside the source archives");
        return request;
    }

    private static string MountKey(ExportRequest request) => string.Join('|', request.Paks, request.Usmap, request.Engine, request.Game);

    private static Mounted Mount(ExportRequest request)
    {
        var provider = new DefaultFileProvider(request.Paks, SearchOption.TopDirectoryOnly,
            new VersionContainer(Enum.Parse<EGame>(request.Engine)), StringComparer.OrdinalIgnoreCase);
        try
        {
            provider.Initialize();
            provider.Mount();
            provider.MappingsContainer = new FileUsmapTypeMappingsProvider(request.Usmap);
            var mappingHash = Convert.ToHexString(SHA256.HashData(File.ReadAllBytes(request.Usmap)));
            var mappingCompatibility = SourceMappings.Apply(provider.MappingsContainer.MappingsForGame
                ?? throw new InvalidDataException("Empty source mappings"), request.Game, mappingHash);
            if (provider.Files.Count == 0) throw new InvalidDataException("No readable packages mounted");
            return new Mounted(MountKey(request), provider, mappingHash, mappingCompatibility);
        }
        catch { provider.Dispose(); throw; }
    }

    private static void Export(ExportRequest request, Mounted mounted)
    {
        var provider = mounted.Provider;
        var mappingHash = mounted.MappingHash;
        var mappingCompatibility = mounted.Compatibility;
        var output = Path.GetFullPath(request.Output);
        ShaderReadErrors.Clear();
        textureStore = request.TextureStore;
        texturePayloads = !request.Metadata;
        storedTextures.Clear();
        provider.ReadNaniteData = request is { Operation: "nanite-mesh" } or { Operation: "mesh", Metadata: false };
        provider.ReadShaderMaps = request.Operation is "material" or "landscape" or "landscape-catalog";
        object payload;
        var files = new Dictionary<string, byte[]>();
        switch (request.Operation)
        {
            case "inventory":
                payload = provider.Files.Keys.Where(p => p.EndsWith(".uasset", StringComparison.OrdinalIgnoreCase)
                    && p.Contains(request.Package, StringComparison.OrdinalIgnoreCase)).OrderBy(p => p, StringComparer.Ordinal).ToArray();
                break;
            case "material":
                payload = Material(provider, request.Package, files);
                break;
            case "mesh":
                payload = Mesh(provider, request.Package, request.Metadata);
                break;
            case "nanite-mesh":
                payload = UnrealNanite.Read(provider, request.Package, files);
                break;
            case "scene":
                var scene = new UnrealScene(p => UnrealScene.LoadExports(provider, p));
                payload = scene.ReadPackage(request.Package);
                break;
            case "landscape":
                payload = UnrealLandscape.Read(provider, request.Package, files);
                break;
            case "landscape-index":
                payload = LandscapeIndex.Read(provider, request.Package);
                break;
            case "landscape-catalog":
                var catalog = LandscapeIndex.Read(provider, request.Package, recursive: true);
                var landscapeMaterials = catalog["packages"]!.SelectMany(p => p["components"]!)
                    .SelectMany(c => c["material_instances"]!).Select(m => m["ObjectPath"]!.Value<string>()!)
                    .Distinct(StringComparer.Ordinal).OrderBy(p => p, StringComparer.Ordinal);
                catalog["material_recipes"] = LandscapeMaterials.Read(provider, landscapeMaterials, null);
                catalog["counts"]!["material_errors"] = catalog["material_recipes"]!.Count(r => r["error"] != null);
                var grassTypes = new JObject();
                foreach (var grass in catalog["packages"]!.SelectMany(p => p["components"]!).SelectMany(c => c["grass_types"]!)
                    .Values<string>().Distinct(StringComparer.Ordinal).OrderBy(p => p, StringComparer.Ordinal))
                    grassTypes.Add(grass!, JObject.FromObject(UnrealLandscape.Load(provider, new JObject { ["ObjectPath"] = grass })));
                catalog["grass_types"] = grassTypes;
                payload = catalog;
                break;
            case "localization":
                payload = UnrealLocalization.Read(provider, request.Package);
                break;
            case "navigation":
                payload = UnrealNavigation.Read(provider, request.Package);
                break;
            case "maps":
                payload = provider.Files.Keys.Select(LandscapeIndex.PackagePath).OfType<string>().OrderBy(p => p, StringComparer.Ordinal).ToArray();
                break;
            case "skeleton":
                payload = UnrealAnimation.ReadSkeleton(provider, request.Package);
                break;
            case "animation":
                payload = UnrealAnimation.Read(provider, request.Package);
                break;
            case "skeletal-mesh":
                payload = UnrealAnimationMesh.Read(provider, request.Package);
                break;
            case "oblivion-forms":
                payload = OblivionForms.Read(provider, request.Package);
                break;
            case "raw":
                payload = Raw(provider, request.Package, output);
                break;
            default:
                payload = UnrealScene.LoadExports(provider, request.Package);
                break;
        }
        var manifest = new {
            schema = "bethesda-unreal-export-v1", operation = request.Operation, source = request.Package,
            engine = request.Engine, game = request.Game, usmap_sha256 = mappingHash, mapping_compatibility = mappingCompatibility,
            reader = typeof(DefaultFileProvider).Assembly.GetName().Version?.ToString(), source_stamp = request.SourceStamp, payload
        };
        ShaderReadErrors.ThrowIfAny();
        Directory.CreateDirectory(output);
        foreach (var (name, bytes) in files) File.WriteAllBytes(Path.Combine(output, name), bytes);
        foreach (var (name, stored) in storedTextures)
            if (!CreateHardLink(Path.Combine(output, name), stored, IntPtr.Zero)) File.Copy(stored, Path.Combine(output, name));
        using (var stream = File.CreateText(Path.Combine(output, "manifest.json")))
        using (var json = new JsonTextWriter(stream) { Formatting = request.SourceStamp == null ? Formatting.Indented : Formatting.None })
            JsonSerializer.CreateDefault().Serialize(json, manifest);
        Console.WriteLine("Exported " + request.Operation + ": " + output);
    }

    // Archive files as stored (Wwise .bnk/.wem), written as they are read: a voice set is gigabytes. The package is
    // '|'-separated archive paths: one naming a file (its last segment has an extension) is exact, else a prefix.
    // Each file keeps its archive path below the output.
    private static object Raw(DefaultFileProvider provider, string package, string output)
    {
        var wanted = package.Split('|', StringSplitOptions.RemoveEmptyEntries);
        var exact = wanted.Where(w => w[(w.LastIndexOf('/') + 1)..].Contains('.')).ToHashSet(StringComparer.OrdinalIgnoreCase);
        var prefixes = wanted.Where(w => !exact.Contains(w)).ToArray();
        var paths = provider.Files.Keys.Where(p => exact.Contains(p) || prefixes.Any(w => p.StartsWith(w, StringComparison.OrdinalIgnoreCase)))
            .OrderBy(p => p, StringComparer.Ordinal).ToArray();
        foreach (var path in paths)
        {
            var destination = Path.Combine(output, path.Replace('/', Path.DirectorySeparatorChar));
            Directory.CreateDirectory(Path.GetDirectoryName(destination)!);
            File.WriteAllBytes(destination, provider.SaveAsset(path));
        }
        return paths;
    }

    private static object Material(DefaultFileProvider provider, string package, Dictionary<string, byte[]> files)
    {
        // Engine fallbacks (/Engine/EngineMaterials/*) are base UMaterials, not instances; they export with no parent chain.
        var material = provider.LoadPackage(package).GetExports().OfType<UMaterialInterface>().Single();
        var parameters = new CMaterialParams2();
        material.GetParams(parameters, EMaterialDepth.AllLayersNoRef);
        var textures = new Dictionary<string, object>();
        var textureCache = new Dictionary<string, object>(StringComparer.OrdinalIgnoreCase);
        foreach (var (name, texture) in parameters.Textures.OrderBy(p => p.Key, StringComparer.Ordinal))
        {
            texture.TryLoad<UTexture2D>(out var texture2d);
            textures.Add(name, ExportTexture(texture2d, files, textureCache));
        }
        // Keep the cooked properties and parent chain: parameter names alone do not define shader semantics.
        var parents = new List<JToken>();
        var parent = (material as UMaterialInstanceConstant)?.Parent?.Load<UMaterialInterface>();
        var seen = new HashSet<string>(StringComparer.Ordinal);
        while (parent != null)
        {
            if (!seen.Add(parent.GetPathName())) throw new InvalidDataException("Material parent cycle");
            parents.Add(JToken.FromObject(parent));
            parent = (parent as UMaterialInstanceConstant)?.Parent?.Load<UMaterialInterface>();
        }
        var authored = JObject.FromObject(material);
        var scoped = MaterialParameters.Resolve(authored, parents);
        var compiled = CompiledMaterialParameters.Resolve(authored, parents, scoped);
        var scopedTextures = new JArray();
        UTexture2D? LoadTexture(JToken? reference)
        {
            var path = UnrealScene.PathOf(reference);
            UTexture2D? texture = null;
            if (path != null)
            {
                var dot = path.LastIndexOf('.');
                if (dot < 1) throw new InvalidDataException("Texture reference lacks an export: " + path);
                // Compiled defaults can name editor-plugin textures (SpeedTree wind noise) that were never cooked: report them unsupported.
                if (!provider.TryLoadPackage(path[..dot], out var texturePackage)) return null;
                var exports = texturePackage.GetExports().ToArray();
                var name = path[(dot + 1)..];
                if (int.TryParse(name, out var index))
                {
                    if (index < 0 || index >= exports.Length) throw new InvalidDataException("Texture export index out of bounds: " + path);
                    texture = exports[index] as UTexture2D;
                }
                else texture = exports.OfType<UTexture2D>().SingleOrDefault(t => t.Name == name);
            }
            return texture;
        }
        foreach (var parameter in scoped.Where(p => (string?)p["kind"] == "TextureParameterValues"))
        {
            var binding = (JObject)parameter.DeepClone();
            binding["texture"] = JObject.FromObject(ExportTexture(LoadTexture(parameter["value"]), files, textureCache));
            scopedTextures.Add(binding);
        }
        foreach (var quality in compiled)
            foreach (var parameter in quality["texture_parameters"]!)
                parameter["texture"] = JObject.FromObject(ExportTexture(LoadTexture(parameter["value"]), files, textureCache));
        return new { material = authored, parents, blend_mode = parameters.BlendMode.ToString(),
            scalars = parameters.Scalars, colors = parameters.Colors, switches = parameters.Switches, textures,
            scoped_parameters = scoped, scoped_textures = scopedTextures, compiled_parameters = compiled };
    }

    // Materials share textures: with a store, each texture is read once and every export hard-links its payload.
    private static string? textureStore;
    private static bool texturePayloads = true;
    private static readonly Dictionary<string, string> storedTextures = new();

    [System.Runtime.InteropServices.DllImport("kernel32.dll", CharSet = System.Runtime.InteropServices.CharSet.Unicode, SetLastError = true)]
    private static extern bool CreateHardLink(string link, string target, IntPtr security);

    private static void Publish(string path, Action<string> write)
    {
        var staged = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        write(staged);
        try { File.Move(staged, path); }
        catch (IOException) when (File.Exists(path)) { File.Delete(staged); }
    }

    internal static object ExportTexture(UTexture2D? texture, Dictionary<string, byte[]> files, Dictionary<string, object> cache)
    {
        if (texture == null) return new { status = "unsupported", reason = "Texture is not a readable 2D texture" };
        var source = texture.GetPathName();
        if (cache.TryGetValue(source, out var cached)) return cached;
        if (!texturePayloads)
        {
            var metadata = TextureMetadata(texture, source);
            cache.Add(source, metadata);
            return metadata;
        }
        var file = "texture_" + (files.Count + storedTextures.Count).ToString("D4") + ".bin";
        if (textureStore != null)
        {
            var key = Path.Combine(textureStore, Convert.ToHexString(SHA256.HashData(System.Text.Encoding.UTF8.GetBytes(source.ToLowerInvariant())))[..32]);
            if (!File.Exists(key + ".json"))
            {
                var staged = new Dictionary<string, byte[]>();
                var fresh = JObject.FromObject(ReadTexture(texture, source, "payload.bin", staged));
                Directory.CreateDirectory(textureStore);
                if (staged.TryGetValue("payload.bin", out var payload)) Publish(key + ".bin", path => File.WriteAllBytes(path, payload));
                Publish(key + ".json", path => File.WriteAllText(path, fresh.ToString(Formatting.None)));
            }
            var stored = JObject.Parse(File.ReadAllText(key + ".json"));
            if ((string?)stored["file"] != null)
            {
                stored["file"] = file;
                storedTextures.Add(file, key + ".bin");
            }
            cache.Add(source, stored);
            return stored;
        }
        var descriptor = ReadTexture(texture, source, file, files);
        cache.Add(source, descriptor);
        return descriptor;
    }

    // Planning only needs each texture's status and colour space: the same checks as ReadTexture without copying,
    // hashing or writing pixels, which made planning write every texture of every candidate material.
    private static object TextureMetadata(UTexture2D texture, string source)
    {
        var top = texture.GetMip(0);
        if (top == null)
        {
            try
            {
                VirtualTexture.ReadTopMip(texture, out var width, out var height, decode: false);
                return new { status = "exported", source, width, height, mips = 1, format = "PF_B8G8R8A8", srgb = texture.SRGB, virtual_texture = true,
                    udim_tiles = VirtualTexture.UdimTiles(texture) };
            }
            catch (NotSupportedException error) { return new { source, status = "unsupported", reason = error.Message }; }
        }
        if (top.SizeZ != 1) throw new NotSupportedException("Volume texture: " + source);
        var mips = texture.PlatformData.Mips.Length;
        for (var i = 0; i < mips; i++)
            if (texture.GetMip(i)?.BulkData == null) throw new InvalidDataException("Missing mip " + i + ": " + source);
        return new { status = "exported", source, width = top.SizeX, height = top.SizeY, mips, format = texture.Format.ToString(), srgb = texture.SRGB };
    }

    private static object ReadTexture(UTexture2D texture, string source, string file, Dictionary<string, byte[]> files)
    {
        var top = texture.GetMip(0);
        object descriptor;
        if (top == null)
        {
            try
            {
                var pixels = VirtualTexture.ReadTopMip(texture, out var width, out var height);
                files.Add(file, pixels);
                descriptor = new { status = "exported", source, width, height, mips = 1, format = "PF_B8G8R8A8",
                    srgb = texture.SRGB, file, bytes = pixels.Length, sha256 = Convert.ToHexString(SHA256.HashData(pixels)), virtual_texture = true,
                    udim_tiles = VirtualTexture.UdimTiles(texture) };
            }
            catch (NotSupportedException error) { descriptor = new { source, status = "unsupported", reason = error.Message }; }
        }
        else
        {
            if (top.SizeZ != 1) throw new NotSupportedException("Volume texture: " + source);
            var mips = texture.PlatformData.Mips.Length;
            var bytes = Enumerable.Range(0, mips).SelectMany(i => texture.GetMip(i)?.BulkData?.Data
                ?? throw new InvalidDataException("Missing mip " + i + ": " + source)).ToArray();
            files.Add(file, bytes);
            descriptor = new { status = "exported", source, width = top.SizeX, height = top.SizeY, mips,
                format = texture.Format.ToString(), srgb = texture.SRGB, file, bytes = bytes.Length, sha256 = Convert.ToHexString(SHA256.HashData(bytes)) };
        }
        return descriptor;
    }

    private static object Mesh(DefaultFileProvider provider, string package, bool metadata)
    {
        var mesh = provider.LoadPackage(package).GetExports().OfType<UStaticMesh>().SingleOrDefault();
        if (mesh == null) return UnrealAnimationMesh.ReferencePose(provider, package, metadata);
        var lods = mesh.RenderData?.LODs ?? throw new InvalidDataException("No render data: " + package);
        var lod = lods.FirstOrDefault() ?? throw new InvalidDataException("No LOD0: " + package);
        if (lod.SkipLod) throw new NotSupportedException("LOD0 render buffers are unavailable: " + package);
        var positions = lod.PositionVertexBuffer!.Verts;
        var vertices = lod.VertexBuffer!.UV;
        var indices = lod.IndexBuffer!.Buffer!;
        if (positions.Length == 0 || vertices.Length != positions.Length || indices.Length % 3 != 0
            || indices.Any(i => i >= positions.Length))
            throw new InvalidDataException("Invalid mesh buffers: " + package);
        if (metadata)
            return new { coordinate_space = "unreal-local", lod = 0, sections = lod.Sections,
                materials = mesh.Materials.Select(m => m?.Load<UMaterialInterface>()?.GetPathName()) };
        var area = Enumerable.Range(0, indices.Length / 3).Sum(i =>
            UnrealNanite.TriangleArea(positions[indices[i * 3]], positions[indices[i * 3 + 1]], positions[indices[i * 3 + 2]]));
        if (UnrealNanite.Replacement(mesh, area, lod.VertexBuffer.NumTexCoords, lod.ColorVertexBuffer?.Data.Length > 0, package) is { } detailed)
            return detailed;
        return new {
            mesh = JToken.FromObject(mesh), coordinate_space = "unreal-local", lod = 0,
            positions = positions.Select(v => new[] { v.X, v.Y, v.Z }),
            normals = vertices.Select(v => new[] { v.Normal[2].X, v.Normal[2].Y, v.Normal[2].Z }),
            tangents = vertices.Select(v => new[] { v.Normal[0].X, v.Normal[0].Y, v.Normal[0].Z, v.Normal[2].W }),
            vertex_colors = lod.ColorVertexBuffer?.Data.Select(c => new[] { c.R, c.G, c.B, c.A }).ToArray() ?? [],
            uv_sets = Enumerable.Range(0, lod.VertexBuffer.NumTexCoords).Select(i => vertices.Select(v => new[] { v.UV[i].U, v.UV[i].V })),
            indices, sections = lod.Sections,
            materials = mesh.Materials.Select(m => m?.Load<UMaterialInterface>()?.GetPathName())
        };
    }
}
