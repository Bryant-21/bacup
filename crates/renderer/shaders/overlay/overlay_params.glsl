// overlay_params.glsl - the single uniform block of the overlay programs (both stages).
// Mirrored by `overlay::OverlayParams` (encase). Keep member order and types in sync.
#ifndef OVERLAY_PARAMS_GLSL
#define OVERLAY_PARAMS_GLSL

layout(set = 0, binding = 0, std140) uniform Params {
    mat4 u_mvp;
    // xy = target size in pixels, z = line width in pixels, w unused.
    vec4 u_screen;
};

#endif
