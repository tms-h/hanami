#version 440
// The scenery band at the top of the launcher card: the art fades softly
// into the card's real (compositor-blurred) glass below it, and its top
// corners follow the card's rounding with an antialiased edge.
layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix; float qt_Opacity;
    vec2 size; float radius; float fadeFrom; float bandAlpha; float bandAspect;
};
layout(binding = 1) uniform sampler2D band;
float roundedAlpha(vec2 p, vec2 halfSize, float r) {
    vec2 q = abs(p) - halfSize + vec2(r);
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
    return clamp(0.5 - d, 0.0, 1.0);
}
void main() {
    vec2 px = qt_TexCoord0 * size;
    // The picture fills the band's width at its own shape (bandAspect = the
    // strip's height / width = the band's), pinned to the top: a band cut short
    // (a short card) shows the picture's sharp top, never a middle slice.
    float imgH = size.x * bandAspect;
    vec2 buv = vec2(px.x / size.x, px.y / max(imgH, 1.0));
    float fade = 1.0 - smoothstep(fadeFrom * size.y, size.y, px.y);
    // Only the top corners are rounded: extend the shape below the band.
    float corner = roundedAlpha(px - vec2(size.x * 0.5, size.y), vec2(size.x * 0.5, size.y), radius);
    float a = bandAlpha * fade * corner * qt_Opacity;
    fragColor = vec4(texture(band, buv).rgb * a, a);
}
