#version 450
// Equirect HDR image -> one cube face.
#include "ibl/cube_face_dir.glsl"

layout(location = 0) in vec2 vUV;
layout(location = 0) out vec4 fragColor;

layout(set = 0, binding = 0, std140) uniform Params {
    int face;
};

layout(set = 1, binding = 0) uniform texture2D src_t;
layout(set = 1, binding = 1) uniform sampler src_s;
#define src sampler2D(src_t, src_s)

const float PI = 3.14159265359;

void main() {
    vec3 d = faceDir(face, vUV);
    float u = 0.5 + atan(d.z, d.x) / (2.0 * PI);
    float v = 0.5 - asin(clamp(d.y, -1.0, 1.0)) / PI;
    fragColor = texture(src, vec2(u, v));
}
