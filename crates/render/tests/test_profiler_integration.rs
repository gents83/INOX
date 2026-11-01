use std::{fs, path::PathBuf};

#[test]
fn render_plugin_f9_captures_its_own_gpu_profile() {
    let source = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/systems/update_system.rs"),
    )
    .unwrap();

    for contract in [
        ".register::<KeyEvent>()",
        "Key::F9",
        "GLOBAL_CPU_PROFILER",
        "GLOBAL_GPU_PROFILER",
        "capabilities().timestamp_queries",
        "write_profile_file_to(\"render.inox_profile\")",
    ] {
        assert!(
            source.contains(contract),
            "missing render profiler contract: {contract}"
        );
    }
}
