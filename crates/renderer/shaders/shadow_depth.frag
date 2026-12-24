#version 450
// The shadow map is a filterable float colour target (wgpu cannot linearly filter a depth texture),
// so the depth is written out explicitly.

layout(location = 0) out float fragDepth;

void main() {
    fragDepth = gl_FragCoord.z;
}
