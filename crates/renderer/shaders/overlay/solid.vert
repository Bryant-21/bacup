#version 450

#include "overlay/overlay_params.glsl"

layout(location = 0) in vec3 in_position;
layout(location = 1) in vec4 in_color;

layout(location = 0) out vec4 vColor;

void main() {
    vColor = in_color;
    gl_Position = u_mvp * vec4(in_position, 1.0);
}
