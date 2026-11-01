use std::fs;
use std::path::PathBuf;

#[test]
fn direct_candidate_shader_uses_alias_pdf_and_empty_fallback() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data_raw/shaders/wgsl/compute_wavefront_direct_candidates.wgsl");
    let source = fs::read_to_string(path).unwrap();
    assert!(source.contains("sample_light_alias"));
    assert!(source.contains("proposal_pdf = max(bitcast<f32>(sample.y), 0.000001)"));
    assert!(source.contains("proposal_pdf = 1.0 / f32(light_count)"));
    assert!(source.contains("reservoir.confidence"));
    assert!(source.contains("jacobian"));
}

#[test]
fn direct_candidate_shader_accumulates_visible_emission_without_a_light() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data_raw/shaders/wgsl/compute_wavefront_direct_candidates.wgsl");
    let source = fs::read_to_string(path).unwrap();
    assert!(source.contains("var primary_emission = vec3<f32>(0.0)"));
    assert!(source.contains(
        "primary_emission = max(emission, vec3<f32>(0.0)) * max(emission_strength, 0.0)"
    ));
    assert!(source.contains("estimate += primary_emission"));
}

#[test]
fn visibility_uses_the_transform_z_scale_component() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data_raw/shaders/wgsl/visibility.wgsl");
    let source = fs::read_to_string(path).unwrap();
    assert!(source.contains(
        "vec3<f32>(transform.position_scale_x.w, transform.bb_min_scale_y.w, transform.bb_max_scale_z.w)"
    ));
    let visibility_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data_raw/shaders/wgsl/compute_wavefront_visibility.wgsl");
    let visibility_source = fs::read_to_string(visibility_path).unwrap();
    assert!(visibility_source.contains("emissive * (1.0 - visibility)"));
}

#[test]
fn wavefront_ao_visibility_uses_the_shared_orthonormal_basis() {
    let utils =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data_raw/shaders/wgsl/utils.inc");
    assert!(fs::read_to_string(utils)
        .unwrap()
        .contains("fn orthonormal_basis("));

    let visibility = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data_raw/shaders/wgsl/compute_wavefront_visibility.wgsl");
    let source = fs::read_to_string(visibility).unwrap();
    assert!(source.contains("orthonormal_basis(normal)"));
}

#[test]
fn visibility_pipeline_writes_integer_hits_and_culling_keeps_single_lod_meshlets() {
    let pipeline = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data_raw/pipelines/VisibilityBuffer.render_pipeline");
    let pipeline_source = fs::read_to_string(pipeline).unwrap();
    assert!(pipeline_source.contains("\"src_color_blend_factor\": \"Zero\""));
    assert!(pipeline_source.contains("\"dst_color_blend_factor\": \"Zero\""));
    assert!(pipeline_source.contains("\"src_alpha_blend_factor\": \"Zero\""));
    assert!(pipeline_source.contains("\"dst_alpha_blend_factor\": \"Zero\""));

    let culling = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data_raw/shaders/wgsl/compute_culling.wgsl");
    let culling_source = fs::read_to_string(culling).unwrap();
    assert!(culling_source.contains("meshlet.parent_error <= MATH_EPSILON"));
    assert!(culling_source.contains("depth <= 0.0 || depth != depth"));

    let finalize =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data_raw/shaders/wgsl/finalize.wgsl");
    let finalize_source = fs::read_to_string(finalize).unwrap();
    assert!(finalize_source.contains("final_accumulator[pixel_index].radiance_and_weight.xyz"));
    assert!(!finalize_source.contains("previous_texture"));
}

#[test]
fn direct_candidate_shader_keeps_the_portable_storage_budget() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data_raw/shaders/wgsl/compute_wavefront_direct_candidates.wgsl");
    let source = fs::read_to_string(path).unwrap();
    assert!(source.matches("var<storage").count() <= 8);
}

#[test]
fn culling_hiz_projected_max_uses_both_original_corners() {
    let original_min = [0.8f32, 0.7, 0.4];
    let original_max = [-0.5f32, -0.2, 0.9];
    let truncated_min = [
        original_min[0].min(original_max[0]),
        original_min[1].min(original_max[1]),
        original_min[2].min(original_max[2]),
    ];
    let truncated_max = [
        truncated_min[0].max(original_max[0]),
        truncated_min[1].max(original_max[1]),
        truncated_min[2].max(original_max[2]),
    ];
    assert_eq!(truncated_min, [-0.5, -0.2, 0.4]);
    assert_eq!(truncated_max, [-0.5, -0.2, 0.9]);
    assert_ne!(truncated_max, [0.8, 0.7, 0.9]);

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data_raw/shaders/wgsl/compute_culling.wgsl");
    let source = fs::read_to_string(path).unwrap();
    assert!(source.contains("let original_ndc_min = ndc_min;"));
    assert!(source.contains("let original_ndc_max = ndc_max;"));
    assert!(source.contains("ndc_min = min(original_ndc_min, original_ndc_max);"));
    assert!(source.contains("ndc_max = max(original_ndc_min, original_ndc_max);"));
}

#[test]
fn culling_hiz_pixel_footprint_and_mip_selection_use_render_dimensions() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../data_raw/shaders/wgsl/compute_culling.wgsl");
    let source = fs::read_to_string(path).unwrap();

    assert!(source.contains("let width = (clip_max.x - clip_min.x) * constant_data.render_width;"));
    assert!(
        source.contains("let height = (clip_max.y - clip_min.y) * constant_data.render_height;")
    );
    assert!(source.contains("let mip_level = floor(0.5 * log2(max(width, height)));"));
    assert!(source.contains("constant_data.render_height * cot_half_fov"));
    assert!(source.contains("proj * 0.5 * constant_data.render_height"));
    assert!(!source.contains("constant_data.screen_height"));
}

#[test]
fn source_buffer_shaders_use_render_stride_and_output_shaders_use_surface_size() {
    let shader = |name: &str| {
        fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../data_raw/shaders/wgsl")
                .join(name),
        )
        .unwrap()
    };
    for name in ["compute_gbuffer.wgsl", "compute_ray_traversal.wgsl"] {
        let source = shader(name);
        assert!(source.contains("constant_data.render_width"), "{name}");
        assert!(source.contains("constant_data.render_height"), "{name}");
        assert!(!source.contains("constant_data.screen_width"), "{name}");
        assert!(!source.contains("constant_data.screen_height"), "{name}");
    }

    let upscale = shader("compute_wavefront_upscale.wgsl");
    assert!(upscale.contains("constant_data.render_width"));
    assert!(upscale.contains("constant_data.render_height"));
    assert!(upscale.contains("constant_data.screen_width"));
    assert!(upscale.contains("constant_data.screen_height"));
    let finalize = shader("finalize.wgsl");
    assert!(finalize.contains("constant_data.screen_width"));
    assert!(finalize.contains("constant_data.screen_height"));
}
