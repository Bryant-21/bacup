#version 450
// One box-filtered mip step of a cube face: bilinear at the destination texel centre averages 2x2 texels.
layout(location = 0) in vec2 vUV;
layout(location = 0) out vec4 fragColor;

layout(set = 0, binding = 0) uniform texture2D src_t;
layout(set = 0, binding = 1) uniform sampler src_s;
#define src sampler2D(src_t, src_s)

void main() {
    fragColor = texture(src, vUV);
}
