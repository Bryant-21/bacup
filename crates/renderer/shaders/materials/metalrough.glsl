// metalrough.glsl - Fallout 76 (BGSM v20-22 "PBR") surface decode and reflectance model.
//
// Clean-room: written from the behaviour described in mods/fallout4-community-shaders
// (docs/research/fo76-pbr-port.md section 6, src/Materials/Bgsm22Pbrm.h, the BGSM22 notes in
// res/Lighting/*), which were checked against the game's compiled shaders. Each constant carries a
// confidence tag: [high] read from the game, [medium] inferred from the game with a gap,
// [low] chosen by us or by FO4CS.
//
// The FO76 model is specular-glossiness in disguise: `_r` states F0 directly and `_d` is the diffuse albedo
// (authored black on bare metal), so there is no metalness input. Units follow the game: a light of colour C
// lights a white Lambert surface to C * N.L, with no 1/pi.
#ifndef METALROUGH_GLSL
#define METALROUGH_GLSL

// [high] FO76 G-buffer fill writes 0.04 F0 when a material has no `_r`.
const float FO76_DEFAULT_F0 = 0.04;
// [low] Perceptual-roughness floor; FO4CS's value, keeps the GGX peak finite at full gloss.
const float FO76_MIN_ROUGHNESS = 0.045;
// [high] Translucency term needs `_l`.B * transmissive scale above this.
const float FO76_TRANSLUCENCY_GATE = 0.001;
// [medium] Composite scales indirect specular by this (fCompositeIndirectSpecularInfluence).
const float FO76_INDIRECT_SPECULAR_INFLUENCE = 0.8;
// [medium] Composite raises the scaled, Fresnel-weighted reflection to this power (exposure 1 here).
const float FO76_INDIRECT_SPECULAR_EXPONENT = 0.8;
// [high] The prepass packs turbulence into seven bits.
const float FO76_TURBULENCE_STEPS = 127.0;
// [high] The sun reaches through a thick object until the receiver lies this far (game units) behind the
// object's light-facing surface.
const float FO76_THICK_SUN_DEPTH = 0.6;
// [high] Emission is authored as a display brightness against the camera exposure, capped here.
const float FO76_EMISSIVE_DISPLAY_CAP = 4.0;
// [low] The studio's camera exposure in display units per nit: EV100 4, the centre of FO76's interior
// imagespaces (DefaultImageSpace76_EV4_*) and of its exterior window (2 to 6). The EV100 to exposure
// mapping 0.8333 / 2^EV100 is the game's [high]; the studio EV is our choice, not calibrated in game.
const float FO76_STUDIO_EXPOSURE = 0.8333 / 16.0;

struct Fo76Surface {
    vec3 diffuse;       // linear diffuse albedo, already darkened by F0
    vec3 f0;            // linear reflectance at normal incidence
    float roughness;    // perceptual (1 - smoothness)
    float ao;
    float translucency; // `_l`.B * transmissive scale, 0 when off
    vec3 transmissionTint; // subsurface colour, times the albedo when the material mixes them
    float turbulence;   // flattens the transmission lobe towards 0.5
};

// TranslucencyTurbulence as the game stores it: clamped and quantised to seven bits.
float fo76QuantiseTurbulence(float turbulence)
{
    return floor(clamp(turbulence, 0.0, 1.0) * FO76_TURBULENCE_STEPS + 0.5) / FO76_TURBULENCE_STEPS;
}

vec3 fo76LinearToSrgb(vec3 c)
{
    c = clamp(c, 0.0, 1.0);
    return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(vec3(0.0031308), c));
}

// `_r` is either colour BC1 (sRGB-flagged) or one-channel BC4 (linear). The loader decodes both to
// linear RGBA8, BC4 as (r, 0, 0); no physical F0 has zero green and blue, so that pattern is splatted.
// A translucent material keeps only the red channel [medium].
vec3 fo76DecodeReflectance(vec3 texel, bool translucent)
{
    if (translucent || (texel.g == 0.0 && texel.b == 0.0))
        return vec3(texel.r);
    return texel;
}

// GGX / Trowbridge-Reitz with alpha = roughness^2 [high]. The denominator floor stands in for the
// game's own guard [low on the exact value].
float fo76DistributionGGX(float NdotH, float roughness)
{
    float alpha = roughness * roughness;
    float alpha2 = alpha * alpha;
    float d = max(NdotH * NdotH * (alpha2 - 1.0) + 1.0, 1e-4);
    return alpha2 / (M_PI * d * d);
}

// Smith with Schlick-GGX G1 and k = alpha / 2, folded with the 1 / (4 N.L N.V) of the
// microfacet denominator [high].
float fo76Visibility(float NdotL, float NdotV, float roughness)
{
    float k = 0.5 * roughness * roughness;
    float gl = NdotL * (1.0 - k) + k;
    float gv = NdotV * (1.0 - k) + k;
    return 0.25 / max(gl * gv, 1e-4);
}

// Spherical-gaussian Schlick fit with an RGB F0 [high on the form; the linear constant is the
// game's 1.0 rather than the published 6.98316, medium].
vec3 fo76Fresnel(vec3 f0, float VdotH)
{
    float v = clamp(VdotH, 0.0, 1.0);
    float w = exp2((-5.55473 * v - 1.0) * v);
    return f0 + (1.0 - f0) * w;
}

// One light's diffuse and specular, before shadowing. Plain Lambert diffuse without Fresnel
// weighting; specular shares the diffuse's units (no extra pi) [high].
void fo76DirectLight(Fo76Surface s, vec3 N, vec3 V, vec3 L, vec3 lightColor, out vec3 diffuse, out vec3 specular)
{
    diffuse = vec3(0.0);
    specular = vec3(0.0);
    float NdotL = dot(N, L);
    if (NdotL <= 0.0)
        return;
    vec3 H = normalize(L + V);
    float NdotV = max(dot(N, V), 1e-4);
    float NdotH = max(dot(N, H), 0.0);
    float VdotH = max(dot(V, H), 0.0);
    vec3 radiance = lightColor * NdotL;
    diffuse = s.diffuse * radiance;
    specular = fo76DistributionGGX(NdotH, s.roughness) * fo76Visibility(NdotL, NdotV, s.roughness)
             * fo76Fresnel(s.f0, VdotH) * radiance;
}

// Back-lit transmission of a translucent surface. The lobe peaks when the viewer looks into the
// light through the surface, and turbulence flattens it towards 0.5 [high]. The game takes the
// larger of this and the lit diffuse per light [high], so the caller combines with max().
vec3 fo76Transmission(Fo76Surface s, vec3 N, vec3 V, vec3 L, vec3 lightColor)
{
    if (s.translucency <= FO76_TRANSLUCENCY_GATE)
        return vec3(0.0);
    float through = max(dot(V, -L), 0.0);
    float lobe = max(mix(dot(L, -N) * through * through, 0.5, s.turbulence), 0.0);
    return s.transmissionTint * s.translucency * lobe * lightColor;
}

// How much of the sun gets through a thick object, from the depth between the receiver and the nearest
// occluder towards the light (both in game units): all of it at the surface, none 0.6 units in [high].
float fo76ThickSunVisibility(float depthBehindOccluder)
{
    return clamp(1.0 - depthBehindOccluder / FO76_THICK_SUN_DEPTH, 0.0, 1.0);
}

// The radiance factor of an exposure-referred emitter. `param` > 0 is LumEmittance (luminance mode,
// display = E * L); `param` < 0 is -(2^AdaptativeEmissive_ExposureOffset) (adaptive mode, display =
// clamp(E * 2^offset, min, max)); 0 keeps the authored constant. Both modes cap the display at 4 [high].
// E is the studio's camera exposure scaled by the viewer's; dividing by the viewer's exposure keeps the
// display value fixed after the output transform multiplies it back.
float fo76EmissiveExposureScale(float param, float adaptiveMin, float adaptiveMax, float viewerExposure)
{
    if (param == 0.0)
        return 1.0;
    float viewer = max(viewerExposure, 1e-4);
    float cameraExposure = FO76_STUDIO_EXPOSURE * viewer;
    float display = param > 0.0
        ? cameraExposure * param
        : clamp(cameraExposure * -param, adaptiveMin, max(adaptiveMin, adaptiveMax));
    return min(display, FO76_EMISSIVE_DISPLAY_CAP) / viewer;
}

// Split-sum environment specular, then the composite's influence and response curve. `brdf` is the
// (scale, bias) pair of the BRDF LUT at (N.V, roughness).
vec3 fo76IndirectSpecular(Fo76Surface s, vec3 prefiltered, vec2 brdf)
{
    vec3 reflected = prefiltered * (s.f0 * brdf.x + brdf.y) * s.ao * FO76_INDIRECT_SPECULAR_INFLUENCE;
    return pow(max(reflected, vec3(0.0)), vec3(FO76_INDIRECT_SPECULAR_EXPONENT));
}

#endif // METALROUGH_GLSL
