// Copyright (c) 2024, Qualcomm Innovation Center, Inc. All rights reserved.
// SPDX-License-Identifier: BSD-3-Clause
// WGSL port of the two-pass compute reference. See LICENSE and reference/.

struct Params {
    render_size: vec2<u32>,
    output_size: vec2<u32>,
    jitter: vec2<f32>,
    horizontal_fov: f32,
    flags: u32,
    clip_to_previous_clip: mat4x4<f32>,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var color: texture_2d<f32>;
@group(0) @binding(2) var depth: texture_depth_2d;
@group(0) @binding(3) var velocity: texture_2d<f32>;
@group(0) @binding(4) var clamp_sampler: sampler;
@group(0) @binding(5) var motion_depth_scale: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var packed_color: texture_storage_2d<r32uint, write>;

fn nearest_reverse_z(values: vec4<f32>) -> f32 {
    return max(max(values.x, values.y), max(values.z, values.w));
}

// Same Depth32Float mapping as fsr_depth.wgsl::prepare_depth.
// Correct each sample before reduction: the squeezed first-person range
// is discontinuous at its lower boundary, so correcting the max is wrong.
fn correct_depth_samples(z: vec4<f32>) -> vec4<f32> {
    let share = 0.015625;
    return select(z, clamp(vec4(1.0) - (vec4(1.0) - z) / share,
        vec4(0.0), vec4(1.0)), z > vec4(1.0 - share));
}

// The source may be an output-sized backing texture, with only its
// top-left render rectangle populated. Match clamp-to-edge of the former
// render-sized corrected texture, including the gather component order.
fn raw_edge_quad(at: vec2<i32>) -> vec4<f32> {
    let hi = vec2<i32>(params.render_size) - vec2(1);
    let p00 = clamp(at, vec2(0), hi);
    let p01 = clamp(at + vec2(0, 1), vec2(0), hi);
    let p11 = clamp(at + vec2(1, 1), vec2(0), hi);
    let p10 = clamp(at + vec2(1, 0), vec2(0), hi);
    return vec4(textureLoad(depth, p01, 0), textureLoad(depth, p11, 0),
        textureLoad(depth, p10, 0), textureLoad(depth, p00, 0));
}

// Separate entry points supply a compile-time constant to the shared body.
// The normal path need not retain the optional raw-depth correction branch.
fn convert_impl(id: vec3<u32>, fused_depth: bool) {
    if any(id.xy >= params.render_size) {
        return;
    }
    let pixel = vec2<i32>(id.xy);
    let size = vec2<f32>(params.render_size);
    let uv = vec2<f32>(pixel) / size;
    var top_left: vec4<f32>;
    var top_right: vec4<f32>;
    var bottom_left: vec4<f32>;
    var bottom_right: vec4<f32>;
    if fused_depth {
        // Keep hardware gathers for the interior. Only the outermost
        // pixels need explicit render-rectangle clamping.
        let at = pixel - vec2(1);
        if all(at >= vec2(0)) && all(pixel + vec2(2) < vec2<i32>(params.render_size)) {
            let raw_uv = vec2<f32>(pixel) / vec2<f32>(textureDimensions(depth));
            top_left = textureGather(depth, clamp_sampler, raw_uv);
            top_right = textureGather(depth, clamp_sampler, raw_uv, vec2(2, 0));
            bottom_left = textureGather(depth, clamp_sampler, raw_uv, vec2(0, 2));
            bottom_right = textureGather(depth, clamp_sampler, raw_uv, vec2(2, 2));
        } else {
            top_left = raw_edge_quad(at);
            top_right = raw_edge_quad(at + vec2(2, 0));
            bottom_left = raw_edge_quad(at + vec2(0, 2));
            bottom_right = raw_edge_quad(at + vec2(2, 2));
        }
        top_left = correct_depth_samples(top_left);
        top_right = correct_depth_samples(top_right);
        bottom_left = correct_depth_samples(bottom_left);
        bottom_right = correct_depth_samples(bottom_right);
    } else {
        top_left = textureGather(depth, clamp_sampler, uv);
        top_right = textureGather(depth, clamp_sampler, uv, vec2(2, 0));
        bottom_left = textureGather(depth, clamp_sampler, uv, vec2(0, 2));
        bottom_right = textureGather(depth, clamp_sampler, uv, vec2(2, 2));
    }
    // The reference compares forward-Z; take maxima in reverse-Z. Depth differences
    // have the same magnitude and 1 - forward_z is reverse_z itself.
    let nearest = max(max(top_left.y, top_right.x), max(bottom_left.z, bottom_right.w));
    var depth_clip = 0.0;
    if nearest > 1.0e-5 {
        let separation = 1.37e-5 * params.horizontal_fov * length(size) * nearest;
        let neighbors = vec4(nearest_reverse_z(top_left), nearest_reverse_z(top_right),
            nearest_reverse_z(bottom_left), nearest_reverse_z(bottom_right));
        let weights = clamp(separation / (abs(nearest - neighbors) + 1.19e-7), vec4(0.0), vec4(1.0));
        depth_clip = clamp(1.0 - dot(weights, vec4(0.25)), 0.0, 1.0);
    }

    // Bevy stores current minus previous UV, free of projection jitter. The
    // reference expects twice that displacement (Y down). Sky has no prepass motion.
    var motion = 2.0 * textureLoad(velocity, pixel, 0).xy;
    if nearest == 0.0 && all(motion == vec2(0.0)) && (params.flags & 2u) == 0u {
        let ndc = (vec2<f32>(pixel) + 0.5 - params.jitter) / size * vec2(2.0, -2.0) + vec2(-1.0, 1.0);
        let previous = params.clip_to_previous_clip * vec4(ndc, 0.0, 1.0);
        if previous.w > 0.0 {
            motion = (ndc - previous.xy / previous.w) * vec2(1.0, -1.0);
        }
    }
    let rgb = max(textureLoad(color, pixel, 0).rgb, vec3(0.0));
    let color_max = max(max(rgb.r, rgb.g), rgb.b) + 1.0;
    let compressed = rgb / color_max;
    let y = dot(compressed, vec3(0.25, 0.5, 0.25));
    let co = clamp(0.5 * (compressed.r - compressed.b) + 0.5, 0.0, 1.0);
    let cg = clamp(y + co - compressed.r, 0.0, 1.0);
    let quantized = vec3<u32>(vec3(y, co, cg) * vec3(2047.5, 2047.5, 1023.5));
    let packed = (quantized.x << 21u) | (quantized.y << 10u) | quantized.z;
    textureStore(packed_color, pixel, vec4(packed, 0u, 0u, 0u));
    textureStore(motion_depth_scale, pixel, vec4(clamp(motion, vec2(-65504.0), vec2(65504.0)), depth_clip, min(color_max, 65504.0)));
}

@compute @workgroup_size(8, 8)
fn convert(@builtin(global_invocation_id) id: vec3<u32>) {
    convert_impl(id, false);
}

@compute @workgroup_size(8, 8)
fn convert_raw_depth(@builtin(global_invocation_id) id: vec3<u32>) {
    convert_impl(id, true);
}
