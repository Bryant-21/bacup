#version 450
// BSEffectShaderProperty / BGEM (all games): base colour, falloff, greyscale-to-palette colour and alpha,
// environment reflection and lighting influence, in linear HDR. Written from formula notes (clean-room, see
// src/shading.rs): fo4-lightbox docs/engine-notes.md section 11. Confidence: high for the maths, medium for
// field mapping, low where noted.

#include "includes/common.glsl"
#include "materials/effect_emissive.glsl"
#include "includes/color_space.glsl"
#include "includes/output.glsl"
#include "includes/studio_rig.glsl"
#include "includes/cubemap.glsl"

layout(set = 1, binding = 0) uniform texture2D BaseMap_t;
layout(set = 1, binding = 1) uniform sampler BaseMap_s;
#define BaseMap sampler2D(BaseMap_t, BaseMap_s)
layout(set = 1, binding = 2) uniform texture2D GreyscaleMap_t;
layout(set = 1, binding = 3) uniform sampler GreyscaleMap_s;
layout(set = 1, binding = 4) uniform texture2D NormalMap_t;
layout(set = 1, binding = 5) uniform sampler NormalMap_s;
#define NormalMap sampler2D(NormalMap_t, NormalMap_s)
layout(set = 1, binding = 6) uniform texture2D CubeMap_t;
layout(set = 1, binding = 7) uniform sampler CubeMap_s;
#define CubeMap sampler2D(CubeMap_t, CubeMap_s)
layout(set = 1, binding = 8) uniform texture2D SpecularMap_t;
layout(set = 1, binding = 9) uniform sampler SpecularMap_s;
#define SpecularMap sampler2D(SpecularMap_t, SpecularMap_s)

layout(location = 0) in vec2 vTexCoord;
layout(location = 1) in vec3 vNormalWorld;
layout(location = 2) in vec3 vPosWorld;
layout(location = 3) in vec3 vTangentWorld;
layout(location = 4) in vec3 vBitangentWorld;
layout(location = 5) in vec4 vVertexColor;

layout(location = 0) out vec4 fragColor;
layout(location = 1) out vec4 fragNormal;

void main()
{
    vec4 base = hasSourceTexture > 0.5 ? texture(BaseMap, vTexCoord) : vec4(1.0);
    vec4 normalTex = texture(NormalMap, vTexCoord);
    vec3 N = normalize(vNormalWorld);
    if (hasNormalMap > 0.5 && toggle_normal > 0.5) {
        vec2 xy = normalTex.rg * 2.0 - 1.0;
        float z = sqrt(1.0 - min(dot(xy, xy), 1.0));
        N = normalize(xy.x * normalize(vBitangentWorld) + xy.y * normalize(vTangentWorld) + z * N);
    }
    if (!gl_FrontFacing)
        N = -N;
    vec3 V = normalize(cameraPos - vPosWorld);

    // Falloff on |N.V| between the start and stop cosines, smoothstep-shaped between the two opacities.
    float falloff = 1.0;
    if (useFalloff > 0.5 || hasRGBFalloff > 0.5) {
        float span = falloffParams.y - falloffParams.x;
        float t = clamp((abs(dot(N, V)) - falloffParams.x) / (abs(span) < 1e-4 ? 1e-4 : span), 0.0, 1.0);
        falloff = mix(falloffParams.z, falloffParams.w, t * t * (3.0 - 2.0 * t));
    }
    float alphaFalloff = useFalloff > 0.5 ? falloff : 1.0;

    // Base colour constants are authored gamma (the engine raises rgb to 2.2); alpha is raw. Base Colour Scale is
    // taken as premultiplied into the colour outside palette mode (low).
    vec3 baseColor = gammaToLinear(glowColor.rgb);
    float propertyAlpha = glowColor.a;
    vec4 vc = toggle_vertexColor > 0.5 ? pow(max(vVertexColor, vec4(0.0)), vec4(2.2)) : vec4(1.0);

    vec3 rgb;
    float alpha;
    if (greyscaleColor > 0.5 && hasGreyscaleMap > 0.5) {
        // Palette: U = stored green, V = authored base red (gamma) x falloff.
        float paletteU = srgbDecoded(SRGB_DECODED_DIFFUSE) ? linearToSrgb(base.rgb).g : base.g;
        vec2 uv = clamp(vec2(paletteU, glowColor.r * falloff), 0.0, 1.0);
        vec3 palette = textureLod(sampler2D(GreyscaleMap_t, GreyscaleMap_s), uv, 0.0).rgb;
        rgb = colorTexLinear(palette, srgbDecoded(SRGB_DECODED_GREYSCALE)) * glowMult;
        alpha = base.a * alphaFalloff;
    } else {
        rgb = (toggle_diffuse > 0.5 ? colorTexLinear(base.rgb, srgbDecoded(SRGB_DECODED_DIFFUSE)) : vec3(1.0)) * baseColor * glowMult;
        alpha = base.a * alphaFalloff;
    }
    if (hasRGBFalloff > 0.5)
        rgb *= falloff;
    if (greyscaleAlpha > 0.5 && hasGreyscaleMap > 0.5) {
        vec2 uv = clamp(vec2(base.a, pow(max(propertyAlpha, 0.0), 1.0 / 2.2) * alphaFalloff), 0.0, 1.0);
        alpha = textureLod(sampler2D(GreyscaleMap_t, GreyscaleMap_s), uv, 0.0).a;
    }
    rgb *= vc.rgb;
    alpha *= vc.a * propertyAlpha;

    if (alphaFlags > 0) {
        int testFunc = alphaFlags & 7;
        int passMask = (alpha < alphaThreshold) ? 0x2B2B : (alpha > alphaThreshold) ? 0x7171 : 0x4D4D;
        if ((passMask & (1 << testFunc)) == 0)
            discard;
    }

    // Reflection along the mirrored view, scaled by the env scale, the normal map alpha and the env mask; no
    // Fresnel. Cube colour decoded as sRGB (low).
    if (hasCubeMap > 0.5 && toggle_envMap > 0.5 && toggle_spec > 0.5) {
        float mask = (hasNormalMap > 0.5 ? normalTex.a : 1.0)
                   * (hasEnvMask > 0.5 ? texture(SpecularMap, vTexCoord).r : 1.0);
        rgb += colorTexLinear(texture(CubeMap, envMapUV(reflect(-V, N))).rgb, srgbDecoded(SRGB_DECODED_CUBEMAP)) * envReflection * mask;
    }

    // Lighting influence ignores N.L: the light is the ambient plus the key colour (the engine's per-object
    // light colour; low).
    if (lightingInfluence > 0.0 && toggle_lighting > 0.5) {
        vec3 light = studioAmbient(N, ambientSky, ambientGround) + lightCol0;
        rgb = mix(rgb, rgb * light, lightingInfluence);
    }

    fragColor = vec4(outputTransform(rgb, exposure), (alphaFlags & 8) != 0 ? alpha : 1.0);
    fragNormal = vec4(0.5, 0.5, 1.0, 1.0);
}
