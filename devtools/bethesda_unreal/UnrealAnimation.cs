using CUE4Parse.FileProvider;
using CUE4Parse.UE4.Assets.Exports;
using CUE4Parse.UE4.Assets.Exports.Animation;
using CUE4Parse.UE4.Objects.Core.Math;
using CUE4Parse.UE4.Objects.UObject;
using CUE4Parse_Conversion.Animations;
using Newtonsoft.Json.Linq;

internal sealed record UnrealBone(string name, int parent, float[] translation, float[] rotation, float[] scale);
internal sealed record UnrealSkeleton(string schema, string source, string coordinate_space, UnrealBone[] bones);

internal static class UnrealAnimation
{
    internal static T Load<T>(DefaultFileProvider provider, string path, string type) where T : UObject
    {
        var package = provider.LoadPackage(path);
        var matches = Enumerable.Range(0, package.ExportMapLength).Where(i =>
            package.ResolvePackageIndex(new FPackageIndex(package, i + 1))?.Class?.Name.Text == type).ToArray();
        if (matches.Length != 1) throw new InvalidDataException($"Expected one {type}, found {matches.Length}: {path}");
        return package.GetExport(matches[0]) as T ?? throw new InvalidDataException("Unexpected export type: " + path);
    }

    internal static UnrealBone[] Bones(FReferenceSkeleton reference)
    {
        var infos = reference.FinalRefBoneInfo;
        var poses = reference.FinalRefBonePose;
        if (infos.Length == 0 || infos.Length != poses.Length) throw new InvalidDataException("Incomplete reference skeleton");
        return infos.Select((info, index) => new UnrealBone(info.Name.Text, info.ParentIndex,
            Vector(poses[index].Translation), Quaternion(poses[index].Rotation), Vector(poses[index].Scale3D))).ToArray();
    }

    internal static UnrealSkeleton Skeleton(USkeleton skeleton) =>
        new("unreal-skeleton-v1", skeleton.GetPathName(), "unreal-local", Bones(skeleton.ReferenceSkeleton));

    internal static object ReadSkeleton(DefaultFileProvider provider, string package) =>
        Skeleton(Load<USkeleton>(provider, package, "Skeleton"));

    internal static object Read(DefaultFileProvider provider, string package)
    {
        var source = Load<UAnimSequence>(provider, package, "AnimSequence");
        if (source.AdditiveAnimType != EAdditiveAnimationType.AAT_None)
            throw new NotSupportedException("Additive animation requires an explicit target base pose: " + package);
        if (!float.IsFinite(source.SequenceLength) || source.SequenceLength <= 0 ||
            !float.IsFinite(source.RateScale) || source.RateScale <= 0 || source.NumFrames < 2)
            throw new NotSupportedException("Animation must have a positive duration/rate and at least two samples: " + package);
        var set = source.ConvertAnims();
        var sequence = set.Sequences.Single();
        var skeleton = set.Skeleton;
        if (sequence.RetargetBasePose != null || skeleton.BoneTree.Any(mode => mode != EBoneTranslationRetargetingMode.Animation))
            throw new NotSupportedException("Animation translation retargeting is not implemented: " + package);
        if (sequence.Tracks.Count != skeleton.BoneCount)
            throw new InvalidDataException("Decoded track count differs from the reference skeleton: " + package);
        var bones = Bones(skeleton.ReferenceSkeleton);
        var tracks = sequence.Tracks.Select((track, index) =>
        {
            var positions = new float[source.NumFrames][];
            var rotations = new float[source.NumFrames][];
            var scales = new float[source.NumFrames][];
            var bind = skeleton.ReferenceSkeleton.FinalRefBonePose[index];
            for (var frame = 0; frame < source.NumFrames; frame++)
            {
                var rotation = bind.Rotation;
                var translation = bind.Translation;
                var scale = bind.Scale3D;
                track.GetBoneTransform(frame, source.NumFrames, ref rotation, ref translation, ref scale);
                positions[frame] = Vector(translation);
                rotations[frame] = Quaternion(rotation);
                scales[frame] = Vector(scale);
            }
            return new { bone = bones[index].name,
                translation = track.KeyPos.Length == 0 ? [] : Compact(positions),
                rotation = track.KeyQuat.Length == 0 ? [] : Compact(rotations),
                scale = track.KeyScale.Length == 0 ? [] : Compact(scales) };
        }).ToArray();
        var properties = JObject.FromObject(source)["Properties"] ?? new JObject();
        var events = (properties["Notifies"] as JArray ?? new JArray()).OfType<JObject>().Select(notify =>
        {
            var path = UnrealScene.PathOf(notify["Notify"]) ?? UnrealScene.PathOf(notify["NotifyStateClass"]);
            JToken? details = null;
            if (path != null)
            {
                var dot = path.LastIndexOf('.');
                if (dot < 0 || !int.TryParse(path[(dot + 1)..], out var index))
                    throw new InvalidDataException("Notify reference lacks an export index: " + path);
                details = JToken.FromObject(provider.LoadPackage(path[..dot]).GetExport(index)
                    ?? throw new InvalidDataException("Missing notify export: " + path));
            }
            return new { id = path ?? (string?)notify["NotifyName"] ?? "", time = (((float?)notify["LinkValue"] ?? throw new InvalidDataException("Notify has no time"))
                    + ((float?)notify["TriggerTimeOffset"] ?? 0)) / source.RateScale,
                duration = ((float?)notify["Duration"] ?? 0) / source.RateScale,
                name = (string?)notify["NotifyName"] ?? "", properties = notify, details };
        }).ToArray();
        return new {
            schema = "unreal-animation-v1", source = source.GetPathName(), coordinate_space = "unreal-local",
            skeleton = Skeleton(skeleton), duration = source.SequenceLength / source.RateScale,
            frame_count = source.NumFrames, source_rate_scale = source.RateScale,
            interpolation = source.Interpolation.ToString(), root_motion = new {
                enabled = source.GetOrDefault("bEnableRootMotion", false),
                force_lock = source.GetOrDefault("bForceRootLock", false),
                lock_mode = (string?)properties["RootMotionRootLock"] ?? "ERootMotionRootLock::RefPose", root_bone = bones[0].name },
            codec = source.CompressedDataStructure?.GetType().Name ?? "raw", tracks, events,
            curves = new { names = source.CompressedCurveNames, raw = source.RawCurveData, decoded = source.CompressedCurveData,
                compressed_bytes = source.CompressedCurveByteStream?.Length ?? 0 },
            sync_markers = properties["AuthoredSyncMarkers"]
        };
    }

    private static float[][] Compact(float[][] values) =>
        values.Skip(1).All(value => value.SequenceEqual(values[0])) ? [values[0]] : values;

    internal static float[] Vector(FVector value) => [value.X, value.Y, value.Z];
    internal static float[] Quaternion(FQuat value)
    {
        var length = MathF.Sqrt(value.W * value.W + value.X * value.X + value.Y * value.Y + value.Z * value.Z);
        if (!float.IsFinite(length) || length < 1e-6f) throw new InvalidDataException("Invalid decoded bone quaternion");
        return [value.W / length, value.X / length, value.Y / length, value.Z / length];
    }
}
