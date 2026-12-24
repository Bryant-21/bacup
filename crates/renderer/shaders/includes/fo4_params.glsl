// fo4_params.glsl - the single uniform block of the FO4 default program (both stages).
// Mirrored by `shader::Fo4Params` (encase). Keep member order and types in sync.
#ifndef FO4_PARAMS_GLSL
#define FO4_PARAMS_GLSL

layout(set = 0, binding = 0, std140) uniform Params {
    mat4 u_mvp;
    mat4 u_model;
    mat4 u_view;
    vec4 uvScaleOffset;
    mat4 lightSpaceMatrix;

    vec3 specColor;
    vec3 glowColor;
    vec3 lightDir0;
    vec3 lightCol0;
    vec3 lightDir1;
    vec3 lightCol1;
    vec3 ambientCol;
    vec3 lightDir2;
    vec3 lightCol2;
    vec3 cameraPos;
    vec3 pointLightPos[4];
    vec3 pointLightCol[4];

    float pointLightRadius[4];
    float pointLightConstAtten[4];
    float pointLightLinearAtten[4];
    float pointLightQuadAtten[4];

    int numPointLights;
    int alphaFlags;

    float hasSpecularMap;
    float hasNormalMap;
    float hasEnvMap;
    float hasEnvMask;
    float hasEmit;
    float hasGlowMap;
    float greyscaleColor;
    float paletteScale;
    float envMapScale;
    float normalScale;
    float toggle_diffuse;
    float toggle_normal;
    float toggle_spec;
    float toggle_lighting;
    float toggle_vertexColor;
    float toggle_envMap;
    float specStrength;
    float specGlossiness;
    float fresnelPower;
    float glowMult;
    float mirrorLightEnabled;
    float alphaThreshold;
    float shadowEnabled;
    float mrtEnabled;
    float u_mesh_alpha;

    // Studio rig and game-accurate material inputs (see src/shading.rs).
    vec3 studioFillCol;
    vec3 ambientSky;
    vec3 ambientGround;
    vec4 tintColor;        // skin/hair tint: authored rgb + amount
    vec4 innerLayer;       // Skyrim multilayer parallax: thickness, refraction scale, inner U scale, inner V scale
    float exposure;        // display transform exposure (ShadingTuning)
    int shadingModel;      // shading::ShadingModel
    int lightFlags;        // shading::light_flags
    float backlightPower;
    float rimPower;
    float softLighting;
    float wrapRolloff;
    float materialAlpha;
    float specEnabled;
    float innerLayerEnv;   // Skyrim multilayer parallax env strength
    int srgbDecodedMask;   // shading::srgb_decoded: colour slots the loader already decoded to linear
};

bool srgbDecoded(int slotBit)
{
    return (srgbDecodedMask & slotBit) != 0;
}

// shading::light_flags::TREE_ANIM: the vertex alpha is a wind weight, not opacity.
const int FLAG_TREE_ANIM = 4096;

float vertexOpacity(float vertexAlpha)
{
    return ((lightFlags & FLAG_TREE_ANIM) != 0) ? 1.0 : vertexAlpha;
}

#endif // FO4_PARAMS_GLSL
