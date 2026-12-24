// skinned_params.glsl - the single uniform block of the skinned program (both stages).
// Mirrored by `skinned::SkinnedParams` (encase). Keep member order and types in sync.
// Flags are int: naga rejects bool in a uniform block.
#ifndef SKINNED_PARAMS_GLSL
#define SKINNED_PARAMS_GLSL

layout(set = 0, binding = 0, std140) uniform Params {
    mat4 u_mvp;
    mat4 u_model;
    mat3 u_normal_matrix;
    mat4 u_bone_matrices[128];

    vec3 u_light_dir;
    vec3 u_light_color;
    vec3 u_ambient;
    vec3 u_submesh_color;

    float u_alpha;
    int u_selected_bone;
    int u_skinned;
    int u_weight_mode;
    int u_has_texture;
    int u_segment_mode;
    int u_use_submesh_color;
    int u_vertex_color_mode;
    int u_show_mask;
};

#endif
