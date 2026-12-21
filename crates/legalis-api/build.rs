//! Build script: protobuf code generation for the `grpc` feature.
//!
//! The proto file is compiled by `protox`, a Pure Rust protobuf compiler, so
//! no external `protoc` binary is needed (the `PROTOC` environment variable
//! is ignored). The resulting `FileDescriptorSet` is
//!
//! - written to `$OUT_DIR/legalis_descriptor.bin`, which `src/grpc.rs`
//!   embeds for the gRPC reflection service, and
//! - handed to `tonic-prost-build`, which generates the message types and
//!   the client/server stubs (`$OUT_DIR/legalis.v1.rs`).
//!
//! `compile_fds` does not write a descriptor file itself (prost-build only
//! does that on its `protoc` path), hence the explicit write below.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "grpc")]
    {
        use prost::Message;

        const PROTO_DIR: &str = "proto";
        const PROTO_FILE: &str = "proto/legalis.proto";

        println!("cargo:rerun-if-changed={PROTO_DIR}");
        println!("cargo:rerun-if-changed={PROTO_FILE}");

        let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
        let descriptor_path = out_dir.join("legalis_descriptor.bin");

        let file_descriptor_set = protox::compile([PROTO_FILE], [PROTO_DIR])?;
        std::fs::write(&descriptor_path, file_descriptor_set.encode_to_vec())?;

        tonic_prost_build::configure()
            .build_server(true)
            .build_client(true)
            .compile_fds(file_descriptor_set)?;
    }

    Ok(())
}
