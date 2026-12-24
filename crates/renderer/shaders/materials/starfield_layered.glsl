// starfield_layered.glsl - Starfield layered-material compositing (ModBox21's own formulation).
//
// A layered .mat stacks up to six texture sets; layer i >= 1 is composited over the running result by its
// blender. The blender weight is mask * MaskIntensity (* one vertex-colour channel when VertexAlpha is set),
// clamped, then reshaped by PositionContrast. Each surface channel is gated by the blender's BlendTexture* flag.
//
// Sources and confidence:
//   per-layer tint lerp(1, tint.rgb, tint.a) .............. high   (.mat "Tint" defaults to w = 0: no tint)
//   weight order mask * intensity * vertex, then clamp ..... medium (our FO4CS Starfield-material path)
//   PositionContrast remap (cubic threshold, contrast width) medium (our FO4CS path; position 0.5 / contrast 1
//                                                                    reduces to the identity, as authored defaults)
//   Additive = lerp(current, current + layer, weight) ...... medium
//   additive normals = normalize(xy1 + xy2, z1 * z2) ....... medium ("BlendTextureAdditiveNormal")
//   CharacterCombine / Skin treated as linear .............. low
#ifndef STARFIELD_LAYERED_GLSL
#define STARFIELD_LAYERED_GLSL

#define SF_BLEND_LINEAR            0
#define SF_BLEND_ADDITIVE          1
#define SF_BLEND_POSITION_CONTRAST 2
#define SF_BLEND_NONE              3

// One layer's decoded texture set.
struct SfLayerSample {
    vec3  color;       // linear (the loader already decoded sRGB colour maps), tinted
    vec3  normal;      // tangent space, unit
    float roughness;
    float metalness;
    float ao;
    float opacity;
};

// Which channels a blender writes.
struct SfBlendGates {
    bool color;
    bool normal;
    bool roughness;
    bool metalness;
    bool ao;
    bool opacity;
    bool additiveNormal;
};

vec3 sfDecodeNormal(vec2 encoded, float strength) {
    vec2 xy = (encoded * 2.0 - 1.0) * strength;
    return vec3(xy, sqrt(max(1.0 - dot(xy, xy), 0.0)));
}

vec3 sfApplyTint(vec3 color, vec4 tint) {
    return color * mix(vec3(1.0), tint.rgb, clamp(tint.a, 0.0, 1.0));
}

// Mask threshold moves with `position` along a cubic so the ends push it past 0 and 1; `contrast` sets the
// half-width of the ramp (contrast 1 at position 0.5 leaves the mask unchanged, 0 is a hard step).
float sfPositionContrast(float mask, float position, float contrast) {
    float p = (position - 0.5) * 3.17;
    float threshold = 0.5 + p + p * p * p;
    float halfWidth = max(contrast * min(position, 1.0 - position), 0.001);
    return clamp((mask - threshold) / (2.0 * halfWidth) + 0.5, 0.0, 1.0);
}

float sfBlenderWeight(float mask, float intensity, float vertexFactor, int mode, float position, float contrast) {
    float w = clamp(mask * intensity * vertexFactor, 0.0, 1.0);
    return mode == SF_BLEND_POSITION_CONTRAST ? sfPositionContrast(w, position, contrast) : w;
}

float sfBlendChannel(float base, float layer, float w, bool additive) {
    return clamp(mix(base, additive ? base + layer : layer, w), 0.0, 1.0);
}

// Composites `layer` over `acc` with weight `w`.
void sfBlendLayer(inout SfLayerSample acc, SfLayerSample layer, float w, int mode, SfBlendGates gates) {
    if (mode == SF_BLEND_NONE) return;
    bool additive = mode == SF_BLEND_ADDITIVE;
    if (gates.color)
        acc.color = clamp(mix(acc.color, additive ? acc.color + layer.color : layer.color, w), 0.0, 1.0);
    if (gates.normal) {
        vec3 target = gates.additiveNormal
            ? normalize(vec3(acc.normal.xy + layer.normal.xy, acc.normal.z * layer.normal.z))
            : layer.normal;
        acc.normal = normalize(mix(acc.normal, target, w));
    }
    if (gates.roughness) acc.roughness = sfBlendChannel(acc.roughness, layer.roughness, w, additive);
    if (gates.metalness) acc.metalness = sfBlendChannel(acc.metalness, layer.metalness, w, additive);
    if (gates.ao)        acc.ao        = sfBlendChannel(acc.ao, layer.ao, w, additive);
    if (gates.opacity)   acc.opacity   = sfBlendChannel(acc.opacity, layer.opacity, w, additive);
}

#endif // STARFIELD_LAYERED_GLSL
