//! Import local OpenAPI documents while retaining the complete generic document for future contract views.
use serde_json::Value;

use crate::{
    exchange::ImportError,
    model::{Auth, Body, Environment, Folder, KeyValue, Project, Request},
};

pub(crate) const METHODS: [&str; 8] = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];

fn parse(text: &str) -> Result<(Value, &'static str), ImportError> {
    match serde_json::from_str(text) {
        Ok(value) => Ok((value, "json")),
        Err(_) => serde_yaml_ng::from_str(text)
            .map(|value| (value, "yaml"))
            .map_err(|e| ImportError::Invalid(e.to_string())),
    }
}

fn string(v: Option<&Value>) -> &str {
    v.and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn safe_parameter_name(name: &str) -> bool {
    !name.is_empty()
        && !name.trim().is_empty()
        && name == name.trim()
        && !name.starts_with('$')
        && !name.contains("{{")
        && !name.contains("}}")
        && !name.chars().any(char::is_control)
}

fn example(parameter: &Value) -> String {
    let value = parameter
        .get("example")
        .or_else(|| parameter.pointer("/schema/example"))
        .or_else(|| parameter.pointer("/schema/default"))
        .and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Null | Value::Object(_) | Value::Array(_) => None,
            other => Some(other.to_string()),
        })
        .unwrap_or_default();
    // Request fields are template expressions. Do not turn untrusted OpenAPI examples into executable expressions.
    if value.contains("{{") { String::new() } else { value }
}

fn operation_name(operation: &Value, method: &str, path: &str) -> String {
    let summary = string(operation.get("summary"));
    if !summary.is_empty() {
        return summary.to_owned();
    }
    let id = string(operation.get("operationId"));
    if !id.is_empty() {
        return id.to_owned();
    }
    format!("{} {path}", method.to_ascii_uppercase())
}

fn path_parameters(path_item: &Value, operation: &Value) -> Vec<Value> {
    let mut params = path_item
        .get("parameters")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(own) = operation.get("parameters").and_then(Value::as_array) {
        for parameter in own {
            if let (Some(name), Some(location)) = (parameter.get("name"), parameter.get("in")) {
                params.retain(|p| p.get("name") != Some(name) || p.get("in") != Some(location));
            }
            params.push(parameter.clone());
        }
    }
    params
}

/// One route of a contract. `pointer` is what cases are bound to.
pub struct Operation<'a> {
    pub pointer: String,
    pub method: &'static str,
    pub path: &'a str,
    /// The first tag; "" when untagged.
    pub tag: &'a str,
    pub value: &'a Value,
    pub path_item: &'a Value,
}

/// Every operation, grouped by first tag in order of first appearance, untagged ones last.
pub fn operations(document: &Value) -> Vec<Operation<'_>> {
    let mut out = vec![];
    let paths = document.get("paths").and_then(Value::as_object);
    for (path, path_item) in paths.into_iter().flatten() {
        for method in METHODS {
            let Some(value) = path_item.get(method) else { continue };
            out.push(Operation {
                pointer: format!("/paths/{}/{method}", path.replace('~', "~0").replace('/', "~1")),
                method,
                path,
                tag: string(value.pointer("/tags/0")),
                value,
                path_item,
            });
        }
    }
    let mut tags: Vec<&str> = vec![];
    for operation in &out {
        if !tags.contains(&operation.tag) {
            tags.push(operation.tag);
        }
    }
    out.sort_by_key(|o| (o.tag.is_empty(), tags.iter().position(|t| *t == o.tag)));
    out
}

/// What the app shows for one operation: (section, text). Sections: 0 title and description, 1 parameters,
/// 2 request body, 3 responses, 4 security, 5 servers, 6 references that are not loaded.
pub fn docs(document: &Value, pointer: &str) -> Vec<(i32, String)> {
    let Some(operation) = operations(document).into_iter().find(|o| o.pointer == pointer) else {
        return vec![];
    };
    let value = operation.value;
    let pretty = |v: &Value| serde_json::to_string_pretty(v).unwrap_or_default();
    let mut out = vec![];
    // The summary only: the description is Markdown, which the caller renders itself.
    let summary = string(value.get("summary"));
    if !summary.is_empty() {
        out.push((0, summary.to_owned()));
    }
    let parameters: Vec<String> = path_parameters(operation.path_item, value)
        .iter()
        .map(|p| {
            if p.get("$ref").is_some() {
                return string(p.get("$ref")).to_owned();
            }
            let required = p.get("required").and_then(Value::as_bool) == Some(true);
            let mut line = format!(
                "{}{}  ({})",
                string(p.get("name")),
                if required { " *" } else { "" },
                string(p.get("in"))
            );
            if !string(p.get("description")).is_empty() {
                line = format!("{line}  {}", string(p.get("description")));
            }
            if let Some(example) = p.get("example") {
                line = format!("{line}  = {example}");
            }
            line
        })
        .collect();
    if !parameters.is_empty() {
        out.push((1, parameters.join("\n")));
    }
    if let Some(body) = value.get("requestBody") {
        out.push((2, pretty(body)));
    }
    if let Some(responses) = value.get("responses").and_then(Value::as_object) {
        let text: Vec<String> = responses
            .iter()
            .map(|(code, response)| {
                let mut text = format!("{code}  {}", string(response.get("description")));
                for key in ["$ref", "headers", "content"] {
                    if let Some(v) = response.get(key) {
                        text = format!("{text}\n{}", pretty(v));
                    }
                }
                text
            })
            .collect();
        out.push((3, text.join("\n\n")));
    }
    if let Some(security) = value.get("security").or_else(|| document.get("security")) {
        out.push((4, pretty(security)));
    }
    let servers = value
        .get("servers")
        .or_else(|| operation.path_item.get("servers"))
        .or_else(|| document.get("servers"))
        .and_then(Value::as_array);
    let urls: Vec<&str> = servers
        .into_iter()
        .flatten()
        .map(|s| string(s.get("url")))
        .filter(|url| !url.is_empty())
        .collect();
    if !urls.is_empty() {
        out.push((5, urls.join("\n")));
    }
    let mut references = vec![];
    crate::openapi_html::refs(value, &mut references);
    references.retain(|r| !r.starts_with("#/"));
    references.sort();
    references.dedup();
    if !references.is_empty() {
        out.push((6, references.join("\n")));
    }
    out
}

/// Parses one OpenAPI 3.0.x or 3.1.x document. Unknown fields and schemas remain in `Project::openapi`.
pub fn import(text: &str) -> Result<(Project, usize, usize, usize), ImportError> {
    let (document, source_format) = parse(text)?;
    let version = string(document.get("openapi"));
    if !(version.starts_with("3.0.") || version.starts_with("3.1.")) {
        return if !version.is_empty() {
            Err(ImportError::UnsupportedOpenApi(version.to_owned()))
        } else {
            Err(ImportError::NotAProject)
        };
    }
    let info = document
        .get("info")
        .and_then(Value::as_object)
        .ok_or(ImportError::NotAProject)?;
    let title = string(info.get("title"));
    if title.is_empty() {
        return Err(ImportError::NotAProject);
    }
    let mut project = Project::new(title);
    project.openapi = Some(document.clone());
    project.openapi_source = text.to_owned();
    project.openapi_format = source_format.into();
    if document.get("paths").and_then(Value::as_object).is_none() {
        return Err(ImportError::NotAProject);
    }
    for operation in operations(&document) {
        let request = case(&project, &document, &operation);
        project.requests.push(request);
    }
    if project.requests.is_empty() {
        return Err(ImportError::NotAProject);
    }
    if project.requests.iter().any(|r| r.openapi_server_required) {
        project.environments.push(Environment {
            name: "OpenAPI".into(),
            values: serde_json::json!({"_openapi_server": null}),
            ..Environment::default()
        });
        project.active_env = "OpenAPI".into();
    }
    // Exclusive counts: ready, needs values, cannot send.
    let mut counts = [0; 3];
    for request in &project.requests {
        let reasons = readiness(&project, &[], request);
        counts[if reasons.iter().any(Reason::blocks) {
            2
        } else {
            usize::from(!reasons.is_empty())
        }] += 1;
    }
    Ok((project, counts[0], counts[1], counts[2]))
}

/// Adds one more case of an operation to the project's own requests; returns its index.
pub fn add_case(project: &mut Project, pointer: &str) -> Option<usize> {
    let document = project.openapi.as_ref()?;
    let operation = operations(document).into_iter().find(|o| o.pointer == pointer)?;
    let request = case(project, document, &operation);
    project.requests.push(request);
    Some(project.requests.len() - 1)
}

/// A new case of `operation`, seeded with the contract's examples. Apply also compares two of these.
pub(crate) fn case(project: &Project, document: &Value, operation: &Operation) -> Request {
    let &Operation {
        method,
        path,
        value: spec,
        path_item,
        ..
    } = operation;
    let server_spec = spec
        .pointer("/servers/0")
        .or_else(|| path_item.pointer("/servers/0"))
        .or_else(|| document.pointer("/servers/0"));
    let server = string(server_spec.and_then(|v| v.get("url")));
    let server_required = !server.starts_with("http://") && !server.starts_with("https://");
    let mut url = if server_required {
        let relative = server.trim_matches('/');
        if relative.is_empty() {
            format!("{{{{_openapi_server}}}}{path}")
        } else {
            format!("{{{{_openapi_server}}}}/{relative}{path}")
        }
    } else {
        format!("{}{}", server.trim_end_matches('/'), path)
    };
    let mut query = Vec::new();
    let mut headers = Vec::new();
    let mut path_parameter_names = Vec::new();
    let mut path_values = Vec::new();
    for parameter in path_parameters(path_item, spec) {
        let name = string(parameter.get("name"));
        let value = example(&parameter);
        let pair = |value| KeyValue {
            key: name.to_owned(),
            value,
            description: string(parameter.get("description")).into(),
            enabled: true,
        };
        match string(parameter.get("in")) {
            "path" if !name.is_empty() => {
                url = url.replace(&format!("{{{name}}}"), &format!("{{{{{name}}}}}"));
                path_parameter_names.push(name.to_owned());
                if !value.is_empty() {
                    path_values.push(pair(value));
                }
            }
            "query" if !name.is_empty() => query.push(pair(value)),
            "header" if !name.is_empty() => headers.push(pair(value)),
            _ => {}
        }
    }
    // `$response('name', …)` finds requests by name, so a new case must not share one.
    let base = operation_name(spec, method, path);
    let mut name = base.clone();
    let mut suffix = 2;
    let nested = project.folders.iter().flat_map(|folder| &folder.requests);
    let taken: std::collections::HashSet<&str> = project.requests.iter().chain(nested).map(|r| &*r.name).collect();
    while taken.contains(name.as_str()) {
        name = format!("{base} ({suffix})");
        suffix += 1;
    }
    Request {
        name,
        method: method.to_ascii_uppercase(),
        url,
        query,
        headers,
        openapi_operation: Some(operation.pointer.clone()),
        openapi_path_parameters: path_parameter_names,
        openapi_path_values: path_values,
        openapi_server_required: server_required,
        ..Request::default()
    }
}

/// The contract as `format` ("json" or "yaml"): the original text while it is untouched and already in that format.
pub fn export(project: &Project, format: &str) -> Option<String> {
    let document = project.openapi.as_ref()?;
    if project.openapi_format == format && !project.openapi_source.is_empty() {
        return Some(project.openapi_source.clone());
    }
    write(document, format)
}

pub(crate) fn write(document: &Value, format: &str) -> Option<String> {
    let json = serde_json::to_string_pretty(document).ok()?;
    // JSON is valid YAML, and the only output that keeps every digit of a number YAML cannot hold.
    Some(match format {
        "yaml" => yaml(document)
            .and_then(|v| serde_yaml_ng::to_string(&v).ok())
            .unwrap_or(json),
        _ => json,
    })
}

/// `None` when a number would lose digits. Needed at all because `arbitrary_precision` numbers do not serialize to
/// other formats as numbers.
fn yaml(value: &Value) -> Option<serde_yaml_ng::Value> {
    use serde_yaml_ng::Value as Yaml;
    Some(match value {
        Value::Null => Yaml::Null,
        Value::Bool(b) => Yaml::Bool(*b),
        Value::String(s) => Yaml::String(s.clone()),
        Value::Number(n) => {
            let number: serde_yaml_ng::Number = match (n.as_i64(), n.as_u64()) {
                (Some(i), _) => i.into(),
                (_, Some(u)) => u.into(),
                _ => n.as_f64()?.into(),
            };
            if number.to_string() != n.to_string() {
                return None;
            }
            Yaml::Number(number)
        }
        Value::Array(items) => Yaml::Sequence(items.iter().map(yaml).collect::<Option<_>>()?),
        Value::Object(map) => Yaml::Mapping(
            map.iter()
                .map(|(k, v)| Some((Yaml::String(k.clone()), yaml(v)?)))
                .collect::<Option<_>>()?,
        ),
    })
}

/// One thing that keeps a case from being sent as its operation describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    OperationGone,
    /// A required request body, and the case has none.
    Body,
    /// The operation wants credentials the case does not send.
    Security,
    /// A security scheme this client cannot perform (client certificates).
    ClientCertificate,
    ServerVariables,
    /// The case's URL does not end in the operation's route, or has no usable base before it.
    Url,
    /// A parameter (its name or `$ref`) that is a reference, a cookie, or encoded in a way not implemented.
    Parameter(String),
    /// No usable `_openapi_server` in the active environment.
    Server,
    /// An environment variable the case's base address needs.
    Variable(String),
    PathValue(String),
    QueryValue(String),
    HeaderValue(String),
}

impl Reason {
    /// The client cannot do it at all; the other reasons are things the user can supply.
    pub fn blocks(&self) -> bool {
        matches!(
            self,
            Reason::OperationGone
                | Reason::ClientCertificate
                | Reason::ServerVariables
                | Reason::Url
                | Reason::Parameter(_)
        )
    }
}

/// The route as it appears at the end of a case's URL: `{id}` is the template `{{id}}`.
pub(crate) fn templated(path: &str, names: &[String]) -> String {
    names.iter().fold(path.to_owned(), |route, name| {
        route.replace(&format!("{{{name}}}"), &format!("{{{{{name}}}}}"))
    })
}

/// `/paths/~1a~1{id}/get` -> `/a/{id}`.
pub(crate) fn route_of(pointer: &str) -> String {
    let key = pointer.trim_start_matches("/paths/");
    let key = key.rsplit_once('/').map_or(key, |(path, _)| path);
    key.replace("~1", "/").replace("~0", "~")
}

/// A local `$ref` followed once; anything else is itself.
fn local<'a>(document: &'a Value, value: &'a Value) -> &'a Value {
    value
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.strip_prefix('#'))
        .and_then(|pointer| document.pointer(pointer))
        .unwrap_or(value)
}

/// Whether a template will have a value at Send. `$prompt` and `$response` count without being evaluated: asking
/// and fetching belong to Send.
fn supplied(project: &Project, template: &str) -> bool {
    let now = chrono::Local::now().fixed_offset();
    let (value, missing) = crate::resolve::substitute_with(template, project.active_values(), &mut |name| {
        if crate::resolve::Prompt::parse(name).is_some() || crate::resolve::args(name, "$response").is_some() {
            Some("later".into())
        } else {
            crate::resolve::date_expr(name, now)
        }
    });
    missing.is_empty() && !value.is_empty()
}

/// One alternative of the requirement has to be met with what the user set on the case, folder or project.
fn security(
    project: &Project,
    folders: &[&Folder],
    request: &Request,
    headers: &[KeyValue],
    document: &Value,
    operation: &Value,
) -> Option<Reason> {
    let alternatives = operation
        .get("security")
        .or_else(|| document.get("security"))?
        .as_array()?;
    if alternatives.is_empty() {
        return None;
    }
    let auth_chain: Vec<&Auth> = std::iter::once(&project.auth)
        .chain(folders.iter().map(|f| &f.auth))
        .chain([&request.auth])
        .collect();
    let sent = |pairs: &[KeyValue], name: &str| {
        pairs
            .iter()
            .any(|p| p.enabled && p.key.eq_ignore_ascii_case(name) && supplied(project, &p.value))
    };
    let authorization = sent(headers, "authorization")
        || match crate::resolve::effective_auth(&auth_chain) {
            Auth::Basic(b) => !b.username.is_empty() || !b.password.is_empty(),
            Auth::Bearer(token) => supplied(project, token),
            _ => false,
        };
    let mut certificate_only = true;
    for alternative in alternatives {
        let mut met = true;
        let mut certificate = false;
        for name in alternative.as_object().into_iter().flat_map(|o| o.keys()) {
            let scheme = document
                .pointer("/components/securitySchemes")
                .and_then(|schemes| schemes.get(name))
                .map_or(&Value::Null, |s| local(document, s));
            let (kind, key) = (string(scheme.get("type")), string(scheme.get("name")));
            certificate |= kind == "mutualTLS";
            met &= match (kind, string(scheme.get("in"))) {
                ("mutualTLS", _) => false,
                ("apiKey", "header") => sent(headers, key),
                ("apiKey", "query") => sent(&request.query, key),
                ("apiKey", "cookie") => sent(headers, "cookie"),
                _ => authorization,
            };
        }
        if met {
            return None;
        }
        certificate_only &= certificate;
    }
    Some(if certificate_only {
        Reason::ClientCertificate
    } else {
        Reason::Security
    })
}

/// The part of the URL before the route belongs to the case: the contract's server, or the user's own address.
fn base_address(project: &Project, request: &Request, route: &str) -> Option<Reason> {
    let route = templated(route, &request.openapi_path_parameters);
    let Some(base) = request.url.strip_suffix(&route) else {
        return Some(Reason::Url);
    };
    if request.openapi_server_required && base.starts_with("{{_openapi_server}}") {
        let (server, missing) = crate::resolve::substitute(base, project.active_values());
        return (!missing.is_empty() || !(server.starts_with("http://") || server.starts_with("https://")))
            .then_some(Reason::Server);
    }
    let mut literal = String::new();
    let mut rest = base;
    while let Some((before, after)) = rest.split_once("{{") {
        let Some((name, after)) = after.split_once("}}") else {
            return Some(Reason::Url);
        };
        literal.push_str(before);
        let template = format!("{{{{{name}}}}}");
        if !supplied(project, &template) {
            return Some(Reason::Variable(name.trim().to_owned()));
        }
        rest = after;
    }
    literal.push_str(rest);
    if literal.contains('{') {
        return Some(Reason::ServerVariables);
    }
    let absolute = base.starts_with("{{") || base.starts_with("http://") || base.starts_with("https://");
    (!absolute).then_some(Reason::Url)
}

/// Empty means ready. Requests without a binding have no contract to meet. `folders` is the chain Send inherits from.
pub fn readiness(project: &Project, folders: &[&Folder], request: &Request) -> Vec<Reason> {
    let (Some(document), Some(pointer)) = (project.openapi.as_ref(), request.openapi_operation.as_deref()) else {
        return vec![];
    };
    let Some(operation) = document.pointer(pointer) else {
        return vec![Reason::OperationGone];
    };
    let path_item = pointer
        .rsplit_once('/')
        .and_then(|(path, _)| document.pointer(path))
        .unwrap_or(&Value::Null);
    let mut reasons = vec![];
    let required_body = operation
        .get("requestBody")
        .is_some_and(|body| local(document, body).get("required").and_then(Value::as_bool) == Some(true));
    if required_body && request.body == Body::None {
        reasons.push(Reason::Body);
    }
    // What Send would put on the wire: an inherited header counts, unless the case's own overrides it.
    let chain: Vec<&[KeyValue]> = std::iter::once(project.headers.as_slice())
        .chain(folders.iter().map(|f| f.headers.as_slice()))
        .chain([request.headers.as_slice()])
        .collect();
    let headers = crate::resolve::merge_headers(&chain);
    reasons.extend(security(project, folders, request, &headers, document, operation));
    reasons.extend(base_address(project, request, &route_of(pointer)));
    for parameter in path_parameters(path_item, operation) {
        let (name, location) = (string(parameter.get("name")), string(parameter.get("in")));
        if parameter.get("$ref").is_some()
            || !safe_parameter_name(name)
            || matches!(location, "cookie" | "")
            || parameter.get("content").is_some()
            || parameter
                .pointer("/schema/type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind == "array" || kind == "object")
            || parameter.get("allowReserved").and_then(Value::as_bool) == Some(true)
            || parameter.get("style").and_then(Value::as_str).is_some_and(|style| {
                !matches!(
                    (location, style),
                    ("path", "simple") | ("query", "form") | ("header", "simple")
                )
            })
        {
            let label = if name.is_empty() {
                string(parameter.get("$ref"))
            } else {
                name
            };
            reasons.push(Reason::Parameter(label.to_owned()));
            continue;
        }
        let required = parameter.get("required").and_then(Value::as_bool) == Some(true);
        // OpenAPI says to ignore these as parameters: the body and Auth settings own them.
        let ignored = ["accept", "content-type", "authorization"]
            .iter()
            .any(|h| name.eq_ignore_ascii_case(h));
        match location {
            // A path parameter is part of the route, required or not.
            "path" => {
                let own = request
                    .openapi_path_values
                    .iter()
                    .find(|p| p.key == name && !p.value.is_empty());
                let template = own.map_or_else(|| format!("{{{{{name}}}}}"), |p| p.value.clone());
                if !supplied(project, &template) {
                    reasons.push(Reason::PathValue(name.to_owned()));
                }
            }
            "query"
                if required
                    && !(request.query.iter()).any(|p| p.key == name && p.enabled && supplied(project, &p.value)) =>
            {
                reasons.push(Reason::QueryValue(name.to_owned()));
            }
            "header"
                if required
                    && !ignored
                    && !(headers.iter()).any(|p| p.key.eq_ignore_ascii_case(name) && supplied(project, &p.value)) =>
            {
                reasons.push(Reason::HeaderValue(name.to_owned()));
            }
            _ => {}
        }
    }
    reasons
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_yaml_operations_and_preserves_unknown_fields() {
        let source = "openapi: 3.1.0\ninfo:\n  title: Demo\n  version: 9\npaths:\n  /pets/{id}:\n    parameters:\n      - name: id\n        in: path\n        required: true\n        schema: {type: string}\n    get:\n      tags: [Pets]\n      summary: Read pet\n      operationId: readPet\n      x-vendor: keep\n";
        let (project, ready, missing, unsupported) = import(source).unwrap();
        assert_eq!((ready, missing), (0, 1));
        assert_eq!(unsupported, 0);
        assert_eq!(project.openapi_source, source);
        assert_eq!(project.openapi_format, "yaml");
        assert_eq!(project.requests[0].url, "{{_openapi_server}}/pets/{{id}}");
        assert_eq!(
            project.requests[0].openapi_operation.as_deref(),
            Some("/paths/~1pets~1{id}/get")
        );
        assert_eq!(
            project
                .openapi
                .as_ref()
                .unwrap()
                .pointer("/paths/~1pets~1{id}/get/x-vendor"),
            Some(&Value::String("keep".into()))
        );
    }

    #[test]
    fn operations_docs_new_cases_and_exports_come_from_one_contract() {
        let source = r##"{"openapi":"3.1.0","info":{"title":"D","version":"1"},"paths":{"/a":{"get":{"summary":"A"}},"/b":{"get":{"tags":["T"],"summary":"B","responses":{"200":{"description":"ok","content":{"x":{"schema":{"$ref":"https://e.test/s"}}}}},"x-n":0.1000000000000000000001}}}}"##;
        let (mut project, ..) = import(source).unwrap();
        let document = project.openapi.clone().unwrap();
        let paths: Vec<_> = operations(&document).iter().map(|o| o.path).collect();
        assert_eq!(paths, ["/b", "/a"], "tagged operations come first");
        let sections: Vec<_> = docs(&document, "/paths/~1b/get").iter().map(|s| s.0).collect();
        assert_eq!(sections, [0, 3, 6]);

        let added = add_case(&mut project, "/paths/~1a/get").unwrap();
        assert_eq!(project.requests[added].name, "A (2)");
        assert_eq!(add_case(&mut project, "/missing"), None);

        assert_eq!(export(&project, "json").unwrap(), source);
        // A number YAML cannot hold keeps its digits (the output falls back to JSON, which is YAML too).
        assert!(export(&project, "yaml").unwrap().contains("0.1000000000000000000001"));
        project.openapi.as_mut().unwrap()["paths"]["/b"]["get"]["x-n"] = 2.into();
        let yaml = export(&project, "yaml").unwrap();
        assert!(yaml.contains("x-n: 2"), "{yaml}");
        // Response codes are string keys; unquoted they would read as integers elsewhere.
        assert!(yaml.contains("'200':"), "{yaml}");
        assert_eq!(
            serde_yaml_ng::from_str::<Value>(&yaml).unwrap(),
            project.openapi.unwrap()
        );
    }

    #[test]
    fn readiness_names_every_reason() {
        let source = r##"{"openapi":"3.1.0","info":{"title":"D","version":"1"},"security":[{"k":[]}],"components":{"securitySchemes":{"k":{"type":"apiKey","in":"header","name":"X-Key"},"t":{"type":"mutualTLS"}}},"paths":{"/a/{id}":{"post":{"requestBody":{"required":true},"servers":[{"url":"https://{h}","variables":{"h":{"default":"x"}}}],"parameters":[{"name":"c","in":"cookie"},{"$ref":"#/components/parameters/P"},{"name":"id","in":"path","required":true},{"name":"q","in":"query","required":true},{"name":"H","in":"header","required":true}]}},"/b":{"get":{}}}}"##;
        let (mut project, ready, needs, blocked) = import(source).unwrap();
        // `/b` only lacks things the user can supply.
        assert_eq!((ready, needs, blocked), (0, 1, 1));
        let request = project.requests.iter().find(|r| r.method == "POST").unwrap();
        let reasons = readiness(&project, &[], request);
        // A header set once on the project counts, in any letter case, once the case's blank row is off.
        let mut inherited = project.clone();
        inherited.headers = vec![KeyValue::new("h", "key")];
        let mut unchecked = request.clone();
        unchecked.headers.iter_mut().for_each(|h| h.enabled = false);
        assert!(!readiness(&inherited, &[], &unchecked).contains(&Reason::HeaderValue("H".into())));
        for reason in [
            Reason::Body,
            Reason::Security,
            Reason::ServerVariables,
            Reason::Parameter("c".into()),
            Reason::Parameter("#/components/parameters/P".into()),
            Reason::PathValue("id".into()),
            Reason::QueryValue("q".into()),
            Reason::HeaderValue("H".into()),
        ] {
            assert!(reasons.contains(&reason), "{reason:?} in {reasons:?}");
        }

        // The case's own body and credentials count.
        let mut filled = request.clone();
        filled.body = Body::Json("{}".into());
        filled.headers.push(KeyValue::new("x-key", "secret"));
        let reasons = readiness(&project, &[], &filled);
        assert!(!reasons.contains(&Reason::Body) && !reasons.contains(&Reason::Security));

        let mut get = project.requests.iter().find(|r| r.method == "GET").unwrap().clone();
        assert_eq!(readiness(&project, &[], &get), [Reason::Security, Reason::Server]);
        project.openapi.as_mut().unwrap()["security"] = serde_json::json!([{"t": []}]);
        assert!(readiness(&project, &[], &get).contains(&Reason::ClientCertificate));
        project.openapi.as_mut().unwrap()["security"] = serde_json::json!([{"t": []}, {}]);
        assert_eq!(readiness(&project, &[], &get), [Reason::Server]);
        get.url = "{{other}}/b".into();
        assert_eq!(readiness(&project, &[], &get), [Reason::Variable("other".into())]);
        get.url = "https://e.test/elsewhere".into();
        assert_eq!(readiness(&project, &[], &get), [Reason::Url]);
        get.openapi_operation = Some("/paths/~1gone/get".into());
        assert_eq!(readiness(&project, &[], &get), [Reason::OperationGone]);
    }

    #[test]
    fn a_relative_server_keeps_the_slash_before_the_route() {
        let source = r#"{"openapi":"3.1.0","info":{"title":"D","version":"1"},"servers":[{"url":"/v1/"}],"paths":{"/pets":{"get":{}}}}"#;
        assert_eq!(import(source).unwrap().0.requests[0].url, "{{_openapi_server}}/v1/pets");
    }

    #[test]
    fn requests_saved_without_path_values_still_load() {
        let old: Request = serde_json::from_str(r#"{"openapi_path_parameters":["id"]}"#).unwrap();
        assert!(old.openapi_path_values.is_empty());
    }

    #[test]
    fn reports_unsupported_openapi_versions() {
        assert_eq!(
            import("openapi: 2.0.0\ninfo: {title: x, version: y}\npaths: {}").unwrap_err(),
            ImportError::UnsupportedOpenApi("2.0.0".into())
        );
    }

    #[test]
    fn json_imports_get_distinct_request_names_and_fresh_project_ids() {
        let source = r#"{"openapi":"3.0.3","info":{"title":"Demo","version":"1"},"servers":[{"url":"https://example.test"}],"paths":{"/a":{"get":{"operationId":"same"}},"/b":{"get":{"operationId":"same"}}}}"#;
        let (first, ready, missing, unsupported) = import(source).unwrap();
        let (second, _, _, _) = import(source).unwrap();
        assert_eq!((ready, missing), (2, 0));
        assert_eq!(unsupported, 0);
        assert_eq!(first.openapi_format, "json");
        assert_eq!(
            first.requests.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["same", "same (2)"]
        );
        assert_ne!(first.id, second.id);
        let restored = crate::exchange::import(&crate::exchange::export(&first, true))
            .unwrap()
            .remove(0);
        assert_eq!(restored.openapi_source, source);
        let values_free = crate::exchange::import(&crate::exchange::export(&first, false))
            .unwrap()
            .remove(0);
        assert!(values_free.openapi.is_none());
        assert!(values_free.openapi_source.is_empty());
    }

    #[test]
    fn template_like_examples_are_not_imported_as_executable_values() {
        let source = r#"{"openapi":"3.1.0","info":{"title":"Demo","version":"1"},"servers":[{"url":"https://example.test"}],"paths":{"/items":{"get":{"parameters":[{"name":"q","in":"query","schema":{"type":"string"},"example":"{{ $prompt('Unexpected') }}"}]}}}}"#;
        let (project, ready, missing, unsupported) = import(source).unwrap();
        assert_eq!((ready, missing), (1, 0));
        assert_eq!(unsupported, 0);
        assert_eq!(project.requests[0].query[0].value, "");
    }
}
