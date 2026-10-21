#version 440
// Launcher card glass in one pass: the pre-blurred wallpaper behind the card,
// tinted with the [menu] card colour, plus the scenery band fading out at the
// top, clipped to the card's rounded corners. No per-frame blur work.
layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    vec2 size;        // card size, px
    vec2 cardPos;     // card top-left on screen, px
    vec2 screenSize;  // screen size, px
    float radius;     // corner radius, px
    vec4 tint;        // card colour; .a = how much of it covers the glass
    float bandHeight; // px of band at the top
    float bandFadeFrom; // fraction of bandHeight where the fade starts
    float bandAlpha;  // band strength at full
    float bandAspect; // band image height / width
    float hasBand;
};
layout(binding = 1) uniform sampler2D wall;
layout(binding = 2) uniform sampler2D band;

float roundedAlpha(vec2 p, vec2 halfSize, float r) {
    vec2 q = abs(p) - halfSize + vec2(r);
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
    return clamp(0.5 - d, 0.0, 1.0);
}

void main() {
    vec2 px = qt_TexCoord0 * size;
    vec2 suv = (cardPos + px) / screenSize;
    vec3 col = texture(wall, suv).rgb;
    col = mix(col, tint.rgb, tint.a);
    if (hasBand > 0.5 && px.y < bandHeight) {
        float imgH = size.x * bandAspect;               // band image drawn at card width
        float off = max(0.0, (imgH - bandHeight) * 0.5); // centre-crop vertically
        vec2 buv = vec2(px.x / size.x, (px.y + off) / max(imgH, bandHeight));
        float a = bandAlpha * (1.0 - smoothstep(bandFadeFrom * bandHeight, bandHeight, px.y));
        col = mix(col, texture(band, buv).rgb, a);
    }
    float alpha = roundedAlpha(px - size * 0.5, size * 0.5, radius);
    fragColor = vec4(col * alpha, alpha) * qt_Opacity;
}
