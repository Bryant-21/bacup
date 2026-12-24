#version 450
// Final compositing pass - multiplies scene colour by the AO factor.

layout(location = 0) in vec2 vTexCoord;
layout(location = 0) out vec4 fragColor;

layout(set = 0, binding = 0, std140) uniform Params {
    float aoEnabled;
};

layout(set = 1, binding = 0) uniform texture2D sceneTex_t;
layout(set = 1, binding = 1) uniform sampler sceneTex_s;
layout(set = 1, binding = 2) uniform texture2D aoTex_t;
layout(set = 1, binding = 3) uniform sampler aoTex_s;
#define sceneTex sampler2D(sceneTex_t, sceneTex_s)
#define aoTex sampler2D(aoTex_t, aoTex_s)

void main() {
    vec4 sceneColor = textureLod(sceneTex, vTexCoord, 0.0);

    if (aoEnabled > 0.5) {
        float ao = textureLod(aoTex, vTexCoord, 0.0).r;
        sceneColor.rgb *= mix(1.0, ao, 0.85);
    }

    fragColor = sceneColor;
}
