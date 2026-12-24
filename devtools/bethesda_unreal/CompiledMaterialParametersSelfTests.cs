using Newtonsoft.Json.Linq;

internal static class CompiledMaterialParametersSelfTests
{
    internal static void Run()
    {
        var parent = JObject.Parse("""
        {"Name":"Parent","CachedExpressionData":{"ReferencedTextures":[{"ObjectPath":"/ParentTexture.0"}]},
         "LoadedMaterialResources":[{"LoadedShaderMap":{"ShaderMapId":{"QualityLevel":"High"},"Content":{"MaterialCompilationOutput":{"UniformExpressionSet":{
           "UniformNumericParameters":[{"ParameterInfo":{"Name":"Amount","Association":"LayerParameter","Index":0},"ParameterType":"Scalar","Value":1.0},
             {"ParameterInfo":{"Name":"Amount","Association":"LayerParameter","Index":1},"ParameterType":"Scalar","Value":2.0}],
           "UniformTextureParameters":[[{"ParameterInfo":{"Name":"Map","Association":"LayerParameter","Index":0},"TextureIndex":0}]]}}}}}]}
        """);
        var child = JObject.Parse("""{"CachedExpressionData":{"ReferencedTextures":[{"ObjectPath":"/WrongRootTexture.0"}]}}""");
        var scoped = JArray.Parse("""
        [{"kind":"ScalarParameterValues","name":"Amount","association":"EMaterialParameterAssociation::LayerParameter","index":1,"value":9.0},
         {"kind":"TextureParameterValues","name":"Map","association":"EMaterialParameterAssociation::LayerParameter","index":0,"value":{"ObjectPath":"/ChildTexture.0"}}]
        """);
        var result = Resolve(child, parent, scoped);
        Check(result["numeric_parameters"]![0]!["Value"]!.Value<double>() == 1, "Scope 0 default");
        Check(result["numeric_parameters"]![1]!["Value"]!.Value<double>() == 9, "Scope 1 override");
        Check(result["texture_parameters"]![0]!["value"]!["ObjectPath"]!.Value<string>() == "/ChildTexture.0", "Child override");
        result = Resolve(child, parent, new JArray());
        Check(result["texture_parameters"]![0]!["value"]!["ObjectPath"]!.Value<string>() == "/ParentTexture.0", "Resource owner cache");
        var resourceOwner = (JObject)parent.DeepClone();
        resourceOwner["Name"] = "ResourceOwner";
        resourceOwner.Remove("CachedExpressionData");
        result = (JObject)CompiledMaterialParameters.Resolve(child, new[] { resourceOwner, parent }, new JArray())[0]!;
        Check(result["texture_parameters"]![0]!["value"]!["ObjectPath"]!.Value<string>() == "/ParentTexture.0", "Inherited resource owner cache");
        Check(result["texture_cache_owner"]!.Value<string>() == "Parent", "Inherited cache provenance");
        resourceOwner["CachedExpressionData"] = new JObject();
        try { CompiledMaterialParameters.Resolve(child, new[] { resourceOwner, parent }, scoped); throw new Exception("Malformed cache skipped"); }
        catch (InvalidDataException) { }
        parent.SelectToken("LoadedMaterialResources[0].LoadedShaderMap.Content.MaterialCompilationOutput.UniformExpressionSet.UniformTextureParameters[0][0]")!["TextureIndex"] = 1;
        try { Resolve(child, parent, scoped); throw new Exception("Malformed texture index accepted"); }
        catch (InvalidDataException) { }
        parent.SelectToken("LoadedMaterialResources[0].LoadedShaderMap.Content.MaterialCompilationOutput.UniformExpressionSet")!["UniformNumericParameters"] = "unsupported reader mapping";
        try { Resolve(child, parent, scoped); throw new Exception("Incompatible mapping accepted"); }
        catch (InvalidDataException) { }
    }

    internal static string ValidateFixture(string path)
    {
        var payload = JObject.Parse(File.ReadAllText(path))["payload"]!;
        var material = (JObject)payload["material"]!;
        var parents = ((JArray)payload["parents"]!).ToArray();
        var result = CompiledMaterialParameters.Resolve(material, parents, MaterialParameters.Resolve(material, parents));
        Check(result.Count == 3, "Fixture quality count");
        return Path.GetFileName(Path.GetDirectoryName(path)) + ": " + string.Join(", ", result.Select(q =>
            $"{q["shader_map_id"]!["QualityLevel"]}: {q["numeric_parameters"]!.Count()} numeric / {q["texture_parameters"]!.Count()} textures"));
    }

    static JObject Resolve(JObject child, JObject parent, JArray scoped) =>
        (JObject)CompiledMaterialParameters.Resolve(child, new[] { parent }, scoped)[0]!;
    static void Check(bool valid, string message) { if (!valid) throw new Exception(message); }
}
