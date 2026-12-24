#version 450

#include "includes/particle_params.glsl"

layout(set = 1, binding = 0) uniform texture2D ParticleTexture_t;
layout(set = 1, binding = 1) uniform sampler ParticleTexture_s;
layout(set = 1, binding = 2) uniform texture2D GreyscaleTexture_t;
layout(set = 1, binding = 3) uniform sampler GreyscaleTexture_s;
#define ParticleTexture sampler2D(ParticleTexture_t, ParticleTexture_s)

layout(location = 0) in vec2 v_uv;
layout(location = 1) in vec4 v_color;

layout(location = 0) out vec4 fragColor;
layout(location = 1) out vec4 fragNormal;

vec4 color_lookup(texture2D greyTex, sampler greySamp, float x, float y) {
    return textureLod(sampler2D(greyTex, greySamp), vec2(clamp(x, 0.0, 1.0), clamp(y, 0.0, 1.0)), 0.0);
}

void main() {
    vec4 tex_color = hasParticleTexture != 0 ? texture(ParticleTexture, v_uv) : vec4(1.0);
    vec4 color = v_color * tex_color;
    if (hasParticleTexture != 0 && hasGreyscaleTexture != 0 && greyscaleColor != 0) {
        vec4 palette_color = color_lookup(GreyscaleTexture_t, GreyscaleTexture_s, tex_color.g, v_color.r);
        color.rgb = palette_color.rgb * v_color.rgb;
    }
    if (hasParticleTexture != 0 && hasGreyscaleTexture != 0 && greyscaleAlpha != 0) {
        color.a = color_lookup(GreyscaleTexture_t, GreyscaleTexture_s, tex_color.a, color.a).a;
    }
    if (color.a <= 0.001) {
        discard;
    }
    fragColor = color;
    fragNormal = vec4(0.5, 0.5, 1.0, color.a);
}
