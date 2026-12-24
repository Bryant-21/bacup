#version 450
// Fullscreen triangle with no vertex buffer, shared by every IBL pass.
// vTexCoord.y is 0 on the first texture row (top in wgpu), so the written texels match GL's memory order.
layout(location = 0) out vec2 vTexCoord;
void main() {
    float x = float((gl_VertexIndex & 1) << 2) - 1.0;
    float y = float((gl_VertexIndex & 2) << 1) - 1.0;
    vTexCoord = vec2(x + 1.0, 1.0 - y) * 0.5;
    gl_Position = vec4(x, y, 0.0, 1.0);
}
