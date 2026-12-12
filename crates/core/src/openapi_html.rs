//! A self-contained, read-only HTML view of a retained OpenAPI contract.

use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd, html};
use serde_json::Value;

/// A description as HTML. Raw HTML is shown as text, images keep only their alt text and nothing but web, mail and
/// in-page links stays a link, so a shared contract cannot run or load anything.
fn markdown(text: &str) -> String {
    let safe = |url: &str| {
        let url = url.to_ascii_lowercase();
        ["http:", "https:", "mailto:", "#"].iter().any(|p| url.starts_with(p))
    };
    // Links cannot nest, so one flag pairs each end with its start.
    let mut dropped_link = false;
    let mut json_block: Option<String> = None;
    let events =
        Parser::new_ext(text, Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES).filter_map(|event| match event {
            Event::Start(Tag::CodeBlock(ref kind))
                if match kind {
                    CodeBlockKind::Indented => true,
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .is_none_or(|lang| lang.eq_ignore_ascii_case("json")),
                } =>
            {
                json_block = Some(String::new());
                None
            }
            Event::Text(ref text) if json_block.is_some() => {
                json_block.as_mut().unwrap().push_str(text);
                None
            }
            Event::End(TagEnd::CodeBlock) if json_block.is_some() => {
                let text = json_block.take().unwrap();
                let body = if serde_json::from_str::<Value>(&text).is_ok() {
                    highlight_json(&text)
                } else {
                    escape(&text)
                };
                Some(Event::Html(format!("<pre><code>{body}</code></pre>\n").into()))
            }
            Event::Code(ref code)
                if matches!(code.trim_start().as_bytes().first(), Some(b'{' | b'['))
                    && serde_json::from_str::<Value>(code).is_ok() =>
            {
                Some(Event::InlineHtml(
                    format!("<code>{}</code>", highlight_json(code)).into(),
                ))
            }
            Event::Html(raw) | Event::InlineHtml(raw) => Some(Event::Text(raw)),
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => None,
            Event::Start(Tag::Link {
                link_type,
                ref dest_url,
                ..
            }) if link_type != LinkType::Email && !safe(dest_url) => {
                dropped_link = true;
                None
            }
            Event::End(TagEnd::Link) if std::mem::take(&mut dropped_link) => None,
            other => Some(other),
        });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out.replace(
        "<table>",
        "<div class=\"table-scroll\" role=\"region\" aria-label=\"Table\" tabindex=\"0\"><table>",
    )
    .replace("</table>", "</table></div>")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn json(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".into())
}

// Input is valid JSON; scan its original bytes so large numbers and formatting remain unchanged.
fn highlight_json(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let class = match bytes[at] {
            b'"' => {
                at += 1;
                while at < bytes.len() {
                    match bytes[at] {
                        b'\\' => at += 2,
                        b'"' => {
                            at += 1;
                            break;
                        }
                        _ => at += 1,
                    }
                }
                if bytes[at..].iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b':') {
                    "key"
                } else {
                    "string"
                }
            }
            b'-' | b'0'..=b'9' => {
                at += 1;
                while at < bytes.len() && matches!(bytes[at], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-') {
                    at += 1;
                }
                "number"
            }
            b't' | b'f' | b'n' => {
                while at < bytes.len() && bytes[at].is_ascii_alphabetic() {
                    at += 1;
                }
                "literal"
            }
            _ => {
                at += 1;
                out.push_str(&escape(&text[start..at]));
                continue;
            }
        };
        out.push_str(&format!(
            "<span class=\"json-{class}\">{}</span>",
            escape(&text[start..at])
        ));
    }
    out
}

const STYLE: &str = r#"
:root { color-scheme: light dark; --canvas:#f3f6fa; --surface:#fff; --ink:#1d2b3e; --muted:#52657a; --line:#d7e1eb; --code:#eef3f8; --link:#155e9a; --warn:#8a3b00; }
@media (prefers-color-scheme:dark) { :root { --canvas:#111d2a; --surface:#192a3a; --ink:#e5edf5; --muted:#afc0d0; --line:#354b5e; --code:#10202e; --link:#8fc9f5; --warn:#ffc080; } }
* { box-sizing:border-box; }
html { scroll-behavior:smooth; }
body { margin:0 auto; max-width:1500px; padding:0 2rem 4rem; background:var(--canvas); color:var(--ink); font:16px/1.6 system-ui,sans-serif; overflow-wrap:anywhere; }
header { padding:2rem 0 1rem; max-width:80ch; }
h1 { font-size:clamp(2rem,4vw,3rem); line-height:1.15; letter-spacing:-.035em; margin:0 0 .5rem; }
h2 { font-size:1.35rem; letter-spacing:-.02em; }
h3 { font-size:1.15rem; }
h4 { margin-bottom:.5rem; }
header > p, .meta { color:var(--muted); }
a { color:var(--link); }
a:focus-visible, summary:focus-visible, input:focus-visible, .table-scroll:focus-visible { outline:3px solid var(--link); outline-offset:3px; }
.navigation-toggle { display:inline-flex; gap:.5rem; align-items:center; margin:0 0 1rem; cursor:pointer; }
nav { border-bottom:1px solid var(--line); padding:0 0 1.5rem; max-height:40vh; overflow:auto; }
#show-navigation:not(:checked) ~ .layout nav { display:none; }
nav h2 { margin-top:0; }
nav ul { list-style:none; padding:0; margin:0; }
nav > ul > li { color:var(--muted); font-weight:700; margin:1.2rem 0; }
nav li li { margin:.25rem 0; font-weight:400; }
nav a { display:block; padding:.45rem .5rem; border-radius:6px; text-decoration:none; color:var(--ink); font-size:.875rem; }
nav a:hover { background:var(--code); }
nav a code { font-size:.9em; }
main { min-width:0; }
article, main > section { background:var(--surface); border:1px solid var(--line); border-radius:6px; margin:.6rem 0; min-width:0; scroll-margin-top:1rem; }
main > section { padding:1.5rem 2rem; }
article.operation-get { border-color:#61affe; } article.operation-post { border-color:#49cc90; } article.operation-put, article.operation-patch { border-color:#e6a02a; } article.operation-delete { border-color:#f08080; }
article > details { border:0; padding:0; }
article > details > summary { display:flex; align-items:center; gap:.75rem; flex-wrap:wrap; padding:.75rem; list-style:none; background:var(--code); }
article > details > summary::-webkit-details-marker { display:none; }
article > details > summary::after { content:'▾'; margin-left:auto; }
article > details[open] > summary::after { content:'▴'; }
article > details[open] > summary { margin:0; }
.operation-body { padding:1rem 1.5rem; }
.operation-body > div > :is(p, ul, ol, blockquote) { max-width:80ch; }
article p { margin:.75rem 0; }
code, pre { font-family:ui-monospace,monospace; }
pre { white-space:pre-wrap; overflow-wrap:anywhere; overflow:auto; background:var(--code); padding:1rem; border-radius:6px; font-size:.875rem; }
.example-body { max-height:25rem; overflow:auto; }
.parameter, .response { border-top:1px solid var(--line); padding:1rem 0; }
.parameter-heading, .response-heading { display:flex; gap:.75rem; align-items:baseline; flex-wrap:wrap; }
.parameter-description, .response-description { max-width:80ch; }
.parameter-value { margin:.25rem 0; font-size:.9rem; color:var(--muted); }
.parameter-value code { color:var(--ink); }
.json-key { color:#1757a0; } .json-string { color:#18713d; } .json-number { color:#9b3c13; } .json-literal { color:#703fa0; }
@media (prefers-color-scheme:dark) { .json-key { color:#92c5ff; } .json-string { color:#9edda8; } .json-number { color:#ffc092; } .json-literal { color:#d7b1ff; } }
details { border-top:1px solid var(--line); padding:.75rem 0; }
summary { cursor:pointer; font-weight:600; }
details[open] > summary { margin-bottom:.5rem; }
.method { display:inline-block; min-width:4.25rem; padding:.18rem .4rem; border-radius:4px; font-size:.75rem; line-height:1.5; font-weight:750; text-align:center; background:#dceafa; color:#164e7a; }
.method-post { background:#dcf3e8; color:#145d3d; } .method-put, .method-patch { background:#fff0ce; color:#704a00; } .method-delete { background:#fae0e0; color:#8c2929; }
.warning { color:var(--warn); }
.table-scroll { max-width:100%; overflow-x:auto; margin:1rem 0; }
table { width:100%; border-collapse:collapse; overflow-wrap:normal; }
th, td { padding:.5rem; border:1px solid var(--line); text-align:left; vertical-align:top; min-width:6rem; overflow-wrap:normal; word-break:normal; }
@media (min-width:900px) { .layout { display:grid; grid-template-columns:19rem minmax(0,1fr); column-gap:3rem; } #show-navigation:not(:checked) ~ .layout { grid-template-columns:minmax(0,1fr); } nav { border:0; position:sticky; top:1.5rem; align-self:start; max-height:calc(100vh - 3rem); overflow:auto; } }
@media (max-width:600px) { body { padding:0 1rem 2rem; } header { padding:2rem 0 1rem; } main > section, .operation-body { padding:1.25rem; } }
@media (prefers-reduced-motion:reduce) { html { scroll-behavior:auto; } }
@media print { body { background:white; color:black; } .layout { display:block; } nav { position:static; max-height:none; } article, main > section { break-inside:avoid; } }
"#;

pub(crate) fn refs(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(object) => {
            if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
                found.push(reference.into());
            }
            for child in object.values() {
                refs(child, found);
            }
        }
        Value::Array(items) => {
            for child in items {
                refs(child, found);
            }
        }
        _ => {}
    }
}

fn section(title: &str, value: Option<&Value>) -> String {
    let Some(value) = value else { return String::new() };
    if value.is_null() {
        return String::new();
    }
    format!(
        "<details><summary>{}</summary><pre>{}</pre></details>",
        escape(title),
        highlight_json(&json(value))
    )
}

// References are untrusted and may be cyclic; only local JSON pointers are followed.
fn local<'a>(document: &'a Value, value: &'a Value) -> Option<&'a Value> {
    let mut value = value;
    let mut seen = Vec::new();
    while let Some(reference) = value.get("$ref").and_then(Value::as_str) {
        if !reference.starts_with("#/") || seen.len() == 32 || seen.contains(&reference) {
            return None;
        }
        seen.push(reference);
        value = document.pointer(&reference[1..])?;
    }
    Some(value)
}

fn example_body(value: &Value, media: &str) -> String {
    let is_json = media.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let is_json = is_json == "application/json" || is_json.ends_with("+json");
    let body = if is_json || !value.is_string() {
        highlight_json(&json(value))
    } else {
        escape(value.as_str().unwrap_or(""))
    };
    format!("<pre class=\"example-body\">{body}</pre>")
}

fn parameter_value(label: &str, value: &Value) -> String {
    if !value.is_array() && !value.is_object() {
        let text = match value {
            Value::String(s) => s.clone(),
            _ => json(value),
        };
        if text.len() <= 120 && !text.contains('\n') {
            return format!(
                "<p class=\"parameter-value\">{}: <code>{}</code></p>",
                escape(label),
                escape(&text)
            );
        }
    }
    format!("<p>{}</p>{}", escape(label), example_body(value, "application/json"))
}

fn parameter_html(document: &Value, original: &Value) -> String {
    let Some(parameter) = local(document, original) else {
        return format!(
            "<div class=\"parameter warning\">Parameter reference not loaded{}</div>",
            section("Details", Some(original))
        );
    };
    let schema = parameter.get("schema").and_then(|v| local(document, v));
    let name = parameter.get("name").and_then(Value::as_str).unwrap_or("Parameter");
    let location = parameter.get("in").and_then(Value::as_str).unwrap_or("");
    let kind = schema
        .and_then(|v| v.get("type"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            _ => json(v),
        })
        .unwrap_or_default();
    let format = schema
        .and_then(|v| v.get("format"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut html = format!(
        "<div class=\"parameter\"><div class=\"parameter-heading\"><strong><code>{}</code></strong><span class=\"meta\">{} {} {}{}</span></div>",
        escape(name),
        escape(location),
        escape(&kind),
        escape(format),
        if parameter.get("required").and_then(Value::as_bool) == Some(true) {
            " · required"
        } else {
            ""
        }
    );
    if let Some(description) = parameter.get("description").and_then(Value::as_str) {
        html.push_str(&format!(
            "<div class=\"parameter-description\">{}</div>",
            markdown(description)
        ));
    }
    let example = parameter.get("example").or_else(|| {
        parameter
            .get("examples")
            .is_none()
            .then(|| schema.and_then(|s| s.get("example")))
            .flatten()
    });
    if let Some(example) = example {
        html.push_str(&parameter_value("Example", example));
    }
    if parameter.get("example").is_none() {
        if let Some(examples) = parameter.get("examples").and_then(Value::as_object) {
            for (name, original_example) in examples {
                if let Some(example) = local(document, original_example) {
                    let label = example.get("summary").and_then(Value::as_str).unwrap_or(name);
                    if let Some(value) = example.get("value") {
                        html.push_str(&parameter_value(&format!("Example: {label}"), value));
                    } else if let Some(url) = example.get("externalValue").and_then(Value::as_str) {
                        html.push_str(&format!(
                            "<p class=\"warning\">External example not loaded: <code>{}</code></p>",
                            escape(url)
                        ));
                    }
                } else {
                    html.push_str(&format!(
                        "<p class=\"warning\">Example reference not loaded: {}</p>",
                        escape(name)
                    ));
                }
            }
        } else if example.is_none()
            && let Some(examples) = schema.and_then(|s| s.get("examples")).and_then(Value::as_array)
        {
            for value in examples {
                html.push_str(&parameter_value("Schema example", value));
            }
        }
    }
    if let Some(default) = schema.and_then(|s| s.get("default")) {
        html.push_str(&parameter_value("Default", default));
    }
    html.push_str("</div>");
    html
}

fn response_html(document: &Value, status: &str, original: &Value, open: bool) -> String {
    let Some(response) = local(document, original) else {
        return format!(
            "<div class=\"response\"><strong>{}</strong> <span class=\"warning\">Reference not loaded</span>{}</div>",
            escape(status),
            section("Details", Some(original))
        );
    };
    let mut html = format!(
        "<div class=\"response\"><div class=\"response-heading\"><strong><code>{}</code></strong>{}</div>",
        escape(status),
        if status == "Request body" && response.get("required").and_then(Value::as_bool) == Some(true) {
            "<span class=\"meta\">required</span>"
        } else {
            ""
        }
    );
    if let Some(description) = response.get("description").and_then(Value::as_str) {
        html.push_str(&format!(
            "<div class=\"response-description\">{}</div>",
            markdown(description)
        ));
    }
    if let Some(content) = response.get("content").and_then(Value::as_object) {
        if !content.is_empty() {
            html.push_str(if open {
                "<details open><summary>Examples and schemas</summary>"
            } else {
                "<details><summary>Examples and schemas</summary>"
            });
        }
        for (media, spec) in content {
            html.push_str(&format!("<p><strong>{}</strong></p>", escape(media)));
            let schema = spec.get("schema").and_then(|v| local(document, v));
            if let Some(example) = spec.get("example") {
                html.push_str("<p>Example</p>");
                html.push_str(&example_body(example, media));
            } else if let Some(examples) = spec.get("examples").and_then(Value::as_object) {
                let first_value = examples
                    .values()
                    .position(|example| local(document, example).and_then(|v| v.get("value")).is_some())
                    .unwrap_or(0);
                for (index, (name, original_example)) in examples.iter().enumerate() {
                    if let Some(example) = local(document, original_example) {
                        let label = example.get("summary").and_then(Value::as_str).unwrap_or(name);
                        if index == first_value {
                            html.push_str(&format!("<p><strong>{}</strong></p>", escape(label)));
                        } else {
                            html.push_str(&format!("<details><summary>{}</summary>", escape(label)));
                        }
                        if let Some(description) = example.get("description").and_then(Value::as_str) {
                            html.push_str(&markdown(description));
                        }
                        if let Some(value) = example.get("value") {
                            html.push_str(&example_body(value, media));
                        } else if let Some(url) = example.get("externalValue").and_then(Value::as_str) {
                            html.push_str(&format!(
                                "<p class=\"warning\">External example not loaded: <code>{}</code></p>",
                                escape(url)
                            ));
                        }
                        if index != first_value {
                            html.push_str("</details>");
                        }
                    } else {
                        html.push_str(&format!(
                            "<p class=\"warning\">Example reference not loaded: {}</p>",
                            escape(name)
                        ));
                        html.push_str(&section("Example details", Some(original_example)));
                    }
                }
            } else if let Some(schema) = schema {
                if let Some(example) = schema.get("example") {
                    html.push_str("<p>Schema example</p>");
                    html.push_str(&example_body(example, media));
                } else if let Some(examples) = schema.get("examples").and_then(Value::as_array) {
                    for (index, example) in examples.iter().enumerate() {
                        if index == 0 {
                            html.push_str("<p>Schema example</p>");
                        } else {
                            html.push_str(&format!("<details><summary>Schema example {}</summary>", index + 1));
                        }
                        html.push_str(&example_body(example, media));
                        if index != 0 {
                            html.push_str("</details>");
                        }
                    }
                }
            }
            if let Some(original_schema) = spec.get("schema") {
                html.push_str(&section("Schema", Some(schema.unwrap_or(original_schema))));
            }
        }
        if !content.is_empty() {
            html.push_str("</details>");
        }
    }
    html.push_str("</div>");
    html
}

fn response_has_example(document: &Value, response: &Value) -> bool {
    local(document, response)
        .and_then(|v| v.get("content"))
        .and_then(Value::as_object)
        .is_some_and(|content| {
            content.values().any(|spec| {
                if spec.get("example").is_some() {
                    true
                } else if let Some(examples) = spec.get("examples").and_then(Value::as_object) {
                    examples
                        .values()
                        .any(|example| local(document, example).and_then(|v| v.get("value")).is_some())
                } else {
                    spec.get("schema")
                        .and_then(|s| local(document, s))
                        .is_some_and(|schema| {
                            schema.get("example").is_some()
                                || schema
                                    .get("examples")
                                    .and_then(Value::as_array)
                                    .is_some_and(|v| !v.is_empty())
                        })
                }
            })
        })
}

fn extensions(value: &Value) -> Option<Value> {
    let values: serde_json::Map<String, Value> = value
        .as_object()?
        .iter()
        .filter(|(name, _)| name.starts_with("x-"))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    (!values.is_empty()).then_some(Value::Object(values))
}

/// The preview of an unapplied draft, which must not pass for the published contract.
pub fn render_draft(document: &Value) -> String {
    // Document text is escaped, so this tag can only be ours.
    render(document).replacen(
        "<header>",
        "<header><p class=\"warning\"><strong>DRAFT — not applied</strong></p>",
        1,
    )
}

/// Renders the current contract value. No document text is interpreted as markup or fetched as a reference.
pub fn render(document: &Value) -> String {
    let info = document.get("info").unwrap_or(&Value::Null);
    let title = info.get("title").and_then(Value::as_str).unwrap_or("API documentation");
    let description = info.get("description").and_then(Value::as_str).unwrap_or("");
    let version = info.get("version").and_then(Value::as_str).unwrap_or("");
    let mut html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\"><title>{}</title><style>{}</style></head><body><header><h1>{}</h1><p>API version: {}</p><div class=\"api-description\">{}</div></header>",
        escape(title),
        STYLE,
        escape(title),
        escape(version),
        markdown(description)
    );

    let mut operations = Vec::new();
    let mut tags = Vec::new();
    if let Some(paths) = document.get("paths").and_then(Value::as_object) {
        for (path, path_item) in paths {
            let Some(path_item) = path_item.as_object() else {
                continue;
            };
            for (method, operation) in path_item {
                if !matches!(
                    method.as_str(),
                    "get" | "put" | "post" | "delete" | "options" | "head" | "patch" | "trace"
                ) {
                    continue;
                }
                let id = format!("op-{}", operations.len());
                let operation_tags: Vec<String> = operation
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|values| values.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    .filter(|values: &Vec<String>| !values.is_empty())
                    .unwrap_or_else(|| vec!["Other".into()]);
                for tag in &operation_tags {
                    if !tags.iter().any(|existing: &String| existing == tag) {
                        tags.push(tag.clone());
                    }
                }
                let summary = operation.get("summary").and_then(Value::as_str).unwrap_or("");
                operations.push((
                    id,
                    operation_tags,
                    path.clone(),
                    method.clone(),
                    summary.to_owned(),
                    path_item.get("parameters"),
                    path_item.get("servers"),
                    operation,
                ));
            }
        }
    }

    html.push_str("<input type=\"checkbox\" id=\"show-navigation\" checked><label class=\"navigation-toggle\" for=\"show-navigation\">Show navigation</label><div class=\"layout\"><nav aria-label=\"API operations\"><h2>Operations</h2><ul>");
    for tag in &tags {
        html.push_str(&format!("<li>{}<ul>", escape(tag)));
        for (id, _, path, method, summary, _, _, _) in operations.iter().filter(|o| o.1.contains(tag)) {
            html.push_str(&format!(
                "<li><a href=\"#{}\"><span class=\"method method-{}\">{}</span> <code>{}</code> {}</a></li>",
                id,
                method,
                escape(&method.to_ascii_uppercase()),
                escape(path),
                escape(summary)
            ));
        }
        html.push_str("</ul></li>");
    }
    html.push_str("</ul></nav><main><h2>API operations</h2>");

    if let Some(servers) = document.get("servers") {
        html.push_str(&format!(
            "<div id=\"api-servers\">{}</div>",
            section("Servers", Some(servers))
        ));
    }
    if let Some(security) = document.get("security") {
        html.push_str(&format!(
            "<div id=\"api-security\">{}</div>",
            section("Security", Some(security))
        ));
    }
    html.push_str(&section("API extensions", extensions(document).as_ref()));
    html.push_str(&section("Info extensions", extensions(info).as_ref()));

    operations.sort_by_key(|operation| tags.iter().position(|tag| tag == &operation.1[0]).unwrap_or(usize::MAX));
    let mut previous_tag = None;
    for (index, (id, operation_tags, path, method, summary, inherited_parameters, path_servers, operation)) in
        operations.into_iter().enumerate()
    {
        if previous_tag.as_ref() != operation_tags.first() {
            html.push_str(&format!("<h2>{}</h2>", escape(&operation_tags[0])));
            previous_tag = operation_tags.first().cloned();
        }
        html.push_str(&format!("<article id=\"{}\" class=\"operation-{}\"><details><summary><span class=\"method method-{}\">{}</span> <code>{}</code> <span>{}</span></summary><div class=\"operation-body\">", id, method, method, escape(&method.to_ascii_uppercase()), escape(&path), escape(&summary)));
        if let Some(operation_id) = operation.get("operationId").and_then(Value::as_str) {
            html.push_str(&format!("<p>Operation ID: <code>{}</code></p>", escape(operation_id)));
        }
        if let Some(description) = operation.get("description").and_then(Value::as_str) {
            html.push_str(&format!("<div>{}</div>", markdown(description)));
        }
        let mut parameters = inherited_parameters
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(overrides) = operation.get("parameters").and_then(Value::as_array) {
            for parameter in overrides {
                let resolved = local(document, parameter).unwrap_or(parameter);
                if let (Some(name), Some(location)) = (resolved.get("name"), resolved.get("in")) {
                    parameters.retain(|inherited| {
                        let inherited = local(document, inherited).unwrap_or(inherited);
                        inherited.get("name") != Some(name) || inherited.get("in") != Some(location)
                    });
                }
                parameters.push(parameter.clone());
            }
        }
        if !parameters.is_empty() {
            html.push_str("<h4>Parameters</h4>");
            for parameter in &parameters {
                html.push_str(&parameter_html(document, parameter));
            }
        }
        if let Some(body) = operation.get("requestBody") {
            html.push_str(&response_html(document, "Request body", body, true));
        }
        if let Some(servers) = operation.get("servers").or(path_servers) {
            html.push_str(&section("Servers", Some(servers)));
        } else if document.get("servers").is_some() {
            html.push_str("<p><a href=\"#api-servers\">API servers</a></p>");
        }
        if let Some(responses) = operation.get("responses").and_then(Value::as_object) {
            html.push_str("<h4>Responses</h4>");
            let first_example = responses
                .iter()
                .find(|(status, response)| status.starts_with('2') && response_has_example(document, response))
                .map(|(status, _)| status);
            for (status, response) in responses {
                html.push_str(&response_html(
                    document,
                    status,
                    response,
                    first_example == Some(status),
                ));
            }
        } else {
            html.push_str(&section("Responses", operation.get("responses")));
        }
        // The same fallback as the in-app docs: an operation without its own requirement has the API's.
        if let Some(security) = operation.get("security") {
            html.push_str(&section("Security", Some(security)));
        } else if document.get("security").is_some() {
            html.push_str("<p><a href=\"#api-security\">API security</a></p>");
        }
        html.push_str("<details><summary>Technical details</summary>");
        html.push_str(&section("Operation", Some(operation)));
        if !parameters.is_empty() {
            html.push_str(&section("Parameters", Some(&Value::Array(parameters))));
        }
        html.push_str(&section("Path parameters", inherited_parameters));
        if let Some(servers) = path_servers {
            html.push_str(&section("Path servers", Some(servers)));
        }
        html.push_str("</details>");
        html.push_str("</div></details></article>");
    }

    if let Some(schemas) = document.pointer("/components/schemas").and_then(Value::as_object) {
        html.push_str("<section><h2>Schemas</h2>");
        for (name, schema) in schemas {
            html.push_str(&format!(
                "<details id=\"schema-{}\"><summary>{}</summary><pre>{}</pre></details>",
                escape(name),
                escape(name),
                highlight_json(&json(schema))
            ));
        }
        html.push_str("</section>");
    }
    // Local references must be readable here too: parameters, responses, bodies, security schemes and the rest.
    if let Some(components) = document.get("components").and_then(Value::as_object) {
        let others: Vec<_> = components.iter().filter(|(kind, _)| *kind != "schemas").collect();
        if !others.is_empty() {
            html.push_str("<section><h2>Components</h2>");
            for (kind, value) in others {
                html.push_str(&section(kind, Some(value)));
            }
            html.push_str("</section>");
        }
    }

    let mut references = Vec::new();
    refs(document, &mut references);
    references.sort();
    references.dedup();
    let missing: Vec<_> = references
        .into_iter()
        .filter(|reference| {
            !reference.starts_with("#/") || document.pointer(reference.trim_start_matches('#')).is_none()
        })
        .collect();
    if !missing.is_empty() {
        html.push_str("<section><h2>References not loaded</h2><ul>");
        for reference in missing {
            let label = if reference.starts_with("#/") {
                "Unresolved reference"
            } else {
                "External reference (not loaded)"
            };
            html.push_str(&format!(
                "<li class=\"warning\">{}: <code>{}</code></li>",
                label,
                escape(&reference)
            ));
        }
        html.push_str("</ul></section>");
    }
    html.push_str("</main></div></body></html>");
    html
}

#[cfg(test)]
mod tests {
    use super::render;
    use serde_json::json;

    #[test]
    fn descriptions_are_markdown_without_html_images_or_unsafe_links() {
        let html = super::markdown(
            "**b** <img src=x onerror=alert(1)>\n\n- one\n\n[web](HTTPS://a.test) <a@b.test> [js](javascript:alert(1)) \
             [file](file:///etc) [rel](../x) ![alt](https://img.test/a.png)\n\n<script>x</script>",
        );
        assert!(html.contains("<strong>b</strong>") && html.contains("<li>one</li>"));
        assert!(html.contains("<a href=\"HTTPS://a.test\">web</a>"));
        assert!(html.contains("<a href=\"mailto:a@b.test\">"));
        assert_eq!(html.matches("<a ").count(), 2);
        assert_eq!(html.matches("</a>").count(), 2);
        assert!(html.contains("js") && html.contains("file") && html.contains("rel") && html.contains("alt"));
        assert!(!html.contains("<img") && !html.contains("img.test") && !html.contains("<script"));
        assert!(html.contains("&lt;img src=x") && html.contains("&lt;script&gt;"));
    }

    #[test]
    fn markdown_tables_have_scrollable_semantic_wrappers() {
        let html = super::markdown(
            "| Field | Type | Description |\n| --- | --- | --- |\n| long.identifier | integer | <script>bad</script> |",
        );
        assert!(html.contains("class=\"table-scroll\" role=\"region\" aria-label=\"Table\" tabindex=\"0\"><table>"));
        assert!(html.contains("long.identifier") && html.contains("&lt;script&gt;bad&lt;/script&gt;"));
        assert!(html.contains("</table></div>"));
    }

    #[test]
    fn json_highlighting_preserves_text_and_escapes_untrusted_content() {
        let source = "{\"<script>\":\"é \\\"x\\\"\",\"n\":123456789012345678901234567890,\"v\":[true,null]}";
        let highlighted = super::highlight_json(source);
        assert!(highlighted.contains("class=\"json-key\">&quot;&lt;script&gt;&quot;"));
        assert!(highlighted.contains("class=\"json-string\">&quot;é "));
        assert!(highlighted.contains("class=\"json-number\">123456789012345678901234567890"));
        assert!(highlighted.contains("class=\"json-literal\">true"));
        assert!(!highlighted.contains("<script>"));
        let markdown = super::markdown(&format!("```json\n{source}\n```\n\n```json\n<invalid>\n```"));
        assert!(markdown.contains("class=\"json-key\""));
        assert!(markdown.contains("&lt;invalid&gt;"));
        assert!(!markdown.contains("<invalid>"));
        assert!(super::markdown("`{\"ok\":true}`").contains("class=\"json-literal\""));
        assert!(super::markdown("```rust\nlet x = 1;\n```").contains("language-rust"));
    }

    #[test]
    fn docs_html_json_and_yaml_show_the_same_revision() {
        use crate::{contract, openapi};
        let source = r##"{"openapi":"3.1.0","info":{"title":"D","version":"1"},"security":[{"apiAuth":[]}],"components":{"securitySchemes":{"apiAuth":{"type":"http","scheme":"bearer"}},"schemas":{"Node":{"type":"object","properties":{"next":{"$ref":"#/components/schemas/Node"}},"allOf":[{"type":"object"}]}}},"paths":{"/n":{"parameters":[{"name":"inherited","in":"query","schema":{"type":"integer"}}],"get":{"summary":"before","x-big":123456789012345678901234567890,"responses":{"200":{"description":"ok","content":{"application/json":{"schema":{"$ref":"#/components/schemas/Node"}},"text/plain":{}}}}}}}}"##;
        let mut project = openapi::import(source).unwrap().0;
        assert_eq!(openapi::export(&project, "json").unwrap(), source);

        let edited = source.replace("\"before\"", "\"after-edit\"");
        contract::set_text(&mut project, &edited);
        contract::apply(&mut project, false).unwrap();
        let document = project.openapi.clone().unwrap();
        let html = render(&document);
        let docs: String = openapi::docs(&document, "/paths/~1n/get")
            .into_iter()
            .map(|d| d.1)
            .collect();
        let json = openapi::export(&project, "json").unwrap();
        let yaml = openapi::export(&project, "yaml").unwrap();
        for output in [&html, &docs, &json, &yaml] {
            assert!(output.contains("after-edit") && !output.contains("before"), "{output}");
            assert!(
                output.contains("inherited") && output.contains("apiAuth") && output.contains("text/plain"),
                "{output}"
            );
        }
        assert!(html.contains("bearer") && html.contains("allOf"));
        assert!(json.contains("123456789012345678901234567890") && yaml.contains("123456789012345678901234567890"));
        let parse = |text: &str| contract::parse(text).unwrap().0;
        assert_eq!(parse(&json), document);
        assert_eq!(parse(&yaml), document);
    }

    #[test]
    fn renders_document_as_safe_offline_html_and_labels_unavailable_references() {
        let document = json!({
            "openapi":"3.1.0",
            "info":{"title":"<img src=x onerror=alert(1)>","version":"1","description":"</script><b>plain text</b>"},
            "paths":{"/pets":{"parameters":[{"name":"limit","in":"query"}],"get":{"tags":["Pets"],"summary":"List","description":"**all pets**","parameters":[{"name":"limit","in":"query","required":true}],"requestBody":{"content":{"application/json":{"example":{"name":"Mimi"}}}},"responses":{"200":{"description":"ok","content":{"application/json":{"schema":{"$ref":"#/components/schemas/Pet"}}}}},"x-note":"<em>text</em>"}}},
            "components":{"schemas":{"Pet":{"type":"object","properties":{"nested":{"$ref":"https://example.test/schema.json"}}}}}
        });
        let html = render(&document);
        assert!(super::render_draft(&document).contains("DRAFT"));
        assert!(!html.contains("DRAFT"));
        assert!(html.contains("&lt;img src=x onerror=alert(1)&gt;"));
        assert!(html.contains("&lt;/script&gt;&lt;b&gt;plain text&lt;/b&gt;"));
        assert!(html.contains("External reference (not loaded)"));
        assert!(html.contains("Content-Security-Policy"));
        assert!(html.contains("id=\"show-navigation\" checked"));
        assert!(html.contains("for=\"show-navigation\""));
        assert!(html.contains("Parameters"));
        assert!(html.contains("Request body"));
        assert!(html.contains("Mimi"));
        assert!(html.contains("Technical details"));
        assert!(html.contains("&lt;em&gt;text&lt;/em&gt;"));
        assert!(!html.contains("<em>text</em>"));
        assert!(html.contains("Responses"));
        assert!(html.contains("<strong>all pets</strong>"));
        assert!(!html.contains("<script"));
        assert!(!html.contains("<a href=\"https://"));
    }

    #[test]
    fn operation_navigation_and_response_details_remain_safe() {
        let doc = json!({"info":{}, "paths":{"/long":{"parameters":[{"name":"q","in":"query","schema":{"type":"integer"}}],"get":{"tags":["One","Two"],"parameters":[{"name":"q","in":"query","schema":{"type":"string"}}],"responses":{"200":{"description":"<unsafe>","content":{"application/json":{}}}}}}}});
        let html = render(&doc);
        assert_eq!(html.matches("<article id=\"op-0\"").count(), 1);
        assert_eq!(html.matches("href=\"#op-0\"").count(), 2);
        assert!(html.contains("application/json") && html.contains("&lt;unsafe&gt;"));
        assert!(
            !html
                .split("<summary>Technical details</summary>")
                .next()
                .unwrap()
                .contains("integer")
        );
        assert!(html.contains("string"));
        assert!(super::render_draft(&json!({})).contains("DRAFT"));
    }

    #[test]
    fn supported_openapi_versions_render_operation_details() {
        for version in ["3.0.3", "3.1.0"] {
            let schema = if version == "3.1.0" {
                json!({"type":["string", "null"]})
            } else {
                json!({"type":"string", "nullable":true})
            };
            let doc = json!({"openapi":version,"info":{"title":"Example","version":"1"},
                "security":[{"token":[]}],
                "paths":{"/pets":{"parameters":[{"name":"limit","in":"query","schema":{"type":"integer"}}],
                    "post":{"tags":["Pets","Pets","Other"],"summary":"Create pet","security":[],
                        "parameters":[{"name":"limit","in":"query","schema":{"type":"string"}}],
                        "requestBody":{"content":{"application/json":{"example":{"name":"Mimi"}}}},
                        "responses":{"200":{"description":"OK","content":{"application/json":{"schema":{"$ref":"#/components/schemas/Pet"}}}}}}}},
                "components":{"securitySchemes":{"token":{"type":"http","scheme":"bearer"}},
                    "schemas":{"Pet":{"allOf":[{"type":"object","properties":{"name":schema,"next":{"$ref":"#/components/schemas/Pet"}}}]}}}});
            let source = doc.to_string();
            let report = crate::contract::validate(&doc);
            assert!(report.errors.is_empty(), "{version}: {:?}", report.errors);
            let project = crate::openapi::import(&source).unwrap().0;
            let html = render(project.openapi.as_ref().unwrap());
            assert_eq!(html.matches("<article id=\"op-0\"").count(), 1);
            assert_eq!(html.matches("href=\"#op-0\"").count(), 2);
            assert!(html.contains("<details><summary><span class=\"method method-post\">"));
            assert!(
                html.contains("Mimi") && html.contains("allOf") && html.contains("nullable") == (version == "3.0.3")
            );
            assert!(html.contains("Security</summary><pre>[]</pre>"));
            assert!(
                !html
                    .split("<summary>Technical details</summary>")
                    .next()
                    .unwrap()
                    .contains("&quot;integer&quot;")
            );
            assert!(!html.contains("References not loaded"));
        }
    }

    #[test]
    fn parameters_and_response_examples_render_as_documentation() {
        for version in ["3.0.3", "3.1.0"] {
            let document = json!({"openapi":version,"info":{"title":"Test","version":"1"},
                "paths":{"/pets":{"parameters":[{"$ref":"#/components/parameters/Old"}],
                    "get":{"parameters":[{"$ref":"#/components/parameters/New"}],
                        "responses":{"200":{"$ref":"#/components/responses/Success"},"204":{"description":"No body"}}}}},
                "components":{"parameters":{
                    "Old":{"name":"limit","in":"query","description":"old parameter","schema":{"type":"integer"}},
                    "New":{"name":"limit","in":"query","description":"**New parameter** <script>","schema":{"type":"integer","default":0},"example":false}},
                    "responses":{"Success":{"description":"Success","content":{
                        "application/json":{"examples":{"first":{"$ref":"#/components/examples/Example"},"second":{"value":null}},"schema":{"type":"object"}},
                        "text/plain":{"example":"<unsafe>"}}}},
                    "examples":{"Example":{"summary":"Named","value":{"readOnly":true,"big":123456789012345678901234567890_u128}}}}});
            let html = render(&document);
            assert!(html.contains("<strong>New parameter</strong> &lt;script&gt;"));
            let operation = html.split("<section><h2>Components</h2>").next().unwrap();
            assert!(!operation.contains("old parameter"));
            assert!(html.contains("Example: <code>false</code>"));
            assert!(html.contains("<p><strong>Named</strong></p><pre class=\"example-body\">{"));
            assert!(html.contains("json-literal\">null</span>"));
            assert!(html.contains("123456789012345678901234567890"));
            assert!(html.contains("&lt;unsafe&gt;"));
            assert!(
                html.contains("<summary>Schema</summary>") && html.contains("<summary>Technical details</summary>")
            );
            assert!(html.contains("No body"));
        }
        let cycle = json!({"a":{"$ref":"#/b"},"b":{"$ref":"#/a"}});
        assert!(super::local(&cycle, &cycle["a"]).is_none());
        assert!(super::local(&cycle, &json!({"$ref":"https://example.test"})).is_none());
    }

    #[test]
    fn simplified_layout_keeps_details_and_opens_only_first_success_example() {
        let doc = json!({"info":{"title":"Example","description":"Long introduction"},
            "servers":[{"url":"https://example.test"}], "security":[{"key":[]}],
            "paths":{"/pets":{"parameters":[{"name":"old","in":"query","schema":{"type":"string"}}],
                "post":{"requestBody":{"required":true,"content":{"application/json":{"example":{"name":"Mimi"}}}},
                    "responses":{"200":{"description":"No example"},"201":{"description":"Created","content":{"application/json":{"examples":{"first":{"value":{"ok":true}},"second":{"value":false}}}}},"400":{"description":"Error","content":{"application/json":{"example":{"error":"bad"}}}}}}}}});
        let html = render(&doc);
        assert!(html.contains("<summary>About this API</summary><div><p>Long introduction"));
        assert!(html.contains("href=\"#api-servers\"") && html.contains("href=\"#api-security\""));
        assert!(html.contains("<summary>Path parameters</summary>"));
        assert!(html.contains("<summary>Technical details</summary>"));
        assert!(html.contains("<code>Request body</code></strong><span class=\"meta\">required"));
        let created = html
            .split("<code>201</code>")
            .nth(1)
            .unwrap()
            .split("<code>400</code>")
            .next()
            .unwrap();
        assert!(created.contains("<details open><summary>Examples and schemas</summary>"));
        assert!(created.contains("<details><summary>second</summary>"));
        let error = html.split("<code>400</code>").nth(1).unwrap();
        assert!(error.contains("<details><summary>Examples and schemas</summary>"));
        let external =
            json!({"content":{"application/json":{"examples":{"remote":{"externalValue":"https://example.test/a"}}}}});
        assert!(!super::response_has_example(&doc, &external));
    }
}
