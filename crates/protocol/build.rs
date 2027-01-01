fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=proto");
    // protox is a protobuf compiler in Rust, so that builds don't need `protoc`.
    let files = protox::compile(["anycomputer/v1/computer.proto", "anycomputer/v1/link.proto"], ["proto"])?;
    prost_build::Config::new()
        // These have a `Debug` of their own, in src/lib.rs.
        .skip_debug(["anycomputer.v1.TypeText", "anycomputer.v1.Image"])
        .compile_fds(files)?;
    Ok(())
}
