//! Compile the shaders the SGSR 2 compute pipelines actually load.
// The history reset optimization must retain spatial bounds and both output stores.

#[test]
fn reset_path_keeps_spatial_filter_and_output_stores() {
    let source = include_str!("../../vendor/sgsr2/upscale.wgsl");
    assert!(source.contains("if !reset {\n            let moment_weight = exp(distance_sq * curve_bias);"));
    assert!(source.contains("box_min = min(box_min, tap);\n        box_max = max(box_max, tap);"));
    assert!(source.contains("var upscaled = current;\n    if !reset {\n        box_center /= box_weight;"));
    assert!(source.contains("textureStore(history, pixel, vec4(upscaled, certainty));"));
    assert!(source.contains("textureStore(scene, pixel, vec4(rgb * scale, 1.0));"));
}

#[test]
fn sgsr2_passes_validate_and_compile_to_spirv() {
    for (entry, source) in [
        ("convert", include_str!("../../vendor/sgsr2/convert.wgsl")),
        ("upscale", include_str!("../../vendor/sgsr2/upscale.wgsl")),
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
}
