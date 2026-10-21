#version 440
// Fades a scrolling list's content to transparent at its top and bottom
// edges (only on the side where more content is hidden), so rows dissolve
// into the see-through card instead of being cut off by a hard clip.
layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix; float qt_Opacity;
    float fadeLen; float fadeTop; float fadeBottom;
};
layout(binding = 1) uniform sampler2D source;
void main() {
    float y = qt_TexCoord0.y;
    float top = mix(1.0, smoothstep(0.0, fadeLen, y), fadeTop);
    float bottom = mix(1.0, smoothstep(0.0, fadeLen, 1.0 - y), fadeBottom);
    fragColor = texture(source, qt_TexCoord0) * (top * bottom * qt_Opacity);
}
