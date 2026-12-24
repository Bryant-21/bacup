// color_space.glsl - transfer functions shared by every game family.
// Textures are bound as UNORM views, so a sample returns the stored (encoded) value; colour data is
// decoded here, data maps (normal, _s, masks, LUT coordinates) are used raw.
#ifndef COLOR_SPACE_GLSL
#define COLOR_SPACE_GLSL

// The hardware sRGB curve (what an sRGB texture view would decode).
vec3 srgbToLinear(vec3 c)
{
    c = max(c, vec3(0.0));
    return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), step(vec3(0.04045), c));
}

vec3 linearToSrgb(vec3 c)
{
    c = max(c, vec3(0.0));
    return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(vec3(0.0031308), c));
}

// The plain 2.2 power Bethesda uses on the CPU (colour constants, vertex colours) and in shader re-encodes.
vec3 gammaToLinear(vec3 c)
{
    return pow(max(c, vec3(0.0)), vec3(2.2));
}

vec3 linearToGamma(vec3 c)
{
    return pow(max(c, vec3(0.0)), vec3(1.0 / 2.2));
}

// Bits of srgbDecodedMask (shading::srgb_decoded). An sRGB-flagged DDS reaches the shader already linear; every
// other colour texture holds its stored (encoded) values. Decode each colour sample exactly once through these.
const int SRGB_DECODED_DIFFUSE = 1;
const int SRGB_DECODED_GLOW = 2;
const int SRGB_DECODED_GREYSCALE = 4;
const int SRGB_DECODED_CUBEMAP = 8;
const int SRGB_DECODED_INNER_LAYER = 16;

// A colour sample as linear light (the FO4 path).
vec3 colorTexLinear(vec3 c, bool alreadyLinear)
{
    return alreadyLinear ? c : srgbToLinear(c);
}

// A colour sample as its stored encoded value (Skyrim's gamma-space path).
vec3 colorTexEncoded(vec3 c, bool alreadyLinear)
{
    return alreadyLinear ? linearToSrgb(c) : c;
}

#endif // COLOR_SPACE_GLSL
