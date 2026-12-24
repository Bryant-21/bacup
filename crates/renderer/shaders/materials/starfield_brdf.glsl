// starfield_brdf.glsl - Starfield metal/rough surface response (ModBox21's own formulation).
//
// Units: a light colour is irradiance at normal incidence over pi (the editor's convention), so a white Lambert
// surface lit head-on returns its albedo, and every specular term is pi * BRDF * NdotL.
//
// Sources and confidence (no game shader code is reproduced):
//   metal/rough split, F0 = mix(0.04, base, metalness) .... high   (.mat TextureSetKind "MetalRough"; 4% is the
//                                                                    dielectric default of the public renderers)
//   GGX / Trowbridge-Reitz D, alpha = roughness^2 ......... high   (NifSkope / fo76utils Starfield renderers)
//   Smith-Schlick visibility, k = alpha / 2 ............... medium (same renderers; also the LUT's k)
//   Schlick Fresnel, (1 - cos)^5 ........................... high for the form, medium for the exponent
//   Burley retro-reflective diffuse ........................ medium (the fd90 = 0.5 + 2 r LdotH^2 form)
//   diffuse energy factor (1 - F0) ......................... medium-low
//   split-sum environment through the GGX LUT (R, G) ....... medium
//   specular occlusion from AO (Lagarde 2014) .............. low: Starfield's own term is unknown
//   thin translucency as wrapped back lighting ............. low: shape guessed from TransmittanceWidth
#ifndef STARFIELD_BRDF_GLSL
#define STARFIELD_BRDF_GLSL

const float SF_DIELECTRIC_F0 = 0.04;
// 8-bit roughness 0 would give a delta lobe that no light rig can show.
const float SF_MIN_ROUGHNESS = 0.045;

struct SfSurface {
    vec3  baseColor;     // linear
    float roughness;     // perceptual
    float metalness;
    float ao;
    vec3  N;             // unit, same space as V and L
    float opacity;
    vec3  emissive;      // linear radiance in light units
    float transmissive;  // thin-surface transmission, 0 when the material has none
};

struct SfLit {
    vec3 diffuse;
    vec3 specular;
};

float sfSchlickWeight(float cosTheta) {
    float m = clamp(1.0 - cosTheta, 0.0, 1.0);
    float m2 = m * m;
    return m2 * m2 * m;
}

vec3 sfSpecularF0(SfSurface s) {
    return mix(vec3(SF_DIELECTRIC_F0), s.baseColor, s.metalness);
}

vec3 sfDiffuseColor(SfSurface s) {
    return s.baseColor * (1.0 - s.metalness);
}

float sfAlpha(float roughness) {
    float r = max(roughness, SF_MIN_ROUGHNESS);
    return r * r;
}

// pi * D_GGX.
float sfGgxDistance(float NdotH, float alpha) {
    float a2 = alpha * alpha;
    float t = NdotH * NdotH * (a2 - 1.0) + 1.0;
    return a2 / (t * t);
}

// G / (4 NdotL NdotV) with the Schlick form of Smith's term.
float sfSmithVisibility(float NdotL, float NdotV, float alpha) {
    float k = 0.5 * alpha;
    return 0.25 / ((NdotL * (1.0 - k) + k) * (NdotV * (1.0 - k) + k));
}

// Burley's retro-reflection: brighter grazing response on rough surfaces, darker on smooth ones.
float sfBurleyDiffuse(float NdotL, float NdotV, float LdotH, float roughness) {
    float edge = 2.0 * roughness * LdotH * LdotH - 0.5;
    return (1.0 + edge * sfSchlickWeight(NdotL)) * (1.0 + edge * sfSchlickWeight(NdotV));
}

// One directional light; L points at the light, radiance is its colour.
SfLit sfDirectLight(SfSurface s, vec3 V, vec3 L, vec3 radiance) {
    SfLit lit = SfLit(vec3(0.0), vec3(0.0));
    float NdotL = dot(s.N, L);
    if (!(NdotL > 0.0)) return lit;
    vec3 H = normalize(L + V);
    float NdotV = max(dot(s.N, V), 1e-4);
    float NdotH = clamp(dot(s.N, H), 0.0, 1.0);
    float LdotH = clamp(dot(L, H), 0.0, 1.0);
    float alpha = sfAlpha(s.roughness);
    vec3 f0 = sfSpecularF0(s);

    vec3 F = f0 + (1.0 - f0) * sfSchlickWeight(LdotH);
    lit.specular = F * (sfGgxDistance(NdotH, alpha) * sfSmithVisibility(NdotL, NdotV, alpha) * NdotL) * radiance;
    lit.diffuse = sfDiffuseColor(s) * (1.0 - f0) * (sfBurleyDiffuse(NdotL, NdotV, LdotH, s.roughness) * NdotL) * radiance;
    return lit;
}

// Light arriving through a thin surface from behind it, spread by `width` (TransmittanceWidth).
vec3 sfThinTransmission(SfSurface s, vec3 L, vec3 radiance, float width) {
    float back = (dot(-s.N, L) + width) / (1.0 + width);
    return sfDiffuseColor(s) * s.transmissive * clamp(back, 0.0, 1.0) * radiance;
}

// Hemisphere average of the Burley term for the environment: LdotH^2 averages to (1 + NdotV) / 2.
float sfBurleyAmbient(float NdotV, float roughness) {
    return 1.0 + (roughness * (1.0 + NdotV) - 0.5) * sfSchlickWeight(NdotV);
}

float sfSpecularOcclusion(float NdotV, float ao, float roughness) {
    return clamp(pow(NdotV + ao, exp2(-16.0 * roughness - 1.0)) - 1.0 + ao, 0.0, 1.0);
}

// Image-based light. `irradiance` and `prefiltered` are already scaled; `lut` is the GGX LUT texel at
// (NdotV, roughness): R = Fresnel-weighted share, G = visibility integral.
SfLit sfAmbientLight(SfSurface s, vec3 V, vec3 irradiance, vec3 prefiltered, vec2 lut) {
    float NdotV = max(dot(s.N, V), 1e-4);
    vec3 f0 = sfSpecularF0(s);
    vec3 envSpecular = lut.y * mix(f0, vec3(1.0), lut.x);
    SfLit lit;
    lit.diffuse = sfDiffuseColor(s) * (1.0 - f0) * sfBurleyAmbient(NdotV, s.roughness) * irradiance * s.ao;
    lit.specular = prefiltered * envSpecular * sfSpecularOcclusion(NdotV, s.ao, s.roughness);
    return lit;
}

#endif // STARFIELD_BRDF_GLSL
