#version 450

layout(set = 0, binding = 0, std140) uniform Params {
    mat4 u_mvp;
    vec4 u_color;
    float u_width;
};

layout(location = 0) in vec3 in_position;
layout(location = 1) in vec3 in_normal;

layout(location = 0) out vec4 vColor;

void main() {
    vec3 extruded = in_position + normalize(in_normal) * u_width;
    gl_Position = u_mvp * vec4(extruded, 1.0);
    vColor = u_color;
}
