//! Feeds the Design and Source views. Draft edits are saved by the autosave timer and never go through `flush`'s
//! changed branch: typing documentation must not cancel Sends or forget responses.
use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use fastapiclient_core::{
    contract::{self, ApplyError, Edit, EditError},
    model::Project,
    openapi,
};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::{
    BreadcrumbItem, ContractState, Ctx, Diagnostic, DiagnosticGroup, FieldRow, Main, flush,
    invalidate_project_responses, refresh, save,
};

/// A check that finishes after a newer edit (or another project) must not publish.
static CHECK: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static DEBOUNCE: slint::Timer = slint::Timer::default();
    /// The key being renamed while the prompt is open.
    static RENAMING: RefCell<String> = RefCell::default();
}

fn with_project<T>(c: &Ctx, f: impl FnOnce(&Project) -> T) -> Option<T> {
    let app = c.app.borrow();
    let project = app.ws.sel.and_then(|s| app.ws.projects.get(s.project))?;
    project.openapi.as_ref()?;
    Some(f(project))
}

pub fn focus_selection(ui: &Main, c: &Ctx) {
    let state = ui.global::<ContractState>();
    let (pointer, operation) = {
        let app = c.app.borrow();
        let endpoint = crate::openapi_session::pointer(&app.ws);
        let project = app.ws.sel.and_then(|sel| app.ws.projects.get(sel.project));
        let operation = endpoint.zip(project).map_or_else(String::new, |(pointer, project)| {
            contract::draft_pointer(project, pointer)
        });
        (
            if operation.is_empty() {
                "/info".to_owned()
            } else {
                operation.clone()
            },
            operation,
        )
    };
    state.set_pointer(pointer.into());
    state.set_operation_pointer(operation.into());
}

/// Shows the selected project's contract (or nothing for a project without one).
pub fn load(ui: &Main, c: &Ctx) {
    let state = ui.global::<ContractState>();
    let Some((id, draft, text)) = with_project(c, |p| (p.id.clone(), p.openapi_draft.is_some(), contract::text(p)))
    else {
        CHECK.fetch_add(1, Ordering::SeqCst);
        state.set_view(0);
        state.set_check_owner("".into());
        state.set_draft(false);
        state.set_text("".into());
        return;
    };
    state.set_draft(draft);
    state.set_edit_error(0);
    if state.get_check_owner() != id.as_str() || state.get_text() != text.as_str() {
        state.set_check_owner(id.into());
        state.set_text(text.as_str().into());
        // Undo must not bring in another project's contract.
        ui.global::<crate::CodeEditing>().invoke_undo_clear(3);
        check(ui, text, Duration::ZERO);
    }
    if state.get_view() == 1 {
        show_node(ui, c);
    }
}

/// Parses and validates on a thread, after `delay` without further edits.
fn check(ui: &Main, text: String, delay: Duration) {
    let generation = CHECK.fetch_add(1, Ordering::SeqCst) + 1;
    let state = ui.global::<ContractState>();
    state.set_status(3);
    state.set_apply_blocked(true);
    let weak = ui.as_weak();
    DEBOUNCE.with(|timer| {
        timer.start(slint::TimerMode::SingleShot, delay, move || {
            let (weak, text) = (weak.clone(), text.clone());
            std::thread::spawn(move || {
                let (status, apply_blocked, errors, warnings, infos, diagnostic, groups, truncated) =
                    match contract::diagnose(&text) {
                        Err(error) => {
                            let offset = parse_error_offset(&text, &error).map_or(-1, |n| n as i32);
                            (
                                1,
                                true,
                                0,
                                0,
                                0,
                                String::new(),
                                vec![(String::new(), 0, vec![(String::new(), error, offset)])],
                                false,
                            )
                        }
                        Ok(report) => {
                            let status = if report.errors.is_empty() { 0 } else { 2 };
                            let errors = report.errors.len();
                            let warnings = report.warnings.len();
                            let infos = report.infos.len();
                            let apply_blocked = report.apply_blocked;
                            let (groups, truncated) = diagnostic_groups(report.findings, &text);
                            (
                                status,
                                apply_blocked,
                                errors,
                                warnings,
                                infos,
                                String::new(),
                                groups,
                                truncated,
                            )
                        }
                    };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        publish(
                            &ui,
                            generation,
                            (
                                status,
                                apply_blocked,
                                errors,
                                warnings,
                                infos,
                                diagnostic,
                                groups,
                                truncated,
                            ),
                        );
                    }
                });
            });
        });
    });
}

/// Resolves JSON Pointers through their enclosing keys; opaque validator paths use a unique key only.
fn source_offset(text: &str, path: &str) -> Option<usize> {
    if let Some(pointer) = path.strip_prefix("#/") {
        let keys = pointer
            .split('/')
            .map(|part| part.replace("~1", "/").replace("~0", "~"))
            .collect::<Vec<_>>();
        if let Some(offset) = contextual_source_offset(text, &keys) {
            return Some(offset);
        }
        for key in keys.iter().rev() {
            let found = source_key_offsets(text, key);
            if found.len() == 1 {
                return found.first().copied();
            }
        }
        return None;
    }
    let candidates = path
        .split(['.', '[', ']'])
        .filter(|part| !part.is_empty() && !part.starts_with('#') && !part.starts_with('/'))
        .collect::<Vec<_>>();
    for key in candidates.into_iter().rev() {
        let found = source_key_offsets(text, key);
        if found.len() == 1 {
            return found.first().copied();
        }
        if found.len() > 1 {
            return None;
        }
    }
    None
}

fn contextual_source_offset(text: &str, path: &[String]) -> Option<usize> {
    let mut ancestors: Vec<(usize, String, usize)> = vec![];
    for (indent, key, offset) in source_key_records(text) {
        while ancestors.last().is_some_and(|(level, _, _)| *level >= indent) {
            ancestors.pop();
        }
        ancestors.push((indent, key, offset));
        let mut index = ancestors.len();
        let matches = path.iter().rev().all(|part| {
            if index > 0 && ancestors[index - 1].1 == *part {
                index -= 1;
                true
            } else {
                part.parse::<usize>().is_ok()
            }
        });
        if matches {
            return ancestors.last().map(|(_, _, offset)| *offset);
        }
    }
    None
}

fn source_key_records(text: &str) -> Vec<(usize, String, usize)> {
    let mut records = vec![];
    let mut line_start = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let (key_text, prefix) = trimmed.strip_prefix("- ").map_or((trimmed, 0), |rest| (rest, 2));
        let key = if key_text.starts_with('"') {
            quoted_source_key(key_text, '"')
        } else if key_text.starts_with('\'') {
            quoted_source_key(key_text, '\'')
        } else {
            key_text.split_once(':').map(|(key, _)| key.trim().to_string())
        };
        if let Some(key) = key.filter(|key| !key.is_empty()) {
            records.push((indent + prefix, key, line_start + indent + prefix));
        }
        line_start += line.len();
    }
    records
}

fn quoted_source_key(line: &str, quote: char) -> Option<String> {
    let end = line[1..].find(quote)? + 1;
    line[end + 1..]
        .trim_start()
        .starts_with(':')
        .then(|| line[1..end].to_string())
}

fn source_key_offsets(text: &str, key: &str) -> Vec<usize> {
    let patterns = [format!("\"{key}\""), format!("'{key}'"), format!("{key}:")];
    let mut found = vec![];
    for (line_start, line) in text.split_inclusive('\n').scan(0usize, |offset, line| {
        let start = *offset;
        *offset += line.len();
        Some((start, line))
    }) {
        for pattern in &patterns {
            if let Some(at) = line.find(pattern) {
                let after = &line[at + pattern.len()..];
                let key_end = pattern.ends_with(':') || after.trim_start().starts_with(':');
                if key_end {
                    found.push(line_start + at);
                    break;
                }
            }
        }
    }
    found
}

fn parse_error_offset(text: &str, error: &str) -> Option<usize> {
    let at = error.find("line ")? + "line ".len();
    let (line, rest) = error[at..].split_once(" column ")?;
    let line = line.parse::<usize>().ok()?.checked_sub(1)?;
    let column = rest
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse::<usize>()
        .ok()?
        .checked_sub(1)?;
    let line_text = text.split('\n').nth(line)?;
    let byte_column = line_text.char_indices().nth(column).map_or(line_text.len(), |(i, _)| i);
    let start = text.split_inclusive('\n').take(line).map(str::len).sum::<usize>();
    Some(start + byte_column)
}

#[cfg(test)]
#[test]
fn diagnostics_jump_only_to_unique_keys_and_keep_unicode_byte_offsets() {
    let text = "openapi: 3.1.0\ninfo:\n  title: Café\npaths: {}\n";
    assert_eq!(source_offset(text, "#.info.title"), Some(text.find("title:").unwrap()));
    assert_eq!(
        source_offset("info:\n  title: A\nother:\n  title: B\n", "#.info.title"),
        None
    );
    let syntax = "{\n  \"openapi\": \"3.1.0\",\n  ,\n}";
    let offset = parse_error_offset(syntax, "expected value at line 3 column 3").unwrap();
    assert_eq!(&syntax[offset..offset + 1], ",");
}

#[cfg(test)]
#[test]
fn diagnostics_jump_to_repeated_keys_using_the_json_pointer_context() {
    let pointer = "#/paths/~1branches~1{id}/put/operationId";
    for (text, target) in [
        (
            "openapi: 3.1.0\npaths:\n  /branches/{id}:\n    put:\n      operationId: updateBranch\n    get:\n      operationId: getBranch\n",
            "operationId: updateBranch",
        ),
        (
            "{\n  \"paths\": {\n    \"/branches/{id}\": {\n      \"put\": {\n        \"operationId\": \"updateBranch\"\n      },\n      \"get\": {\n        \"operationId\": \"getBranch\"\n      }\n    }\n  }\n}",
            "\"operationId\": \"updateBranch\"",
        ),
    ] {
        let offset = source_offset(text, pointer).expect("the pointer identifies one operationId");
        assert_eq!(offset, text.find(target).unwrap());
    }
}

#[cfg(test)]
#[test]
fn missing_properties_with_repeated_names_jump_to_their_unique_parent() {
    let text = "paths:\n  /one:\n    post:\n      operationId: one\n  /two:\n    post:\n      operationId: two\n  /target:\n    post:\n      summary: no id yet\n";
    let pointer = "#/paths/~1target/post/operationId";
    let offset = source_offset(text, pointer).expect("the route identifies the missing operationId");
    assert_eq!(offset, text.find("/target:").unwrap());
}

#[cfg(test)]
#[test]
fn diagnostics_put_errors_first_before_applying_the_200_finding_limit() {
    let warnings = (0..201).map(|index| contract::Finding {
        rule_id: "warning".into(),
        path: format!("#/a/{index:03}"),
        message: "warning".into(),
        severity: contract::Severity::Warning,
    });
    let findings = warnings
        .chain([
            contract::Finding {
                rule_id: "error".into(),
                path: "#/z".into(),
                message: "blocking error".into(),
                severity: contract::Severity::Error,
            },
            contract::Finding {
                rule_id: "info".into(),
                path: "#/info".into(),
                message: "informational finding".into(),
                severity: contract::Severity::Info,
            },
        ])
        .collect();

    let (groups, truncated) = diagnostic_groups(findings, "");
    assert!(truncated);
    assert_eq!(groups.len(), 200);
    assert_eq!((groups[0].0.as_str(), groups[0].1), ("#/z", 0));
    assert_eq!((groups[1].0.as_str(), groups[1].1), ("#/info", 2));
    assert_eq!((groups[2].0.as_str(), groups[2].1), ("#/a/000", 1));
    assert!(
        groups
            .windows(2)
            .all(|pair| { (severity_order(pair[0].1), &pair[0].0) <= (severity_order(pair[1].1), &pair[1].0) })
    );
}

type PlainItem = (String, String, i32);
type PlainGroup = (String, i32, Vec<PlainItem>);

fn diagnostic_groups(mut findings: Vec<contract::Finding>, text: &str) -> (Vec<PlainGroup>, bool) {
    findings.sort_by(|a, b| {
        severity_order(match a.severity {
            contract::Severity::Error => 0,
            contract::Severity::Warning => 1,
            contract::Severity::Info => 2,
        })
        .cmp(&severity_order(match b.severity {
            contract::Severity::Error => 0,
            contract::Severity::Warning => 1,
            contract::Severity::Info => 2,
        }))
        .then_with(|| a.path.cmp(&b.path))
        .then_with(|| a.rule_id.cmp(&b.rule_id))
        .then_with(|| a.message.cmp(&b.message))
    });
    let truncated = findings.len() > 200;
    findings.truncate(200);

    let mut by_path: BTreeMap<(String, i32), Vec<PlainItem>> = BTreeMap::new();
    for finding in findings {
        let offset = source_offset(text, &finding.path);
        let severity = match finding.severity {
            contract::Severity::Error => 0,
            contract::Severity::Warning => 1,
            contract::Severity::Info => 2,
        };
        by_path.entry((finding.path, severity)).or_default().push((
            finding.rule_id,
            finding.message,
            offset.map_or(-1, |n| n as i32),
        ));
    }

    let mut groups = by_path
        .into_iter()
        .map(|((path, severity), items)| (path, severity, items))
        .collect::<Vec<_>>();
    groups.sort_by(|a, b| {
        severity_order(a.1)
            .cmp(&severity_order(b.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    (groups, truncated)
}

fn severity_order(severity: i32) -> i32 {
    match severity {
        0 => 0,
        2 => 1,
        _ => 2,
    }
}

fn publish(
    ui: &Main,
    generation: u64,
    (status, apply_blocked, errors, warnings, infos, diagnostic, groups, truncated): (
        i32,
        bool,
        usize,
        usize,
        usize,
        String,
        Vec<PlainGroup>,
        bool,
    ),
) {
    if CHECK.load(Ordering::SeqCst) != generation {
        return;
    }
    let state = ui.global::<ContractState>();
    state.set_apply_blocked(apply_blocked);
    state.set_errors(errors as i32);
    state.set_warnings(warnings as i32);
    state.set_infos(infos as i32);
    state.set_diagnostics(diagnostic.into());
    state.set_diagnostics_truncated(truncated);
    let mut warning_section_started = false;
    state.set_diagnostic_groups(ModelRc::new(VecModel::from(
        groups
            .into_iter()
            .map(|(path, severity, items)| {
                let warning_start = severity == 1 && !warning_section_started;
                warning_section_started |= severity == 1;
                DiagnosticGroup {
                    path: path.into(),
                    severity,
                    count: items.len() as i32,
                    warning_start,
                    items: ModelRc::new(VecModel::from(
                        items
                            .into_iter()
                            .map(|(rule_id, message, offset)| Diagnostic {
                                rule_id: rule_id.into(),
                                message: message.into(),
                                offset,
                            })
                            .collect::<Vec<_>>(),
                    )),
                }
            })
            .collect::<Vec<_>>(),
    )));
    state.set_status(status);
}

#[cfg(test)]
pub fn check_rejects_stale_results(ui: &Main) {
    let old = CHECK.load(Ordering::SeqCst);
    CHECK.fetch_add(1, Ordering::SeqCst);
    let state = ui.global::<ContractState>();
    state.set_status(3);
    publish(ui, old, (0, true, 0, 0, 0, "old".into(), vec![], false));
    assert_eq!(state.get_status(), 3);
    publish(ui, old + 1, (2, false, 1, 0, 0, "new".into(), vec![], false));
    assert_eq!((state.get_status(), state.get_diagnostics().as_str()), (2, "new"));
}

fn field(key: String, value: &Value, renamable: bool) -> FieldRow {
    let (kind, text, count) = match value {
        Value::String(s) => (0, s.clone(), 0),
        Value::Number(n) => (1, n.to_string(), 0),
        Value::Bool(b) => (2, b.to_string(), 0),
        Value::Object(m) => (3, String::new(), m.len()),
        Value::Array(a) => (4, String::new(), a.len()),
        Value::Null => (5, "null".into(), 0),
    };
    // A one-line field would swallow line breaks and hide most of a long text.
    let long = kind == 0 && (key == "description" || text.contains('\n') || text.len() > 200);
    FieldRow {
        label: key.replace("~1", "/").replace("~0", "~").into(),
        key: key.into(),
        kind,
        value: if long {
            text.replace('\n', " ").into()
        } else {
            text.into()
        },
        count: count as i32,
        long,
        renamable,
    }
}

/// Keeps each breadcrumb's escaped pointer separate from its decoded label.
fn breadcrumb_items(pointer: &str) -> Vec<(String, String)> {
    let Some(segments) = pointer.strip_prefix('/') else {
        return vec![];
    };
    let mut ancestor = String::new();
    segments
        .split('/')
        .map(|segment| {
            ancestor.push('/');
            ancestor.push_str(segment);
            (segment.replace("~1", "/").replace("~0", "~"), ancestor.clone())
        })
        .collect()
}

#[cfg(test)]
#[test]
fn breadcrumbs_keep_escaped_navigation_pointers_and_decode_labels() {
    assert_eq!(
        breadcrumb_items("/paths/~1pets~1{id}/get"),
        vec![
            ("paths".into(), "/paths".into()),
            ("/pets/{id}".into(), "/paths/~1pets~1{id}".into()),
            ("get".into(), "/paths/~1pets~1{id}/get".into()),
        ]
    );
    assert_eq!(breadcrumb_items("/a~01"), vec![("a~1".into(), "/a~01".into())]);
    assert!(breadcrumb_items("").is_empty());
}

fn within_pointer(pointer: &str, ancestor: &str) -> bool {
    pointer == ancestor || pointer.strip_prefix(ancestor).is_some_and(|rest| rest.starts_with('/'))
}

/// 0 API info, 1 servers, 2 selected operation, 3 other paths, 4 components, 5 security, 6 document root.
fn active_section(pointer: &str, operation: &str) -> i32 {
    if within_pointer(pointer, "/info") {
        0
    } else if within_pointer(pointer, "/servers") {
        1
    } else if !operation.is_empty() && within_pointer(pointer, operation) {
        2
    } else if within_pointer(pointer, "/paths") {
        3
    } else if within_pointer(pointer, "/components") {
        4
    } else if within_pointer(pointer, "/security") {
        5
    } else {
        6
    }
}

#[cfg(test)]
#[test]
fn design_navigation_selects_operation_paths_and_root_sections_at_pointer_boundaries() {
    let operation = "/paths/~1pets~1{id}/get";
    assert_eq!(active_section("/info/contact", operation), 0);
    assert_eq!(active_section("/servers/0", operation), 1);
    assert_eq!(active_section(operation, operation), 2);
    assert_eq!(active_section("/paths/~1pets~1{id}/get/parameters/0", operation), 2);
    assert_eq!(active_section("/paths/~1pets~1{id}/post", operation), 3);
    assert_eq!(active_section("/paths", operation), 3);
    assert_eq!(active_section("/pathsExtra", operation), 6);
    assert_eq!(active_section("/components/schemas/Pet", operation), 4);
    assert_eq!(active_section("/security/0", operation), 5);
    assert_eq!(active_section("", operation), 6);
}

/// Fills the Design view for the open node.
fn show_node(ui: &Main, c: &Ctx) {
    let state = ui.global::<ContractState>();
    let pointer = state.get_pointer().to_string();
    let Some(document) = with_project(c, |p| contract::parse(&contract::text(p)).ok().map(|d| d.0)) else {
        return;
    };
    let operations = document.as_ref().map_or_else(Vec::new, openapi::operations);
    let current = state.get_operation_pointer();
    let picked = operations
        .iter()
        .position(|operation| within_pointer(&pointer, &operation.pointer))
        .or_else(|| {
            operations
                .iter()
                .position(|operation| operation.pointer == current.as_str())
        });
    state.set_endpoint_list(ModelRc::new(VecModel::from(
        operations
            .iter()
            .map(|operation| format!("{} {}", operation.method.to_ascii_uppercase(), operation.path).into())
            .collect::<Vec<_>>(),
    )));
    state.set_endpoint_index(picked.map_or(-1, |index| index as i32));
    let endpoint = picked.and_then(|index| operations.get(index));
    state.set_operation_pointer(endpoint.map_or("", |endpoint| endpoint.pointer.as_str()).into());
    state.set_endpoint_method(
        endpoint
            .map_or_else(String::new, |endpoint| endpoint.method.to_ascii_uppercase())
            .into(),
    );
    state.set_endpoint_route(endpoint.map_or("", |endpoint| endpoint.path).into());
    state.set_breadcrumbs(ModelRc::new(VecModel::from(
        breadcrumb_items(&pointer)
            .into_iter()
            .map(|(label, pointer)| BreadcrumbItem {
                label: label.into(),
                pointer: pointer.into(),
            })
            .collect::<Vec<_>>(),
    )));
    let node = document.as_ref().and_then(|d| d.pointer(&pointer));
    state.set_active_section(active_section(&pointer, current.as_str()));
    state.set_missing(node.is_none());
    // Only a top-level section can be created; a nested node that moved or went away just offers Up.
    state.set_creatable(pointer.matches('/').count() == 1);
    state.set_scalar(node.is_some_and(|n| !n.is_object() && !n.is_array()));
    state.set_list_node(node.is_some_and(Value::is_array));
    state.set_scalar_value(
        node.and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| node.map(Value::to_string))
            .unwrap_or_default()
            .into(),
    );
    // Paths, methods and component names are the keys worth renaming.
    let renamable = pointer == "/paths"
        || pointer.starts_with("/paths/") && pointer.matches('/').count() == 2
        || pointer.starts_with("/components/") && pointer.matches('/').count() == 2;
    let rows: Vec<FieldRow> = match node {
        // Keys go into pointers, so rows carry them escaped.
        Some(Value::Object(map)) => map
            .iter()
            .map(|(key, value)| field(contract::escape(key), value, renamable))
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(i, value)| field(i.to_string(), value, false))
            .collect(),
        _ => vec![],
    };
    state.set_rows(ModelRc::new(VecModel::from(rows)));
    show_endpoint_node(&state, document.as_ref(), &pointer, endpoint);
}

fn show_endpoint_node(
    state: &ContractState,
    document: Option<&Value>,
    pointer: &str,
    endpoint: Option<&openapi::Operation<'_>>,
) {
    let node = document.and_then(|document| document.pointer(pointer));
    let name = pointer.rsplit('/').next().unwrap_or("");
    let parent = pointer.rsplit_once('/').map_or("", |(parent, _)| parent);
    let end_kind = if endpoint.is_some_and(|endpoint| endpoint.pointer == pointer) {
        1
    } else if pointer.starts_with("/paths/") && name == "parameters" {
        2
    } else if parent == "/components/parameters" || parent.ends_with("/parameters") && name.parse::<usize>().is_ok() {
        3
    } else if parent == "/components/requestBodies" || pointer.starts_with("/paths/") && name == "requestBody" {
        4
    } else if parent.ends_with("/requestBody/content")
        || parent.starts_with("/components/requestBodies/") && parent.ends_with("/content")
    {
        5
    } else if (pointer.starts_with("/paths/") || pointer.starts_with("/components/"))
        && (matches!(name, "schema" | "example" | "examples" | "default")
            || pointer.contains("/examples/") && name == "value")
    {
        6
    } else {
        0
    };
    state.set_endpoint_kind(end_kind);
    state.set_media_type(
        if end_kind == 5 {
            name.replace("~1", "/").replace("~0", "~")
        } else {
            String::new()
        }
        .into(),
    );
    state.set_fragment(
        node.map_or_else(String::new, |value| {
            serde_json::to_string_pretty(value).unwrap_or_default()
        })
        .into(),
    );
    let field = |key| {
        node.and_then(|value| value.pointer(key))
            .and_then(Value::as_str)
            .unwrap_or("")
    };
    let reference = field("/$ref");
    let target = reference
        .strip_prefix('#')
        .filter(|path| document.is_some_and(|doc| doc.pointer(path).is_some()));
    state.set_endpoint_reference(reference.into());
    state.set_reference_pointer(target.unwrap_or("").into());
    state.set_parameter_name(field("/name").into());
    state.set_parameter_location(
        ["path", "query", "header", "cookie"]
            .iter()
            .position(|location| *location == field("/in"))
            .map_or(-1, |i| i as i32),
    );
    state.set_parameter_type(
        ["string", "integer", "number", "boolean", "array", "object"]
            .iter()
            .position(|kind| *kind == field("/schema/type"))
            .map_or(-1, |i| i as i32),
    );
    state.set_parameter_required(node.and_then(|node| node.get("required")).and_then(Value::as_bool) == Some(true));
    let entries: Vec<crate::EndpointLink> = match end_kind {
        2 => node
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, item)| {
                let name = item
                    .get("name")
                    .or_else(|| item.get("$ref"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let detail = item.get("in").and_then(Value::as_str).unwrap_or("");
                crate::EndpointLink {
                    title: name.into(),
                    detail: detail.into(),
                    pointer: format!("{pointer}/{i}").into(),
                }
            })
            .collect(),
        4 => node
            .and_then(|node| node.get("content"))
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(media, _)| crate::EndpointLink {
                title: media.as_str().into(),
                detail: "".into(),
                pointer: format!("{pointer}/content/{}", contract::escape(media)).into(),
            })
            .collect(),
        _ => vec![],
    };
    state.set_endpoint_links(ModelRc::new(VecModel::from(entries)));
}

/// Applies a change to the draft and marks the project for the autosave.
fn change(ui: &Main, c: &Ctx, f: impl FnOnce(&mut Project) -> Result<(), EditError>) -> bool {
    if ui.get_testing_draft() {
        ui.invoke_leave_draft();
    }
    let outcome = {
        let mut app = c.app.borrow_mut();
        let Some(sel) = app.ws.sel else { return false };
        let persist = app.persist;
        let Some(project) = app.ws.projects.get_mut(sel.project) else {
            return false;
        };
        // shortcut: each keystroke re-reads the whole draft on the UI thread, move to a worker if large specs lag.
        let outcome = f(project);
        let (id, text, draft) = (
            project.id.clone(),
            contract::text(project),
            project.openapi_draft.is_some(),
        );
        if outcome.is_ok() && persist {
            app.dirty.insert(id);
        }
        outcome.map(|()| (text, draft))
    };
    let state = ui.global::<ContractState>();
    match outcome {
        Ok((text, draft)) => {
            state.set_edit_error(0);
            state.set_draft(draft);
            if state.get_text() != text.as_str() {
                state.set_text(text.as_str().into());
                ui.global::<crate::CodeEditing>().invoke_undo_clear(3);
            }
            check(ui, text, Duration::from_millis(300));
            true
        }
        Err(EditError::Exists) => {
            state.set_edit_error(1);
            false
        }
        Err(_) => false,
    }
}

/// Source already has the edited text, so keep it directly instead of exporting the applied contract per keypress.
fn source_changed(ui: &Main, c: &Ctx, text: String) {
    if ui.get_testing_draft() {
        ui.invoke_leave_draft();
    }
    let mut app = c.app.borrow_mut();
    let Some(sel) = app.ws.sel else { return };
    let persist = app.persist;
    let id = {
        let Some(project) = app.ws.projects.get_mut(sel.project) else {
            return;
        };
        project.openapi_draft = Some(text.clone());
        project.id.clone()
    };
    if persist {
        app.dirty.insert(id);
    }
    drop(app);
    let state = ui.global::<ContractState>();
    state.set_draft(true);
    state.set_edit_error(0);
    check(ui, text, Duration::from_millis(300));
}

fn go(ui: &Main, c: &Ctx, pointer: &str) {
    let state = ui.global::<ContractState>();
    state.set_pointer(pointer.into());
    state.set_edit_error(0);
    show_node(ui, c);
}

fn operation_at(ui: &Main, pointer: &str) {
    let state = ui.global::<ContractState>();
    state.set_operation_pointer(pointer.into());
    state.set_pointer(pointer.into());
}

fn create_node(ui: &Main, c: &Ctx, key: &str, value: Value) {
    let parent = ui.global::<ContractState>().get_pointer().to_string();
    let pointer = format!("{parent}/{}", contract::escape(key));
    let found =
        contract::parse(&ui.global::<ContractState>().get_text()).is_ok_and(|(doc, _)| doc.pointer(&pointer).is_some());
    if found
        || change(ui, c, |project| {
            contract::edit(project, &parent, Edit::Add(key.into(), value))
        })
    {
        go(ui, c, &pointer);
    }
}

fn media_type(name: &str) -> bool {
    name.split_once('/')
        .is_some_and(|(kind, subtype)| !kind.is_empty() && !subtype.is_empty())
}

const METHODS: [&str; 8] = ["get", "post", "put", "patch", "delete", "head", "options", "trace"];

/// The member of the open node a row names (rows carry escaped keys).
fn member(ui: &Main, key: &str) -> String {
    format!("{}/{key}", ui.global::<ContractState>().get_pointer())
}

pub fn rename(ui: &Main, c: &Ctx, name: &str) {
    let pointer = member(ui, &RENAMING.with(|r| r.borrow().clone()));
    let name = name.trim().to_owned();
    if change(ui, c, |p| contract::edit(p, &pointer, Edit::Rename(name))) {
        show_node(ui, c);
    }
}

fn apply(ui: &Main, c: &Ctx, unbind: bool) {
    flush(ui, c);
    let outcome = {
        let mut app = c.app.borrow_mut();
        let Some(sel) = app.ws.sel else { return };
        let Some(project) = app.ws.projects.get_mut(sel.project) else {
            return;
        };
        let before = project.openapi.clone();
        let moved = ui.global::<ContractState>().get_operation_pointer();
        let applied = contract::apply(project, unbind);
        let changed = project.openapi != before;
        let (id, document) = (project.id.clone(), project.openapi.clone());
        applied.map(|()| {
            // The open operation may have moved or gone.
            let gone = app.ws.operation().is_some_and(|o| {
                document
                    .as_ref()
                    .is_none_or(|d| !openapi::operations(d).iter().any(|x| x.pointer == o))
            });
            if gone {
                let moved = document.as_ref().and_then(|doc| {
                    openapi::operations(doc)
                        .iter()
                        .position(|operation| operation.pointer == moved.as_str())
                });
                if let Some(index) = moved {
                    app.ws.select_operation(sel.project, index);
                } else {
                    app.ws.select_project(sel.project);
                }
            }
            save(ui, &mut app, sel.project);
            (id, changed)
        })
    };
    match outcome {
        Ok((id, changed)) => {
            // Cancels the project's Sends too; the reload below resets the generation and pending dialogs.
            if changed {
                invalidate_project_responses(c, &id);
            }
            refresh(ui, c, true);
        }
        Err(ApplyError::Orphaned(operations)) => {
            let list: Vec<String> = operations
                .iter()
                .map(|(operation, cases)| format!("{operation}  ({cases})"))
                .collect();
            ui.set_orphaned_list(list.join("\n").into());
            ui.set_prompt_kind(13);
            ui.set_prompt_open(true);
        }
        // The button is disabled while checking and for unsupported versions; a stale click checks again.
        Err(ApplyError::Unparsed(_) | ApplyError::Invalid(_)) => load(ui, c),
    }
}

pub fn wire(ui: &Main, c: &Ctx) {
    let state = ui.global::<ContractState>();
    macro_rules! on {
        ($method:ident, |$ui:ident, $c:ident $(, $arg:ident)*| $body:block) => {{
            let (weak, c) = (ui.as_weak(), c.clone());
            state.$method(move |$($arg),*| {
                let ($ui, $c) = (weak.unwrap(), &c);
                $body
            });
        }};
    }
    on!(on_open, |ui, c, view| {
        flush(&ui, c);
        ui.global::<ContractState>().set_view(view);
        load(&ui, c);
    });
    on!(on_pick_endpoint, |ui, c, index| {
        let endpoint = with_project(c, |project| {
            let (doc, _) = contract::parse(&contract::text(project)).ok()?;
            openapi::operations(&doc)
                .into_iter()
                .nth(usize::try_from(index).ok()?)
                .map(|operation| operation.pointer)
        })
        .flatten();
        if let Some(endpoint) = endpoint {
            operation_at(&ui, &endpoint);
            show_node(&ui, c);
        }
    });
    on!(on_add_endpoint, |ui, c, route, method| {
        let mut pointer = String::new();
        let route = route.trim();
        let Some(method) = METHODS.get(method as usize) else {
            return;
        };
        if !contract::valid_route(route) {
            ui.global::<ContractState>().set_edit_error(3);
            return;
        }
        if change(&ui, c, |project| {
            pointer = contract::add_endpoint(project, route, method)?;
            Ok(())
        }) {
            operation_at(&ui, &pointer);
            show_node(&ui, c);
        }
    });
    on!(on_rename_endpoint, |ui, c, value, method| {
        let state = ui.global::<ContractState>();
        let current = state.get_operation_pointer();
        let Some((path, verb)) = current.rsplit_once('/') else {
            return;
        };
        let value = value.trim();
        let (from, to, key) = if method {
            let method = value.to_ascii_lowercase();
            if !METHODS.contains(&method.as_str()) {
                return;
            }
            (current.to_string(), format!("{path}/{method}"), method)
        } else {
            if !contract::valid_route(value) {
                state.set_edit_error(3);
                return;
            }
            (
                path.to_owned(),
                format!("/paths/{}/{verb}", contract::escape(value)),
                value.to_owned(),
            )
        };
        if to != current.as_str() && change(&ui, c, |project| contract::edit(project, &from, Edit::Rename(key))) {
            operation_at(&ui, &to);
            show_node(&ui, c);
        }
    });
    on!(on_endpoint_section, |ui, c, key| {
        let value = match key.as_str() {
            "parameters" => json!([]),
            "requestBody" => json!({"content": {}}),
            "example" | "default" => Value::Null,
            _ => json!({}),
        };
        create_node(&ui, c, &key, value);
    });
    on!(on_path_parameters, |ui, c| {
        let state = ui.global::<ContractState>();
        let pointer = state.get_pointer();
        if let Some((path, _)) = pointer.rsplit_once('/') {
            state.set_pointer(path.into());
            create_node(&ui, c, "parameters", json!([]));
            if state.get_pointer() == path {
                go(&ui, c, &pointer);
            }
        }
    });
    on!(on_parameter_default, |ui, c| {
        let state = ui.global::<ContractState>();
        let pointer = state.get_pointer().to_string();
        let schema = format!("{pointer}/schema");
        if change(&ui, c, |project| {
            let (doc, _) = contract::parse(&contract::text(project)).map_err(|_| EditError::Unparsed)?;
            if doc.pointer(&schema).is_none() {
                contract::set_field(project, &pointer, "schema", json!({"default": null}))
            } else if doc.pointer(&format!("{schema}/default")).is_none() {
                contract::set_field(project, &schema, "default", Value::Null)
            } else {
                Ok(())
            }
        }) {
            go(&ui, c, &format!("{schema}/default"));
        }
    });
    on!(on_add_parameter, |ui, c, location| {
        let state = ui.global::<ContractState>();
        let pointer = state.get_pointer().to_string();
        let index = state.get_endpoint_links().row_count();
        let Some(location) = ["path", "query", "header", "cookie"].get(location as usize) else {
            return;
        };
        let value = json!({"name": "", "in": location, "required": *location == "path", "schema": {"type": "string"}});
        if change(&ui, c, |project| {
            contract::edit(project, &pointer, Edit::Add(String::new(), value))
        }) {
            go(&ui, c, &format!("{pointer}/{index}"));
        }
    });
    on!(on_endpoint_field, |ui, c, key, value| {
        let state = ui.global::<ContractState>();
        let pointer = state.get_pointer().to_string();
        if change(&ui, c, |project| match key.as_str() {
            "type" => {
                let (doc, _) = contract::parse(&contract::text(project)).map_err(|_| EditError::Unparsed)?;
                let schema = format!("{pointer}/schema");
                if doc.pointer(&schema).is_none() {
                    contract::set_field(project, &pointer, "schema", json!({"type": value.as_str()}))
                } else {
                    contract::set_field(project, &schema, "type", json!(value.as_str()))
                }
            }
            "required" => contract::set_field(project, &pointer, "required", json!(value == "true")),
            "in" if value == "path" => {
                // A path parameter is always required. Keep both edits together if either fails.
                let mut next = project.clone();
                contract::set_field(&mut next, &pointer, "in", json!("path"))?;
                contract::set_field(&mut next, &pointer, "required", json!(true))?;
                *project = next;
                Ok(())
            }
            _ => contract::set_field(project, &pointer, &key, json!(value.as_str())),
        }) {
            show_node(&ui, c);
        }
    });
    on!(on_add_media, |ui, c, name| {
        let state = ui.global::<ContractState>();
        let name = name.trim();
        if !media_type(name) {
            state.set_edit_error(5);
            return;
        }
        let pointer = state.get_pointer().to_string();
        let content = format!("{pointer}/content");
        if change(&ui, c, |project| {
            let (doc, _) = contract::parse(&contract::text(project)).map_err(|_| EditError::Unparsed)?;
            if doc.pointer(&content).is_none() {
                contract::set_field(project, &pointer, "content", json!({name: {}}))
            } else {
                contract::edit(project, &content, Edit::Add(name.to_owned(), json!({})))
            }
        }) {
            go(&ui, c, &format!("{content}/{}", contract::escape(name)));
        }
    });
    on!(on_rename_media, |ui, c, name| {
        let state = ui.global::<ContractState>();
        let name = name.trim();
        if !media_type(name) {
            state.set_edit_error(5);
            return;
        }
        let pointer = state.get_pointer();
        let Some((parent, _)) = pointer.rsplit_once('/') else {
            return;
        };
        let target = format!("{parent}/{}", contract::escape(name));
        if target != pointer.as_str()
            && change(&ui, c, |project| {
                contract::edit(project, &pointer, Edit::Rename(name.into()))
            })
        {
            go(&ui, c, &target);
        }
    });
    on!(on_save_fragment, |ui, c, text| {
        let state = ui.global::<ContractState>();
        let pointer = state.get_pointer().to_string();
        let value = serde_json::from_str(&text).or_else(|_| contract::parse(&text).map(|(value, _)| value));
        match value {
            Ok(value) => {
                if change(&ui, c, |project| contract::edit(project, &pointer, Edit::Set(value))) {
                    show_node(&ui, c);
                }
            }
            Err(_) => state.set_edit_error(4),
        }
    });
    on!(on_remove_node, |ui, c| {
        let state = ui.global::<ContractState>();
        let pointer = state.get_pointer().to_string();
        if change(&ui, c, |project| contract::edit(project, &pointer, Edit::Remove)) {
            let parent = pointer.rsplit_once('/').map_or("", |(parent, _)| parent);
            if state.get_operation_pointer() == pointer.as_str() {
                operation_at(&ui, "");
                go(&ui, c, "/paths");
            } else {
                go(&ui, c, parent);
            }
        }
    });
    on!(on_open_finding, |ui, c, path, offset| {
        let state = ui.global::<ContractState>();
        if state.get_status() == 3 {
            return;
        }
        let target = path
            .strip_prefix('#')
            .filter(|path| path.starts_with("/paths/"))
            .and_then(|path| {
                with_project(c, |project| {
                    let (doc, _) = contract::parse(&contract::text(project)).ok()?;
                    let (operation, rest) = openapi::operations(&doc).into_iter().find_map(|operation| {
                        let rest = path.strip_prefix(&operation.pointer)?;
                        (rest.is_empty() || rest.starts_with('/')).then_some((operation, rest))
                    })?;
                    let parameter = rest.strip_prefix("/parameters/").map(|field| {
                        field.split('/').next().map_or(path.to_owned(), |index| {
                            format!("{}/parameters/{index}", operation.pointer)
                        })
                    });
                    let target =
                        if doc.pointer(path).is_some() && (path.ends_with("/example") || path.ends_with("/value")) {
                            path.to_owned()
                        } else if path.contains("/examples/") && doc.pointer(&format!("{path}/value")).is_some() {
                            format!("{path}/value")
                        } else if let Some(parameter) = parameter.filter(|parameter| doc.pointer(parameter).is_some()) {
                            parameter
                        } else if rest.starts_with("/requestBody")
                            && doc.pointer(&format!("{}/requestBody", operation.pointer)).is_some()
                        {
                            format!("{}/requestBody", operation.pointer)
                        } else {
                            return None;
                        };
                    Some((operation.pointer, target))
                })
                .flatten()
            });
        if let Some((operation, target)) = target {
            state.set_view(1);
            state.set_operation_pointer(operation.into());
            go(&ui, c, &target);
        } else if offset >= 0 {
            state.invoke_jump_source(offset);
        }
    });
    on!(on_edited, |ui, c, text| {
        source_changed(&ui, c, text.to_string());
    });
    on!(on_jump_source, |ui, _c, offset| {
        let state = ui.global::<ContractState>();
        state.set_view(2);
        state.set_jump_offset(-1);
        state.set_jump_offset(offset);
    });
    on!(on_apply, |ui, c, unbind| { apply(&ui, c, unbind) });
    on!(on_discard, |ui, c| {
        change(&ui, c, |p| {
            contract::discard(p);
            Ok(())
        });
        show_node(&ui, c);
    });
    on!(on_go, |ui, c, pointer| {
        go(&ui, c, &pointer);
    });
    on!(on_up, |ui, c| {
        let state = ui.global::<ContractState>();
        let pointer = state.get_pointer();
        let parent = pointer.rsplit_once('/').map_or("", |p| p.0);
        state.set_pointer(parent.into());
        show_node(&ui, c);
    });
    on!(on_create, |ui, c| {
        let pointer = ui.global::<ContractState>().get_pointer().to_string();
        // Only the top-level sections can be absent: the buttons are the only way to a missing node.
        let value = if matches!(pointer.as_str(), "/servers" | "/security") {
            json!([])
        } else {
            json!({})
        };
        let name = pointer.trim_start_matches('/').to_owned();
        if !name.contains('/') && change(&ui, c, |p| contract::edit(p, "", Edit::Add(name, value))) {
            show_node(&ui, c);
        }
    });
    on!(on_set, |ui, c, key, text| {
        let pointer = member(&ui, &key);
        let state = ui.global::<ContractState>();
        let ok = change(&ui, c, |p| {
            let document = contract::parse(&contract::text(p)).map_err(|_| EditError::Unparsed)?.0;
            let value = match document.pointer(&pointer).ok_or(EditError::Missing)? {
                Value::Number(_) => Value::Number(text.trim().parse().map_err(|_| EditError::Missing)?),
                Value::Bool(_) => Value::Bool(text == "true"),
                Value::Null => serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.to_string())),
                _ => Value::String(text.to_string()),
            };
            contract::edit(p, &pointer, Edit::Set(value))
        });
        // Only a number can be refused here; the rows stay as typed.
        state.set_edit_error(if ok { 0 } else { 2 });
    });
    on!(on_set_scalar, |ui, c, text| {
        let pointer = ui.global::<ContractState>().get_pointer().to_string();
        change(&ui, c, |p| {
            contract::edit(p, &pointer, Edit::Set(Value::String(text.to_string())))
        });
    });
    on!(on_add, |ui, c, name, kind| {
        let pointer = ui.global::<ContractState>().get_pointer().to_string();
        let value = match kind {
            1 => json!(0),
            2 => json!(false),
            3 => json!({}),
            4 => json!([]),
            _ => json!(""),
        };
        let name = name.trim().to_owned();
        if change(&ui, c, |p| contract::edit(p, &pointer, Edit::Add(name, value))) {
            show_node(&ui, c);
        }
    });
    on!(on_remove, |ui, c, key| {
        let pointer = member(&ui, &key);
        if change(&ui, c, |p| contract::edit(p, &pointer, Edit::Remove)) {
            show_node(&ui, c);
        }
    });
    on!(on_ask_rename, |ui, _c, key| {
        RENAMING.with(|r| *r.borrow_mut() = key.to_string());
        ui.set_prompt_text(key.replace("~1", "/").replace("~0", "~").into());
        ui.set_prompt_kind(14);
        ui.set_prompt_open(true);
    });
}
