using Newtonsoft.Json.Linq;

internal static class SelfTests
{
    internal static void Run()
    {
        LandscapeSelfTests.Run();
        LandscapeIndexSelfTests.Run();
        UnrealLocalization.SelfTest();
        NavigationSelfTests.Run();
        CompiledMaterialParametersSelfTests.Run();
        static JObject Ref(string path, string type = "SceneComponent") => new() { ["ObjectPath"] = path, ["ObjectName"] = type + "'Test'" };
        static JObject Export(string type, string name, JObject? props = null) => new() { ["Type"] = type, ["Name"] = name, ["Properties"] = props ?? new JObject() };
        static void Check(bool condition, string message) { if (!condition) throw new Exception(message); }
        Check(CUE4Parse.Globals.FatalObjectSerializationErrors, "Partial exports must fail deserialization");
        CUE4Parse.CUE4ParseLog.Log.Error(new InvalidDataException("test truncated shader"), "Failed to deserialize inline shader maps.");
        try { ShaderReadErrors.ThrowIfAny(); throw new Exception("Incomplete shader map accepted"); }
        catch (InvalidDataException error) { Check(error.Message.Contains("test truncated shader"), "Shader errors retain the cause"); }
        ShaderReadErrors.ThrowIfAny();
        MappingSelfTests.Run();
        var rawMatrix = new CUE4Parse.UE4.Objects.Core.Math.FMatrix(-2, 0, 0, 0, 0.25f, 3, 0, 0, 0, 0, 4, 0, 10, 20, 30, 1);
        var instanceMatrix = JArray.FromObject(new CUE4Parse.UE4.Assets.Exports.Component.StaticMesh.FInstancedStaticMeshInstanceData(rawMatrix));
        Check(instanceMatrix.SelectMany(row => row.Values<float>()).SequenceEqual(new float[] { -2, 0.25f, 0, 10, 0, 3, 0, 20, 0, 0, 4, 30 }), "Preserve mirrored, sheared and translated instance matrices");
        var decodedTile = VirtualTexture.DecodeBlocks([0, 248, 224, 7, 0, 0, 0, 0], "PF_DXT1", 4);
        Check(decodedTile.Length == 64 && Enumerable.Range(0, 16).All(i => decodedTile.AsSpan(i * 4, 4).SequenceEqual(new byte[] { 0, 0, 255, 255 })), "Virtual texture BC1 tile and BGRA layout");
        var tile = Enumerable.Range(0, 16).SelectMany(i => Enumerable.Repeat((byte)i, 4)).ToArray();
        var stitched = new byte[3 * 3 * 4];
        VirtualTexture.CopyTile(tile, 4, 1, stitched, 3, 3, 0, 0);
        VirtualTexture.CopyTile(tile, 4, 1, stitched, 3, 3, 2, 0);
        VirtualTexture.CopyTile(tile, 4, 1, stitched, 3, 3, 0, 2);
        VirtualTexture.CopyTile(tile, 4, 1, stitched, 3, 3, 2, 2);
        Check(Enumerable.Range(0, 9).Select(i => stitched[i * 4]).SequenceEqual(new byte[] { 5, 6, 5, 9, 10, 9, 5, 6, 5 }), "Virtual texture border removal and partial edge tiles");
        var upsampled = VirtualTexture.UpsampleParent(tile, 4, 0, 4, 1, 1, 0);
        Check(Enumerable.Range(0, 16).Select(i => upsampled[i * 4]).SequenceEqual(new byte[] { 2, 2, 3, 3, 2, 2, 3, 3, 6, 6, 7, 7, 6, 6, 7, 7 }), "Missing virtual texture tiles upsample their parent quadrant");
        try { VirtualTexture.DecodeBlocks(new byte[7], "PF_DXT1", 4); throw new Exception("Truncated virtual texture block accepted"); }
        catch (InvalidDataException) { }
        try { VirtualTexture.CopyTile(tile, 4, 1, stitched, 3, 3, 3, 0); throw new Exception("Out-of-bounds virtual texture tile accepted"); }
        catch (InvalidDataException) { }
        // Two stones of 6 finest triangles each; at error 2 each is a plain box, at error 9 both collapse into slivers.
        UnrealNanite.Level[] stones = [new(0, 2, 6, 60), new(0, 2, 6, 40), new(2, 9, 2, 59.6), new(2, 9, 2, 40), new(9, float.PositiveInfinity, 1, 30)];
        Check(UnrealNanite.ReplacementError(stones, 99) == null && UnrealNanite.ReplacementError(stones, 81) == null, "A stand-in that keeps its surface stays");
        Check(UnrealNanite.ReplacementError(stones, 30) == 2, "A collapsed stand-in gets the coarsest Nanite level that keeps the surface");
        UnrealNanite.Level[] heavy = [new(0, 1, 900_000, 100), new(1, 3, 60_000, 100), new(3, 8, 40_000, 90), new(8, float.PositiveInfinity, 500, 50)];
        Check(UnrealNanite.ReplacementError(heavy, 50) == 3, "A level that keeps the surface but is too heavy gives way to the finest that fits");
        static JObject Parameter(string name, int index, float value) => new() {
            ["ParameterInfo"] = new JObject { ["Name"] = name, ["Association"] = "EMaterialParameterAssociation::LayerParameter", ["Index"] = index }, ["ParameterValue"] = value };
        var materialParent = Export("MaterialInstanceConstant", "ParentMaterial", new() { ["ScalarParameterValues"] = new JArray(Parameter("Blend", 2, 1), Parameter("Blend", 3, 2)) });
        var materialChild = Export("MaterialInstanceConstant", "ChildMaterial", new() { ["ScalarParameterValues"] = new JArray(Parameter("blend", 2, 3)) });
        var scoped = MaterialParameters.Resolve(materialChild, new[] { materialParent });
        Check(scoped.Count == 2 && (float?)scoped.Single(p => (int?)p["index"] == 2)["value"] == 3
            && (float?)scoped.Single(p => (int?)p["index"] == 3)["value"] == 2, "Layer identity, inheritance and case-insensitive parameter names");
        Check(UnrealScene.PathOf(JValue.CreateNull()) == null, "Null source references");
        var parent = new JArray {
            Export("BlueprintGeneratedClass", "Parent_C", new() { ["SimpleConstructionScript"] = Ref("/Game/Parent.3") }),
            Export("Parent_C", "Default__Parent_C", new() { ["RootComponent"] = Ref("/Game/Parent.2"), ["Text"] = "Non-reference property" }),
            Export("SceneComponent", "Root", new() { ["RelativeLocation"] = JObject.FromObject(new { X = 2, Y = 3, Z = 4 }) }),
            Export("SimpleConstructionScript", "SCS", new() { ["RootNodes"] = new JArray(Ref("/Game/Parent.4")), ["DefaultSceneRootNode"] = Ref("/Game/Parent.6") }),
            Export("SCS_Node", "Node", new() { ["InternalVariableName"] = "Mesh", ["VariableGuid"] = "mesh-guid", ["ComponentTemplate"] = Ref("/Game/Parent.5") }),
            Export("StaticMeshComponent", "Mesh_GEN_VARIABLE", new() { ["StaticMesh"] = Ref("/Game/ActualMesh.0"), ["RelativeRotation"] = JObject.FromObject(new { Pitch = 0, Yaw = -90, Roll = 0 }) }),
            Export("SCS_Node", "Unused", new() { ["InternalVariableName"] = "Orphan", ["ComponentTemplate"] = Ref("/Game/Missing.0") })
        };
        parent[0]["ClassDefaultObject"] = Ref("/Game/Parent.1");
        parent[0]["SuperStruct"] = Ref("/Script/Engine");
        var child = new JArray {
            Export("BlueprintGeneratedClass", "Child_C", new() { ["InheritableComponentHandler"] = Ref("/Game/Child.2") }),
            Export("Child_C", "Default__Child_C"),
            Export("InheritableComponentHandler", "Handler", new() { ["Records"] = new JArray(new JObject {
                ["ComponentKey"] = new JObject { ["AssociatedGuid"] = "mesh-guid" }, ["ComponentTemplate"] = Ref("/Game/Child.3") }) }),
            Export("StaticMeshComponent", "Mesh_GEN_VARIABLE", new() { ["OverrideMaterials"] = new JArray(Ref("/Game/Material.0")),
                ["RelativeLocation"] = JObject.FromObject(new { X = 0, Y = 0, Z = 5 }) })
        };
        child[0]["Super"] = Ref("/Game/Parent.0");
        child[0]["ClassDefaultObject"] = Ref("/Game/Child.1");
        child[1]["Template"] = Ref("/Game/Parent.1");
        child[3]["Template"] = Ref("/Game/Parent.5");
        var packages = new Dictionary<string, JArray> { ["/Game/Parent"] = parent, ["/Game/Child"] = child };
        var resolver = new UnrealScene(p => packages[p]);
        var scene = resolver.Read(new JValue("/Game/Child.Child_C"));
        child[0]["Type"] = "VModdableBlueprintGeneratedClass";
        Check(JToken.DeepEquals(scene, resolver.ReadPackage("/Game/Child")), "Game-specific generated classes retain their blueprint scene");
        var mesh = scene["components"]!.Single(c => (string?)c["name"] == "Mesh");
        Check(scene["components"]!.Count() == 2 && !scene["issues"]!.HasValues, "Active component graph");
        Check((string?)mesh["parent"] == "Root" && (string?)mesh["mesh"] == "/Game/ActualMesh.0", "Inherited mesh and attachment");
        Check((int?)mesh["rotation"]?["Yaw"] == -90 && (int?)mesh["location"]?["Z"] == 5, "Inherited and overridden transforms");
        Check(Math.Abs(mesh["component_transform"]![0]![1]!.Value<float>() - 1) < 1e-5f
            && Math.Abs(mesh["component_transform"]![1]![0]!.Value<float>() + 1) < 1e-5f
            && mesh["component_transform"]![2]![3]!.Value<float>() == 5, "Unreal rotator handedness and local affine transform");
        Check(UnrealScene.PathOf(mesh["material_overrides"]?[0]) == "/Game/Material.0", "Material override");
        var leaf = new JArray {
            Export("BlueprintGeneratedClass", "Leaf_C", new() { ["SimpleConstructionScript"] = Ref("/Game/Leaf.2") }),
            Export("Leaf_C", "Default__Leaf_C"),
            Export("SimpleConstructionScript", "SCS", new() { ["RootNodes"] = new JArray(Ref("/Game/Leaf.3")) }),
            Export("SCS_Node", "Node", new() { ["InternalVariableName"] = "Mesh", ["ComponentTemplate"] = Ref("/Game/Parent.5") })
        };
        leaf[0]["ClassDefaultObject"] = Ref("/Game/Leaf.1");
        packages.Add("/Game/Leaf", leaf);
        parent.Add(Export("SCS_Node", "ChildNode", new() { ["InternalVariableName"] = "Child", ["ComponentTemplate"] = Ref("/Game/Parent.8") }));
        parent.Add(Export("ChildActorComponent", "Child_GEN_VARIABLE", new() { ["ChildActorClass"] = Ref("/Game/Leaf.0"),
            ["RelativeLocation"] = JObject.FromObject(new { X = 50, Y = 0, Z = 0 }) }));
        ((JArray)parent[3]["Properties"]!["RootNodes"]!).Add(Ref("/Game/Parent.7"));
        scene = resolver.Read(new JValue("/Game/Child.Child_C"));
        var nested = scene["components"]!.Single(c => (string?)c["name"] == "Child/Mesh");
        Check((string?)nested["parent"] == "Child" && (string?)nested["mesh"] == "/Game/ActualMesh.0", "Child actor graph and namespace");
        Check(scene["components"]!.Count() == 4 && !scene["issues"]!.HasValues, "Composite component graph");
        parent[5]["Type"] = "InstancedStaticMeshComponent";
        child[3]["Type"] = "InstancedStaticMeshComponent";
        parent[5]["instance_transforms"] = new JArray { instanceMatrix.DeepClone() };
        scene = resolver.Read(new JValue("/Game/Child.Child_C"));
        var placed = scene["components"]!.Single(c => (string?)c["name"] == "Mesh/instance_0");
        Check(JToken.DeepEquals(placed["component_transform"], instanceMatrix) && (string?)placed["parent"] == "Mesh"
            && (string?)placed["mesh"] == "/Game/ActualMesh.0" && !scene["issues"]!.HasValues,
            "Inherited instance matrices and component hierarchy");
        child[3]["instance_transforms"] = new JArray();
        scene = resolver.Read(new JValue("/Game/Child.Child_C"));
        Check(!scene["components"]!.Any(c => (string?)c["name"] == "Mesh/instance_0"), "Explicit empty instances override inherited data");
        child[3]["instance_transforms"] = null;
        parent[5]["instance_custom_data"] = new JArray(0.4f);
        scene = resolver.Read(new JValue("/Game/Child.Child_C"));
        Check(scene["issues"]!.Any(i => i.Value<string>()!.Contains("custom data")), "Instance material data cannot be discarded");
        parent[5]["instance_custom_data"] = null;
        parent[5]["Type"] = "StaticMeshComponent";
        child[3]["Type"] = "StaticMeshComponent";
        child[2]["Properties"]!["Records"]![0]!["ComponentTemplate"] = null;
        scene = resolver.Read(new JValue("/Game/Child.Child_C"));
        Check((int?)scene["components"]!.Single(c => (string?)c["name"] == "Mesh")["location"]?["Z"] == 0,
            "Null inherited override falls back to the original template");
        parent[4]["Properties"]!["ComponentTemplate"] = null;
        parent[4]["Properties"]!["ChildNodes"] = new JArray(Ref("/Game/Missing.0"));
        scene = resolver.Read(new JValue("/Game/Child.Child_C"));
        Check(!scene["issues"]!.HasValues && !scene["components"]!.Any(c => (string?)c["name"] == "Mesh"),
            "Null SCS templates skip their unexecuted children");
        parent[4]["Properties"]!["CookedComponentInstancingData"] = new JObject { ["bIsValid"] = true };
        scene = resolver.Read(new JValue("/Game/Child.Child_C"));
        Check(scene["issues"]!.Any(i => i.Value<string>()!.Contains("Cooked component")), "Cooked instancing requires decoding");
        parent[2]["Properties"]!["AttachParent"] = Ref("/Game/Parent.2");
        try { resolver.Read(new JValue("/Game/Child.Child_C")); throw new Exception("Attachment cycle accepted"); }
        catch (InvalidDataException error) { Check(error.Message.Contains("cycle"), "Expected cycle error"); }
        var flora = new JArray {
            Export("BlueprintGeneratedClass", "Flora_C", new() { ["SimpleConstructionScript"] = Ref("/Game/Flora.2") }),
            Export("Flora_C", "Default__Flora_C", new() { ["FullMesh"] = Ref("/Game/FloraMesh.2", "StaticMesh") }),
            Export("SimpleConstructionScript", "SCS", new() { ["RootNodes"] = new JArray(Ref("/Game/Flora.3"), Ref("/Game/Flora.5")) }),
            Export("SCS_Node", "Effect", new() { ["InternalVariableName"] = "Effect", ["ComponentTemplate"] = Ref("/Game/Flora.4") }),
            Export("NiagaraComponent", "Effect_GEN_VARIABLE", new() { ["Asset"] = Ref("/Game/Art/FX/_Debug/NS_Empty.2", "NiagaraSystem") }),
            Export("SCS_Node", "Pickable", new() { ["InternalVariableName"] = "Pickable", ["ComponentTemplate"] = Ref("/Game/Flora.6") }),
            Export("StaticMeshComponent", "Pickable_GEN_VARIABLE")
        };
        flora[0]["ClassDefaultObject"] = Ref("/Game/Flora.1");
        packages.Add("/Game/Flora", flora);
        scene = resolver.Read(new JValue("/Game/Flora.Flora_C"));
        Check(!scene["issues"]!.HasValues, "Empty item effect slots draw nothing");
        Check((string?)scene["components"]!.Single(c => (string?)c["name"] == "FullMesh")["mesh"] == "/Game/FloraMesh.2", "Flora FullMesh default stands in for the construction script");
        flora[4]["Properties"]!["Asset"] = Ref("/Game/Art/FX/Fire.2", "NiagaraSystem");
        flora[6]["Properties"]!["StaticMesh"] = Ref("/Game/Pickable.2", "StaticMesh");
        scene = resolver.Read(new JValue("/Game/Flora.Flora_C"));
        Check(!scene["issues"]!.HasValues && scene["notes"]!.Any(i => i.Value<string>()!.Contains("Effect")), "Authored effects are noted for the importer");
        Check(!scene["components"]!.Any(c => (string?)c["name"] == "FullMesh"), "Cooked meshes win over the FullMesh default");
        flora[6]["Type"] = "SkeletalMeshComponent";
        flora[6]["Properties"] = new JObject { ["SkeletalMesh"] = Ref("/Game/Bow.1", "SkeletalMesh") };
        scene = resolver.Read(new JValue("/Game/Flora.Flora_C"));
        var bow = scene["components"]!.Single(c => (string?)c["name"] == "Pickable");
        Check((string?)bow["mesh"] == "/Game/Bow.1" && bow["skeletal"]!.Value<bool>() && !scene["issues"]!.HasValues
            && !scene["components"]!.Single(c => (string?)c["name"] == "Effect")["skeletal"]!.Value<bool>(), "Skeletal meshes bind as marked mesh parts");
        flora[6]["Type"] = "StaticMeshComponent";
        ((JObject)flora[4]["Properties"]!).Remove("Asset");
        flora[1]["Properties"]!["VFX"] = Ref("/Game/Art/FX/Candle.2", "NiagaraSystem");
        flora[1]["Properties"]!["StaticMesh"] = Ref("/Game/Candle.2", "StaticMesh");
        flora[5]["Properties"]!["InternalVariableName"] = "StaticMesh_Component";
        flora[6]["Properties"] = new JObject();
        scene = resolver.Read(new JValue("/Game/Flora.Flora_C"));
        Check(scene["notes"]!.Any(i => i.Value<string>()!.Contains("Effect")), "Prefab VFX defaults fill system-less effect slots");
        Check((string?)scene["components"]!.Single(c => (string?)c["name"] == "StaticMesh_Component")["mesh"] == "/Game/Candle.2", "Prefab StaticMesh default fills its mesh component");
        packages.Add("/Game/FT_Tree", new JArray(Export("FoliageType_InstancedStaticMesh", "FT_Tree", new() { ["Mesh"] = Ref("/Game/TreeMesh.2", "StaticMesh") })));
        var tree = resolver.ReadFoliage(new JObject { ["AssetPathName"] = "/Game/FT_Tree.FT_Tree" });
        Check(!tree["issues"]!.HasValues && (string?)tree["components"]![0]!["mesh"] == "/Game/TreeMesh.2", "TREE foliage types bind their static mesh");
        var request = Newtonsoft.Json.JsonConvert.DeserializeObject<ExportRequest>("""{"schema":1,"paks":"p","usmap":"u","engine":"GAME_UE5_3","operation":"material","package":"x","output":"o"}""")!;
        Check(!request.Metadata && request.SourceStamp == null && request.TextureStore == null, "One-shot requests keep texture payloads and no cache fields");
        var planning = Newtonsoft.Json.JsonConvert.DeserializeObject<ExportRequest>("""{"schema":1,"paks":"p","usmap":"u","engine":"GAME_UE5_3","operation":"material","package":"x","output":"o","metadata":true,"texture_store":"t","source_stamp":{"a":1}}""")!;
        Check(planning.Metadata && planning.TextureStore == "t" && planning.SourceStamp?["a"]?.Value<int>() == 1, "Pool request fields bind by their snake_case names");
        Console.WriteLine("Unreal scene self-tests passed");
    }
}
