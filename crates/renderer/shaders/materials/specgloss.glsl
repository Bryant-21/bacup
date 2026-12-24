// specgloss.glsl - the BSLightingShader light terms of Fallout 4 and Skyrim SE, written from formula notes
// (clean-room, see src/shading.rs). FO4 terms: fo4-lightbox docs/engine-notes.md sections 4, 5, 8 and 14.
// Skyrim terms: public descriptions of the Skyrim lighting shader (NifSkope's SSE shader, community notes);
// each Skyrim constant carries its confidence in skyrimse_default.frag.
#ifndef SPECGLOSS_GLSL
#define SPECGLOSS_GLSL

float saturate1(float x) { return clamp(x, 0.0, 1.0); }

// Fallout 4

// Oren-Nayar as FO4 evaluates it: the tangent-plane projections of V and L are left unnormalised, so the B term
// carries an extra sin(theta_v) sin(theta_l). sigma is 1 - smoothness. No 1/pi: the light colour is irradiance.
float fo4OrenNayar(vec3 N, vec3 V, vec3 L, float sigma)
{
    float cosV = dot(N, V);
    float cosL = dot(N, L);
    float s2 = sigma * sigma;
    float termA = 1.0 - 0.5 * s2 / (s2 + 0.57);
    float termB = 0.45 * s2 / (s2 + 0.09);
    float projected = max(0.0, dot(V - cosV * N, L - cosL * N));
    float sinRatio = sqrt(saturate1((1.0 - cosV * cosV) * (1.0 - cosL * cosL))) / max(max(cosV, cosL), 1e-4);
    return max(cosL, 0.0) * (termA + termB * projected * sinRatio);
}

// The rough-surface forward-scatter "sheen" FO4 adds to every diffuse light.
float fo4Sheen(vec3 N, vec3 V, vec3 L, float sigma)
{
    float towardsLight = saturate1(dot(V, -L));
    float grazing = pow(max(1.0 - saturate1(dot(N, V)), 0.0), 0.01);
    return sigma * towardsLight * grazing * saturate1(dot(N, L));
}

// Normalised Blinn-Phong with exponent 2^(10s+1), Cook-Torrance shadowing, Schlick F0 0.2, lobe capped at 15.
// Returns the factor that multiplies light colour x specular intensity k (pi and N.L included).
float fo4Specular(vec3 N, vec3 V, vec3 L, float smoothness)
{
    float nl = saturate1(dot(N, L));
    if (nl <= 0.0)
        return 0.0;
    vec3 H = normalize(V + L);
    float nv = max(saturate1(dot(N, V)), 1e-4);
    float nh = saturate1(dot(N, H));
    float vh = max(saturate1(dot(V, H)), 1e-4);
    float power = exp2(10.0 * smoothness + 1.0);
    float distribution = (power + 2.0) / (2.0 * M_PI) * pow(nh, power);
    float shadowing = min(1.0, min(2.0 * nh * nv / vh, 2.0 * nh * nl / vh));
    float fresnel = min(1.0, 0.2 + 0.8 * pow(1.0 - vh, 5.0));
    return M_PI * nl * min(15.0, distribution * fresnel * shadowing / (4.0 * nv));
}

// FO4 local-light falloff with the engine's default constants: (1 - (d/R)^2)^2.2.
float fo4PointAttenuation(float dist, float radius)
{
    float x = dist / max(radius, 1e-4);
    return pow(1.0 - saturate1(x * x), 2.2);
}

// Soft-light blend of FO4 skin tint, per channel in gamma space.
vec3 fo4SoftLight(vec3 base, vec3 tint)
{
    vec3 darken = 2.0 * base * tint + base * base * (1.0 - 2.0 * tint);
    vec3 lighten = sqrt(base) * (2.0 * tint - 1.0) + 2.0 * base * (1.0 - tint);
    return mix(darken, lighten, step(vec3(0.5), tint));
}

// Shifted-tangent hair lobe (Kajiya-Kay). FO4 feeds per-frame lobe strengths/shifts we do not know; see the
// constants at the call site (low confidence).
float hairLobe(vec3 T, vec3 N, vec3 H, float shift, float power)
{
    vec3 shifted = normalize(T + shift * N);
    float th = dot(shifted, H);
    float sinTH = sqrt(max(1.0 - th * th, 0.0));
    return smoothstep(-1.0, 0.0, th) * pow(sinTH, power);
}

// Skyrim SE

float smoothCubic(float x) { return x * x * (3.0 - 2.0 * x); }

// Soft lighting: the light that wraps past the terminator by `amount` ("Lighting Effect 1").
float sseSoftLight(float nl, float amount)
{
    float wrapped = saturate1((nl + amount) / (1.0 + amount));
    return max(smoothCubic(wrapped) - smoothCubic(saturate1(nl)), 0.0);
}

// Rim lighting: a view-grazing lobe facing away from the light, sharpened by `power` ("Lighting Effect 2").
float sseRimLight(vec3 N, vec3 V, vec3 L, float power)
{
    return pow(1.0 - saturate1(dot(N, V)), max(power, 0.0)) * saturate1(dot(V, -L));
}

// Classic Blinn-Phong with the NIF Glossiness as the exponent, no normalisation or Fresnel.
float sseSpecular(vec3 N, vec3 V, vec3 L, float glossiness)
{
    if (dot(N, L) <= 0.0)
        return 0.0;
    vec3 H = normalize(V + L);
    return pow(saturate1(dot(N, H)), max(glossiness, 1.0));
}

#endif // SPECGLOSS_GLSL
