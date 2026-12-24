#version 450

// gl_PointSize is gone in wgpu: each vertex is an instance of a screen-space quad of u_viewport_point.z pixels.
layout(set = 0, binding = 0, std140) uniform Params {
    mat4 u_mvp;
    vec4 u_viewport_point;
};

layout(location = 0) in vec3 in_position;

void main() {
    // naga types gl_VertexIndex as uint.
    uint i = gl_VertexIndex;
    float x = (i == 1u || i == 2u || i == 4u) ? 1.0 : -1.0;
    float y = (i == 2u || i == 4u || i == 5u) ? 1.0 : -1.0;
    vec4 clip = u_mvp * vec4(in_position, 1.0);
    clip.xy += vec2(x, y) * (u_viewport_point.z * 0.5) * (2.0 / u_viewport_point.xy) * clip.w;
    gl_Position = clip;
}
