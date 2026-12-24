#version 450
// GGX-prefiltered cube face (Epic split-sum), one roughness step.
#include "ibl/cube_face_dir.glsl"

layout(location = 0) in vec2 vUV;
layout(location = 0) out vec4 fragColor;

layout(set = 0, binding = 0, std140) uniform Params {
    int face;
    float roughness;
    float srcFaceSize;
};

layout(set = 1, binding = 0) uniform textureCube srcCube_t;
layout(set = 1, binding = 1) uniform sampler srcCube_s;
#define srcCube samplerCube(srcCube_t, srcCube_s)

const float PI = 3.14159265359;
const uint SAMPLES = 256u;

float radicalInverse_VdC(uint bits) {
    bits = (bits << 16u) | (bits >> 16u);
    bits = ((bits & 0x55555555u) << 1u) | ((bits & 0xAAAAAAAAu) >> 1u);
    bits = ((bits & 0x33333333u) << 2u) | ((bits & 0xCCCCCCCCu) >> 2u);
    bits = ((bits & 0x0F0F0F0Fu) << 4u) | ((bits & 0xF0F0F0F0u) >> 4u);
    bits = ((bits & 0x00FF00FFu) << 8u) | ((bits & 0xFF00FF00u) >> 8u);
    return float(bits) * 2.3283064365386963e-10;
}
vec2 hammersley(uint i, uint N) {
    return vec2(float(i)/float(N), radicalInverse_VdC(i));
}
vec3 importanceSampleGGX(vec2 Xi, vec3 N, float r) {
    float a = r * r;
    float phi = 2.0 * PI * Xi.x;
    float cosT = sqrt((1.0 - Xi.y) / (1.0 + (a*a - 1.0) * Xi.y));
    float sinT = sqrt(max(1.0 - cosT * cosT, 0.0));
    vec3 H = vec3(cos(phi)*sinT, sin(phi)*sinT, cosT);
    vec3 up = abs(N.z) < 0.999 ? vec3(0.0, 0.0, 1.0) : vec3(1.0, 0.0, 0.0);
    vec3 T = normalize(cross(up, N));
    vec3 B = cross(N, T);
    return normalize(T*H.x + B*H.y + N*H.z);
}
float distributionGGX(float NdH, float r) {
    float a = r * r;
    float a2 = a * a;
    float denom = NdH * NdH * (a2 - 1.0) + 1.0;
    return a2 / (PI * denom * denom);
}

void main() {
    vec3 N = faceDir(face, vUV);
    vec3 R = N;
    vec3 V = R;
    vec3 prefiltered = vec3(0.0);
    float totalWeight = 0.0;
    for (uint i = 0u; i < SAMPLES; ++i) {
        vec2 Xi = hammersley(i, SAMPLES);
        vec3 H = importanceSampleGGX(Xi, N, roughness);
        vec3 L = normalize(2.0 * dot(V, H) * H - V);
        float NdL = max(dot(N, L), 0.0);
        if (NdL > 0.0) {
            float NdH = max(dot(N, H), 0.0001);
            float HdV = max(dot(H, V), 0.0001);
            float D = distributionGGX(NdH, max(roughness, 0.001));
            float pdf = D * NdH / (4.0 * HdV) + 0.0001;
            float saTexel  = 4.0 * PI / (6.0 * srcFaceSize * srcFaceSize);
            float saSample = 1.0 / (float(SAMPLES) * pdf + 0.0001);
            float lod = roughness == 0.0 ? 0.0 : 0.5 * log2(saSample / saTexel);
            prefiltered += textureLod(srcCube, L, lod).rgb * NdL;
            totalWeight += NdL;
        }
    }
    fragColor = vec4(prefiltered / max(totalWeight, 0.0001), 1.0);
}
