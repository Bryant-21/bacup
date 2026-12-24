// output.glsl - the viewport's display transform, shared by every game family.
// Scene shaders produce linear HDR radiance under the studio rig; the viewport shows it with one exposure
// multiplier and the sRGB encode the 8-bit colour target expects. There is deliberately no filmic curve,
// bloom or eye adaptation: those belong to the game's imagespace, not to the material.
#ifndef OUTPUT_GLSL
#define OUTPUT_GLSL

#include "includes/color_space.glsl"

vec3 outputTransform(vec3 linearHdr, float exposure)
{
    return linearToSrgb(clamp(linearHdr * exposure, 0.0, 1.0));
}

#endif // OUTPUT_GLSL
