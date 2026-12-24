#version 450
// Cosine-weighted hemispherical convolution of a cube face for diffuse IBL.
#include "ibl/cube_face_dir.glsl"

layout(location = 0) in vec2 vUV;
layout(location = 0) out vec4 fragColor;

layout(set = 0, binding = 0, std140) uniform Params {
    int face;
};

layout(set = 1, binding = 0) uniform textureCube srcCube_t;
layout(set = 1, binding = 1) uniform sampler srcCube_s;
#define srcCube samplerCube(srcCube_t, srcCube_s)

const float PI = 3.14159265359;

void main() {
    vec3 N = faceDir(face, vUV);
    vec3 up = abs(N.y) < 0.999 ? vec3(0.0, 1.0, 0.0) : vec3(0.0, 0.0, 1.0);
    vec3 right = normalize(cross(up, N));
    up = normalize(cross(N, right));

    vec3 irradiance = vec3(0.0);
    float nSamples = 0.0;
    const float delta = 0.025;
    for (float phi = 0.0; phi < 2.0 * PI; phi += delta) {
        for (float theta = 0.0; theta < 0.5 * PI; theta += delta) {
            vec3 ts = vec3(sin(theta) * cos(phi), sin(theta) * sin(phi), cos(theta));
            vec3 sd = ts.x * right + ts.y * up + ts.z * N;
            irradiance += texture(srcCube, sd).rgb * cos(theta) * sin(theta);
            nSamples += 1.0;
        }
    }
    fragColor = vec4(PI * irradiance / nSamples, 1.0);
}
