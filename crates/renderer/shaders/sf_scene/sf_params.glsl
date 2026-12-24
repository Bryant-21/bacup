// sf_params.glsl - the single uniform block of the SFScene program (both stages), set 0 binding 0.
// Mirrored by `SfSceneParams` in `backend/sf_scene/render.rs` (encase). Keep member order and types in sync.
//
// Set 1 holds textures packed per mesh when it is uploaded (a wgpu stage offers 16 sampled textures):
//   0..3  layer i surface A: rgb albedo (linear), a ambient occlusion
//   4..7  layer i surface B: rg normal, b roughness, a metalness
//   8     masks: rgb blender masks of layers 1..3, a opacity of the opacity source layer
//   9     effects: rgb emissive of the emitter layer, a transmissive of the translucency layer
//   10,11 rgb emissive of the second and third layered-emitter layers
//   12 BRDF LUT   13 specular cube   14 irradiance cube   15 shadow map   16 repeat sampler   17 clamp sampler
// The FO4 backend draws Starfield materials with this program too (compose/starfield_default.vert).
// A map the material lacks is baked as its constant (the .mat replacement or the shader-model default).
#ifndef SF_PARAMS_GLSL
#define SF_PARAMS_GLSL

#define MAX_LAYERS 4

layout(set = 0, binding = 0, std140) uniform Params {
    mat4 uModel;
    mat4 uView;
    mat4 uProj;
    mat4 uNormalMat;          // inverse transpose of the model-view 3x3, widened to a mat4
    mat4 uLightSpaceMatrix;
    // The studio rig (src/shading.rs): world directions towards the light, Z up, linear colours.
    vec4 uKeyDirWorld;        // lightDir0; the key receives the shadow
    vec4 uKeyColor;           // lightCol0
    vec4 uFillDirWorld;       // lightDir1
    vec4 uFillColor;          // studioFillCol
    vec4 uMirrorDirWorld;     // lightDir2
    vec4 uMirrorColor;        // lightCol2, zero when the mirror light is off
    vec4 uAmbientSky;         // hemisphere, see includes/studio_rig.glsl
    vec4 uAmbientGround;
    vec4 uScalars0;           // exposure, env lod bias, alpha threshold, overall alpha
    vec4 uScalars1;           // has cube map, straight-alpha output (FO4 backend), mrt enabled, shadow enabled
    vec4 uToggles0;           // diffuse, normal, spec, lighting
    vec4 uToggles1;           // vertex colour, env map
    vec4 uMesh;               // layer count, alpha mode (0 opaque, 1 test, 2 blend), keeps reflection when transparent (glass, effects), blender count
    vec4 uLayerUv[MAX_LAYERS];    // scale.xy, offset.xy
    vec4 uLayerTint[MAX_LAYERS];  // tint rgb, tint strength
    vec4 uLayerMisc[MAX_LAYERS];  // uv channel, normal intensity, vertex colour as tint, -
    vec4 uBlendA[MAX_LAYERS];     // [i] composites layer i: mode, mask intensity, vertex channel (-1 off), additive normal
    vec4 uBlendB[MAX_LAYERS];     // gates: albedo, normal, roughness, metalness
    vec4 uBlendC[MAX_LAYERS];     // gates: ao, opacity; position, contrast
    vec4 uMaskUv[MAX_LAYERS];     // mask scale.xy, offset.xy
    vec4 uMaskMisc[MAX_LAYERS];   // mask uv channel
    vec4 uEmissive;               // tint rgb * scale, enabled
    vec4 uEffectSel;              // emitter layer, emitter mask layer (-1 none), opacity layer, translucency layer
    vec4 uTranslucency;           // enabled, transmissive scale, width, emissive clip threshold
    vec4 uEmissive2;              // second / third layered emitter: tint rgb * scale, active
    vec4 uEmissive3;
    vec4 uEmitter2;               // layer, mask layer (-1 none), weight layer of its blender, mode (lerp, add, mul, sub)
    vec4 uEmitter3;
};

#endif // SF_PARAMS_GLSL
