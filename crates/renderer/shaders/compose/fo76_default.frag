#version 450
// FO76 default fragment shader: BGSM v20-22 PBR surfaces (`_d` albedo, `_n` normal, `_r` F0,
// `_l` smoothness / AO / translucency / emissive mask) under the viewer's fixed studio lights.
// The model lives in materials/metalrough.glsl. Shading is linear; the output is sRGB-encoded with
// no tone curve, bloom or eye adaptation.

#include "includes/common.glsl"
#include "includes/fo4_params.glsl"
#include "includes/lighting.glsl"
#include "includes/output.glsl"
#include "includes/studio_rig.glsl"
#include "includes/normal_decode.glsl"
#include "materials/metalrough.glsl"

// FO76-only material uniforms. A second block (binding 1) so the vertex stage and the FO4 block stay
// untouched; mirrored by `families::Fo76Params`.
layout(set = 0, binding = 1, std140) uniform Fo76Params {
    vec3 subsurfaceColor;
    float subsurfaceScale;
    float subsurfaceEnabled;
    float hasLightingMap;
    float hasLightingEmissive;
    float hasReflectivityMap;
    float translucencyTurbulence;
    float translucencyMixAlbedo;
    float translucencyThickObject;
    float emitExposureParam;  // LumEmittance, -(2^offset) when adaptive, 0 for the plain constant
    float emitExposureMin;
    float emitExposureMax;
    float emitFromAlbedo;     // EmitEnabled clear: `_l`.A emits the albedo
};

// Slots 0 to 7 match the FO4 default program.
layout(set = 1, binding = 0) uniform texture2D diffuseMap_t;
layout(set = 1, binding = 1) uniform sampler diffuseMap_s;
#define diffuseMap sampler2D(diffuseMap_t, diffuseMap_s)
layout(set = 1, binding = 2) uniform texture2D specMap_t;
layout(set = 1, binding = 3) uniform sampler specMap_s;
layout(set = 1, binding = 4) uniform texture2D normalMap_t;
layout(set = 1, binding = 5) uniform sampler normalMap_s;
layout(set = 1, binding = 6) uniform texture2D envMap_t;
layout(set = 1, binding = 7) uniform sampler envMap_s;
layout(set = 1, binding = 8) uniform texture2D envMaskMap_t;
layout(set = 1, binding = 9) uniform sampler envMaskMap_s;
layout(set = 1, binding = 10) uniform texture2D greyscaleMap_t;
layout(set = 1, binding = 11) uniform sampler greyscaleMap_s;
#define greyscaleMap sampler2D(greyscaleMap_t, greyscaleMap_s)
layout(set = 1, binding = 12) uniform texture2D glowMap_t;
layout(set = 1, binding = 13) uniform sampler glowMap_s;
#define glowMap sampler2D(glowMap_t, glowMap_s)
layout(set = 1, binding = 14) uniform texture2D shadowMap_t;
layout(set = 1, binding = 15) uniform sampler shadowMap_s;
layout(set = 1, binding = 16) uniform texture2D lightingMap_t;      // _l: R=smoothness, G=AO, B=translucency, A=emissive mask
layout(set = 1, binding = 17) uniform sampler lightingMap_s;
#define lightingMap sampler2D(lightingMap_t, lightingMap_s)
layout(set = 1, binding = 18) uniform texture2D reflectivityMap_t;  // _r: F0 (sRGB colour, or linear one-channel)
layout(set = 1, binding = 19) uniform sampler reflectivityMap_s;
#define reflectivityMap sampler2D(reflectivityMap_t, reflectivityMap_s)
layout(set = 1, binding = 20) uniform texture2D brdfLUT_t;          // split-sum (scale, bias)
layout(set = 1, binding = 21) uniform sampler brdfLUT_s;
// The studio environment (src/shading.rs): GGX-prefiltered radiance (mip i = roughness i/5) and irradiance.
layout(set = 1, binding = 22) uniform textureCube studioSpecCube_t;
layout(set = 1, binding = 23) uniform sampler studioSpecCube_s;
layout(set = 1, binding = 24) uniform textureCube studioIrradianceCube_t;
layout(set = 1, binding = 25) uniform sampler studioIrradianceCube_s;
#define brdfLUT sampler2D(brdfLUT_t, brdfLUT_s)

layout(location = 0) in vec2 vTexCoord;
layout(location = 2) in vec3 vNormalWorld;
layout(location = 3) in vec3 vPosWorld;
layout(location = 4) in vec3 vTangentWorld;
layout(location = 5) in vec3 vBitangentWorld;
layout(location = 6) in vec4 vVertexColor;
layout(location = 7) in vec3 vNormalView;

layout(location = 0) out vec4 fragColor;
layout(location = 1) out vec4 fragNormal;

// The studio cubes carry the environment's shape; they are scaled so their average irradiance equals the rig's
// hemisphere average, which keeps FO76 on the same light level as the other families. FO76 has no 1/pi in its
// light units, so a uniform environment of radiance A lights a white Lambert surface to A.
float studioCubeScale()
{
    vec3 sum = vec3(0.0);
    const vec3 axes[6] = vec3[6](vec3(1, 0, 0), vec3(-1, 0, 0), vec3(0, 1, 0), vec3(0, -1, 0), vec3(0, 0, 1), vec3(0, 0, -1));
    for (int i = 0; i < 6; i++)
        sum += textureLod(samplerCube(studioIrradianceCube_t, studioIrradianceCube_s), axes[i], 0.0).rgb;
    float cubeAverage = dot(sum / 6.0, vec3(0.2126, 0.7152, 0.0722));
    float rigAverage = dot(0.5 * (ambientSky + ambientGround), vec3(0.2126, 0.7152, 0.0722));
    return rigAverage / max(cubeAverage, 1e-4);
}

vec3 studioIrradiance(vec3 dir, float scale)
{
    return texture(samplerCube(studioIrradianceCube_t, studioIrradianceCube_s), dir).rgb * scale;
}

vec3 studioRadiance(vec3 dir, float roughness, float scale)
{
    return textureLod(samplerCube(studioSpecCube_t, studioSpecCube_s), dir, clamp(roughness, 0.0, 1.0) * 5.0).rgb * scale;
}

struct LightSum {
    vec3 diffuse;
    vec3 specular;
};

// A translucent pixel takes the brighter of transmission and lit diffuse, per light. Transmission has its
// own shadow: the key's for a thin surface, the thickness shadow for a thick one.
void addLight(inout LightSum sum, Fo76Surface s, vec3 N, vec3 V, vec3 L, vec3 color, float shadow,
              float transmissionShadow)
{
    vec3 diffuse;
    vec3 specular;
    fo76DirectLight(s, N, V, L, color, diffuse, specular);
    vec3 transmitted = fo76Transmission(s, N, V, L, color) * transmissionShadow;
    sum.diffuse += max(diffuse * shadow, transmitted);
    sum.specular += specular * shadow;
}

// The key light is the studio's sun. A thick object lets it through only where the receiver is close behind
// the nearest occluder in the key's shadow map; without a shadow map there is no depth to measure.
float thickSunVisibility()
{
    if (shadowEnabled < 0.5)
        return 0.0;
    vec4 lsPos = lightSpaceMatrix * vec4(vPosWorld, 1.0);
    vec3 proj = lsPos.xyz / lsPos.w;
    vec2 uv = vec2(proj.x * 0.5 + 0.5, 0.5 - proj.y * 0.5);
    if (any(lessThan(uv, vec2(0.0))) || any(greaterThan(uv, vec2(1.0))) || proj.z > 1.0)
        return 1.0;
    float occluder = textureLod(sampler2D(shadowMap_t, shadowMap_s), uv, 0.0).r;
    // The key's projection is orthographic: depth changes by the length of its third row per world unit.
    float depthPerUnit = length(vec3(lightSpaceMatrix[0][2], lightSpaceMatrix[1][2], lightSpaceMatrix[2][2]));
    return fo76ThickSunVisibility(max(proj.z - occluder, 0.0) / max(depthPerUnit, 1e-8));
}

LightSum directLighting(Fo76Surface s, vec3 N, vec3 V)
{
    bool thick = translucencyThickObject > 0.5;
    LightSum sum = LightSum(vec3(0.0), vec3(0.0));
    float shadow = calcShadow(vPosWorld, shadowMap_t, shadowMap_s, lightSpaceMatrix, shadowEnabled);
    float keyTransmission = thick && s.translucency > FO76_TRANSLUCENCY_GATE ? thickSunVisibility() : shadow;
    addLight(sum, s, N, V, normalize(lightDir0), lightCol0, shadow, keyTransmission);
    // Every other light is local to a thick object's surface: it transmits nothing (the game's 1 - thick).
    float localTransmission = thick ? 0.0 : 1.0;
    addLight(sum, s, N, V, normalize(lightDir1), studioFillCol, 1.0, localTransmission);
    if (mirrorLightEnabled > 0.5)
        addLight(sum, s, N, V, normalize(lightDir2), lightCol2, 1.0, localTransmission);
    for (int i = 0; i < numPointLights; i++) {
        vec3 toLight = pointLightPos[i] - vPosWorld;
        float dist = length(toLight);
        if (dist > pointLightRadius[i] || dist <= 0.0)
            continue;
        float atten = 1.0 / max(pointLightConstAtten[i] + pointLightLinearAtten[i] * dist
                                + pointLightQuadAtten[i] * dist * dist, 1.0);
        atten *= 1.0 - smoothstep(pointLightRadius[i] * 0.8, pointLightRadius[i], dist);
        addLight(sum, s, N, V, toLight / dist, pointLightCol[i] * atten, 1.0, localTransmission);
    }
    return sum;
}

vec3 indirectLighting(Fo76Surface s, vec3 N, vec3 V)
{
    float scale = studioCubeScale();
    vec3 diffuse = s.diffuse * studioIrradiance(N, scale) * s.ao;
    float NdotV = max(dot(N, V), 1e-4);
    vec2 brdf = textureLod(brdfLUT, vec2(NdotV, s.roughness), 0.0).rg;
    vec3 specular = fo76IndirectSpecular(s, studioRadiance(reflect(-V, N), s.roughness, scale), brdf);
    return diffuse + specular;
}

void main()
{
    vec4 diffTex = texture(diffuseMap, vTexCoord);
    float combinedAlpha = vertexOpacity(vVertexColor.a) * diffTex.a;

    if (alphaFlags > 0) {
        int testFunc = alphaFlags & 7;
        int m = (combinedAlpha < alphaThreshold) ? 0x2B2B
              : (combinedAlpha > alphaThreshold) ? 0x7171
              : 0x4D4D;
        if ((m & (1 << testFunc)) == 0)
            discard;
    }
    float finalAlpha = ((alphaFlags & 8) != 0) ? combinedAlpha : 1.0;

    vec3 albedo = diffTex.rgb;
    if (greyscaleColor > 0.5) {
        float diffuseIntensity = dot(diffTex.rgb, vec3(0.299, 0.587, 0.114));
        float vertexIntensity = dot(vVertexColor.rgb, vec3(0.299, 0.587, 0.114));
        albedo = textureLod(greyscaleMap, vec2(diffuseIntensity, paletteScale * vertexIntensity), 0.0).rgb;
    }
    if (toggle_diffuse < 0.5)
        albedo = vec3(1.0);
    if (toggle_vertexColor > 0.5)
        albedo *= vVertexColor.rgb;

    if (toggle_lighting < 0.5) {
        fragColor = vec4(fo76LinearToSrgb(albedo), finalAlpha);
        fragNormal = vec4(normalize(vNormalView) * 0.5 + 0.5, 1.0);
        return;
    }

    vec3 N = decodeNormal(normalMap_t, normalMap_s, vTexCoord, hasNormalMap, toggle_normal, normalScale,
                          vNormalWorld, vTangentWorld, vBitangentWorld);
    vec3 V = normalize(cameraPos - vPosWorld);

    bool translucent = subsurfaceEnabled > 0.5;
    vec4 lightingTexel = hasLightingMap > 0.5 ? texture(lightingMap, vTexCoord) : vec4(0.0, 1.0, 0.0, 0.0);
    float smoothness = hasLightingMap > 0.5 ? lightingTexel.r : specGlossiness;

    Fo76Surface s;
    s.f0 = vec3(FO76_DEFAULT_F0);
    if (hasReflectivityMap > 0.5)
        s.f0 = fo76DecodeReflectance(texture(reflectivityMap, vTexCoord).rgb, translucent);
    if (toggle_spec < 0.5)
        s.f0 = vec3(0.0);
    s.diffuse = albedo * (1.0 - s.f0);
    s.roughness = clamp(1.0 - smoothness, FO76_MIN_ROUGHNESS, 1.0);
    s.ao = clamp(lightingTexel.g, 0.0, 1.0);
    s.translucency = translucent ? lightingTexel.b * subsurfaceScale : 0.0;
    s.transmissionTint = translucencyMixAlbedo > 0.5 ? subsurfaceColor * albedo : subsurfaceColor;
    s.turbulence = fo76QuantiseTurbulence(translucencyTurbulence);

    // Emission needs a mask: the `_g` glow map (EmitEnabled only), else `_l`.A. A material with no mask emits
    // nothing. Its colour is the emittance colour, or the albedo when EmitEnabled is clear.
    vec3 emission = vec3(0.0);
    if (hasEmit > 0.5 || emitFromAlbedo > 0.5) {
        vec3 tint = (hasEmit > 0.5 ? glowColor : albedo) * glowMult
                  * fo76EmissiveExposureScale(emitExposureParam, emitExposureMin, emitExposureMax, exposure);
        if (hasEmit > 0.5 && hasGlowMap > 0.5)
            emission = texture(glowMap, vTexCoord).rgb * tint;
        else if (hasLightingMap > 0.5 && hasLightingEmissive > 0.5)
            emission = lightingTexel.a * tint;
    }
    // An emissive texel carries no translucency.
    if (any(greaterThan(emission, vec3(0.0))))
        s.translucency = 0.0;

    LightSum direct = directLighting(s, N, V);
    vec3 color = direct.diffuse + direct.specular + indirectLighting(s, N, V) + emission;

    fragColor = vec4(outputTransform(color, exposure), finalAlpha);
    fragNormal = mrtEnabled > 0.5 ? vec4(normalize(vNormalView) * 0.5 + 0.5, 1.0) : vec4(0.0);
}
