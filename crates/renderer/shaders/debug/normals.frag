#version 450

// GL's 1-pixel line rule (diamond exit), as measured on a GL driver: endpoints snap to 1/256 pixel; a pixel
// is drawn when the segment crosses the diamond |dx| + |dy| < 1/2 around its centre and does not end inside it.
// The interpolation parameter is the centre's position along the major axis, unclamped. Colour is perspective-
// correct, depth linear.
layout(location = 0) flat in vec4 v_ends;
layout(location = 1) flat in vec4 v_depth_w;

layout(location = 0) out vec4 fragColor;

float l1(vec2 p) {
    return abs(p.x) + abs(p.y);
}

void main() {
    vec2 f = gl_FragCoord.xy;
    vec2 a = round(v_ends.xy * 256.0) / 256.0 - f;
    vec2 b = round(v_ends.zw * 256.0) / 256.0 - f;
    vec2 d = b - a;
    if (l1(b) < 0.5) {
        discard;
    }
    // The L1 distance along the segment is piecewise linear, so its minimum is at an end or an axis crossing.
    float nearest = min(l1(a), l1(b));
    if (d.x != 0.0) {
        float t = -a.x / d.x;
        if (t > 0.0 && t < 1.0) {
            nearest = min(nearest, l1(a + t * d));
        }
    }
    if (d.y != 0.0) {
        float t = -a.y / d.y;
        if (t > 0.0 && t < 1.0) {
            nearest = min(nearest, l1(a + t * d));
        }
    }
    if (nearest >= 0.5) {
        discard;
    }
    float t = abs(d.x) >= abs(d.y) ? -a.x / d.x : -a.y / d.y;
    float w = (t / v_depth_w.w) / ((1.0 - t) / v_depth_w.z + t / v_depth_w.w);
    fragColor = mix(vec4(0.0, 0.5, 1.0, 1.0), vec4(1.0, 1.0, 0.0, 1.0), w);
    gl_FragDepth = mix(v_depth_w.x, v_depth_w.y, t);
}
