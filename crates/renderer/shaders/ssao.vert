#version 450
// Fullscreen triangle for the SSAO, blur and composite passes (no vertex buffer).
// vTexCoord is top-down (wgpu); the GL original was bottom-up.

layout(location = 0) out vec2 vTexCoord;

void main() {
    float x = float((gl_VertexIndex & 1) << 2) - 1.0;
    float y = float((gl_VertexIndex & 2) << 1) - 1.0;
    vTexCoord = vec2((x + 1.0) * 0.5, 1.0 - (y + 1.0) * 0.5);
    gl_Position = vec4(x, y, 0.0, 1.0);
}
