using CUE4Parse.FileProvider;
using CUE4Parse.UE4.Assets.Exports.Component.StaticMesh;
using CUE4Parse.UE4.Objects.Core.Math;
using Newtonsoft.Json.Linq;

internal sealed class UnrealScene(Func<string, JArray> loadPackage)
{
    private readonly Dictionary<string, JArray> packages = new(StringComparer.OrdinalIgnoreCase);

    internal static JArray LoadExports(DefaultFileProvider provider, string path)
    {
        var result = new JArray();
        foreach (var export in provider.LoadPackage(path).GetExports())
        {
            var obj = JObject.FromObject(export);
            if (export is UInstancedStaticMeshComponent ism)
            {
                obj["instance_transforms"] = ism.PerInstanceSMData == null ? null : JArray.FromObject(ism.PerInstanceSMData);
                obj["instance_custom_data"] = ism.PerInstanceSMCustomData == null ? null : JArray.FromObject(ism.PerInstanceSMCustomData);
            }
            result.Add(obj);
        }
        return result;
    }

    internal JArray Package(string path)
    {
        if (!packages.TryGetValue(path, out var exports))
        {
            exports = loadPackage(path);
            packages.Add(path, exports);
        }
        return exports;
    }

    internal static string? PathOf(JToken? reference) => reference switch {
        JObject obj => (string?)obj["ObjectPath"] ?? (string?)obj["AssetPathName"],
        JValue { Type: JTokenType.String } value => value.Value<string>(),
        _ => null
    };

    internal JObject ReadPackage(string path)
    {
        var classes = Package(path).OfType<JObject>().Where(o => PathOf(o["ClassDefaultObject"]) != null).ToArray();
        if (classes.Length != 1) throw new InvalidDataException("Expected one generated class in blueprint package: " + path);
        return Read(new JValue(path + "." + classes[0]["Name"]!.Value<string>()));
    }

    internal JObject Resolve(JToken reference)
    {
        var path = PathOf(reference) ?? throw new InvalidDataException("Missing object path");
        var dot = path.LastIndexOf('.');
        if (dot < 1) throw new InvalidDataException("Expected a package and export: " + path);
        var exports = Package(path[..dot]);
        var name = path[(dot + 1)..];
        if (int.TryParse(name, out var index))
            return index >= 0 && index < exports.Count && exports[index] is JObject value
                ? value : throw new InvalidDataException("Export index outside package: " + path);
        return exports.OfType<JObject>().SingleOrDefault(o => (string?)o["Name"] == name)
            ?? throw new InvalidDataException("Missing named export: " + path);
    }

    private JObject Properties(JObject obj, HashSet<string>? seen = null)
    {
        seen ??= new(StringComparer.OrdinalIgnoreCase);
        var props = new JObject();
        var template = PathOf(obj["Template"]);
        if (template != null && !template.StartsWith("/Script/"))
        {
            if (!seen.Add(template)) throw new InvalidDataException("Component template cycle: " + template);
            props = Properties(Resolve(obj["Template"]!), seen);
        }
        if (obj["Properties"] is JObject own)
            props.Merge(own, new JsonMergeSettings { MergeArrayHandling = MergeArrayHandling.Replace, MergeNullValueHandling = MergeNullValueHandling.Merge });
        return props;
    }

    private JToken? NativeData(JObject obj, string field)
    {
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        while (obj[field] == null || obj[field]!.Type == JTokenType.Null)
        {
            var path = PathOf(obj["Template"]);
            if (path == null || path.StartsWith("/Script/")) return null;
            if (!seen.Add(path)) throw new InvalidDataException("Component template cycle: " + path);
            obj = Resolve(obj["Template"]!);
        }
        return obj[field];
    }

    private sealed record Component(string Name, string? Parent, string Type, string Source, JObject Properties, JObject Export);

    private static JArray LocalTransform(JObject props)
    {
        var rotation = props["RelativeRotation"]?.ToObject<FRotator>() ?? new FRotator(0, 0, 0);
        var location = props["RelativeLocation"]?.ToObject<FVector>() ?? new FVector(0, 0, 0);
        var scale = props["RelativeScale3D"]?.ToObject<FVector>() ?? new FVector(1, 1, 1);
        return JArray.FromObject(InstanceTransformConverter.Affine(new FTransform(rotation.Quaternion(), location, scale).ToMatrixWithScale()));
    }

    internal static JObject StaticMeshPart(string name, string source, string mesh, JToken? overrides) => new() {
        ["name"] = name, ["parent"] = null, ["type"] = "StaticMeshComponent", ["source"] = source, ["visible"] = true, ["mesh"] = mesh,
        ["location"] = JObject.FromObject(new { X = 0, Y = 0, Z = 0 }), ["rotation"] = JObject.FromObject(new { Pitch = 0, Yaw = 0, Roll = 0 }),
        ["scale"] = JObject.FromObject(new { X = 1, Y = 1, Z = 1 }), ["material_overrides"] = overrides?.DeepClone() ?? new JArray(),
        ["component_transform"] = LocalTransform(new JObject())
    };

    // TREE Forms have no blueprint: they name a foliage type whose instanced static mesh is the tree.
    internal JObject ReadFoliage(JToken foliage)
    {
        var props = Properties(Resolve(foliage));
        if (PathOf(props["Mesh"]) is not string mesh)
            throw new NotSupportedException("Foliage type has no instanced static mesh: " + PathOf(foliage));
        return new JObject { ["blueprint_chain"] = new JArray(), ["child_blueprints"] = new JArray(),
            ["components"] = new JArray(StaticMeshPart("Foliage", PathOf(foliage)!, mesh, props["OverrideMaterials"])),
            ["issues"] = new JArray(), ["notes"] = new JArray(), ["construction_script_executed"] = false };
    }

    internal JObject Read(JToken blueprint, JObject? instance = null, HashSet<string>? ancestors = null)
    {
        ancestors = ancestors == null ? new(StringComparer.OrdinalIgnoreCase) : new(ancestors, StringComparer.OrdinalIgnoreCase);
        if (!ancestors.Add(PathOf(blueprint) ?? throw new InvalidDataException("Missing blueprint path")))
            throw new InvalidDataException("Child actor blueprint cycle: " + PathOf(blueprint));
        var classes = new List<JObject>();
        var chain = new List<string>();
        JToken? current = blueprint;
        while (PathOf(current) is string path && !path.StartsWith("/Script/"))
        {
            if (chain.Contains(path, StringComparer.OrdinalIgnoreCase)) throw new InvalidDataException("Blueprint parent cycle: " + path);
            chain.Add(path);
            var cls = Resolve(current!);
            classes.Add(cls);
            current = cls["SuperStruct"] ?? cls["Super"];
        }
        if (classes.Count == 0) throw new NotSupportedException("Native actor construction is unavailable: " + PathOf(blueprint));
        classes.Reverse();
        var components = new Dictionary<string, Component>(StringComparer.Ordinal);
        var overrides = new Dictionary<string, JToken>(StringComparer.Ordinal);
        var defaults = new JObject();
        foreach (var cls in classes)
        {
            if (cls["ClassDefaultObject"] is JToken cdo)
                defaults = Properties(Resolve(cdo));
            var props = cls["Properties"];
            if (props?["InheritableComponentHandler"] is JToken handler)
                foreach (var record in Resolve(handler)["Properties"]?["Records"] ?? new JArray())
                {
                    var key = record["ComponentKey"]?["AssociatedGuid"]?.Value<string>()
                        ?? throw new InvalidDataException("Inherited component has no identity");
                    if (PathOf(record["ComponentTemplate"]) != null) overrides[key] = record["ComponentTemplate"]!;
                }
        }
        if (instance != null)
            defaults.Merge(Properties(instance), new JsonMergeSettings { MergeArrayHandling = MergeArrayHandling.Replace, MergeNullValueHandling = MergeNullValueHandling.Merge });
        var rootRef = defaults["RootComponent"];
        var rootName = PathOf(rootRef) == null ? null : (string?)Resolve(rootRef!)["Name"];
        foreach (var prop in defaults.Properties())
        {
            if (prop.Value is not JObject || PathOf(prop.Value) is not string path || path.StartsWith("/Script/")
                || !((string?)prop.Value["ObjectName"] ?? "").Split('\'')[0].EndsWith("Component")) continue;
            var obj = Resolve(prop.Value);
            var props = Properties(obj);
            var name = (string)obj["Name"]!;
            var parent = PathOf(props["AttachParent"]) != null ? (string?)Resolve(props["AttachParent"]!)["Name"] : null;
            components[name] = new(name, parent, (string)obj["Type"]!, path, props, obj);
        }
        var visited = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var issues = new JArray();
        var notes = new JArray();
        void Visit(JToken nodeRef, string? parent)
        {
            var path = PathOf(nodeRef) ?? throw new InvalidDataException("SCS node without a path");
            if (!visited.Add(path)) throw new InvalidDataException("Repeated SCS node: " + path);
            var props = Resolve(nodeRef)["Properties"] ?? throw new InvalidDataException("SCS node without properties");
            var name = (string?)props["InternalVariableName"] ?? throw new InvalidDataException("SCS node without a name");
            var template = overrides.GetValueOrDefault((string?)props["VariableGuid"] ?? "") ?? props["ComponentTemplate"]
                ?? throw new InvalidDataException("SCS node without a component");
            var attach = (string?)props["ParentComponentOrVariableName"];
            if (string.IsNullOrEmpty(attach) || attach == "None") attach = parent;
            if (PathOf(template) == null)
            {
                if (props["CookedComponentInstancingData"]?["bIsValid"]?.Value<bool>() == true)
                    issues.Add("Cooked component instancing without a template: " + name);
                return;
            }
            var obj = Resolve(template);
            var component = new Component(name, attach, (string)obj["Type"]!, PathOf(template)!, Properties(obj), obj);
            if (!components.TryAdd(name, component)) throw new InvalidDataException("Ambiguous component name: " + name);
            foreach (var child in props["ChildNodes"] ?? new JArray()) Visit(child, name);
        }
        foreach (var cls in classes)
            if (cls["Properties"]?["SimpleConstructionScript"] is JToken scs)
                foreach (var root in Resolve(scs)["Properties"]?["RootNodes"] ?? new JArray()) Visit(root, rootName);

        var result = new JArray();
        var childBlueprints = new JArray();
        foreach (var component in components.Values.OrderBy(c => c.Name, StringComparer.Ordinal))
        {
            var props = component.Properties;
            if (component.Parent != null && !components.ContainsKey(component.Parent))
                issues.Add("Missing parent " + component.Parent + " for " + component.Name);
            if (props["AttachSocketName"] is JToken socket && socket.Value<string>() is not (null or "" or "None"))
                issues.Add("Socket attachment requires skeleton/socket transform: " + component.Name);
            var visible = props["bVisible"]?.Value<bool>() != false && props["bHiddenInGame"]?.Value<bool>() != true
                && props["bIsEditorOnly"]?.Value<bool>() != true && defaults["bHidden"]?.Value<bool>() != true;
            var skeletal = PathOf(props["SkeletalMesh"]);
            // Lighting prefabs copy their StaticMesh variable into this empty component in the unexecuted construction script.
            var mesh = PathOf(props["StaticMesh"]) ?? skeletal
                ?? (component.Name == "StaticMesh_Component" && component.Type == "StaticMeshComponent" ? PathOf(defaults["StaticMesh"]) : null);
            var instanced = component.Type.Contains("InstancedStaticMesh");
            // Item blueprints carry a factory-generated Niagara slot with no system (or the NS_Empty debug system): it draws
            // nothing. A system-less slot in a blueprint with a NiagaraSystem default (prefab VFX) is filled at construction.
            var emptyEffect = component.Type == "NiagaraComponent" && (PathOf(props["Asset"]) is string effect
                ? effect.StartsWith("/Game/Art/FX/_Debug/NS_Empty.", StringComparison.OrdinalIgnoreCase)
                : !defaults.Properties().Any(p => p.Value is JObject o && ((string?)o["ObjectName"] ?? "").StartsWith("NiagaraSystem'")));
            // Whether a skeletal mesh at its reference pose, or a model without its particle effect, is acceptable depends
            // on the Form type, so both are marked here (skeletal, notes) and the importer decides.
            if (visible && !emptyEffect && component.Type is "NiagaraComponent" or "ParticleSystemComponent")
                notes.Add("Particle effect left out of the geometry: " + component.Name + " (" + component.Type + ")");
            if (visible && component.Type is "SplineMeshComponent" or "GeometryCollectionComponent" or "DecalComponent")
                issues.Add("Unsupported render component: " + component.Name + " (" + component.Type + ")");
            if (props["bAbsoluteLocation"]?.Value<bool>() == true || props["bAbsoluteRotation"]?.Value<bool>() == true
                || props["bAbsoluteScale"]?.Value<bool>() == true)
                issues.Add("Absolute component transform requires actor placement: " + component.Name);
            result.Add(new JObject {
                ["name"] = component.Name, ["parent"] = component.Parent, ["type"] = component.Type,
                ["source"] = component.Source, ["visible"] = visible, ["mesh"] = instanced ? null : mesh, ["skeletal"] = skeletal != null,
                ["location"] = props["RelativeLocation"]?.DeepClone() ?? JObject.FromObject(new { X = 0, Y = 0, Z = 0 }),
                ["rotation"] = props["RelativeRotation"]?.DeepClone() ?? JObject.FromObject(new { Pitch = 0, Yaw = 0, Roll = 0 }),
                ["scale"] = props["RelativeScale3D"]?.DeepClone() ?? JObject.FromObject(new { X = 1, Y = 1, Z = 1 }),
                ["material_overrides"] = props["OverrideMaterials"]?.DeepClone() ?? new JArray(),
                ["component_transform"] = LocalTransform(props),
                ["properties"] = props
            });
            if (instanced && mesh != null)
            {
                var instances = NativeData(component.Export, "instance_transforms") as JArray;
                if (visible && instances == null) issues.Add("Missing instance transforms: " + component.Name);
                if (visible && NativeData(component.Export, "instance_custom_data") is JArray { Count: > 0 })
                    issues.Add("Instance custom data requires a material recipe: " + component.Name);
                for (var i = 0; i < (instances?.Count ?? 0); i++)
                    result.Add(new JObject {
                        ["name"] = component.Name + "/instance_" + i, ["parent"] = component.Name,
                        ["type"] = "StaticMeshComponent", ["source"] = component.Source, ["visible"] = visible,
                        ["mesh"] = mesh, ["component_transform"] = instances![i].DeepClone(),
                        ["material_overrides"] = props["OverrideMaterials"]?.DeepClone() ?? new JArray()
                    });
            }
            if (component.Type == "ChildActorComponent" && PathOf(props["ChildActorClass"]) is string childClass)
            {
                var childInstance = PathOf(props["ChildActorTemplate"]) == null ? null : Resolve(props["ChildActorTemplate"]!);
                var child = Read(props["ChildActorClass"]!, childInstance, ancestors);
                childBlueprints.Add(new JObject { ["component"] = component.Name, ["class"] = childClass,
                    ["blueprint_chain"] = child["blueprint_chain"]!.DeepClone(), ["children"] = child["child_blueprints"]!.DeepClone() });
                foreach (var issue in child["issues"]!) issues.Add(component.Name + ": " + issue.Value<string>());
                foreach (var note in child["notes"]!) notes.Add(component.Name + ": " + note.Value<string>());
                foreach (var nested in child["components"]!.OfType<JObject>())
                {
                    nested["name"] = component.Name + "/" + (string)nested["name"]!;
                    nested["parent"] = (string?)nested["parent"] is string parent ? component.Name + "/" + parent : component.Name;
                    nested["visible"] = visible && nested["visible"]!.Value<bool>();
                    result.Add(nested);
                }
            }
        }
        // Flora blueprints assign their FullMesh default in the unexecuted construction script; their cooked mesh components are empty.
        if (PathOf(defaults["FullMesh"]) is string fullMesh && !result.Any(c => c["visible"]!.Value<bool>() && (string?)c["mesh"] != null))
            result.Add(StaticMeshPart("FullMesh", PathOf(blueprint)!, fullMesh, null));
        foreach (var component in components.Values)
        {
            var attachments = new HashSet<string>(StringComparer.Ordinal) { component.Name };
            var parent = component.Parent;
            while (parent != null && components.TryGetValue(parent, out var ancestor))
            {
                if (!attachments.Add(parent)) throw new InvalidDataException("Component attachment cycle: " + component.Name);
                parent = ancestor.Parent;
            }
        }
        return new JObject { ["blueprint_chain"] = new JArray(chain), ["child_blueprints"] = childBlueprints, ["components"] = result, ["issues"] = issues,
            ["notes"] = notes, ["construction_script_executed"] = false };
    }
}
