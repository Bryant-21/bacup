#version 450
// Shared effect vertex shader - used by all games.

#include "materials/effect_emissive.glsl"

layout(location = 0) in vec3 in_position;
layout(location = 1) in vec3 in_normal;
layout(location = 2) in vec2 in_texcoord;
layout(location = 4) in vec3 in_tangent;
layout(location = 5) in vec3 in_bitangent;
layout(location = 6) in vec4 in_color;

layout(location = 0) out vec2  vTexCoord;
layout(location = 1) out vec3  vNormalWorld;
layout(location = 2) out vec3  vPosWorld;
layout(location = 3) out vec3  vTangentWorld;
layout(location = 4) out vec3  vBitangentWorld;
layout(location = 5) out vec4  vVertexColor;

void main() {
    gl_Position = u_mvp * vec4(in_position, 1.0);

    vec2 rawUV = in_texcoord;
    vTexCoord = rawUV * uvScaleOffset.xy + uvScaleOffset.zw;

    vec4 pw = u_model * vec4(in_position, 1.0);
    vPosWorld = pw.xyz / pw.w;

    mat3 modelRot = mat3(u_model);
    vNormalWorld    = normalize(modelRot * in_normal);
    vTangentWorld   = normalize(modelRot * in_tangent);
    vBitangentWorld = normalize(modelRot * in_bitangent);

    vVertexColor = in_color;
}
