fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto");
    // protox is a protobuf compiler in Rust, so that builds don't need `protoc`.
    let files = protox::compile(["anycomputer/v1/computer.proto", "anycomputer/v1/link.proto"], ["proto"])?;
    // The names of all actions, for `GetInfo`.
    let request = files.file.iter().flat_map(|f| &f.message_type).find(|m| m.name() == "PerformRequest");
    let request = request.ok_or("no PerformRequest")?;
    let in_action = |f: &&prost_types::FieldDescriptorProto| {
        f.oneof_index.is_some_and(|i| request.oneof_decl[i as usize].name() == "action")
    };
    let actions: Vec<_> = request.field.iter().filter(in_action).map(|f| f.name()).collect();
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    std::fs::write(out.join("actions.rs"), format!("&{actions:?}"))?;
    prost_build::Config::new()
        // These have a `Debug` of their own, in src/lib.rs.
        .skip_debug([
            "anycomputer.v1.TypeText",
            "anycomputer.v1.Image",
            "anycomputer.v1.Window",
            "anycomputer.v1.Element",
        ])
        .compile_fds(files)?;
    Ok(())
}
