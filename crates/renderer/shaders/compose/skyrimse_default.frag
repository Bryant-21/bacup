#version 450
// Skyrim SE BSLightingShader under the studio rig: default, environment map, glow, soft/rim/back lighting,
// skin and hair tint, multilayer parallax and eye environment map. Written from public descriptions of the
// game's lighting (NifSkope's SSE shader, community documentation of the vanilla shader); clean-room, see
// src/shading.rs.
//
// Skyrim lights in GAMMA space: texture values are used as stored, light and ambient colours are added
// without linearisation, and the frame goes to the display without a decode. So the sum is formed on stored
// values (the rig's linear colours are re-encoded with a 2.2 power), then decoded once for the shared output.
//
// Confidence per term (high: widely documented and visible in NifSkope/CK; medium: form known, constants
// inferred; low: best guess, calibrate against the game):
//   gamma-space lighting, Lambert diffuse, albedo x (ambient + diffuse) + specular ........ high
//   specular = Blinn-Phong pow(N.H, Glossiness), mask = normal alpha (or _s for MSN), tint = Specular Color x
//     Specular Strength, no Fresnel ..................................................... high
//   glow (shader type 2): glow map x Emissive Color x Emissive Multiple, added ............ high
//   hair tint multiply, skin tint multiply ................................................ medium
//   soft lighting (Lighting Effect 1): wrap past the terminator, masked by the glow-slot map ... medium
//   rim lighting (Lighting Effect 2 = power): (1 - N.V)^power x V.(-L), masked by the glow-slot map ... medium
//   back lighting: saturate(-N.L) x the back-light mask (slot 7) .......................... medium
//   environment map: cube x mask (env mask, else specular mask) x Environment Map Scale, unlit ... medium
//   eye environment map: the same with Eye Cubemap Scale ................................. medium
//   multilayer parallax: inner layer offset along the tangent-space view, blended under the outer
//     layer by its alpha, refraction/thickness scaling ...................................... low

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
layout(set = 1, binding = 2) uniform texture2D specMap_t;       // slot 7: back-light mask / MSN specular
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
#define envMaskMap sampler2D(envMaskMap_t, envMaskMap_s)
layout(set = 1, binding = 10) uniform texture2D innerLayerMap_t; // slot 6: multilayer parallax inner layer
layout(set = 1, binding = 11) uniform sampler innerLayerMap_s;
#define innerLayerMap sampler2D(innerLayerMap_t, innerLayerMap_s)
layout(set = 1, binding = 12) uniform texture2D glowMap_t;       // slot 2: glow, or the skin/soft/rim mask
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
const int MODEL_EYE = 3;
const int MODEL_MLP = 4;
const int FLAG_BACK_LIGHTING = 1;
const int FLAG_RIM_LIGHTING = 2;
const int FLAG_SOFT_LIGHTING = 4;
const int FLAG_MODEL_SPACE_NORMALS = 8;
const int FLAG_ENV_MAP = 32;
const int FLAG_GLOW_MAP = 128;

bool alphaTestPasses(float alpha)
{
    int testFunc = alphaFlags & 7;
    int passMask = (alpha < alphaThreshold) ? 0x2B2B : (alpha > alphaThreshold) ? 0x7171 : 0x4D4D;
    return (passMask & (1 << testFunc)) != 0;
}

struct Surface {
    vec3 N;
    vec3 V;
    vec3 lightMask;   // glow-slot map when it is a skin/soft/rim mask
    vec3 backMask;
};

// One light's diffuse in gamma units (before albedo), with the soft/rim/back extras the material enables.
vec3 diffuseLight(Surface s, vec3 L, vec3 color)
{
    float nl = dot(s.N, L);
    vec3 e = vec3(saturate1(nl));
    if ((lightFlags & FLAG_SOFT_LIGHTING) != 0)
        e += sseSoftLight(nl, softLighting) * s.lightMask;
    if ((lightFlags & FLAG_RIM_LIGHTING) != 0)
        e += sseRimLight(s.N, s.V, L, rimPower) * s.lightMask;
    if ((lightFlags & FLAG_BACK_LIGHTING) != 0)
        e += saturate1(-nl) * s.backMask;
    return e * color;
}

void main()
{
    vec4 diffuse = texture(diffuseMap, vTexCoord);
    float testAlpha = vertexOpacity(vVertexColor.a) * diffuse.a;
    if (alphaFlags > 0 && !alphaTestPasses(testAlpha))
        discard;
    float coverage = ((alphaFlags & 8) != 0) ? testAlpha * materialAlpha : 1.0;
    float outAlpha = coverage * u_mesh_alpha;

    vec3 geometric = normalize(vNormalWorld);
    vec3 V = normalize(cameraPos - vPosWorld);

    // Multilayer parallax: the inner layer is seen through the outer one, displaced along the view (low).
    vec3 albedo = colorTexEncoded(diffuse.rgb, srgbDecoded(SRGB_DECODED_DIFFUSE));
    if (shadingModel == MODEL_MLP) {
        vec3 viewTS = vec3(dot(V, normalize(vBitangentWorld)), dot(V, normalize(vTangentWorld)), dot(V, geometric));
        vec2 offset = -viewTS.xy / max(abs(viewTS.z), 0.2) * innerLayer.x * innerLayer.y * 0.001;
        vec3 inner = colorTexEncoded(texture(innerLayerMap, vTexCoord * innerLayer.zw + offset).rgb,
                                     srgbDecoded(SRGB_DECODED_INNER_LAYER));
        albedo = mix(inner, albedo, diffuse.a);
    }
    if (toggle_vertexColor > 0.5)
        albedo *= vVertexColor.rgb;
    if ((shadingModel == MODEL_HAIR || shadingModel == MODEL_SKIN) && tintColor.w > 0.0)
        albedo = mix(albedo, albedo * tintColor.rgb, tintColor.w);
    if (toggle_diffuse < 0.5)
        albedo = vec3(1.0);

    fragNormal = mrtEnabled > 0.5 || toggle_lighting < 0.5 ? vec4(normalize(vNormalView) * 0.5 + 0.5, 1.0) : vec4(0.0);
    if (toggle_lighting < 0.5) {
        fragColor = vec4(albedo, coverage);
        return;
    }

    // Normals: tangent-space maps decode like FO4's (red along the NIF bitangent); model-space maps are
    // model XYZ (medium). The normal map's alpha is the specular mask unless the normals are model space.
    Surface s;
    s.V = V;
    s.N = gl_FrontFacing ? geometric : -geometric;
    float specMask = 1.0;
    vec4 normalTex = texture(normalMap, vTexCoord);
    if (hasNormalMap > 0.5) {
        if ((lightFlags & FLAG_MODEL_SPACE_NORMALS) != 0) {
            specMask = hasSpecularMap > 0.5 ? texture(specMap, vTexCoord).r : 1.0;
            if (toggle_normal > 0.5)
                s.N = normalize(mat3(u_model) * (normalTex.rgb * 2.0 - 1.0));
        } else {
            specMask = normalTex.a;
            if (toggle_normal > 0.5) {
                vec2 xy = normalTex.rg * 2.0 - 1.0;
                float z = sqrt(1.0 - min(dot(xy, xy), 1.0));
                if (!gl_FrontFacing)
                    z = -z;
                s.N = normalize(xy.x * normalize(vBitangentWorld) + xy.y * normalize(vTangentWorld) + z * geometric);
            }
        }
    }
    bool glowIsMask = (lightFlags & FLAG_GLOW_MAP) == 0 && hasGlowMap > 0.5;
    s.lightMask = glowIsMask ? texture(glowMap, vTexCoord).rgb : vec3(1.0);
    bool backFromSlot = (lightFlags & FLAG_MODEL_SPACE_NORMALS) == 0 && hasSpecularMap > 0.5;
    s.backMask = backFromSlot ? texture(specMap, vTexCoord).rgb : vec3(1.0);

    float shadow = calcShadow(vPosWorld, shadowMap_t, shadowMap_s, lightSpaceMatrix, shadowEnabled);
    bool specOn = toggle_spec > 0.5 && specEnabled > 0.5;
    float gloss = specGlossiness * 100.0;   // the NIF Glossiness (the material stores it / 100)

    // The rig in gamma units.
    vec3 keyL = normalize(lightDir0);
    vec3 keyCol = linearToGamma(lightCol0) * shadow;
    vec3 fillL = normalize(lightDir1);
    vec3 fillCol = linearToGamma(studioFillCol);

    vec3 E = linearToGamma(studioAmbient(s.N, ambientSky, ambientGround));
    E += diffuseLight(s, keyL, keyCol) + diffuseLight(s, fillL, fillCol);
    vec3 S = keyCol * sseSpecular(s.N, V, keyL, gloss) + fillCol * sseSpecular(s.N, V, fillL, gloss);
    if (mirrorLightEnabled > 0.5) {
        vec3 mirrorL = normalize(lightDir2);
        vec3 mirrorCol = linearToGamma(lightCol2);
        E += diffuseLight(s, mirrorL, mirrorCol);
        S += mirrorCol * sseSpecular(s.N, V, mirrorL, gloss);
    }
    for (int i = 0; i < numPointLights; i++) {
        vec3 toLight = pointLightPos[i] - vPosWorld;
        float dist = length(toLight);
        if (dist >= pointLightRadius[i])
            continue;
        vec3 L = toLight / max(dist, 1e-4);
        // Medium: Skyrim's quadratic falloff to the light radius.
        float x = dist / pointLightRadius[i];
        vec3 col = linearToGamma(pointLightCol[i]) * saturate1(1.0 - x * x);
        E += diffuseLight(s, L, col);
        S += col * sseSpecular(s.N, V, L, gloss);
    }

    vec3 color = albedo * E;
    if (specOn)
        color += S * specMask * specColor * specStrength;

    // Environment, eye and multilayer reflections: unlit, masked, scaled, no Fresnel.
    if ((lightFlags & FLAG_ENV_MAP) != 0 && hasEnvMap > 0.5 && toggle_envMap > 0.5 && toggle_spec > 0.5) {
        float envMask = hasEnvMask > 0.5 ? texture(envMaskMap, vTexCoord).r : specMask;
        float strength = shadingModel == MODEL_MLP ? innerLayerEnv : envMapScale;
        vec3 cube = colorTexEncoded(textureLod(envMap, envMapUV(reflect(-V, s.N)), 0.0).rgb, srgbDecoded(SRGB_DECODED_CUBEMAP));
        color += cube * envMask * strength;
    }

    // Glow shader type: glow map x emissive colour x multiple; Own_Emit alone adds the colour.
    if (hasEmit > 0.5) {
        vec3 glow = glowColor * glowMult;
        if (hasGlowMap > 0.5 && !glowIsMask)
            glow *= colorTexEncoded(texture(glowMap, vTexCoord).rgb, srgbDecoded(SRGB_DECODED_GLOW));
        color += glow;
    }

    fragColor = vec4(outputTransform(srgbToLinear(color), exposure), outAlpha);
}
