#version 450
// Shadow map depth pass - renders the scene from the light's point of view.

layout(set = 0, binding = 0, std140) uniform Params {
    mat4 u_light_mvp;
};

layout(location = 0) in vec3 in_position;

void main() {
    gl_Position = u_light_mvp * vec4(in_position, 1.0);
}
