//! Python, JavaScript / TypeScript and Ruby clients.

use super::names::{self, pascal};
use super::spec::{Operation, ParamType, Returns};
use super::writer::{Code, PathPiece, banner, path_pieces};
use super::{Plan, SdkLanguage};

// ---------------------------------------------------------------- Python

fn python_type(ty: ParamType) -> &'static str {
    match ty {
        ParamType::Str => "str",
        ParamType::Int => "int",
        ParamType::Number => "float",
        ParamType::Bool => "bool",
    }
}

fn python_returns(returns: &Returns) -> &'static str {
    match returns {
        Returns::Empty => "None",
        Returns::Raw => "Any",
        Returns::Data => "Dict[str, Any]",
        Returns::List {
            summaries: true, ..
        } => "List[StatuteSummary]",
        Returns::List { .. } => "List[Any]",
    }
}

fn python_path(operation: &Operation) -> String {
    path_pieces(operation)
        .iter()
        .map(|piece| match piece {
            PathPiece::Literal(text) => format!("\"{text}\""),
            PathPiece::Param(name) => format!(
                "urllib.parse.quote(str({}), safe=\"\")",
                names::param(name, SdkLanguage::Python)
            ),
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

fn python_operation(code: &mut Code, plan: &Plan, operation: &Operation) {
    let lang = SdkLanguage::Python;
    let mut args = vec!["self".to_string()];
    let typed = |name: String, ty: &str, default: Option<&str>| -> String {
        match (plan.types, default) {
            (true, Some(d)) => format!("{name}: {ty} = {d}"),
            (true, None) => format!("{name}: {ty}"),
            (false, Some(d)) => format!("{name}={d}"),
            (false, None) => name,
        }
    };
    for name in &operation.path_params {
        args.push(typed(names::param(name, lang), "str", None));
    }
    if operation.has_body {
        args.push(typed("request_body".into(), "Dict[str, Any]", None));
    }
    for q in operation.query.iter().filter(|q| q.required) {
        args.push(typed(names::param(&q.name, lang), python_type(q.ty), None));
    }
    for q in operation.query.iter().filter(|q| !q.required) {
        let ty = format!("Optional[{}]", python_type(q.ty));
        args.push(typed(names::param(&q.name, lang), &ty, Some("None")));
    }
    let returns = if plan.types {
        format!(" -> {}", python_returns(&operation.returns))
    } else {
        String::new()
    };
    let prefix = if plan.async_support {
        "async def"
    } else {
        "def"
    };
    code.line("");
    code.open(format!(
        "{prefix} {}({}){returns}:",
        names::method(&operation.id, lang),
        args.join(", ")
    ));
    if plan.docs && !operation.doc.is_empty() {
        code.line(format!("\"\"\"{}\"\"\"", operation.doc));
    }
    code.line(format!("path = {}", python_path(operation)));
    let query: Vec<String> = operation
        .query
        .iter()
        .map(|q| format!("\"{}\": {}", q.name, names::param(&q.name, lang)))
        .collect();
    code.line(format!("query = {{{}}}", query.join(", ")));
    let body = if operation.has_body {
        "request_body"
    } else {
        "None"
    };
    let call = format!("\"{}\", path, query, {body}", operation.method.upper());
    if plan.async_support {
        code.line(format!(
            "payload = await asyncio.to_thread(self._send, {call})"
        ));
    } else {
        code.line(format!("payload = self._send({call})"));
    }
    match &operation.returns {
        Returns::Empty => code.line("return None"),
        Returns::Raw => code.line("return payload"),
        Returns::Data => code.line("return payload[\"data\"]"),
        Returns::List { field, .. } => code.line(format!("return payload[\"data\"][\"{field}\"]")),
    };
    code.close("");
}

/// A Python 3.9+ module using only the standard library.
pub(super) fn python(plan: &Plan) -> String {
    let mut code = Code::new("    ");
    code.line(format!("# {}", banner(plan, "Python")));
    if plan.docs {
        code.line("\"\"\"Client for the statute operations of the Legalis-RS API.\"\"\"");
    }
    code.line("");
    if plan.async_support {
        code.line("import asyncio");
    }
    code.block(&[
        "import json",
        "import urllib.error",
        "import urllib.parse",
        "import urllib.request",
    ]);
    if plan.types {
        code.line("from typing import Any, Dict, List, Optional, TypedDict");
    }
    code.line("");
    code.line(format!("DEFAULT_BASE_URL = \"{}\"", plan.base_url));
    if plan.types {
        code.line("");
        code.line("");
        code.open("class StatuteSummary(TypedDict):");
        if plan.docs {
            code.line("\"\"\"A statute in a list answer.\"\"\"");
        }
        code.block(&[
            "id: str",
            "title: str",
            "has_discretion: bool",
            "precondition_count: int",
        ]);
        code.close("");
    }
    code.line("");
    code.line("");
    code.open("def _format(value):");
    code.block(&[
        "if isinstance(value, bool):",
        "    return \"true\" if value else \"false\"",
        "return str(value)",
    ]);
    code.close("");
    code.line("");
    code.line("");
    code.open("class ApiError(Exception):");
    if plan.docs {
        code.line("\"\"\"An answer other than 2xx: the status and the API's error text.\"\"\"");
    }
    code.line("");
    code.open("def __init__(self, status, message):");
    code.block(&[
        "super().__init__(f\"HTTP {status}: {message}\")",
        "self.status = status",
        "self.message = message",
    ]);
    code.close("");
    code.close("");
    code.line("");
    code.line("");
    code.open("class StatuteRegistryClient:");
    if plan.docs {
        code.line("\"\"\"Client for the Statute Registry API.\"\"\"");
    }
    code.line("");
    code.open(
        "def __init__(self, base_url=DEFAULT_BASE_URL, api_key=None, bearer_token=None, timeout=30.0):",
    );
    code.block(&[
        "self.base_url = base_url.rstrip(\"/\")",
        "self.api_key = api_key",
        "self.bearer_token = bearer_token",
        "self.timeout = timeout",
    ]);
    code.close("");
    code.line("");
    code.open("def _send(self, method, path, query, body):");
    code.block(&[
        "url = self.base_url + path",
        "pairs = [(key, _format(value)) for key, value in query.items() if value is not None]",
        "if pairs:",
        "    url += \"?\" + urllib.parse.urlencode(pairs)",
        "headers = {\"Accept\": \"application/json\"}",
        "if self.api_key is not None:",
        "    headers[\"Authorization\"] = \"ApiKey \" + self.api_key",
        "elif self.bearer_token is not None:",
        "    headers[\"Authorization\"] = \"Bearer \" + self.bearer_token",
        "data = None",
        "if body is not None:",
        "    data = json.dumps(body).encode(\"utf-8\")",
        "    headers[\"Content-Type\"] = \"application/json\"",
        "request = urllib.request.Request(url, data=data, headers=headers, method=method)",
        "try:",
        "    with urllib.request.urlopen(request, timeout=self.timeout) as response:",
        "        raw = response.read()",
        "except urllib.error.HTTPError as error:",
        "    text = error.read().decode(\"utf-8\", \"replace\")",
        "    try:",
        "        message = json.loads(text).get(\"error\", text)",
        "    except (ValueError, AttributeError):",
        "        message = text",
        "    raise ApiError(error.code, message) from None",
        "return json.loads(raw) if raw else None",
    ]);
    code.close("");
    for operation in &plan.operations {
        python_operation(&mut code, plan, operation);
    }
    code.close("");
    code.finish()
}

// ------------------------------------------------- JavaScript / TypeScript

fn ts_type(ty: ParamType) -> &'static str {
    match ty {
        ParamType::Str => "string",
        ParamType::Int | ParamType::Number => "number",
        ParamType::Bool => "boolean",
    }
}

fn ts_returns(plan: &Plan, returns: &Returns) -> &'static str {
    match (plan.types, returns) {
        (_, Returns::Empty) => "void",
        (true, Returns::Data) => "Record<string, unknown>",
        (
            true,
            Returns::List {
                summaries: true, ..
            },
        ) => "StatuteSummary[]",
        (true, Returns::List { .. }) => "unknown[]",
        _ => "any",
    }
}

fn js_path(operation: &Operation) -> String {
    path_pieces(operation)
        .iter()
        .map(|piece| match piece {
            PathPiece::Literal(text) => format!("\"{text}\""),
            PathPiece::Param(name) => format!(
                "encodeURIComponent(String({}))",
                names::param(name, SdkLanguage::JavaScript)
            ),
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

fn js_operation(code: &mut Code, plan: &Plan, operation: &Operation, ts: bool) {
    let lang = SdkLanguage::JavaScript;
    let mut args = Vec::new();
    let arg = |name: String, ty: String, optional: bool| -> String {
        match (ts, optional) {
            (true, true) => format!("{name}?: {ty}"),
            (true, false) => format!("{name}: {ty}"),
            (false, _) => name,
        }
    };
    for name in &operation.path_params {
        args.push(arg(names::param(name, lang), "string".into(), false));
    }
    if operation.has_body {
        let ty = if plan.types {
            "Record<string, unknown>"
        } else {
            "any"
        };
        args.push(arg("requestBody".into(), ty.into(), false));
    }
    for q in operation.query.iter().filter(|q| q.required) {
        args.push(arg(
            names::param(&q.name, lang),
            ts_type(q.ty).into(),
            false,
        ));
    }
    for q in operation.query.iter().filter(|q| !q.required) {
        args.push(arg(names::param(&q.name, lang), ts_type(q.ty).into(), true));
    }
    let returns = if ts {
        format!(": Promise<{}>", ts_returns(plan, &operation.returns))
    } else {
        String::new()
    };
    let name = names::method(&operation.id, lang);
    code.line("");
    if plan.docs && !operation.doc.is_empty() {
        code.line(format!("/** {} */", operation.doc));
    }
    let query: Vec<String> = operation
        .query
        .iter()
        .map(|q| format!("\"{}\": {}", q.name, names::param(&q.name, lang)))
        .collect();
    let body = if operation.has_body {
        "requestBody"
    } else {
        "undefined"
    };
    let call = format!(
        "this._send(\"{}\", {}, {{ {} }}, {body})",
        operation.method.upper(),
        js_path(operation),
        query.join(", ")
    );
    let unwrap = match &operation.returns {
        Returns::Empty => "undefined".to_string(),
        Returns::Raw => "payload".to_string(),
        Returns::Data => "payload.data".to_string(),
        Returns::List { field, .. } => format!("payload.data.{field}"),
    };
    if plan.async_support {
        code.open(format!("async {name}({}){returns} {{", args.join(", ")));
        if matches!(operation.returns, Returns::Empty) {
            code.line(format!("await {call};"));
        } else {
            code.line(format!("const payload = await {call};"));
            code.line(format!("return {unwrap};"));
        }
    } else {
        code.open(format!("{name}({}){returns} {{", args.join(", ")));
        let param = if ts { "(payload: any)" } else { "(payload)" };
        let param = if matches!(operation.returns, Returns::Empty) {
            "()"
        } else {
            param
        };
        code.line(format!("return {call}.then({param} => {unwrap});"));
    }
    code.close("}");
}

/// A JavaScript (CommonJS, Node 18+ / browsers with `fetch`) or
/// TypeScript (ES module) client.
pub(super) fn javascript(plan: &Plan, ts: bool) -> String {
    let language = if ts { "TypeScript" } else { "JavaScript" };
    let export = if ts { "export " } else { "" };
    let mut code = Code::new("  ");
    code.line(format!("// {}", banner(plan, language)));
    if !ts {
        code.line("\"use strict\";");
    }
    code.line("");
    code.line(format!(
        "{export}const DEFAULT_BASE_URL = \"{}\";",
        plan.base_url
    ));
    if ts {
        code.line("");
        if plan.types {
            if plan.docs {
                code.line("/** A statute in a list answer. */");
            }
            code.open("export interface StatuteSummary {");
            code.block(&[
                "id: string;",
                "title: string;",
                "has_discretion: boolean;",
                "precondition_count: number;",
            ]);
            code.close("}");
            code.line("");
            code.line("/** A full statute (its JSON form). */");
            code.line("export type Statute = Record<string, unknown>;");
            code.line("");
        }
        code.open("export interface ClientOptions {");
        code.block(&[
            "baseUrl?: string;",
            "apiKey?: string;",
            "bearerToken?: string;",
        ]);
        code.close("}");
        code.line("");
        code.line("type QueryValue = string | number | boolean | undefined;");
    }
    code.line("");
    if plan.docs {
        code.line("/** An answer other than 2xx: the status and the API's error text. */");
    }
    code.open(format!("{export}class ApiError extends Error {{"));
    if ts {
        code.line("readonly status: number;");
        code.line("readonly apiMessage: string;");
        code.line("");
        code.open("constructor(status: number, message: string) {");
    } else {
        code.open("constructor(status, message) {");
    }
    code.block(&[
        "super(`HTTP ${status}: ${message}`);",
        "this.status = status;",
        "this.apiMessage = message;",
    ]);
    code.close("}");
    code.close("}");
    code.line("");
    if plan.docs {
        code.line("/** Client for the Statute Registry API. */");
    }
    code.open(format!("{export}class StatuteRegistryClient {{"));
    if ts {
        code.block(&[
            "private readonly baseUrl: string;",
            "private readonly apiKey?: string;",
            "private readonly bearerToken?: string;",
            "",
        ]);
        code.open("constructor(options: ClientOptions = {}) {");
    } else {
        code.open("constructor(options = {}) {");
    }
    code.block(&[
        "this.baseUrl = (options.baseUrl || DEFAULT_BASE_URL).replace(/\\/+$/, \"\");",
        "this.apiKey = options.apiKey;",
        "this.bearerToken = options.bearerToken;",
    ]);
    code.close("}");
    code.line("");
    if ts {
        code.open(
            "private _send(method: string, path: string, query: Record<string, QueryValue>, body: unknown): Promise<any> {",
        );
    } else {
        code.open("_send(method, path, query, body) {");
    }
    code.line("let url = this.baseUrl + path;");
    code.line("const params = new URLSearchParams();");
    code.open("for (const [key, value] of Object.entries(query)) {");
    code.open("if (value !== undefined && value !== null) {");
    code.line("params.append(key, String(value));");
    code.close("}");
    code.close("}");
    code.line("const encoded = params.toString();");
    code.open("if (encoded) {");
    code.line("url += \"?\" + encoded;");
    code.close("}");
    if ts {
        code.line("const headers: Record<string, string> = { Accept: \"application/json\" };");
    } else {
        code.line("const headers = { Accept: \"application/json\" };");
    }
    code.open("if (this.apiKey) {");
    code.line("headers.Authorization = \"ApiKey \" + this.apiKey;");
    code.reopen("} else if (this.bearerToken) {");
    code.line("headers.Authorization = \"Bearer \" + this.bearerToken;");
    code.close("}");
    if ts {
        code.line("const init: { method: string; headers: Record<string, string>; body?: string } = { method, headers };");
    } else {
        code.line("const init = { method, headers };");
    }
    code.open("if (body !== undefined) {");
    code.line("headers[\"Content-Type\"] = \"application/json\";");
    code.line("init.body = JSON.stringify(body);");
    code.close("}");
    code.open("return fetch(url, init).then((response) =>");
    code.open("response.text().then((text) => {");
    code.open("if (!response.ok) {");
    code.line("let message = text;");
    code.open("try {");
    code.line("message = JSON.parse(text).error || text;");
    code.reopen("} catch (_ignored) {");
    code.line("message = text;");
    code.close("}");
    code.line("throw new ApiError(response.status, message);");
    code.close("}");
    code.line("return text ? JSON.parse(text) : null;");
    code.close("})");
    code.close(");");
    code.close("}");
    for operation in &plan.operations {
        js_operation(&mut code, plan, operation, ts);
    }
    code.close("}");
    if !ts {
        code.line("");
        code.line("module.exports = { ApiError, DEFAULT_BASE_URL, StatuteRegistryClient };");
    }
    code.finish()
}

// ------------------------------------------------------------------ Ruby

fn ruby_path(operation: &Operation) -> String {
    path_pieces(operation)
        .iter()
        .map(|piece| match piece {
            PathPiece::Literal(text) => format!("'{text}'"),
            PathPiece::Param(name) => {
                format!("escape_segment({})", names::param(name, SdkLanguage::Ruby))
            }
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

fn ruby_operation(code: &mut Code, plan: &Plan, operation: &Operation) {
    let lang = SdkLanguage::Ruby;
    let mut args: Vec<String> = operation
        .path_params
        .iter()
        .map(|p| names::param(p, lang))
        .collect();
    if operation.has_body {
        args.push("request_body".into());
    }
    for q in &operation.query {
        let name = names::param(&q.name, lang);
        args.push(if q.required {
            format!("{name}:")
        } else {
            format!("{name}: nil")
        });
    }
    let call_args: Vec<String> = operation
        .path_params
        .iter()
        .map(|p| names::param(p, lang))
        .chain(operation.has_body.then(|| "request_body".to_string()))
        .chain(operation.query.iter().map(|q| {
            let name = names::param(&q.name, lang);
            format!("{name}: {name}")
        }))
        .collect();
    let name = names::method(&operation.id, lang);
    code.line("");
    if plan.docs && !operation.doc.is_empty() {
        code.line(format!("# {}", operation.doc));
    }
    code.open(format!("def {name}({})", args.join(", ")));
    let query: Vec<String> = operation
        .query
        .iter()
        .map(|q| format!("'{}' => {}", q.name, names::param(&q.name, lang)))
        .collect();
    let body = if operation.has_body {
        "request_body"
    } else {
        "nil"
    };
    code.line(format!(
        "payload = send_request('{}', {}, {{ {} }}, {body})",
        operation.method.upper(),
        ruby_path(operation),
        query.join(", ")
    ));
    match &operation.returns {
        Returns::Empty => {
            code.line("nil");
        }
        Returns::Raw => {
            code.line("payload");
        }
        Returns::Data => {
            code.line("payload['data']");
        }
        Returns::List { field, summaries } => {
            if plan.types && *summaries {
                code.line(format!(
                    "payload['data']['{field}'].map {{ |item| StatuteSummary.from_json(item) }}"
                ));
            } else {
                code.line(format!("payload['data']['{field}']"));
            }
        }
    }
    code.close("end");
    if plan.async_support {
        code.line("");
        if plan.docs {
            code.line(format!(
                "# As {name}, on a new thread; the thread's value is the result."
            ));
        }
        code.open(format!("def {name}_async({})", args.join(", ")));
        code.line(format!("Thread.new {{ {name}({}) }}", call_args.join(", ")));
        code.close("end");
    }
}

/// A Ruby module using only the standard library.
pub(super) fn ruby(plan: &Plan) -> String {
    let module = pascal(&plan.package)
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>();
    // Keep the capitals of a name like "LegalisSDK".
    let module = if plan.package.chars().all(|c| c.is_ascii_alphanumeric()) {
        let mut chars = plan.package.chars();
        chars
            .next()
            .map(|c| c.to_ascii_uppercase().to_string() + chars.as_str())
            .unwrap_or(module)
    } else {
        module
    };
    let mut code = Code::new("  ");
    code.line(format!("# {}", banner(plan, "Ruby")));
    code.block(&["require 'json'", "require 'net/http'", "require 'uri'", ""]);
    code.open(format!("module {module}"));
    code.line(format!("DEFAULT_BASE_URL = '{}'", plan.base_url));
    if plan.types {
        code.line("");
        if plan.docs {
            code.line("# A statute in a list answer.");
        }
        code.open("StatuteSummary = Struct.new(:id, :title, :has_discretion, :precondition_count, keyword_init: true) do");
        code.open("def self.from_json(item)");
        code.line("new(id: item['id'], title: item['title'], has_discretion: item['has_discretion'], precondition_count: item['precondition_count'])");
        code.close("end");
        code.close("end");
    }
    code.line("");
    if plan.docs {
        code.line("# An answer other than 2xx: the status and the API's error text.");
    }
    code.open("class ApiError < StandardError");
    code.line("attr_reader :status, :api_message");
    code.line("");
    code.open("def initialize(status, message)");
    code.block(&[
        "super(\"HTTP #{status}: #{message}\")",
        "@status = status",
        "@api_message = message",
    ]);
    code.close("end");
    code.close("end");
    code.line("");
    if plan.docs {
        code.line("# Client for the Statute Registry API.");
    }
    code.open("class StatuteRegistryClient");
    code.line("attr_reader :base_url");
    code.line("");
    code.open("def initialize(base_url: DEFAULT_BASE_URL, api_key: nil, bearer_token: nil)");
    code.block(&[
        "@base_url = base_url.sub(%r{/+\\z}, '')",
        "@api_key = api_key",
        "@bearer_token = bearer_token",
    ]);
    code.close("end");
    for operation in &plan.operations {
        ruby_operation(&mut code, plan, operation);
    }
    code.line("");
    code.line("private");
    code.line("");
    code.open("def escape_segment(value)");
    code.line("URI.encode_www_form_component(value.to_s).gsub('+', '%20')");
    code.close("end");
    code.line("");
    code.open("def send_request(method, path, query, body)");
    code.line("uri = URI(@base_url + path)");
    code.line("pairs = query.reject { |_key, value| value.nil? }");
    code.line("uri.query = URI.encode_www_form(pairs) unless pairs.empty?");
    code.line("request = Net::HTTPGenericRequest.new(method, !body.nil?, true, uri)");
    code.line("request['Accept'] = 'application/json'");
    code.open("if @api_key");
    code.line("request['Authorization'] = \"ApiKey #{@api_key}\"");
    code.reopen("elsif @bearer_token");
    code.line("request['Authorization'] = \"Bearer #{@bearer_token}\"");
    code.close("end");
    code.open("unless body.nil?");
    code.line("request['Content-Type'] = 'application/json'");
    code.line("request.body = JSON.generate(body)");
    code.close("end");
    code.open(
        "response = Net::HTTP.start(uri.host, uri.port, use_ssl: uri.scheme == 'https') do |http|",
    );
    code.line("http.request(request)");
    code.close("end");
    code.line("text = response.body.to_s");
    code.open("unless response.is_a?(Net::HTTPSuccess)");
    code.open("message = begin");
    code.line("JSON.parse(text).fetch('error', text)");
    code.reopen("rescue JSON::ParserError, TypeError, NoMethodError");
    code.line("text");
    code.close("end");
    code.line("raise ApiError.new(response.code.to_i, message)");
    code.close("end");
    code.line("text.empty? ? nil : JSON.parse(text)");
    code.close("end");
    code.close("end");
    code.close("end");
    code.finish()
}
