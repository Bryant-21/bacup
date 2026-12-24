#version 450

layout(set = 0, binding = 0, std140) uniform Params {
    mat4 u_mvp;
};

layout(location = 0) in vec3 in_position;
layout(location = 1) in vec2 in_texcoord;

layout(location = 0) out vec2 vTexCoord;

void main() {
    gl_Position = u_mvp * vec4(in_position, 1.0);
    vTexCoord = in_texcoord;
}
