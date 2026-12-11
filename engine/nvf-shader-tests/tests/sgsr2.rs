//! Compile the shaders the SGSR 2 compute pipelines actually load.
// The history reset optimization must retain spatial bounds and both output stores.

#[test]
fn reset_path_keeps_spatial_filter_and_output_stores() {
    let source = include_str!("../../vendor/sgsr2/upscale.wgsl");
    assert!(source.contains("if !reset {\n            let moment_weight = exp(distance_sq * curve_bias);"));
    assert!(source.contains("box_min = min(box_min, tap);\n        box_max = max(box_max, tap);"));
    assert!(source.contains("var upscaled = current;\n    if !reset {\n        box_center /= box_weight;"));
    assert!(source.contains("textureStore(history, pixel, vec4(upscaled, certainty));"));
    assert!(source.contains("return rgb * scale;"));
    assert!(source.contains("textureStore(scene, vec2<i32>(id.xy), vec4(rgb, 1.0));"));
    assert!(source.contains("textureStore(scene, vec2<i32>(id.xy), vec4(rgb, alpha));"));
}

#[test]
fn sgsr2_passes_validate_and_compile_to_spirv() {
    for (entry, source) in [
        ("convert", include_str!("../../vendor/sgsr2/convert.wgsl")),
        ("convert_raw_depth", include_str!("../../vendor/sgsr2/convert.wgsl")),
        ("upscale", include_str!("../../vendor/sgsr2/upscale.wgsl")),
        ("upscale_marked", include_str!("../../vendor/sgsr2/upscale.wgsl")),
    ] {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::default(),
        )
        .validate(&module)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
        let options = naga::back::spv::PipelineOptions {
            shader_stage: naga::ShaderStage::Compute,
            entry_point: entry.into(),
        };
        naga::back::spv::write_vec(&module, &info, &Default::default(), Some(&options)).unwrap();
    }
}

#[test]
fn fast_spatial_scaling_shader_validates_and_compiles() {
    let source=include_str!("../../nvforever/src/fsr_fallback.wgsl");
    let module=naga::front::wgsl::parse_str(source).unwrap_or_else(|e|panic!("{}",e.emit_to_string(source)));
    let info=naga::valid::Validator::new(naga::valid::ValidationFlags::all(),naga::valid::Capabilities::default()).validate(&module).unwrap_or_else(|e|panic!("{}",e.emit_to_string(source)));
    for (entry,stage) in [("vertex",naga::ShaderStage::Vertex),("spatial",naga::ShaderStage::Fragment)] {
        let options=naga::back::spv::PipelineOptions{shader_stage:stage,entry_point:entry.into()};
        naga::back::spv::write_vec(&module,&info,&Default::default(),Some(&options)).unwrap();
    }
    assert!(source.contains("textureLoad(source,nearest,0).a"));
    // Validate the current edge-adaptive implementation rather than the
    // obsolete helper signature and thresholds from the earlier filter.
    assert!(source.contains("fn spatial_rgb(pixel: vec2<f32>, last_center: vec2<f32>, backing_size: vec2<f32>)"));
    assert!(source.contains("clamp(pixel, vec2<f32>(0.5), last_center)"));
    assert!(source.contains("let threshold=max(0.035,hi*0.10)"));
    assert!(source.contains("if contrast > threshold"));
    assert!(source.contains("rgb=mix(rgb,filtered,contrast_strength*confidence*0.75)"));
    assert!(source.contains("rgb=mix(rgb,neighborhood,subpixel)"));
}


mod support;
#[test]
fn fused_and_separate_tonemapping_variants_compile_production_wesl() {
    let mut compiler=support::Compiler::new(&[]);
    let mut fused_compiler=support::Compiler::with_float16_packing();
    for method in ["TONEMAP_METHOD_LINEAR","TONEMAP_METHOD_REINHARD","TONEMAP_METHOD_ACES_FITTED","TONEMAP_METHOD_AGX","TONEMAP_METHOD_TONY_MC_MAPFACE","TONEMAP_METHOD_BLENDER_FILMIC"] {
        for fused in [false,true] {
            for dither in [false,true] {
                let mut flags=vec![method];
                if fused {flags.push("PLATINUM_POINT_GRADE");}
                if dither {flags.push("DEBAND_DITHER");}
                let active_compiler = if fused { &mut fused_compiler } else { &mut compiler };
                let compiled=active_compiler.compile("bevy_core_pipeline/tonemapping/tonemapping_frag.wesl",&flags);
                let has_grade=compiled.module.global_variables.iter().any(|(_,v)|v.binding.as_ref().is_some_and(|b|b.group==1&&b.binding==0));
                assert_eq!(has_grade,fused,"{method}, {flags:?}");
                let options=naga::back::spv::PipelineOptions{shader_stage:naga::ShaderStage::Fragment,entry_point:"fragment".into()};
                naga::back::spv::write_vec(&compiled.module,&compiled.info,&Default::default(),Some(&options)).unwrap();
            }
        }
    }
}

#[test]
fn fused_depth_mapping_preserves_sample_order_and_discontinuity() {
    let source = include_str!("../../vendor/sgsr2/convert.wgsl");
    let original = include_str!("../../nvforever/src/fsr_depth.wgsl");
    assert!(original.contains("FIRST_PERSON_DEPTH_SHARE: f32 = 0.015625"));
    assert!(source.contains("let share = 0.015625;"));
    assert!(source.contains("textureLoad(depth, p01, 0), textureLoad(depth, p11, 0)"));
    assert!(source.contains("textureLoad(depth, p10, 0), textureLoad(depth, p00, 0)"));
    assert!(source.contains("top_left = correct_depth_samples(top_left);"));
    assert!(source.contains("bottom_right = correct_depth_samples(bottom_right);"));
    assert!(source.contains("if fused_depth {"));
    assert!(source.contains("convert_impl(id, false);"));
    assert!(source.contains("convert_impl(id, true);"));
    assert!(!source.contains("if (params.flags & 4u) != 0u"));
}

#[test]
fn fused_grade_preserves_intermediate_half_precision() {
    let source = include_str!("../../vendor/bevy_core_pipeline/src/tonemapping/tonemapping_frag.wesl");
    assert!(source.contains("unpack2x16float(pack2x16float(output_rgb.xy))"));
    assert!(source.contains("unpack2x16float(pack2x16float(vec2(output_rgb.z, hdr_color.a)))"));
    assert!(source.contains("return platinum_grade(intermediate);"));
}

#[test]
fn marked_upscale_uses_original_nearest_alpha_and_shared_history() {
    let source = include_str!("../../vendor/sgsr2/upscale.wgsl");
    assert!(source.contains("let rgb = reconstruct(id);"));
    assert_eq!(source.matches("textureStore(history,").count(), 1);
    assert!(source.contains("textureLoad(original_scene, vec2<i32>(at), 0).a"));
    assert!(source.contains("let p = vec2<f32>(id.xy) + vec2(0.5);"));
    assert!(source.contains("vec2<f32>(params.output_size)), params.render_size - 1u)"));
}
