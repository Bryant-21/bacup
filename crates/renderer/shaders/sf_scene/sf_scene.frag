#version 450
// SFScene fragment shader: Starfield layered material over the studio light rig.
// Layer compositing: materials/starfield_layered.glsl. Surface response: materials/starfield_brdf.glsl.
// Light: the shared studio rig (src/shading.rs, includes/studio_rig.glsl). Display: includes/output.glsl.
// Texture packing and slots: sf_scene/sf_params.glsl.

#include "sf_scene/sf_params.glsl"
#include "includes/lighting.glsl"
#include "materials/starfield_brdf.glsl"
#include "materials/starfield_layered.glsl"
#include "includes/studio_rig.glsl"
#include "includes/output.glsl"

layout(set = 1, binding = 0) uniform texture2D uSurfA0_t;
layout(set = 1, binding = 1) uniform texture2D uSurfA1_t;
layout(set = 1, binding = 2) uniform texture2D uSurfA2_t;
layout(set = 1, binding = 3) uniform texture2D uSurfA3_t;
layout(set = 1, binding = 4) uniform texture2D uSurfB0_t;
layout(set = 1, binding = 5) uniform texture2D uSurfB1_t;
layout(set = 1, binding = 6) uniform texture2D uSurfB2_t;
layout(set = 1, binding = 7) uniform texture2D uSurfB3_t;
layout(set = 1, binding = 8) uniform texture2D uMasks_t;
layout(set = 1, binding = 9) uniform texture2D uEffects_t;
layout(set = 1, binding = 10) uniform texture2D uEffects2_t;
layout(set = 1, binding = 11) uniform texture2D uEffects3_t;
layout(set = 1, binding = 12) uniform texture2D uBrdfLUT_t;
layout(set = 1, binding = 13) uniform textureCube uEnvSpec_t;
layout(set = 1, binding = 14) uniform textureCube uEnvIrradiance_t;
layout(set = 1, binding = 15) uniform texture2D uShadowMap_t;
layout(set = 1, binding = 16) uniform sampler uRepeat_s;
layout(set = 1, binding = 17) uniform sampler uClamp_s;

layout(location = 0) in vec4 vTexCoord;
layout(location = 1) in vec4 vColor;
layout(location = 2) in vec3 vBtn0;
layout(location = 3) in vec3 vBtn1;
layout(location = 4) in vec3 vBtn2;
layout(location = 5) in vec3 vViewDir;
layout(location = 6) in vec3 vLightDir;
layout(location = 7) in vec3 vPosWorld;

// Attachment 0 is the display colour (premultiplied for blended draws), attachment 1 the view-space normal
// (encoded *0.5+0.5) that SSAO reads.
layout(location = 0) out vec4 fragColor;
layout(location = 1) out vec4 fragNormal;

const int ALPHA_TEST = 1;
const int EMIT_LERP = 0;
const int EMIT_ADD = 1;
const int EMIT_MULTIPLY = 2;
const int ALPHA_BLEND = 2;
// Mip levels of the prefiltered specular cube: mip i holds roughness i / 5.
const float SPEC_CUBE_MIPS = 5.0;

vec4 tex2(texture2D t, vec2 uv) {
    return texture(sampler2D(t, uRepeat_s), uv);
}

vec4 surfaceA(int i, vec2 uv) {
    if (i == 0) return tex2(uSurfA0_t, uv);
    if (i == 1) return tex2(uSurfA1_t, uv);
    if (i == 2) return tex2(uSurfA2_t, uv);
    return tex2(uSurfA3_t, uv);
}

vec4 surfaceB(int i, vec2 uv) {
    if (i == 0) return tex2(uSurfB0_t, uv);
    if (i == 1) return tex2(uSurfB1_t, uv);
    if (i == 2) return tex2(uSurfB2_t, uv);
    return tex2(uSurfB3_t, uv);
}

float channel(vec4 v, int c) {
    if (c == 0) return v.r;
    if (c == 1) return v.g;
    if (c == 2) return v.b;
    return v.a;
}

vec2 streamUV(float stream) {
    return stream > 0.5 ? vTexCoord.pq : vTexCoord.st;
}

vec2 layerUV(int i) {
    return streamUV(uLayerMisc[i].x) * uLayerUv[i].xy + uLayerUv[i].zw;
}

vec2 maskUV(int i) {
    return streamUV(uMaskMisc[i].x) * uMaskUv[i].xy + uMaskUv[i].zw;
}

SfLayerSample readLayer(int i) {
    vec2 uv = layerUV(i);
    vec4 a = surfaceA(i, uv);
    vec4 b = surfaceB(i, uv);
    SfLayerSample s;
    vec3 color = uToggles0.x > 0.5 ? a.rgb : vec3(1.0);
    color = sfApplyTint(color, uLayerTint[i]);
    if (uLayerMisc[i].z > 0.5 && uToggles1.x > 0.5)
        color *= vColor.rgb;
    s.color = color;
    s.normal = uToggles0.y > 0.5 ? sfDecodeNormal(b.rg, uLayerMisc[i].y) : vec3(0.0, 0.0, 1.0);
    s.roughness = b.b;
    s.metalness = b.a;
    s.ao = a.a;
    s.opacity = 1.0;
    return s;
}

// Blender weight per layer (weights[0] = 1), filled by main before emission reads it.
float weights[MAX_LAYERS];

float maskWeight(float maskLayer) {
    return maskLayer > -0.5 ? weights[min(int(maskLayer), MAX_LAYERS - 1)] : 1.0;
}

// One emitter layer: its map below the clip threshold does not emit.
vec3 emission(vec3 map, vec3 tintScale, float coverage) {
    return max(map.r, max(map.g, map.b)) < uTranslucency.w ? vec3(0.0) : map * tintScale * coverage;
}

// A layered emitter's next layer over the emission so far (medium-low confidence: the field names give the
// operators; the weight is the named blender's).
vec3 combineEmission(vec3 acc, vec3 layer, float w, int mode) {
    if (mode == EMIT_ADD) return acc + layer * w;
    if (mode == EMIT_MULTIPLY) return mix(acc, acc * layer, w);
    if (mode == EMIT_LERP) return mix(acc, layer, w);
    return max(acc - layer * w, vec3(0.0));
}

struct RigLight {
    vec3 L;
    vec3 radiance;
};

vec3 viewDir(vec4 world) {
    return normalize(mat3(uView) * world.xyz);
}

// View-space shading directions back to the rig's Z-up world (the view matrix is a rigid transform).
vec3 toWorld(vec3 view) {
    return transpose(mat3(uView)) * view;
}

// The studio cubes carry the environment's shape and are scaled so their average irradiance equals the rig
// hemisphere's, which keeps Starfield on the same light level as the other families.
float studioCubeScale() {
    const vec3 axes[6] = vec3[6](vec3(1, 0, 0), vec3(-1, 0, 0), vec3(0, 1, 0), vec3(0, -1, 0), vec3(0, 0, 1), vec3(0, 0, -1));
    vec3 sum = vec3(0.0);
    for (int i = 0; i < 6; ++i)
        sum += textureLod(samplerCube(uEnvIrradiance_t, uClamp_s), axes[i], 0.0).rgb;
    const vec3 luma = vec3(0.2126, 0.7152, 0.0722);
    float rig = dot(0.5 * (uAmbientSky.rgb + uAmbientGround.rgb), luma);
    return rig / max(dot(sum / 6.0, luma), 1e-4);
}

SfLit environment(SfSurface s, vec3 V) {
    float NdotV = max(dot(s.N, V), 1e-4);
    vec2 lut = textureLod(sampler2D(uBrdfLUT_t, uClamp_s), vec2(NdotV, s.roughness), 0.0).rg;
    vec3 Nw = toWorld(s.N);
    vec3 Rw = toWorld(reflect(-V, s.N));
    vec3 irradiance;
    vec3 prefiltered;
    if (uScalars1.x > 0.5) {
        float scale = studioCubeScale();
        float lod = clamp(s.roughness + uScalars0.y, 0.0, 1.0) * SPEC_CUBE_MIPS;
        irradiance = texture(samplerCube(uEnvIrradiance_t, uClamp_s), Nw).rgb * scale;
        prefiltered = textureLod(samplerCube(uEnvSpec_t, uClamp_s), Rw, lod).rgb * scale;
    } else {
        irradiance = studioAmbient(Nw, uAmbientSky.rgb, uAmbientGround.rgb);
        prefiltered = studioAmbient(Rw, uAmbientSky.rgb, uAmbientGround.rgb);
    }
    if (uToggles1.y < 0.5)
        prefiltered = vec3(0.0);
    return sfAmbientLight(s, V, irradiance, prefiltered, lut);
}

void main() {
    int alphaMode = int(uMesh.y);
    float opacity = uScalars0.w;
    {
        int layer = int(uEffectSel.z);
        opacity *= tex2(uMasks_t, layerUV(layer)).a;
    }
    if (alphaMode == ALPHA_TEST && opacity < uScalars0.z)
        discard;

    SfLayerSample acc = readLayer(0);
    weights[0] = 1.0;
    int layerCount = min(int(uMesh.x), MAX_LAYERS);
    int blenderCount = int(uMesh.w);
    for (int i = 1; i < MAX_LAYERS; ++i) {
        weights[i] = 0.0;
        // Blenders past the last layer only mask emission.
        if (i > blenderCount) continue;
        int mode = int(uBlendA[i].x);
        float mask = channel(tex2(uMasks_t, maskUV(i)), i - 1);
        int vc = int(uBlendA[i].z);
        float vertexFactor = (vc >= 0 && uToggles1.x > 0.5) ? channel(vColor, vc) : 1.0;
        float w = sfBlenderWeight(mask, uBlendA[i].y, vertexFactor, mode, uBlendC[i].z, uBlendC[i].w);
        weights[i] = w;
        if (i >= layerCount) continue;
        SfBlendGates gates = SfBlendGates(uBlendB[i].x > 0.5, uBlendB[i].y > 0.5, uBlendB[i].z > 0.5,
                                          uBlendB[i].w > 0.5, uBlendC[i].x > 0.5, false, uBlendA[i].w > 0.5);
        sfBlendLayer(acc, readLayer(i), w, mode, gates);
    }

    vec3 V = normalize(vViewDir);
    vec3 geoN = normalize(vBtn2);
    // Both faces are drawn; a face seen from behind shades with its normal turned toward the viewer.
    float side = dot(geoN, V) < 0.0 ? -1.0 : 1.0;
    // The .mesh tangent runs along +U and the signed bitangent along +V (checked against the UV derivatives of
    // mirrored and unmirrored triangles), so x follows the tangent and y the bitangent.
    vec3 N = normalize(normalize(vBtn1) * acc.normal.x + normalize(vBtn0) * acc.normal.y + geoN * (side * acc.normal.z));

    SfSurface s;
    s.baseColor = acc.color;
    s.roughness = acc.roughness;
    s.metalness = acc.metalness;
    s.ao = acc.ao;
    s.N = N;
    s.opacity = opacity;
    s.emissive = vec3(0.0);
    s.transmissive = 0.0;
    if (uEmissive.w > 0.5) {
        s.emissive = emission(tex2(uEffects_t, layerUV(int(uEffectSel.x))).rgb, uEmissive.rgb, maskWeight(uEffectSel.y));
        if (uEmissive2.w > 0.5) {
            vec3 e = emission(tex2(uEffects2_t, layerUV(int(uEmitter2.x))).rgb, uEmissive2.rgb, maskWeight(uEmitter2.y));
            s.emissive = combineEmission(s.emissive, e, maskWeight(uEmitter2.z), int(uEmitter2.w));
        }
        if (uEmissive3.w > 0.5) {
            vec3 e = emission(tex2(uEffects3_t, layerUV(int(uEmitter3.x))).rgb, uEmissive3.rgb, maskWeight(uEmitter3.y));
            s.emissive = combineEmission(s.emissive, e, maskWeight(uEmitter3.z), int(uEmitter3.w));
        }
    }
    if (uTranslucency.x > 0.5)
        s.transmissive = tex2(uEffects_t, layerUV(int(uEffectSel.w))).a * uTranslucency.y;

    float shadow = calcShadow(vPosWorld, uShadowMap_t, uClamp_s, uLightSpaceMatrix, uScalars1.w);
    vec3 keyL = normalize(vLightDir);
    vec3 keyRadiance = uKeyColor.rgb * shadow;
    SfLit direct = sfDirectLight(s, V, keyL, keyRadiance);
    vec3 transmitted = s.transmissive > 0.0 ? sfThinTransmission(s, keyL, keyRadiance, uTranslucency.z) : vec3(0.0);
    vec3 rigL[2] = vec3[2](uFillDirWorld.xyz, uMirrorDirWorld.xyz);
    vec3 rigRadiance[2] = vec3[2](uFillColor.rgb, uMirrorColor.rgb);
    for (int i = 0; i < 2; ++i) {
        // An unused rig light has a zero colour and may have no direction.
        if (max(rigRadiance[i].r, max(rigRadiance[i].g, rigRadiance[i].b)) <= 0.0) continue;
        vec3 L = viewDir(vec4(rigL[i], 0.0));
        SfLit l = sfDirectLight(s, V, L, rigRadiance[i]);
        direct.diffuse += l.diffuse;
        direct.specular += l.specular;
        if (s.transmissive > 0.0)
            transmitted += sfThinTransmission(s, L, rigRadiance[i], uTranslucency.z);
    }
    SfLit ambient = environment(s, V);

    vec3 diffuse = direct.diffuse + transmitted + ambient.diffuse;
    vec3 specular = (direct.specular + ambient.specular) * uToggles0.z;

    vec3 color = uToggles0.w < 0.5 ? s.baseColor + s.emissive : diffuse + specular + s.emissive;
    vec3 display = outputTransform(color, uScalars0.x);
    float alpha = 1.0;
    if (alphaMode == ALPHA_BLEND && uScalars1.y > 0.5) {
        // The FO4 backend's pipelines blend straight alpha.
        alpha = clamp(opacity, 0.0, 1.0);
    } else if (alphaMode == ALPHA_BLEND) {
        // Premultiplied output. On glass and other effects the reflection stays where the surface is
        // transparent; a decal fades whole so it does not repeat the highlight of the surface under it.
        // Blending happens on display values, so this is the display-space form of that split.
        alpha = clamp(opacity, 0.0, 1.0);
        display *= alpha;
        if (uMesh.z > 0.5)
            display += outputTransform(specular, uScalars0.x) * (1.0 - alpha);
    }
    fragColor = vec4(display, alpha);

    // View-space normal for SSAO (N is already in view space); zero when SSAO is off.
    fragNormal = uScalars1.z > 0.5 ? vec4(N * 0.5 + 0.5, 1.0) * alpha : vec4(0.0);
}
