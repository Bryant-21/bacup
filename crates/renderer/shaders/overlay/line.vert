#version 450

#include "overlay/overlay_params.glsl"

// One instance per segment; six vertices expand it into a screen-space quad.
layout(location = 0) in vec3 in_p0;
layout(location = 1) in vec4 in_c0;
layout(location = 2) in vec3 in_p1;
layout(location = 3) in vec4 in_c1;

layout(location = 0) out vec4 vColor;

void main() {
    int corner = int(gl_VertexIndex);
    int end = (corner == 2 || corner == 3 || corner == 5) ? 1 : 0;
    float side = (corner == 0 || corner == 2 || corner == 3) ? -1.0 : 1.0;

    vec4 a = u_mvp * vec4(in_p0, 1.0);
    vec4 b = u_mvp * vec4(in_p1, 1.0);
    vec4 ca = in_c0;
    vec4 cb = in_c1;

    // GL clipped lines at the near plane; wgpu clip depth is 0..w.
    if (a.z < 0.0 && b.z < 0.0) {
        vColor = vec4(0.0);
        gl_Position = vec4(0.0, 0.0, 2.0, 1.0);
        return;
    }
    if (a.z < 0.0) {
        float t = a.z / (a.z - b.z);
        a = mix(a, b, t);
        ca = mix(ca, cb, t);
    } else if (b.z < 0.0) {
        float t = b.z / (b.z - a.z);
        b = mix(b, a, t);
        cb = mix(cb, ca, t);
    }

    vec2 viewport = u_screen.xy;
    float width = u_screen.z;
    vec2 delta = (b.xy / b.w - a.xy / a.w) * 0.5 * viewport;
    // GL aliased wide lines grow along the minor axis, not perpendicular to the line.
    vec2 minor = abs(delta.x) >= abs(delta.y) ? vec2(0.0, 1.0) : vec2(1.0, 0.0);
    // A few thousandths of a pixel right and down break exact ties on pixel centres the way GL does.
    vec2 offset = minor * side * width / viewport + vec2(1.0, -1.0) * 0.008 / viewport;

    vec4 p = end == 0 ? a : b;
    vColor = end == 0 ? ca : cb;
    gl_Position = vec4((p.xy / p.w + offset) * p.w, p.z, p.w);
}
