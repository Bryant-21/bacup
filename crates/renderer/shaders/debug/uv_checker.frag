#version 450

layout(set = 1, binding = 0) uniform texture2D uv_checker_tex_t;
layout(set = 1, binding = 1) uniform sampler uv_checker_tex_s;
#define uv_checker_tex sampler2D(uv_checker_tex_t, uv_checker_tex_s)

layout(location = 0) in vec2 vTexCoord;

layout(location = 0) out vec4 fragColor;

void main() {
    fragColor = texture(uv_checker_tex, vTexCoord);
}
