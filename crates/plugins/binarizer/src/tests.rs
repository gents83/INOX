use std::{
    fs::{create_dir_all, read, remove_dir_all, write},
    path::Path,
    sync::Arc,
    thread,
    time::Duration,
};

use crate::{ExtensionHandler, ShaderCompiler};
use inox_messenger::MessageHub;
use inox_platform::PLATFORM_TYPE_WEB;
use inox_render::ShaderData;
use inox_resources::{ReloadEvent, SharedData};
use inox_uid::generate_random_uid;

fn compiled_wgsl(path: &Path) -> String {
    let bytes = read(path).unwrap();
    let data: ShaderData = inox_serialize::deserialize(&bytes).unwrap();
    data.wgsl_code
}

#[test]
fn changing_a_transitive_wgsl_include_rebuilds_dependent_shaders() {
    let root = std::env::temp_dir().join(format!("inox-binarizer-{}", generate_random_uid()));
    let raw_root = root.join("data_raw");
    let raw_shaders = raw_root.join("shaders/wgsl");
    let output_root = root.join("data");
    create_dir_all(&raw_shaders).unwrap();
    create_dir_all(&output_root).unwrap();
    let shader_path = raw_shaders.join("probe.wgsl");
    let common_path = raw_shaders.join("common.inc");
    let nested_path = raw_shaders.join("nested.inc");
    write(
        &shader_path,
        "#import \"common.inc\"\n@compute\n@workgroup_size(1, 1, 1)\nfn main(@builtin(global_invocation_id) id: vec3<u32>) { if (id.x == INCLUDED_VALUE) { return; } }\n",
    )
    .unwrap();
    write(&common_path, "#import \"nested.inc\"\n").unwrap();
    write(&nested_path, "const INCLUDED_VALUE: u32 = 1u;\n").unwrap();
    let raw_root = raw_root.canonicalize().unwrap();
    let output = output_root.canonicalize().unwrap();
    let shader = shader_path.canonicalize().unwrap();
    let nested = nested_path.canonicalize().unwrap();

    let shared_data = Arc::new(SharedData::default());
    let message_hub = Arc::new(MessageHub::default());
    message_hub.register_type::<ReloadEvent>();
    let mut compiler =
        ShaderCompiler::<{ PLATFORM_TYPE_WEB }>::new(shared_data, message_hub, &raw_root, &output);

    compiler.on_changed(&shader);
    let compiled = output.join("shaders/wgsl/probe.shader");
    let first_version = compiled_wgsl(&compiled);
    assert!(first_version.contains("INCLUDED_VALUE: u32 = 1u"));

    thread::sleep(Duration::from_millis(1100));
    write(&nested, "const INCLUDED_VALUE: u32 = 2u;\n").unwrap();
    compiler.on_changed(&nested);

    let second_version = compiled_wgsl(&compiled);
    assert!(second_version.contains("INCLUDED_VALUE: u32 = 2u"));
    assert_ne!(first_version, second_version);
    remove_dir_all(root).unwrap();
}
