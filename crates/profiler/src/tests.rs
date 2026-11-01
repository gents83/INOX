use std::{fs, process, time::SystemTime};

use crate::GLOBAL_CPU_PROFILER;

#[test]
fn write_profile_file_to_writes_json_at_requested_path() {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("inox-profile-{}-{nonce}.json", process::id()));

    GLOBAL_CPU_PROFILER.write_profile_file_to(&path);

    let contents = fs::read_to_string(&path).unwrap();
    assert!(serde_json::from_str::<serde_json::Value>(&contents).is_ok());
    fs::remove_file(path).unwrap();
}
