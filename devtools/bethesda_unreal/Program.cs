using CUE4Parse.FileProvider;
using CUE4Parse.MappingsProvider.Usmap;
using CUE4Parse.UE4.Assets.Exports.Material;
using CUE4Parse.UE4.Assets.Exports.Texture;
using CUE4Parse.UE4.Versions;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;

CUE4Parse.Globals.FatalObjectSerializationErrors = true;
JsonConvert.DefaultSettings = () => new JsonSerializerSettings { Converters = { new InstanceTransformConverter() } };
ShaderReadErrors.Initialize();

if (args is ["--self-test"])
{
    SelfTests.Run();
    return;
}

if (args is ["--serve"])
{
    UnrealExport.Serve();
    return;
}

if (args.Length == 1)
{
    // One request is one asset: report its failure as a single line instead of an unhandled-exception crash dump.
    try { UnrealExport.Run(args[0]); }
    catch (Exception error) when (error is not OutOfMemoryException)
    {
        Console.Error.WriteLine("Export failed: " + UnrealExport.Describe(error));
        Environment.Exit(2);
    }
    return;
}

if (args.Length < 4)
    throw new ArgumentException("Usage: Extract <Paks directory> <mapping.usmap> list|dump|export <path fragment|package path> [output]");

using var provider = new DefaultFileProvider(args[0], SearchOption.TopDirectoryOnly,
    new VersionContainer(EGame.GAME_UE5_3), StringComparer.OrdinalIgnoreCase);
provider.Initialize();
provider.Mount();
provider.MappingsContainer = new FileUsmapTypeMappingsProvider(args[1]);
SourceMappings.Apply(provider.MappingsContainer.MappingsForGame ?? throw new InvalidDataException("Empty source mappings"), "oblivionremastered",
    Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(File.ReadAllBytes(args[1]))));

if (args[2] == "list")
{
    var paths = provider.Files.Keys.Where(p => p.Contains(args[3], StringComparison.OrdinalIgnoreCase))
        .OrderBy(p => p).ToArray();
    Console.WriteLine(JsonConvert.SerializeObject(new { total = paths.Length, paths = paths.Take(25) }, Formatting.Indented));
}
else if (args[2] == "dump")
{
    if (args.Length != 5) throw new ArgumentException("dump requires an output JSON path");
    var exports = UnrealScene.LoadExports(provider, args[3]);
    Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(args[4]))!);
    File.WriteAllText(args[4], JsonConvert.SerializeObject(exports, Formatting.Indented));
    Console.WriteLine("Exported metadata to " + args[4]);
}
else if (args[2] == "export")
{
    const string sample = "/Game/Art/Environment/dungeons/sewers/MIC_sewermanholecover01";
    if (args.Length != 5) throw new ArgumentException("export requires a new output directory");
    // shortcut: one inspected material only; widen after verifying cooked shader channel semantics.
    if (args[3] != sample) throw new NotSupportedException("Prototype export is limited to " + sample);
    if (Directory.Exists(args[4]) || File.Exists(args[4])) throw new IOException("Output already exists: " + args[4]);
    provider.ReadShaderMaps = true;
    var material = provider.LoadPackage(sample).GetExports().OfType<UMaterialInstanceConstant>().Single();
    var source = JObject.Parse(JsonConvert.SerializeObject(material));
    if (source["LoadedMaterialResources"] is not JArray { Count: > 0 } resources || resources.Any(r =>
        r["LoadedShaderMap"]?["Content"]?["MaterialCompilationOutput"]?["UniformExpressionSet"]?["UniformNumericParameters"] is not JArray numbers
        || !numbers.Any(p => (string?)p["ParameterInfo"]?["Name"] == "Metallic")))
        throw new NotSupportedException("The sample requires its verified scalar-metallic shader permutation");
    if ((string?) source["Properties"]?["Parent"]?["ObjectPath"] != "/Game/Materials/M_BaseMaterial.0")
        throw new NotSupportedException("Unexpected material parent");
    if (source["Properties"]?["BasePropertyOverrides"] is JObject overrides &&
        overrides.Properties().Any(p => p.Name.StartsWith("bOverride_") && p.Value.Value<bool>()))
        throw new NotSupportedException("Material base-property overrides require separate handling");
    var parent = material.Parent!.Load<UMaterial>();
    var parameters = new CMaterialParams2();
    material.GetParams(parameters, EMaterialDepth.AllLayersNoRef);
    if (parameters.BlendMode != EBlendMode.BLEND_Opaque)
        throw new NotSupportedException("Only opaque materials are supported");
    var textures = new Dictionary<string, object>();
    var payloads = new Dictionary<string, byte[]>();
    foreach (var (parameter, key, srgb) in new[] { ("BaseColor Map", "base_color", true), ("NNRM Map", "nnrm", false) })
    {
        var texture = material.TextureParameterValues.Single(p => p.Name == parameter).ParameterValue!.Load<UTexture2D>()
            ?? throw new InvalidDataException("Missing texture: " + parameter);
        var mip = texture.GetMip(0) ?? throw new InvalidDataException("Missing highest mip: " + texture.Name);
        if (mip.SizeZ != 1 || texture.SRGB != srgb)
            throw new NotSupportedException("Unexpected texture shape or color space: " + texture.Name);
        var mipCount = srgb ? texture.PlatformData.Mips.Length : 1;
        var bytes = Enumerable.Range(0, mipCount).SelectMany(i => texture.GetMip(i)?.BulkData?.Data
            ?? throw new InvalidDataException("Missing texture mip: " + texture.Name + " / " + i)).ToArray();
        payloads[key + ".bin"] = bytes;
        textures[key] = new { name = texture.Name, width = mip.SizeX, height = mip.SizeY,
            format = texture.Format.ToString(), srgb = texture.SRGB, mips = mipCount, file = key + ".bin", bytes = bytes.Length };
    }
    ShaderReadErrors.ThrowIfAny();
    Directory.CreateDirectory(args[4]);
    foreach (var (file, bytes) in payloads) File.WriteAllBytes(Path.Combine(args[4], file), bytes);
    File.WriteAllText(Path.Combine(args[4], "material.json"), source.ToString(Formatting.Indented));
    File.WriteAllText(Path.Combine(args[4], "parent.json"), JsonConvert.SerializeObject(parent, Formatting.Indented));
    File.WriteAllText(Path.Combine(args[4], "manifest.json"), JsonConvert.SerializeObject(new {
        schema = "bethesda-unreal-nnrm-v2", source = sample,
        metallic_range = new[] { parameters.Scalars["Metallic"], parameters.Scalars["Metallic"] },
        scalars = parameters.Scalars, colors = parameters.Colors, textures
    }, Formatting.Indented));
    Console.WriteLine("Exported material evidence and raw texture mips to " + args[4]);
}
else
    throw new ArgumentException("Unknown command: " + args[2]);
