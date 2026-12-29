//! Feeds the review dialog of `core::bind`. The review is the change itself run on a copy, so it cannot describe
//! something else than what confirming does.
use std::{cell::RefCell, sync::atomic::Ordering};

use fastapiclient_core::{
    bind::{self, Slot},
    http,
    model::Project,
    openapi,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{Ctx, Main, StepState, Tr, flush, invalidate_project_responses, readiness_lines, refresh, save};

/// What the open dialog is about; positions are re-checked when it is confirmed.
#[derive(Default, Clone)]
struct Target {
    project: String,
    slot: Option<Slot>,
    /// Pointers behind the attach list, or the one being deleted.
    operations: Vec<String>,
}

thread_local! {
    static TARGET: RefCell<Target> = RefCell::default();
}

fn label(operation: &openapi::Operation) -> String {
    format!("{} {}", operation.method.to_ascii_uppercase(), operation.path)
}

fn open(ui: &Main, c: &Ctx, kind: i32) {
    // The review and the change must see what the editor holds.
    flush(ui, c);
    let state = ui.global::<StepState>();
    let (target, options, route) = {
        let app = c.app.borrow();
        let Some(sel) = app.ws.sel else { return };
        let Some(project) = app.ws.projects.get(sel.project) else {
            return;
        };
        let slot = sel.request.map(|request| Slot {
            folder: sel.folder,
            request,
        });
        let mut target = Target {
            project: project.id.clone(),
            slot,
            operations: vec![],
        };
        let mut options: Vec<SharedString> = vec![];
        let mut route = String::new();
        match (kind, slot.and_then(|s| bind::request(project, s))) {
            (1, Some(request)) => {
                for operation in project.openapi.iter().flat_map(openapi::operations) {
                    if request.method.eq_ignore_ascii_case(operation.method) {
                        options.push(label(&operation).into());
                        target.operations.push(operation.pointer);
                    }
                }
            }
            (2, Some(request)) => route = bind::propose_route(&request.url).unwrap_or_else(|| "/".into()),
            (3, None) => target.operations.extend(app.ws.operation().map(str::to_owned)),
            _ => return,
        }
        (target, options, route)
    };
    TARGET.with(|t| *t.borrow_mut() = target);
    state.set_options(ModelRc::new(VecModel::from(options)));
    state.set_index(0);
    state.set_route(route.into());
    state.set_kind(kind);
    review(ui, c);
}

/// Runs the chosen change on `project`.
fn change(ui: &Main, project: &mut Project) -> Result<(), bind::Error> {
    let state = ui.global::<StepState>();
    let target = TARGET.with(|t| t.borrow().clone());
    let index = state.get_index().max(0) as usize;
    match state.get_kind() {
        1 => bind::attach(
            project,
            target.slot.ok_or(bind::Error::Missing)?,
            target.operations.get(index).ok_or(bind::Error::Method)?,
        ),
        2 => bind::promote(project, target.slot.ok_or(bind::Error::Missing)?, &state.get_route()).map(|_| ()),
        3 => bind::delete_operation(
            project,
            target.operations.first().ok_or(bind::Error::Missing)?,
            index == 1,
        ),
        _ => Err(bind::Error::Missing),
    }
}

fn review(ui: &Main, c: &Ctx) {
    let state = ui.global::<StepState>();
    let tr = ui.global::<Tr>();
    let target = TARGET.with(|t| t.borrow().clone());
    let app = c.app.borrow();
    let Some(project) = app.ws.projects.iter().find(|p| p.id == target.project) else {
        return;
    };
    let mut next = project.clone();
    if let Err(error) = change(ui, &mut next) {
        let code = match error {
            bind::Error::Draft => 0,
            bind::Error::Missing => 1,
            bind::Error::Method => 2,
            bind::Error::Route => 3,
            bind::Error::Exists => 4,
            bind::Error::Invalid => 5,
        };
        state.set_review(tr.invoke_step_error(code));
        state.set_can_confirm(false);
        return;
    }
    let mut lines: Vec<String> = vec![];
    if state.get_kind() == 3 {
        let pointer = target.operations.first().cloned().unwrap_or_default();
        if let Some(operation) = project
            .openapi
            .iter()
            .flat_map(openapi::operations)
            .find(|o| o.pointer == pointer)
        {
            lines.push(label(&operation));
        }
        let nested = project.folders.iter().flat_map(|f| &f.requests);
        let cases = project
            .requests
            .iter()
            .chain(nested)
            .filter(|r| r.openapi_operation.as_ref() == Some(&pointer))
            .count();
        lines.push(tr.invoke_step_cases(cases as i32, state.get_index() == 1).into());
    } else if let Some(slot) = target.slot
        && let (Some(old), Some(new)) = (bind::request(project, slot), bind::request(&next, slot))
    {
        let folders: Vec<_> = slot.folder.map_or(vec![], |f| {
            next.folder_chain(f).into_iter().map(|i| &next.folders[i]).collect()
        });
        // Where it will really go, without the query, which may hold secrets.
        let sends_to = http::preview_url(&next, new, &c.responses).url;
        let sends_to = sends_to.split('?').next().unwrap_or_default();
        lines.push(
            tr.invoke_step_urls(old.url.as_str().into(), new.url.as_str().into())
                .into(),
        );
        lines.push(tr.invoke_step_sends_to(sends_to.into()).into());
        let before = http::preview_url(project, old, &c.responses).url;
        let before = before.split('?').next().unwrap_or_default();
        if before != sends_to {
            lines.push(tr.invoke_step_moves(before.into()).into());
        }
        lines.push(tr.invoke_step_kept().into());
        if state.get_kind() == 2 {
            let pointer = new.openapi_operation.as_deref().unwrap_or_default();
            let operation = next.openapi.as_ref().and_then(|d| d.pointer(pointer));
            let mut declared: Vec<String> = operation
                .and_then(|o| o.get("parameters")?.as_array())
                .into_iter()
                .flatten()
                .filter_map(|p| Some(format!("{} ({})", p.get("name")?.as_str()?, p.get("in")?.as_str()?)))
                .collect();
            let media = operation.and_then(|o| o.get("requestBody")?.get("content")?.as_object());
            declared.extend(media.into_iter().flat_map(|m| m.keys()).map(|m| format!("{m} (body)")));
            lines.push(tr.invoke_step_summary(new.name.as_str().into()).into());
            if !declared.is_empty() {
                lines.push(tr.invoke_step_declares(declared.join(", ").into()).into());
            }
            lines.push(tr.invoke_step_private(project.openapi.is_none()).into());
        }
        let reasons = openapi::readiness(&next, &folders, new);
        let (case_state, text) = readiness_lines(ui, &reasons);
        let text = text
            .iter()
            .map(|issue| issue.message.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        lines.push(tr.invoke_step_state(case_state, text.into()).into());
    }
    state.set_review(lines.join("\n\n").into());
    state.set_can_confirm(true);
}

fn confirm(ui: &Main, c: &Ctx) {
    let state = ui.global::<StepState>();
    let target = TARGET.with(|t| t.borrow().clone());
    let outcome = {
        let mut app = c.app.borrow_mut();
        let Some(index) = app.ws.projects.iter().position(|p| p.id == target.project) else {
            return;
        };
        let outcome = change(ui, &mut app.ws.projects[index]);
        if outcome.is_ok() {
            if state.get_kind() == 3 {
                app.ws.select_project(index);
            }
            save(ui, &mut app, index);
        }
        outcome
    };
    if outcome.is_err() {
        return review(ui, c);
    }
    state.set_kind(0);
    // Deleting cases moves others to their positions, and a changed request must not show an old response.
    c.generation.fetch_add(1, Ordering::SeqCst);
    invalidate_project_responses(c, &target.project);
    refresh(ui, c, true);
}

pub fn wire(ui: &Main, c: &Ctx) {
    let state = ui.global::<StepState>();
    let (weak, ctx) = (ui.as_weak(), c.clone());
    state.on_open(move |kind| open(&weak.unwrap(), &ctx, kind));
    let (weak, ctx) = (ui.as_weak(), c.clone());
    state.on_changed(move || review(&weak.unwrap(), &ctx));
    let (weak, ctx) = (ui.as_weak(), c.clone());
    state.on_confirm(move || confirm(&weak.unwrap(), &ctx));
}
