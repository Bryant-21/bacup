#version 450
// Vertex points of one SFScene mesh: each vertex of the interleaved buffer is an instance drawn as a square
// of uPoint.x pixels (GL_POINTS with gl_PointSize; wgpu points are always one pixel).

layout(set = 0, binding = 0, std140) uniform Params {
    mat4 uMvp;
    vec4 uPoint;   // size in pixels, viewport width, viewport height
};

layout(location = 0) in vec3 inPos;

void main() {
    vec4 clip = uMvp * vec4(inPos, 1.0);
    vec2 corner = vec2(float(gl_VertexIndex & 1), float(gl_VertexIndex >> 1)) * 2.0 - 1.0;
    clip.xy += corner * (uPoint.x * 0.5) * 2.0 / uPoint.yz * clip.w;
    gl_Position = clip;
}
