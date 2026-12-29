//! Editing a contract: one persisted draft, its diagnostics, structured edits, and Apply, which moves the cases.
//! Nothing here loads a file or URL a document refers to.
use enumset::EnumSet;
use roas::validation::{Options, Validate};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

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

/// Findings used for validation display and publication checks. Apply eligibility is tracked separately.
#[derive(Default, Debug)]
pub struct Report {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub infos: Vec<String>,
    pub findings: Vec<Finding>,
    pub apply_blocked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub rule_id: String,
    pub path: String,
    pub message: String,
    pub severity: Severity,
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
    let supported = supported_version(document);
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
            let findings = errors
                .iter()
                .map(|finding| Finding {
                    rule_id: String::new(),
                    path: finding.path.clone(),
                    message: finding.message.clone(),
                    severity: Severity::Error,
                })
                .chain(warnings.iter().map(|finding| Finding {
                    rule_id: String::new(),
                    path: finding.path.clone(),
                    message: finding.message.clone(),
                    severity: Severity::Warning,
                }))
                .collect();
            let mut report = report_from_findings(findings, false);
            report.findings.extend(spectral_findings(document));
            report_from_findings(report.findings, false)
        }
        Err(error) => report_from_findings(
            vec![Finding {
                rule_id: if version.starts_with("3.0.") || version.starts_with("3.1.") {
                    "oas-structure"
                } else {
                    "oas-version"
                }
                .into(),
                path: "#/openapi".into(),
                message: error,
                severity: Severity::Error,
            }],
            !supported,
        ),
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
        report.findings.retain(|finding| finding.rule_id != "oas-structure");
        report.findings.push(Finding {
            rule_id: "oas-structure".into(),
            path: String::new(),
            message: error,
            severity: Severity::Error,
        });
        let apply_blocked = report.apply_blocked;
        report = report_from_findings(report.findings, apply_blocked);
    } else if report.findings.is_empty() && !report.errors.is_empty() {
        report.findings = vec![Finding {
            rule_id: "oas-structure".into(),
            path: "#".into(),
            message: report.errors[0].clone(),
            severity: Severity::Error,
        }];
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

fn supported_version(document: &Value) -> bool {
    document
        .get("openapi")
        .and_then(Value::as_str)
        .is_some_and(|version| version.starts_with("3.0.") || version.starts_with("3.1."))
}

fn report_from_findings(findings: Vec<Finding>, apply_blocked: bool) -> Report {
    let mut report = Report {
        findings,
        apply_blocked,
        ..Report::default()
    };
    for finding in &report.findings {
        let message = if finding.rule_id.is_empty() {
            finding.message.clone()
        } else {
            format!("{}: {}", finding.rule_id, finding.message)
        };
        let display = if finding.path.is_empty() {
            message
        } else {
            format!("{}: {}", finding.path, message)
        };
        match finding.severity {
            Severity::Error => report.errors.push(display),
            Severity::Warning => report.warnings.push(display),
            Severity::Info => report.infos.push(display),
        }
    }
    report
}

fn pointer(parts: &[String]) -> String {
    if parts.is_empty() {
        return "#".into();
    }
    format!(
        "#{}",
        parts
            .iter()
            .map(|part| format!("/{}", escape(part)))
            .collect::<String>()
    )
}

fn spectral_findings(document: &Value) -> Vec<Finding> {
    let mut findings = vec![];
    if document.pointer("/info/contact").is_none() {
        findings.push(Finding {
            rule_id: "info-contact".into(),
            path: "#/info/contact".into(),
            message: "Info object should contain a contact object.".into(),
            severity: Severity::Warning,
        });
    }
    if let Some(paths) = document.get("paths").and_then(Value::as_object) {
        for (route, path_item) in paths {
            visit_path_item(path_item, &["paths".into(), route.clone()], &mut findings);
        }
    }
    if let Some(webhooks) = document.get("webhooks").and_then(Value::as_object) {
        for (name, path_item) in webhooks {
            visit_path_item(path_item, &["webhooks".into(), name.clone()], &mut findings);
        }
    }
    if let Some(items) = document.pointer("/components/pathItems").and_then(Value::as_object) {
        for (name, path_item) in items {
            visit_path_item(
                path_item,
                &["components".into(), "pathItems".into(), name.clone()],
                &mut findings,
            );
        }
    }
    media_example_findings(document, &mut findings);
    findings
}

fn media_example_findings(document: &Value, findings: &mut Vec<Finding>) {
    fn visit(
        value: &Value,
        parts: &mut Vec<String>,
        root: &Value,
        findings: &mut Vec<Finding>,
        version31: bool,
        checked: &mut usize,
    ) {
        match value {
            Value::Object(object) => {
                if let Some(content) = object.get("content").and_then(Value::as_object) {
                    for (media, media_type) in content {
                        let Some(schema) = media_type.get("schema") else {
                            continue;
                        };
                        let mut media_path = parts.clone();
                        media_path.extend(["content".into(), media.clone()]);
                        let mut examples = vec![];
                        if let Some(example) = media_type.get("example") {
                            examples.push(("example".to_string(), example.clone()));
                        }
                        if let Some(entries) = media_type.get("examples").and_then(Value::as_object) {
                            for (name, entry) in entries {
                                if let Some(value) = entry.get("value") {
                                    examples.push((name.clone(), value.clone()));
                                } else if let Some(reference) = entry.get("$ref").and_then(Value::as_str) {
                                    if let Some(value) =
                                        local_pointer(root, reference).and_then(|example| example.get("value"))
                                    {
                                        examples.push((name.clone(), value.clone()));
                                    } else {
                                        let mut at = media_path.clone();
                                        at.extend(["examples".into(), name.clone()]);
                                        findings.push(Finding {
                                            rule_id: "oas3-valid-media-example".into(),
                                            path: pointer(&at),
                                            message: "Example could not be checked because its reference could not be resolved locally.".into(),
                                            severity: Severity::Info,
                                        });
                                    }
                                } else if entry.get("externalValue").is_some() {
                                    let mut at = media_path.clone();
                                    at.extend(["examples".into(), name.clone()]);
                                    findings.push(Finding { rule_id: "oas3-valid-media-example".into(), path: pointer(&at), message: "Example could not be checked because it uses an external or unresolved reference.".into(), severity: Severity::Info });
                                }
                            }
                        }
                        let mut validator = None;
                        for (name, sample) in examples {
                            *checked += 1;
                            if *checked > 200 {
                                if *checked == 201 {
                                    findings.push(Finding {
                                        rule_id: "oas3-valid-media-example".into(),
                                        path: pointer(&media_path),
                                        message: "Stopped after checking 200 media examples.".into(),
                                        severity: Severity::Info,
                                    });
                                }
                                break;
                            }
                            let validator = validator.get_or_insert_with(|| {
                                if schema_has_external_refs(schema, root) {
                                    return Err(
                                        "Example could not be checked because its schema uses an external reference."
                                            .to_owned(),
                                    );
                                }
                                let mut schema_root = root.clone();
                                if !version31 {
                                    make_30_nullable(&mut schema_root);
                                }
                                let Some(root_obj) = schema_root.as_object_mut() else {
                                    return Err("Example could not be checked because the document is not an object."
                                        .to_owned());
                                };
                                root_obj.insert("allOf".into(), Value::Array(vec![schema.clone()]));
                                if version31 {
                                    root_obj.insert(
                                        "$schema".into(),
                                        Value::String("https://json-schema.org/draft/2020-12/schema".into()),
                                    );
                                } else {
                                    root_obj.insert(
                                        "$schema".into(),
                                        Value::String("http://json-schema.org/draft-04/schema#".into()),
                                    );
                                }
                                if version31 {
                                    jsonschema::draft202012::options().offline().build(&schema_root)
                                } else {
                                    jsonschema::draft4::options().offline().build(&schema_root)
                                }
                                .map_err(|error| format!("Example could not be checked: {error}"))
                            });
                            let result = match validator {
                                Ok(validator) => validator.iter_errors(&sample).next().map(|e| e.to_string()),
                                Err(message) => {
                                    let mut at = media_path.clone();
                                    at.extend(["examples".into(), name.clone()]);
                                    findings.push(Finding {
                                        rule_id: "oas3-valid-media-example".into(),
                                        path: pointer(&at),
                                        message: message.clone(),
                                        severity: Severity::Info,
                                    });
                                    None
                                }
                            };
                            if let Some(error) = result {
                                let mut at = media_path.clone();
                                if media_type.get("examples").is_some() {
                                    at.extend(["examples".into(), name]);
                                } else {
                                    at.push("example".into());
                                }
                                findings.push(Finding {
                                    rule_id: "oas3-valid-media-example".into(),
                                    path: pointer(&at),
                                    message: format!("Example does not match its schema: {error}"),
                                    severity: Severity::Error,
                                });
                            }
                        }
                    }
                }
                for (key, child) in object {
                    parts.push(key.clone());
                    visit(child, parts, root, findings, version31, checked);
                    parts.pop();
                }
            }
            Value::Array(items) => {
                for (index, child) in items.iter().enumerate() {
                    parts.push(index.to_string());
                    visit(child, parts, root, findings, version31, checked);
                    parts.pop();
                }
            }
            _ => {}
        }
    }
    let mut checked = 0;
    let version31 = document
        .get("openapi")
        .and_then(Value::as_str)
        .is_some_and(|v| v.starts_with("3.1."));
    visit(document, &mut vec![], document, findings, version31, &mut checked);
}

fn local_pointer<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    let pointer = reference.strip_prefix('#')?;
    if pointer.is_empty() {
        Some(root)
    } else {
        root.pointer(pointer)
    }
}

fn schema_has_external_refs(schema: &Value, root: &Value) -> bool {
    fn visit(value: &Value, root: &Value, references: &mut BTreeSet<String>, budget: &mut usize) -> bool {
        if *budget == 0 {
            return true;
        }
        *budget -= 1;
        match value {
            Value::Object(object) => {
                if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
                    if !reference.starts_with('#') {
                        return true;
                    }
                    if references.insert(reference.into())
                        && let Some(target) = local_pointer(root, reference)
                        && visit(target, root, references, budget)
                    {
                        return true;
                    }
                }
                object.values().any(|child| visit(child, root, references, budget))
            }
            Value::Array(items) => items.iter().any(|child| visit(child, root, references, budget)),
            _ => false,
        }
    }
    visit(schema, root, &mut BTreeSet::new(), &mut 20_000)
}

fn make_30_nullable(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if object.get("nullable").and_then(Value::as_bool) == Some(true) {
                if let Some(Value::String(kind)) = object.get("type") {
                    let kinds = vec![Value::String(kind.clone()), Value::String("null".into())];
                    object.insert("type".into(), Value::Array(kinds));
                } else if let Some(Value::Array(kinds)) = object.get_mut("type")
                    && !kinds.iter().any(|kind| kind == "null")
                {
                    kinds.push(Value::String("null".into()));
                }
            }
            for child in object.values_mut() {
                make_30_nullable(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                make_30_nullable(child);
            }
        }
        _ => {}
    }
}

fn visit_path_item(item: &Value, base: &[String], findings: &mut Vec<Finding>) {
    let Some(operations) = item.as_object() else { return };
    for (method, operation) in operations {
        if !matches!(
            method.as_str(),
            "get" | "put" | "post" | "delete" | "options" | "head" | "patch" | "trace"
        ) {
            continue;
        }
        let mut path = base.to_vec();
        path.push(method.clone());
        let obj = operation.as_object();
        for (key, rule, message) in [
            (
                "operationId",
                "operation-operationId",
                "Operation must have an operationId.",
            ),
            (
                "description",
                "operation-description",
                "Operation description must be present and non-empty.",
            ),
        ] {
            let absent = obj
                .and_then(|o| o.get(key))
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty());
            if absent {
                let mut at = path.clone();
                at.push(key.into());
                findings.push(Finding {
                    rule_id: rule.into(),
                    path: pointer(&at),
                    message: message.into(),
                    severity: Severity::Warning,
                });
            }
        }
        let has_success = obj
            .and_then(|o| o.get("responses"))
            .and_then(Value::as_object)
            .is_some_and(|responses| {
                responses.keys().any(|key| {
                    key == "2XX" || key == "3XX" || key.parse::<u16>().is_ok_and(|n| (200..400).contains(&n))
                })
            });
        if !has_success {
            let mut at = path;
            at.push("responses".into());
            findings.push(Finding {
                rule_id: "operation-success-response".into(),
                path: pointer(&at),
                message: "Operation must define at least one 2xx or 3xx response.".into(),
                severity: Severity::Warning,
            });
        }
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
fn check<S>(
    document: &Value,
    lenient: EnumSet<Options>,
) -> Result<
    (
        Vec<roas::validation::ValidationError>,
        Vec<roas::validation::ValidationError>,
    ),
    String,
>
where
    S: serde::de::DeserializeOwned + Validate,
{
    let spec: S = serde_json::from_value(modest(document)).map_err(|e| e.to_string())?;
    let run = |options| spec.validate(options, None).err().map_or(vec![], |e| e.errors);
    // External references stay accepted in both passes; they have their own notice.
    Ok((run(lenient), run(Options::IgnoreExternalReferences.into())))
}

/// The case's path values under the operation's new parameter names: a surviving name keeps its value, and a
/// renamed one takes it along when the route positions agree in both directions.
fn moved_values(request: &Request, names: &[String], old_route: &str, new_route: &str) -> Vec<KeyValue> {
    let old = &request.openapi_path_parameters;
    let positions = route_parameters(old_route).zip(route_parameters(new_route));
    names
        .iter()
        .filter_map(|name| {
            let from = if old.contains(name) {
                name.as_str()
            } else {
                let (before, after) = positions.as_ref().filter(|(a, b)| a.len() == b.len())?;
                let from = before[after.iter().position(|n| *n == name)?];
                if names.iter().any(|n| n == from)
                    || !old.iter().any(|n| n == from)
                    || !before.iter().zip(after).all(|(&a, &b)| (a == from) == (b == name))
                {
                    return None;
                }
                from
            };
            let value = request.openapi_path_values.iter().find(|p| p.key == from)?;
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
    UnsupportedVersion,
}

pub fn blocker(project: &Project) -> Option<Blocker> {
    if project.openapi_draft.is_some() {
        return Some(Blocker::Draft);
    }
    (!supported_version(project.openapi.as_ref()?)).then_some(Blocker::UnsupportedVersion)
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

/// Add or replace a field without replacing its containing OpenAPI object.
pub fn set_field(project: &mut Project, parent: &str, key: &str, value: Value) -> Result<(), EditError> {
    let field = format!("{parent}/{}", escape(key));
    let (document, _) = parse(&text(project)).map_err(|_| EditError::Unparsed)?;
    if document.pointer(&field).is_some() {
        edit(project, &field, Edit::Set(value))
    } else {
        edit(project, parent, Edit::Add(key.to_owned(), value))
    }
}

pub fn valid_route(route: &str) -> bool {
    route_parameters(route).is_some()
}

fn route_parameters(route: &str) -> Option<Vec<&str>> {
    if !route.starts_with('/')
        || route.contains(['?', '#', '\\'])
        || route.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let mut parts = route.split('{');
    if parts.next()?.contains('}') {
        return None;
    }
    let mut names = Vec::new();
    for part in parts {
        let (name, tail) = part.split_once('}')?;
        if name.contains('/') || tail.contains('}') || !openapi::safe_parameter_name(name) {
            return None;
        }
        names.push(name);
    }
    Some(names)
}

pub fn add_endpoint(project: &mut Project, route: &str, method: &str) -> Result<String, EditError> {
    let names = route_parameters(route).ok_or(EditError::Missing)?;
    if !openapi::METHODS.contains(&method) {
        return Err(EditError::Missing);
    }
    let (mut document, format) = parse(&text(project)).map_err(|_| EditError::Unparsed)?;
    let paths = document
        .as_object_mut()
        .ok_or(EditError::Missing)?
        .entry("paths")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or(EditError::Missing)?;
    let item = paths
        .entry(route)
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or(EditError::Missing)?;
    if item.contains_key(method) {
        return Err(EditError::Exists);
    }
    let mut operation = serde_json::json!({"responses": {"200": {"description": "OK"}}});
    let mut seen = BTreeSet::new();
    let parameters = names
        .into_iter()
        .filter(|name| seen.insert(*name))
        .map(|name| serde_json::json!({"name": name, "in": "path", "required": true, "schema": {"type": "string"}}))
        .collect::<Vec<_>>();
    if !parameters.is_empty() {
        operation["parameters"] = Value::Array(parameters);
    }
    item.insert(method.to_owned(), operation);
    project.openapi_draft = Some(openapi::write(&document, format).ok_or(EditError::Unparsed)?);
    Ok(format!("/paths/{}/{method}", escape(route)))
}

pub fn draft_pointer(project: &Project, applied: &str) -> String {
    follow(applied, &project.openapi_moves)
}

pub struct OperationMatches<'a, 'doc> {
    before: HashMap<&'a str, &'a openapi::Operation<'doc>>,
    after: HashMap<&'a str, &'a openapi::Operation<'doc>>,
    new_routes: HashMap<(&'static str, String), Option<&'a openapi::Operation<'doc>>>,
}

impl<'a, 'doc> OperationMatches<'a, 'doc> {
    pub fn new(before: &'a [openapi::Operation<'doc>], after: &'a [openapi::Operation<'doc>]) -> Self {
        let before: HashMap<_, _> = before.iter().map(|op| (op.pointer.as_str(), op)).collect();
        let mut new_routes = HashMap::new();
        for op in after.iter().filter(|op| !before.contains_key(op.pointer.as_str())) {
            new_routes
                .entry((op.method, shape(op.path)))
                .and_modify(|entry| *entry = None)
                .or_insert(Some(op));
        }
        Self {
            before,
            after: after.iter().map(|op| (op.pointer.as_str(), op)).collect(),
            new_routes,
        }
    }

    pub fn resolve(&self, moves: &[(String, String)], pointer: &str) -> Option<&'a openapi::Operation<'doc>> {
        let was = self.before.get(pointer)?;
        let moved = follow(pointer, moves);
        if moved.is_empty() {
            return None;
        }
        self.after.get(moved.as_str()).copied().or_else(|| {
            // Source can rename a path parameter without recording a structured move.
            self.new_routes.get(&(was.method, shape(was.path))).copied().flatten()
        })
    }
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
    /// The document is valid JSON/YAML but uses an OpenAPI version this app cannot apply.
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
    if !supported_version(&new) {
        let report = validate(&new);
        return Err(ApplyError::Invalid(report.errors));
    }
    let old = project.openapi.as_ref().unwrap_or(&Value::Null);
    let before = openapi::operations(old);
    let after = openapi::operations(&new);
    let operations = OperationMatches::new(&before, &after);
    let nested = project.folders.iter().flat_map(|f| &f.requests);
    let mut targets = HashMap::new();
    let mut orphaned = vec![];
    let mut orphan_positions = HashMap::new();
    for request in project.requests.iter().chain(nested) {
        let Some(pointer) = request.openapi_operation.as_deref() else {
            continue;
        };
        let Some(&was) = operations.before.get(pointer) else {
            continue;
        };
        let target = targets
            .entry(was.pointer.as_str())
            .or_insert_with(|| operations.resolve(&project.openapi_moves, pointer));
        if target.is_none() && !unbind {
            let index = *orphan_positions.entry(was.pointer.as_str()).or_insert_with(|| {
                orphaned.push((format!("{} {}", was.method.to_ascii_uppercase(), was.path), 0));
                orphaned.len() - 1
            });
            orphaned[index].1 += 1;
        }
    }
    if !orphaned.is_empty() && !unbind {
        return Err(ApplyError::Orphaned(orphaned));
    }
    let nested = project.folders.iter_mut().flat_map(|f| f.requests.iter_mut());
    for request in project.requests.iter_mut().chain(nested) {
        let Some(pointer) = request.openapi_operation.as_deref() else {
            continue;
        };
        let Some(&was) = operations.before.get(pointer) else {
            continue;
        };
        let Some(&Some(now)) = targets.get(pointer) else {
            request.openapi_operation = None;
            request.openapi_server_required = false;
            continue;
        };
        // Route and method belong to the operation; everything else is the case's own.
        let (a, b) = (openapi::case(old, was), openapi::case(&new, now));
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
        request.openapi_path_values = moved_values(request, &b.openapi_path_parameters, was.path, now.path);
        request.openapi_path_parameters = b.openapi_path_parameters;
        request.openapi_server_required = server_required;
        request.openapi_operation = Some(now.pointer.clone());
    }
    project.openapi = Some(new);
    project.openapi_source = source;
    project.openapi_format = format.into();
    discard(project);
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
        let unsupported = diagnose(r#"{"openapi":"2.0","info":{"title":"T","version":"1"},"paths":{}}"#).unwrap();
        assert_eq!(unsupported.findings[0].path, "#/openapi");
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
        set_text(
            &mut p,
            r#"{"openapi":"2.0","info":{"title":"T","version":"1"},"paths":{}}"#,
        );
        assert!(diagnose(&text(&p)).unwrap().apply_blocked);
        assert!(matches!(apply(&mut p, false), Err(ApplyError::Invalid(_))));
        assert_eq!(p.openapi, committed);
        let saved: Project = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(saved.openapi_draft, p.openapi_draft);
        let shared = crate::exchange::export(&p, false);
        assert!(!shared.contains("openapi_draft"));
        let original = p.openapi_source.clone();
        set_text(&mut p, &original);
        assert_eq!(p.openapi_draft, None, "typing the contract back is not a draft");
    }

    #[test]
    fn supported_contracts_with_validation_errors_can_be_exported() {
        let mut p = project();
        let mut document = p.openapi.clone().unwrap();
        document["info"].as_object_mut().unwrap().remove("title");
        let source = serde_json::to_string(&document).unwrap();
        set_text(&mut p, &source);

        let report = diagnose(&source).unwrap();
        assert!(!report.apply_blocked);
        assert!(!report.errors.is_empty());
        apply(&mut p, false).unwrap();
        assert!(p.openapi.as_ref().unwrap()["info"].get("title").is_none());
        assert_eq!(blocker(&p), None);

        p.openapi.as_mut().unwrap()["openapi"] = json!("2.0");
        assert_eq!(blocker(&p), Some(Blocker::UnsupportedVersion));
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
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.severity == Severity::Warning
                    && finding.path.contains("Unused")
                    && finding.message.contains("unused"))
        );

        document["info"]["title"] = "".into();
        let report = validate(&document);
        assert!(report.errors.iter().any(|e| e.contains("title")));
        assert!(report.findings.iter().any(|finding| finding.severity == Severity::Error
            && !finding.path.is_empty()
            && !finding.message.is_empty()));
        document["openapi"] = "3.0.3".into();
        assert!(!validate(&document).errors.is_empty());
        assert!(!validate(&json!({"openapi": "2.0"})).errors.is_empty());
    }

    #[test]
    fn spectral_rules_report_locations_and_example_schema_failures() {
        let document = json!({
            "openapi": "3.1.0", "info": {"title": "T", "version": "1"},
            "paths": {"/pets": {"get": {"responses": {"default": {"description": "ok", "content": {
                "application/json": {"schema": {"type": "integer"}, "example": "not an integer"}
            }}}}}}
        });
        let report = validate(&document);
        for rule in [
            "info-contact",
            "operation-operationId",
            "operation-description",
            "operation-success-response",
        ] {
            assert!(
                report
                    .findings
                    .iter()
                    .any(|finding| finding.rule_id == rule && finding.severity == Severity::Warning),
                "missing {rule}"
            );
        }
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.rule_id == "oas3-valid-media-example" && finding.severity == Severity::Error)
        );
        assert!(
            report
                .errors
                .iter()
                .any(|error| error.contains("oas3-valid-media-example"))
        );

        let mut valid = document;
        valid["info"]["contact"] = json!({"name": "API team"});
        valid["paths"]["/pets"]["get"]["operationId"] = "getPets".into();
        valid["paths"]["/pets"]["get"]["description"] = "List pets".into();
        valid["paths"]["/pets"]["get"]["responses"]["200"] = json!({"description": "ok"});
        valid["paths"]["/pets"]["get"]["responses"]["default"]["content"]["application/json"]["example"] = 42.into();
        let report = validate(&valid);
        assert!(report.errors.is_empty());
        assert!(report.warnings.is_empty());
    }

    #[test]
    fn example_validation_supports_local_schema_refs_and_never_fetches_external_refs() {
        let local = json!({
            "openapi": "3.1.0", "info": {"title": "T", "version": "1"}, "paths": {},
            "components": {"schemas": {"Count": {"type": "integer", "minimum": 1}}},
            "x-sample": {"content": {"application/json": {
                "schema": {"$ref": "#/components/schemas/Count"},
                "examples": {"tooSmall":{"value":0}, "wrongType":{"value":"a"}, "valid":{"value":5}}
            }}}
        });
        let report = validate(&local);
        let paths = report
            .findings
            .iter()
            .filter(|finding| finding.rule_id == "oas3-valid-media-example" && finding.severity == Severity::Error)
            .map(|finding| finding.path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            paths,
            [
                "#/x-sample/content/application~1json/examples/tooSmall",
                "#/x-sample/content/application~1json/examples/wrongType",
            ]
        );
        let external = json!({
            "openapi": "3.1.0", "info": {"title": "T", "version": "1"}, "paths": {},
            "x-sample": {"content": {"application/json": {"schema": {"$ref": "https://example.invalid/schema.json"}, "example": 0}}}
        });
        let report = validate(&external);
        assert!(report.errors.is_empty());
        assert!(report.infos.iter().any(|info| info.contains("could not be checked")));
    }

    #[test]
    fn examples_resolve_local_example_objects_and_oas_30_nullable() {
        let mut document = json!({
            "openapi": "3.1.0", "info": {"title": "T", "version": "1"}, "paths": {},
            "components": {"schemas": {"Maybe": {"type": "string"}}, "examples": {"Null": {"value": null}}},
            "x-sample": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Maybe"}, "examples": {"n": {"$ref": "#/components/examples/Null"}}}}}
        });
        assert!(
            validate(&document)
                .errors
                .iter()
                .any(|error| error.contains("oas3-valid-media-example"))
        );

        document["openapi"] = "3.0.3".into();
        document["components"]["schemas"]["Maybe"]["nullable"] = true.into();
        let report = validate(&document);
        assert!(report.errors.is_empty(), "{:#?}", report.errors);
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
    fn route_renames_keep_values_in_route_order_even_with_reordered_declarations() {
        let parameter = |name: &str| json!({"name":name,"in":"path","required":true,"schema":{"type":"string"}});
        let document = |route: &str, parameters: Vec<Value>| {
            json!({
                "openapi":"3.1.0","info":{"title":"Demo","version":"1"},
                "servers":[{"url":"https://e.test"}],
                "paths":{route:{"get":{"parameters":parameters}}}
            })
        };
        let old = document("/orgs/{org}/users/{user}", vec![parameter("org"), parameter("user")]);
        let mut project = openapi::import(&old.to_string()).unwrap().0;
        project.requests[0].openapi_path_values = vec![KeyValue::new("org", "42"), KeyValue::new("user", "99")];
        let draft = document(
            "/orgs/{team}/users/{member}",
            vec![parameter("member"), parameter("team")],
        );
        set_text(&mut project, &draft.to_string());
        apply(&mut project, false).unwrap();
        let request = &project.requests[0];
        assert_eq!(
            request.openapi_path_values,
            [KeyValue::new("member", "99"), KeyValue::new("team", "42")]
        );
        assert_eq!(
            crate::http::prepare(&project, &[], request).unwrap().url,
            "https://e.test/orgs/42/users/99"
        );
    }

    #[test]
    fn new_endpoints_seed_unique_path_parameters_from_embedded_segments() {
        let (mut project, ..) = openapi::import(
            r#"{"openapi":"3.1.0","info":{"title":"Test","version":"1"},"paths":{"/ping":{"get":{}}}}"#,
        )
        .unwrap();
        let pointer = add_endpoint(&mut project, "/files/{name}.{ext}/{name}", "post").unwrap();
        let (draft, _) = parse(project.openapi_draft.as_deref().unwrap()).unwrap();
        let params = draft
            .pointer(&format!("{pointer}/parameters"))
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(
            params.iter().map(|p| p["name"].as_str().unwrap()).collect::<Vec<_>>(),
            ["name", "ext"]
        );
        assert!(params.iter().all(|p| p["required"] == true));
        assert!(project.openapi.as_ref().unwrap().pointer(&pointer).is_none());
        assert_eq!(
            add_endpoint(&mut project, "/files/{name}.{ext}/{name}", "post"),
            Err(EditError::Exists)
        );
        assert!(!valid_route("/files/{invalid"));
        assert!(!valid_route("/files/invalid}"));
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
