// effect_emissive.glsl - the single uniform block of the effect program (both stages) and its material evaluation.
// Used by BSEffectShaderProperty across all games. Mirrored by `backend::fo4::EffectParams` (encase).
#ifndef EFFECT_EMISSIVE_GLSL
#define EFFECT_EMISSIVE_GLSL

layout(set = 0, binding = 0, std140) uniform Params {
    mat4 u_mvp;
    mat4 u_model;
    vec4 uvScaleOffset;

    vec4 glowColor;
    vec4 falloffParams;

    vec3 lightDir0;
    vec3 lightCol0;
    vec3 ambientCol;
    vec3 cameraPos;

    int alphaFlags;

    float hasSourceTexture;
    float hasGreyscaleMap;
    float hasNormalMap;
    float hasCubeMap;
    float hasEnvMask;
    float glowMult;
    float falloffDepth;
    float useFalloff;
    float hasRGBFalloff;
    float greyscaleColor;
    float greyscaleAlpha;
    float lightingInfluence;
    float envReflection;
    float doubleSided;
    float alphaThreshold;
    float toggle_diffuse;
    float toggle_normal;
    float toggle_spec;
    float toggle_lighting;
    float toggle_vertexColor;
    float toggle_envMap;

    // Studio rig and display transform (see src/shading.rs).
    vec3 ambientSky;
    vec3 ambientGround;
    float exposure;
    int srgbDecodedMask;   // shading::srgb_decoded: colour slots the loader already decoded to linear
};

bool srgbDecoded(int slotBit)
{
    return (srgbDecodedMask & slotBit) != 0;
}

vec4 colorLookup(texture2D lutTex, sampler lutSamp, float x, float y) {
    return textureLod(sampler2D(lutTex, lutSamp), vec2(clamp(x, 0.0, 1.0), clamp(y, 0.0, 1.0)), 0.0);
}

#endif // EFFECT_EMISSIVE_GLSL
