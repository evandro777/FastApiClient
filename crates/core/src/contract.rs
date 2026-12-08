//! Editing a contract: one persisted draft, its diagnostics, structured edits, and Apply, which moves the cases.
//! Nothing here loads a file or URL a document refers to.
use enumset::EnumSet;
use roas::validation::{Options, Validate};
use serde_json::Value;

use crate::{
    model::{KeyValue, Project, Request},
    openapi,
};

/// The text being edited: the draft, or else the contract as it would be exported.
pub fn text(project: &Project) -> String {
    project
        .openapi_draft
        .clone()
        .or_else(|| openapi::export(project, &project.openapi_format))
        .unwrap_or_default()
}

pub fn set_text(project: &mut Project, text: &str) {
    if openapi::export(project, &project.openapi_format).as_deref() == Some(text) {
        discard(project);
    } else {
        project.openapi_draft = Some(text.into());
    }
}

pub fn discard(project: &mut Project) {
    project.openapi_draft = None;
    project.openapi_moves.clear();
}

/// The document and its format; the error carries the parser's line and column.
pub fn parse(text: &str) -> Result<(Value, &'static str), String> {
    let json = text.trim_start().starts_with('{');
    match serde_json::from_str(text) {
        Ok(value) => Ok((value, "json")),
        // A broken JSON draft must report where its JSON broke, not what a YAML reader makes of it.
        Err(e) => serde_yaml_ng::from_str(text)
            .map(|value| (value, "yaml"))
            .map_err(|y| if json { e.to_string() } else { y.to_string() }),
    }
}

/// `errors` block Apply and publication; `warnings` do not.
#[derive(Default, Debug)]
pub struct Report {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn validate(document: &Value) -> Report {
    // Things a document may well do on purpose. External references are never loaded (`None` below).
    let lenient: EnumSet<Options> = Options::IgnoreExternalReferences
        | Options::IgnoreMissingTags
        | Options::IgnoreUnusedTags
        | Options::IgnoreUnusedPathItems
        | Options::IgnoreUnusedSchemas
        | Options::IgnoreUnusedParameters
        | Options::IgnoreUnusedResponses
        | Options::IgnoreUnusedServerVariables
        | Options::IgnoreUnusedExamples
        | Options::IgnoreUnusedRequestBodies
        | Options::IgnoreUnusedHeaders
        | Options::IgnoreUnusedSecuritySchemes
        | Options::IgnoreUnusedLinks
        | Options::IgnoreUnusedCallbacks
        | Options::IgnoreInvalidUrls
        | Options::IgnoreNonUniqOperationIDs
        | Options::IgnoreUnknownFields;
    let version = document.get("openapi").and_then(Value::as_str).unwrap_or("");
    let findings = if version.starts_with("3.0.") {
        check::<roas::v3_0::spec::Spec>(document, lenient)
    } else if version.starts_with("3.1.") {
        check::<roas::v3_1::spec::Spec>(document, lenient)
    } else {
        Err("#.openapi: only 3.0.x and 3.1.x are supported".into())
    };
    match findings {
        Ok((errors, mut warnings)) => {
            warnings.retain(|w| !errors.contains(w));
            Report { errors, warnings }
        }
        Err(error) => Report {
            errors: vec![error],
            warnings: vec![],
        },
    }
}

/// `validate` on draft text. A document the validator's model cannot even read (a missing field) is read again from
/// the text, because only that error says where.
pub fn diagnose(text: &str) -> Result<Report, String> {
    let (document, format) = parse(text)?;
    let mut report = validate(&document);
    let version = document.get("openapi").and_then(Value::as_str).unwrap_or("");
    let position = if version.starts_with("3.0.") {
        unreadable::<roas::v3_0::spec::Spec>(text, format)
    } else if version.starts_with("3.1.") {
        unreadable::<roas::v3_1::spec::Spec>(text, format)
    } else {
        None
    };
    // Only to locate an error: reading the text directly also trips on numbers `modest` would have rounded.
    if let Some(error) = position.filter(|_| !report.errors.is_empty()) {
        report.errors = vec![error];
    }
    Ok(report)
}

fn unreadable<S: serde::de::DeserializeOwned>(text: &str, format: &str) -> Option<String> {
    if format == "json" {
        serde_json::from_str::<S>(text).err().map(|e| e.to_string())
    } else {
        serde_yaml_ng::from_str::<S>(text).err().map(|e| e.to_string())
    }
}

/// A copy whose integers fit 64 bits: the validator's model cannot read larger ones. Only diagnostics see it.
fn modest(value: &Value) -> Value {
    match value {
        Value::Number(n) if n.as_i64().is_none() && n.as_u64().is_none() => n
            .as_f64()
            .and_then(serde_json::Number::from_f64)
            .map_or(Value::from(0), Value::Number),
        Value::Array(items) => items.iter().map(modest).collect(),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), modest(v))).collect()),
        other => other.clone(),
    }
}

/// The validator's model is for diagnostics only: the stored contract stays the generic value.
fn check<S>(document: &Value, lenient: EnumSet<Options>) -> Result<(Vec<String>, Vec<String>), String>
where
    S: serde::de::DeserializeOwned + Validate,
{
    let spec: S = serde_json::from_value(modest(document)).map_err(|e| e.to_string())?;
    let run = |options| {
        spec.validate(options, None)
            .err()
            .map_or(vec![], |e| e.errors.iter().map(ToString::to_string).collect())
    };
    // External references stay accepted in both passes; they have their own notice.
    Ok((run(lenient), run(Options::IgnoreExternalReferences.into())))
}

/// The case's path values under the operation's new parameter names: a surviving name keeps its value, and a
/// renamed one (same position, same count) takes it along.
fn moved_values(request: &Request, names: &[String]) -> Vec<KeyValue> {
    let old = &request.openapi_path_parameters;
    names
        .iter()
        .enumerate()
        .filter_map(|(i, name)| {
            let from = if old.contains(name) {
                name
            } else {
                old.get(i).filter(|n| old.len() == names.len() && !names.contains(n))?
            };
            let value = request.openapi_path_values.iter().find(|p| &p.key == from)?;
            Some(KeyValue {
                key: name.clone(),
                ..value.clone()
            })
        })
        .collect()
}

/// Why the contract cannot be published.
#[derive(Debug, PartialEq, Eq)]
pub enum Blocker {
    Draft,
    Errors(usize),
}

pub fn blocker(project: &Project) -> Option<Blocker> {
    if project.openapi_draft.is_some() {
        return Some(Blocker::Draft);
    }
    let errors = validate(project.openapi.as_ref()?).errors.len();
    (errors > 0).then_some(Blocker::Errors(errors))
}

pub enum Edit {
    Set(Value),
    /// A member of the object (or an item of the array, ignoring the name) at the pointer.
    Add(String, Value),
    Remove,
    Rename(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum EditError {
    /// The draft does not parse, so there is nothing to edit structurally.
    Unparsed,
    Missing,
    Exists,
}

pub fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn unescape(key: &str) -> String {
    key.replace("~1", "/").replace("~0", "~")
}

/// One structured edit of the draft. Everything the edit does not name is kept.
pub fn edit(project: &mut Project, pointer: &str, edit: Edit) -> Result<(), EditError> {
    let (mut document, format) = parse(&text(project)).map_err(|_| EditError::Unparsed)?;
    let mut moved = None;
    match edit {
        Edit::Set(value) => *document.pointer_mut(pointer).ok_or(EditError::Missing)? = value,
        Edit::Add(name, value) => match document.pointer_mut(pointer).ok_or(EditError::Missing)? {
            Value::Object(map) => {
                if name.is_empty() || map.contains_key(&name) {
                    return Err(EditError::Exists);
                }
                map.insert(name, value);
            }
            Value::Array(items) => items.push(value),
            _ => return Err(EditError::Missing),
        },
        Edit::Remove | Edit::Rename(_) => {
            let (parent, key) = pointer.rsplit_once('/').ok_or(EditError::Missing)?;
            let key = unescape(key);
            let new = match &edit {
                Edit::Rename(name) => Some(name.as_str()),
                _ => None,
            };
            match document.pointer_mut(parent).ok_or(EditError::Missing)? {
                Value::Object(map) => {
                    if new.is_some_and(|new| new.is_empty() || (new != key && map.contains_key(new))) {
                        return Err(EditError::Exists);
                    }
                    let value = map.remove(&key).ok_or(EditError::Missing)?;
                    if let Some(new) = new {
                        map.insert(new.into(), value);
                    }
                }
                Value::Array(items) if new.is_none() => {
                    let index: usize = key.parse().map_err(|_| EditError::Missing)?;
                    if index >= items.len() {
                        return Err(EditError::Missing);
                    }
                    items.remove(index);
                }
                _ => return Err(EditError::Missing),
            }
            if pointer.starts_with("/paths/") {
                let to = new.map_or_else(String::new, |new| format!("{parent}/{}", escape(new)));
                moved = Some((pointer.to_owned(), to));
            }
        }
    }
    project.openapi_draft = Some(openapi::write(&document, format).ok_or(EditError::Unparsed)?);
    project.openapi_moves.extend(moved);
    Ok(())
}

/// Where a bound operation went after the draft's renames and removals; "" once removed.
fn follow(pointer: &str, moves: &[(String, String)]) -> String {
    moves.iter().fold(pointer.to_owned(), |at, (from, to)| {
        match at.strip_prefix(from.as_str()) {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                if to.is_empty() {
                    String::new()
                } else {
                    format!("{to}{rest}")
                }
            }
            _ => at,
        }
    })
}

/// `/a/{id}` and `/a/{petId}` are the same route.
fn shape(path: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in path.chars() {
        if c == '}' {
            inside = false;
        }
        if !inside {
            out.push(c);
        }
        if c == '{' {
            inside = true;
        }
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
pub enum ApplyError {
    Unparsed(String),
    Invalid(Vec<String>),
    /// Operations that have cases and are gone from the draft: (method and path, number of cases).
    Orphaned(Vec<(String, usize)>),
}

/// Commits the draft and moves every case with its operation. Cases of a removed operation stop the Apply unless
/// `unbind` says to keep them as unbound requests.
pub fn apply(project: &mut Project, unbind: bool) -> Result<(), ApplyError> {
    let Some(source) = project.openapi_draft.clone() else {
        return Ok(());
    };
    let (new, format) = parse(&source).map_err(ApplyError::Unparsed)?;
    let report = validate(&new);
    if !report.errors.is_empty() {
        return Err(ApplyError::Invalid(report.errors));
    }
    let old = project.openapi.clone().unwrap_or_default();
    let before = openapi::operations(&old);
    let after = openapi::operations(&new);
    // For each bound operation: where its cases go (`None`: it is gone).
    let target = |pointer: &str| {
        let was = before.iter().find(|o| o.pointer == pointer)?;
        let moved = follow(pointer, &project.openapi_moves);
        if moved.is_empty() {
            return None;
        }
        after.iter().find(|o| o.pointer == moved).or_else(|| {
            // A path parameter renamed in the source; only when exactly one new route fits.
            let mut fits = after.iter().filter(|o| {
                o.method == was.method
                    && shape(o.path) == shape(was.path)
                    && !before.iter().any(|b| b.pointer == o.pointer)
            });
            fits.next().filter(|_| fits.next().is_none())
        })
    };
    let nested = project.folders.iter().flat_map(|f| &f.requests);
    let mut orphaned: Vec<(String, usize)> = vec![];
    for request in project.requests.iter().chain(nested) {
        let Some(pointer) = request.openapi_operation.as_deref() else {
            continue;
        };
        if let Some(was) = before.iter().find(|o| o.pointer == pointer)
            && target(pointer).is_none()
        {
            let label = format!("{} {}", was.method.to_ascii_uppercase(), was.path);
            match orphaned.iter_mut().find(|(l, _)| *l == label) {
                Some((_, count)) => *count += 1,
                None => orphaned.push((label, 1)),
            }
        }
    }
    if !orphaned.is_empty() && !unbind {
        return Err(ApplyError::Orphaned(orphaned));
    }
    let mut next = project.clone();
    let nested = next.folders.iter_mut().flat_map(|f| f.requests.iter_mut());
    for request in next.requests.iter_mut().chain(nested) {
        let Some(pointer) = request.openapi_operation.clone() else {
            continue;
        };
        let Some(was) = before.iter().find(|o| o.pointer == pointer) else {
            continue;
        };
        let Some(now) = target(&pointer) else {
            request.openapi_operation = None;
            request.openapi_server_required = false;
            continue;
        };
        // Route and method belong to the operation; everything else is the case's own.
        let (a, b) = (openapi::case(project, &old, was), openapi::case(project, &new, now));
        let routes = (
            openapi::templated(was.path, &a.openapi_path_parameters),
            openapi::templated(now.path, &b.openapi_path_parameters),
        );
        let mut server_required = b.openapi_server_required;
        match (
            request.url.strip_suffix(&routes.0),
            a.url.strip_suffix(&routes.0),
            b.url.strip_suffix(&routes.1),
        ) {
            // A case moves with the contract's server only while it is still on it.
            (Some(base), Some(old_base), Some(new_base)) => {
                if base != old_base {
                    server_required = request.openapi_server_required;
                }
                let base = if base == old_base { new_base } else { base };
                request.url = format!("{base}{}", routes.1);
            }
            _ if a.url != b.url => request.url = b.url.clone(),
            _ => {}
        }
        if a.method != b.method {
            request.method = b.method;
        }
        request.openapi_path_values = moved_values(request, &b.openapi_path_parameters);
        request.openapi_path_parameters = b.openapi_path_parameters;
        request.openapi_server_required = server_required;
        request.openapi_operation = Some(now.pointer.clone());
    }
    next.openapi = Some(new.clone());
    next.openapi_source = source;
    next.openapi_format = format.into();
    discard(&mut next);
    *project = next;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_kind_of_error_says_where() {
        for text in [
            "{\n \"openapi\": \"3.1.0\",\n,}",
            "openapi: 3.1.0\ninfo: [unclosed\n",
            "{\"openapi\": \"3.1.0\",\n\"info\": {\"version\": \"1\"}, \"paths\": {}}",
            "openapi: 3.0.3\ninfo:\n  version: '1'\npaths: {}\n",
        ] {
            let message = match diagnose(text) {
                Ok(report) => report.errors.join("\n"),
                Err(error) => error,
            };
            assert!(message.contains("line "), "{text:?}: {message}");
        }
        let semantic =
            diagnose(r#"{"openapi":"3.1.0","info":{"title":"T","version":"1"},"paths":{"/a/{id}":{"get":{}}}}"#);
        assert!(semantic.unwrap().errors[0].starts_with("#.paths"));
    }

    fn project() -> Project {
        let source = r#"{"openapi":"3.1.0","info":{"title":"D","version":"1"},"servers":[{"url":"https://e.test"}],"paths":{"/a/{id}":{"get":{"summary":"A","parameters":[{"name":"id","in":"path","required":true,"schema":{"type":"string"}}],"responses":{"200":{"description":"ok"}},"x-keep":1}}}}"#;
        openapi::import(source).unwrap().0
    }

    #[test]
    fn drafts_persist_apart_from_the_contract_and_block_publication() {
        let mut p = project();
        assert_eq!(blocker(&p), None);
        let committed = p.openapi.clone();
        let snapshot = p.execution_snapshot();
        set_text(&mut p, "{\"openapi\": ");
        assert_eq!(blocker(&p), Some(Blocker::Draft));
        assert!(matches!(apply(&mut p, false), Err(ApplyError::Unparsed(e)) if e.contains("line 1")));
        assert_eq!(edit(&mut p, "/info", Edit::Remove), Err(EditError::Unparsed));
        assert_eq!(p.openapi, committed);
        assert_eq!(p.execution_snapshot(), snapshot);
        let saved: Project = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(saved.openapi_draft, p.openapi_draft);
        let shared = crate::exchange::export(&p, false);
        assert!(!shared.contains("openapi_draft"));
        let original = p.openapi_source.clone();
        set_text(&mut p, &original);
        assert_eq!(p.openapi_draft, None, "typing the contract back is not a draft");
    }

    #[test]
    fn semantic_errors_block_and_external_references_do_not() {
        let mut document = project().openapi.unwrap();
        document["paths"]["/a/{id}"]["get"]["responses"]["200"]["content"] = json!({"application/json": {"schema": {"$ref": "https://e.test/s.json"}, "example": 123456789012345678901234567890u128.to_string()}});
        document["components"] = json!({"schemas": {"Unused": {"type": "number", "minimum": 1.5, "default": 2.5}}});
        document["servers"] = json!([{"url": "/v1"}]);
        let report = validate(&document);
        assert_eq!(report.errors, Vec::<String>::new());
        assert!(!report.warnings.is_empty(), "an unused schema is only a warning");

        document["info"]["title"] = "".into();
        assert!(validate(&document).errors.iter().any(|e| e.contains("title")));
        document["openapi"] = "3.0.3".into();
        assert!(!validate(&document).errors.is_empty());
        assert!(!validate(&json!({"openapi": "2.0"})).errors.is_empty());
    }

    #[test]
    fn a_route_rename_takes_its_cases_and_keeps_their_values() {
        let mut p = project();
        p.requests[0].headers = vec![crate::model::KeyValue::new("X-Mine", "1")];
        edit(&mut p, "/paths/~1a~1{id}", Edit::Rename("/b/{id}".into())).unwrap();
        edit(&mut p, "/paths/~1b~1{id}/get", Edit::Rename("delete".into())).unwrap();
        assert_eq!(
            p.requests[0].url, "https://e.test/a/{{id}}",
            "nothing moves before Apply"
        );
        apply(&mut p, false).unwrap();
        let case = &p.requests[0];
        assert_eq!(case.openapi_operation.as_deref(), Some("/paths/~1b~1{id}/delete"));
        assert_eq!(
            (case.method.as_str(), case.url.as_str()),
            ("DELETE", "https://e.test/b/{{id}}")
        );
        assert_eq!(case.headers[0].key, "X-Mine");
        assert_eq!(
            p.openapi.as_ref().unwrap().pointer("/paths/~1b~1{id}/delete/x-keep"),
            Some(&1.into())
        );
        assert_eq!(p.openapi_draft, None);
    }

    #[test]
    fn removed_operations_ask_before_their_cases_are_unbound() {
        let mut p = project();
        edit(&mut p, "/paths/~1a~1{id}", Edit::Remove).unwrap();
        // The same route again: the structured removal is still a removal.
        let again = json!({"get": {"parameters": [{"name": "id", "in": "path", "required": true, "schema": {}}],
            "responses": {"200": {"description": "new"}}}});
        edit(&mut p, "/paths", Edit::Add("/a/{id}".into(), again)).unwrap();
        let orphaned = Err(ApplyError::Orphaned(vec![("GET /a/{id}".into(), 1)]));
        assert_eq!(apply(&mut p, false), orphaned);
        assert!(p.requests[0].openapi_operation.is_some() && p.openapi_draft.is_some());
        apply(&mut p, true).unwrap();
        assert_eq!(p.requests[0].openapi_operation, None);
    }

    #[test]
    fn a_source_rename_of_a_path_parameter_follows_only_an_unambiguous_route() {
        let mut p = project();
        p.requests[0].openapi_path_values = vec![KeyValue::new("id", "42")];
        let renamed = text(&p)
            .replace("{id}", "{petId}")
            .replace("\"name\":\"id\"", "\"name\":\"petId\"");
        set_text(&mut p, &renamed);
        apply(&mut p, false).unwrap();
        assert_eq!(p.requests[0].url, "https://e.test/a/{{petId}}");
        assert_eq!(p.requests[0].openapi_path_values, [KeyValue::new("petId", "42")]);

        let moved = text(&p).replace("/a/{petId}", "/elsewhere/{petId}");
        set_text(&mut p, &moved);
        assert!(matches!(apply(&mut p, false), Err(ApplyError::Orphaned(_))));
    }

    #[test]
    fn edits_refuse_to_overwrite() {
        let mut p = project();
        let add = Edit::Add("title".into(), "x".into());
        assert_eq!(edit(&mut p, "/info", add), Err(EditError::Exists));
        assert_eq!(
            edit(&mut p, "/info/title", Edit::Rename("version".into())),
            Err(EditError::Exists)
        );
        assert_eq!(
            edit(&mut p, "/nowhere", Edit::Set(Value::Null)),
            Err(EditError::Missing)
        );
        assert_eq!(p.openapi_draft, None);
    }
}
