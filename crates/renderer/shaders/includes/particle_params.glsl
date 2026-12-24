// particle_params.glsl - the single uniform block of the particle program (both stages).
// Mirrored by `particles::ParticleParams` (encase). Keep member order and types in sync.
#ifndef PARTICLE_PARAMS_GLSL
#define PARTICLE_PARAMS_GLSL

layout(set = 0, binding = 0, std140) uniform Params {
    mat4 u_vp;
    vec3 u_camera_right;
    vec3 u_camera_up;
    int hasParticleTexture;
    int hasGreyscaleTexture;
    int greyscaleColor;
    int greyscaleAlpha;
};

#endif // PARTICLE_PARAMS_GLSL
