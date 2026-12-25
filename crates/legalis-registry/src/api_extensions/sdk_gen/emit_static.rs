//! Rust, Go, Java and C# clients.

use super::names::{self, pascal};
use super::spec::{Operation, ParamType, Returns};
use super::writer::{Code, PathPiece, banner, path_pieces};
use super::{Plan, SdkLanguage};

// ------------------------------------------------------------------ Rust

fn rust_type(ty: ParamType) -> &'static str {
    match ty {
        ParamType::Str => "&str",
        ParamType::Int => "i64",
        ParamType::Number => "f64",
        ParamType::Bool => "bool",
    }
}

fn rust_operation(code: &mut Code, plan: &Plan, operation: &Operation) {
    let lang = SdkLanguage::Rust;
    let mut args = vec!["&self".to_string()];
    for p in &operation.path_params {
        args.push(format!("{}: &str", names::param(p, lang)));
    }
    if operation.has_body {
        args.push("request_body: &Value".into());
    }
    for q in &operation.query {
        let ty = rust_type(q.ty);
        let ty = if q.required {
            ty.to_string()
        } else {
            format!("Option<{ty}>")
        };
        args.push(format!("{}: {ty}", names::param(&q.name, lang)));
    }
    let returns = match (&operation.returns, plan.types) {
        (Returns::Empty, _) => "()",
        (
            Returns::List {
                summaries: true, ..
            },
            true,
        ) => "Vec<StatuteSummary>",
        (Returns::List { .. }, _) => "Vec<Value>",
        _ => "Value",
    };
    let (asyncness, wait) = if plan.async_support {
        ("async ", ".await")
    } else {
        ("", "")
    };
    code.line("");
    if plan.docs && !operation.doc.is_empty() {
        code.line(format!("/// {}", operation.doc));
    }
    code.open(format!(
        "pub {asyncness}fn {}({}) -> Result<{returns}, Error> {{",
        names::method(&operation.id, lang),
        args.join(", ")
    ));
    let mut template = String::new();
    let mut values = Vec::new();
    for piece in path_pieces(operation) {
        match piece {
            PathPiece::Literal(text) => template.push_str(&text),
            PathPiece::Param(name) => {
                template.push_str("{}");
                values.push(format!("encode({})", names::param(&name, lang)));
            }
        }
    }
    if values.is_empty() {
        code.line(format!("let path = \"{template}\";"));
    } else {
        code.line(format!(
            "let path = format!(\"{template}\", {});",
            values.join(", ")
        ));
    }
    let query: Vec<String> = operation
        .query
        .iter()
        .map(|q| {
            let name = names::param(&q.name, lang);
            if q.required {
                format!("(\"{}\", Some({name}.to_string()))", q.name)
            } else {
                format!("(\"{}\", {name}.map(|v| v.to_string()))", q.name)
            }
        })
        .collect();
    let body = if operation.has_body {
        "Some(request_body)"
    } else {
        "None"
    };
    code.line(format!(
        "let payload = self.send(reqwest::Method::{}, &path, &[{}], {body}){wait}?;",
        operation.method.upper(),
        query.join(", ")
    ));
    match &operation.returns {
        Returns::Empty => {
            code.line("let _ = payload;");
            code.line("Ok(())");
        }
        Returns::Raw => {
            code.line("Ok(payload)");
        }
        Returns::Data => {
            code.line("Ok(payload.get(\"data\").cloned().unwrap_or(Value::Null))");
        }
        Returns::List { field, .. } => {
            code.line(format!(
                "let items = payload.get(\"data\").and_then(|d| d.get(\"{field}\")).cloned().unwrap_or(Value::Array(Vec::new()));"
            ));
            code.line("serde_json::from_value(items).map_err(|e| Error::Decode(e.to_string()))");
        }
    }
    code.close("}");
}

/// A Rust module on `reqwest` (features `json`, plus `blocking` without
/// async support), `serde` and `serde_json`.
pub(super) fn rust(plan: &Plan) -> String {
    let (client, asyncness, wait) = if plan.async_support {
        ("reqwest::Client", "async ", ".await")
    } else {
        ("reqwest::blocking::Client", "", "")
    };
    let mut code = Code::new("    ");
    code.line(format!("// {}", banner(plan, "Rust")));
    let features = if plan.async_support {
        "\"json\""
    } else {
        "\"json\", \"blocking\""
    };
    code.line(format!(
        "// Dependencies: reqwest (features {features}), serde (feature \"derive\"), serde_json."
    ));
    if plan.docs {
        code.line("//! Client for the statute operations of the Legalis-RS API.");
    }
    code.line("");
    if plan.types {
        code.line("use serde::{Deserialize, Serialize};");
    }
    code.line("use serde_json::Value;");
    code.line("");
    if plan.docs {
        code.line("/// The default API base URL.");
    }
    code.line(format!(
        "pub const DEFAULT_BASE_URL: &str = \"{}\";",
        plan.base_url
    ));
    if plan.types {
        code.line("");
        if plan.docs {
            code.line("/// A statute in a list answer.");
        }
        code.line("#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]");
        code.open("pub struct StatuteSummary {");
        code.block(&[
            "pub id: String,",
            "pub title: String,",
            "pub has_discretion: bool,",
            "pub precondition_count: u64,",
        ]);
        code.close("}");
        code.line("");
        if plan.docs {
            code.line("/// A full statute (its JSON form).");
        }
        code.line("pub type Statute = Value;");
    }
    code.line("");
    if plan.docs {
        code.line("/// What can go wrong.");
    }
    code.line("#[derive(Debug)]");
    code.open("pub enum Error {");
    code.block(&[
        "/// The request could not be sent or the answer not read.",
        "Http(reqwest::Error),",
        "/// An answer other than 2xx: the status and the API's error text.",
        "Api { status: u16, message: String },",
        "/// The answer is not the expected JSON.",
        "Decode(String),",
    ]);
    code.close("}");
    code.line("");
    code.open("impl std::fmt::Display for Error {");
    code.open("fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {");
    code.open("match self {");
    code.block(&[
        "Error::Http(e) => write!(f, \"HTTP error: {e}\"),",
        "Error::Api { status, message } => write!(f, \"HTTP {status}: {message}\"),",
        "Error::Decode(e) => write!(f, \"unexpected answer: {e}\"),",
    ]);
    code.close("}");
    code.close("}");
    code.close("}");
    code.line("");
    code.line("impl std::error::Error for Error {}");
    code.line("");
    code.open("impl From<reqwest::Error> for Error {");
    code.open("fn from(e: reqwest::Error) -> Self {");
    code.line("Error::Http(e)");
    code.close("}");
    code.close("}");
    code.line("");
    code.open("fn encode(segment: &str) -> String {");
    code.line("let mut out = String::new();");
    code.open("for byte in segment.bytes() {");
    code.open("if byte.is_ascii_alphanumeric() || b\"-._~\".contains(&byte) {");
    code.line("out.push(char::from(byte));");
    code.reopen("} else {");
    code.line("out.push_str(&format!(\"%{byte:02X}\"));");
    code.close("}");
    code.close("}");
    code.line("out");
    code.close("}");
    code.line("");
    if plan.docs {
        code.line("/// Client for the Statute Registry API.");
    }
    code.open("pub struct StatuteRegistryClient {");
    code.block(&[
        "base_url: String,",
        "api_key: Option<String>,",
        "bearer_token: Option<String>,",
    ]);
    code.line(format!("http: {client},"));
    code.close("}");
    code.line("");
    code.open("impl StatuteRegistryClient {");
    if plan.docs {
        code.line("/// A client of the API at `base_url`.");
    }
    code.open("pub fn new(base_url: impl Into<String>) -> Self {");
    code.open("Self {");
    code.line("base_url: base_url.into().trim_end_matches('/').to_string(),");
    code.line("api_key: None,");
    code.line("bearer_token: None,");
    code.line(format!("http: {client}::new(),"));
    code.close("}");
    code.close("}");
    code.line("");
    if plan.docs {
        code.line("/// Sends `Authorization: ApiKey <key>`.");
    }
    code.open("pub fn with_api_key(mut self, key: impl Into<String>) -> Self {");
    code.line("self.api_key = Some(key.into());");
    code.line("self");
    code.close("}");
    code.line("");
    if plan.docs {
        code.line("/// Sends `Authorization: Bearer <token>`.");
    }
    code.open("pub fn with_bearer_token(mut self, token: impl Into<String>) -> Self {");
    code.line("self.bearer_token = Some(token.into());");
    code.line("self");
    code.close("}");
    code.line("");
    code.open(format!(
        "{asyncness}fn send(&self, method: reqwest::Method, path: &str, query: &[(&str, Option<String>)], body: Option<&Value>) -> Result<Value, Error> {{"
    ));
    code.block(&[
        "let pairs: Vec<(&str, String)> = query.iter().filter_map(|(k, v)| v.clone().map(|v| (*k, v))).collect();",
        "let mut request = self.http.request(method, format!(\"{}{}\", self.base_url, path)).query(&pairs).header(\"Accept\", \"application/json\");",
        "if let Some(key) = &self.api_key {",
        "    request = request.header(\"Authorization\", format!(\"ApiKey {key}\"));",
        "} else if let Some(token) = &self.bearer_token {",
        "    request = request.header(\"Authorization\", format!(\"Bearer {token}\"));",
        "}",
        "if let Some(body) = body {",
        "    request = request.json(body);",
        "}",
    ]);
    code.line(format!("let response = request.send(){wait}?;"));
    code.line("let status = response.status();");
    code.line(format!("let text = response.text(){wait}?;"));
    code.block(&[
        "if !status.is_success() {",
        "    let message = serde_json::from_str::<Value>(&text).ok().and_then(|v| v.get(\"error\").and_then(Value::as_str).map(str::to_string)).unwrap_or(text);",
        "    return Err(Error::Api { status: status.as_u16(), message });",
        "}",
        "if text.is_empty() {",
        "    return Ok(Value::Null);",
        "}",
        "serde_json::from_str(&text).map_err(|e| Error::Decode(e.to_string()))",
    ]);
    code.close("}");
    for operation in &plan.operations {
        rust_operation(&mut code, plan, operation);
    }
    code.close("}");
    code.finish()
}

// -------------------------------------------------------------------- Go

fn go_type(ty: ParamType) -> &'static str {
    match ty {
        ParamType::Str => "string",
        ParamType::Int => "int64",
        ParamType::Number => "float64",
        ParamType::Bool => "bool",
    }
}

fn go_format(ty: ParamType, value: &str) -> String {
    match ty {
        ParamType::Str => value.to_string(),
        ParamType::Int => format!("strconv.FormatInt({value}, 10)"),
        ParamType::Number => format!("strconv.FormatFloat({value}, 'g', -1, 64)"),
        ParamType::Bool => format!("strconv.FormatBool({value})"),
    }
}

fn go_operation(code: &mut Code, plan: &Plan, operation: &Operation) {
    let lang = SdkLanguage::Go;
    let mut args = Vec::new();
    if plan.async_support {
        args.push("ctx context.Context".to_string());
    }
    for p in &operation.path_params {
        args.push(format!("{} string", names::param(p, lang)));
    }
    if operation.has_body {
        args.push("requestBody any".into());
    }
    for q in &operation.query {
        let ty = go_type(q.ty);
        let ty = if q.required {
            ty.to_string()
        } else {
            format!("*{ty}")
        };
        args.push(format!("{} {ty}", names::param(&q.name, lang)));
    }
    let item = if plan.types {
        "StatuteSummary"
    } else {
        "json.RawMessage"
    };
    let (returns, zero) = match &operation.returns {
        Returns::Empty => ("error".to_string(), ""),
        Returns::List { summaries, .. } => {
            let item = if *summaries { item } else { "json.RawMessage" };
            (format!("([]{item}, error)"), "nil, ")
        }
        _ => ("(json.RawMessage, error)".to_string(), "nil, "),
    };
    let name = names::method(&operation.id, lang);
    code.line("");
    if plan.docs && !operation.doc.is_empty() {
        code.line(format!("// {name}: {}", operation.doc));
    }
    code.open(format!(
        "func (c *Client) {name}({}) {returns} {{",
        args.join(", ")
    ));
    let path: Vec<String> = path_pieces(operation)
        .iter()
        .map(|piece| match piece {
            PathPiece::Literal(text) => format!("\"{text}\""),
            PathPiece::Param(name) => format!("url.PathEscape({})", names::param(name, lang)),
        })
        .collect();
    code.line(format!("path := {}", path.join(" + ")));
    code.line("query := url.Values{}");
    for q in &operation.query {
        let name = names::param(&q.name, lang);
        if q.required {
            code.line(format!(
                "query.Set(\"{}\", {})",
                q.name,
                go_format(q.ty, &name)
            ));
        } else {
            code.open(format!("if {name} != nil {{"));
            code.line(format!(
                "query.Set(\"{}\", {})",
                q.name,
                go_format(q.ty, &format!("*{name}"))
            ));
            code.close("}");
        }
    }
    let ctx = if plan.async_support { "ctx, " } else { "" };
    let body = if operation.has_body {
        "requestBody"
    } else {
        "nil"
    };
    let method = operation.method.upper();
    match &operation.returns {
        Returns::Empty => {
            code.line(format!(
                "return c.send({ctx}\"{method}\", path, query, {body}, nil)"
            ));
        }
        Returns::Raw => {
            code.line("var raw json.RawMessage");
            code.open(format!(
                "if err := c.send({ctx}\"{method}\", path, query, {body}, &raw); err != nil {{"
            ));
            code.line(format!("return {zero}err"));
            code.close("}");
            code.line("return raw, nil");
        }
        Returns::Data => {
            code.open("var envelope struct {");
            code.line("Data json.RawMessage `json:\"data\"`");
            code.close("}");
            code.open(format!(
                "if err := c.send({ctx}\"{method}\", path, query, {body}, &envelope); err != nil {{"
            ));
            code.line(format!("return {zero}err"));
            code.close("}");
            code.line("return envelope.Data, nil");
        }
        Returns::List { field, summaries } => {
            let item = if *summaries { item } else { "json.RawMessage" };
            code.open("var envelope struct {");
            code.open("Data struct {");
            code.line(format!("Items []{item} `json:\"{field}\"`"));
            code.close("} `json:\"data\"`");
            code.close("}");
            code.open(format!(
                "if err := c.send({ctx}\"{method}\", path, query, {body}, &envelope); err != nil {{"
            ));
            code.line(format!("return {zero}err"));
            code.close("}");
            code.line("return envelope.Data.Items, nil");
        }
    }
    code.close("}");
}

/// A Go package using only the standard library.
pub(super) fn go(plan: &Plan) -> String {
    let package: String = plan
        .package
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let uses_strconv = plan
        .operations
        .iter()
        .any(|o| o.query.iter().any(|q| q.ty != ParamType::Str));
    let mut code = Code::new("\t");
    code.line(format!("// {}", banner(plan, "Go")));
    if plan.docs {
        code.line(format!(
            "// Package {package} is a client for the statute operations of the Legalis-RS API."
        ));
    }
    code.line(format!("package {package}"));
    code.line("");
    code.open("import (");
    code.line("\"bytes\"");
    if plan.async_support {
        code.line("\"context\"");
    }
    code.block(&[
        "\"encoding/json\"",
        "\"fmt\"",
        "\"io\"",
        "\"net/http\"",
        "\"net/url\"",
    ]);
    if uses_strconv {
        code.line("\"strconv\"");
    }
    code.line("\"strings\"");
    code.close(")");
    code.line("");
    code.line("// DefaultBaseURL is the default API base URL.");
    code.line(format!("const DefaultBaseURL = \"{}\"", plan.base_url));
    if plan.types {
        code.line("");
        code.line("// StatuteSummary is a statute in a list answer.");
        code.open("type StatuteSummary struct {");
        code.block(&[
            "ID                string `json:\"id\"`",
            "Title             string `json:\"title\"`",
            "HasDiscretion     bool   `json:\"has_discretion\"`",
            "PreconditionCount int64  `json:\"precondition_count\"`",
        ]);
        code.close("}");
        code.line("");
        code.line("// Statute is a full statute (its JSON form).");
        code.line("type Statute = map[string]any");
    }
    code.line("");
    code.line("// APIError is an answer other than 2xx: the status and the API's error text.");
    code.open("type APIError struct {");
    code.line("Status  int");
    code.line("Message string");
    code.close("}");
    code.line("");
    code.open("func (e *APIError) Error() string {");
    code.line("return fmt.Sprintf(\"HTTP %d: %s\", e.Status, e.Message)");
    code.close("}");
    code.line("");
    code.line("// Client is a client of the Statute Registry API.");
    code.open("type Client struct {");
    code.block(&[
        "BaseURL     string",
        "APIKey      string",
        "BearerToken string",
        "HTTPClient  *http.Client",
    ]);
    code.close("}");
    code.line("");
    code.line("// NewClient returns a client of the API at baseURL (DefaultBaseURL when empty).");
    code.open("func NewClient(baseURL string) *Client {");
    code.open("if baseURL == \"\" {");
    code.line("baseURL = DefaultBaseURL");
    code.close("}");
    code.line(
        "return &Client{BaseURL: strings.TrimRight(baseURL, \"/\"), HTTPClient: &http.Client{}}",
    );
    code.close("}");
    code.line("");
    let ctx_param = if plan.async_support {
        "ctx context.Context, "
    } else {
        ""
    };
    code.open(format!(
        "func (c *Client) send({ctx_param}method, path string, query url.Values, body any, out any) error {{"
    ));
    code.line("target := c.BaseURL + path");
    code.open("if len(query) > 0 {");
    code.line("target += \"?\" + query.Encode()");
    code.close("}");
    code.line("var reader io.Reader");
    code.open("if body != nil {");
    code.line("encoded, err := json.Marshal(body)");
    code.open("if err != nil {");
    code.line("return err");
    code.close("}");
    code.line("reader = bytes.NewReader(encoded)");
    code.close("}");
    if plan.async_support {
        code.line("req, err := http.NewRequestWithContext(ctx, method, target, reader)");
    } else {
        code.line("req, err := http.NewRequest(method, target, reader)");
    }
    code.open("if err != nil {");
    code.line("return err");
    code.close("}");
    code.line("req.Header.Set(\"Accept\", \"application/json\")");
    code.open("if body != nil {");
    code.line("req.Header.Set(\"Content-Type\", \"application/json\")");
    code.close("}");
    code.open("if c.APIKey != \"\" {");
    code.line("req.Header.Set(\"Authorization\", \"ApiKey \"+c.APIKey)");
    code.reopen("} else if c.BearerToken != \"\" {");
    code.line("req.Header.Set(\"Authorization\", \"Bearer \"+c.BearerToken)");
    code.close("}");
    code.line("resp, err := c.HTTPClient.Do(req)");
    code.open("if err != nil {");
    code.line("return err");
    code.close("}");
    code.line("defer resp.Body.Close()");
    code.line("raw, err := io.ReadAll(resp.Body)");
    code.open("if err != nil {");
    code.line("return err");
    code.close("}");
    code.open("if resp.StatusCode < 200 || resp.StatusCode > 299 {");
    code.open("var problem struct {");
    code.line("Error string `json:\"error\"`");
    code.close("}");
    code.line("message := string(raw)");
    code.open("if json.Unmarshal(raw, &problem) == nil && problem.Error != \"\" {");
    code.line("message = problem.Error");
    code.close("}");
    code.line("return &APIError{Status: resp.StatusCode, Message: message}");
    code.close("}");
    code.open("if out == nil || len(raw) == 0 {");
    code.line("return nil");
    code.close("}");
    code.line("return json.Unmarshal(raw, out)");
    code.close("}");
    for operation in &plan.operations {
        go_operation(&mut code, plan, operation);
    }
    code.finish()
}

// ------------------------------------------------------------------ Java

fn java_type(ty: ParamType) -> &'static str {
    match ty {
        ParamType::Str => "String",
        ParamType::Int => "Long",
        ParamType::Number => "Double",
        ParamType::Bool => "Boolean",
    }
}

const JAVA_JSON: &[&str] = &[
    "/** A small JSON reader: objects become maps, arrays lists, numbers Long or Double. */",
    "static final class Json {",
    "    private final String s;",
    "    private int i;",
    "",
    "    private Json(String s) {",
    "        this.s = s;",
    "    }",
    "",
    "    static Object parse(String text) {",
    "        Json json = new Json(text);",
    "        Object value = json.value();",
    "        json.space();",
    "        if (json.i != text.length()) {",
    "            throw new IllegalArgumentException(\"trailing characters in JSON\");",
    "        }",
    "        return value;",
    "    }",
    "",
    "    private void space() {",
    "        while (i < s.length() && Character.isWhitespace(s.charAt(i))) {",
    "            i++;",
    "        }",
    "    }",
    "",
    "    private void expect(char c) {",
    "        space();",
    "        if (i >= s.length() || s.charAt(i) != c) {",
    "            throw new IllegalArgumentException(\"expected \" + c + \" in JSON at \" + i);",
    "        }",
    "        i++;",
    "    }",
    "",
    "    private Object value() {",
    "        space();",
    "        if (i >= s.length()) {",
    "            throw new IllegalArgumentException(\"unexpected end of JSON\");",
    "        }",
    "        char c = s.charAt(i);",
    "        if (c == '{') {",
    "            Map<String, Object> map = new LinkedHashMap<>();",
    "            i++;",
    "            space();",
    "            if (i < s.length() && s.charAt(i) == '}') {",
    "                i++;",
    "                return map;",
    "            }",
    "            while (true) {",
    "                space();",
    "                String key = string();",
    "                expect(':');",
    "                map.put(key, value());",
    "                space();",
    "                if (i < s.length() && s.charAt(i) == ',') {",
    "                    i++;",
    "                    continue;",
    "                }",
    "                expect('}');",
    "                return map;",
    "            }",
    "        }",
    "        if (c == '[') {",
    "            List<Object> list = new ArrayList<>();",
    "            i++;",
    "            space();",
    "            if (i < s.length() && s.charAt(i) == ']') {",
    "                i++;",
    "                return list;",
    "            }",
    "            while (true) {",
    "                list.add(value());",
    "                space();",
    "                if (i < s.length() && s.charAt(i) == ',') {",
    "                    i++;",
    "                    continue;",
    "                }",
    "                expect(']');",
    "                return list;",
    "            }",
    "        }",
    "        if (c == '\"') {",
    "            return string();",
    "        }",
    "        if (s.startsWith(\"true\", i)) {",
    "            i += 4;",
    "            return Boolean.TRUE;",
    "        }",
    "        if (s.startsWith(\"false\", i)) {",
    "            i += 5;",
    "            return Boolean.FALSE;",
    "        }",
    "        if (s.startsWith(\"null\", i)) {",
    "            i += 4;",
    "            return null;",
    "        }",
    "        int start = i;",
    "        while (i < s.length() && \"+-0123456789.eE\".indexOf(s.charAt(i)) >= 0) {",
    "            i++;",
    "        }",
    "        String number = s.substring(start, i);",
    "        if (number.isEmpty()) {",
    "            throw new IllegalArgumentException(\"unexpected character in JSON at \" + start);",
    "        }",
    "        if (number.contains(\".\") || number.contains(\"e\") || number.contains(\"E\")) {",
    "            return Double.parseDouble(number);",
    "        }",
    "        return Long.parseLong(number);",
    "    }",
    "",
    "    private String string() {",
    "        expect('\"');",
    "        StringBuilder out = new StringBuilder();",
    "        while (i < s.length()) {",
    "            char c = s.charAt(i++);",
    "            if (c == '\"') {",
    "                return out.toString();",
    "            }",
    "            if (c != '\\\\') {",
    "                out.append(c);",
    "                continue;",
    "            }",
    "            if (i >= s.length()) {",
    "                break;",
    "            }",
    "            char e = s.charAt(i++);",
    "            switch (e) {",
    "                case 'n': out.append('\\n'); break;",
    "                case 't': out.append('\\t'); break;",
    "                case 'r': out.append('\\r'); break;",
    "                case 'b': out.append('\\b'); break;",
    "                case 'f': out.append('\\f'); break;",
    "                case 'u':",
    "                    if (i + 4 > s.length()) {",
    "                        throw new IllegalArgumentException(\"short escape in JSON\");",
    "                    }",
    "                    out.append((char) Integer.parseInt(s.substring(i, i + 4), 16));",
    "                    i += 4;",
    "                    break;",
    "                default: out.append(e);",
    "            }",
    "        }",
    "        throw new IllegalArgumentException(\"unterminated string in JSON\");",
    "    }",
    "",
    "    static String write(Object value) {",
    "        if (value == null) {",
    "            return \"null\";",
    "        }",
    "        if (value instanceof String) {",
    "            StringBuilder out = new StringBuilder(\"\\\"\");",
    "            for (char c : ((String) value).toCharArray()) {",
    "                if (c == '\"' || c == '\\\\') {",
    "                    out.append('\\\\').append(c);",
    "                } else if (c < 0x20) {",
    "                    out.append(String.format(\"\\\\u%04x\", (int) c));",
    "                } else {",
    "                    out.append(c);",
    "                }",
    "            }",
    "            return out.append('\"').toString();",
    "        }",
    "        if (value instanceof Map) {",
    "            StringJoiner members = new StringJoiner(\",\", \"{\", \"}\");",
    "            for (Map.Entry<?, ?> entry : ((Map<?, ?>) value).entrySet()) {",
    "                members.add(write(String.valueOf(entry.getKey())) + \":\" + write(entry.getValue()));",
    "            }",
    "            return members.toString();",
    "        }",
    "        if (value instanceof List) {",
    "            StringJoiner items = new StringJoiner(\",\", \"[\", \"]\");",
    "            for (Object item : (List<?>) value) {",
    "                items.add(write(item));",
    "            }",
    "            return items.toString();",
    "        }",
    "        return String.valueOf(value);",
    "    }",
    "}",
];

fn java_operation(code: &mut Code, plan: &Plan, operation: &Operation) {
    let lang = SdkLanguage::Java;
    let mut args = Vec::new();
    for p in &operation.path_params {
        args.push(format!("String {}", names::param(p, lang)));
    }
    if operation.has_body {
        args.push("Map<String, Object> requestBody".into());
    }
    for q in &operation.query {
        args.push(format!(
            "{} {}",
            java_type(q.ty),
            names::param(&q.name, lang)
        ));
    }
    let returns = match (&operation.returns, plan.types) {
        (Returns::Empty, _) => "Void",
        (
            Returns::List {
                summaries: true, ..
            },
            true,
        ) => "List<StatuteSummary>",
        (Returns::List { .. }, true) => "List<Object>",
        (Returns::Data, true) => "Map<String, Object>",
        _ => "Object",
    };
    let name = names::method(&operation.id, lang);
    code.line("");
    if plan.docs && !operation.doc.is_empty() {
        code.line(format!("/** {} */", operation.doc));
    }
    let signature = if plan.async_support {
        format!(
            "public CompletableFuture<{returns}> {name}({})",
            args.join(", ")
        )
    } else {
        let returns = if returns == "Void" { "void" } else { returns };
        format!(
            "public {returns} {name}({}) throws IOException, InterruptedException",
            args.join(", ")
        )
    };
    code.open(format!("{signature} {{"));
    let path: Vec<String> = path_pieces(operation)
        .iter()
        .map(|piece| match piece {
            PathPiece::Literal(text) => format!("\"{text}\""),
            PathPiece::Param(name) => format!("encode({})", names::param(name, lang)),
        })
        .collect();
    code.line(format!("String path = {};", path.join(" + ")));
    code.line("Map<String, Object> query = new LinkedHashMap<>();");
    for q in &operation.query {
        code.line(format!(
            "query.put(\"{}\", {});",
            q.name,
            names::param(&q.name, lang)
        ));
    }
    let body = if operation.has_body {
        "requestBody"
    } else {
        "null"
    };
    let request = format!(
        "request(\"{}\", path, query, {body})",
        operation.method.upper()
    );
    let unwrap = |payload: &str| -> String {
        match &operation.returns {
            Returns::Empty => "null".to_string(),
            Returns::Raw => payload.to_string(),
            Returns::Data => format!("member({payload}, \"data\")"),
            Returns::List { field, summaries } => {
                let list =
                    format!("(List<Object>) member(member({payload}, \"data\"), \"{field}\")");
                if plan.types && *summaries {
                    format!("summaries({list})")
                } else {
                    list
                }
            }
        }
    };
    let cast = match (returns, plan.types) {
        ("Map<String, Object>", true) => "(Map<String, Object>) ",
        _ => "",
    };
    if plan.async_support {
        code.line(format!(
            "return client.sendAsync({request}, HttpResponse.BodyHandlers.ofString()).thenApply(response -> {{"
        ));
        code.depth_in();
        code.line("Object payload = check(response);");
        code.line(format!("return {cast}{};", unwrap("payload")));
        code.close("});");
    } else {
        code.line(format!(
            "HttpResponse<String> response = client.send({request}, HttpResponse.BodyHandlers.ofString());"
        ));
        code.line("Object payload = check(response);");
        if matches!(operation.returns, Returns::Empty) {
            code.line("return;");
        } else {
            code.line(format!("return {cast}{};", unwrap("payload")));
        }
    }
    code.close("}");
}

/// A Java 11+ class using only the standard library.
pub(super) fn java(plan: &Plan) -> String {
    let package: Vec<String> = plan
        .package
        .split('.')
        .map(|segment| {
            let segment: String = segment
                .chars()
                .map(|c| {
                    if c == '-' {
                        '_'
                    } else {
                        c.to_ascii_lowercase()
                    }
                })
                .collect();
            names::param(&segment, SdkLanguage::Python)
        })
        .collect();
    let mut code = Code::new("    ");
    code.line(format!("// {}", banner(plan, "Java")));
    code.line(format!("package {};", package.join(".")));
    code.line("");
    code.block(&[
        "import java.io.IOException;",
        "import java.net.URI;",
        "import java.net.URLEncoder;",
        "import java.net.http.HttpClient;",
        "import java.net.http.HttpRequest;",
        "import java.net.http.HttpResponse;",
        "import java.nio.charset.StandardCharsets;",
        "import java.util.ArrayList;",
        "import java.util.LinkedHashMap;",
        "import java.util.List;",
        "import java.util.Map;",
        "import java.util.StringJoiner;",
    ]);
    if plan.async_support {
        code.line("import java.util.concurrent.CompletableFuture;");
    }
    code.line("");
    if plan.docs {
        code.line("/** Client for the Statute Registry API. */");
    }
    code.line("@SuppressWarnings(\"unchecked\")");
    code.open("public class StatuteRegistryClient {");
    code.line(format!(
        "public static final String DEFAULT_BASE_URL = \"{}\";",
        plan.base_url
    ));
    code.line("");
    if plan.docs {
        code.line("/** An answer other than 2xx: the status and the API's error text. */");
    }
    code.open("public static class ApiException extends RuntimeException {");
    code.line("public final int status;");
    code.line("");
    code.open("public ApiException(int status, String message) {");
    code.line("super(\"HTTP \" + status + \": \" + message);");
    code.line("this.status = status;");
    code.close("}");
    code.close("}");
    if plan.types {
        code.line("");
        if plan.docs {
            code.line("/** A statute in a list answer. */");
        }
        code.open("public static final class StatuteSummary {");
        code.block(&[
            "public final String id;",
            "public final String title;",
            "public final boolean hasDiscretion;",
            "public final long preconditionCount;",
            "",
            "public StatuteSummary(String id, String title, boolean hasDiscretion, long preconditionCount) {",
            "    this.id = id;",
            "    this.title = title;",
            "    this.hasDiscretion = hasDiscretion;",
            "    this.preconditionCount = preconditionCount;",
            "}",
        ]);
        code.close("}");
    }
    code.line("");
    code.block(JAVA_JSON);
    code.line("");
    code.block(&[
        "private final String baseUrl;",
        "private final String authorization;",
        "private final HttpClient client = HttpClient.newHttpClient();",
        "",
        "public StatuteRegistryClient() {",
        "    this(DEFAULT_BASE_URL, null);",
        "}",
        "",
    ]);
    let doc = |code: &mut Code, text: &str| {
        if plan.docs {
            code.line(format!("/** {text} */"));
        }
    };
    doc(
        &mut code,
        "A client of the API at baseUrl; authorization is the full header value or null.",
    );
    code.block(&[
        "public StatuteRegistryClient(String baseUrl, String authorization) {",
        "    this.baseUrl = baseUrl.replaceAll(\"/+$\", \"\");",
        "    this.authorization = authorization;",
        "}",
        "",
    ]);
    doc(&mut code, "Sends Authorization: ApiKey key.");
    code.block(&[
        "public static StatuteRegistryClient withApiKey(String baseUrl, String key) {",
        "    return new StatuteRegistryClient(baseUrl, \"ApiKey \" + key);",
        "}",
        "",
    ]);
    doc(&mut code, "Sends Authorization: Bearer token.");
    code.block(&[
        "public static StatuteRegistryClient withBearerToken(String baseUrl, String token) {",
        "    return new StatuteRegistryClient(baseUrl, \"Bearer \" + token);",
        "}",
        "",
        "private static String encode(String value) {",
        "    return URLEncoder.encode(value, StandardCharsets.UTF_8).replace(\"+\", \"%20\");",
        "}",
        "",
        "private static Object member(Object value, String name) {",
        "    if (!(value instanceof Map)) {",
        "        throw new IllegalArgumentException(\"expected a JSON object with \" + name);",
        "    }",
        "    return ((Map<String, Object>) value).get(name);",
        "}",
        "",
        "private HttpRequest request(String method, String path, Map<String, Object> query, Object body) {",
        "    StringJoiner pairs = new StringJoiner(\"&\");",
        "    for (Map.Entry<String, Object> entry : query.entrySet()) {",
        "        if (entry.getValue() != null) {",
        "            pairs.add(encode(entry.getKey()) + \"=\" + encode(String.valueOf(entry.getValue())));",
        "        }",
        "    }",
        "    String target = baseUrl + path + (pairs.length() > 0 ? \"?\" + pairs : \"\");",
        "    HttpRequest.Builder builder = HttpRequest.newBuilder(URI.create(target)).header(\"Accept\", \"application/json\");",
        "    if (authorization != null) {",
        "        builder.header(\"Authorization\", authorization);",
        "    }",
        "    if (body == null) {",
        "        builder.method(method, HttpRequest.BodyPublishers.noBody());",
        "    } else {",
        "        builder.header(\"Content-Type\", \"application/json\");",
        "        builder.method(method, HttpRequest.BodyPublishers.ofString(Json.write(body)));",
        "    }",
        "    return builder.build();",
        "}",
        "",
        "private static Object check(HttpResponse<String> response) {",
        "    String text = response.body() == null ? \"\" : response.body();",
        "    if (response.statusCode() < 200 || response.statusCode() > 299) {",
        "        String message = text;",
        "        try {",
        "            Object error = member(Json.parse(text), \"error\");",
        "            if (error != null) {",
        "                message = String.valueOf(error);",
        "            }",
        "        } catch (RuntimeException ignored) {",
        "            message = text;",
        "        }",
        "        throw new ApiException(response.statusCode(), message);",
        "    }",
        "    return text.isEmpty() ? null : Json.parse(text);",
        "}",
    ]);
    if plan.types {
        code.block(&[
            "",
            "private static List<StatuteSummary> summaries(List<Object> items) {",
            "    List<StatuteSummary> out = new ArrayList<>();",
            "    for (Object item : items) {",
            "        Map<String, Object> m = (Map<String, Object>) item;",
            "        out.add(new StatuteSummary(String.valueOf(m.get(\"id\")), String.valueOf(m.get(\"title\")), Boolean.TRUE.equals(m.get(\"has_discretion\")), ((Number) m.getOrDefault(\"precondition_count\", 0L)).longValue()));",
            "    }",
            "    return out;",
            "}",
        ]);
    }
    for operation in &plan.operations {
        java_operation(&mut code, plan, operation);
    }
    code.close("}");
    code.finish()
}

// -------------------------------------------------------------------- C#

fn csharp_type(ty: ParamType) -> &'static str {
    match ty {
        ParamType::Str => "string?",
        ParamType::Int => "long?",
        ParamType::Number => "double?",
        ParamType::Bool => "bool?",
    }
}

fn csharp_operation(code: &mut Code, plan: &Plan, operation: &Operation) {
    let lang = SdkLanguage::CSharp;
    let mut args = Vec::new();
    for p in &operation.path_params {
        args.push(format!("string {}", names::param(p, lang)));
    }
    if operation.has_body {
        args.push("object requestBody".into());
    }
    for q in operation.query.iter().filter(|q| q.required) {
        args.push(format!(
            "{} {}",
            csharp_type(q.ty).trim_end_matches('?'),
            names::param(&q.name, lang)
        ));
    }
    for q in operation.query.iter().filter(|q| !q.required) {
        args.push(format!(
            "{} {} = null",
            csharp_type(q.ty),
            names::param(&q.name, lang)
        ));
    }
    let returns = match (&operation.returns, plan.types) {
        (Returns::Empty, _) => "",
        (
            Returns::List {
                summaries: true, ..
            },
            true,
        ) => "List<StatuteSummary>",
        _ => "JsonElement",
    };
    let base = names::method(&operation.id, lang);
    let name = if plan.async_support {
        format!("{base}Async")
    } else {
        base
    };
    let signature = match (plan.async_support, returns) {
        (true, "") => format!("public async Task {name}"),
        (true, r) => format!("public async Task<{r}> {name}"),
        (false, "") => format!("public void {name}"),
        (false, r) => format!("public {r} {name}"),
    };
    code.line("");
    if plan.docs && !operation.doc.is_empty() {
        code.line(format!("/// <summary>{}</summary>", operation.doc));
    }
    code.line(format!("{signature}({})", args.join(", ")));
    code.line("{");
    code.depth_in();
    let path: Vec<String> = path_pieces(operation)
        .iter()
        .map(|piece| match piece {
            PathPiece::Literal(text) => format!("\"{text}\""),
            PathPiece::Param(name) => {
                format!("Uri.EscapeDataString({})", names::param(name, lang))
            }
        })
        .collect();
    code.line(format!("var path = {};", path.join(" + ")));
    let query: Vec<String> = operation
        .query
        .iter()
        .map(|q| {
            let name = names::param(&q.name, lang);
            let value = match q.ty {
                ParamType::Bool => format!("{name}?.ToString().ToLowerInvariant()"),
                ParamType::Str => name,
                _ => format!("{name}?.ToString(System.Globalization.CultureInfo.InvariantCulture)"),
            };
            format!("(\"{}\", {value})", q.name)
        })
        .collect();
    code.line(format!(
        "var query = new List<(string, string?)> {{ {} }};",
        query.join(", ")
    ));
    let body = if operation.has_body {
        "requestBody"
    } else {
        "null"
    };
    let arguments = format!(
        "HttpMethod.{}, path, query, {body}",
        operation.method.pascal()
    );
    if plan.async_support {
        code.line(format!(
            "var payload = await SendAsync({arguments}).ConfigureAwait(false);"
        ));
    } else {
        code.line(format!("var payload = SendSync({arguments});"));
    }
    match &operation.returns {
        Returns::Empty => {
            code.line("_ = payload;");
        }
        Returns::Raw => {
            code.line("return payload;");
        }
        Returns::Data => {
            code.line("return payload.GetProperty(\"data\");");
        }
        Returns::List { field, summaries } => {
            if plan.types && *summaries {
                code.line(format!(
                    "return payload.GetProperty(\"data\").GetProperty(\"{field}\").Deserialize<List<StatuteSummary>>() ?? new List<StatuteSummary>();"
                ));
            } else {
                code.line(format!(
                    "return payload.GetProperty(\"data\").GetProperty(\"{field}\");"
                ));
            }
        }
    }
    code.close("}");
}

/// A C# (.NET 6+) class using only the base class library.
pub(super) fn csharp(plan: &Plan) -> String {
    let namespace: Vec<String> = plan.package.split('.').map(pascal).collect();
    // Keep the capitals of a name like "LegalisSDK".
    let namespace: Vec<String> = plan
        .package
        .split('.')
        .zip(namespace)
        .map(|(raw, converted)| {
            if raw.chars().all(|c| c.is_ascii_alphanumeric()) {
                let mut chars = raw.chars();
                chars
                    .next()
                    .map(|c| c.to_ascii_uppercase().to_string() + chars.as_str())
                    .unwrap_or(converted)
            } else {
                converted
            }
        })
        .collect();
    let mut code = Code::new("    ");
    code.line(format!("// {}", banner(plan, "C#")));
    code.line("#nullable enable");
    code.block(&[
        "using System;",
        "using System.Collections.Generic;",
        "using System.Linq;",
        "using System.Net.Http;",
        "using System.Text;",
        "using System.Text.Json;",
        "using System.Text.Json.Serialization;",
        "using System.Threading.Tasks;",
        "",
    ]);
    code.line(format!("namespace {}", namespace.join(".")));
    code.line("{");
    code.depth_in();
    if plan.docs {
        code.line(
            "/// <summary>An answer other than 2xx: the status and the API's error text.</summary>",
        );
    }
    code.line("public class ApiException : Exception");
    code.line("{");
    code.depth_in();
    code.line("public int Status { get; }");
    code.line("");
    code.line(
        "public ApiException(int status, string message) : base($\"HTTP {status}: {message}\")",
    );
    code.line("{");
    code.depth_in();
    code.line("Status = status;");
    code.close("}");
    code.close("}");
    if plan.types {
        code.line("");
        if plan.docs {
            code.line("/// <summary>A statute in a list answer.</summary>");
        }
        code.line("public sealed class StatuteSummary");
        code.line("{");
        code.depth_in();
        code.block(&[
            "[JsonPropertyName(\"id\")] public string Id { get; set; } = \"\";",
            "[JsonPropertyName(\"title\")] public string Title { get; set; } = \"\";",
            "[JsonPropertyName(\"has_discretion\")] public bool HasDiscretion { get; set; }",
            "[JsonPropertyName(\"precondition_count\")] public long PreconditionCount { get; set; }",
        ]);
        code.close("}");
    }
    code.line("");
    if plan.docs {
        code.line("/// <summary>Client for the Statute Registry API.</summary>");
    }
    code.line("public class StatuteRegistryClient");
    code.line("{");
    code.depth_in();
    code.line(format!(
        "public const string DefaultBaseUrl = \"{}\";",
        plan.base_url
    ));
    code.block(&[
        "private readonly string baseUrl;",
        "private readonly string? authorization;",
        "private readonly HttpClient client;",
        "",
    ]);
    if plan.docs {
        code.line("/// <summary>A client of the API at baseUrl; authorization is the full header value (\"ApiKey key\" or \"Bearer token\") or null.</summary>");
    }
    code.block(&[
        "public StatuteRegistryClient(string baseUrl = DefaultBaseUrl, string? authorization = null, HttpClient? client = null)",
        "{",
        "    this.baseUrl = baseUrl.TrimEnd('/');",
        "    this.authorization = authorization;",
        "    this.client = client ?? new HttpClient();",
        "}",
        "",
        "private HttpRequestMessage Build(HttpMethod method, string path, List<(string, string?)> query, object? body)",
        "{",
        "    var pairs = query.Where(p => p.Item2 != null).Select(p => Uri.EscapeDataString(p.Item1) + \"=\" + Uri.EscapeDataString(p.Item2!));",
        "    var encoded = string.Join(\"&\", pairs);",
        "    var request = new HttpRequestMessage(method, baseUrl + path + (encoded.Length > 0 ? \"?\" + encoded : \"\"));",
        "    request.Headers.TryAddWithoutValidation(\"Accept\", \"application/json\");",
        "    if (authorization != null)",
        "    {",
        "        request.Headers.TryAddWithoutValidation(\"Authorization\", authorization);",
        "    }",
        "    if (body != null)",
        "    {",
        "        request.Content = new StringContent(JsonSerializer.Serialize(body), Encoding.UTF8, \"application/json\");",
        "    }",
        "    return request;",
        "}",
        "",
        "private static JsonElement Check(int status, string text)",
        "{",
        "    if (status < 200 || status > 299)",
        "    {",
        "        var message = text;",
        "        try",
        "        {",
        "            using var document = JsonDocument.Parse(text);",
        "            if (document.RootElement.ValueKind == JsonValueKind.Object && document.RootElement.TryGetProperty(\"error\", out var error))",
        "            {",
        "                message = error.ToString();",
        "            }",
        "        }",
        "        catch (JsonException)",
        "        {",
        "            message = text;",
        "        }",
        "        throw new ApiException(status, message);",
        "    }",
        "    if (text.Length == 0)",
        "    {",
        "        return default;",
        "    }",
        "    using var parsed = JsonDocument.Parse(text);",
        "    return parsed.RootElement.Clone();",
        "}",
    ]);
    if plan.async_support {
        code.block(&[
            "",
            "private async Task<JsonElement> SendAsync(HttpMethod method, string path, List<(string, string?)> query, object? body)",
            "{",
            "    using var request = Build(method, path, query, body);",
            "    using var response = await client.SendAsync(request).ConfigureAwait(false);",
            "    var text = await response.Content.ReadAsStringAsync().ConfigureAwait(false);",
            "    return Check((int)response.StatusCode, text);",
            "}",
        ]);
    } else {
        code.block(&[
            "",
            "private JsonElement SendSync(HttpMethod method, string path, List<(string, string?)> query, object? body)",
            "{",
            "    using var request = Build(method, path, query, body);",
            "    using var response = client.Send(request);",
            "    using var reader = new System.IO.StreamReader(response.Content.ReadAsStream());",
            "    return Check((int)response.StatusCode, reader.ReadToEnd());",
            "}",
        ]);
    }
    for operation in &plan.operations {
        csharp_operation(&mut code, plan, operation);
    }
    code.close("}");
    code.close("}");
    code.finish()
}
