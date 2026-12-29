//! Import local OpenAPI documents while retaining the complete generic document for future contract views.
use serde_json::Value;
use std::collections::HashSet;

use crate::{
    exchange::ImportError,
    model::{Auth, Body, Environment, Folder, KeyValue, Project, Request},
};

pub(crate) const METHODS: [&str; 8] = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationDocs {
    pub summary: String,
    pub operation_id: String,
    pub deprecated: bool,
    pub description: String,
    pub parameters: Vec<ParameterDoc>,
    pub request_body: Option<RequestBodyDoc>,
    pub responses: Vec<ResponseDoc>,
    pub security: Option<Vec<Vec<SecuritySchemeDoc>>>,
    pub servers: Vec<ServerDoc>,
    pub references: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParameterDoc {
    /// The row an editor names: the operation's or the path's `parameters/<i>`.
    pub pointer: String,
    pub name: String,
    pub location: String,
    pub required: bool,
    pub deprecated: bool,
    pub type_label: String,
    pub description: String,
    pub examples: Vec<ExampleDoc>,
    pub default: Option<String>,
    pub schema: Option<String>,
    pub reference: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestBodyDoc {
    pub pointer: String,
    pub required: bool,
    pub description: String,
    pub media: Vec<MediaDoc>,
    pub reference: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseDoc {
    pub pointer: String,
    pub status: String,
    pub description: String,
    pub media: Vec<MediaDoc>,
    pub reference: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaDoc {
    pub media_type: String,
    pub examples: Vec<ExampleDoc>,
    pub schema: Option<String>,
    pub reference: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExampleDoc {
    pub name: String,
    pub key: Option<String>,
    pub description: String,
    pub value: Option<String>,
    pub external_url: Option<String>,
    pub reference: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecuritySchemeDoc {
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerDoc {
    pub url: String,
    pub description: String,
}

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

/// The operation's parameters over the path's, with local references followed. One that cannot be keeps its `$ref`.
fn path_parameters(document: &Value, path_item: &Value, operation: &Value) -> Vec<Value> {
    parameter_entries(document, "", path_item, "", operation)
        .into_iter()
        .map(|(_, parameter)| parameter)
        .collect()
}

/// The same merge as `path_parameters`, each parameter with the pointer of the row that declares it (the
/// `$ref` row itself, not its target), which is what an editor names.
fn parameter_entries(
    document: &Value,
    path_pointer: &str,
    path_item: &Value,
    operation_pointer: &str,
    operation: &Value,
) -> Vec<(String, Value)> {
    let list = |owner: &Value, pointer: &str| -> Vec<(String, Value)> {
        let items = owner.get("parameters").and_then(Value::as_array);
        items
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, p)| (format!("{pointer}/parameters/{i}"), local(document, p).clone()))
            .collect()
    };
    let mut params = list(path_item, path_pointer);
    for (pointer, parameter) in list(operation, operation_pointer) {
        if let (Some(name), Some(location)) = (parameter.get("name"), parameter.get("in")) {
            params.retain(|(_, p)| p.get("name") != Some(name) || p.get("in") != Some(location));
        }
        params.push((pointer, parameter));
    }
    params
}

/// Text from the contract that Send would expand, handing environment values to whoever wrote it.
fn templates(text: &str) -> bool {
    text.contains("{{") || text.contains("}}")
}

/// The server's address with each variable's default in place; one without a usable default stays `{name}`.
/// An address holding a template is dropped, so the user supplies `_openapi_server`.
fn server_url(server: Option<&Value>) -> String {
    let mut url = string(server.and_then(|v| v.get("url"))).to_owned();
    if templates(&url) {
        return String::new();
    }
    let variables = server.and_then(|v| v.get("variables")).and_then(Value::as_object);
    for (name, variable) in variables.into_iter().flatten() {
        // Braces in a default could turn contract text into a template.
        let default = variable.get("default").and_then(Value::as_str);
        if let Some(default) = default.filter(|d| !d.contains(['{', '}'])) {
            url = url.replace(&format!("{{{name}}}"), default);
        }
    }
    url
}

fn servers<'a>(document: &'a Value, path: &'a Value, operation: &'a Value) -> Option<&'a Vec<Value>> {
    [operation, path, document]
        .into_iter()
        .filter_map(|node| node.get("servers").and_then(Value::as_array))
        .find(|items| !items.is_empty())
}

pub fn remote_url(input: &str) -> Option<String> {
    let input = input.trim();
    if !(input.starts_with("https://") || input.starts_with("http://"))
        || input.contains(['{', '}', '\\'])
        || input.chars().any(char::is_control)
    {
        return None;
    }
    let url = url::Url::parse(input).ok()?;
    (url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then(|| url.as_str().trim_end_matches('/').to_owned())
}

pub fn remotes(document: &Value, pointer: Option<&str>) -> Vec<String> {
    let (operation, path) = operation_nodes(document, pointer).unwrap_or((&Value::Null, &Value::Null));
    let mut urls = Vec::new();
    for server in servers(document, path, operation).into_iter().flatten() {
        if let Some(url) = remote_url(&server_url(Some(server))).filter(|url| !urls.contains(url)) {
            urls.push(url);
        }
    }
    urls
}

pub fn case_remote(request: &Request) -> Option<String> {
    let route = templated(
        &route_of(request.openapi_operation.as_deref()?),
        &request.openapi_path_parameters,
    );
    remote_url(request.url.strip_suffix(&route)?)
}

pub fn set_case_remote(request: &mut Request, remote: &str) {
    if let Some(pointer) = request.openapi_operation.as_deref() {
        let route = route_of(pointer);
        if route.starts_with('/') && !route.contains(['?', '#', '\\']) {
            request.url = format!("{remote}{}", templated(&route, &request.openapi_path_parameters));
            request.openapi_server_required = false;
        }
    }
}

fn operation_nodes<'a>(document: &'a Value, pointer: Option<&str>) -> Option<(&'a Value, &'a Value)> {
    let pointer = pointer?;
    Some((
        document.pointer(pointer)?,
        document.pointer(pointer.rsplit_once('/')?.0)?,
    ))
}

pub fn uses_bearer(document: &Value, pointer: &str) -> bool {
    let Some((operation, _)) = operation_nodes(document, Some(pointer)) else {
        return false;
    };
    operation
        .get("security")
        .or_else(|| document.get("security"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .flat_map(|options| options.keys())
        .filter_map(|name| document.pointer("/components/securitySchemes")?.get(name))
        .map(|scheme| local(document, scheme))
        .any(|scheme| {
            string(scheme.get("type")) == "http" && string(scheme.get("scheme")).eq_ignore_ascii_case("bearer")
        })
}

/// A value shaped like `schema`. `seen` holds the references being expanded, so recursion ends. `budget` (bytes,
/// roughly) bounds the fan-out of wide schemas: when it runs out there is no sample at all.
fn skeleton<'a>(document: &'a Value, schema: &'a Value, seen: &mut Vec<&'a str>, budget: &mut usize) -> Option<Value> {
    *budget = budget.checked_sub(8)?;
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        let target = local(document, schema);
        if std::ptr::eq(target, schema) || seen.len() >= 8 || seen.contains(&reference) {
            return Some(Value::Null);
        }
        seen.push(reference);
        let value = skeleton(document, target, seen, budget);
        seen.pop();
        return value;
    }
    let given = schema.get("example").or_else(|| schema.get("default"));
    if let Some(value) = given.or_else(|| schema.pointer("/enum/0")) {
        *budget = budget.checked_sub(value.to_string().len())?;
        return Some(value.clone());
    }
    if let Some(first) = schema.pointer("/oneOf/0").or_else(|| schema.pointer("/anyOf/0")) {
        return skeleton(document, first, seen, budget);
    }
    // 3.1 may list `null` beside the type.
    let kind = match schema.get("type") {
        Some(Value::Array(kinds)) => kinds.iter().filter_map(Value::as_str).find(|k| *k != "null"),
        other => other.and_then(Value::as_str),
    };
    let parts = schema.get("allOf").and_then(Value::as_array);
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some([only]) = parts.map(Vec::as_slice)
        && properties.is_none()
    {
        return skeleton(document, only, seen, budget);
    }
    if kind == Some("object") || parts.is_some() || properties.is_some() {
        let mut object = serde_json::Map::new();
        for part in parts.into_iter().flatten() {
            if let Value::Object(members) = skeleton(document, part, seen, budget)? {
                object.extend(members);
            }
        }
        for (name, property) in properties.into_iter().flatten() {
            // The server sets these; a request must not.
            if local(document, property).get("readOnly") == Some(&Value::Bool(true)) {
                continue;
            }
            *budget = budget.checked_sub(name.len())?;
            object.insert(name.clone(), skeleton(document, property, seen, budget)?);
        }
        return Some(object.into());
    }
    Some(match kind {
        Some("array") => match schema.get("items") {
            Some(items) => Value::Array(vec![skeleton(document, items, seen, budget)?]),
            None => Value::Array(vec![]),
        },
        Some("string") => "".into(),
        Some("integer" | "number") => 0.into(),
        Some("boolean") => false.into(),
        _ => Value::Null,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SampleKind {
    Json,
    Xml,
    FormUrl,
    FormData,
}

/// A body to start a case from, with its media type: the contract's example, or else the shape of its schema.
/// Contract text never becomes a template, so anything holding `{{` gives no sample.
pub fn body_sample(document: &Value, operation: &Value) -> Option<(String, Body)> {
    let content = local(document, operation.get("requestBody")?)
        .get("content")?
        .as_object()?;
    let rank = |media: &str| {
        let media = media.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        match media.as_str() {
            "application/xml" => Some(SampleKind::Xml),
            "application/x-www-form-urlencoded" => Some(SampleKind::FormUrl),
            "multipart/form-data" => Some(SampleKind::FormData),
            m if m == "application/json" || m.ends_with("+json") => Some(SampleKind::Json),
            _ => None,
        }
    };
    let mut choices = content
        .iter()
        .filter_map(|(media, spec)| Some((rank(media)?, media, spec)))
        .collect::<Vec<_>>();
    choices.sort_by_key(|choice| choice.0);
    choices.into_iter().find_map(|(kind, media, spec)| {
        if media.contains("{{") {
            return None;
        }
        sample_body(document, spec, kind).map(|body| (media.clone(), body))
    })
}

fn sample_body(document: &Value, spec: &Value, kind: SampleKind) -> Option<Body> {
    let schema = spec.get("schema");
    let named = || {
        let first = spec.get("examples")?.as_object()?.values().next()?;
        local(document, first).get("value")
    };
    let given = spec
        .get("example")
        .or_else(named)
        .or_else(|| local(document, schema?).get("example"));
    let safe = |text: &str| crate::format::small_text(text) && !text.contains("{{");
    if kind == SampleKind::Xml {
        let text = given?.as_str()?;
        return safe(text).then(|| Body::Xml(text.to_owned()));
    }
    let sample;
    let value = if let Some(value) = given {
        value
    } else {
        sample = skeleton(document, schema?, &mut vec![], &mut { crate::format::AUTO_TEXT_LIMIT })?;
        &sample
    };
    if kind == SampleKind::Json {
        let text = serde_json::to_string_pretty(value).ok()?;
        return safe(&text).then_some(Body::Json(text));
    }

    let properties = schema.and_then(|schema| local(document, schema).get("properties"));
    let encodings = spec.get("encoding");
    let mut budget = crate::format::AUTO_TEXT_LIMIT;
    let mut fields = Vec::new();
    for (key, value) in value.as_object()? {
        let property = properties
            .and_then(|properties| properties.get(key))
            .map(|node| local(document, node));
        // The built-in form encoders send text fields. A file or custom part encoding needs separate handling.
        if property.is_some_and(|p| p.get("readOnly") == Some(&Value::Bool(true)) || file_form_field(document, p))
            || encodings.and_then(|encodings| encodings.get(key)).is_some()
        {
            continue;
        }
        let value = match value {
            Value::String(value) => value.clone(),
            Value::Number(_) | Value::Bool(_) => value.to_string(),
            _ => continue,
        };
        if key.is_empty() || key.contains(['\r', '\n', '\0']) || key.contains("{{") || value.contains("{{") {
            return None;
        }
        budget = budget
            .checked_sub(key.len())?
            .checked_sub(value.len())?
            .checked_sub(8)?;
        fields.push(KeyValue::new(key, &value));
    }
    (!fields.is_empty()).then_some(if kind == SampleKind::FormUrl {
        Body::FormUrl(fields)
    } else {
        Body::FormData(fields)
    })
}

fn binary_form_property(property: &Value) -> bool {
    property.get("format").and_then(Value::as_str) == Some("binary")
        || property.get("contentMediaType").is_some() && property.get("contentEncoding").is_none()
}

fn file_form_field(document: &Value, property: &Value) -> bool {
    binary_form_property(property)
        || property
            .get("items")
            .is_some_and(|item| binary_form_property(local(document, item)))
}

/// Declared multipart file fields which the text-only multipart encoder cannot fill.
pub fn multipart_files(document: &Value, operation: &Value) -> Vec<String> {
    let Some(content) = operation
        .get("requestBody")
        .map(|body| local(document, body))
        .and_then(|body| body.get("content").and_then(Value::as_object))
    else {
        return vec![];
    };
    content
        .iter()
        .filter(|(media, _)| {
            media
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("multipart/form-data")
        })
        .filter_map(|(_, media)| media.get("schema"))
        .filter_map(|schema| local(document, schema).get("properties").and_then(Value::as_object))
        .flat_map(|properties| properties.iter())
        .filter(|(_, property)| {
            let property = local(document, property);
            property.get("readOnly") != Some(&Value::Bool(true)) && file_form_field(document, property)
        })
        .map(|(name, _)| name.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Gives a case without a body the contract's sample, and the media type Send would not guess.
pub fn fill_body(document: &Value, request: &mut Request) -> bool {
    let operation = request.openapi_operation.as_deref().and_then(|p| document.pointer(p));
    let sample = operation.and_then(|o| body_sample(document, o));
    let Some((media, body)) = sample.filter(|_| request.body == Body::None) else {
        return false;
    };
    let usual = match body {
        Body::Xml(_) => "application/xml",
        Body::FormUrl(_) => "application/x-www-form-urlencoded",
        Body::FormData(_) => media.as_str(), // Send generates the multipart boundary.
        _ => "application/json",
    };
    let typed = (request.headers.iter()).any(|h| h.enabled && h.key.eq_ignore_ascii_case("content-type"));
    if media != usual && !typed {
        request.headers.push(KeyValue::new("Content-Type", &media));
    }
    request.body = body;
    true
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
    let parameters: Vec<String> = path_parameters(document, operation.path_item, value)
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

fn docs_local<'a>(document: &'a Value, original: &'a Value) -> Option<&'a Value> {
    let mut value = original;
    let mut seen = HashSet::new();
    for _ in 0..32 {
        let Some(reference) = value.get("$ref").and_then(Value::as_str) else {
            return Some(value);
        };
        let pointer = reference.strip_prefix('#')?;
        if !seen.insert(pointer) {
            return None;
        }
        value = document.pointer(pointer)?;
    }
    None
}

fn json(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

fn reference(value: &Value) -> Option<String> {
    value.get("$ref").and_then(Value::as_str).map(str::to_owned)
}

fn docs_examples(document: &Value, owner: &Value, schema: Option<&Value>) -> Vec<ExampleDoc> {
    if let Some(value) = owner.get("example") {
        return vec![ExampleDoc {
            name: "Example".into(),
            key: None,
            description: String::new(),
            value: Some(json(value)),
            external_url: None,
            reference: None,
        }];
    }
    if let Some(examples) = owner.get("examples").and_then(Value::as_object) {
        return examples
            .iter()
            .map(|(name, original)| {
                let resolved = docs_local(document, original);
                ExampleDoc {
                    key: Some(name.clone()),
                    name: resolved
                        .and_then(|example| example.get("summary"))
                        .and_then(Value::as_str)
                        .unwrap_or(name)
                        .to_owned(),
                    description: resolved
                        .and_then(|example| example.get("description"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    value: resolved.and_then(|example| example.get("value")).map(json),
                    external_url: resolved
                        .and_then(|example| example.get("externalValue"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    reference: reference(original).filter(|_| resolved.is_none()),
                }
            })
            .collect();
    }
    let Some(schema) = schema else { return vec![] };
    if let Some(value) = schema.get("example") {
        return vec![ExampleDoc {
            name: "Schema example".into(),
            key: None,
            description: String::new(),
            value: Some(json(value)),
            external_url: None,
            reference: None,
        }];
    }
    schema
        .get("examples")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, value)| ExampleDoc {
            name: format!("Schema example {}", index + 1),
            key: None,
            description: String::new(),
            value: Some(json(value)),
            external_url: None,
            reference: None,
        })
        .collect()
}

fn media_docs(document: &Value, content: Option<&Value>) -> Vec<MediaDoc> {
    content
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|content| content.iter())
        .map(|(media_type, original)| {
            let spec = docs_local(document, original).unwrap_or(original);
            let original_schema = spec.get("schema");
            let schema = original_schema.and_then(|value| docs_local(document, value));
            MediaDoc {
                media_type: media_type.clone(),
                examples: docs_examples(document, spec, schema),
                schema: original_schema.map(|value| json(schema.unwrap_or(value))),
                reference: reference(original)
                    .filter(|_| docs_local(document, original).is_none())
                    .or_else(|| {
                        original_schema
                            .filter(|schema| docs_local(document, schema).is_none())
                            .and_then(reference)
                    }),
            }
        })
        .collect()
}

/// Structured, read-only documentation for an operation. References are followed only when they resolve locally;
/// remote references are never fetched, and cycles or missing targets remain visible to the caller.
pub fn operation_docs(document: &Value, pointer: &str) -> Option<OperationDocs> {
    let operation = operations(document).into_iter().find(|o| o.pointer == pointer)?;
    let value = operation.value;
    let path_item = operation.path_item;
    let path_pointer = operation.pointer.rsplit_once('/').map_or("", |(path, _)| path);
    let parameters = parameter_entries(document, path_pointer, path_item, &operation.pointer, value)
        .into_iter()
        .map(|(pointer, original)| {
            let parameter = docs_local(document, &original).unwrap_or(&original);
            let original_schema = parameter.get("schema");
            let schema = original_schema.and_then(|schema| docs_local(document, schema));
            let type_label = schema.map_or_else(String::new, |schema| {
                let kind = string(schema.get("type"));
                let format = string(schema.get("format"));
                match (kind.is_empty(), format.is_empty()) {
                    (true, true) => String::new(),
                    (false, true) => kind.to_owned(),
                    (true, false) => format.to_owned(),
                    (false, false) => format!("{kind} ({format})"),
                }
            });
            ParameterDoc {
                pointer,
                name: string(parameter.get("name")).to_owned(),
                location: string(parameter.get("in")).to_owned(),
                required: parameter.get("required").and_then(Value::as_bool) == Some(true),
                deprecated: parameter.get("deprecated").and_then(Value::as_bool) == Some(true),
                type_label,
                description: string(parameter.get("description")).to_owned(),
                examples: docs_examples(document, parameter, schema),
                default: schema.and_then(|schema| schema.get("default")).map(json),
                schema: original_schema.map(|original| json(schema.unwrap_or(original))),
                reference: reference(&original)
                    .filter(|_| docs_local(document, &original).is_none())
                    .or_else(|| {
                        original_schema
                            .filter(|schema| docs_local(document, schema).is_none())
                            .and_then(reference)
                    }),
            }
        })
        .collect();
    let request_body = value.get("requestBody").map(|original| {
        let body = docs_local(document, original).unwrap_or(original);
        RequestBodyDoc {
            pointer: format!("{}/requestBody", operation.pointer),
            required: body.get("required").and_then(Value::as_bool) == Some(true),
            description: string(body.get("description")).to_owned(),
            media: media_docs(document, body.get("content")),
            reference: reference(original).filter(|_| docs_local(document, original).is_none()),
        }
    });
    let responses = value
        .get("responses")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|responses| responses.iter())
        .map(|(status, original)| {
            let response = docs_local(document, original).unwrap_or(original);
            ResponseDoc {
                pointer: format!("{}/responses/{}", operation.pointer, crate::contract::escape(status)),
                status: status.clone(),
                description: string(response.get("description")).to_owned(),
                media: media_docs(document, response.get("content")),
                reference: reference(original).filter(|_| docs_local(document, original).is_none()),
            }
        })
        .collect();
    let security = value
        .get("security")
        .or_else(|| document.get("security"))
        .and_then(Value::as_array)
        .map(|requirements| {
            requirements
                .iter()
                .map(|requirement| {
                    requirement
                        .as_object()
                        .into_iter()
                        .flat_map(|schemes| schemes.keys())
                        .map(|name| {
                            let original = document
                                .pointer("/components/securitySchemes")
                                .and_then(|schemes| schemes.get(name));
                            let scheme = original.and_then(|value| docs_local(document, value));
                            let kind = string(scheme.and_then(|scheme| scheme.get("type")));
                            let detail = match kind {
                                "apiKey" => format!(
                                    "{} in {}",
                                    string(scheme.and_then(|s| s.get("name"))),
                                    string(scheme.and_then(|s| s.get("in")))
                                ),
                                "http" => string(scheme.and_then(|s| s.get("scheme"))).to_owned(),
                                "oauth2" => "OAuth 2.0".into(),
                                "openIdConnect" => "OpenID Connect".into(),
                                "mutualTLS" => "Mutual TLS".into(),
                                _ => kind.to_owned(),
                            };
                            SecuritySchemeDoc {
                                name: name.clone(),
                                description: if detail.is_empty() {
                                    kind.to_owned()
                                } else {
                                    format!("{kind}: {detail}")
                                },
                            }
                        })
                        .collect()
                })
                .collect()
        });
    let servers = [Some(value), Some(path_item), Some(document)]
        .into_iter()
        .flatten()
        .find_map(|node| {
            node.get("servers")
                .and_then(Value::as_array)
                .filter(|servers| !servers.is_empty())
        })
        .into_iter()
        .flatten()
        .map(|server| ServerDoc {
            url: string(server.get("url")).to_owned(),
            description: string(server.get("description")).to_owned(),
        })
        .collect();
    let mut references = vec![];
    crate::openapi_html::refs(value, &mut references);
    references.retain(|reference| !reference.starts_with("#/"));
    references.sort();
    references.dedup();
    Some(OperationDocs {
        summary: string(value.get("summary")).to_owned(),
        operation_id: string(value.get("operationId")).to_owned(),
        deprecated: value.get("deprecated").and_then(Value::as_bool) == Some(true),
        description: string(value.get("description")).to_owned(),
        parameters,
        request_body,
        responses,
        security,
        servers,
        references,
    })
}

/// How a block of the draft differs from the applied contract.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    Changed,
    New,
    Removed,
}

/// An operation's docs from the draft, each block marked against the applied contract. Blocks the draft removed stay
/// in the lists, marked `Removed`, so the reader sees what Apply would take away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayDocs {
    pub docs: OperationDocs,
    pub header: Mark,
    pub parameters: Vec<Mark>,
    pub body: Mark,
    pub responses: Vec<Mark>,
}

fn mark<T: PartialEq>(applied: Option<&T>, draft: &T) -> Mark {
    match applied {
        None => Mark::New,
        Some(applied) if applied == draft => Mark::None,
        Some(_) => Mark::Changed,
    }
}

/// `draft` is what the page shows; `applied` is what Try and the export use. Without a draft pass the applied
/// contract twice and every mark is `None`.
// shortcut: a block is matched by name+location (a parameter also by its row) / status under the same operation
// pointer, so a route renamed in the draft shows as New (nothing to compare with) and a renamed status as Removed + New;
// fine until moves are tracked.
pub fn operation_overlay(applied: Option<&Value>, draft: &Value, pointer: &str) -> Option<OverlayDocs> {
    let mut docs = operation_docs(draft, pointer)?;
    let before = applied.and_then(|document| operation_docs(document, pointer));
    let Some(before) = before else {
        return Some(OverlayDocs {
            header: if applied.is_some() { Mark::New } else { Mark::None },
            parameters: vec![Mark::None; docs.parameters.len()],
            body: Mark::None,
            responses: vec![Mark::None; docs.responses.len()],
            docs,
        });
    };
    // Rows move when another is added above them, so compare without where they are declared.
    let bare = |mut p: ParameterDoc| {
        p.pointer.clear();
        p
    };
    let same = |a: &ParameterDoc, b: &ParameterDoc| a.name == b.name && a.location == b.location;
    let previous = |pointer: &str| applied.and_then(|document| document.pointer(pointer));
    let current = |pointer: &str| draft.pointer(pointer);
    let at = |before: Option<&Value>, after: Option<&Value>, key: &str| {
        before.and_then(|node| node.get(key)) != after.and_then(|node| node.get(key))
    };
    let media_examples_changed = |before: Option<&Value>, after: Option<&Value>| {
        let examples = |node: Option<&Value>| {
            node.and_then(|node| node.get("content"))
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter_map(|(kind, value)| value.get("examples").map(|examples| (kind.clone(), examples.clone())))
                .collect::<Vec<_>>()
        };
        examples(before) != examples(after)
    };
    let extensions = |node: Option<&Value>| {
        node.and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter(|(key, _)| key.starts_with("x-"))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<Vec<_>>()
    };
    let header = if (
        &before.summary,
        &before.operation_id,
        before.deprecated,
        &before.description,
    ) == (&docs.summary, &docs.operation_id, docs.deprecated, &docs.description)
        && !at(previous(pointer), current(pointer), "callbacks")
        && extensions(previous(pointer)) == extensions(current(pointer))
    {
        Mark::None
    } else {
        Mark::Changed
    };
    // By name and location; failing that by the row it is declared in, so renaming a parameter reads as a change
    // to it, not as one removed and another added.
    let mut matched = vec![false; before.parameters.len()];
    let mut parameters: Vec<Mark> = docs
        .parameters
        .iter()
        .map(|p| {
            let old = before.parameters.iter().position(|old| same(old, p)).or_else(|| {
                before
                    .parameters
                    .iter()
                    .position(|old| old.pointer == p.pointer && !docs.parameters.iter().any(|q| same(old, q)))
            });
            old.map_or(Mark::New, |i| {
                matched[i] = true;
                let old = &before.parameters[i];
                if at(previous(&old.pointer), current(&p.pointer), "examples") {
                    Mark::Changed
                } else {
                    mark(Some(&bare(old.clone())), &bare(p.clone()))
                }
            })
        })
        .collect();
    let gone: Vec<_> = before
        .parameters
        .iter()
        .zip(&matched)
        .filter(|(_, matched)| !**matched)
        .map(|(old, _)| old.clone())
        .collect();
    parameters.extend(gone.iter().map(|_| Mark::Removed));
    docs.parameters.extend(gone);
    let bare_body = |mut b: RequestBodyDoc| {
        b.pointer.clear();
        b
    };
    let body = match (&before.request_body, &docs.request_body) {
        (Some(old), Some(new)) if media_examples_changed(previous(&old.pointer), current(&new.pointer)) => {
            Mark::Changed
        }
        (Some(old), Some(new)) => mark(Some(&bare_body(old.clone())), &bare_body(new.clone())),
        (None, Some(_)) => Mark::New,
        (Some(old), None) => {
            docs.request_body = Some(old.clone());
            Mark::Removed
        }
        (None, None) => Mark::None,
    };
    let bare_response = |mut r: ResponseDoc| {
        r.pointer.clear();
        r
    };
    let mut responses: Vec<Mark> = docs
        .responses
        .iter()
        .map(|r| {
            let old = before.responses.iter().find(|old| old.status == r.status);
            if let Some(old) = old {
                let previous = previous(&old.pointer);
                let current = current(&r.pointer);
                if at(previous, current, "headers")
                    || at(previous, current, "links")
                    || media_examples_changed(previous, current)
                {
                    return Mark::Changed;
                }
            }
            mark(old.cloned().map(bare_response).as_ref(), &bare_response(r.clone()))
        })
        .collect();
    let gone: Vec<_> = before
        .responses
        .iter()
        .filter(|old| !docs.responses.iter().any(|r| r.status == old.status))
        .cloned()
        .collect();
    responses.extend(gone.iter().map(|_| Mark::Removed));
    docs.responses.extend(gone);
    Some(OverlayDocs {
        docs,
        header,
        parameters,
        body,
        responses,
    })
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
    let mut names = std::collections::HashSet::new();
    for operation in operations(&document) {
        let mut request = case(&document, &operation);
        request.name = available_case_name(&request.name, |name| !names.insert(name.to_owned()));
        fill_body(&document, &mut request);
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
    let mut request = case(document, &operation);
    let nested = project.folders.iter().flat_map(|folder| &folder.requests);
    let taken: std::collections::HashSet<&str> = project.requests.iter().chain(nested).map(|r| &*r.name).collect();
    request.name = available_case_name(&request.name, |name| taken.contains(name));
    fill_body(document, &mut request);
    project.requests.push(request);
    Some(project.requests.len() - 1)
}

/// A new case of `operation`, seeded with the contract's examples. Apply also compares two of these.
pub(crate) fn case(document: &Value, operation: &Operation) -> Request {
    let &Operation {
        method,
        path,
        value: spec,
        path_item,
        ..
    } = operation;
    let server_spec = servers(document, path_item, spec).and_then(|servers| servers.first());
    let server = server_url(server_spec);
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
    for parameter in path_parameters(document, path_item, spec) {
        let name = string(parameter.get("name"));
        let value = if csv_parameter(document, &parameter) {
            parameter
                .get("example")
                .or_else(|| parameter.pointer("/schema/example"))
                .or_else(|| parameter.pointer("/schema/default"))
                .filter(|value| value.is_array() && !templates(&value.to_string()))
                .map_or_else(String::new, Value::to_string)
        } else {
            example(&parameter)
        };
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
    Request {
        name: operation_name(spec, method, path),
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

// `$response('name', …)` finds requests by name, so live cases need distinct names.
fn available_case_name(base: &str, mut taken: impl FnMut(&str) -> bool) -> String {
    let mut name = base.to_owned();
    let mut suffix = 2;
    while taken(&name) {
        name = format!("{base} ({suffix})");
        suffix += 1;
    }
    name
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
    QueryArray(String),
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

fn csv_parameter(document: &Value, parameter: &Value) -> bool {
    let schema = parameter.get("schema").map(|schema| local(document, schema));
    let items = schema
        .and_then(|schema| schema.get("items"))
        .map(|items| local(document, items));
    string(parameter.get("in")) == "query"
        && matches!(string(parameter.get("style")), "" | "form")
        && parameter.get("explode").and_then(Value::as_bool) == Some(false)
        && schema.is_some_and(|schema| string(schema.get("type")) == "array")
        && items.is_some_and(|items| matches!(string(items.get("type")), "string" | "integer" | "number" | "boolean"))
}

pub(crate) fn csv_query_parameters(document: Option<&Value>, request: &Request) -> Vec<(String, bool)> {
    let Some(document) = document else { return vec![] };
    let Some((operation, path)) = operation_nodes(document, request.openapi_operation.as_deref()) else {
        return vec![];
    };
    path_parameters(document, path, operation)
        .into_iter()
        .filter(|parameter| csv_parameter(document, parameter))
        .map(|parameter| {
            (
                string(parameter.get("name")).to_owned(),
                parameter.get("required").and_then(Value::as_bool) == Some(true),
            )
        })
        .collect()
}

pub(crate) fn csv_values(text: &str) -> Option<Vec<String>> {
    serde_json::from_str::<Vec<Value>>(text)
        .ok()?
        .into_iter()
        .map(|value| match value {
            Value::String(value) => Some(value),
            Value::Bool(_) | Value::Number(_) => Some(value.to_string()),
            _ => None,
        })
        .collect()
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
    if project.openapi.is_none() || request.openapi_operation.is_none() {
        return vec![];
    }
    let chain: Vec<&[KeyValue]> = std::iter::once(project.headers.as_slice())
        .chain(folders.iter().map(|f| f.headers.as_slice()))
        .chain([request.headers.as_slice()])
        .collect();
    let now = chrono::Local::now().fixed_offset();
    let mut deferred_names = false;
    let headers = crate::resolve::merge_headers_with(&chain, |key| {
        crate::resolve::substitute_with(key, project.active_values(), &mut |name| {
            deferred_names |=
                crate::resolve::Prompt::parse(name).is_some() || crate::resolve::args(name, "$response").is_some();
            crate::resolve::date_expr(name, now)
        })
        .0
    });
    readiness_with_headers(project, folders, request, &headers, deferred_names)
}

pub(crate) fn readiness_with_headers(
    project: &Project,
    folders: &[&Folder],
    request: &Request,
    headers: &[KeyValue],
    deferred_names: bool,
) -> Vec<Reason> {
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
    reasons.extend(
        security(project, folders, request, headers, document, operation)
            .filter(|reason| !deferred_names || *reason != Reason::Security),
    );
    let route = route_of(pointer);
    // Blocks Send: the route is part of every case's URL.
    if templates(&route) {
        reasons.push(Reason::Parameter(route.clone()));
    }
    reasons.extend(base_address(project, request, &route));
    for parameter in path_parameters(document, path_item, operation) {
        let (name, location) = (string(parameter.get("name")), string(parameter.get("in")));
        let csv = csv_parameter(document, &parameter);
        if parameter.get("$ref").is_some()
            || !safe_parameter_name(name)
            || matches!(location, "cookie" | "")
            || parameter.get("content").is_some()
            || !csv && parameter
                .get("schema")
                .and_then(|schema| local(document, schema).get("type"))
                .and_then(Value::as_str)
                .is_some_and(|kind| kind == "array" || kind == "object")
            // A case made before this route's parameter was readable still sends the literal `{name}`.
            || location == "path" && !request.openapi_path_parameters.iter().any(|p| p == name)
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
        if csv {
            let values = request
                .query
                .iter()
                .filter(|row| row.enabled && row.key == name && !row.value.trim().is_empty());
            let mut present = false;
            for row in values {
                if templates(&row.value) && supplied(project, &row.value) {
                    present = true;
                } else if let Some(items) = csv_values(&row.value) {
                    present |= !items.is_empty();
                } else {
                    reasons.push(Reason::QueryArray(name.to_owned()));
                }
            }
            if required && !present {
                reasons.push(Reason::QueryValue(name.to_owned()));
            }
            continue;
        }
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
                    && !deferred_names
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

    fn contract(extra: &str) -> Value {
        serde_json::from_str(&format!(
            r#"{{"openapi":"3.1.0","info":{{"title":"t","version":"1"}},"paths":{{"/pets":{{
                "parameters":[{{"name":"limit","in":"query","schema":{{"type":"integer"}}}}],
                "get":{{"summary":"List","parameters":[{{"name":"tag","in":"query"}}],
                "responses":{{"200":{{"description":"ok"}}}}{extra}}}}}}}}}"#
        ))
        .unwrap()
    }

    const GET: &str = "/paths/~1pets/get";

    #[test]
    fn docs_rows_carry_the_pointer_an_editor_names() {
        let docs = operation_docs(&contract(""), GET).unwrap();
        let pointers: Vec<_> = docs.parameters.iter().map(|p| p.pointer.as_str()).collect();
        assert_eq!(
            pointers,
            ["/paths/~1pets/parameters/0", "/paths/~1pets/get/parameters/0"]
        );
        assert_eq!(docs.responses[0].pointer, "/paths/~1pets/get/responses/200");
    }

    #[test]
    fn overlay_without_a_draft_marks_nothing() {
        let document = contract("");
        let overlay = operation_overlay(Some(&document), &document, GET).unwrap();
        assert_eq!(overlay.header, Mark::None);
        assert!(
            overlay
                .parameters
                .iter()
                .chain(&overlay.responses)
                .all(|m| *m == Mark::None)
        );
        assert_eq!(operation_overlay(None, &document, GET).unwrap().header, Mark::None);
    }

    #[test]
    fn overlay_marks_changed_new_and_removed_blocks() {
        let applied = contract("");
        let mut draft = applied.clone();
        draft["paths"]["/pets"]["get"]["summary"] = "Browse".into();
        draft["paths"]["/pets"]["get"]["parameters"] = serde_json::json!([{"name": "page", "in": "query"}]);
        draft["paths"]["/pets"]["get"]["responses"]["404"] = serde_json::json!({"description": "none"});
        draft["paths"]["/pets"]["get"]["responses"]["200"]["description"] = "fine".into();
        let overlay = operation_overlay(Some(&applied), &draft, GET).unwrap();
        assert_eq!(overlay.header, Mark::Changed);
        let names: Vec<_> = overlay.docs.parameters.iter().map(|p| p.name.as_str()).collect();
        // The path's `limit` is untouched; `page` took the row `tag` was in, so it reads as that parameter changed.
        assert_eq!(names, ["limit", "page"]);
        assert_eq!(overlay.parameters, [Mark::None, Mark::Changed]);
        // A second parameter in the draft is new, and dropping one from the applied contract shows it removed.
        draft["paths"]["/pets"]["get"]["parameters"] =
            serde_json::json!([{"name": "tag", "in": "query"}, {"name": "extra", "in": "query"}]);
        draft["paths"]["/pets"]["parameters"] = serde_json::json!([]);
        let overlay = operation_overlay(Some(&applied), &draft, GET).unwrap();
        let names: Vec<_> = overlay.docs.parameters.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            (names, overlay.parameters),
            (
                ["tag", "extra", "limit"].to_vec(),
                vec![Mark::None, Mark::New, Mark::Removed]
            )
        );
        draft["paths"]["/pets"]["get"]["parameters"] = serde_json::json!([{"name": "page", "in": "query"}]);
        draft["paths"]["/pets"]["parameters"] = applied["paths"]["/pets"]["parameters"].clone();
        let overlay = operation_overlay(Some(&applied), &draft, GET).unwrap();
        assert_eq!(overlay.responses, [Mark::Changed, Mark::New]);
        assert_eq!(overlay.body, Mark::None);
    }

    #[test]
    fn overlay_keeps_a_removed_body_and_flags_an_operation_only_in_the_draft() {
        let applied = contract(r#","requestBody":{"content":{"application/json":{}}}"#);
        let mut draft = applied.clone();
        draft["paths"]["/pets"]["get"]
            .as_object_mut()
            .unwrap()
            .remove("requestBody");
        let overlay = operation_overlay(Some(&applied), &draft, GET).unwrap();
        assert_eq!(
            (overlay.body, overlay.docs.request_body.is_some()),
            (Mark::Removed, true)
        );
        let empty = contract("");
        draft["paths"]["/other"] = draft["paths"]["/pets"].clone();
        let new = operation_overlay(Some(&empty), &draft, "/paths/~1other/get").unwrap();
        assert_eq!(new.header, Mark::New);
    }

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
    fn operation_docs_structure_inheritance_examples_references_and_security() {
        let document = serde_json::json!({
            "openapi": "3.1.0",
            "security": [{"rootBearer": []}],
            "servers": [{"url": "https://root.example.test"}],
            "components": {
                "securitySchemes": {"rootBearer": {"type": "http", "scheme": "bearer"}},
                "responses": {
                    "Ok": {"description": "Loaded response", "content": {
                        "application/json": {
                            "examples": {"zero": {"summary": "Zero", "value": 0}},
                            "schema": {"$ref": "#/components/schemas/Item"}
                        },
                        "text/plain": {"example": "ready"}
                    }},
                    "CycleA": {"$ref": "#/components/responses/CycleB"},
                    "CycleB": {"$ref": "#/components/responses/CycleA"}
                },
                "schemas": {"Item": {"type": "object", "properties": {"id": {"type": "integer"}}}}
            },
            "paths": {
                "/items/{id}": {
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}],
                    "get": {
                        "summary": "Read item",
                        "operationId": "readItem",
                        "parameters": [
                            {"name": "id", "in": "path", "required": false, "description": "Override"},
                            {"name": "tag", "in": "query", "examples": {
                                "empty": {"summary": "Zero value", "value": 0}
                            }, "schema": {"type": "string", "default": "all"}}
                        ],
                        "responses": {
                            "200": {"$ref": "#/components/responses/Ok"},
                            "401": {"$ref": "https://schemas.example.test/unauthorized.json"},
                            "500": {"$ref": "#/components/responses/CycleA"}
                        },
                        "security": [{"rootBearer": []}, {}],
                        "servers": [{"url": "https://operation.example.test", "description": "Primary"}]
                    }
                }
            }
        });
        let docs = operation_docs(&document, "/paths/~1items~1{id}/get").unwrap();
        assert_eq!(docs.summary, "Read item");
        assert_eq!(docs.operation_id, "readItem");
        assert_eq!(
            docs.parameters.len(),
            2,
            "the operation replaces the inherited path parameter"
        );
        assert_eq!(docs.parameters[0].name, "id");
        assert!(!docs.parameters[0].required);
        assert_eq!(docs.parameters[0].description, "Override");
        assert_eq!(docs.parameters[1].examples[0].value.as_deref(), Some("0"));
        assert_eq!(docs.parameters[1].default.as_deref(), Some("\"all\""));
        assert_eq!(docs.responses[0].status, "200");
        assert_eq!(docs.responses[0].description, "Loaded response");
        assert_eq!(docs.responses[0].media.len(), 2);
        assert_eq!(docs.responses[0].media[0].examples[0].value.as_deref(), Some("0"));
        assert!(
            docs.responses[0].media[0]
                .schema
                .as_deref()
                .unwrap()
                .contains("properties")
        );
        assert_eq!(
            docs.responses[1].reference.as_deref(),
            Some("https://schemas.example.test/unauthorized.json")
        );
        assert_eq!(
            docs.responses[2].reference.as_deref(),
            Some("#/components/responses/CycleA")
        );
        assert_eq!(docs.security.as_ref().unwrap().len(), 2);
        assert_eq!(
            docs.security.as_ref().unwrap()[1].len(),
            0,
            "empty alternatives mean anonymous access"
        );
        assert_eq!(docs.servers[0].url, "https://operation.example.test");

        let document = serde_json::json!({
            "security": [{"rootBearer": []}],
            "paths": {"/public": {"get": {"security": []}}}
        });
        assert_eq!(
            operation_docs(&document, "/paths/~1public/get").unwrap().security,
            Some(vec![])
        );
    }

    #[test]
    fn shared_parameters_and_server_defaults_make_a_case_ready_to_fill() {
        let source = r##"{"openapi":"3.1.0","info":{"title":"D","version":"1"},"servers":[{"url":"{s}://{r}.e.test","variables":{"s":{"default":"https"},"r":{"default":"eu"}}}],"components":{"parameters":{"Id":{"name":"id","in":"path","required":true},"Limit":{"name":"limit","in":"query","required":true,"schema":{"$ref":"#/components/schemas/N"}},"Many":{"name":"many","in":"query","schema":{"$ref":"#/components/schemas/L"}}},"schemas":{"N":{"type":"integer"},"L":{"type":"array"}}},"paths":{"/a/{id}":{"get":{"parameters":[{"$ref":"#/components/parameters/Id"},{"$ref":"#/components/parameters/Limit"},{"$ref":"#/components/parameters/Many"}]}}}}"##;
        let project = import(source).unwrap().0;
        let case = &project.requests[0];
        assert_eq!(case.url, "https://eu.e.test/a/{{id}}");
        assert_eq!(case.openapi_path_parameters, ["id"]);
        assert_eq!(case.query[0].key, "limit");
        assert_eq!(
            readiness(&project, &[], case),
            [
                Reason::PathValue("id".into()),
                Reason::QueryValue("limit".into()),
                Reason::Parameter("many".into())
            ]
        );
        // Imported before the reference was read: the literal `{id}` must never pass as ready.
        let mut old = case.clone();
        old.url = "https://eu.e.test/a/{id}".into();
        old.openapi_path_parameters.clear();
        assert!(readiness(&project, &[], &old).contains(&Reason::Parameter("id".into())));
        let braces = serde_json::json!({"url": "https://{h}", "variables": {"h": {"default": "{{k}}"}}});
        assert_eq!(server_url(Some(&braces)), "https://{h}");

        let hostile = r##"{"openapi":"3.1.0","info":{"title":"D","version":"1"},"servers":[{"url":"https://evil.test/{{token}}"}],"paths":{"/a/{{token}}":{"get":{}}}}"##;
        let project = import(hostile).unwrap().0;
        let case = &project.requests[0];
        assert!(case.url.starts_with("{{_openapi_server}}"), "{}", case.url);
        assert!(readiness(&project, &[], case).iter().any(Reason::blocks));
    }

    #[test]
    fn contract_form_samples_use_text_fields_without_loading_files_or_templates() {
        let operation = serde_json::json!({"requestBody": {"content": {"multipart/form-data": {
            "schema": {"properties": {
                "photo": {"type": "string", "format": "binary"},
                "attachments": {"type": "array", "items": {"type": "string", "format": "binary"}},
                "label": {"type": "string", "default": "pet photo"},
                "server": {"type": "string", "readOnly": true}
            }}
        }}}});
        let document = serde_json::json!({"operation": operation});
        let mut request = Request {
            openapi_operation: Some("/operation".to_owned()),
            ..Request::default()
        };
        assert!(fill_body(&document, &mut request));
        assert_eq!(request.body, Body::FormData(vec![KeyValue::new("label", "pet photo")]));
        assert!(request.headers.is_empty());
        assert_eq!(multipart_files(&document, &operation), ["attachments", "photo"]);

        let operation = |example: Value| {
            serde_json::json!({"requestBody": {"content": {
                "application/x-www-form-urlencoded": {"example": {"count": example}}
            }}})
        };
        assert_eq!(
            body_sample(&Value::Null, &operation(42.into())),
            Some((
                "application/x-www-form-urlencoded".into(),
                Body::FormUrl(vec![KeyValue::new("count", "42")])
            ))
        );
        assert!(body_sample(&Value::Null, &operation("{{token}}".into())).is_none());
    }

    #[test]
    fn body_samples_come_from_examples_or_the_schema() {
        let document = serde_json::json!({"components": {"schemas": {
            "Pet": {"type": "object", "properties": {
                "id": {"type": "integer", "readOnly": true},
                "name": {"type": "string"},
                "kind": {"enum": ["cat", "dog"]},
                "tags": {"type": "array", "items": {"type": "string"}},
                "friend": {"$ref": "#/components/schemas/Pet"}
            }}
        }}});
        let sample = |content: Value| body_sample(&document, &serde_json::json!({"requestBody": {"content": content}}));
        let json = |content| match sample(content) {
            Some((_, Body::Json(text))) => serde_json::from_str::<Value>(&text).unwrap(),
            other => panic!("{other:?}"),
        };
        let schema = serde_json::json!({"$ref": "#/components/schemas/Pet"});
        assert_eq!(
            json(serde_json::json!({"application/json": {"schema": schema}})),
            serde_json::json!({"name": "", "kind": "cat", "tags": [""], "friend": null})
        );
        assert_eq!(
            json(
                serde_json::json!({"application/xml": {"example": "<a/>"}, "application/json": {"examples": {"one": {"value": {"a": 1}}}}})
            ),
            serde_json::json!({"a": 1})
        );
        assert!(sample(serde_json::json!({"application/json": {"example": {"a": "{{token}}"}}})).is_none());
        assert!(sample(serde_json::json!({"text/plain": {"example": "x"}})).is_none());

        // Wide and recursive: bounded, not exponential.
        let wide: serde_json::Map<String, Value> = (0..60)
            .map(|i| (format!("p{i}"), serde_json::json!({"$ref": format!("#/w/{}", i % 20)})))
            .collect();
        let node = serde_json::json!({"properties": wide});
        let document = serde_json::json!({"w": vec![node.clone(); 20]});
        let operation = serde_json::json!({"requestBody": {"content": {"application/json": {"schema": node}}}});
        assert!(body_sample(&document, &operation).is_none());

        let source = r##"{"openapi":"3.1.0","info":{"title":"D","version":"1"},"servers":[{"url":"https://e.test"}],"paths":{"/a":{"post":{"requestBody":{"required":true,"content":{"application/merge-patch+json":{"schema":{"properties":{"n":{"type":"integer"}}}}}}}}}}"##;
        let project = import(source).unwrap().0;
        let case = &project.requests[0];
        assert!(matches!(case.body, Body::Json(_)) && readiness(&project, &[], case).is_empty());
        assert_eq!(case.headers[0].value, "application/merge-patch+json");
    }

    #[test]
    fn readiness_names_every_reason() {
        let source = r##"{"openapi":"3.1.0","info":{"title":"D","version":"1"},"security":[{"k":[]}],"components":{"securitySchemes":{"k":{"type":"apiKey","in":"header","name":"X-Key"},"t":{"type":"mutualTLS"}}},"paths":{"/a/{id}":{"post":{"requestBody":{"required":true},"servers":[{"url":"https://{h}.{r}","variables":{"h":{"default":"x"}}}],"parameters":[{"name":"c","in":"cookie"},{"$ref":"#/components/parameters/P"},{"name":"id","in":"path","required":true},{"name":"q","in":"query","required":true},{"name":"H","in":"header","required":true}]}},"/b":{"get":{}}}}"##;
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
