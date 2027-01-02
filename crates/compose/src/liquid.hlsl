cbuffer Params : register(b0) {
    float4 uRect;    // xy = origin in desktop capture (px), zw = glass size (px)
    float4 uScreen;  // xy = capture texture size (px), z = cornerRadius (px), w = dark (1.0 = dark, 0.0 = light)
    float4 uGlass;   // x = refraction (px), y = chromaticSplit (px), z = blur (px), w = rimStrength
    float4 uTint;    // material density, bevel width, accent mix, underlay opacity
    float4 uBackdrop; // local brightness adaptation
    float4 uAccent;
    float4 uPointer;
    float4 uSplit; // companion width, gap, separation, reserved
};

Texture2D<float4> gDesktop : register(t0);
SamplerState      gLinear  : register(s0);

struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut VSMain(uint id : SV_VertexID) {
    float2 t = float2((id << 1) & 2, id & 2);
    VSOut o;
    o.pos = float4(t * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    o.uv  = t;
    return o;
}

// Continuous-corner squircle SDF
float sdRoundRect(float2 p, float2 b, float r) {
    float k = saturate((min(b.x, b.y) / max(r, 0.01) - 1.0) / 0.4);
    if (k > 0.001 && r > 0.5) {
        float R = r * (1.0 + 0.4 * k);
        float n = 2.0 + 0.96 * k;
        float2 q = abs(p) - b + R;
        float d1 = max(q.x, q.y);
        [branch] if (min(q.x, q.y) > 0.0) d1 = pow(pow(abs(q.x), n) + pow(abs(q.y), n), 1.0 / n);
        return d1 - R;
    }
    float2 d = abs(p) - b + r;
    return min(max(d.x, d.y), 0.0) + length(max(d, 0.0)) - r;
}

float Lum(float3 c) { return dot(c, float3(0.3, 0.59, 0.11)); }
float3 SetLum(float3 c, float l) {
    c += l - Lum(c);
    float n = min(c.r, min(c.g, c.b));
    float x = max(c.r, max(c.g, c.b));
    if (n < 0.0) c = l + (c - l) * l / max(l - n, 1e-4);
    if (x > 1.0) c = l + (c - l) * (1.0 - l) / max(x - l, 1e-4);
    return c;
}

float Cdf(float z) {
    float t = 1.0 / (1.0 + 0.2316419 * abs(z));
    float q = 0.3989423 * exp(-0.5 * z * z) * t * (0.3193815 + t * (-0.3565638 + t * (1.781478 + t * (-1.821256 + t * 1.330274))));
    return z > 0.0 ? 1.0 - q : q;
}

float Inner(float2 p, float2 h, float r, float2 off, float spread, float blur) {
    float2 b = h - spread;
    return Cdf(sdRoundRect(p - off, b, max(r - spread, 0.0)) / max(blur * 0.5, 0.05));
}

// Measured macOS 27 Dock / Liquid Glass fill (from BubuOS MIT shader)
float3 MacGlassFill(float3 c, float dark) {
    float l0 = Lum(c);
    float3 day = saturate(l0 * 0.726 + 0.160 + (c - l0) * 1.25);
    float3 night = lerp(c, SetLum(c, 0.271), 0.5);
    night = lerp(night, max(night + 0.102 - 1.0, 0.0), 0.1);
    night = max(night, 0.08);
    return lerp(day, night, dark);
}

float3 SampleBlur(float2 uv, float radiusPx, float2 invScreen) {
    if (radiusPx < 0.5) return gDesktop.SampleLevel(gLinear, saturate(uv), 0).rgb;
    // Equal-area disk samples weighted by a Gaussian, truncated at 2.4 sigma.
    static const float GOLDEN_ANGLE = 2.39996323;
    float spread = radiusPx * 2.1;
    float3 acc = gDesktop.SampleLevel(gLinear, saturate(uv), 0).rgb;
    float wsum = 1.0;
    [unroll] for (int k = 1; k <= 35; k++) {
        float t = (float(k) + 0.5) / 36.0;
        float r = sqrt(t);
        float ang = float(k) * GOLDEN_ANGLE;
        float2 dir = float2(cos(ang), sin(ang));
        float w = exp(-2.88 * t);
        float2 o = dir * (r * spread) * invScreen;
        acc += gDesktop.SampleLevel(gLinear, saturate(uv + o), 0).rgb * w;
        wsum += w;
    }
    return acc / wsum;
}

// A smooth union pulls a neck between the capsules until the gap opens.
float surfaceDistance(float2 p,float2 b,float r) {
    float joined = sdRoundRect(p,b,r);
    [branch] if (uSplit.z <= 0.0 || 2*b.x < uSplit.x+uSplit.y+2*b.y) return joined;
    float gap = uSplit.y;
    float w = uSplit.x;
    float2 a = float2(b.x - (w+gap)*0.5,b.y);
    float2 c = float2(w*0.5,b.y);
    float left = sdRoundRect(p+float2((w+gap)*0.5,0),a,min(a.x,a.y));
    float right = sdRoundRect(p-float2(b.x-c.x,0),c,min(c.x,c.y));
    float k = max(0.01, (1-uSplit.z)*b.y*2.4);
    float neck = max(k-abs(left-right),0);
    float separate = min(left,right)-neck*neck/(4*k);
    return lerp(joined,separate,uSplit.z);
}

float4 PSMain(VSOut i) : SV_Target {
    float2 size = uRect.zw;
    float2 halfSize = size * 0.5;
    float2 p = i.uv * size - halfSize;
    float r = min(uScreen.z, min(halfSize.x, halfSize.y));
    float sd = surfaceDistance(p, halfSize, r);
    if (sd > 0.75) return float4(0, 0, 0, 0);

    float aa = saturate(0.5 - sd);
    float edgeDist = max(-sd, 0.0);

    float nx = surfaceDistance(p + float2(1.0, 0.0), halfSize, r) - surfaceDistance(p - float2(1.0, 0.0), halfSize, r);
    float ny = surfaceDistance(p + float2(0.0, 1.0), halfSize, r) - surfaceDistance(p - float2(0.0, 1.0), halfSize, r);
    float2 nrm = normalize(float2(nx, ny) + 1e-5);

    float2 invScreen = 1.0 / max(uScreen.xy, float2(1.0, 1.0));
    float2 baseUv = (uRect.xy + i.uv * size) * invScreen;

    // Thick 3D water-bevel / glass meniscus (matches iOS-27 raised glass cards)
    float bevelW = clamp(min(halfSize.x, halfSize.y) * 0.24, 10.0, 22.0) * uTint.y;
    float bevelT = saturate(1.0 - edgeDist / bevelW);
    float lens = pow(bevelT, 2.1);
    float curve=fmod(uAccent.w,2.0);
    lens*=1.+curve*bevelT*(1.-bevelT)*1.45;
    float2 off = nrm * (uGlass.x * lens) * invScreen;
    float2 ca  = nrm * (uGlass.y * 0.45 * lens) * invScreen;

    // Reuse the same Gaussian sample across channels away from the bevel.
    float3 refr = SampleBlur(baseUv + off, uGlass.z, invScreen);
    [branch] if (uGlass.y * lens > 0.18) {
        refr.r = SampleBlur(baseUv + off + ca, uGlass.z, invScreen).r;
        refr.b = SampleBlur(baseUv + off - ca, uGlass.z, invScreen).b;
    }

    // In either theme, measure the amount of light competing with the ink.
    float dark = uScreen.w;
    float risk = lerp(1.0 - Lum(refr), Lum(refr), dark);
    float3 base = lerp(float3(0.94,0.96,1.0), float3(0.035,0.056,0.105), dark);
    base = lerp(base, uAccent.rgb, uTint.z * 0.36);
    float m=uBackdrop.y;
    if(m>0.5){
        float3 hue=m<1.5?float3(.20,.65,.96):m<2.5?float3(.32,.32,.38):m<3.5?float3(.96,.76,.68):m<4.5?float3(.11,.20,.63):m<5.5?lerp(float3(.08,.76,.72),float3(.64,.26,.98),saturate(baseUv.x+baseUv.y*.4)):float3(.025,.025,.04);
        base=lerp(base,hue,.18);
        if(m>5.5) base*=lerp(.95,.52,dark);
    }
    float density = saturate(uTint.w + (m==2 || m==6 ? .08 : 0));
    density += (1.0 - density) * uBackdrop.x * smoothstep(0.14,0.96,risk) * 0.50;
    [branch] if(uAccent.w>=2.0 && uTint.w>0.){
        float3 detail=gDesktop.SampleLevel(gLinear,baseUv,0).rgb;
        float clutter=smoothstep(.04,.38,abs(Lum(detail)-Lum(refr)));
        density+=(1.-density)*clutter*.48;
    }
    // Keep the light field anchored to the desktop as the panel morphs.
    float daylight = saturate(1.0 - baseUv.y * .72 - baseUv.x * .28);
    base += float3(.016,.023,.038) * (daylight - .5);
    float3 underlay = lerp(refr, base, density);
    float3 glass = lerp(underlay, MacGlassFill(base, dark), uTint.x);
    // Constrain the brightest channel, including saturated application colours.
    // Preserve hue by scaling all channels together. Leave the rim luminous.
    float3 inkRisk = lerp(1.0 - glass, glass, dark);
    float peak = max(inkRisk.r,max(inkRisk.g,inkRisk.b));
    float ceiling = lerp(0.28,0.31,dark) + 0.12 * lens;
    inkRisk *= min(1.0, ceiling / max(peak,0.001));
    glass = lerp(1.0 - inkRisk,inkRisk,dark);

    float day = 1.0 - dark;
    float kitInner =
        0.086 * (Inner(p, halfSize, r, float2(0.0, -16.0), -16.0, 16.0) + Inner(p, halfSize, r, float2(0.0, 16.0), -16.0, 16.0))
        + lerp(0.502, 0.86, day) * (Inner(p, halfSize, r, float2(0.0, -2.5), -2.5, 1.5) + Inner(p, halfSize, r, float2(0.0, 2.5), -2.5, 1.5));
    float diagTop = saturate(dot(nrm, normalize(float2(-0.7, -0.7))) * 0.5 + 0.5);
    float diagBot = saturate(dot(nrm, normalize(float2(0.7, 0.7))) * 0.5 + 0.5);
    float spec = exp(-abs(edgeDist - 1.1) * 1.15) * (0.08 + 0.24 * pow(diagTop, 2.0) + 0.10 * pow(diagBot, 2.0));
    float hairline = smoothstep(-1.5, -0.1, sd) * 0.22;
    float2 delta = uRect.xy + i.uv * size - uPointer.xy;
    spec += uPointer.z * 0.23 * exp(-dot(delta, delta) / 12500.0) * exp(-edgeDist * 0.26);
    // A restrained cool spectral reflection follows the bevel, even over a plain desktop.
    float3 sheen = lerp(float3(0.12,0.58,1.0),float3(0.65,0.28,1.0),diagBot);
    glass += curve*sheen*.06*bevelT*diagTop*uGlass.w;
    glass += sheen * saturate(uGlass.y / 6.0) * lens * (0.025 + 0.075 * dark) * uGlass.w;
    hairline*=1.+uBackdrop.z*(risk-.35);glass*=1.-uBackdrop.w*.085*smoothstep(-14.,-2.,sd);glass += (kitInner * 0.39 + spec + hairline * 0.65) * uGlass.w;

    glass = saturate(glass);
    return float4(glass * aa, aa);
}
