@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var<uniform> resolution: vec4<u32>;
@group(0) @binding(2) var linear_sampler: sampler;

@vertex fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

@fragment fn fragment(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let at = clamp(p.xy * vec2<f32>(resolution.xy) / vec2<f32>(resolution.zw), vec2<f32>(0.5), vec2<f32>(resolution.xy) - vec2<f32>(0.5));
    return textureSampleLevel(source, linear_sampler, at / vec2<f32>(textureDimensions(source)), 0.0);
}

// Edge-adaptive spatial reconstruction. Operates inside the existing
// upscale draw, not in a new fullscreen pass or a temporal history buffer.
// Clamp every tap to the valid reduced rectangle, including at the edges.
fn spatial_rgb(pixel: vec2<f32>) -> vec3<f32> {
    let at = clamp(pixel, vec2<f32>(0.5), vec2<f32>(resolution.xy) - vec2<f32>(0.5));
    return textureSampleLevel(source, linear_sampler, at / vec2<f32>(textureDimensions(source)), 0.0).rgb;
}
fn spatial_luma(rgb: vec3<f32>) -> f32 {
    return sqrt(max(dot(rgb,vec3<f32>(0.2126,0.7152,0.0722)),0.0));
}
@fragment fn spatial(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let at = clamp(p.xy * vec2<f32>(resolution.xy) / vec2<f32>(resolution.zw), vec2<f32>(0.5), vec2<f32>(resolution.xy) - vec2<f32>(0.5));
    var rgb = spatial_rgb(at);
    if any(resolution.xy < resolution.zw) {
        // Four diagonal taps measure source-pixel contrast. Smooth only
        // detected edges along their tangent; flat regions stay bilinear.
        let nw=spatial_luma(spatial_rgb(at+vec2<f32>(-0.75,-0.75)));
        let ne=spatial_luma(spatial_rgb(at+vec2<f32>( 0.75,-0.75)));
        let sw=spatial_luma(spatial_rgb(at+vec2<f32>(-0.75, 0.75)));
        let se=spatial_luma(spatial_rgb(at+vec2<f32>( 0.75, 0.75)));
        let mid=spatial_luma(rgb);
        let lo=min(mid,min(min(nw,ne),min(sw,se)));
        let hi=max(mid,max(max(nw,ne),max(sw,se)));
        let contrast=hi-lo;
        if contrast > max(0.045,hi*0.13) {
            var direction=vec2<f32>(-(nw+ne-sw-se),nw+sw-ne-se);
            let reduce=max((nw+ne+sw+se)*0.03125,0.015625);
            direction=clamp(direction/(min(abs(direction.x),abs(direction.y))+reduce),vec2<f32>(-2.0),vec2<f32>(2.0));
            let filtered=0.5*(spatial_rgb(at-direction*0.33)+spatial_rgb(at+direction*0.33));
            let blend=clamp((contrast-max(0.045,hi*0.13))/max(contrast,0.0001),0.0,0.85);
            rgb=mix(rgb,filtered,blend);
        }
    }
    let nearest = min(vec2<u32>(p.xy * vec2<f32>(resolution.xy) / vec2<f32>(resolution.zw)), resolution.xy - 1u);
    // Preserve exact screen/grade alpha markers; never filter alpha.
    return vec4<f32>(rgb,textureLoad(source,nearest,0).a);
}

// The alpha of the nearest render-resolution texel, written alone over FSR's output.
@fragment fn alpha(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let at = min(vec2<u32>(p.xy * vec2<f32>(resolution.xy) / vec2<f32>(resolution.zw)), resolution.xy - 1u);
    return vec4<f32>(0.0, 0.0, 0.0, textureLoad(source, at, 0).a);
}

// The luminance of FSR's output, at the render size (each texel the output filtered over its
// area), kept for the next frame's reactive mask (fsr_reactive.wgsl `light_change`): what
// FSR's history shows. At least 1e-4, so that 0 means "none" (the texture is cleared when
// FSR did not reconstruct). At the render size it costs a fifth to a ninth of the display
// size's bandwidth; the mask reads it at render-texel spacing anyway.
@fragment fn luma(@builtin(position) p: vec4<f32>) -> @location(0) f32 {
    let c = max(textureSampleLevel(source, linear_sampler, p.xy / vec2<f32>(resolution.xy), 0.0).rgb, vec3<f32>(0.0));
    return max(dot(c, vec3<f32>(0.2126, 0.7152, 0.0722)), 1.0e-4);
}
