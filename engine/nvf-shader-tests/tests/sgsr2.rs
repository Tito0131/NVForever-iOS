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

// The iOS depth-tail shader is composed at runtime; Rust cargo check cannot
// catch a duplicate local emitted by the WESL specialization. Exercise the
// production module with both independent iOS switches and both sample modes.
#[test]
fn depth_pyramid_specializations_compile_production_wesl() {
    use bevy_asset::Assets;
    use bevy_shader::{Shader, ShaderCache, ShaderCacheSource, ShaderDefVal};

    let source = include_str!("../../vendor/bevy_core_pipeline/src/mip_generation/experimental/downsample_depth.wesl");
    let mut assets = Assets::<Shader>::default();
    let shader = Shader::from_wesl(
        source.to_owned(),
        "embedded://bevy_core_pipeline/mip_generation/experimental/downsample_depth.wesl".to_owned(),
    );
    let id = assets.add(shader.clone()).id();
    // This is a source/compiler regression test, not a device capability test.
    // Allow Naga's optional immediate and storage-image features; Metal
    // pipeline readiness must still be confirmed independently on device.
    let mut cache = ShaderCache::new(naga::valid::Capabilities::all(), |caps, source, _| {
        let ShaderCacheSource::Wgsl(wgsl) = source else {
            panic!("depth WESL must compose to WGSL");
        };
        let module = naga::front::wgsl::parse_str(&wgsl)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&wgsl)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), *caps)
            .validate(&module)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&wgsl)));
        Ok(module.entry_points.into_iter().map(|entry| entry.name).collect::<Vec<_>>())
    });
    cache.set_shader(id, shader);

    for multisample in [false, true] {
        for packed in [false, true] {
            for bounded in [false, true] {
                let mut defs: Vec<ShaderDefVal> = Vec::new();
                if multisample { defs.push("MULTISAMPLE".into()); }
                if packed { defs.push("PLATINUM_DEPTH_REDUCTION".into()); }
                if bounded { defs.push("PLATINUM_BOUNDED_DEPTH_TAIL".into()); }
                let entries = cache.get(0, id, &defs)
                    .unwrap_or_else(|error| panic!("depth specialization {defs:?}: {error}"));
                for expected in ["downsample_depth_first", "downsample_depth_second"] {
                    assert!(entries.iter().any(|name| name == expected), "missing {expected}: {defs:?}");
                }
            }
        }
    }
}



// Exercise the modified production Naga MSL backend, not a hand-authored
// synthetic Metal shader. The missing leading resource is intentional: the
// CPU table is ordered by layout, not by the globals used in a specialization.
#[test]
fn metal_scalar_fragment_argument_tables_preserve_binding_ordinals() {
    use naga::back::msl::{self, BindTarget, BindSamplerTarget, EntryPointResources};
    use naga::{ResourceBinding, ShaderStage};
    let source = r#"
        @group(0) @binding(0) var unused_texture: texture_2d<f32>;
        @group(0) @binding(1) var material_texture: texture_2d<f32>;
        @group(0) @binding(2) var material_sampler: sampler;
        @group(0) @binding(3) var<uniform> tint: vec4<f32>;

        fn shade(uv: vec2<f32>) -> vec4<f32> {
            return textureSample(material_texture, material_sampler, uv) * tint;
        }
        @fragment fn opaque(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
            return shade(uv);
        }
        @fragment fn masked(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
            let c = shade(uv);
            if c.a < 0.5 { discard; }
            return c;
        }
    "#;
    let module = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(), naga::valid::Capabilities::default(),
    ).validate(&module).unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));

    for entry in ["opaque", "masked"] {
        for grouped in [false, true] {
            let mut resources = EntryPointResources::default();
            for binding in 0..2 {
                resources.resources.insert(
                    ResourceBinding { group: 0, binding },
                    BindTarget {
                        texture: Some(binding as u8),
                        buffer: grouped.then_some(2),
                        ..Default::default()
                    },
                );
            }
            resources.resources.insert(
                ResourceBinding { group: 0, binding: 2 },
                BindTarget {
                    sampler: Some(BindSamplerTarget::Resource(if grouped { 2 } else { 0 })),
                    buffer: grouped.then_some(2),
                    ..Default::default()
                },
            );
            resources.resources.insert(
                ResourceBinding { group: 0, binding: 3 },
                BindTarget { buffer: Some(3), ..Default::default() },
            );
            let options = msl::Options {
                lang_version: (3, 0),
                fake_missing_bindings: false,
                per_entry_point_map: [(entry.to_owned(), resources)].into_iter().collect(),
                ..Default::default()
            };
            let pipeline = msl::PipelineOptions {
                entry_point: Some((ShaderStage::Fragment, entry.to_owned())),
                ..Default::default()
            };
            let (msl, translation) = msl::write_string(&module, &info, &options, &pipeline)
                .unwrap_or_else(|error| panic!("{entry}, grouped={grouped}: {error}"));
            assert!(translation.entry_point_names.iter().all(Result::is_ok), "{msl}");
            assert!(msl.contains("[[buffer(3)]]"), "{msl}");
            if grouped {
                assert!(msl.contains("padding_0 [[id(0)]]"), "{msl}");
                assert!(msl.contains("resource_1 [[id(1)]]"), "{msl}");
                assert!(msl.contains("resource_2 [[id(2)]]"), "{msl}");
                assert!(msl.contains("[[buffer(2)]]"), "{msl}");
                assert!(msl.contains(".resource_1;") && msl.contains(".resource_2;"), "{msl}");
                assert!(!msl.contains("[[texture(") && !msl.contains("[[sampler("), "{msl}");
            } else {
                assert!(msl.contains("[[texture(1)]]") && msl.contains("[[sampler(0)]]"), "{msl}");
                assert!(!msl.contains("PlatinumArguments"), "{msl}");
            }
            if entry == "masked" {
                assert!(msl.contains("discard_fragment"), "{msl}");
            }
        }
    }
}
