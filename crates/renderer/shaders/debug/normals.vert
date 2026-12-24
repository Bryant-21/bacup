#version 450

// One instance per vertex: each instance emits the same base-to-tip segment for each triangle
// corner. wgpu lines do not follow GL's diamond-exit rule, so each segment is a screen-space box that
// normals.frag rasterizes the GL way.
layout(set = 0, binding = 0, std140) uniform Params {
    mat4 u_mvp;
    mat4 u_model;
    float u_normal_length;
    vec4 u_viewport;
};

layout(location = 0) in vec3 in_position;
layout(location = 1) in vec3 in_normal;

// Window-space endpoints (top-down pixels): xy = base, zw = tip.
layout(location = 0) flat out vec4 v_ends;
// Window depths and clip w of base and tip.
layout(location = 1) flat out vec4 v_depth_w;

vec2 to_window(vec4 clip) {
    return (clip.xy / clip.w * vec2(0.5, -0.5) + 0.5) * u_viewport.xy;
}

void main() {
    vec3 n = normalize(mat3(u_model) * in_normal);
    vec4 base = u_mvp * vec4(in_position, 1.0);
    // The tip is computed exactly rather than through u_mvp * (inverse(u_mvp) * base + n * len): a float32 inverse of this
    // ill-conditioned matrix cannot be reproduced (see modes.rs).
    vec4 tip = u_mvp * vec4(in_position + n * u_normal_length, 1.0);
    vec2 a = to_window(base);
    vec2 b = to_window(tip);
    v_ends = vec4(a, b);
    v_depth_w = vec4(base.z / base.w, tip.z / tip.w, base.w, tip.w);

    // naga types gl_VertexIndex as uint.
    uint i = gl_VertexIndex;
    vec2 corner = vec2((i == 1u || i == 2u || i == 4u) ? 1.0 : 0.0, (i == 2u || i == 4u || i == 5u) ? 1.0 : 0.0);
    vec2 window = mix(min(a, b) - 1.0, max(a, b) + 1.0, corner);
    gl_Position = vec4((window / u_viewport.xy - 0.5) * vec2(2.0, -2.0), 0.0, 1.0);
}
