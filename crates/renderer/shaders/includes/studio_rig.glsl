// studio_rig.glsl - the fixed studio light rig every family lights with (see `src/shading.rs`).
// Key = lightDir0/lightCol0, fill = lightDir1/lightCol1, optional mirror = lightDir2/lightCol2, all linear
// irradiance-style colours along Z-up world directions towards the light. Ambient is a sky/ground hemisphere.
#ifndef STUDIO_RIG_GLSL
#define STUDIO_RIG_GLSL

// Linear ambient irradiance arriving along world direction `dir` (Z up).
vec3 studioAmbient(vec3 dir, vec3 sky, vec3 ground)
{
    return mix(ground, sky, clamp(dir.z * 0.5 + 0.5, 0.0, 1.0));
}

#endif // STUDIO_RIG_GLSL
