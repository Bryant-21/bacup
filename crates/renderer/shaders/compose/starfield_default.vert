#version 450
// Starfield material on the FO4 backend's path (a Starfield NIF drawn by the shared scene renderer rather than
// SFScene): the FO4 backend's vertex attributes feeding the SFScene fragment shader (sf_scene/sf_scene.frag),
// so both paths composite and shade a .mat the same way. Outputs match sf_scene/sf_scene.vert.

#include "sf_scene/sf_params.glsl"

layout(location = 0) in vec3 in_position;
layout(location = 1) in vec3 in_normal;
layout(location = 2) in vec2 in_texcoord;
layout(location = 3) in vec2 in_texcoord2;
layout(location = 4) in vec3 in_tangent;
layout(location = 5) in vec3 in_bitangent;
layout(location = 6) in vec4 in_color;

layout(location = 0) out vec4 vTexCoord;  // (uv1.xy, uv2.xy)
layout(location = 1) out vec4 vColor;
layout(location = 2) out vec3 vBtn0;      // view-space bitangent, tangent, normal
layout(location = 3) out vec3 vBtn1;
layout(location = 4) out vec3 vBtn2;
layout(location = 5) out vec3 vViewDir;
layout(location = 6) out vec3 vLightDir;
layout(location = 7) out vec3 vPosWorld;

void main() {
    vec4 worldPos = uModel * vec4(in_position, 1.0);
    vec4 viewPos = uView * worldPos;
    gl_Position = uProj * viewPos;

    mat3 normalMat = mat3(uNormalMat);
    vBtn0 = normalize(normalMat * in_bitangent);
    vBtn1 = normalize(normalMat * in_tangent);
    vBtn2 = normalize(normalMat * in_normal);

    vViewDir = -viewPos.xyz;
    vLightDir = mat3(uView) * uKeyDirWorld.xyz;
    vTexCoord = vec4(in_texcoord, in_texcoord2);
    vColor = in_color;
    vPosWorld = worldPos.xyz;
}
