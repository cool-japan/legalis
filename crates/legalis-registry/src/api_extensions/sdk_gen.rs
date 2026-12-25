//! Client SDKs for the legalis-api REST interface.
//!
//! [`SdkGenerator`] generates a client from the operations of an OpenAPI 3
//! document: [`SdkGenerator::generate`] from the statute operations of
//! legalis-api ([`LEGALIS_API_STATUTE_OPENAPI`]: list, search, get,
//! create, delete, versions under `/api/v1/statutes`),
//! [`SdkGenerator::generate_from_openapi`] from any document that keeps to
//! the rules in [`spec`](self#input-rules).
//!
//! Every generated client
//!
//! - sends `Authorization: ApiKey <key>` or `Authorization: Bearer
//!   <token>` when given credentials (legalis-api refuses anonymous
//!   statute requests),
//! - takes the legalis-api envelope off the answer (`data`, and
//!   `data.statutes` for statute lists) and raises or returns an error
//!   carrying the status and the `error` text for any other status than
//!   2xx,
//! - percent-encodes path parameters and query values.
//!
//! The flags of [`SdkConfig`] change the output: `async_support` (Python
//! `async def` methods on a worker thread, JavaScript / TypeScript
//! `async` / `await` instead of promise chains, Rust `reqwest` async
//! instead of `reqwest::blocking`, Go methods taking a
//! `context.Context`, Java `CompletableFuture`, C# `async Task`, Ruby
//! `*_async` methods returning a `Thread`), `type_definitions` (typed
//! statute summaries and annotations), `include_docs` (doc comments from
//! the operation summaries).
//!
//! # Input rules
//!
//! The package name is an ASCII letter followed by letters, digits and
//! single `_`, `-` or `.`; each language derives its own module name from
//! it. The base URL is `http(s)://host[:port][/path]` without query,
//! fragment, credentials, quotes or white space. From an OpenAPI document,
//! operation ids and parameter names must be identifiers, paths must use
//! unreserved URL characters, and summaries keep only letters, digits and
//! plain punctuation. Input that breaks a rule is refused, so nothing in
//! the input can become code.

use super::*;

mod emit_dynamic;
mod emit_static;
mod names;
mod spec;
mod writer;

pub use names::{MAX_BASE_URL_LEN, MAX_PACKAGE_NAME_LEN};
pub use spec::{
    LEGALIS_API_STATUTE_OPENAPI, MAX_DOC_LEN, MAX_IDENTIFIER_LEN, MAX_OPENAPI_BYTES,
    MAX_OPENAPI_OPERATIONS, MAX_PATH_LEN,
};

/// Supported SDK languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SdkLanguage {
    Python,
    JavaScript,
    TypeScript,
    Rust,
    Go,
    Java,
    CSharp,
    Ruby,
}

/// SDK generation configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdkConfig {
    /// Target language
    pub language: SdkLanguage,
    /// Package name
    pub package_name: String,
    /// API base URL
    pub api_base_url: String,
    /// Include async support
    pub async_support: bool,
    /// Include type definitions
    pub type_definitions: bool,
    /// Include documentation
    pub include_docs: bool,
}

/// What the emitters need: the checked configuration and the operations.
#[derive(Debug)]
struct Plan {
    package: String,
    base_url: String,
    async_support: bool,
    types: bool,
    docs: bool,
    operations: Vec<spec::Operation>,
}

/// SDK code generator.
pub struct SdkGenerator;

impl SdkGenerator {
    /// Generates SDK code for the specified language from the statute
    /// operations of legalis-api ([`LEGALIS_API_STATUTE_OPENAPI`]).
    ///
    /// # Errors
    ///
    /// An invalid package name or base URL (see the
    /// [input rules](self#input-rules)).
    pub fn generate(config: &SdkConfig) -> Result<String, String> {
        Self::generate_from_openapi(config, LEGALIS_API_STATUTE_OPENAPI)
    }

    /// Generates SDK code for the specified language from the operations
    /// of the OpenAPI 3 document `openapi` (JSON).
    ///
    /// # Errors
    ///
    /// An invalid package name or base URL; a document that is not JSON,
    /// larger than [`MAX_OPENAPI_BYTES`], has more than
    /// [`MAX_OPENAPI_OPERATIONS`] operations, or breaks the
    /// [input rules](self#input-rules).
    pub fn generate_from_openapi(config: &SdkConfig, openapi: &str) -> Result<String, String> {
        names::check_package_name(&config.package_name)?;
        let plan = Plan {
            package: config.package_name.clone(),
            base_url: names::check_base_url(&config.api_base_url)?,
            async_support: config.async_support,
            types: config.type_definitions,
            docs: config.include_docs,
            operations: spec::operations(openapi)?,
        };
        Ok(match config.language {
            SdkLanguage::Python => emit_dynamic::python(&plan),
            SdkLanguage::JavaScript => emit_dynamic::javascript(&plan, false),
            SdkLanguage::TypeScript => emit_dynamic::javascript(&plan, true),
            SdkLanguage::Ruby => emit_dynamic::ruby(&plan),
            SdkLanguage::Rust => emit_static::rust(&plan),
            SdkLanguage::Go => emit_static::go(&plan),
            SdkLanguage::Java => emit_static::java(&plan),
            SdkLanguage::CSharp => emit_static::csharp(&plan),
        })
    }
}

#[cfg(test)]
mod tests;
