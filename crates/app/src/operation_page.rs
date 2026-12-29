//! What the Design tab's operation page shows: one pure function from the draft to plain rows (no Slint here, so the
//! rules can be tested). Every row carries the JSON pointer it edits, so no edit depends on where the page is open.
use fastapiclient_core::{contract::escape, openapi::Operation};
use serde_json::Value;

pub const LOCATIONS: [&str; 4] = ["path", "query", "header", "cookie"];
pub const TYPES: [&str; 6] = ["string", "integer", "number", "boolean", "array", "object"];
/// The statuses `Add response` offers, in order; `default` comes last.
const STATUSES: [&str; 5] = ["200", "201", "400", "404", "500"];

pub const DESCRIPTION: i32 = 0;
pub const EXAMPLES: i32 = 1;
pub const HEADERS: i32 = 2;
pub const LINKS: i32 = 3;
pub const CALLBACKS: i32 = 4;
pub const EXTENSIONS: i32 = 5;

fn collection(kind: i32) -> Option<&'static str> {
    match kind {
        EXAMPLES => Some("examples"),
        HEADERS => Some("headers"),
        LINKS => Some("links"),
        CALLBACKS => Some("callbacks"),
        _ => None,
    }
}

pub fn entries(node: &Value, kind: i32) -> Option<&serde_json::Map<String, Value>> {
    if kind == EXTENSIONS {
        node.as_object()
    } else {
        node.get(collection(kind)?)?.as_object()
    }
}

/// The dialog edits a copy until Done, so a failed rename or conversion cannot partially change the draft.
pub fn edit_detail(node: &Value, kind: i32, old: &str, name: &str, text: &str, remove: bool) -> Result<Value, i32> {
    let mut node = node.clone();
    let object = node.as_object_mut().ok_or(4)?;
    if kind == DESCRIPTION {
        if text.is_empty() {
            object.remove("description");
        } else {
            object.insert("description".into(), Value::String(text.into()));
        }
        return Ok(node);
    }
    let name = name.trim();
    if kind == EXTENSIONS && ((!old.is_empty() && !old.starts_with("x-")) || (!remove && !name.starts_with("x-"))) {
        return Err(3);
    }
    if !remove && name.is_empty() {
        return Err(2);
    }
    let value = if remove {
        None
    } else {
        if text.trim().is_empty() {
            return Err(1);
        }
        let value = serde_json::from_str(text)
            .or_else(|_| fastapiclient_core::contract::parse(text).map(|(value, _)| value))
            .map_err(|_| 1)?;
        if kind != EXTENSIONS && !value.is_object() {
            return Err(4);
        }
        Some(value)
    };
    let example = if kind == EXAMPLES
        && !remove
        && object
            .get("examples")
            .is_none_or(|value| value.as_object().is_some_and(|map| map.is_empty()))
    {
        object.remove("example")
    } else {
        None
    };
    let key = collection(kind);
    let entries = if let Some(key) = key {
        object
            .entry(key)
            .or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
            .ok_or(4)?
    } else if kind == EXTENSIONS {
        object
    } else {
        return Err(4);
    };
    if !old.is_empty() && !entries.contains_key(old) {
        return Err(4);
    }
    if let Some(value) = value {
        if entries
            .keys()
            .any(|key| key != old && (key == name || (kind == HEADERS && key.eq_ignore_ascii_case(name))))
        {
            return Err(2);
        }
        if !old.is_empty() && old != name {
            entries.remove(old);
        }
        entries.insert(name.into(), value);
        if let Some(example) = example {
            let mut candidate = "default".to_owned();
            for suffix in 2.. {
                if !entries.contains_key(&candidate) {
                    break;
                }
                candidate = format!("default{suffix}");
            }
            entries.insert(candidate, serde_json::json!({"value": example}));
        }
    } else if !old.is_empty() {
        entries.remove(old);
    }
    if entries.is_empty()
        && let Some(key) = key
    {
        node.as_object_mut().unwrap().remove(key);
    }
    Ok(node)
}

#[derive(Debug, Default, PartialEq)]
pub struct Page {
    pub summary: String,
    pub operation_id: String,
    pub tags: String,
    pub description: String,
    pub deprecated: bool,
    pub params: Vec<Param>,
    pub body: Option<Body>,
    pub responses: Vec<Response>,
}

/// A `$ref` row is read-only here: `reference` is the text, `reference_pointer` where it leads ("" when it does not).
#[derive(Debug, Default, PartialEq)]
pub struct Param {
    pub pointer: String,
    pub name: String,
    pub location: i32,
    pub ty: i32,
    pub required: bool,
    /// Declared on the path item, so every method of the route has it.
    pub shared: bool,
    pub reference: String,
    pub reference_pointer: String,
}

#[derive(Debug, PartialEq)]
pub struct Media {
    pub pointer: String,
    pub name: String,
    /// The body or response this media type belongs to.
    pub owner: String,
}

#[derive(Debug, PartialEq)]
pub struct Body {
    pub pointer: String,
    pub required: bool,
    pub reference: String,
    pub reference_pointer: String,
    pub media: Vec<Media>,
}

#[derive(Debug, PartialEq)]
pub struct Response {
    pub pointer: String,
    pub status: String,
    pub description: String,
    pub reference: String,
    pub reference_pointer: String,
    pub media: Vec<Media>,
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn index(list: &[&str], value: Option<&str>) -> i32 {
    value
        .and_then(|value| list.iter().position(|item| *item == value))
        .map_or(-1, |i| i as i32)
}

/// Where a local `$ref` leads, or "" when it is external or dangling.
fn target(document: &Value, reference: &str) -> String {
    reference
        .strip_prefix('#')
        .filter(|path| document.pointer(path).is_some())
        .unwrap_or_default()
        .to_owned()
}

pub fn shared_responses(document: &Value) -> impl Iterator<Item = (&str, String)> {
    document
        .pointer("/components/responses")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, response)| {
            response.get("$ref").is_none() && response.get("description").is_some_and(Value::is_string)
        })
        .map(|(name, _)| (name.as_str(), format!("#/components/responses/{}", escape(name))))
}

fn media(owner: &str, value: &Value) -> Vec<Media> {
    value
        .get("content")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(name, _)| Media {
            pointer: format!("{owner}/content/{}", escape(name)),
            name: name.clone(),
            owner: owner.to_owned(),
        })
        .collect()
}

fn params(document: &Value, owner: &str, list: Option<&Value>, shared: bool) -> Vec<Param> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, item)| {
            let pointer = format!("{owner}/parameters/{i}");
            if let Some(reference) = item.get("$ref").and_then(Value::as_str) {
                return Param {
                    name: reference.rsplit('/').next().unwrap_or(reference).to_owned(),
                    reference: reference.to_owned(),
                    reference_pointer: target(document, reference),
                    pointer,
                    shared,
                    location: -1,
                    ty: -1,
                    ..Param::default()
                };
            }
            Param {
                pointer,
                name: text(item, "name"),
                location: index(&LOCATIONS, item.get("in").and_then(Value::as_str)),
                ty: index(&TYPES, item.pointer("/schema/type").and_then(Value::as_str)),
                required: item.get("required").and_then(Value::as_bool) == Some(true),
                shared,
                ..Param::default()
            }
        })
        .collect()
}

pub fn page(document: &Value, operation: &Operation<'_>) -> Page {
    let value = operation.value;
    let (path_item, _) = operation.pointer.rsplit_once('/').unwrap_or_default();
    let mut rows = params(document, &operation.pointer, value.get("parameters"), false);
    rows.extend(params(document, path_item, operation.path_item.get("parameters"), true));
    let body_pointer = format!("{}/requestBody", operation.pointer);
    let body = value.get("requestBody").map(|body| {
        let reference = text(body, "$ref");
        Body {
            required: body.get("required").and_then(Value::as_bool) == Some(true),
            reference_pointer: target(document, &reference),
            reference,
            media: media(&body_pointer, body),
            pointer: body_pointer.clone(),
        }
    });
    let responses = value
        .get("responses")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(status, response)| {
            let pointer = format!("{}/responses/{}", operation.pointer, escape(status));
            let reference = text(response, "$ref");
            Response {
                status: status.clone(),
                description: text(response, "description"),
                reference_pointer: target(document, &reference),
                reference,
                media: media(&pointer, response),
                pointer,
            }
        })
        .collect();
    Page {
        summary: text(value, "summary"),
        operation_id: text(value, "operationId"),
        tags: value
            .get("tags")
            .and_then(Value::as_array)
            .map(|tags| tags.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
            .unwrap_or_default(),
        description: text(value, "description"),
        deprecated: value.get("deprecated").and_then(Value::as_bool) == Some(true),
        params: rows,
        body,
        responses,
    }
}

/// The status `Add response` creates: the first common one the operation lacks, then `default`.
pub fn next_status(responses: Option<&Value>) -> Option<&'static str> {
    let taken = |status: &str| responses.is_some_and(|responses| responses.get(status).is_some());
    STATUSES
        .iter()
        .chain(&["default"])
        .copied()
        .find(|status| !taken(status))
}

/// A response key: `1XX`–`5XX`, a three digit code or `default`.
pub fn valid_status(status: &str) -> bool {
    status == "default"
        || (status.len() == 3
            && status.as_bytes()[0] != b'0'
            && (b'1'..=b'5').contains(&status.as_bytes()[0])
            && status[1..].chars().all(|c| c.is_ascii_digit() || c == 'X'))
}

#[cfg(test)]
mod tests {
    use fastapiclient_core::openapi;
    use serde_json::json;

    use super::*;

    fn document() -> Value {
        json!({
            "openapi": "3.1.0",
            "paths": {"/pets/{id}": {
                "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}],
                "get": {
                    "summary": "Get pet", "tags": ["pets", "read"], "deprecated": true,
                    "parameters": [
                        {"name": "limit", "in": "query", "schema": {"type": "string"}},
                        {"$ref": "#/components/parameters/Trace"},
                        {"$ref": "#/components/parameters/Gone"}
                    ],
                    "requestBody": {"required": true, "content": {"application/json": {}, "text/plain": {}}},
                    "responses": {"200": {"description": "OK", "content": {"application/json": {}}}, "404": {"$ref": "#/components/responses/NotFound"}}
                }
            }},
            "components": {"parameters": {"Trace": {"name": "trace", "in": "header"}}}
        })
    }

    #[test]
    fn rows_carry_the_pointer_they_edit_and_shared_ones_come_last() {
        let doc = document();
        let operations = openapi::operations(&doc);
        let page = page(&doc, &operations[0]);
        let pointers: Vec<_> = page.params.iter().map(|p| p.pointer.as_str()).collect();
        assert_eq!(
            pointers,
            [
                "/paths/~1pets~1{id}/get/parameters/0",
                "/paths/~1pets~1{id}/get/parameters/1",
                "/paths/~1pets~1{id}/get/parameters/2",
                "/paths/~1pets~1{id}/parameters/0",
            ]
        );
        assert!(page.params[3].shared && page.params[3].required && !page.params[0].shared);
        assert_eq!((page.params[3].location, page.params[3].ty), (0, 1));
        assert_eq!((page.tags.as_str(), page.deprecated), ("pets, read", true));
    }

    #[test]
    fn references_lead_only_where_they_resolve() {
        let doc = document();
        let operations = openapi::operations(&doc);
        let page = page(&doc, &operations[0]);
        assert_eq!(page.params[1].name, "Trace");
        assert_eq!(page.params[1].reference_pointer, "/components/parameters/Trace");
        assert_eq!(page.params[2].reference_pointer, "");
        assert_eq!(page.responses[1].reference, "#/components/responses/NotFound");
        assert_eq!(page.responses[1].reference_pointer, "");
    }

    #[test]
    fn media_types_belong_to_their_body_or_response() {
        let doc = document();
        let operations = openapi::operations(&doc);
        let page = page(&doc, &operations[0]);
        let body = page.body.unwrap();
        assert_eq!(body.media.len(), 2);
        assert_eq!(
            body.media[1].pointer,
            "/paths/~1pets~1{id}/get/requestBody/content/text~1plain"
        );
        assert_eq!(
            page.responses[0].media[0].owner,
            "/paths/~1pets~1{id}/get/responses/200"
        );
    }

    #[test]
    fn the_next_status_skips_the_taken_ones() {
        assert_eq!(next_status(None), Some("200"));
        assert_eq!(next_status(Some(&json!({"200": {}, "201": {}}))), Some("400"));
        assert_eq!(
            next_status(Some(&json!({"200": {}, "201": {}, "400": {}, "404": {}, "500": {}}))),
            Some("default")
        );
        let all = json!({"200": {}, "201": {}, "400": {}, "404": {}, "500": {}, "default": {}});
        assert_eq!(next_status(Some(&all)), None);
    }

    #[test]
    fn statuses_are_codes_ranges_or_default() {
        for good in ["200", "404", "2XX", "default"] {
            assert!(valid_status(good), "{good}");
        }
        for bad in ["", "20", "0XX", "600", "2x0", "ok", "2000"] {
            assert!(!valid_status(bad), "{bad}");
        }
    }
}
