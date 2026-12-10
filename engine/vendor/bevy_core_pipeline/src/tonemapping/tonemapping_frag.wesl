import bevy_render::{
    view::View,
    maths::powsafe,
};
import package::{
    fullscreen_vertex_shader::FullscreenVertexOutput,
    tonemapping::{tone_mapping, screen_space_dither},
};

@group(0) @binding(0) var<uniform> view: View;

@group(0) @binding(1) var hdr_texture: texture_2d<f32>;
@group(0) @binding(2) var hdr_sampler: sampler;
@group(0) @binding(3) var dt_lut_texture: texture_3d<f32>;
@group(0) @binding(4) var dt_lut_sampler: sampler;

@if(PLATINUM_POINT_GRADE)
struct PlatinumGrade {
    tint: vec4<f32>,
    fade: vec4<f32>,
    params: vec4<f32>,
}
@if(PLATINUM_POINT_GRADE)
@group(1) @binding(0) var<uniform> point_grade: PlatinumGrade;

@if(PLATINUM_POINT_GRADE)
fn grade_srgb(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3(0.0031308));
}
@if(PLATINUM_POINT_GRADE)
fn grade_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
}
// Same pointwise operations and order as nvforever/imagespace.wesl.
@if(PLATINUM_POINT_GRADE)
fn platinum_grade(src: vec4<f32>) -> vec4<f32> {
    let g = point_grade;
    let marked = abs(src.a - 0.25) < 0.02;
    let alpha = select(src.a, 1.0, marked);
    let neutral = g.params.x == 1.0 && g.params.y == 1.0 && g.params.w == 1.0 && g.tint.a == 0.0;
    if neutral && g.fade.a == 0.0 {
        return vec4(max(src.rgb, vec3(0.0)), alpha);
    }
    var c = grade_srgb(clamp(src.rgb, vec3(0.0), vec3(1.0)));
    var excess = max(src.rgb - vec3(1.0), vec3(0.0));
    if !marked && !neutral {
        let lum = dot(c, vec3(0.2125, 0.7154, 0.0721));
        c = mix(vec3(lum), c, g.params.x);
        c = mix(c, lum * g.tint.rgb, g.tint.a);
        c = mix(vec3(g.params.z), c * g.params.w, g.params.y);
        c = clamp(c, vec3(0.0), vec3(1.0));
        if any(excess > vec3(0.0)) {
            let le = dot(excess, vec3(0.2125, 0.7154, 0.0721));
            excess = mix(vec3(le), excess, g.params.x);
            excess = mix(excess, le * g.tint.rgb, g.tint.a);
            excess = max(excess * g.params.w, vec3(0.0));
        }
    }
    if !marked && neutral {
        c = clamp(c, vec3(0.0), vec3(1.0));
    }
    let fade = clamp(g.fade.a, 0.0, 1.0);
    c = mix(c, g.fade.rgb, fade);
    excess = excess * (1.0 - fade);
    return vec4(grade_linear(clamp(c, vec3(0.0), vec3(1.0))) + excess, alpha);
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let hdr_color = textureSample(hdr_texture, hdr_sampler, in.uv);

    var output_rgb = tone_mapping(hdr_color, view.color_grading).rgb;

@if(DEBAND_DITHER) {
    output_rgb = powsafe(output_rgb.rgb, 1.0 / 2.2);
    output_rgb = output_rgb + screen_space_dither(in.position.xy);
    // This conversion back to linear space is required because our output texture format is
    // SRGB; the GPU will assume our output is linear and will apply an SRGB conversion.
    output_rgb = powsafe(output_rgb.rgb, 2.2);
}

@if(PLATINUM_POINT_GRADE) {
    // The separate path stores tone-mapped color to an RGBA16Float
    // intermediate before grading. Keep that precision boundary without
    // the render-target write and reload (including the alpha marker).
    let intermediate = vec4(
        unpack2x16float(pack2x16float(output_rgb.xy)),
        unpack2x16float(pack2x16float(vec2(output_rgb.z, hdr_color.a))));
    return platinum_grade(intermediate);
} @else {
    return vec4<f32>(output_rgb, hdr_color.a);
}
}
