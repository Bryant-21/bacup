using System.Reflection;
using CUE4Parse.UE4.Assets.Exports.Component.StaticMesh;
using CUE4Parse.UE4.Objects.Core.Math;
using Newtonsoft.Json;

internal sealed class InstanceTransformConverter : JsonConverter<FInstancedStaticMeshInstanceData>
{
    // CUE4Parse exposes only a lossy quaternion decomposition; retain its original affine matrix.
    private static readonly FieldInfo Transform = typeof(FInstancedStaticMeshInstanceData)
        .GetField("Transform", BindingFlags.NonPublic | BindingFlags.Instance)
        ?? throw new MissingFieldException("CUE4Parse instance matrix is unavailable");

    public override void WriteJson(JsonWriter writer, FInstancedStaticMeshInstanceData? value, JsonSerializer serializer)
    {
        if (value == null || Transform.GetValue(value) is not FMatrix m)
            throw new InvalidDataException("Missing serialized instance matrix");
        serializer.Serialize(writer, Affine(m));
    }

    internal static float[][] Affine(FMatrix m)
    {
        if (Enumerable.Range(0, 16).Any(i => !float.IsFinite(m[i]))
            || m.M03 != 0 || m.M13 != 0 || m.M23 != 0 || m.M33 != 1)
            throw new InvalidDataException("Invalid affine instance matrix");
        return new float[][] {
            [m.M00, m.M10, m.M20, m.M30],
            [m.M01, m.M11, m.M21, m.M31],
            [m.M02, m.M12, m.M22, m.M32]
        };
    }

    public override FInstancedStaticMeshInstanceData ReadJson(JsonReader reader, Type objectType,
        FInstancedStaticMeshInstanceData? existingValue, bool hasExistingValue, JsonSerializer serializer)
        => throw new NotSupportedException();

    public override bool CanRead => false;
}
