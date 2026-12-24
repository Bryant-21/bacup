// cube_face_dir.glsl - direction of a cube face texel; uv is the face-local [0,1] coordinate.
#ifndef CUBE_FACE_DIR_GLSL
#define CUBE_FACE_DIR_GLSL

vec3 faceDir(int f, vec2 uv) {
    vec2 t = uv * 2.0 - 1.0;
    if (f == 0) return normalize(vec3( 1.0, -t.y, -t.x));
    if (f == 1) return normalize(vec3(-1.0, -t.y,  t.x));
    if (f == 2) return normalize(vec3( t.x,  1.0,  t.y));
    if (f == 3) return normalize(vec3( t.x, -1.0, -t.y));
    if (f == 4) return normalize(vec3( t.x, -t.y,  1.0));
    return          normalize(vec3(-t.x, -t.y, -1.0));
}

#endif
