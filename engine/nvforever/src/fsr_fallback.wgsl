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

// Edge-adaptive reconstruction with subpixel coverage recovery.
// Same five base taps and at most two directional taps as the original
// spatial pass. No temporal resources, extra fullscreen pass or new bindings.
// Clamp every tap to the valid reduced rectangle, not the backing texture.
fn spatial_rgb(pixel: vec2<f32>, last_center: vec2<f32>, backing_size: vec2<f32>) -> vec3<f32> {
    let at = clamp(pixel, vec2<f32>(0.5), last_center);
    return textureSampleLevel(source, linear_sampler, at / backing_size, 0.0).rgb;
}
fn spatial_luma(rgb: vec3<f32>) -> f32 {
    return sqrt(max(dot(rgb,vec3<f32>(0.2126,0.7152,0.0722)),0.0));
}
@fragment fn spatial(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    // Share geometry across every tap and the exact nearest alpha load.
    // Preserve the original multiply/divide order and clamp in texel space.
    let source_pixel = p.xy * vec2<f32>(resolution.xy) / vec2<f32>(resolution.zw);
    let last_center = vec2<f32>(resolution.xy) - vec2<f32>(0.5);
    let backing_size = vec2<f32>(textureDimensions(source));
    let at = clamp(source_pixel, vec2<f32>(0.5), last_center);
    // Already clamped; avoid the second clamp of the center tap.
    var rgb = textureSampleLevel(source, linear_sampler, at / backing_size, 0.0).rgb;
    if any(resolution.xy < resolution.zw) {
        let nw_rgb = spatial_rgb(at + vec2<f32>(-0.75,-0.75), last_center, backing_size);
        let ne_rgb = spatial_rgb(at + vec2<f32>( 0.75,-0.75), last_center, backing_size);
        let sw_rgb = spatial_rgb(at + vec2<f32>(-0.75, 0.75), last_center, backing_size);
        let se_rgb = spatial_rgb(at + vec2<f32>( 0.75, 0.75), last_center, backing_size);
        let nw=spatial_luma(nw_rgb);
        let ne=spatial_luma(ne_rgb);
        let sw=spatial_luma(sw_rgb);
        let se=spatial_luma(se_rgb);
        let mid=spatial_luma(rgb);
        let lo=min(mid,min(min(nw,ne),min(sw,se)));
        let hi=max(mid,max(max(nw,ne),max(sw,se)));
        let contrast=hi-lo;
        let threshold=max(0.035,hi*0.10);
        if contrast > threshold {
            let contrast_strength=clamp((contrast-threshold)/max(contrast,0.0001),0.0,1.0);
            // The diagonal gradient gives an edge tangent. Normalize by
            // its largest component: the old min-component denominator
            // could saturate axis-aligned gradients and lose direction.
            let tangent=vec2<f32>(-(nw+ne-sw-se),nw+sw-ne-se);
            let magnitude=max(abs(tangent.x),abs(tangent.y));
            let confidence=clamp(magnitude/max(contrast*2.0,0.0001),0.0,1.0);
            if magnitude > contrast*0.0625 {
                let direction=tangent/max(magnitude,0.0001);
                // Extend along the edge only, bounded in source pixels.
                let filtered=0.5*(spatial_rgb(at-direction*0.95, last_center, backing_size)+spatial_rgb(at+direction*0.95, last_center, backing_size));
                let filtered_luma=spatial_luma(filtered);
                // Do not import an unrelated high-contrast neighboring edge.
                if filtered_luma >= lo && filtered_luma <= hi {
                    rgb=mix(rgb,filtered,contrast_strength*confidence*0.75);
                }
            }
            // Thin lines and symmetric high-frequency features can have
            // a zero gradient despite severe aliasing. Recover partial
            // coverage from the same four taps, weighted by the departure
            // from their average. A linear gradient has zero residual.
            let average_luma=0.25*(nw+ne+sw+se);
            let residual=clamp(abs(mid-average_luma)/max(contrast,0.0001),0.0,1.0);
            let coverage=residual*residual*(3.0-2.0*residual);
            let subpixel=coverage*contrast_strength*mix(0.55,0.20,confidence);
            let neighborhood=0.25*(nw_rgb+ne_rgb+sw_rgb+se_rgb);
            rgb=mix(rgb,neighborhood,subpixel);
        }
    }
    let nearest = min(vec2<u32>(source_pixel), resolution.xy - 1u);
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

// Consolidated device-validation checkpoint; no shader behavior change.
