#version 450
// Screen-space ambient occlusion by hemisphere sampling of the depth buffer and view-space normals.
// Samples use textureLod: the early return below makes the rest non-uniform control flow.

layout(location = 0) in vec2 vTexCoord;
layout(location = 0) out float fragAO;

layout(set = 0, binding = 0, std140) uniform Params {
    mat4 projection;
    mat4 invProjection;
    vec3 samples[32];
    float screenWidth;
    float screenHeight;
    float radius;
    float bias;
    float intensity;
    int numSamples;
};

layout(set = 1, binding = 0) uniform texture2D depthTex_t;
layout(set = 1, binding = 1) uniform sampler depthTex_s;
layout(set = 1, binding = 2) uniform texture2D normalTex_t;
layout(set = 1, binding = 3) uniform sampler normalTex_s;
layout(set = 1, binding = 4) uniform texture2D noiseTex_t;
layout(set = 1, binding = 5) uniform sampler noiseTex_s;
#define depthTex sampler2D(depthTex_t, depthTex_s)
#define normalTex sampler2D(normalTex_t, normalTex_s)
#define noiseTex sampler2D(noiseTex_t, noiseTex_s)

// A half-resolution pixel centre lies on a texel corner of the full-resolution depth and normal textures.
// GL's bottom-up v resolved that corner to one specific texel; top-down v would round the other way in y,
// so the texel is picked explicitly in GL orientation (up and right of the corner).
vec2 glNearest(vec2 uv, vec2 size) {
    vec2 texel = floor(vec2(uv.x, 1.0 - uv.y) * size + vec2(0.001));
    texel.y = size.y - 1.0 - texel.y;
    return (texel + 0.5) / size;
}

// uv is top-down, so NDC y is flipped; depth is 0..1.
vec3 viewPosFromDepth(vec2 uv, float depth) {
    vec4 ndc = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    vec4 viewPos = invProjection * ndc;
    return viewPos.xyz / viewPos.w;
}

void main() {
    vec2 fullSize = vec2(textureSize(depthTex, 0));
    vec2 centerUv = glNearest(vTexCoord, fullSize);
    float depth = textureLod(depthTex, centerUv, 0.0).r;
    if (depth >= 1.0) {
        fragAO = 1.0;
        return;
    }

    vec3 fragPos = viewPosFromDepth(vTexCoord, depth);
    vec3 normal = textureLod(normalTex, centerUv, 0.0).rgb;
    normal = normalize(normal * 2.0 - 1.0);

    // The 4x4 noise tile is indexed bottom-up, as the GL original did.
    vec2 noiseScale = vec2(screenWidth, screenHeight) / 4.0;
    vec2 glUv = vec2(vTexCoord.x, 1.0 - vTexCoord.y);
    vec3 randomVec = textureLod(noiseTex, glUv * noiseScale, 0.0).rgb * 2.0 - 1.0;

    vec3 tangent = normalize(randomVec - normal * dot(randomVec, normal));
    vec3 bitangent = cross(normal, tangent);
    mat3 TBN = mat3(tangent, bitangent, normal);

    float occlusion = 0.0;
    for (int i = 0; i < numSamples; i++) {
        vec3 samplePos = fragPos + TBN * samples[i] * radius;

        vec4 offset = projection * vec4(samplePos, 1.0);
        offset.xyz /= offset.w;
        vec2 sampleUv = vec2(offset.x * 0.5 + 0.5, 0.5 - offset.y * 0.5);

        float sampleDepth = textureLod(depthTex, sampleUv, 0.0).r;
        vec3 sampleViewPos = viewPosFromDepth(sampleUv, sampleDepth);

        float rangeCheck = smoothstep(0.0, 1.0, radius / abs(fragPos.z - sampleViewPos.z));
        occlusion += (sampleViewPos.z >= samplePos.z + bias ? 1.0 : 0.0) * rangeCheck;
    }

    occlusion = 1.0 - (occlusion / float(numSamples)) * intensity;
    fragAO = clamp(occlusion, 0.0, 1.0);
}
