#version 440
// Ambient sakura petals, drawn procedurally in one pass (no per-petal objects).
// Three depth layers of drifting cells: each cell may hold one petal that
// sways, spins and flutters (its width breathes like a tumbling petal). A
// pixel only looks at its own and neighbouring cells, so the cost is a fixed
// few petal tests per pixel however many petals there are.
//
// `area` decides where petals may show, in this item's pixels:
//   mode 0: everywhere (fading at the item's edges)
//   mode 1: a soft ring around the card: none on or right next to the card
//           (petals moving under the blurred glass would make the compositor
//           re-blur every frame), full a little way out, gone by `reach` px
//   mode 2: inside the card's band only, fading out down the band
layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix; float qt_Opacity;
    vec2 size; float time; float mode;
    vec4 cardRect;  // x, y, w, h of the card in this item's pixels
    float radius; float reach; float density; float scale;
    vec4 tint;      // petal colour (theme)
    float bandFadeFrom;
};

float hash(vec2 p) { return fract(sin(dot(p, vec2(127.1, 311.7))) * 43758.5453); }
vec2 hash2(vec2 p) { return vec2(hash(p), hash(p + 17.31)); }

float sdRoundBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + vec2(r);
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

// Petal in its own space (unit size): a rounded teardrop with a notch at the
// broad end. Returns coverage 0..1 (antialiased over `aa` units) and shading.
vec2 petal(vec2 u, float aa) {
    float y = u.y;
    float w = 0.55 * sqrt(clamp(1.0 - pow(abs(y - 0.15) / 0.95, 2.0), 0.0, 1.0));
    w *= mix(0.35, 1.0, smoothstep(-0.95, 0.1, y));      // narrow toward the stem
    float d = abs(u.x) - w;
    d = max(d, abs(y - 0.1) - 1.0);
    float notch = 0.18 - length(vec2(u.x * 1.6, y - 1.08));
    d = max(d, notch);
    float cov = clamp(0.5 - d / aa, 0.0, 1.0);
    float shade = 0.82 + 0.18 * smoothstep(-0.9, 0.9, y);
    return vec2(cov, shade);
}

void main() {
    vec2 px = qt_TexCoord0 * size;
    float s = max(scale, 0.001);
    vec4 acc = vec4(0.0);
    for (int l = 0; l < 3; l++) {
        float fl = float(l);
        float cell = (150.0 - fl * 30.0) * s;                    // far layers: smaller, denser
        float psize = (15.0 - fl * 3.0) * s;
        vec2 wind = vec2(-34.0 - fl * 6.0, 46.0 - fl * 9.0) * s; // drift down-left
        vec2 q = px - wind * time + vec2(fl * 61.0, fl * 37.0);
        vec2 id = floor(q / cell);
        for (int j = -1; j <= 1; j++)
        for (int i = -1; i <= 1; i++) {
            vec2 c = id + vec2(float(i), float(j));
            vec2 h = hash2(c + fl * 9.1);
            if (h.x > density) continue;
            float ph = h.y * 6.2832;
            vec2 centre = (c + 0.2 + 0.6 * hash2(c * 1.7 + fl)) * cell;
            centre.x += sin(time * (0.7 + 0.4 * h.y) + ph) * 0.18 * cell;  // sway
            vec2 d = q - centre;
            float ang = ph + time * (0.6 + h.x) * (h.y > 0.5 ? 1.0 : -1.0);
            float cs = cos(ang), sn = sin(ang);
            vec2 r = vec2(cs * d.x + sn * d.y, -sn * d.x + cs * d.y) / psize;
            float flip = 0.3 + 0.7 * abs(cos(time * (1.1 + h.y) + ph));     // tumble
            r.x /= flip;
            if (dot(r, r) > 4.0) continue;
            vec2 pc = petal(r, 1.6 / psize / flip);
            float a = pc.x * (0.65 + 0.35 * h.y) * (1.0 - fl * 0.18);
            vec3 col = tint.rgb * pc.y;
            acc.rgb = col * a + acc.rgb * (1.0 - a);
            acc.a = a + acc.a * (1.0 - a);
        }
    }
    float area = 1.0;
    if (mode < 0.5) {
        vec2 e = min(px, size - px);
        area = smoothstep(0.0, 40.0 * s, min(e.x, e.y));
    } else if (mode < 1.5) {
        float dist = sdRoundBox(px - (cardRect.xy + cardRect.zw * 0.5), cardRect.zw * 0.5, radius);
        area = smoothstep(10.0 * s, 46.0 * s, dist) * (1.0 - smoothstep(reach * 0.45, reach, dist));
    } else {
        vec2 lp = px - cardRect.xy;
        float inside = step(0.0, lp.x) * step(lp.x, cardRect.z) * step(0.0, lp.y);
        area = inside * (1.0 - smoothstep(bandFadeFrom * cardRect.w, cardRect.w, lp.y));
    }
    fragColor = acc * area * qt_Opacity;
}
