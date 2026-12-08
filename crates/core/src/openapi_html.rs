//! A self-contained, read-only HTML view of a retained OpenAPI contract.

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd, html};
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
    let events =
        Parser::new_ext(text, Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES).filter_map(|event| match event {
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
    out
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
        escape(&json(value))
    )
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
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'\"><title>{}</title><style>:root{{color-scheme:light dark;--canvas:#FAFAFA;--ink:#202124;--code:#F2F4F6;--link:#1769AA;--warn:#8a3b00}}@media(prefers-color-scheme:dark){{:root{{--canvas:#1C1C1C;--ink:#E8EAED;--code:#292A2D;--link:#7AB8F5;--warn:#F2A65A}}}}body{{font:16px/1.5 system-ui,sans-serif;max-width:1100px;margin:2rem auto;padding:0 1rem;background:var(--canvas);color:var(--ink);overflow-wrap:anywhere}}a{{color:var(--link)}}nav{{border-bottom:1px solid #8886;padding:1rem 0}}nav ul{{padding-left:1.25rem}}section,article{{margin:2rem 0}}article{{border-top:1px solid #8886;padding-top:1rem}}code,pre{{font-family:ui-monospace,monospace}}pre{{white-space:pre-wrap;background:var(--code);padding:1rem;border-radius:6px}}details{{margin:.5rem 0}}summary{{cursor:pointer;font-weight:600}}.method{{display:inline-block;min-width:4.5rem;font-weight:700}}.warning{{color:var(--warn)}}@media(min-width:900px){{body{{max-width:1300px;display:grid;grid-template-columns:20rem minmax(0,1fr);column-gap:2rem}}header{{grid-column:1/-1}}nav{{border:0;position:sticky;top:0;align-self:start;max-height:100vh;overflow:auto}}}}</style></head><body><header><h1>{}</h1><p>API version: {}</p><div>{}</div></header>",
        escape(title),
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

    html.push_str("<nav aria-label=\"API operations\"><h2>Operations</h2><ul>");
    for tag in &tags {
        html.push_str(&format!("<li>{}<ul>", escape(tag)));
        for (id, _, path, method, summary, _, _, _) in operations.iter().filter(|o| o.1.contains(tag)) {
            html.push_str(&format!(
                "<li><a href=\"#{}\"><span class=\"method\">{}</span> <code>{}</code> {}</a></li>",
                id,
                escape(&method.to_ascii_uppercase()),
                escape(path),
                escape(summary)
            ));
        }
        html.push_str("</ul></li>");
    }
    html.push_str("</ul></nav><main><h2>API operations</h2>");

    if let Some(servers) = document.get("servers") {
        html.push_str(&section("Servers", Some(servers)));
    }
    html.push_str(&section("API extensions", extensions(document).as_ref()));
    html.push_str(&section("Info extensions", extensions(info).as_ref()));

    for (id, tags, path, method, summary, inherited_parameters, path_servers, operation) in operations {
        html.push_str(&format!("<article id=\"{}\"><h3><span class=\"method\">{}</span> <code>{}</code></h3><p><strong>{}</strong> · {}</p>", id, escape(&method.to_ascii_uppercase()), escape(&path), escape(&summary), escape(&tags.join(", "))));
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
                if let (Some(name), Some(location)) = (parameter.get("name"), parameter.get("in")) {
                    parameters.retain(|inherited| {
                        inherited.get("name") != Some(name) || inherited.get("in") != Some(location)
                    });
                }
                parameters.push(parameter.clone());
            }
        }
        if !parameters.is_empty() {
            html.push_str("<h4>Parameters</h4>");
            for parameter in parameters {
                html.push_str(&format!(
                    "<details><summary><code>{}</code> · {}{}</summary><pre>{}</pre></details>",
                    escape(parameter.get("name").and_then(Value::as_str).unwrap_or("Parameter")),
                    escape(parameter.get("in").and_then(Value::as_str).unwrap_or("")),
                    if parameter.get("required").and_then(Value::as_bool) == Some(true) {
                        " · required"
                    } else {
                        ""
                    },
                    escape(&json(&parameter))
                ));
            }
        }
        html.push_str(&section("Request body and examples", operation.get("requestBody")));
        html.push_str(&section(
            "Servers",
            operation
                .get("servers")
                .or(path_servers)
                .or_else(|| document.get("servers")),
        ));
        html.push_str(&section("Responses", operation.get("responses")));
        // The same fallback as the in-app docs: an operation without its own requirement has the API's.
        html.push_str(&section(
            "Security",
            operation.get("security").or_else(|| document.get("security")),
        ));
        html.push_str(&section("Operation extensions", extensions(operation).as_ref()));
        html.push_str("</article>");
    }

    if let Some(schemas) = document.pointer("/components/schemas").and_then(Value::as_object) {
        html.push_str("<section><h2>Schemas</h2>");
        for (name, schema) in schemas {
            html.push_str(&format!(
                "<details id=\"schema-{}\"><summary>{}</summary><pre>{}</pre></details>",
                escape(name),
                escape(name),
                escape(&json(schema))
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
    html.push_str("</main></body></html>");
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
        assert!(html.contains("Parameters"));
        assert!(html.contains("Request body and examples"));
        assert!(html.contains("Mimi"));
        assert!(html.contains("Operation extensions"));
        assert!(html.contains("&lt;em&gt;text&lt;/em&gt;"));
        assert!(!html.contains("<em>text</em>"));
        assert!(html.contains("Responses"));
        assert!(html.contains("<strong>all pets</strong>"));
        assert!(!html.contains("<script"));
        assert!(!html.contains("<a href=\"https://"));
    }
}
