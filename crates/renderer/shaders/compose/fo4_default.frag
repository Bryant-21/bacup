#version 450
// Fallout 4 BSLightingShader (BGSM materials, skin, hair, environment, glow, greyscale palette) under the
// studio rig, in linear HDR. Written from formula notes (clean-room, see src/shading.rs); section numbers are
// fo4-lightbox docs/engine-notes.md. Confidence: high unless a comment says otherwise.

#include "includes/common.glsl"
#include "includes/fo4_params.glsl"
#include "includes/color_space.glsl"
#include "includes/output.glsl"
#include "includes/studio_rig.glsl"
#include "includes/cubemap.glsl"
#include "includes/lighting.glsl"
#include "materials/specgloss.glsl"

layout(set = 1, binding = 0) uniform texture2D diffuseMap_t;
layout(set = 1, binding = 1) uniform sampler diffuseMap_s;
#define diffuseMap sampler2D(diffuseMap_t, diffuseMap_s)
layout(set = 1, binding = 2) uniform texture2D specMap_t;
layout(set = 1, binding = 3) uniform sampler specMap_s;
#define specMap sampler2D(specMap_t, specMap_s)
layout(set = 1, binding = 4) uniform texture2D normalMap_t;
layout(set = 1, binding = 5) uniform sampler normalMap_s;
#define normalMap sampler2D(normalMap_t, normalMap_s)
layout(set = 1, binding = 6) uniform texture2D envMap_t;
layout(set = 1, binding = 7) uniform sampler envMap_s;
#define envMap sampler2D(envMap_t, envMap_s)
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

layout(location = 0) in vec2 vTexCoord;
layout(location = 2) in vec3 vNormalWorld;
layout(location = 3) in vec3 vPosWorld;
layout(location = 4) in vec3 vTangentWorld;
layout(location = 5) in vec3 vBitangentWorld;
layout(location = 6) in vec4 vVertexColor;
layout(location = 7) in vec3 vNormalView;

layout(location = 0) out vec4 fragColor;
layout(location = 1) out vec4 fragNormal;

const int MODEL_SKIN = 1;
const int MODEL_HAIR = 2;
const int FLAG_BACK_LIGHTING = 1;
const int FLAG_MODEL_SPACE_NORMALS = 8;
const int FLAG_WRAP = 16;

bool alphaTestPasses(float alpha)
{
    int testFunc = alphaFlags & 7;
    int passMask = (alpha < alphaThreshold) ? 0x2B2B : (alpha > alphaThreshold) ? 0x7171 : 0x4D4D;
    return (passMask & (1 << testFunc)) != 0;
}

// Section 2: red follows the NIF bitangent, green the NIF tangent, no green flip; a back face negates only the
// tangent-space z. Model-space maps store (X, Y, Z) as (R, B, G) (medium).
vec3 shadingNormal(vec3 geometric)
{
    vec3 facing = gl_FrontFacing ? geometric : -geometric;
    if (hasNormalMap < 0.5 || toggle_normal < 0.5)
        return facing;
    vec3 stored = texture(normalMap, vTexCoord).rgb;
    if ((lightFlags & FLAG_MODEL_SPACE_NORMALS) != 0) {
        vec3 m = stored * 2.0 - 1.0;
        vec3 modelSpace = vec3(m.r, m.b, gl_FrontFacing ? m.g : -m.g);
        return normalize(mat3(u_model) * modelSpace);
    }
    vec2 xy = stored.rg * 2.0 - 1.0;
    float z = sqrt(1.0 - min(dot(xy, xy), 1.0));
    if (!gl_FrontFacing)
        z = -z;
    return normalize(xy.x * normalize(vBitangentWorld) + xy.y * normalize(vTangentWorld) + z * geometric);
}

// Section 3 and 14: albedo in linear space, with palette, vertex colour and skin/hair tint applied.
vec3 surfaceAlbedo(vec4 diffuse)
{
    bool diffuseLinear = srgbDecoded(SRGB_DECODED_DIFFUSE);
    vec3 albedo = colorTexLinear(diffuse.rgb, diffuseLinear);
#ifdef HAS_PALETTE
    // The palette U is the stored (gamma) green value; UNORM sampling gives it unless the loader decoded it.
    if (greyscaleColor > 0.5) {
        float paletteU = diffuseLinear ? linearToSrgb(diffuse.rgb).g : diffuse.g;
        vec3 palette = textureLod(greyscaleMap, vec2(paletteU, paletteScale), 0.0).rgb;
        albedo = colorTexLinear(palette, srgbDecoded(SRGB_DECODED_GREYSCALE));
    }
#endif
    if (toggle_vertexColor > 0.5)
        albedo *= gammaToLinear(vVertexColor.rgb);
    if (shadingModel == MODEL_SKIN && tintColor.w > 0.0) {
        vec3 tinted = gammaToLinear(fo4SoftLight(linearToGamma(albedo), tintColor.rgb));
        albedo = mix(albedo, tinted, tintColor.w);
    }
    if (shadingModel == MODEL_HAIR && tintColor.w > 0.0) {
        // The game tints with the actor's hair colour; FO4_DEFAULT_HAIR_COLOR is the vanilla NPC default.
        albedo = mix(albedo, albedo * gammaToLinear(tintColor.rgb), tintColor.w);
    }
    return toggle_diffuse > 0.5 ? albedo : vec3(1.0);
}

struct Surface {
    vec3 N;
    vec3 V;
    vec3 albedo;
    float smoothness;
    float specular;   // k
};

// Section 4 diffuse for one directional light, before albedo; the sun-only backlight/wrap terms are optional.
vec3 diffuseLight(Surface s, vec3 L, bool sunTerms)
{
    float sigma = 1.0 - s.smoothness;
    vec3 e = vec3(fo4OrenNayar(s.N, s.V, L, sigma) + fo4Sheen(s.N, s.V, L, sigma));
    if (sunTerms) {
        float nl = dot(s.N, L);
        // Back and wrap already contain albedo once: after the composite they scale with albedo squared.
        if ((lightFlags & FLAG_BACK_LIGHTING) != 0)
            e += s.albedo * backlightPower * saturate1(-nl);
        if ((lightFlags & FLAG_WRAP) != 0)
            e += s.albedo * max(0.0, saturate1((nl + wrapRolloff) / (1.0 + wrapRolloff)) - saturate1(nl));
    }
    return e;
}

// Section 4 specular, or for hair (section 14, medium/low) two shifted-tangent lobes along the strand.
vec3 specularLight(Surface s, vec3 L)
{
    if (s.specular <= 0.0)
        return vec3(0.0);
    if (shadingModel != MODEL_HAIR)
        return vec3(s.specular * fo4Specular(s.N, s.V, L, s.smoothness));
    vec3 H = normalize(s.V + L);
    vec3 strand = normalize(vTangentWorld);
    float power = exp2(10.0 * s.smoothness + 1.0);
    float primary = hairLobe(strand, s.N, H, -0.05, power);
    float secondary = hairLobe(strand, s.N, H, 0.10, power * 0.25);
    return s.specular * saturate1(dot(s.N, L)) * (vec3(primary) + 0.5 * secondary * s.albedo);
}

void main()
{
    vec4 diffuse = texture(diffuseMap, vTexCoord);

    // Section 9: the test uses diffuse alpha x vertex alpha; blended coverage adds the material alpha.
    float testAlpha = vertexOpacity(vVertexColor.a) * diffuse.a;
    if (alphaFlags > 0 && !alphaTestPasses(testAlpha))
        discard;
    float coverage = ((alphaFlags & 8) != 0) ? testAlpha * materialAlpha : 1.0;
    float outAlpha = coverage * u_mesh_alpha;

    Surface s;
    s.albedo = surfaceAlbedo(diffuse);
    fragNormal = mrtEnabled > 0.5 || toggle_lighting < 0.5 ? vec4(normalize(vNormalView) * 0.5 + 0.5, 1.0) : vec4(0.0);

    if (toggle_lighting < 0.5) {
        // Unlit shows the stored texture colour, outside the exposure.
        fragColor = vec4(linearToSrgb(s.albedo), coverage);
        return;
    }

    vec3 geometric = normalize(vNormalWorld);
    s.N = shadingNormal(geometric);
    s.V = normalize(cameraPos - vPosWorld);

    // Section 3: smoothness = _s.G x Smoothness, specular = _s.R x Specular Mult; no _s map, no specular.
    s.smoothness = 0.0;
    s.specular = 0.0;
    if (hasSpecularMap > 0.5 && toggle_spec > 0.5) {
        vec2 smoothSpec = texture(specMap, vTexCoord).rg;
        s.smoothness = saturate1(smoothSpec.g * specGlossiness);
        s.specular = smoothSpec.r * specStrength * specEnabled;
    }

    float shadow = calcShadow(vPosWorld, shadowMap_t, shadowMap_s, lightSpaceMatrix, shadowEnabled);

    // Key light (the sun's role: backlight and wrap, receives the shadow), fill and mirror lights.
    vec3 keyL = normalize(lightDir0);
    vec3 E = lightCol0 * shadow * diffuseLight(s, keyL, true);
    vec3 S = lightCol0 * shadow * specularLight(s, keyL);
    vec3 fillL = normalize(lightDir1);
    E += studioFillCol * diffuseLight(s, fillL, false);
    S += studioFillCol * specularLight(s, fillL);
    if (mirrorLightEnabled > 0.5) {
        vec3 mirrorL = normalize(lightDir2);
        E += lightCol2 * diffuseLight(s, mirrorL, false);
        S += lightCol2 * specularLight(s, mirrorL);
    }

    // Section 8: NIF point lights, diffuse + sheen and the sun specular, attenuated (specular medium).
    for (int i = 0; i < numPointLights; i++) {
        vec3 toLight = pointLightPos[i] - vPosWorld;
        float dist = length(toLight);
        if (dist >= pointLightRadius[i])
            continue;
        vec3 L = toLight / max(dist, 1e-4);
        vec3 lit = pointLightCol[i] * fo4PointAttenuation(dist, pointLightRadius[i]);
        E += lit * diffuseLight(s, L, false);
        S += lit * specularLight(s, L);
    }

    // Section 5 with the studio hemisphere in place of the weather's directional ambient.
    float nv = saturate1(dot(s.N, s.V));
    E += studioAmbient(s.N, ambientSky, ambientGround);
    if (shadingModel != MODEL_HAIR) {
        vec3 R = reflect(-s.V, s.N);
        S += s.specular * 0.25 * pow(1.0 - nv, 3.0 - s.smoothness) * studioAmbient(R, ambientSky, ambientGround);
    }

    // Section 6: no Fresnel and no mask texture; strength sqrt(s - 0.3) x 3k x env scale x the diffuse light.
    // The cube colour space is not fixed by the shaders; decoded as sRGB (low).
    vec3 env = vec3(0.0);
    if (hasEnvMap > 0.5 && toggle_envMap > 0.5 && toggle_spec > 0.5) {
        vec3 R = reflect(-s.V, s.N);
        vec3 cube = colorTexLinear(textureLod(envMap, envMapUV(R), 6.0 * (1.0 - s.smoothness)).rgb, srgbDecoded(SRGB_DECODED_CUBEMAP));
        env = cube * sqrt(saturate1(s.smoothness - 0.3)) * 3.0 * s.specular * envMapScale * E;
    }

    // Section 7: emissive, unlit. Colour constants are authored gamma (the engine raises them to 2.2); the glow
    // map is decoded as sRGB (low).
    vec3 emissive = vec3(0.0);
    if (hasEmit > 0.5) {
        emissive = gammaToLinear(glowColor) * glowMult;
        if (hasGlowMap > 0.5)
            emissive *= colorTexLinear(texture(glowMap, vTexCoord).rgb, srgbDecoded(SRGB_DECODED_GLOW));
    }

    vec3 color = emissive + S + s.albedo * E + env;
    fragColor = vec4(outputTransform(color, exposure), outAlpha);
}
