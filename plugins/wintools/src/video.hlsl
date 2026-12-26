// The player's passes. Every one is a triangle over the whole target; `flow` holds motion in parts of the picture.
Texture2D A : register(t0);
Texture2D B : register(t1);
Texture2D<float2> F : register(t2);
Texture2D<float4> R : register(t3);
SamplerState S : register(s0);
cbuffer C : register(b0) {
    float2 px; float t; float level;      // one texel of the source, moment between the frames, mip
    float denoise, sharp, deband, top;    // top: the coarsest flow pass
    float bright, contrast, sat, warm;
    float gamma, seed, last, pad;         // last: the smallest mip of R
};
struct V { float4 p : SV_Position; float2 uv : TEXCOORD; };

V vs(uint i : SV_VertexID) {
    V o; o.uv = float2((i << 1) & 2, i & 2);
    o.p = float4(o.uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}
float luma(float3 c) { return dot(c, float3(.299, .587, .114)); }
float4 copy(V i) : SV_Target { return float4(A.Sample(S, i.uv).rgb, 1); }
// To another size. Smaller: the mips. Larger: Catmull-Rom, in nine samples between the texels.
float4 ps_fit(V i) : SV_Target {
    if (abs(ddx(i.uv.x)) >= px.x) return float4(A.Sample(S, i.uv).rgb, 1);
    float2 at = i.uv / px, mid = floor(at - .5) + .5, f = at - mid;
    float2 w0 = f * (-.5 + f * (1 - .5 * f)), w1 = 1 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (.5 + f * (2 - 1.5 * f)), w3 = f * f * (-.5 + .5 * f), w = w1 + w2;
    float2 p[3] = { mid - 1, mid + w2 / w, mid + 2 }, k[3] = { w0, w, w3 };
    float3 c = 0;
    [unroll] for (int y = 0; y < 3; y++) [unroll] for (int x = 0; x < 3; x++)
        c += A.SampleLevel(S, float2(p[x].x, p[y].y) * px, 0).rgb * k[x].x * k[y].y;
    return float4(saturate(c), 1);
}
float ps_luma(V i) : SV_Target { return luma(A.Sample(S, i.uv).rgb); }

// Both ends are looked for from the moment in the middle, so the field has no holes.
float cost(float2 uv, float2 v) {
    float s = 0;
    [unroll] for (int y = -2; y <= 2; y++) [unroll] for (int x = -2; x <= 2; x++) {
        float2 o = float2(x, y) * px;
        s += abs(A.SampleLevel(S, uv - v * .5 + o, level).r - B.SampleLevel(S, uv + v * .5 + o, level).r);
    }
    return s / 25;
}
float2 ps_flow(V i) : SV_Target {
    float2 best = 0; float c = cost(i.uv, 0);
    if (top == 0) {
        static const float2 near[5] = { {0,0}, {2,0}, {-2,0}, {0,2}, {0,-2} };
        [loop] for (int k = 0; k < 5; k++) {
            float2 v = F.SampleLevel(S, i.uv + near[k] * px, 0);
            float n = cost(i.uv, v);
            if (n < c) { c = n; best = v; }
        }
    }
    float2 from = best;
    float reach = top > 0 ? 3 : 1;
    [loop] for (float y = -reach; y <= reach; y++) [loop] for (float x = -reach; x <= reach; x++) {
        float2 v = from + float2(x, y) * px;
        float n = cost(i.uv, v) + .002 * length(float2(x, y)); // flat areas keep the simpler answer
        if (n < c) { c = n; best = v; }
    }
    from = best;
    [loop] for (float q = -.5; q <= .5; q += .5) [loop] for (float p = -.5; p <= .5; p += .5) {
        float2 v = from + float2(p, q) * px;
        float n = cost(i.uv, v) + .0005;
        if (n < c) { c = n; best = v; }
    }
    return best;
}
// vector median: drops the lone wrong answers, keeps the edges
float2 ps_median(V i) : SV_Target {
    float2 v[9]; int n = 0;
    [unroll] for (int y = -1; y <= 1; y++) [unroll] for (int x = -1; x <= 1; x++)
        v[n++] = F.SampleLevel(S, i.uv + float2(x, y) * px, 0);
    float2 best = v[4]; float least = 1e9;
    [unroll] for (int a = 0; a < 9; a++) {
        float d = 0;
        [unroll] for (int b = 0; b < 9; b++) d += length(v[a] - v[b]);
        if (d < least - 1e-6) { least = d; best = v[a]; }
    }
    return best;
}
// r: how badly the motion found explains the two frames. g: a drawing that stands still, such as words or a channel's
// mark. b: whether something moves here; its mips tell how much of the surroundings does. `px`: a texel of the brightness.
float4 ps_rest(V i) : SV_Target {
    float2 v = F.SampleLevel(S, i.uv, 0), still = 0;
    float rest = abs(A.SampleLevel(S, i.uv - v * .5, 1).r - B.SampleLevel(S, i.uv + v * .5, 1).r);
    [unroll] for (int y = -3; y <= 3; y++) [unroll] for (int x = -3; x <= 3; x++) {
        float2 p = i.uv + float2(x, y) * px, r = p + float2(px.x, 0), d = p + float2(0, px.y);
        float a = A.SampleLevel(S, p, 0).r, ar = A.SampleLevel(S, r, 0).r, ad = A.SampleLevel(S, d, 0).r;
        float b = B.SampleLevel(S, p, 0).r, br = B.SampleLevel(S, r, 0).r, bd = B.SampleLevel(S, d, 0).r;
        float2 off = abs(a - b) + abs(float2(ar - br, ad - bd));
        still += max(abs(float2(ar - a, ad - a)) - .1, 0) * step(off, .06);
    }
    // edges both ways: along a single one, motion cannot be seen
    return float4(rest, smoothstep(.15, .5, min(still.x, still.y)), length(v / px) > .75, 0);
}
// How sure it is that this very point belongs to such a drawing. Only where the film moves around it: a small thing that
// flies past over a ground at rest would be lost otherwise.
float held(float2 uv) {
    float on = smoothstep(.01, .06, R.SampleLevel(S, uv, 2).g) * smoothstep(.08, .2, R.SampleLevel(S, uv, 5).b);
    float3 d = abs(A.SampleLevel(S, uv, 0).rgb - B.SampleLevel(S, uv, 0).rgb);
    return on * (1 - smoothstep(.03, .09, max(d.r, max(d.g, d.b))));
}
float4 ps_between(V i) : SV_Target {
    float4 still = t < .5 ? A.Sample(S, i.uv) : B.Sample(S, i.uv);
    if (R.SampleLevel(S, .5, last).r > .07) return still; // another scene: nothing moved from one to the other
    static const float2 near[21] = { {0,0}, {1.5,0}, {-1.5,0}, {0,1.5}, {0,-1.5},
        {10,0}, {-10,0}, {0,10}, {0,-10}, {7,7}, {-7,7}, {7,-7}, {-7,-7},
        {26,0}, {-26,0}, {0,26}, {0,-26}, {18,18}, {-18,18}, {18,-18}, {-18,-18} };
    // Close to a drawing that stands still the motion found is a mixture of its own and the film's: it is looked for
    // further away too, and what belongs to the drawing does not come along.
    bool mark = R.SampleLevel(S, i.uv, 4).g > .004 && R.SampleLevel(S, i.uv, 5).b > .08;
    float3 a = 0, b = 0; float least = 1e9, w = t;
    [loop] for (int k = 0; k < (mark ? 21 : 5); k++) {
        float2 v = F.SampleLevel(S, i.uv + near[k] * px, 0), from = i.uv - v * t, to = i.uv + v * (1 - t);
        float3 x = A.SampleLevel(S, from, 0).rgb, y = B.SampleLevel(S, to, 0).rgb;
        float d = dot(abs(x - y), 1) + (k > 0 ? .03 : 0), ha = 0, hb = 0;
        [branch] if (mark) {
            ha = held(from); hb = held(to);
            d = lerp(d, .3, max(ha, hb)) + min(ha, hb) * 3;
        }
        if (d < least) {
            least = d; a = x; b = y;
            // the ends disagree (something was covered or came out): the nearer frame alone, not a ghost of both
            w = lerp(t, t < .5 ? 0 : 1, smoothstep(.25, .7, d));
            w = lerp(lerp(w, 1, ha * (1 - hb)), 0, hb * (1 - ha));
        }
    }
    float3 c = lerp(a, b, w);
    [branch] if (mark) c = lerp(c, lerp(A.SampleLevel(S, i.uv, 0).rgb, B.SampleLevel(S, i.uv, 0).rgb, t), held(i.uv));
    return float4(c, 1);
}

// What the window's thread drew of a panel, over the picture. `top`: rows of shade above the drawing; `level`: the radius
// of a card's corners, 0 = a shade that thickens downwards; `bright`, `contrast`, `sat`: the ground the panel was drawn on.
// That ground becomes the glass; what differs from it a little lights the glass up, and what differs a lot covers it.
float noise(float2 p);
float4 ps_glass(V i) : SV_Target {
    float2 size = 1 / px, p = i.uv * size;
    float3 ground = float3(bright, contrast, sat), ui = ground;
    if (p.y >= top) ui = A.Load(int3(p.x, p.y - top, 0)).rgb;
    float dim, cut = 1;
    if (level > 0) {
        float2 q = abs(p - size / 2) - size / 2 + level;
        cut = saturate(level + .5 - length(max(q, 0)) - min(max(q.x, q.y), 0));
        dim = warm;
    } else {
        dim = warm * smoothstep(0, .62, i.uv.y);
    }
    float3 off = ui - ground;
    float hi = max(ui.r, max(ui.g, ui.b)), lo = min(ui.r, min(ui.g, ui.b));
    float3 ink = saturate(ui * (1 + .32 * saturate(1 - 4 * (hi - lo)))); // greys that read on a plain ground are too dark on a bright film
    float solid = saturate(1.7 * max(abs(off.r), max(abs(off.g), abs(off.b))));
    float through = (1 - dim) * (1 - solid);
    float3 c = (dim * ground * .6 + max(off, 0) * 1.6 + (noise(i.p.xy) - .5) / 255) * (1 - solid) + ink * solid;
    return float4(saturate(c), 1 - through) * cut * t;
}

float noise(float2 p) { return frac(52.9829189 * frac(dot(p + seed, float2(.06711056, .00583715)))); }
float4 ps_final(V i) : SV_Target {
    float3 raw = A.Sample(S, i.uv).rgb, c = raw;
    [branch] if (denoise > 0) {
        float3 sum = 0; float all = 0, k = 1 / (.0006 + .012 * denoise * denoise);
        [unroll] for (int y = -2; y <= 2; y++) [unroll] for (int x = -2; x <= 2; x++) {
            float3 n = A.SampleLevel(S, i.uv + float2(x, y) * px, 0).rgb, d = n - raw;
            float w = exp(-dot(d, d) * k - (x * x + y * y) * .15);
            sum += n * w; all += w;
        }
        c = sum / all;
    }
    [branch] if (deband > 0) {
        float a = noise(i.p.xy) * 6.2831853, r = (4 + 14 * noise(i.p.yx + 7)) * (.5 + deband);
        float2 d = float2(cos(a), sin(a)) * px * r, e = float2(-d.y * px.x / px.y, d.x * px.y / px.x);
        float3 s = (A.SampleLevel(S, i.uv + d, 0).rgb + A.SampleLevel(S, i.uv - d, 0).rgb
                  + A.SampleLevel(S, i.uv + e, 0).rgb + A.SampleLevel(S, i.uv - e, 0).rgb) / 4;
        float3 flat_ = step(abs(s - c), (.006 + .014 * deband).xxx);
        c = lerp(c, s, flat_) + (noise(i.p.xy + 31) - .5) / 255;
    }
    [branch] if (sharp > 0) {
        float3 n = A.SampleLevel(S, i.uv + float2(0, -px.y), 0).rgb, s = A.SampleLevel(S, i.uv + float2(0, px.y), 0).rgb;
        float3 w = A.SampleLevel(S, i.uv + float2(-px.x, 0), 0).rgb, e = A.SampleLevel(S, i.uv + float2(px.x, 0), 0).rgb;
        float3 lo = min(raw, min(min(n, s), min(w, e))), hi = max(raw, max(max(n, s), max(w, e)));
        float3 slack = (hi - lo) * .15 * sharp; // little beyond the neighbours: no halos
        c = clamp(c + (raw - (n + s + w + e) / 4) * 1.6 * sharp, lo - slack, hi + slack);
    }
    c *= float3(1 + .18 * warm, 1, 1 - .18 * warm);
    c = (c - .5) * (1 + contrast * (contrast > 0 ? 1 : .8)) + .5 + bright * .3;
    c = lerp(luma(c).xxx, c, 1 + sat);
    c = pow(saturate(c), exp2(-gamma));
    return float4(c, 1);
}
