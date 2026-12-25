//! The generated clients are valid programs for the legalis-api routes,
//! honour the flags, and cannot be steered by their input.

use super::*;
use proptest::prelude::*;
use std::process::Command;

fn config(language: SdkLanguage, async_support: bool, types: bool, docs: bool) -> SdkConfig {
    SdkConfig {
        language,
        package_name: "legalis-sdk".to_string(),
        api_base_url: "https://api.example.com/".to_string(),
        async_support,
        type_definitions: types,
        include_docs: docs,
    }
}

fn generate(language: SdkLanguage, a: bool, t: bool, d: bool) -> String {
    SdkGenerator::generate(&config(language, a, t, d)).unwrap_or_else(|e| panic!("{e}"))
}

fn combos() -> Vec<(bool, bool, bool)> {
    let mut out = Vec::new();
    for a in [false, true] {
        for t in [false, true] {
            for d in [false, true] {
                out.push((a, t, d));
            }
        }
    }
    out
}

/// Runs a syntax checker on `source` saved as `file_name`; `None` when the
/// checker is not installed (the check is then skipped).
fn check_with(program: &str, args: &[&str], file_name: &str, source: &str) -> Option<String> {
    let dir = tempfile::tempdir_in(std::env::temp_dir()).unwrap_or_else(|e| panic!("{e}"));
    let path = dir.path().join(file_name);
    std::fs::write(&path, source).unwrap_or_else(|e| panic!("{e}"));
    let mut command = Command::new(program);
    command.args(args).arg(&path).current_dir(dir.path());
    match command.output() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("{program} not installed; syntax check skipped");
            None
        }
        Err(e) => panic!("{program}: {e}"),
        Ok(output) => {
            assert!(
                output.status.success(),
                "{program} rejected the generated code:\n{}\n{}\n{source}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            Some(String::from_utf8_lossy(&output.stdout).into_owned())
        }
    }
}

#[test]
fn python_clients_compile_and_call_the_real_routes() {
    for (a, t, d) in combos() {
        let code = generate(SdkLanguage::Python, a, t, d);
        check_with("python3", &["-m", "py_compile"], "client.py", &code);
        assert!(code.contains("\"/api/v1/statutes\""), "{code}");
        assert!(code.contains("\"/api/v1/statutes/search\""));
        assert!(code.contains("payload[\"data\"][\"statutes\"]"));
        assert!(code.contains("\"ApiKey \" + self.api_key"));
        assert!(code.contains("DEFAULT_BASE_URL = \"https://api.example.com\""));
        assert_eq!(code.contains("async def search_statutes"), a);
        assert_eq!(code.contains("asyncio.to_thread"), a);
        assert_eq!(code.contains("class StatuteSummary(TypedDict)"), t);
        assert_eq!(code.contains("-> List[StatuteSummary]"), t);
        assert_eq!(code.contains("\"\"\"Gets a statute by its id.\"\"\""), d);
        assert!(!code.contains("/statutes\")"), "no 0.1.6 path");
    }
}

#[test]
fn rust_clients_parse() {
    for (a, t, d) in combos() {
        let code = generate(SdkLanguage::Rust, a, t, d);
        let parsed = syn::parse_file(&code).err().map(|e| e.to_string());
        assert!(parsed.is_none(), "{parsed:?}\n{code}");
        assert_eq!(code.contains("pub async fn get_statute"), a);
        assert_eq!(code.contains("reqwest::blocking::Client"), !a);
        assert_eq!(code.contains("pub struct StatuteSummary"), t);
        assert_eq!(code.contains("/// Gets a statute by its id."), d);
        assert!(code.contains("\"/api/v1/statutes/{}/versions\""));
        assert!(code.contains("d.get(\"statutes\")"));
    }
}

#[test]
fn javascript_clients_pass_node_check() {
    for (a, t, d) in combos() {
        let code = generate(SdkLanguage::JavaScript, a, t, d);
        check_with("node", &["--check"], "client.js", &code);
        assert_eq!(code.contains("async getStatute(id)"), a);
        assert_eq!(code.contains(".then((payload) => payload.data)"), !a);
        assert!(code.contains("payload.data.statutes"));
        assert!(code.contains("\"ApiKey \" + this.apiKey"));
        assert_eq!(code.contains("/** Gets a statute by its id. */"), d);
    }
}

#[test]
fn typescript_clients_are_typed_on_request() {
    let typed = generate(SdkLanguage::TypeScript, true, true, true);
    assert!(typed.contains("export interface StatuteSummary"));
    assert!(typed.contains("Promise<StatuteSummary[]>"));
    let untyped = generate(SdkLanguage::TypeScript, false, false, false);
    assert!(!untyped.contains("interface StatuteSummary"));
    assert!(untyped.contains("Promise<any>"));
    assert!(!untyped.contains("/**"));
}

#[test]
fn ruby_clients_pass_ruby_check() {
    for (a, t, d) in combos() {
        let code = generate(SdkLanguage::Ruby, a, t, d);
        check_with("ruby", &["-c"], "client.rb", &code);
        assert!(code.contains("module LegalisSdk"));
        assert_eq!(code.contains("def get_statute_async(id)"), a);
        assert_eq!(code.contains("StatuteSummary = Struct.new"), t);
    }
}

#[test]
fn java_clients_compile() {
    for (a, t, d) in combos() {
        let code = generate(SdkLanguage::Java, a, t, d);
        // javac wants the file in its package directory only for -d output;
        // a syntax and type check works on the flat file.
        check_with(
            "javac",
            &["-d", ".", "-Xlint:none", "-proc:none"],
            "StatuteRegistryClient.java",
            &code,
        );
        assert!(code.contains("package legalis_sdk;"));
        assert_eq!(code.contains("CompletableFuture<"), a);
        assert_eq!(
            code.contains("List<StatuteSummary> searchStatutes"),
            t && !a
        );
    }
}

#[test]
fn go_and_csharp_clients_follow_the_flags() {
    let go = generate(SdkLanguage::Go, true, true, true);
    assert!(go.contains("package legalissdk"));
    assert!(go.contains("ctx context.Context"));
    assert!(go.contains("[]StatuteSummary"));
    assert!(go.contains("\"strconv\""));
    let go_plain = generate(SdkLanguage::Go, false, false, false);
    assert!(!go_plain.contains("context"));
    assert!(go_plain.contains("[]json.RawMessage"));
    assert_eq!(go_plain.matches('{').count(), go_plain.matches('}').count());

    let cs = generate(SdkLanguage::CSharp, true, true, true);
    assert!(cs.contains("namespace LegalisSdk"));
    assert!(cs.contains("public async Task<List<StatuteSummary>> SearchStatutesAsync"));
    let cs_sync = generate(SdkLanguage::CSharp, false, false, false);
    assert!(cs_sync.contains("public JsonElement SearchStatutes("));
    assert!(!cs_sync.contains("<summary>"));
    assert_eq!(cs_sync.matches('{').count(), cs_sync.matches('}').count());
}

#[test]
fn hostile_package_names_and_urls_are_refused() {
    let mut bad = config(SdkLanguage::Python, false, true, true);
    for name in [
        "x\"; import os; os.system(\"id\") #",
        "",
        "1abc",
        "a b",
        "a..b",
        "trailing-",
        &"a".repeat(MAX_PACKAGE_NAME_LEN + 1),
    ] {
        bad.package_name = name.to_string();
        assert!(SdkGenerator::generate(&bad).is_err(), "{name:?}");
    }
    bad.package_name = "ok".to_string();
    for url in [
        "https://api.example.com/\" + __import__('os').system('id') + \"",
        "javascript:alert(1)",
        "ftp://api.example.com",
        "https://user:pw@api.example.com",
        "https://api.example.com/?q=1",
        "https://api.example.com/#x",
        "https://api.example.com/a b",
        "https://api.example.com:99999999",
        "https://",
        "https://api.example.com\\evil",
    ] {
        bad.api_base_url = url.to_string();
        assert!(SdkGenerator::generate(&bad).is_err(), "{url:?}");
    }
    for url in [
        "http://127.0.0.1:8080",
        "https://[::1]:8443/base/",
        "https://api.example.com/v1/",
    ] {
        bad.api_base_url = url.to_string();
        let code = SdkGenerator::generate(&bad).unwrap_or_else(|e| panic!("{url}: {e}"));
        assert!(code.contains(url.trim_end_matches('/')));
    }
}

const CUSTOM: &str = r#"{
  "paths": {
    "/v2/items/{item_id}/tags": {
      "get": {
        "operationId": "listItemTags",
        "summary": "Lists tags */ \"\"\" end; `rm -rf` ${x} \\ \n injected",
        "parameters": [
          {"name": "item_id", "in": "path", "required": true},
          {"name": "class", "in": "query", "required": true, "schema": {"type": "integer"}},
          {"name": "verbose", "in": "query", "schema": {"type": "boolean"}}
        ],
        "responses": {"200": {"description": "ok", "content": {"application/json": {"schema": {"type": "object"}}}}}
      }
    }
  }
}"#;

#[test]
fn generation_follows_a_given_openapi_document() {
    let python = SdkGenerator::generate_from_openapi(
        &config(SdkLanguage::Python, false, true, true),
        CUSTOM,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    check_with("python3", &["-m", "py_compile"], "custom.py", &python);
    assert!(python.contains("def list_item_tags(self, item_id: str, class_: int"));
    assert!(
        python.contains("\"/v2/items/\" + urllib.parse.quote(str(item_id), safe=\"\") + \"/tags\"")
    );
    assert!(python.contains("\"class\": class_"));
    // The summary lost everything that could end a comment or a string.
    assert!(
        python.contains("\"\"\"Lists tags end; rm -rf x injected\"\"\""),
        "{python}"
    );
    for language in [
        SdkLanguage::JavaScript,
        SdkLanguage::TypeScript,
        SdkLanguage::Rust,
        SdkLanguage::Go,
        SdkLanguage::Java,
        SdkLanguage::CSharp,
        SdkLanguage::Ruby,
    ] {
        let code = SdkGenerator::generate_from_openapi(&config(language, true, true, true), CUSTOM)
            .unwrap_or_else(|e| panic!("{language:?}: {e}"));
        assert!(!code.contains("*/ \""), "{language:?}");
        assert!(!code.contains("rm -rf`"), "{language:?}");
    }
    let rust =
        SdkGenerator::generate_from_openapi(&config(SdkLanguage::Rust, true, true, true), CUSTOM)
            .unwrap_or_else(|e| panic!("{e}"));
    assert!(syn::parse_file(&rust).is_ok(), "{rust}");
}

#[test]
fn documents_breaking_the_rules_are_refused() {
    let cfg = config(SdkLanguage::Python, false, false, false);
    let cases = [
        "not json",
        "{}",
        r#"{"paths": {"/a\"b": {"get": {"operationId": "x"}}}}"#,
        r#"{"paths": {"/a": {"get": {"operationId": "x-y"}}}}"#,
        r#"{"paths": {"/a": {"get": {}}}}"#,
        r#"{"paths": {"/a/{b c}": {"get": {"operationId": "x"}}}}"#,
        r#"{"paths": {"/a": {"get": {"operationId": "x", "parameters": [{"name": "a;b", "in": "query"}]}}}}"#,
        r#"{"paths": {"/a": {"get": {"operationId": "getX"}}, "/b": {"get": {"operationId": "get_x"}}}}"#,
        r#"{"paths": {"/a": {"get": {"operationId": "x", "parameters": [{"name": "id", "in": "path"}]}}}}"#,
    ];
    for case in cases {
        assert!(
            SdkGenerator::generate_from_openapi(&cfg, case).is_err(),
            "{case}"
        );
    }
    let huge = format!(
        "{{\"paths\": {{}}, \"x\": \"{}\"}}",
        "a".repeat(MAX_OPENAPI_BYTES)
    );
    assert!(SdkGenerator::generate_from_openapi(&cfg, &huge).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Whatever a mutated document yields is either refused or a client
    /// that still parses, with nothing but printable ASCII in it.
    #[test]
    fn mutated_documents_never_yield_broken_code(
        edits in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..8)
    ) {
        let mut bytes = LEGALIS_API_STATUTE_OPENAPI.as_bytes().to_vec();
        for (at, byte) in edits {
            let at = at % bytes.len();
            bytes[at] = byte;
        }
        let document = String::from_utf8_lossy(&bytes).into_owned();
        let cfg = config(SdkLanguage::Rust, true, true, true);
        if let Ok(code) = SdkGenerator::generate_from_openapi(&cfg, &document) {
            prop_assert!(syn::parse_file(&code).is_ok(), "{}", code);
            prop_assert!(code.chars().all(|c| c == '\n' || (' '..='~').contains(&c)));
        }
    }
}
