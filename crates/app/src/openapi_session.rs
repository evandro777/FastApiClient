use std::{collections::HashMap, sync::Arc};

use fastapiclient_core::{
    chain::Responses,
    contract,
    model::{Auth, Folder, Project, Request},
    openapi, resolve,
    workspace::{Node, Sel, Workspace},
};
use slint::{ComponentHandle, Model};

use crate::{CodeEditing, ContractState, Ctx, Main, RequestKey, Tr, editor, flush, list, refresh, reset_request_view};

#[derive(Default)]
pub struct Session {
    remotes: HashMap<(String, String), String>,
    tokens: HashMap<(String, String), String>,
    pub draft: Option<Draft>,
}

pub struct Draft {
    pub project: Project,
    pub responses: Arc<Responses>,
    owner: String,
    remote: Option<String>,
}

impl Draft {
    pub fn key(&self) -> RequestKey {
        RequestKey {
            project: self.project.id.clone(),
            folder: None,
            request: 0,
        }
    }
}

pub fn pointer(ws: &Workspace) -> Option<&str> {
    ws.operation()
        .or_else(|| ws.request_parts()?.2.openapi_operation.as_deref())
}

/// Operations that declare the same servers share one Remote choice; a URL picked for one list (say `/v2`) must not
/// reach endpoints that declare another (`/v3`).
fn server_group(document: &serde_json::Value, pointer: &str) -> String {
    openapi::remotes(document, Some(pointer)).join(" ")
}

impl Session {
    fn remote(
        &self,
        owner: &str,
        pointer: &str,
        request: Option<&Request>,
        document: &serde_json::Value,
    ) -> Option<String> {
        if let Some(remote) = self.remotes.get(&(owner.to_owned(), server_group(document, pointer))) {
            return Some(remote.clone());
        }
        let choices = openapi::remotes(document, Some(pointer));
        request.and_then(openapi::case_remote).or_else(|| {
            // A legacy case with a templated base keeps resolving it until the user picks a remote.
            request.is_none().then(|| choices.into_iter().next()).flatten()
        })
    }

    pub fn configure(
        &self,
        owner: &str,
        project: &Project,
        folders: &[&Folder],
        request: &mut Request,
    ) -> Option<String> {
        let document = project.openapi.as_ref()?;
        let pointer = request.openapi_operation.clone()?;
        let override_remote = self
            .draft
            .as_ref()
            .filter(|draft| draft.project.id == project.id)
            .and_then(|draft| draft.remote.clone());
        let remote = override_remote.or_else(|| self.remote(owner, &pointer, Some(request), document))?;
        if openapi::case_remote(request).as_deref() != Some(remote.as_str()) {
            openapi::set_case_remote(request, &remote);
        }
        // Auth from the request, parent, or a resolved Authorization header takes precedence.
        let auth_chain: Vec<_> = std::iter::once(&project.auth)
            .chain(folders.iter().map(|folder| &folder.auth))
            .chain([&request.auth])
            .collect();
        if request.auth == Auth::Inherit
            && resolve::effective_auth(&auth_chain) == &Auth::None
            && openapi::case_remote(request).as_deref() == Some(remote.as_str())
            && openapi::uses_bearer(document, &pointer)
            && let Some(token) = self.tokens.get(&(owner.to_owned(), remote.clone()))
        {
            request.auth = Auth::Bearer(token.clone());
            return Some(remote);
        }
        None
    }
}

pub fn refresh_controls(ui: &Main, c: &Ctx) {
    let state = c.openapi_session.borrow();
    let app = c.app.borrow();
    let selected = app.ws.sel.and_then(|sel| app.ws.projects.get(sel.project));
    let (project, owner, operation, request) = if let Some(draft) = &state.draft {
        let request = &draft.project.requests[0];
        (
            Some(&draft.project),
            draft.owner.as_str(),
            request.openapi_operation.as_deref(),
            Some(request),
        )
    } else {
        (
            selected,
            selected.map_or("", |p| p.id.as_str()),
            pointer(&app.ws),
            app.ws.request_parts().map(|(_, _, request)| request),
        )
    };
    let Some(document) = project.and_then(|p| p.openapi.as_ref()) else {
        ui.set_remote_options(list(std::iter::empty::<String>()));
        ui.set_remote_value("".into());
        ui.set_remote_index(-1);
        ui.set_authorized(false);
        return;
    };
    let operation = operation.unwrap_or("");
    let mut choices = openapi::remotes(document, Some(operation));
    if let Some(saved) = request
        .and_then(openapi::case_remote)
        .filter(|saved| !choices.contains(saved))
    {
        choices.push(saved);
    }
    let remote = state.draft.as_ref().and_then(|draft| draft.remote.clone()).or_else(|| {
        state.remote(
            owner,
            operation,
            request.filter(|r| r.openapi_operation.is_some()),
            document,
        )
    });
    if let Some(remote) = remote.as_ref().filter(|remote| !choices.contains(remote)) {
        choices.insert(0, remote.clone());
    }
    let index = remote
        .as_ref()
        .and_then(|url| choices.iter().position(|choice| choice == url));
    let authorized = remote
        .as_ref()
        .is_some_and(|url| state.tokens.contains_key(&(owner.to_owned(), url.clone())));
    choices.push(ui.global::<Tr>().invoke_custom_remote().to_string());
    ui.set_remote_options(list(choices));
    ui.set_remote_index(index.map_or(-1, |index| index as i32));
    ui.set_remote_value(remote.unwrap_or_default().into());
    ui.set_authorized(authorized);
}

fn context(c: &Ctx) -> Option<(String, String)> {
    if let Some(draft) = &c.openapi_session.borrow().draft {
        return Some((
            draft.owner.clone(),
            draft.project.requests[0].openapi_operation.clone()?,
        ));
    }
    let app = c.app.borrow();
    let project = app.ws.projects.get(app.ws.sel?.project)?;
    Some((project.id.clone(), pointer(&app.ws).unwrap_or("").to_owned()))
}

fn invalidate(ui: &Main, c: &Ctx, owner: &str) {
    if !owner.is_empty() {
        crate::invalidate_project_responses(c, owner);
    }
    if let Some(draft) = &c.openapi_session.borrow().draft {
        crate::invalidate_project_responses(c, &draft.project.id);
        draft.responses.remove_project(&draft.project.id);
    }
    refresh_controls(ui, c);
    reset_request_view(ui, c);
}

pub fn draft_owner<'a>(session: &'a Session, project: &'a Project) -> &'a str {
    session
        .draft
        .as_ref()
        .map_or(project.id.as_str(), |draft| draft.owner.as_str())
}

pub fn finish(ui: &Main, c: &Ctx) -> bool {
    let draft = c.openapi_session.borrow_mut().draft.take();
    if let Some(draft) = draft {
        crate::invalidate_project_responses(c, &draft.project.id);
        c.cache_epochs.lock().unwrap().remove(&draft.project.id);
        ui.set_testing_draft(false);
        close_prompts(ui);
        return true;
    }
    false
}

pub fn close_prompts(ui: &Main) {
    ui.set_remote_prompt(false);
    ui.set_authorize_prompt(false);
    ui.set_authorize_input("".into());
}

fn start(ui: &Main, c: &Ctx) {
    if c.openapi_session.borrow().draft.is_some() {
        return;
    }
    let state = ui.global::<ContractState>();
    let pointer = state.get_operation_pointer();
    let Some((owner, mut project)) = ({
        let app = c.app.borrow();
        app.ws.sel.and_then(|sel| {
            let applied = app.ws.projects.get(sel.project)?;
            let (document, _) = contract::parse(applied.openapi_draft.as_deref()?).ok()?;
            let version = document.get("openapi")?.as_str()?;
            if !(version.starts_with("3.0.") || version.starts_with("3.1.")) {
                return None;
            }
            let mut project = Project::new(&applied.name);
            project.openapi = Some(document);
            project.environments.clone_from(&applied.environments);
            project.active_env.clone_from(&applied.active_env);
            openapi::add_case(&mut project, &pointer)?;
            Some((applied.id.clone(), project))
        })
    }) else {
        return;
    };
    flush(ui, c);
    let request = &mut project.requests[0];
    ui.set_operation_method(request.method.as_str().into());
    ui.set_operation_path(
        openapi::operations(project.openapi.as_ref().unwrap())
            .into_iter()
            .find(|operation| operation.pointer == pointer.as_str())
            .map_or("", |operation| operation.path)
            .into(),
    );
    ui.set_selected_kind(2);
    ui.set_selected_name(request.name.as_str().into());
    ui.set_openapi_bound_request(true);
    crate::show_contract_body(
        ui,
        project
            .openapi
            .as_ref()
            .and_then(|doc| Some((doc, doc.pointer(pointer.as_str())?))),
    );
    ui.set_tab(
        if request.query.is_empty() && request.openapi_path_parameters.is_empty() && request.body != Default::default()
        {
            2
        } else {
            0
        },
    );
    editor::load(ui, &c.tables, &c.methods, Node::Request(request));
    ui.global::<CodeEditing>().invoke_reset(0);
    c.openapi_session.borrow_mut().draft = Some(Draft {
        project,
        responses: Arc::default(),
        owner,
        remote: None,
    });
    ui.set_testing_draft(true);
    state.set_view(0);
    refresh_controls(ui, c);
    reset_request_view(ui, c);
}

pub fn wire(ui: &Main, c: &Ctx) {
    ui.on_try_endpoint({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            flush(&ui, &c);
            let target = {
                let app = c.app.borrow();
                app.ws.sel.zip(app.ws.operation()).and_then(|(sel, pointer)| {
                    let project = &app.ws.projects[sel.project];
                    let find = |requests: &[Request]| {
                        requests
                            .iter()
                            .position(|r| r.openapi_operation.as_deref() == Some(pointer))
                    };
                    let (folder, request) = find(&project.requests).map(|request| (None, request)).or_else(|| {
                        project
                            .folders
                            .iter()
                            .enumerate()
                            .find_map(|(folder, node)| find(&node.requests).map(|r| (Some(folder), r)))
                    })?;
                    Some(Sel {
                        project: sel.project,
                        folder,
                        request: Some(request),
                    })
                })
            };
            if let Some(target) = target {
                ui.global::<ContractState>().set_view(0);
                c.app.borrow_mut().ws.select(target);
                refresh(&ui, &c, true);
            }
        }
    });
    ui.on_endpoint_docs({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            let target = {
                let app = c.app.borrow();
                app.ws.sel.zip(pointer(&app.ws)).and_then(|(sel, pointer)| {
                    let doc = app.ws.projects[sel.project].openapi.as_ref()?;
                    let index = openapi::operations(doc)
                        .iter()
                        .position(|operation| operation.pointer == pointer)?;
                    Some((sel.project, index))
                })
            };
            if let Some((project, index)) = target {
                flush(&ui, &c);
                ui.global::<ContractState>().set_view(0);
                c.app.borrow_mut().ws.select_operation(project, index);
                refresh(&ui, &c, true);
            }
        }
    });
    ui.on_try_draft({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || start(&weak.unwrap(), &c)
    });
    ui.on_leave_draft({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            if finish(&ui, &c) {
                ui.global::<ContractState>().set_view(1);
                refresh(&ui, &c, true);
            }
        }
    });
    ui.on_remote_picked({
        let weak = ui.as_weak();
        move |index| {
            let ui = weak.unwrap();
            let options = ui.get_remote_options();
            let index = index.max(0) as usize;
            if index + 1 == options.row_count() {
                let remote = ui.get_remote_value();
                ui.set_remote_index(
                    options
                        .iter()
                        .position(|choice| choice == remote)
                        .map_or(-1, |index| index as i32),
                );
                ui.set_remote_input(ui.get_remote_value());
                ui.set_remote_prompt(true);
            } else if let Some(remote) = options.row_data(index) {
                ui.invoke_set_remote(remote);
            }
        }
    });
    ui.on_set_remote({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |input| {
            let ui = weak.unwrap();
            let Some(remote) = openapi::remote_url(&input) else {
                ui.set_remote_error(true);
                return;
            };
            let Some((owner, operation)) = context(&c) else { return };
            let applied = {
                let mut state = c.openapi_session.borrow_mut();
                if let Some(draft) = state.draft.as_mut() {
                    draft.remote = Some(remote);
                    false
                } else {
                    if let Some(document) = c
                        .app
                        .borrow()
                        .ws
                        .projects
                        .iter()
                        .find(|project| project.id == owner)
                        .and_then(|project| project.openapi.as_ref())
                    {
                        state
                            .remotes
                            .insert((owner.clone(), server_group(document, &operation)), remote);
                    }
                    true
                }
            };
            ui.set_remote_prompt(false);
            invalidate(&ui, &c, if applied { owner.as_str() } else { "" });
        }
    });
    ui.on_set_authorization({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |input| {
            let ui = weak.unwrap();
            let token = input.trim();
            if !token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/=".contains(&byte))
            {
                ui.set_authorize_error(true);
                return;
            }
            let Some((owner, _)) = context(&c) else { return };
            let remote = ui.get_remote_value().to_string();
            if remote.is_empty() {
                return;
            }
            let key = (owner.clone(), remote);
            if token.is_empty() {
                c.openapi_session.borrow_mut().tokens.remove(&key);
            } else {
                c.openapi_session.borrow_mut().tokens.insert(key, token.to_owned());
            }
            ui.set_authorize_input("".into());
            ui.set_authorize_prompt(false);
            invalidate(&ui, &c, &owner);
        }
    });
}
