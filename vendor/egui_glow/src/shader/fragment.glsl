#ifdef GL_ES
    precision mediump float;
#endif

uniform sampler2D u_sampler;

#if NEW_SHADER_INTERFACE
    in vec4 v_rgba_in_gamma;
    in vec2 v_tc;
#if LCD_TEXT
    layout(location = 0, index = 0) out vec4 f_color;
    // How much of what is below each channel hides.
    layout(location = 0, index = 1) out vec4 f_cover;
#else
    out vec4 f_color;
#endif
    // a dirty hack applied to support webGL2
    #define gl_FragColor f_color
    #define texture2D texture
#else
    varying vec4 v_rgba_in_gamma;
    varying vec2 v_tc;
#endif

// -----------------------------------------------
// Adapted from
// https://www.shadertoy.com/view/llVGzG
// Originally presented in:
// Jimenez 2014, "Next Generation Post-Processing in Call of Duty"
//
// A good overview can be found in
// https://blog.demofox.org/2022/01/01/interleaved-gradient-noise-a-different-kind-of-low-discrepancy-sequence/
// via https://github.com/rerun-io/rerun/
float interleaved_gradient_noise(vec2 n) {
    float f = 0.06711056 * n.x + 0.00583715 * n.y;
    return fract(52.9829189 * fract(f));
}

vec3 dither_interleaved(vec3 rgb, float levels) {
    float noise = interleaved_gradient_noise(gl_FragCoord.xy);
    // scale down the noise slightly to ensure flat colors aren't getting dithered
    noise = (noise - 0.5) * 0.95;
    return rgb + noise / (levels - 1.0);
}

// 0-1 sRGB gamma  from  0-1 linear
vec3 srgb_gamma_from_linear(vec3 rgb) {
    bvec3 cutoff = lessThan(rgb, vec3(0.0031308));
    vec3 lower = rgb * vec3(12.92);
    vec3 higher = vec3(1.055) * pow(rgb, vec3(1.0 / 2.4)) - vec3(0.055);
    return mix(higher, lower, vec3(cutoff));
}

// 0-1 sRGBA gamma  from  0-1 linear
vec4 srgba_gamma_from_linear(vec4 rgba) {
    return vec4(srgb_gamma_from_linear(rgba.rgb), rgba.a);
}

#if LCD_TEXT
// FastGitTree: coverage as DirectWrite blends it, for its gamma of 1.9 and no added contrast:
// dark text gets lighter and light text heavier.
vec3 text_coverage(vec3 a, vec3 color) {
    const vec4 ratios = vec4(0.1627, -1.0170, 1.6051, -0.3347) / 4.0
        * vec4(65536.0 / 65025.0, 256.0 / 255.0, 65536.0 / 65025.0, 256.0 / 255.0);
    return a + a * (1.0 - a) * ((ratios.x * color + ratios.y) * a + (ratios.z * color + ratios.w));
}
#endif

void main() {
#if SRGB_TEXTURES
    vec4 texture_in_gamma = srgba_gamma_from_linear(texture2D(u_sampler, v_tc));
#else
    vec4 texture_in_gamma = texture2D(u_sampler, v_tc);
#endif

#if LCD_TEXT
    // ClearType pixels have no alpha.
    if (texture_in_gamma.a == 0.0 && texture_in_gamma.rgb != vec3(0.0)) {
        vec4 text = v_rgba_in_gamma;
        vec3 color = text.rgb / max(text.a, 1.0 / 255.0);
        vec3 cover = text_coverage(texture_in_gamma.rgb, clamp(color, 0.0, 1.0));
        float mean = dot(cover, vec3(1.0 / 3.0));
        f_color = vec4(text.rgb * cover, text.a * mean);
        f_cover = vec4(text.a * cover, text.a * mean);
        return;
    }
#endif

    // We multiply the colors in gamma space, because that's the only way to get text to look right.
    vec4 frag_color_gamma = v_rgba_in_gamma * texture_in_gamma;

    // Dither the float color down to eight bits to reduce banding.
    // This step is optional for egui backends.
#if DITHERING
    frag_color_gamma.rgb = dither_interleaved(frag_color_gamma.rgb, 256.);
#endif
    gl_FragColor = frag_color_gamma;
#if LCD_TEXT
    f_cover = vec4(frag_color_gamma.a);
#endif
}
