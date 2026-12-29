//! Feeds the Design and Source views. Draft edits are saved by the autosave timer and never go through `flush`'s
//! changed branch: typing documentation must not cancel Sends or forget responses.
use std::{
    cell::RefCell,
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use fastapiclient_core::{
    contract::{self, ApplyError, Edit, EditError},
    model::Project,
    openapi,
};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::{
    BreadcrumbItem, ContractState, Ctx, Diagnostic, DiagnosticGroup, FieldRow, Main, MediaRow, ParamRow, ResponseRow,
    flush, invalidate_project_responses, operation_page, refresh, save, source_scope::PathSource,
};

/// A check that finishes after a newer edit (or another project) must not publish.
static CHECK: AtomicU64 = AtomicU64::new(0);
type CheckedFindings = (Arc<str>, Arc<[contract::Finding]>);
struct SourcePath {
    owner: SharedString,
    anchor: String,
    path: String,
    saved: SharedString,
    source: PathSource,
}

struct DocsEdit {
    project_id: String,
    draft: Option<String>,
    moves: Vec<(String, String)>,
    draft_only: SharedString,
}

thread_local! {
    static DEBOUNCE: slint::Timer = slint::Timer::default();
    /// The key being renamed while the prompt is open.
    static RENAMING: RefCell<String> = RefCell::default();
    static FINDINGS: RefCell<Option<CheckedFindings>> = const { RefCell::new(None) };
    static SOURCE_PATH: RefCell<Option<SourcePath>> = const { RefCell::new(None) };
    static DOC_EDIT: RefCell<Option<DocsEdit>> = const { RefCell::new(None) };
    static DOC_DETAILS: RefCell<BTreeMap<(String, i32), Vec<SharedString>>> = const { RefCell::new(BTreeMap::new()) };
}

fn with_project<T>(c: &Ctx, f: impl FnOnce(&Project) -> T) -> Option<T> {
    let app = c.app.borrow();
    let project = app.ws.sel.and_then(|s| app.ws.projects.get(s.project))?;
    project.openapi.as_ref()?;
    Some(f(project))
}

fn begin_doc_edit(c: &Ctx, state: &ContractState) -> bool {
    let snapshot = with_project(c, |project| DocsEdit {
        project_id: project.id.clone(),
        draft: project.openapi_draft.clone(),
        moves: project.openapi_moves.clone(),
        draft_only: state.get_draft_only_operation(),
    });
    let started = snapshot.is_some();
    DOC_EDIT.with(|edit| edit.replace(snapshot));
    started
}

fn close_doc_edit(state: &ContractState) -> Option<DocsEdit> {
    state.set_detail_owner("".into());
    state.set_editing("".into());
    state.set_editing_row("".into());
    close_fragment(state);
    state.set_edit_error(0);
    DOC_EDIT.with(|edit| edit.take())
}

pub fn focus_selection(ui: &Main, c: &Ctx) {
    let state = ui.global::<ContractState>();
    state.set_draft_only_operation("".into());
    state.set_all_problems(false);
    state.set_jump_offset(-1);
    close_doc_edit(&state);
    sync_operation(ui, c);
    focus_operation(&state);
    refresh_scoped(ui);
}

fn focus_operation(state: &ContractState) {
    let operation = state.get_operation_pointer();
    state.set_pointer(if !operation.is_empty() {
        operation
    } else if state.get_operation_missing() {
        "/paths".into()
    } else {
        "/info".into()
    });
}

fn sync_operation(ui: &Main, c: &Ctx) -> bool {
    let state = ui.global::<ContractState>();
    let draft_only = state.get_draft_only_operation();
    let (operation, method, route, missing) = {
        let app = c.app.borrow();
        let applied = crate::openapi_session::pointer(&app.ws);
        let project = app.ws.sel.and_then(|sel| app.ws.projects.get(sel.project));
        let mut context = (String::new(), String::new(), String::new(), false);
        if let Some(project) = project.filter(|_| applied.is_some() || !draft_only.is_empty()) {
            let parsed = project.openapi_draft.as_deref().map(contract::parse);
            let document = match &parsed {
                Some(Ok((document, _))) => Some(document),
                Some(Err(_)) => None,
                None => project.openapi.as_ref(),
            };
            let after = document.map_or_else(Vec::new, openapi::operations);
            let before = project.openapi.as_ref().map_or_else(Vec::new, openapi::operations);
            let operation = if draft_only.is_empty() {
                applied.and_then(|pointer| {
                    contract::OperationMatches::new(&before, &after).resolve(&project.openapi_moves, pointer)
                })
            } else {
                after.iter().find(|operation| operation.pointer == draft_only.as_str())
            };
            context = operation.map_or_else(
                || {
                    let parts = breadcrumb_items(&draft_only);
                    let (method, route) = match parts.as_slice() {
                        [_, (route, _), (method, _)] => (method.to_ascii_uppercase(), route.clone()),
                        _ => (String::new(), String::new()),
                    };
                    (String::new(), method, route, true)
                },
                |operation| {
                    (
                        operation.pointer.clone(),
                        operation.method.to_ascii_uppercase(),
                        operation.path.to_owned(),
                        false,
                    )
                },
            );
        }
        context
    };
    let changed = state.get_operation_pointer() != operation.as_str();
    state.set_operation_missing(missing);
    state.set_operation_method(method.into());
    state.set_operation_route(route.into());
    state.set_operation_pointer(operation.into());
    changed
}

/// Shows the selected project's contract (or nothing for a project without one).
pub fn load(ui: &Main, c: &Ctx) {
    let state = ui.global::<ContractState>();
    let Some((id, draft, text)) = with_project(c, |p| (p.id.clone(), p.openapi_draft.is_some(), contract::text(p)))
    else {
        CHECK.fetch_add(1, Ordering::SeqCst);
        FINDINGS.with(|findings| findings.replace(None));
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
        ui.global::<crate::CodeEditing>().invoke_reset(3);
        check(ui, text, Duration::ZERO);
    }
    if state.get_view() == 1 {
        show_node(ui, c);
    } else if state.get_view() == 0 && !state.get_operation_pointer().is_empty() {
        // Docs edits through the same rows as Design did, so they must describe this operation.
        focus_operation(&state);
        show_node(ui, c);
    } else if state.get_view() == 2 {
        load_source(ui, c);
    }
}

/// The Docs page: the draft, each block marked against the applied contract. Held back while a block is open, or
/// the row being typed in would be rebuilt and lose its caret; Done publishes it.
fn publish_docs(ui: &Main, c: &Ctx) {
    let state = ui.global::<ContractState>();
    if state.get_view() != 0 || !state.get_editing().is_empty() {
        return;
    }
    let draft_only = state.get_draft_only_operation();
    let pointer = if draft_only.is_empty() {
        state.get_operation_pointer()
    } else {
        draft_only
    };
    with_project(c, |project| {
        let draft = project
            .openapi_draft
            .as_deref()
            .and_then(|text| contract::parse(text).ok())
            .map(|(document, _)| document);
        crate::openapi_docs_view::publish(
            ui,
            project.openapi.as_ref(),
            draft.as_ref(),
            Some(pointer.as_str()).filter(|pointer| !pointer.is_empty()),
        );
    });
}

fn path_item(pointer: &str) -> Option<&str> {
    pointer.rsplit_once('/').map(|(path, _)| path)
}

fn load_source(ui: &Main, c: &Ctx) {
    let state = ui.global::<ContractState>();
    let full = state.get_text();
    let owner = state.get_check_owner();
    let draft_only = state.get_draft_only_operation();
    let (anchor, at_root) = {
        let app = c.app.borrow();
        let selected = if draft_only.is_empty() {
            crate::openapi_session::pointer(&app.ws)
        } else {
            Some(draft_only.as_str())
        };
        (
            selected.and_then(path_item).map(str::to_owned),
            app.ws
                .sel
                .is_some_and(|sel| sel.kind() == fastapiclient_core::workspace::Kind::Project),
        )
    };
    if anchor.is_none() && !at_root {
        open_root_source(ui, c);
        return;
    }
    let operation = state.get_operation_pointer();
    let path = path_item(&operation);
    let retained = SOURCE_PATH.with(|cell| {
        cell.borrow().as_ref().is_some_and(|active| {
            active.owner == owner
                && Some(active.anchor.as_str()) == anchor.as_deref()
                && active.saved == full
                && path.is_none_or(|path| path == active.path)
        })
    });
    if retained {
        state.set_source_mode(1);
        return;
    }
    let requested = anchor.is_some();
    let scoped = anchor.zip(path).and_then(|(anchor, path)| {
        let keys: Vec<_> = breadcrumb_items(path).into_iter().map(|(key, _)| key).collect();
        let yaml_key = source_path_offset(&full, &keys, true);
        let (source, fragment) = PathSource::new(&full, path, &keys, yaml_key)?;
        Some((
            SourcePath {
                owner,
                anchor,
                path: path.into(),
                saved: full.clone(),
                source,
            },
            fragment,
        ))
    });
    let (active, mode, text) = match scoped {
        Some((active, text)) => (Some(active), 1, text.into()),
        None if requested => (None, 2, "".into()),
        None => (None, 0, full),
    };
    let route = active
        .as_ref()
        .and_then(|active| breadcrumb_items(&active.path).pop().map(|(route, _)| route));
    state.set_source_route(route.unwrap_or_default().into());
    let had_path = SOURCE_PATH.with(|cell| cell.replace(active).is_some());
    if had_path || mode != state.get_source_mode() || state.get_source_text() != text {
        state.set_jump_offset(-1);
        ui.global::<crate::CodeEditing>().invoke_reset(3);
    }
    state.set_source_rejected(false);
    state.set_source_mode(mode);
    state.set_source_text(text);
}

fn open_root_source(ui: &Main, c: &Ctx) {
    let Some(project) = c.app.borrow().ws.sel.map(|sel| sel.project) else {
        return;
    };
    flush(ui, c);
    if c.app.borrow_mut().ws.select_project(project) {
        let state = ui.global::<ContractState>();
        state.set_view(2);
        focus_selection(ui, c);
        refresh(ui, c, true);
    }
}

/// Parses and validates on a thread, after `delay` without further edits.
fn check(ui: &Main, text: String, delay: Duration) {
    let generation = CHECK.fetch_add(1, Ordering::SeqCst) + 1;
    let state = ui.global::<ContractState>();
    FINDINGS.with(|findings| findings.replace(None));
    state.set_status(3);
    state.set_apply_blocked(true);
    let weak = ui.as_weak();
    DEBOUNCE.with(|timer| {
        timer.start(slint::TimerMode::SingleShot, delay, move || {
            let (weak, text) = (weak.clone(), text.clone());
            std::thread::spawn(move || {
                let mut findings = None;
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
                            let (groups, truncated) = diagnostic_groups(report.findings.clone(), &text);
                            findings = Some((text.into(), report.findings.into()));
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
                    if let Some(ui) = weak.upgrade()
                        && CHECK.load(Ordering::SeqCst) == generation
                    {
                        FINDINGS.with(|cached| cached.replace(findings));
                        ui.global::<ContractState>().invoke_refresh_operation();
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
                        refresh_scoped(&ui);
                    }
                });
            });
        });
    });
}

fn operation_findings(
    findings: &[contract::Finding],
    pointer: &str,
    route: &str,
    method: &str,
) -> Vec<contract::Finding> {
    let Some((path_pointer, _)) = pointer.rsplit_once('/') else {
        return vec![];
    };
    let parameters = format!("{path_pointer}/parameters");
    // Custom rules use JSON Pointers, while roas places routes in bracketed path segments.
    let route_prefix = format!("#.paths[{route}]");
    let method_prefix = format!(".{}", method.to_ascii_lowercase());
    findings
        .iter()
        .filter(|finding| {
            let path = &finding.path;
            if let Some(path) = path.strip_prefix('#').filter(|path| path.starts_with('/')) {
                return within_pointer(path, pointer) || within_pointer(path, &parameters);
            }
            path.strip_prefix(&route_prefix).is_some_and(|tail| {
                [method_prefix.as_str(), ".parameters"].into_iter().any(|prefix| {
                    tail.strip_prefix(prefix)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
                })
            })
        })
        .cloned()
        .collect()
}

fn refresh_scoped(ui: &Main) {
    let state = ui.global::<ContractState>();
    let pointer = state.get_operation_pointer();
    state.set_operation_scope_available(!pointer.is_empty());
    let cached = FINDINGS.with(|findings| findings.borrow().clone());
    if pointer.is_empty() {
        state.set_operation_checking(false);
        return;
    }
    state.set_operation_checking(true);
    let Some((text, findings)) = cached else { return };
    let generation = CHECK.load(Ordering::SeqCst);
    let weak = ui.as_weak();
    let (pointer, route, method) = (
        pointer.to_string(),
        state.get_operation_route().to_string(),
        state.get_operation_method().to_string(),
    );
    std::thread::spawn(move || {
        let findings = operation_findings(&findings, &pointer, &route, &method);
        let errors = findings
            .iter()
            .filter(|finding| finding.severity == contract::Severity::Error)
            .count();
        let warnings = findings
            .iter()
            .filter(|finding| finding.severity == contract::Severity::Warning)
            .count();
        let infos = findings.len() - errors - warnings;
        let (groups, truncated) = diagnostic_groups(findings, &text);
        let _ = slint::invoke_from_event_loop(move || {
            if CHECK.load(Ordering::SeqCst) == generation
                && let Some(ui) = weak.upgrade()
            {
                let state = ui.global::<ContractState>();
                if state.get_operation_pointer() == pointer.as_str() {
                    state.set_operation_errors(errors as i32);
                    state.set_operation_warnings(warnings as i32);
                    state.set_operation_infos(infos as i32);
                    state.set_operation_groups(diagnostic_model(groups));
                    state.set_operation_truncated(truncated);
                    state.set_operation_checking(false);
                }
            }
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
    if let Some((route, tail)) = path.strip_prefix("#.paths[").and_then(|path| path.split_once(']')) {
        let keys = ["paths".to_owned(), route.to_owned()]
            .into_iter()
            .chain(
                tail.split(['.', '[', ']'])
                    .filter(|key| !key.is_empty())
                    .map(str::to_owned),
            )
            .collect::<Vec<_>>();
        return contextual_source_offset(text, &keys);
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
    (2..=path.len())
        .rev()
        .find_map(|len| source_path_offset(text, &path[..len], false))
}

fn source_path_offset(text: &str, path: &[String], exact: bool) -> Option<usize> {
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
        if matches && (!exact || index == 0) {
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
    let method = text.rfind("post:").unwrap();
    assert_eq!(offset, method);
    assert_eq!(source_offset(text, "#.paths[/target].post.tags[0]"), Some(method));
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

#[cfg(test)]
#[test]
fn operation_scope_includes_path_parameters_and_filters_before_the_display_limit() {
    let pointer = "/paths/~1pets~1{petId}/get";
    let route = "/pets/{petId}";
    let paths = [
        "#/paths/~1pets~1{petId}/get/responses",
        "#/paths/~1pets~1{petId}/parameters/0",
        "#.paths[/pets/{petId}].get.responses[200]",
        "#.paths[/pets/{petId}].parameters[0]",
        "#/paths/~1pets~1{petId}/post",
        "#.paths[/pets/{petId}].getSomething",
        "#/paths/~1pets~1{petId}~1detail/get",
        "#/components/schemas/Pet",
        "",
    ];
    let findings = paths
        .into_iter()
        .chain(std::iter::repeat_n("#/info", 230))
        .map(|path| contract::Finding {
            path: path.into(),
            rule_id: "test".into(),
            message: "Finding".into(),
            severity: contract::Severity::Error,
        })
        .collect::<Vec<_>>();
    let scoped = operation_findings(&findings, pointer, route, "GET");
    assert_eq!(
        scoped.iter().map(|finding| finding.path.as_str()).collect::<Vec<_>>(),
        paths[..4]
    );
    assert_eq!(diagnostic_groups(scoped, "").0.len(), 4);
    assert!(diagnostic_groups(findings, "").1);
}

#[cfg(test)]
#[test]
fn source_operation_jump_uses_the_full_route_in_json_and_yaml() {
    let keys = ["paths", "/café/~{id}", "get"].map(str::to_owned);
    let json = r#"{"info":{"title":"Café"},"paths":{"/other":{"get":{}},"/caf\u00e9/~{id}":{"post":{},"get":{}}}}"#;
    assert_eq!(
        crate::source_scope::json_member(json, &keys).map(|(key, _)| key),
        json.rfind("\"get\"")
    );
    let yaml = "x-other:\n  paths:\n    '/café/~{id}':\n      get: {}\npaths:\n  '/café/~{id}':\n    get: {}\n";
    assert_eq!(source_path_offset(yaml, &keys, true), yaml.rfind("get:"));
    assert_eq!(
        source_path_offset(yaml, &["paths", "/absent", "get"].map(str::to_owned), true),
        None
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
    state.set_diagnostic_groups(diagnostic_model(groups));
    state.set_status(status);
}

/// A readable headline and the field inside it for a validator path: either a JSON Pointer
/// (`#/paths/~1pets/get/operationId`) or roas' bracketed form (`#.paths[/pets].get.tags[0]`).
/// Anything else (components, info) keeps its dotted path as the headline.
fn friendly_path(path: &str) -> (String, String) {
    let rest = path.strip_prefix('#').unwrap_or(path);
    let segments: Vec<String> = if let Some(pointer) = rest.strip_prefix('/') {
        pointer
            .split('/')
            .map(|s| s.replace("~1", "/").replace("~0", "~"))
            .collect()
    } else if let Some(bracketed) = rest.strip_prefix(".paths[").and_then(|r| r.split_once(']')) {
        let tail = bracketed.1.split(['.', '[', ']']).filter(|s| !s.is_empty());
        ["paths".to_owned(), bracketed.0.to_owned()]
            .into_iter()
            .chain(tail.map(str::to_owned))
            .collect()
    } else {
        return (String::new(), String::new());
    };
    const METHODS: [&str; 8] = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];
    let join = |from: usize| {
        let mut parts: Vec<&str> = Vec::new();
        // List positions ("0") add nothing to a headline; roas also repeats the key, so `tags[0].tags[0]` is `tags`.
        for segment in segments
            .iter()
            .skip(from)
            .filter(|s| !s.bytes().all(|b| b.is_ascii_digit()))
        {
            if parts.last() != Some(&segment.as_str()) {
                parts.push(segment);
            }
        }
        parts.join(" › ")
    };
    match segments.as_slice() {
        [paths, route, method, ..] if paths == "paths" && METHODS.contains(&method.as_str()) => {
            (format!("{} {route}", method.to_ascii_uppercase()), join(3))
        }
        [paths, route, ..] if paths == "paths" => (route.clone(), join(2)),
        _ => (join(0), String::new()),
    }
}

fn diagnostic_model(groups: Vec<PlainGroup>) -> ModelRc<DiagnosticGroup> {
    let mut warning_section_started = false;
    ModelRc::new(VecModel::from(
        groups
            .into_iter()
            .map(|(path, severity, items)| {
                let warning_start = severity == 1 && !warning_section_started;
                warning_section_started |= severity == 1;
                let (title, detail) = friendly_path(&path);
                let tag_path = detail.split(" › ").next() == Some("tags");
                DiagnosticGroup {
                    title: title.into(),
                    detail: detail.into(),
                    path: path.into(),
                    severity,
                    count: items.len() as i32,
                    warning_start,
                    items: ModelRc::new(VecModel::from(
                        items
                            .into_iter()
                            .map(|(rule_id, message, offset)| Diagnostic {
                                api_tags: tag_path && message.ends_with("not found in spec"),
                                rule_id: rule_id.into(),
                                message: message.replace('`', "").into(),
                                offset,
                            })
                            .collect::<Vec<_>>(),
                    )),
                }
            })
            .collect::<Vec<_>>(),
    ))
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
        summary: "".into(),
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
            .map(|(key, value)| {
                let mut row = field(contract::escape(key), value, renamable);
                let summary_keys: &[_] = match pointer.as_str() {
                    "/components/schemas" => &["title", "description", "type", "$ref"],
                    "/components/securitySchemes" => &["description", "scheme", "type", "$ref"],
                    _ => &[],
                };
                row.summary = summary_keys
                    .iter()
                    .find_map(|key| value.get(key)?.as_str().filter(|text| !text.trim().is_empty()))
                    .unwrap_or("")
                    .into();
                row
            })
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(i, value)| {
                let mut row = field(i.to_string(), value, false);
                let name = match pointer.rsplit('/').next() {
                    Some("servers") => value.get("url"),
                    Some("tags") => value.get("name"),
                    _ => None,
                };
                if let Some(name) = name.and_then(Value::as_str).filter(|name| !name.is_empty()) {
                    row.label = name.into();
                    row.summary = value.get("description").and_then(Value::as_str).unwrap_or("").into();
                }
                row
            })
            .collect(),
        _ => vec![],
    };
    state.set_rows(ModelRc::new(VecModel::from(rows)));
    show_endpoint_node(&state, document.as_ref(), &pointer, endpoint);
    publish_docs(ui, c);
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
    match (end_kind, document, endpoint) {
        (1, Some(document), Some(endpoint)) => publish_page(state, document, endpoint),
        _ => close_fragment(state),
    }
}

fn close_fragment(state: &ContractState) {
    state.set_open_owner("".into());
    state.set_open_key("".into());
    state.set_open_text("".into());
}

/// Rows are updated in place when only their values changed: a replaced model rebuilds every row, and the field being
/// typed in would lose its focus and caret.
fn sync<T: Clone + PartialEq + 'static>(current: ModelRc<T>, rows: Vec<T>) -> Option<ModelRc<T>> {
    if let Some(model) = current.as_any().downcast_ref::<VecModel<T>>()
        && model.row_count() == rows.len()
    {
        for (i, row) in rows.into_iter().enumerate() {
            if model.row_data(i).as_ref() != Some(&row) {
                model.set_row_data(i, row);
            }
        }
        return None;
    }
    Some(ModelRc::new(VecModel::from(rows)))
}

fn media_rows(media: Vec<operation_page::Media>) -> Vec<MediaRow> {
    media
        .into_iter()
        .map(|m| MediaRow {
            pointer: m.pointer.into(),
            name: m.name.into(),
            owner: m.owner.into(),
        })
        .collect()
}

fn publish_page(state: &ContractState, document: &Value, operation: &openapi::Operation<'_>) {
    let page = operation_page::page(document, operation);
    publish_details(state, document, &operation.pointer, &page);
    if !within_pointer(&state.get_open_key(), &operation.pointer) {
        close_fragment(state);
    }
    state.set_op_summary(page.summary.into());
    state.set_op_id(page.operation_id.into());
    state.set_op_tags(page.tags.into());
    state.set_op_description(page.description.into());
    state.set_op_deprecated(page.deprecated);
    let params = page
        .params
        .into_iter()
        .map(|p| ParamRow {
            pointer: p.pointer.into(),
            name: p.name.into(),
            location: p.location,
            r#type: p.ty,
            required: p.required,
            shared: p.shared,
            reference: p.reference.into(),
            reference_pointer: p.reference_pointer.into(),
        })
        .collect();
    if let Some(model) = sync(state.get_op_params(), params) {
        state.set_op_params(model);
    }
    state.set_body_present(page.body.is_some());
    let body = page.body.unwrap_or(operation_page::Body {
        pointer: format!("{}/requestBody", operation.pointer),
        required: false,
        reference: String::new(),
        reference_pointer: String::new(),
        media: vec![],
    });
    state.set_body_required(body.required);
    state.set_body_pointer(body.pointer.into());
    state.set_body_reference(body.reference.into());
    state.set_body_reference_pointer(body.reference_pointer.into());
    if let Some(model) = sync(state.get_body_media(), media_rows(body.media)) {
        state.set_body_media(model);
    }
    let mut shared_responses: Vec<_> = operation_page::shared_responses(document).collect();
    shared_responses.sort_unstable_by_key(|(name, _)| *name);
    let shared_names: ModelRc<SharedString> = ModelRc::new(VecModel::from(
        shared_responses
            .iter()
            .map(|(name, _)| SharedString::from(*name))
            .collect::<Vec<_>>(),
    ));
    // Compare the contents of the nested models to keep the open row and its focus in place.
    let responses = page
        .responses
        .into_iter()
        .map(|r| {
            let (reference_options, reference_index) = if r.reference.is_empty() || shared_responses.is_empty() {
                (ModelRc::default(), -1)
            } else if let Some(index) = shared_responses
                .iter()
                .position(|(_, reference)| *reference == r.reference)
            {
                (shared_names.clone(), index as i32)
            } else {
                // Keep an existing reference outside the catalog selected until the user chooses a replacement.
                let names = std::iter::once(r.reference.as_str().into())
                    .chain(shared_responses.iter().map(|(name, reference)| {
                        // A relative reference can have the same spelling as a component name.
                        if *name == r.reference {
                            reference.as_str().into()
                        } else {
                            (*name).into()
                        }
                    }))
                    .collect::<Vec<_>>();
                (ModelRc::new(VecModel::from(names)), 0)
            };
            ResponseRow {
                pointer: r.pointer.into(),
                status: r.status.into(),
                description: r.description.into(),
                reference: r.reference.into(),
                reference_pointer: r.reference_pointer.into(),
                reference_options,
                reference_index,
                media: ModelRc::new(VecModel::from(media_rows(r.media))),
            }
        })
        .collect::<Vec<_>>();
    let current = state.get_op_responses();
    if let Some(model) = current.as_any().downcast_ref::<VecModel<ResponseRow>>()
        && model.row_count() == responses.len()
    {
        for (i, row) in responses.into_iter().enumerate() {
            let same = model.row_data(i).is_some_and(|old| {
                old.pointer == row.pointer
                    && old.status == row.status
                    && old.description == row.description
                    && old.reference == row.reference
                    && old.reference_pointer == row.reference_pointer
                    && old.reference_index == row.reference_index
                    && old.reference_options.iter().eq(row.reference_options.iter())
                    && old.media.iter().eq(row.media.iter())
            });
            if !same {
                model.set_row_data(i, row);
            }
        }
    } else {
        state.set_op_responses(ModelRc::new(VecModel::from(responses)));
    }
}

fn publish_details(state: &ContractState, document: &Value, operation: &str, page: &operation_page::Page) {
    use operation_page::{CALLBACKS, DESCRIPTION, EXAMPLES, EXTENSIONS, HEADERS, LINKS};
    let mut details = BTreeMap::new();
    let mut add = |owner: &str, kinds: &[i32]| {
        let Some(node) = document
            .pointer(owner)
            .filter(|node| node.is_object() && node.get("$ref").is_none())
        else {
            return;
        };
        for &kind in kinds {
            let names = operation_page::entries(node, kind)
                .into_iter()
                .flat_map(|entries| entries.keys())
                .filter(|name| kind != EXTENSIONS || name.starts_with("x-"))
                .map(|name| name.as_str().into())
                .collect();
            details.insert((owner.to_owned(), kind), names);
        }
    };
    add(operation, &[CALLBACKS, EXTENSIONS]);
    for p in &page.params {
        add(&p.pointer, &[DESCRIPTION, EXAMPLES]);
    }
    if let Some(body) = &page.body {
        add(&body.pointer, &[DESCRIPTION]);
        if body.reference.is_empty() {
            for media in &body.media {
                add(&media.pointer, &[EXAMPLES]);
            }
        }
    }
    for response in &page.responses {
        add(&response.pointer, &[HEADERS, LINKS]);
        if response.reference.is_empty() {
            for media in &response.media {
                add(&media.pointer, &[EXAMPLES]);
            }
        }
    }
    let updated = DOC_DETAILS.with(|stored| {
        if *stored.borrow() == details {
            return false;
        }
        stored.replace(details);
        true
    });
    if updated {
        state.set_detail_revision(state.get_detail_revision().wrapping_add(1));
    }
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
                ui.global::<crate::CodeEditing>().invoke_reset(3);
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
fn source_changed(ui: &Main, c: &Ctx, editor_text: String) {
    if ui.get_testing_draft() {
        ui.invoke_leave_draft();
    }
    let state = ui.global::<ContractState>();
    if state.get_source_mode() == 2 {
        return;
    }
    state.set_source_text(editor_text.as_str().into());
    let text = if state.get_source_mode() == 1 {
        let merged = SOURCE_PATH.with(|cell| {
            let mut active = cell.borrow_mut();
            let active = active.as_mut()?;
            let merged = active.source.edit(&editor_text)?;
            active.saved = merged.as_str().into();
            Some(merged)
        });
        state.set_source_rejected(merged.is_none());
        let Some(merged) = merged else { return };
        merged
    } else {
        editor_text
    };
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
    state.set_text(text.as_str().into());
    state.set_draft(true);
    state.set_edit_error(0);
    check(ui, text, Duration::from_millis(300));
}

fn go(ui: &Main, c: &Ctx, pointer: &str) {
    let state = ui.global::<ContractState>();
    if let Some(path) = pointer.strip_prefix("/paths/") {
        let mut parts = path.split('/');
        if let (Some(route), Some(method)) = (parts.next(), parts.next())
            && METHODS.contains(&method)
        {
            let operation = format!("/paths/{route}/{method}");
            if operation != state.get_operation_pointer().as_str()
                && contract::parse(&state.get_text())
                    .is_ok_and(|(doc, _)| doc.pointer(&operation).is_some_and(Value::is_object))
            {
                select_draft_operation(ui, c, &operation);
            }
        }
    }
    state.set_pointer(pointer.into());
    state.set_edit_error(0);
    // The operation itself is read and edited in Docs; anything else it points to (a shared definition, a section of
    // the document) and every field of the raw tree is Design's.
    let operation = state.get_operation_pointer();
    let in_docs = !operation.is_empty() && !state.get_all_fields() && within_pointer(pointer, &operation);
    close_doc_edit(&state);
    state.set_view(if in_docs { 0 } else { 1 });
    show_node(ui, c);
}

fn select_draft_operation(ui: &Main, c: &Ctx, pointer: &str) {
    let state = ui.global::<ContractState>();
    let applied = with_project(c, |project| {
        let before = openapi::operations(project.openapi.as_ref()?);
        let (doc, _) = contract::parse(&contract::text(project)).ok()?;
        let after = openapi::operations(&doc);
        let operations = contract::OperationMatches::new(&before, &after);
        let mut matches = before.iter().enumerate().filter(|(_, candidate)| {
            operations
                .resolve(&project.openapi_moves, &candidate.pointer)
                .is_some_and(|operation| operation.pointer == pointer)
        });
        let (index, candidate) = matches.next()?;
        matches.next().is_none().then(|| (index, candidate.pointer.clone()))
    })
    .flatten();
    let current = {
        let app = c.app.borrow();
        crate::openapi_session::pointer(&app.ws).map(str::to_owned)
    };
    state.set_all_problems(false);
    if let Some((index, applied)) = applied {
        state.set_draft_only_operation("".into());
        if current.as_deref() != Some(applied.as_str()) {
            flush(ui, c);
            let mut app = c.app.borrow_mut();
            if let Some(sel) = app.ws.sel {
                app.ws.select_operation(sel.project, index);
            }
            drop(app);
            refresh(ui, c, true);
        }
    } else {
        state.set_draft_only_operation(pointer.into());
    }
    sync_operation(ui, c);
    state.set_pointer(pointer.into());
    refresh_scoped(ui);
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

/// One field of a parameter, body or response at `pointer`.
fn edit_field(project: &mut Project, pointer: &str, key: &str, value: &str) -> Result<(), EditError> {
    match key {
        "type" => {
            let (doc, _) = contract::parse(&contract::text(project)).map_err(|_| EditError::Unparsed)?;
            let schema = format!("{pointer}/schema");
            if doc.pointer(&schema).is_none() {
                contract::set_field(project, pointer, "schema", json!({"type": value}))
            } else {
                contract::set_field(project, &schema, "type", json!(value))
            }
        }
        "required" => contract::set_field(project, pointer, "required", json!(value == "true")),
        "in" if value == "path" => {
            // A path parameter is always required. Keep both edits together if either fails.
            let mut next = project.clone();
            contract::set_field(&mut next, pointer, "in", json!("path"))?;
            contract::set_field(&mut next, pointer, "required", json!(true))?;
            *project = next;
            Ok(())
        }
        _ => contract::set_field(project, pointer, key, json!(value)),
    }
}

/// A field of the operation itself. The optional ones vanish when emptied instead of leaving `summary: ""` behind.
fn operation_field(project: &mut Project, pointer: &str, key: &str, value: &str) -> Result<(), EditError> {
    let (doc, _) = contract::parse(&contract::text(project)).map_err(|_| EditError::Unparsed)?;
    let present = doc.pointer(&format!("{pointer}/{key}")).is_some();
    let new = match key {
        "summary" | "operationId" | "description" => (!value.is_empty()).then(|| json!(value)),
        "tags" => {
            let tags: Vec<&str> = value.split(',').map(str::trim).filter(|tag| !tag.is_empty()).collect();
            (!tags.is_empty()).then(|| json!(tags))
        }
        "deprecated" => (value == "true").then_some(Value::Bool(true)),
        _ => return edit_field(project, pointer, key, value),
    };
    match new {
        Some(new) => contract::set_field(project, pointer, key, new),
        None if present => contract::edit(project, &format!("{pointer}/{key}"), Edit::Remove),
        None => Ok(()),
    }
}

/// Adds `value` to the list or object at `parent/key`, creating it first when the contract does not have it yet.
fn add_to(
    project: &mut Project,
    parent: &str,
    key: &str,
    name: &str,
    value: Value,
    as_list: bool,
) -> Result<(), EditError> {
    let (doc, _) = contract::parse(&contract::text(project)).map_err(|_| EditError::Unparsed)?;
    let node = format!("{parent}/{}", contract::escape(key));
    if doc.pointer(&node).is_some() {
        contract::edit(project, &node, Edit::Add(name.to_owned(), value))
    } else if as_list {
        contract::set_field(project, parent, key, json!([value]))
    } else {
        contract::set_field(project, parent, key, json!({name: value}))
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
    let state = ui.global::<ContractState>();
    if state.get_view() == 2 && state.get_source_rejected() {
        return;
    }
    // Block pointers may move with Apply, and an open editor would hold a stale one.
    close_doc_edit(&state);
    flush(ui, c);
    sync_operation(ui, c);
    let outcome = {
        let mut app = c.app.borrow_mut();
        let Some(sel) = app.ws.sel else { return };
        let selected = app.ws.operation().map(str::to_owned);
        let Some(project) = app.ws.projects.get_mut(sel.project) else {
            return;
        };
        let before = project.openapi.clone();
        let state = ui.global::<ContractState>();
        let moved = state.get_operation_pointer();
        let draft_only = state.get_draft_only_operation();
        let applied = contract::apply(project, unbind);
        let changed = project.openapi != before;
        let (id, document) = (project.id.clone(), project.openapi.clone());
        applied.map(|()| {
            // The open operation may have moved or gone.
            let gone = selected.as_deref().is_some_and(|o| {
                document
                    .as_ref()
                    .is_none_or(|d| !openapi::operations(d).iter().any(|x| x.pointer == o))
            });
            if gone || !draft_only.is_empty() {
                let moved = document.as_ref().and_then(|doc| {
                    openapi::operations(doc)
                        .iter()
                        .position(|operation| operation.pointer == moved.as_str())
                });
                if let Some(index) = moved {
                    app.ws.select_operation(sel.project, index);
                } else if gone {
                    app.ws.select_project(sel.project);
                }
            }
            state.set_draft_only_operation("".into());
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
            sync_operation(ui, c);
            refresh_scoped(ui);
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
        let state = ui.global::<ContractState>();
        if view != state.get_view() {
            close_doc_edit(&state);
        }
        if state.get_view() == 2 && view != 2 {
            state.set_jump_offset(-1);
        }
        if sync_operation(&ui, c) {
            refresh_scoped(&ui);
            if view == 1 {
                focus_operation(&state);
            }
        }
        state.set_view(view);
        load(&ui, c);
    });
    on!(on_source_root, |ui, c| { open_root_source(&ui, c) });
    on!(on_edit_operation, |ui, c| {
        sync_operation(&ui, c);
        let state = ui.global::<ContractState>();
        focus_operation(&state);
        state.invoke_open(1);
    });
    on!(on_refresh_operation, |ui, c| {
        let state = ui.global::<ContractState>();
        let previous = state.get_operation_pointer();
        if sync_operation(&ui, c) && (previous.is_empty() || within_pointer(&state.get_pointer(), &previous)) {
            focus_operation(&state);
        }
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
            let state = ui.global::<ContractState>();
            if state.get_operation_pointer().is_empty() {
                state.set_view(0);
                state.set_all_fields(false);
            }
            close_doc_edit(&state);
            select_draft_operation(&ui, c, &endpoint);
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
            select_draft_operation(&ui, c, &pointer);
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
            if !state.get_draft_only_operation().is_empty() {
                state.set_draft_only_operation(to.as_str().into());
            }
            // Blocks are named by the operation's pointer, which just moved: the open one moves with it.
            let editing = state.get_editing();
            if let Some(block) = editing.strip_prefix(current.as_str()) {
                state.set_editing(format!("{to}{block}").into());
            }
            sync_operation(&ui, c);
            state.set_pointer(to.into());
            refresh_scoped(&ui);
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
        if change(&ui, c, |project| edit_field(project, &pointer, &key, &value)) {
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
            if within_pointer(&state.get_operation_pointer(), &pointer) {
                state.set_draft_only_operation("".into());
                sync_operation(&ui, c);
                refresh_scoped(&ui);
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
        if path == "#/tags" && offset < 0 {
            go(&ui, c, "/tags");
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
            select_draft_operation(&ui, c, &operation);
            go(&ui, c, &target);
        } else if offset >= 0 {
            state.invoke_jump_source(offset);
        }
    });
    on!(on_edited, |ui, c, text| {
        source_changed(&ui, c, text.to_string());
    });
    on!(on_jump_source, |ui, c, offset| {
        let state = ui.global::<ContractState>();
        state.set_view(2);
        load(&ui, c);
        let offset = if state.get_source_mode() == 0 {
            offset
        } else {
            let local = SOURCE_PATH.with(|cell| {
                let active = cell.borrow();
                let active = active.as_ref().filter(|_| !state.get_source_rejected())?;
                active.source.offset(&state.get_text(), usize::try_from(offset).ok()?)
            });
            if let Some(local) = local {
                local as i32
            } else {
                open_root_source(&ui, c);
                offset
            }
        };
        state.set_jump_offset(-1);
        state.set_jump_offset(offset);
    });
    on!(on_apply, |ui, c, unbind| { apply(&ui, c, unbind) });
    on!(on_discard, |ui, c| {
        close_doc_edit(&ui.global::<ContractState>());
        change(&ui, c, |p| {
            contract::discard(p);
            Ok(())
        });
        let state = ui.global::<ContractState>();
        state.set_draft_only_operation("".into());
        state.set_source_rejected(false);
        SOURCE_PATH.with(|cell| cell.replace(None));
        state.set_jump_offset(-1);
        sync_operation(&ui, c);
        refresh_scoped(&ui);
        focus_operation(&state);
        if state.get_view() == 2 {
            load_source(&ui, c);
        }
        show_node(&ui, c);
    });
    on!(on_go, |ui, c, pointer| {
        go(&ui, c, &pointer);
    });
    // The operation page. Each callback names the node it edits, so none of them depends on where the page is open
    // and none navigates: a change re-reads the page in place.
    on!(on_page_set, |ui, c, pointer, key, value| {
        let operation = ui.global::<ContractState>().get_operation_pointer();
        let result = |project: &mut Project| {
            if pointer == operation {
                operation_field(project, &pointer, &key, &value)
            } else {
                edit_field(project, &pointer, &key, &value)
            }
        };
        if change(&ui, c, result) {
            show_node(&ui, c);
        }
    });
    on!(on_page_add_parameter, |ui, c, location| {
        let operation = ui.global::<ContractState>().get_operation_pointer().to_string();
        let Some(location) = operation_page::LOCATIONS.get(location as usize) else {
            return;
        };
        let value = json!({"name": "", "in": location, "required": *location == "path", "schema": {"type": "string"}});
        if change(&ui, c, |project| {
            add_to(project, &operation, "parameters", "", value, true)
        }) {
            show_node(&ui, c);
        }
    });
    on!(on_page_add_body, |ui, c| {
        let operation = ui.global::<ContractState>().get_operation_pointer().to_string();
        let body = json!({"content": {"application/json": {}}});
        if change(&ui, c, |project| {
            contract::set_field(project, &operation, "requestBody", body)
        }) {
            show_node(&ui, c);
        }
    });
    on!(on_page_add_media, |ui, c, owner, name| {
        let name = name.trim().to_owned();
        if !media_type(&name) {
            ui.global::<ContractState>().set_edit_error(5);
            return;
        }
        if change(&ui, c, |project| {
            add_to(project, &owner, "content", &name, json!({}), false)
        }) {
            show_node(&ui, c);
        }
    });
    on!(on_page_add_response, |ui, c| {
        let operation = ui.global::<ContractState>().get_operation_pointer().to_string();
        let Some(status) = with_project(c, |project| {
            let (doc, _) = contract::parse(&contract::text(project)).ok()?;
            operation_page::next_status(doc.pointer(&format!("{operation}/responses")))
        })
        .flatten() else {
            return;
        };
        // A response needs a description to be valid; this is contract text, edited right after.
        let response = json!({"description": if status.starts_with('2') { "OK" } else { "Error" }});
        if change(&ui, c, |project| {
            add_to(project, &operation, "responses", status, response, false)
        }) {
            show_node(&ui, c);
        }
    });
    on!(on_page_set_status, |ui, c, pointer, status| {
        let state = ui.global::<ContractState>();
        let status = status.trim().to_owned();
        let Some((parent, current)) = pointer.rsplit_once('/') else {
            return;
        };
        if status == current {
            return;
        }
        if !operation_page::valid_status(&status) {
            state.set_edit_error(6);
            return;
        }
        let renamed = change(&ui, c, |project| {
            contract::edit(project, &pointer, Edit::Rename(status.clone()))
        });
        // Rows hold pointers, so a rename that moved the open editor's node closes it.
        if renamed && within_pointer(&state.get_open_key(), &format!("{parent}/{current}")) {
            close_fragment(&state);
        }
        if renamed {
            // The block being edited moved with its name.
            if state.get_editing() == pointer {
                state.set_editing(format!("{parent}/{}", contract::escape(&status)).into());
            }
            show_node(&ui, c);
        }
    });
    on!(on_page_set_response_reference, |ui, c, row, name| {
        let state = ui.global::<ContractState>();
        let pointer = state.get_editing();
        let responses = format!("{}/responses/", state.get_operation_pointer());
        if state.get_view() != 0
            || row != state.get_editing_row()
            || !pointer
                .strip_prefix(&responses)
                .is_some_and(|key| !key.is_empty() && !key.contains('/'))
        {
            return;
        }
        let field = format!("{pointer}/$ref");
        let reference = with_project(c, |project| {
            let (document, _) = contract::parse(&contract::text(project)).ok()?;
            let current = document.pointer(&field)?.as_str()?;
            if current.is_empty() || current == name.as_str() {
                return None;
            }
            operation_page::shared_responses(&document)
                .find(|(candidate, reference)| *candidate == name.as_str() || reference == name.as_str())
                .map(|(_, reference)| reference)
                .filter(|reference| reference != current)
        })
        .flatten();
        if let Some(reference) = reference
            && change(&ui, c, |project| {
                contract::edit(project, &field, Edit::Set(json!(reference)))
            })
        {
            show_node(&ui, c);
        }
    });
    on!(on_page_rename_media, |ui, c, pointer, name| {
        let state = ui.global::<ContractState>();
        let name = name.trim().to_owned();
        let Some((_, current)) = pointer.rsplit_once('/') else {
            return;
        };
        if contract::escape(&name) == current {
            return;
        }
        if !media_type(&name) {
            state.set_edit_error(5);
            return;
        }
        if change(&ui, c, |project| contract::edit(project, &pointer, Edit::Rename(name))) {
            // The open editor names its node by pointer, which just changed.
            if within_pointer(&state.get_open_key(), &pointer) {
                close_fragment(&state);
            }
            show_node(&ui, c);
        }
    });
    on!(on_page_remove, |ui, c, pointer| {
        // Removing an item moves the ones after it, so the open editors (named by pointer) close first; the page is
        // published again by show_node once nothing is open.
        let state = ui.global::<ContractState>();
        close_doc_edit(&state);
        if change(&ui, c, |project| contract::edit(project, &pointer, Edit::Remove)) {
            show_node(&ui, c);
        }
    });
    on!(on_page_open, |ui, c, owner, node, key| {
        let state = ui.global::<ContractState>();
        if state.get_open_key() == node {
            close_fragment(&state);
            return;
        }
        let Some((parent, _)) = node.rsplit_once('/') else {
            return;
        };
        let exists = with_project(c, |project| {
            contract::parse(&contract::text(project)).is_ok_and(|(doc, _)| doc.pointer(&node).is_some())
        })
        .unwrap_or(false);
        let empty = if key == "schema" { json!({}) } else { Value::Null };
        if !exists && !change(&ui, c, |project| contract::set_field(project, parent, &key, empty)) {
            return;
        }
        let text = with_project(c, |project| {
            let (doc, _) = contract::parse(&contract::text(project)).ok()?;
            serde_json::to_string_pretty(doc.pointer(&node)?).ok()
        })
        .flatten()
        .unwrap_or_default();
        state.set_open_owner(owner);
        state.set_open_key(node);
        state.set_open_text(text.into());
        state.set_edit_error(0);
        show_node(&ui, c);
    });
    on!(on_page_save, |ui, c, text| {
        let state = ui.global::<ContractState>();
        let node = state.get_open_key().to_string();
        let value = serde_json::from_str(&text).or_else(|_| contract::parse(&text).map(|(value, _)| value));
        match value {
            Ok(value) => {
                if change(&ui, c, |project| contract::edit(project, &node, Edit::Set(value))) {
                    show_node(&ui, c);
                }
            }
            Err(_) => state.set_edit_error(4),
        }
    });
    on!(on_page_close, |ui, _c| {
        close_fragment(&ui.global::<ContractState>())
    });
    state.on_detail_available(|owner, kind, _| DOC_DETAILS.with(|d| d.borrow().contains_key(&(owner.into(), kind))));
    state.on_response_examples_editable(|owner, _| {
        let prefix = format!("{owner}/content/");
        DOC_DETAILS.with(|stored| {
            stored
                .borrow()
                .range((prefix.clone(), operation_page::EXAMPLES)..)
                .take_while(|((pointer, _), _)| pointer.starts_with(&prefix))
                .any(|((_, kind), _)| *kind == operation_page::EXAMPLES)
        })
    });
    state.on_detail_names(|owner, kind, _| {
        let names = DOC_DETAILS.with(|d| d.borrow().get(&(owner.into(), kind)).cloned().unwrap_or_default());
        ModelRc::new(VecModel::from(names))
    });
    on!(on_detail_open, |ui, c, owner, kind, name| {
        let state = ui.global::<ContractState>();
        if state.get_view() != 0 || !state.invoke_detail_available(owner.clone(), kind, state.get_detail_revision()) {
            return;
        }
        let text = with_project(c, |project| {
            let (doc, _) = contract::parse(&contract::text(project)).ok()?;
            let node = doc.pointer(&owner)?;
            if kind == operation_page::DESCRIPTION {
                Some(node.get("description").and_then(Value::as_str).unwrap_or("").into())
            } else if name.is_empty() {
                Some(
                    if kind == operation_page::EXAMPLES {
                        "{\n  \"value\": null\n}"
                    } else {
                        "{}"
                    }
                    .into(),
                )
            } else {
                serde_json::to_string_pretty(operation_page::entries(node, kind)?.get(name.as_str())?).ok()
            }
        })
        .flatten();
        if let Some(text) = text {
            state.set_detail_name(name);
            state.set_detail_kind(kind);
            state.set_detail_text(text.into());
            state.set_detail_error(0);
            state.set_detail_owner(owner);
        }
    });
    on!(on_detail_close, |ui, _c| {
        ui.global::<ContractState>().set_detail_owner("".into());
    });
    on!(on_detail_save, |ui, c, name, text, remove| {
        let state = ui.global::<ContractState>();
        let owner = state.get_detail_owner();
        let kind = state.get_detail_kind();
        if owner.is_empty() || !state.invoke_detail_available(owner.clone(), kind, state.get_detail_revision()) {
            return;
        }
        let old = state.get_detail_name();
        let next = with_project(c, |project| {
            let (doc, _) = contract::parse(&contract::text(project)).map_err(|_| 4)?;
            let node = doc.pointer(&owner).filter(|node| node.get("$ref").is_none()).ok_or(4)?;
            operation_page::edit_detail(node, kind, &old, &name, &text, remove)
                .map(|next| (next != *node).then_some(next))
        })
        .unwrap_or(Err(4));
        match next {
            Ok(Some(next)) => {
                if change(&ui, c, |project| contract::edit(project, &owner, Edit::Set(next))) {
                    state.set_detail_owner("".into());
                    show_node(&ui, c);
                } else {
                    state.set_detail_error(4);
                }
            }
            Ok(None) => state.set_detail_owner("".into()),
            Err(error) => state.set_detail_error(error),
        }
    });
    on!(on_edit_block, |ui, c, pointer| {
        let state = ui.global::<ContractState>();
        if pointer != state.get_editing() && !pointer.is_empty() {
            if close_doc_edit(&state).is_some() {
                publish_docs(&ui, c);
            }
            if begin_doc_edit(c, &state) {
                state.set_editing_row(pointer.clone());
                state.set_editing(pointer);
            }
        }
    });
    on!(on_edit_done, |ui, c| {
        let state = ui.global::<ContractState>();
        close_doc_edit(&state);
        publish_docs(&ui, c);
    });
    on!(on_edit_cancel, |ui, c| {
        let state = ui.global::<ContractState>();
        if let Some(saved) = close_doc_edit(&state) {
            let current = with_project(c, |p| p.id == saved.project_id);
            if current == Some(true) {
                state.set_draft_only_operation(saved.draft_only);
                change(&ui, c, |project| {
                    project.openapi_draft = saved.draft;
                    project.openapi_moves = saved.moves;
                    Ok(())
                });
            }
        }
        sync_operation(&ui, c);
        focus_operation(&state);
        refresh_scoped(&ui);
        show_node(&ui, c);
    });
    on!(on_add_block, |ui, c, kind, location| {
        let state = ui.global::<ContractState>();
        let operation = state.get_operation_pointer().to_string();
        let found = with_project(c, |project| {
            let (doc, _) = contract::parse(&contract::text(project)).ok()?;
            Some(match kind {
                0 => {
                    let count = doc
                        .pointer(&format!("{operation}/parameters"))
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len);
                    format!("{operation}/parameters/{count}")
                }
                1 => format!(
                    "{operation}/responses/{}",
                    operation_page::next_status(doc.pointer(&format!("{operation}/responses")))?
                ),
                _ => {
                    let pointer = format!("{operation}/requestBody");
                    if doc.pointer(&pointer).is_some() {
                        return None;
                    }
                    pointer
                }
            })
        })
        .flatten();
        let Some(pointer) = found else { return };
        // Added with nothing open so the page shows the new row; only then is it opened.
        close_doc_edit(&state);
        if !begin_doc_edit(c, &state) {
            return;
        }
        match kind {
            0 => state.invoke_page_add_parameter(location),
            1 => state.invoke_page_add_response(),
            _ => state.invoke_page_add_body(),
        }
        if contract::parse(&state.get_text()).is_ok_and(|(doc, _)| doc.pointer(&pointer).is_some()) {
            state.set_editing_row(pointer.as_str().into());
            state.set_editing(pointer.into());
        } else {
            close_doc_edit(&state);
            publish_docs(&ui, c);
        }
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
        let value = if matches!(pointer.as_str(), "/servers" | "/security" | "/tags") {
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
    on!(on_ask_remove, |ui, _c| {
        ui.set_prompt_text("".into());
        ui.set_prompt_kind(15);
        ui.set_prompt_open(true);
    });
    on!(on_ask_rename, |ui, _c, key| {
        RENAMING.with(|r| *r.borrow_mut() = key.to_string());
        ui.set_prompt_text(key.replace("~1", "/").replace("~0", "~").into());
        ui.set_prompt_kind(14);
        ui.set_prompt_open(true);
    });
}

#[cfg(test)]
mod page_edit_tests {
    use super::*;

    const OP: &str = "/paths/~1a/get";

    fn project() -> Project {
        let source = r#"{"openapi":"3.1.0","info":{"title":"D","version":"1"},"paths":{"/a":{"get":{"summary":"A","tags":["x"],"deprecated":true}}}}"#;
        openapi::import(source).unwrap().0
    }

    fn doc(project: &Project) -> Value {
        contract::parse(&contract::text(project)).unwrap().0
    }

    #[test]
    fn emptied_optional_fields_leave_the_operation_instead_of_an_empty_string() {
        let mut p = project();
        for key in ["summary", "tags"] {
            operation_field(&mut p, OP, key, "").unwrap();
        }
        operation_field(&mut p, OP, "deprecated", "false").unwrap();
        // Emptying a field that is already absent is not an error.
        operation_field(&mut p, OP, "operationId", "").unwrap();
        let get = doc(&p).pointer(OP).unwrap().clone();
        assert_eq!(get, json!({}));
    }

    #[test]
    fn tags_are_split_on_commas_and_trimmed() {
        let mut p = project();
        operation_field(&mut p, OP, "tags", " pets, , read ").unwrap();
        operation_field(&mut p, OP, "summary", "Get").unwrap();
        let get = doc(&p).pointer(OP).unwrap().clone();
        assert_eq!(
            (&get["tags"], &get["summary"]),
            (&json!(["pets", "read"]), &json!("Get"))
        );
    }

    #[test]
    fn adding_creates_the_missing_list_or_object_and_then_extends_it() {
        let mut p = project();
        add_to(&mut p, OP, "parameters", "", json!({"name": "a"}), true).unwrap();
        add_to(&mut p, OP, "parameters", "", json!({"name": "b"}), true).unwrap();
        add_to(&mut p, OP, "responses", "200", json!({"description": ""}), false).unwrap();
        add_to(&mut p, OP, "responses", "404", json!({"description": ""}), false).unwrap();
        let get = doc(&p).pointer(OP).unwrap().clone();
        assert_eq!(get["parameters"].as_array().unwrap().len(), 2);
        assert_eq!(get["responses"].as_object().unwrap().len(), 2);
        // A second 200 is refused, not merged.
        let again = add_to(&mut p, OP, "responses", "200", json!({}), false);
        assert_eq!(again, Err(EditError::Exists));
    }

    #[test]
    fn a_path_parameter_is_always_required() {
        let mut p = project();
        add_to(
            &mut p,
            OP,
            "parameters",
            "",
            json!({"name": "id", "in": "query", "schema": {"type": "string"}}),
            true,
        )
        .unwrap();
        let parameter = format!("{OP}/parameters/0");
        edit_field(&mut p, &parameter, "in", "path").unwrap();
        edit_field(&mut p, &parameter, "type", "integer").unwrap();
        let node = doc(&p).pointer(&parameter).unwrap().clone();
        assert_eq!(
            (&node["in"], &node["required"], &node["schema"]["type"]),
            (&json!("path"), &json!(true), &json!("integer"))
        );
    }
}
