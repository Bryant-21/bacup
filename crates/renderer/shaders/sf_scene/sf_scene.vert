#version 450
// SFScene vertex shader. View-space lighting basis; the world
// position goes to the fragment shader for the shadow lookup.

#include "sf_scene/sf_params.glsl"

layout(location = 0) in vec3 inPos;
layout(location = 1) in vec3 inNormal;
layout(location = 2) in vec3 inTangent;
layout(location = 3) in vec3 inBitangent;
layout(location = 4) in vec4 inColor;
layout(location = 5) in vec2 inUV1;
layout(location = 6) in vec2 inUV2;

layout(location = 0) out vec4 vTexCoord;  // (uv1.xy, uv2.xy)
layout(location = 1) out vec4 vColor;
layout(location = 2) out vec3 vBtn0;      // columns (B, T, N) of the view-space basis
layout(location = 3) out vec3 vBtn1;
layout(location = 4) out vec3 vBtn2;
layout(location = 5) out vec3 vViewDir;
layout(location = 6) out vec3 vLightDir;
layout(location = 7) out vec3 vPosWorld;

void main() {
    vec4 worldPos = uModel * vec4(inPos, 1.0);
    vec4 viewPos  = uView * worldPos;
    gl_Position   = uProj * viewPos;

    mat3 normalMat = mat3(uNormalMat);
    vBtn0 = normalize(normalMat * inBitangent);
    vBtn1 = normalize(normalMat * inTangent);
    vBtn2 = normalize(normalMat * inNormal);

    vViewDir  = -viewPos.xyz;
    vLightDir = mat3(uView) * uKeyDirWorld.xyz;
    vTexCoord = vec4(inUV1, inUV2);
    vColor    = inColor;
    vPosWorld = worldPos.xyz;
}
