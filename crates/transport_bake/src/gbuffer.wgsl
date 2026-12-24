// Rendered at half the engine capture edge, so the mip bias of -1 picks the mip the 512-wide capture would.
// The offline G-buffer: what SurfelExtractCS reads from the engine's frame (depth -> world position, RT22 albedo,
// RT20 normal), written directly at the extract's strided sample points.

struct Camera {
    eye: vec4<f32>,
    right: vec4<f32>,    // w: tan of the horizontal half-FOV
    up: vec4<f32>,       // w: tan of the vertical half-FOV
    forward: vec4<f32>,  // w: near plane
    // xy: NDC shift that puts the engine's sample point on this target's pixel centre; z: far plane.
    jitter: vec4<f32>,
};

@group(0) @binding(0) var<uniform> cam: Camera;
@group(0) @binding(1) var diffuse: texture_2d_array<f32>;
@group(0) @binding(2) var diffuse_sampler: sampler;

struct VIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) layer: u32,
    @location(5) flags: u32,
};

struct VOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec3<f32>,
    @location(4) @interpolate(flat) layer: u32,
    @location(5) @interpolate(flat) flags: u32,
};

@vertex
fn vs_main(v: VIn) -> VOut {
    var out: VOut;
    let d = v.position - cam.eye.xyz;
    let z = dot(d, cam.forward.xyz);
    let near = cam.forward.w;
    let far = cam.jitter.z;
    let ndc_xy = vec2<f32>(dot(d, cam.right.xyz) / cam.right.w, dot(d, cam.up.xyz) / cam.up.w);
    // Perspective with depth 0 at the near plane and 1 at the far plane.
    let clip = vec4<f32>(ndc_xy + cam.jitter.xy * z, (z - near) * far / (far - near), z);
    out.clip = clip;
    out.world = v.position;
    out.normal = v.normal;
    out.uv = v.uv;
    out.color = v.color.rgb;
    out.layer = v.layer;
    out.flags = v.flags;
    return out;
}

struct FOut {
    @location(0) position: vec4<f32>,
    @location(1) albedo: vec4<f32>,
    @location(2) normal: vec4<f32>,
};

@fragment
fn fs_main(in: VOut, @builtin(front_facing) front: bool) -> FOut {
    let texel = textureSampleBias(diffuse, diffuse_sampler, in.uv, i32(in.layer), -1.0);
    let threshold = f32((in.flags >> 8u) & 255u);
    if threshold > 0.0 && texel.a * 255.0 < threshold {
        discard;
    }
    var n = normalize(in.normal);
    // Only two-sided shapes reach here back-facing (the one-sided pipeline culls); the engine flips their normal.
    if !front {
        n = -n;
    }
    var out: FOut;
    out.position = vec4<f32>(in.world, 1.0);
    out.albedo = vec4<f32>(clamp(texel.rgb * in.color, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
    out.normal = vec4<f32>(n, 0.0);
    return out;
}
