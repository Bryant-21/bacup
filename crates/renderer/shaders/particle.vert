#version 450

#include "includes/particle_params.glsl"

layout(location = 0) in vec3 in_center;
layout(location = 1) in vec2 in_corner;
layout(location = 2) in vec2 in_uv;
layout(location = 3) in vec4 in_color;
layout(location = 4) in float in_size;
layout(location = 5) in float in_rotation;

layout(location = 0) out vec2 v_uv;
layout(location = 1) out vec4 v_color;

void main() {
    float c = cos(in_rotation);
    float s = sin(in_rotation);
    vec2 rotated_corner = vec2(
        in_corner.x * c - in_corner.y * s,
        in_corner.x * s + in_corner.y * c
    );
    vec3 world_pos = in_center
        + u_camera_right * rotated_corner.x * in_size
        + u_camera_up * rotated_corner.y * in_size;

    v_uv = in_uv;
    v_color = in_color;
    gl_Position = u_vp * vec4(world_pos, 1.0);
}
