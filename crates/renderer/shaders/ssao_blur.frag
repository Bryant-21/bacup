#version 450
// Bilateral blur for SSAO - smooths AO noise while preserving depth edges.

layout(location = 0) in vec2 vTexCoord;
layout(location = 0) out float fragAO;

layout(set = 0, binding = 0, std140) uniform Params {
    float texelSizeX;
    float texelSizeY;
    float blurDirX;
    float blurDirY;
};

layout(set = 1, binding = 0) uniform texture2D aoTex_t;
layout(set = 1, binding = 1) uniform sampler aoTex_s;
layout(set = 1, binding = 2) uniform texture2D depthTex_t;
layout(set = 1, binding = 3) uniform sampler depthTex_s;
#define aoTex sampler2D(aoTex_t, aoTex_s)
#define depthTex sampler2D(depthTex_t, depthTex_s)

// A half-resolution pixel centre lies on a texel corner of the full-resolution depth and normal textures.
// GL's bottom-up v resolved that corner to one specific texel; top-down v would round the other way in y,
// so the texel is picked explicitly in GL orientation (up and right of the corner).
vec2 glNearest(vec2 uv, vec2 size) {
    vec2 texel = floor(vec2(uv.x, 1.0 - uv.y) * size + vec2(0.001));
    texel.y = size.y - 1.0 - texel.y;
    return (texel + 0.5) / size;
}

void main() {
    vec2 fullSize = vec2(textureSize(depthTex, 0));
    float centerDepth = textureLod(depthTex, glNearest(vTexCoord, fullSize), 0.0).r;

    float result = 0.0;
    float totalWeight = 0.0;

    for (int i = -2; i <= 2; i++) {
        vec2 sampleUV = vTexCoord + vec2(blurDirX, blurDirY) * vec2(texelSizeX, texelSizeY) * float(i);

        float sampleAO = textureLod(aoTex, sampleUV, 0.0).r;
        float sampleDepth = textureLod(depthTex, glNearest(sampleUV, fullSize), 0.0).r;

        float depthDiff = abs(centerDepth - sampleDepth);
        float weight = exp(-depthDiff * 1000.0);

        result += sampleAO * weight;
        totalWeight += weight;
    }

    fragAO = result / max(totalWeight, 0.001);
}
