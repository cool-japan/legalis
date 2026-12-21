//! Legalis-Adapter-Lua: quarantine adapter providing a sandboxed Lua 5.4
//! script runner for the Legalis CLI.
//!
//! This crate contains FFI (a vendored C Lua runtime through `mlua`) and is
//! therefore **not** part of the Pure Rust default build. It depends on no
//! other workspace crate and nothing in the workspace depends on it: the CLI
//! starts the `legalis-lua` binary as a subprocess and exchanges JSON as
//! described in [`protocol`].
//!
//! ```
//! use legalis_adapter_lua::protocol::Request;
//!
//! let mut request = Request::from_source("print('hi', args[1]) return { n = #args }");
//! request.args = vec!["x".to_string()];
//! let response = legalis_adapter_lua::run(&request);
//! assert!(response.success);
//! assert_eq!(response.output, "hi\tx\n");
//! assert_eq!(response.value, serde_json::json!({ "n": 1 }));
//! ```

#![deny(unsafe_code)]

mod convert;
mod engine;
mod hostfs;
mod limits;
mod output;
pub mod protocol;
mod regular_file;
mod sandbox;

pub use regular_file::read_regular_file;

pub use engine::{
    MAX_SOURCE_BYTES, MESSAGE_CAP_CEILING, check_request, load_source, message_cap, run,
    validate_source,
};
