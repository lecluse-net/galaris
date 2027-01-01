fn main() {
    println!("cargo:rustc-check-cfg=cfg(galaris_server)");
    println!("cargo:rerun-if-changed=capabilities.json");
    let spec: serde_json::Value = serde_json::from_str(include_str!("capabilities.json")).unwrap();
    println!("cargo:rustc-env=ROOM_PROTOCOL={}", spec["room_polling"].as_str().unwrap());
}
