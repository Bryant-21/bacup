#version 450

#include "skinned/skinned_params.glsl"

layout(location = 0) in vec3 v_normal;
layout(location = 1) in vec2 v_uv;
layout(location = 2) in vec3 v_world_pos;
layout(location = 3) in float v_bone_weight;
layout(location = 4) in vec3 v_segment_color;
layout(location = 5) in vec4 v_vertex_color;
layout(location = 6) in float v_mask;

layout(set = 1, binding = 0) uniform texture2D u_diffuse_tex_t;
layout(set = 1, binding = 1) uniform sampler u_diffuse_tex_s;
#define u_diffuse_tex sampler2D(u_diffuse_tex_t, u_diffuse_tex_s)

layout(location = 0) out vec4 frag_color;

vec3 weight_to_heatmap(float w) {
    // blue(0) -> cyan(0.25) -> green(0.5) -> yellow(0.75) -> red(1.0)
    vec3 color;
    if (w <= 0.0) {
        color = vec3(0.15, 0.15, 0.15);  // unweighted
    } else if (w < 0.25) {
        float t = w / 0.25;
        color = mix(vec3(0.0, 0.0, 1.0), vec3(0.0, 1.0, 1.0), t);
    } else if (w < 0.5) {
        float t = (w - 0.25) / 0.25;
        color = mix(vec3(0.0, 1.0, 1.0), vec3(0.0, 1.0, 0.0), t);
    } else if (w < 0.75) {
        float t = (w - 0.5) / 0.25;
        color = mix(vec3(0.0, 1.0, 0.0), vec3(1.0, 1.0, 0.0), t);
    } else {
        float t = (w - 0.75) / 0.25;
        color = mix(vec3(1.0, 1.0, 0.0), vec3(1.0, 0.0, 0.0), t);
    }
    return color;
}

void main() {
    vec3 N = normalize(v_normal);
    vec3 L = normalize(u_light_dir);
    float diff = max(dot(N, L), 0.0);

    if (u_vertex_color_mode != 0) {
        float lighting = 0.5 + 0.5 * diff;
        vec3 color = v_vertex_color.rgb * lighting;
        frag_color = vec4(color, v_vertex_color.a * u_alpha);
    } else if (u_segment_mode != 0) {
        float lighting = 0.5 + 0.5 * diff;
        vec3 color;
        if (u_use_submesh_color != 0) {
            color = u_submesh_color;
        } else {
            color = v_segment_color;
        }
        if (length(color) < 0.01) {
            // Unassigned segments: dark red warning colour.
            color = vec3(0.4, 0.1, 0.1);
        }
        frag_color = vec4(color * lighting, u_alpha);
    } else if (u_weight_mode != 0) {
        vec3 heatmap = weight_to_heatmap(v_bone_weight);
        float lighting = 0.6 + 0.4 * diff;
        frag_color = vec4(heatmap * lighting, u_alpha);
    } else {
        vec3 base_color;
        if (u_has_texture != 0) {
            base_color = texture(u_diffuse_tex, v_uv).rgb;
        } else {
            base_color = vec3(0.7, 0.7, 0.7);
        }
        vec3 color = base_color * (u_ambient + u_light_color * diff);
        frag_color = vec4(color, u_alpha);
    }

    if (u_show_mask != 0 && v_mask > 0.0) {
        float darken = mix(1.0, 0.3, v_mask);
        frag_color.rgb *= darken;
    }
}
