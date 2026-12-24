using CUE4Parse.FileProvider;
using CUE4Parse.UE4.Assets.Exports.Animation;
using CUE4Parse.UE4.Assets.Exports.SkeletalMesh;
using CUE4Parse_Conversion.Dto;
using CUE4Parse_Conversion.Options;

internal static class UnrealAnimationMesh
{
    internal static object Read(DefaultFileProvider provider, string path) => Lod0(provider, path, (mesh, decoded, lod) =>
    {
        var skeleton = mesh.Skeleton.Load<USkeleton>()
            ?? throw new InvalidDataException("Skeletal mesh has no source skeleton");
        return new
        {
            schema = "unreal-skeletal-mesh-v1", coordinate_space = "unreal-local", source = mesh.GetPathName(),
            skeleton_source = skeleton.GetPathName(),
            bones = UnrealAnimation.Bones(mesh.ReferenceSkeleton),
            positions = lod.Vertices.Select(v => new[] { v.Position.X, v.Position.Y, v.Position.Z }).ToArray(),
            normals = lod.Vertices.Select(v => new[] { v.Normal.X, v.Normal.Y, v.Normal.Z }).ToArray(),
            tangents = lod.Vertices.Select(v => new[] { v.Tangent.X, v.Tangent.Y, v.Tangent.Z, v.Normal.W }).ToArray(),
            uv_sets = UvSets(lod),
            vertex_colors = (lod.VertexColors ?? []).Select(set => new { name = set.Name,
                colors = set.Colors.Select(c => new[] { c.R, c.G, c.B, c.A }).ToArray() }).ToArray(),
            influences = lod.Vertices.Select(v => v.Influences.Where(i => i.Weight != 0)
                .Select(i => new { bone = i.Bone, weight = i.Weight }).ToArray()).ToArray(),
            indices = lod.Indices,
            sections = lod.Sections.Select(s => new { material_index = s.MaterialIndex, first_index = s.FirstIndex,
                num_triangles = s.NumFaces }).ToArray(),
            materials = decoded.Materials.Select(m => new { slot_name = m.SlotName, source = m.Material?.ResolvedObject?.GetPathName() }).ToArray(),
            morph_targets = decoded.MorphTargets?.Select(p => p.ResolvedObject?.GetPathName()).ToArray() ?? [],
            physics_asset = decoded.PhysicsAsset?.ResolvedObject?.GetPathName(),
        };
    });

    // Static models (weapons) take a skeletal mesh as its bind-pose LOD0 in the "mesh" export schema: the skin
    // buffers already hold reference-pose positions in component space, so the bones are not needed.
    internal static object ReferencePose(DefaultFileProvider provider, string path, bool metadata) => Lod0(provider, path, (mesh, decoded, lod) =>
    {
        var sections = lod.Sections.Select(s => new { MaterialIndex = s.MaterialIndex, FirstIndex = s.FirstIndex, NumTriangles = s.NumFaces }).ToArray();
        var materials = decoded.Materials.Select(m => m.Material?.ResolvedObject?.GetPathName()).ToArray();
        if (metadata) return new { coordinate_space = "unreal-local", lod = 0, sections, materials };
        return new
        {
            skeletal_mesh = mesh.GetPathName(), coordinate_space = "unreal-local", lod = 0,
            positions = lod.Vertices.Select(v => new[] { v.Position.X, v.Position.Y, v.Position.Z }).ToArray(),
            normals = lod.Vertices.Select(v => new[] { v.Normal.X, v.Normal.Y, v.Normal.Z }).ToArray(),
            tangents = lod.Vertices.Select(v => new[] { v.Tangent.X, v.Tangent.Y, v.Tangent.Z, v.Normal.W }).ToArray(),
            vertex_colors = lod.VertexColors is [var colors, ..] ? colors.Colors.Select(c => new[] { c.R, c.G, c.B, c.A }).ToArray() : [],
            uv_sets = UvSets(lod), indices = lod.Indices, sections, materials
        };
    });

    private static float[][][] UvSets(MeshLodDto<SkinnedMeshVertex> lod) =>
        new[] { lod.Vertices.Select(v => new[] { v.Uv.U, v.Uv.V }).ToArray() }
            .Concat(lod.ExtraUvs.Select(uvs => uvs.Select(uv => new[] { uv.U, uv.V }).ToArray())).ToArray();

    private static object Lod0(DefaultFileProvider provider, string path, Func<USkeletalMesh, SkeletalMeshDto, MeshLodDto<SkinnedMeshVertex>, object> payload)
    {
        var mesh = UnrealAnimation.Load<USkeletalMesh>(provider, path, "SkeletalMesh");
        using var decoded = new SkeletalMeshDto(mesh, EMeshQuality.All, ENaniteMeshFormat.NoNanite, false);
        var lod = decoded.LODs.SingleOrDefault(lod => lod.SourceLodIndex == 0)
            ?? throw new NotSupportedException("Skeletal mesh LOD0 render buffers are unavailable");
        if (lod.IsNanite) throw new NotSupportedException("Skeletal Nanite requires a verified skin-stream decoder");
        return payload(mesh, decoded, lod);
    }
}
