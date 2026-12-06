#version 450
layout(constant_id = 0) const bool swap_rb = false;
layout(constant_id = 1) const bool whole = false;
layout(constant_id = 2) const float scale = 1.0;
layout(set = 0, binding = 0) uniform sampler2D source_image;
layout(location = 0) in vec2 uv;
layout(location = 0) out vec4 color;
void main() {
    vec2 size = vec2(textureSize(source_image, 0));
    vec2 q = uv * size;
    vec3 pixel;
    if (whole) {
        pixel = texelFetch(source_image, ivec2(floor(q)), 0).rgb;
    } else {
        float k = max(scale, 1.0);
        float r = 0.5 - 0.5 / k;
        vec2 d = fract(q) - 0.5;
        vec2 t = floor(q) + 0.5 + (d - clamp(d, vec2(-r), vec2(r))) * k;
        pixel = texture(source_image, t / size).rgb;
    }
    color = vec4(swap_rb ? pixel.bgr : pixel.rgb, 1.0);
}
