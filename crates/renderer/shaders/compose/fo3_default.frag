#version 450
// Fallout 3 / New Vegas BSShaderPPLightingProperty under the studio rig: default, specular, environment map,
// glow, parallax, skin (FaceGen) and hair. Written from public descriptions of the games' per-pixel lighting
// (niftools nif.xml flag documentation, NifSkope's FO3 shader, GECK-era community notes) and from what vanilla
// assets imply; clean-room, see src/shading.rs. The material inputs come from src/material/fo3.rs.
//
// Like Skyrim, FO3/FNV light in GAMMA space (SM2/SM3 era): texture values are used as stored and the light sum
// is formed on them, then decoded once for the shared output. The rig's linear colours are re-encoded with 2.2.
//
// Confidence per term (high: documented and visible in NifSkope/GECK; medium: form known, constants inferred;
// low: best guess, calibrate against the game):
//   gamma-space lighting, Lambert diffuse, albedo x (ambient + diffuse) + specular ........ high
//   vertex colours tint the diffuse only with Shader Flags 2 Vertex_Colors (vanilla hair stores (0.2,1,1)
//     data there without the flag) ......................................................... medium
//   specular = Blinn-Phong pow(N.H, NiMaterialProperty Glossiness), masked by the normal map alpha, Specular
//     flag (Shader Flags bit 0) gates it .................................................. high
//   specular colour white: NiMaterialProperty Specular Color is ignored (vanilla specular meshes ship it
//     black and still shine) ............................................................... medium
//   NiMaterialProperty Emissive Color x Emissive Mult adds to the light the albedo modulates .. medium
//   glow map (slot 2 on default materials): a self-illumination mask added to the light, so the diffuse
//     shows at full brightness where it is white (vanilla _g maps are grey masks and their NiMaterialProperty
//     emissive is black) .................................................................... medium
//   environment map: slot-4 cube x mask (slot-5 _m, else the normal alpha) x Environment Map Scale, added
//     unlit; no cube in the set means no reflection ........................................ medium (mask
//     fallback low)
//   Envmap_Light_Fade (Shader Flags 2 bit 15): reflections scaled by the light reaching the surface ... low
//   eye environment map (bit 17): unmasked, ignores Environment Map Scale and light fade (nif.xml) ... medium
//   parallax (bit 11): offset mapping by the slot-3 height, 0.04 scale, -0.02 bias, x Parallax Scale (the
//     Welsh 2004 offset-limited form) ......................................................... medium
//   Parallax_Occlusion (bit 28): the same 0.04 depth marched in Parallax Max Passes steps .... low
//   Oblivion (src/material/oblivion.rs): the same maths; height in the base alpha (Apply Mode 4), specular
//     tinted by NiMaterialProperty Specular Color (FO3/FNV pass white) ...................... low
//   WaterShaderProperty: no inputs in the NIF (colours are on WATR), so a studio water look: dark body, Schlick
//     fresnel to the environment, sharp specular, opacity rising with fresnel .............. low (not the game)
//   refraction (bit 15) without a blend property: a faint veil at the refraction strength, the background is
//     not distorted (src/material/fo3.rs) ..................................................... low
//   skin (SHADER_SKIN / FaceGen): _sk colour scattered at the terminator, (1 - |N.L|) x light ... low
//   hair: default lighting; the _hl layer and the NPC hair colour are not applied (no actor) ... low
//   point lights: quadratic falloff to the radius, as Skyrim ......................... low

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
layout(set = 1, binding = 4) uniform texture2D normalMap_t;
layout(set = 1, binding = 5) uniform sampler normalMap_s;
#define normalMap sampler2D(normalMap_t, normalMap_s)
layout(set = 1, binding = 6) uniform texture2D envMap_t;
layout(set = 1, binding = 7) uniform sampler envMap_s;
#define envMap sampler2D(envMap_t, envMap_s)
layout(set = 1, binding = 8) uniform texture2D envMaskMap_t;
layout(set = 1, binding = 9) uniform sampler envMaskMap_s;
#define envMaskMap sampler2D(envMaskMap_t, envMaskMap_s)
layout(set = 1, binding = 10) uniform texture2D heightMap_t;     // slot 3 height, in the inner-layer slot
layout(set = 1, binding = 11) uniform sampler heightMap_s;
#define heightMap sampler2D(heightMap_t, heightMap_s)
layout(set = 1, binding = 12) uniform texture2D glowMap_t;       // slot 2: glow, _sk skin or _hl hair layer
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
const int MODEL_EYE = 3;
const int FLAG_ENV_MAP = 32;
const int FLAG_GLOW_MAP = 128;
const int FLAG_PARALLAX = 256;
const int FLAG_ENV_LIGHT_FADE = 512;
const int FLAG_NO_VERTEX_COLORS = 1024;
const int FLAG_WATER = 2048;

// Studio water: a dark green-grey body (gamma), the share of the body that shows at normal incidence, and a
// sharp highlight. Not from the game: FO3/FNV water colours come from the WATR record.
const vec3 WATER_BODY = vec3(0.10, 0.14, 0.13);
const float WATER_MIN_OPACITY = 0.6;
const float WATER_GLOSS = 200.0;

bool alphaTestPasses(float alpha)
{
    int testFunc = alphaFlags & 7;
    int passMask = (alpha < alphaThreshold) ? 0x2B2B : (alpha > alphaThreshold) ? 0x7171 : 0x4D4D;
    return (passMask & (1 << testFunc)) != 0;
}

float heightAt(vec2 uv, vec2 dx, vec2 dy)
{
    vec4 h = textureGrad(heightMap, uv, dx, dy);
    return innerLayer.w > 0.5 ? h.a : h.r;
}

// innerLayer: Parallax Scale, Parallax Max Passes, Parallax_Occlusion, height in alpha.
vec2 parallaxUv(vec2 uv, vec3 V, vec3 B, vec3 T)
{
    vec2 dir = vec2(dot(V, B), dot(V, T));
    vec2 dx = dFdx(uv), dy = dFdy(uv);
    if (innerLayer.z < 0.5)
        return uv + dir * (heightAt(uv, dx, dy) * 0.04 - 0.02) * innerLayer.x;
    int steps = int(clamp(innerLayer.y, 1.0, 32.0));
    vec2 stepUv = dir * (0.04 * innerLayer.x / float(steps));
    vec2 p = uv + dir * (0.02 * innerLayer.x);
    float depth = 0.0;
    for (int i = 0; i < steps && 1.0 - heightAt(p, dx, dy) > depth; i++) {
        depth += 1.0 / float(steps);
        p -= stepUv;
    }
    return p;
}

// One light in gamma units: diffuse (before albedo) into E, specular into S.
void addLight(vec3 N, vec3 V, vec3 L, vec3 color, vec3 skin, float gloss, inout vec3 E, inout vec3 S)
{
    float nl = dot(N, L);
    E += color * (saturate1(nl) + skin * (1.0 - abs(nl)));
    S += color * sseSpecular(N, V, L, gloss);
}

void main()
{
    vec3 geometric = normalize(vNormalWorld);
    vec3 V = normalize(cameraPos - vPosWorld);
    vec3 B = normalize(vBitangentWorld);
    vec3 T = normalize(vTangentWorld);

    vec2 uv = vTexCoord;
    if ((lightFlags & FLAG_PARALLAX) != 0 && toggle_normal > 0.5)
        uv = parallaxUv(uv, V, B, T);

    vec4 diffuse = texture(diffuseMap, uv);
    float testAlpha = vVertexColor.a * diffuse.a;
    if (alphaFlags > 0 && !alphaTestPasses(testAlpha))
        discard;
    float coverage = ((alphaFlags & 8) != 0) ? testAlpha * materialAlpha : 1.0;
    float outAlpha = coverage * u_mesh_alpha;

    // Gamma-space lighting: a diffuse the loader already decoded (sRGB-flagged DDS) is re-encoded first.
    vec3 albedo = colorTexEncoded(diffuse.rgb, srgbDecoded(SRGB_DECODED_DIFFUSE));
    if (toggle_vertexColor > 0.5 && (lightFlags & FLAG_NO_VERTEX_COLORS) == 0)
        albedo *= vVertexColor.rgb;
    if (toggle_diffuse < 0.5)
        albedo = vec3(1.0);

    fragNormal = mrtEnabled > 0.5 || toggle_lighting < 0.5 ? vec4(normalize(vNormalView) * 0.5 + 0.5, 1.0) : vec4(0.0);
    if (toggle_lighting < 0.5) {
        fragColor = vec4(albedo, coverage);
        return;
    }

    // Tangent-space normal map, decoded like Skyrim's (red along the NIF bitangent); its alpha is the spec mask.
    vec3 N = gl_FrontFacing ? geometric : -geometric;
    float specMask = 1.0;
    if (hasNormalMap > 0.5) {
        vec4 normalTex = texture(normalMap, uv);
        specMask = normalTex.a;
        if (toggle_normal > 0.5) {
            vec3 n = normalTex.rgb * 2.0 - 1.0;
            if (!gl_FrontFacing)
                n.z = -n.z;
            N = normalize(n.x * B + n.y * T + n.z * geometric);
        }
    }

    vec3 slot2 = hasGlowMap > 0.5 ? texture(glowMap, uv).rgb : vec3(0.0);
    vec3 skin = shadingModel == MODEL_SKIN ? slot2 : vec3(0.0);

    float shadow = calcShadow(vPosWorld, shadowMap_t, shadowMap_s, lightSpaceMatrix, shadowEnabled);
    bool water = (lightFlags & FLAG_WATER) != 0;
    // NiMaterialProperty Glossiness (the material stores it / 100).
    float gloss = water ? WATER_GLOSS : specGlossiness * 100.0;

    vec3 E = linearToGamma(studioAmbient(N, ambientSky, ambientGround));
    vec3 S = vec3(0.0);
    addLight(N, V, normalize(lightDir0), linearToGamma(lightCol0) * shadow, skin, gloss, E, S);
    addLight(N, V, normalize(lightDir1), linearToGamma(studioFillCol), skin, gloss, E, S);
    if (mirrorLightEnabled > 0.5)
        addLight(N, V, normalize(lightDir2), linearToGamma(lightCol2), skin, gloss, E, S);
    for (int i = 0; i < numPointLights; i++) {
        vec3 toLight = pointLightPos[i] - vPosWorld;
        float dist = length(toLight);
        if (dist >= pointLightRadius[i])
            continue;
        float x = dist / pointLightRadius[i];
        addLight(N, V, toLight / max(dist, 1e-4), linearToGamma(pointLightCol[i]) * saturate1(1.0 - x * x), skin, gloss, E, S);
    }
    float received = saturate1(max(E.r, max(E.g, E.b)));

    if (water) {
        float fresnel = 0.02 + 0.98 * pow(1.0 - saturate1(dot(N, V)), 5.0);
        vec3 sky = colorTexEncoded(textureLod(envMap, envMapUV(reflect(-V, N)), 0.0).rgb, srgbDecoded(SRGB_DECODED_CUBEMAP));
        vec3 surface = mix(WATER_BODY * E, sky, toggle_envMap > 0.5 ? fresnel : 0.0);
        if (toggle_spec > 0.5)
            surface += S;
        float opacity = mix(WATER_MIN_OPACITY, 1.0, fresnel) * u_mesh_alpha;
        fragColor = vec4(outputTransform(srgbToLinear(surface), exposure), opacity);
        return;
    }

    // Self-illumination: NiMaterialProperty emissive and the glow mask both light the diffuse.
    if (hasEmit > 0.5)
        E += glowColor * glowMult;
    if ((lightFlags & FLAG_GLOW_MAP) != 0)
        E += colorTexEncoded(slot2, srgbDecoded(SRGB_DECODED_GLOW));

    vec3 color = albedo * E;
    if (toggle_spec > 0.5 && specEnabled > 0.5)
        color += S * specMask * specColor;

    if ((lightFlags & FLAG_ENV_MAP) != 0 && hasEnvMap > 0.5 && toggle_envMap > 0.5 && toggle_spec > 0.5) {
        vec3 env = colorTexEncoded(textureLod(envMap, envMapUV(reflect(-V, N)), 0.0).rgb, srgbDecoded(SRGB_DECODED_CUBEMAP));
        if (shadingModel != MODEL_EYE) {
            env *= (hasEnvMask > 0.5 ? texture(envMaskMap, uv).r : specMask) * envMapScale;
            if ((lightFlags & FLAG_ENV_LIGHT_FADE) != 0)
                env *= received;
        }
        color += env;
    }

    fragColor = vec4(outputTransform(srgbToLinear(color), exposure), outAlpha);
}
