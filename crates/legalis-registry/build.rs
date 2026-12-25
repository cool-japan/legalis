//! Build script: protobuf code generation for the `grpc` feature.
//!
//! `proto/registry.proto` is compiled by `protox`, a Pure Rust protobuf
//! compiler (no `protoc` binary; the `PROTOC` environment variable is not
//! used), and `tonic-prost-build` generates the message types and the
//! server and client stubs (`$OUT_DIR/legalis.registry.v1.rs`). Without the
//! feature the script does nothing.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "grpc")]
    {
        const PROTO_DIR: &str = "proto";
        const PROTO_FILE: &str = "proto/registry.proto";

        println!("cargo:rerun-if-changed={PROTO_FILE}");

        let file_descriptor_set = protox::compile([PROTO_FILE], [PROTO_DIR])?;
        tonic_prost_build::configure()
            .build_server(true)
            .build_client(true)
            .compile_fds(file_descriptor_set)?;
    }
    println!("cargo:rerun-if-changed=build.rs");
    Ok(())
}
