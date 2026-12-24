#version 450

#include "skinned/skinned_params.glsl"

layout(location = 0) in vec3 in_position;
layout(location = 1) in vec3 in_normal;
layout(location = 2) in vec2 in_uv;
layout(location = 3) in vec4 in_bone_weights;
layout(location = 4) in ivec4 in_bone_indices;
layout(location = 5) in vec3 in_segment_color;
layout(location = 6) in vec4 in_vertex_color;
layout(location = 7) in float in_mask;

layout(location = 0) out vec3 v_normal;
layout(location = 1) out vec2 v_uv;
layout(location = 2) out vec3 v_world_pos;
layout(location = 3) out float v_bone_weight;
layout(location = 4) out vec3 v_segment_color;
layout(location = 5) out vec4 v_vertex_color;
layout(location = 6) out float v_mask;

void main() {
    vec4 pos = vec4(in_position, 1.0);
    vec3 norm = in_normal;

    v_bone_weight = 0.0;
    if (u_weight_mode != 0) {
        if (u_selected_bone >= 0) {
            for (int i = 0; i < 4; i++) {
                if (in_bone_indices[i] == u_selected_bone) {
                    v_bone_weight = in_bone_weights[i];
                    break;
                }
            }
        } else {
            // Total weight sum highlights unweighted vertices.
            v_bone_weight = in_bone_weights[0] + in_bone_weights[1]
                          + in_bone_weights[2] + in_bone_weights[3];
            v_bone_weight = clamp(v_bone_weight, 0.0, 1.0);
        }
    }

    v_segment_color = in_segment_color;
    v_vertex_color = in_vertex_color;
    v_mask = in_mask;

    if (u_skinned != 0) {
        mat4 skin_matrix = mat4(0.0);
        for (int i = 0; i < 4; i++) {
            if (in_bone_weights[i] > 0.0) {
                skin_matrix += u_bone_matrices[in_bone_indices[i]] * in_bone_weights[i];
            }
        }
        pos = skin_matrix * pos;
        norm = mat3(skin_matrix) * norm;
    }

    v_world_pos = (u_model * pos).xyz;
    v_normal = normalize(u_normal_matrix * norm);
    v_uv = in_uv;
    gl_Position = u_mvp * pos;
}
