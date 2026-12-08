//! Feeds the Design and Source views. Draft edits are saved by the autosave timer and never go through `flush`'s
//! changed branch: typing documentation must not cancel Sends or forget responses.
use std::{
    cell::RefCell,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use fastapiclient_core::{
    contract::{self, ApplyError, Edit, EditError},
    model::Project,
    openapi,
};
use serde_json::{Value, json};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{ContractState, Ctx, FieldRow, Main, flush, invalidate_project_responses, refresh, save};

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

/// Shows the selected project's contract (or nothing for a project without one).
pub fn load(ui: &Main, c: &Ctx) {
    let state = ui.global::<ContractState>();
    let Some(draft) = with_project(c, |p| p.openapi_draft.is_some()) else {
        CHECK.fetch_add(1, Ordering::SeqCst);
        state.set_view(0);
        state.set_draft(false);
        state.set_text("".into());
        return;
    };
    state.set_draft(draft);
    state.set_edit_error(0);
    // Every tree click comes through here: serializing and validating a large contract waits for Design or Source.
    if state.get_view() == 0 {
        CHECK.fetch_add(1, Ordering::SeqCst);
        return;
    }
    let Some(text) = with_project(c, contract::text) else {
        return;
    };
    if state.get_text() != text.as_str() {
        state.set_text(text.as_str().into());
        // Undo must not bring in another project's contract.
        ui.global::<crate::CodeEditing>().invoke_undo_clear(3);
    }
    check(ui, text, Duration::ZERO);
    show_node(ui, c);
}

/// Parses and validates on a thread, after `delay` without further edits.
fn check(ui: &Main, text: String, delay: Duration) {
    let generation = CHECK.fetch_add(1, Ordering::SeqCst) + 1;
    let state = ui.global::<ContractState>();
    state.set_status(3);
    let weak = ui.as_weak();
    DEBOUNCE.with(|timer| {
        timer.start(slint::TimerMode::SingleShot, delay, move || {
            let (weak, text) = (weak.clone(), text.clone());
            std::thread::spawn(move || {
                let (status, errors, warnings, lines) = match contract::diagnose(&text) {
                    Err(error) => (1, 0, 0, error),
                    Ok(report) => {
                        let status = if report.errors.is_empty() { 0 } else { 2 };
                        let mut lines = report.errors.clone();
                        lines.extend(report.warnings.iter().cloned());
                        // A huge broken document must not make a huge text widget.
                        lines.truncate(200);
                        (status, report.errors.len(), report.warnings.len(), lines.join("\n"))
                    }
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        publish(&ui, generation, (status, errors, warnings, lines));
                    }
                });
            });
        });
    });
}

fn publish(ui: &Main, generation: u64, (status, errors, warnings, lines): (i32, usize, usize, String)) {
    if CHECK.load(Ordering::SeqCst) != generation {
        return;
    }
    let state = ui.global::<ContractState>();
    state.set_errors(errors as i32);
    state.set_warnings(warnings as i32);
    state.set_diagnostics(lines.into());
    state.set_status(status);
}

#[cfg(test)]
pub fn check_rejects_stale_results(ui: &Main) {
    let old = CHECK.load(Ordering::SeqCst);
    CHECK.fetch_add(1, Ordering::SeqCst);
    let state = ui.global::<ContractState>();
    state.set_status(3);
    publish(ui, old, (0, 0, 0, "old".into()));
    assert_eq!(state.get_status(), 3);
    publish(ui, old + 1, (2, 1, 0, "new".into()));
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

/// A JSON pointer without its escapes. Only the contract's own keys: nothing here needs translating.
fn breadcrumb(pointer: &str) -> String {
    pointer
        .split('/')
        .skip(1)
        .map(|key| key.replace("~1", "/").replace("~0", "~"))
        .collect::<Vec<_>>()
        .join(" › ")
}

#[cfg(test)]
#[test]
fn breadcrumb_unescapes_each_key() {
    assert_eq!(breadcrumb("/paths/~1pets~1{id}/get"), "paths › /pets/{id} › get");
    assert_eq!(breadcrumb("/a~01"), "a~1");
    assert_eq!(breadcrumb(""), "");
}

/// Fills the Design view for the open node.
fn show_node(ui: &Main, c: &Ctx) {
    let state = ui.global::<ContractState>();
    let pointer = state.get_pointer().to_string();
    let Some((document, operation)) = with_project(c, |p| {
        let document = contract::parse(&contract::text(p)).ok().map(|d| d.0);
        (document, c.app.borrow().ws.operation().map(str::to_owned))
    }) else {
        return;
    };
    state.set_breadcrumb(breadcrumb(&pointer).into());
    let node = document.as_ref().and_then(|d| d.pointer(&pointer));
    let operation = operation.filter(|o| document.as_ref().is_some_and(|d| d.pointer(o).is_some()));
    state.set_operation_pointer(operation.unwrap_or_default().into());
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
}

/// Applies a change to the draft and marks the project for the autosave.
fn change(ui: &Main, c: &Ctx, f: impl FnOnce(&mut Project) -> Result<(), EditError>) -> bool {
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
        let before = project.execution_snapshot();
        let applied = contract::apply(project, unbind);
        let changed = project.execution_snapshot() != before;
        let (id, document) = (project.id.clone(), project.openapi.clone());
        applied.map(|()| {
            // The open operation may have moved or gone.
            let gone = app
                .ws
                .operation()
                .is_some_and(|o| document.is_none_or(|d| !openapi::operations(&d).iter().any(|x| x.pointer == o)));
            if gone {
                app.ws.select_project(sel.project);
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
        // The button is only enabled for a valid draft; a stale click just checks again.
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
    on!(on_edited, |ui, c, text| {
        change(&ui, c, |p| {
            contract::set_text(p, &text);
            Ok(())
        });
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
        let state = ui.global::<ContractState>();
        state.set_pointer(pointer);
        state.set_edit_error(0);
        show_node(&ui, c);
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
