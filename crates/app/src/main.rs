use fastapiclient_core::{
    bind,
    chain::{self, Responses},
    contract,
    http::{self, Error, Response},
    model::{Body, EnvError, Environment, Folder, Project},
    openapi::{self, Reason},
    openapi_html,
    settings::Settings,
    store,
    workspace::{Deleted, Kind, Node, Sel, Workspace},
};
use serde_json::Value;
use slint::{Model, ModelRc, SharedString, VecModel};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

slint::include_modules!();

#[cfg(test)]
mod app_tests;
mod code_host;
mod contract_view;
mod editor;
mod external;
mod fixtures;
mod highlight;
mod history;
mod instance;
mod mdview;
mod openapi_docs_view;
mod openapi_session;
mod operation_page;
mod payload;
mod sending;
mod source_scope;
mod step_view;
mod transfer;
mod validation;

use editor::{Methods, ensure_blank};

/// The three key/value tables of the editor: query, headers, form body (the order `kv-edited` uses).
/// Query, headers, form fields, and a bound case's path values (fixed keys, no blank row).
type Tables = [Rc<VecModel<KeyValueRow>>; 4];

struct App {
    ws: Workspace,
    /// False with fixtures, so a snapshot run never writes to the real data directory.
    persist: bool,
    dirty: HashSet<String>,
}

use history::{
    ActiveSend, RequestKey, SendState, cache_response, invalidate_project_context, remove_response_context,
    take_cached_response,
};

/// Everything the callbacks share. Cloning is cheap: it only clones the handles.
#[derive(Clone)]
struct Ctx {
    app: Rc<RefCell<App>>,
    tables: Tables,
    methods: Methods,
    tree: Rc<VecModel<TreeRow>>,
    /// The projects of the export dialog, with their checkboxes.
    export_rows: Rc<VecModel<ExportRow>>,
    /// View/dialog epoch; switching requests cancels prompts, not background HTTP work.
    generation: Arc<AtomicU64>,
    /// Responses that `{{ $response(...) }}` reads, shared with the sending threads.
    responses: Arc<Responses>,
    dialogs: Arc<sending::Dialogs>,
    progress_timer: Rc<RefCell<slint::Timer>>,
    send_state: Arc<std::sync::Mutex<SendState>>,
    view_key: Arc<std::sync::Mutex<Option<RequestKey>>>,
    cache_epochs: Arc<std::sync::Mutex<HashMap<String, Arc<AtomicU64>>>>,
    openapi_session: Rc<RefCell<openapi_session::Session>>,
}

/// One `org.gnome.desktop.interface` value from the desktop's settings portal, as gdbus prints it (`(<<'Yaru'>>,)`).
fn portal_setting(key: &str) -> Option<String> {
    let out = std::process::Command::new("gdbus")
        .args(["call", "--session", "--dest", "org.freedesktop.portal.Desktop"])
        .args(["--object-path", "/org/freedesktop/portal/desktop"])
        .args([
            "--method",
            "org.freedesktop.portal.Settings.Read",
            "org.gnome.desktop.interface",
            key,
        ])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let v = match text.split('\'').nth(1) {
        Some(s) => s.to_string(),
        None => text.chars().filter(char::is_ascii_digit).collect(),
    };
    (out.status.success() && !v.is_empty() && v.len() < 64 && !v.contains('/')).then_some(v)
}

/// In the Flatpak the host's `icons/default` is a symlink into /etc, which the sandbox cannot follow, so the cursor
/// loader finds no theme and shows a plain arrow for resize. Name the user's theme explicitly (the host icon
/// directories are already shared and on `XCURSOR_PATH`).
fn flatpak_cursor_theme() {
    if std::env::var_os("FLATPAK_ID").is_none() || std::env::var_os("XCURSOR_THEME").is_some() {
        return;
    }
    // SAFETY: runs first in main, before any thread exists.
    unsafe {
        if let Some(theme) = portal_setting("cursor-theme") {
            std::env::set_var("XCURSOR_THEME", theme);
        }
        if std::env::var_os("XCURSOR_SIZE").is_none()
            && let Some(size) = portal_setting("cursor-size")
        {
            std::env::set_var("XCURSOR_SIZE", size);
        }
    }
}

fn main() {
    if std::env::args().skip(1).any(|a| a == "-V" || a == "--version") {
        return println!("fastapiclient {}", env!("CARGO_PKG_VERSION"));
    }
    flatpak_cursor_theme();
    // Fixtures (scripts/ui-snapshot.sh) never touch a real running instance.
    let fixture_run = fixtures::mode().is_some();
    // One window: a copy is already open, so it comes to the front and this one leaves before setting anything up.
    if !fixture_run && instance::send("show") {
        return;
    }
    // Forced so the 100 MB GL renderer is never pulled in by accident.
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()
        .expect("cannot start the Slint software renderer");

    if fixture_run && std::env::var("FASTAPICLIENT_PAGE").as_deref() == Ok("startup-error") {
        return show_startup_error("cannot back up settings.toml: Permission denied (os error 13)");
    }
    let settings = match Settings::load() {
        Ok(settings) => settings,
        Err(e) => {
            eprintln!("cannot load settings safely: {e}");
            return show_startup_error(&e.to_string());
        }
    };
    let fixture_mode = fixtures::mode();
    if !fixture_run {
        external::remove_old_responses();
    }
    let (ws, persist, unreadable, moved) = match fixture_mode {
        // With fixtures nothing is read, saved or sent, so the real system is never touched.
        Some(mode) => (fixtures::workspace(mode), false, vec![], vec![]),
        None => {
            let (ws, unreadable, moved) = load_workspace(&settings);
            (ws, true, unreadable, moved)
        }
    };
    let ui = Main::new().unwrap();
    // A wrongly owned folder makes every file unreadable: cap the list so the banner stays short.
    let short = |names: &[String]| {
        let more = if names.len() > 5 { ", …" } else { "" };
        format!("{}{more}", names[..names.len().min(5)].join(", "))
    };
    ui.set_load_error(short(&unreadable).into());
    ui.set_moved_files(short(&moved).into());
    ui.set_projects_folder(store::projects_dir().display().to_string().into());
    // Take the socket now that the window exists; a later start sends "show" and this window is raised.
    if !fixture_run {
        let weak = ui.as_weak();
        let raise = move |_command: String| {
            let _ = weak.upgrade_in_event_loop(|ui| instance::raise(ui.window()));
        };
        if instance::claim("show", raise) {
            return;
        }
    }
    ui.set_auto_beautify(settings.auto_beautify);
    ui.set_indent_spaces(i32::from(settings.indent_spaces));
    ui.set_sidebar_width(settings.sidebar_width);
    ui.set_request_split(settings.request_split);
    ui.set_source_findings_height(settings.source_findings_height);
    ui.set_color_scheme_index(theme_index(&settings.theme));
    if fixture_run && let Ok(theme) = std::env::var("FASTAPICLIENT_THEME") {
        ui.set_color_scheme_index(theme_index(&theme));
    }
    ui.set_language_index(LANGUAGES.iter().position(|l| *l == settings.language).unwrap_or(0) as i32);
    // One model per table for the whole run: the callbacks must all push into the same ones.
    let c = Ctx {
        app: Rc::new(RefCell::new(App {
            ws,
            persist,
            dirty: HashSet::new(),
        })),
        tables: std::array::from_fn(|_| Rc::new(VecModel::default())),
        methods: Rc::new(VecModel::default()),
        tree: Rc::new(VecModel::default()),
        export_rows: Rc::new(VecModel::default()),
        generation: Arc::new(AtomicU64::new(0)),
        responses: Arc::default(),
        dialogs: Arc::default(),
        progress_timer: Rc::new(RefCell::new(slint::Timer::default())),
        send_state: Arc::default(),
        view_key: Arc::default(),
        cache_epochs: Arc::default(),
        openapi_session: Rc::default(),
    };
    ui.set_tree_rows(c.tree.clone().into());
    ui.set_export_rows(c.export_rows.clone().into());
    ui.set_methods(c.methods.clone().into());
    ui.set_query_rows(c.tables[0].clone().into());
    ui.set_header_rows(c.tables[1].clone().into());
    ui.set_form_rows(c.tables[2].clone().into());
    ui.set_path_rows(c.tables[3].clone().into());
    // Only fails when no translation matches; the source strings are English anyway.
    let _ = slint::select_bundled_translation(&language(&settings));
    wire(&ui, &c, settings);
    highlight::wire(&ui);

    refresh(&ui, &c, true);
    if let Some(mode) = fixture_mode {
        fixtures::response(&ui, mode);
    }
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    // Opens a tab (or the About overlay) directly, for the snapshot script.
    match std::env::var("FASTAPICLIENT_PAGE").as_deref() {
        Ok("about") => ui.set_about_open(true),
        Ok("menu") => ui.set_menu_open(true),
        Ok("load-error") if fixture_run => {
            ui.set_load_error("Payments.json, Orders.json".into());
            ui.set_moved_files("Users.json.bad.1790000000000000000".into());
            ui.set_projects_folder("~/.local/share/FastApiClient/projects".into());
        }
        Ok("app-error") if fixture_run => {
            let weak = ui.as_weak();
            // The initial selection reload clears errors before the first frame.
            slint::Timer::single_shot(Duration::from_millis(200), move || {
                let ui = weak.unwrap();
                ui.set_open_error("No such file or directory (os error 2)".into());
                ui.set_settings_error("No space left on device (os error 28)".into());
            });
        }
        Ok("save-error") if fixture_run => {
            ui.set_save_project("Payments".into());
            ui.set_save_error("Permission denied (os error 13)".into());
        }
        Ok("send-stopped") if fixture_run => {
            let weak = ui.as_weak();
            slint::Timer::single_shot(Duration::from_millis(200), move || {
                let ui = weak.unwrap();
                highlight::clear_response(&ui);
                show_error(&ui, Error::ProjectChanged);
            });
        }
        Ok("needs-input") if fixture_run => {
            let weak = ui.as_weak();
            slint::Timer::single_shot(Duration::from_millis(200), move || {
                let ui = weak.unwrap();
                highlight::clear_response(&ui);
                show_error(&ui, Error::NeedsInput);
            });
        }
        Ok("cache-limit") if fixture_run => {
            let weak = ui.as_weak();
            slint::Timer::single_shot(Duration::from_millis(200), move || {
                let ui = weak.unwrap();
                highlight::clear_response(&ui);
                show_error(&ui, Error::CacheLimit);
            });
        }
        Ok("delete-error") if fixture_run => {
            let weak = ui.as_weak();
            // The initial selection reload clears errors before the first frame.
            slint::Timer::single_shot(Duration::from_millis(200), move || {
                let ui = weak.unwrap();
                ui.set_failed_delete_project("Payments".into());
                ui.set_delete_error("Permission denied (os error 13)".into());
            });
        }
        Ok("response-xml") if fixture_run && ui.get_has_response() => {
            ui.set_search_open(false);
            ui.set_auto_beautify(true);
            let text = "<root><name> Ana </name><blank> </blank></root>";
            ui.set_truncated(false);
            ui.set_size_bytes(text.len() as i32);
            highlight::response(&ui, text, "application/xml");
        }
        Ok("filter" | "filter-none") if fixture_run => {
            ui.set_request_filter(
                if std::env::var("FASTAPICLIENT_PAGE").as_deref() == Ok("filter") {
                    "us"
                } else {
                    "no-such-request"
                }
                .into(),
            );
            refresh(&ui, &c, false);
        }
        Ok("prompt") if fixture_run => fixtures::prompt(&ui),
        Ok(
            p @ ("design" | "design-schema" | "design-project" | "design-remove" | "source" | "source-find"
            | "source-clean" | "source-syntax" | "source-errors" | "reconcile" | "docs-draft" | "attach"
            | "promote" | "delete-operation" | "problems" | "draft-try" | "authorize"),
        ) if fixture_run => {
            fixtures::contract(&ui, p, fixture_mode.unwrap_or(1) as u8);
        }
        Ok("url-preview") if fixture_run => {
            ui.set_url_preview(
                "https://api.example.com/v1/organizations/fast-apps/projects/fast-api-client/users?limit=200&sort=updated_at&include=profile%2Cmetadata&filter=all-active-users".into(),
            );
            ui.set_url_preview_missing("$prompt('Region'), $response('Token', '$.access_token')".into());
            ui.set_url_preview_open(true);
        }
        Ok("sending") if fixture_run => {
            ui.set_sending(true);
            ui.set_send_phase(4);
            ui.set_send_method("POST".into());
            ui.set_send_host("api.example.com".into());
            ui.set_send_elapsed_ms(12_345);
        }
        Ok("delete-confirm") if fixture_run && ui.get_selected_kind() == 2 => {
            ui.set_prompt_kind(1);
            ui.set_prompt_open(true);
        }
        Ok("new-folder") if fixture_run => ui.invoke_ask_create(true),
        Ok("new-request") if fixture_run => ui.invoke_ask_create(false),
        Ok("folder-menu") if fixture_run => {
            let weak = ui.as_weak();
            slint::Timer::single_shot(Duration::from_millis(200), move || {
                let ui = weak.unwrap();
                ui.invoke_select(0, 0, -1, -1);
                ui.set_preview_folder_menu(true);
            });
        }
        Ok("response-raw") if fixture_run => {
            ui.set_response_mode(0);
            ui.invoke_response_view(false);
        }
        Ok("response-normal") if fixture_run => ui.set_search_open(false),
        Ok("response-find") if fixture_run => ui.set_search_open(true),
        Ok("response-notice") if fixture_run && ui.get_has_response() => {
            ui.set_search_open(false);
            highlight::response(&ui, "{\"unfinished\":", "application/json");
        }
        // The list needs a shown window, so it opens a moment after the first frame.
        Ok("vars") => {
            let weak = ui.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_millis(400), move || {
                weak.unwrap().set_demo_vars(true)
            });
        }
        Ok("manage") => ui.set_manage_open(true),
        Ok(
            page @ ("validation-json" | "validation-xml" | "validation-dtd" | "payload-errors" | "payload-lines"
            | "payload-empty" | "highlight-json" | "highlight-xml" | "highlight-limit" | "validation-limit"),
        ) if fixture_run => {
            fixtures::payload(&ui, fixture_mode.unwrap_or(0), page);
        }
        // Canned text only: the real dialog is opened by Send on a request with a file body.
        Ok("sendfile") => {
            ui.set_send_file_path("/home/user/Documents/report.pdf".into());
            ui.set_send_file_host("api.example.com".into());
            ui.set_prompt_kind(8);
            ui.set_prompt_open(true);
        }
        Ok("envs") => {
            open_envs(&ui, &c);
            ui.set_envs_open(true);
            if fixture_mode == Some(3) {
                fixtures::env_error(&ui);
            }
        }
        Ok(
            p @ ("export" | "export-html" | "export-openapi" | "import" | "insomnia" | "openapi" | "import-headers"
            | "import-auth"),
        ) => {
            // 0 export, 1 import, 2 import with Insomnia, 3 import with OpenAPI, 4 HTML export, 5 OpenAPI export.
            let dialog = match p {
                "export" => 0,
                "export-html" => 4,
                "export-openapi" => 5,
                "import" => 1,
                "insomnia" => 2,
                "openapi" => 3,
                _ => 2,
            };
            transfer::prepare(&ui, &c, if dialog >= 4 { 0 } else { dialog.min(1) });
            ui.set_transfer_format(match dialog {
                2 | 4 => 1,
                5 => 3,
                3 => 2,
                _ => 0,
            });
            ui.set_transfer_open(true);
            if let Some(mode) = fixture_mode {
                fixtures::transfer(&ui, mode, dialog);
            }
            if p == "import-headers" {
                ui.set_transfer_kind(16);
            }
            if p == "import-auth" {
                let count = fixture_mode.map_or(1, |mode| if mode > 1 { 12 } else { 1 });
                ui.set_transfer_count(count);
                ui.set_transfer_kind(if count == 1 { 17 } else { 18 });
                ui.set_transfer_detail("Sample API".into());
            }
        }
        Ok("fill-body") => ui.set_tab(2),
        Ok(p) => ui.set_tab(p.parse().unwrap_or(0)),
        Err(_) => {}
    }
    // Edits are copied into the model and saved here, so a crash loses at most a second of typing.
    let autosave = slint::Timer::default();
    autosave.start(slint::TimerMode::Repeated, Duration::from_secs(1), {
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            if let Some(ui) = weak.upgrade() {
                flush(&ui, &c);
            }
        }
    });
    ui.show().unwrap();
    instance::activate_when_mapped(&ui);
    slint::run_event_loop().unwrap();
}

/// A window of its own, because Main needs settings: a desktop launch has no terminal to print the reason to.
fn show_startup_error(detail: &str) {
    let _ = slint::select_bundled_translation(&language(&Settings::default()));
    let Ok(window) = StartupError::new() else { return };
    window.set_detail(detail.into());
    let weak = window.as_weak();
    window.on_dismiss(move || _ = weak.upgrade().map(|w| w.hide()));
    let _ = window.run();
}

/// Shows a failed write until a later one succeeds: a lost preference must not be silent.
fn save_settings(ui: &Main, settings: &Settings) {
    let error = settings.save().err().map_or_else(String::new, |e| e.to_string());
    ui.set_settings_error(error.into());
}

fn load_workspace(settings: &Settings) -> (Workspace, Vec<String>, Vec<String>) {
    let (projects, unreadable, moved) = store::load_all();
    let mut ws = Workspace::new(projects);
    if let Some(project) = ws.projects.iter().position(|p| p.id == settings.last_project) {
        let wanted = Sel {
            project,
            folder: settings.last_folder,
            request: settings.last_request,
        };
        // A selection that no longer exists (a hand-edited file) falls back to the project.
        if !ws.select(wanted) {
            ws.select(Sel {
                folder: None,
                request: None,
                ..wanted
            });
        }
    }
    (ws, unreadable, moved)
}

fn retry_saves(ui: &Main, app: &mut App, mut write: impl FnMut(&Project) -> std::io::Result<()>) -> bool {
    if app.dirty.is_empty() {
        return true;
    }
    let mut error = None;
    app.dirty.retain(|id| {
        let Some(project) = app.ws.projects.iter().find(|p| &p.id == id) else {
            return false;
        };
        match write(project) {
            Ok(()) => false,
            Err(e) => {
                error.get_or_insert_with(|| (project.name.clone(), e.to_string()));
                true
            }
        }
    });
    let (project, detail) = error.unwrap_or_default();
    ui.set_save_project(project.into());
    ui.set_save_error(detail.into());
    app.dirty.is_empty()
}

fn save(ui: &Main, app: &mut App, project: usize) -> bool {
    if app.persist {
        app.dirty.insert(app.ws.projects[project].id.clone());
    }
    retry_saves(ui, app, store::save)
}

/// Copies the editor into the selected node and saves its project if that changed anything.
fn flush(ui: &Main, c: &Ctx) {
    let changed_draft = {
        let mut session = c.openapi_session.borrow_mut();
        session.draft.as_mut().and_then(|draft| {
            editor::store(ui, &c.tables, &c.methods, Node::Request(&mut draft.project.requests[0]))
                .then(|| draft.project.id.clone())
        })
    };
    if ui.get_testing_draft() {
        if let Some(id) = changed_draft {
            invalidate_project_responses(c, &id);
            if let Some(draft) = &c.openapi_session.borrow().draft {
                draft.responses.remove_project(&id);
            }
            render_request_view(ui, c);
        }
        retry_saves(ui, &mut c.app.borrow_mut(), store::save);
        return;
    }
    let mut app = c.app.borrow_mut();
    let selected = app.ws.sel;
    let changed = app
        .ws
        .current()
        .is_some_and(|node| editor::store(ui, &c.tables, &c.methods, node));
    if changed && let Some(sel) = selected {
        node_changed(ui, c, &mut app, sel);
    }
    retry_saves(ui, &mut app, store::save);
    drop(app);
    if changed {
        render_request_view(ui, c);
    }
}

/// Everything an edit of the selected node makes stale, and the project marked for saving.
fn node_changed(ui: &Main, c: &Ctx, app: &mut App, sel: Sel) {
    let keys = request_keys_in_scope(app, sel);
    remove_response_context(&mut c.send_state.lock().unwrap(), &keys);
    c.generation.fetch_add(1, Ordering::SeqCst);
    c.dialogs.cancel();
    if matches!(ui.get_prompt_kind(), 8 | 9) {
        ui.set_prompt_open(false);
    }
    if let Some(project) = app.ws.projects.get(sel.project) {
        bump_project_cache_epoch(c, &project.id);
        c.responses.remove_project(&project.id);
        if app.persist {
            app.dirty.insert(project.id.clone());
        }
    }
}

/// The Body tab's "Fill from contract". Unsaved editor text is stored first, so only an empty body is replaced.
fn fill_body(ui: &Main, c: &Ctx) {
    flush(ui, c);
    if ui.get_testing_draft() {
        let body = {
            let mut session = c.openapi_session.borrow_mut();
            let Some(draft) = session.draft.as_mut() else { return };
            let request = &mut draft.project.requests[0];
            if request.body != Body::None || !openapi::fill_body(draft.project.openapi.as_ref().unwrap(), request) {
                return;
            }
            request.body.clone()
        };
        editor::load_body(ui, &c.tables, &body);
        show_readiness(ui, c);
        return;
    }
    {
        let mut app = c.app.borrow_mut();
        let Some(sel) = app.ws.sel else { return };
        let Some(document) = app.ws.projects.get(sel.project).and_then(|p| p.openapi.clone()) else {
            return;
        };
        let Some(Node::Request(request)) = app.ws.current() else {
            return;
        };
        if !openapi::fill_body(&document, request) {
            return;
        }
        node_changed(ui, c, &mut app, sel);
        retry_saves(ui, &mut app, store::save);
    }
    refresh(ui, c, true);
    ui.set_tab(2);
}

fn request_key(app: &App, sel: Sel) -> Option<RequestKey> {
    let project = app.ws.projects.get(sel.project)?;
    let request = sel.request?;
    let requests = match sel.folder {
        Some(folder) => &project.folders.get(folder)?.requests,
        None => &project.requests,
    };
    (request < requests.len()).then(|| RequestKey {
        project: project.id.clone(),
        folder: sel.folder,
        request,
    })
}

fn request_keys_in_project(project: &Project) -> HashSet<RequestKey> {
    let mut keys = HashSet::new();
    for request in 0..project.requests.len() {
        keys.insert(RequestKey {
            project: project.id.clone(),
            folder: None,
            request,
        });
    }
    for (folder, node) in project.folders.iter().enumerate() {
        for request in 0..node.requests.len() {
            keys.insert(RequestKey {
                project: project.id.clone(),
                folder: Some(folder),
                request,
            });
        }
    }
    keys
}

fn request_keys_in_scope(app: &App, sel: Sel) -> HashSet<RequestKey> {
    let Some(project) = app.ws.projects.get(sel.project) else {
        return HashSet::new();
    };
    if sel.kind() == Kind::Request {
        return request_key(app, sel).into_iter().collect();
    }
    if sel.kind() == Kind::Project {
        return request_keys_in_project(project);
    }
    let Some(folder) = sel.folder else {
        return HashSet::new();
    };
    project
        .folders
        .iter()
        .enumerate()
        .filter(|(index, _)| project.folder_chain(*index).contains(&folder))
        .flat_map(|(index, node)| {
            (0..node.requests.len()).map(move |request| RequestKey {
                project: project.id.clone(),
                folder: Some(index),
                request,
            })
        })
        .collect()
}

fn invalidate_project_responses(c: &Ctx, project: &str) {
    invalidate_project_context(&mut c.send_state.lock().unwrap(), project);
    bump_project_cache_epoch(c, project);
    c.responses.remove_project(project);
}

/// For changes that move no existing request (create, duplicate, rename): the `$response` values go, while the
/// responses on screen (matched by position) and the running Sends stay.
fn forget_response_values(c: &Ctx, project: &str) {
    c.responses.remove_project(project);
}

fn project_cache_epoch(c: &Ctx, project: &str) -> Arc<AtomicU64> {
    c.cache_epochs
        .lock()
        .unwrap()
        .entry(project.to_string())
        .or_default()
        .clone()
}

fn bump_project_cache_epoch(c: &Ctx, project: &str) {
    project_cache_epoch(c, project).fetch_add(1, Ordering::SeqCst);
}

/// Keep the selection and its draft intact unless the saved project has actually gone.
fn delete_project(ui: &Main, app: &mut App, c: &Ctx) -> bool {
    let Some(selected) = app.ws.sel else { return false };
    let id = app.ws.projects[selected.project].id.clone();
    if app.persist
        && let Err(e) = store::delete(&id)
    {
        ui.set_failed_delete_project(app.ws.projects[selected.project].name.clone().into());
        ui.set_delete_error(e.to_string().into());
        return false;
    }
    c.generation.fetch_add(1, Ordering::SeqCst);
    c.dialogs.cancel();
    invalidate_project_context(&mut c.send_state.lock().unwrap(), &id);
    bump_project_cache_epoch(c, &id);
    c.responses.remove_project(&id);
    app.dirty.remove(&id);
    app.ws.select_project(selected.project);
    app.ws.delete();
    ui.set_delete_error("".into());
    true
}

fn kind_number(k: Kind) -> i32 {
    match k {
        Kind::Project => 0,
        Kind::Folder => 1,
        Kind::Request => 2,
        Kind::Operation => 3,
        Kind::Tag => 4,
        Kind::Unbound => 5,
    }
}

/// Opens a tree row: a contract operation, or the folder or request `sel` names.
fn open_row(ws: &mut Workspace, sel: Sel, operation: Option<usize>) -> bool {
    match operation {
        Some(index) => ws.select_operation(sel.project, index),
        None => ws.select(sel),
    }
}

fn select_tree_row(ui: &Main, c: &Ctx, sel: Sel, operation: Option<usize>) {
    let state = ui.global::<ContractState>();
    let keep_tab = {
        let app = c.app.borrow();
        !ui.get_testing_draft()
            && operation.is_some()
            && app.ws.sel.is_some_and(|current| current.project == sel.project)
    };
    if !keep_tab {
        state.set_view(0);
    }
    flush(ui, c);
    if open_row(&mut c.app.borrow_mut().ws, sel, operation) {
        if state.get_view() != 0 {
            contract_view::focus_selection(ui, c);
        }
        refresh(ui, c, true);
    }
}

fn index(i: Option<usize>) -> i32 {
    i.map_or(-1, |i| i as i32)
}

/// Rebuilds the sidebar and selection properties; with `reload`, also restores the selected request's response.
fn refresh(ui: &Main, c: &Ctx, reload: bool) {
    if reload {
        openapi_session::finish(ui, c);
        openapi_session::close_prompts(ui);
    } else if ui.get_testing_draft() {
        return;
    }
    let mut app = c.app.borrow_mut();
    let project_id = app
        .ws
        .sel
        .and_then(|s| app.ws.projects.get(s.project))
        .map(|p| p.id.as_str())
        .unwrap_or("");
    if project_id != ui.get_filter_project_id().as_str() {
        ui.set_request_filter("".into());
        ui.set_filter_project_id(project_id.into());
        let contract = ui.global::<ContractState>();
        contract.set_view(0);
        contract.set_pointer("/info".into());
    }
    let rows: Vec<TreeRow> = app
        .ws
        .filtered_tree(&ui.get_request_filter())
        .into_iter()
        .map(|t| TreeRow {
            text: t.text.into(),
            depth: t.depth.into(),
            kind: kind_number(t.kind),
            method: t.method.into(),
            selected: t.selected,
            project: t.sel.project as i32,
            folder: index(t.sel.folder),
            request: index(t.sel.request),
            operation: index(t.operation),
        })
        .collect();
    let operation = app.ws.operation().map(str::to_owned);
    ui.set_operation_has_case(operation.as_deref().is_some_and(|pointer| {
        app.ws
            .sel
            .and_then(|sel| app.ws.projects.get(sel.project))
            .is_some_and(|project| {
                project
                    .requests
                    .iter()
                    .chain(project.folders.iter().flat_map(|folder| &folder.requests))
                    .any(|request| request.openapi_operation.as_deref() == Some(pointer))
            })
    }));
    let endpoint = openapi_session::pointer(&app.ws);
    let kind = app
        .ws
        .sel
        .map_or(-1, |s| if operation.is_some() { 3 } else { kind_number(s.kind()) });
    {
        let document = app
            .ws
            .sel
            .and_then(|s| app.ws.projects.get(s.project))
            .and_then(|p| p.openapi.as_ref());
        let (mut method, mut path) = (String::new(), String::new());
        let mut documentation = None;
        if let Some((document, pointer)) = document.zip(endpoint)
            && let Some(o) = openapi::operations(document).into_iter().find(|o| o.pointer == pointer)
        {
            (method, path) = (o.method.to_ascii_uppercase(), o.path.to_owned());
            documentation = openapi::operation_docs(document, pointer);
        }
        let docs = documentation.as_ref();
        let summary = docs.map_or("", |docs| docs.summary.as_str());
        let description = docs.map_or("", |docs| docs.description.as_str());
        ui.set_operation_summary(summary.into());
        ui.set_operation_id(docs.map_or("", |docs| docs.operation_id.as_str()).into());
        ui.set_operation_deprecated(docs.is_some_and(|docs| docs.deprecated));
        ui.set_has_operation_description(!description.is_empty());
        // shortcut: Slint styles a subset, so a heading, table or image shows the source; translate those if asked.
        ui.set_operation_description(ModelRc::new(VecModel::from(mdview::blocks(description))));
        ui.set_operation_method(method.into());
        ui.set_operation_path(path.into());
        let parameters = docs.map_or(&[][..], |docs| docs.parameters.as_slice());
        ui.set_operation_parameters(openapi_docs_view::parameters(parameters));
        let body = docs.and_then(|docs| docs.request_body.as_ref());
        ui.set_operation_has_body(body.is_some());
        ui.set_operation_body_required(body.is_some_and(|body| body.required));
        ui.set_operation_body_description(ModelRc::new(VecModel::from(
            body.map_or_else(Vec::new, |body| mdview::blocks(&body.description)),
        )));
        ui.set_operation_body_media(openapi_docs_view::media(
            body.map_or(&[][..], |body| body.media.as_slice()),
        ));
        ui.set_operation_body_has_examples(
            body.is_some_and(|body| body.media.iter().any(|media| !media.examples.is_empty())),
        );
        ui.set_operation_body_reference(body.and_then(|body| body.reference.as_deref()).unwrap_or("").into());
        let responses = docs.map_or(&[][..], |docs| docs.responses.as_slice());
        ui.set_operation_media_shared(openapi_docs_view::shared_media(responses).into());
        ui.set_operation_responses(openapi_docs_view::responses(responses));
        let security = docs.and_then(|docs| docs.security.as_ref());
        ui.set_operation_security_defined(security.is_some());
        ui.set_operation_security(openapi_docs_view::security(security.map_or(&[][..], Vec::as_slice)));
        ui.set_operation_servers(openapi_docs_view::servers(
            docs.map_or(&[][..], |docs| docs.servers.as_slice()),
        ));
        ui.set_operation_references(ModelRc::new(VecModel::from(docs.map_or_else(Vec::new, |docs| {
            docs.references.iter().cloned().map(SharedString::from).collect()
        }))));
        ui.set_fold_parameters(false);
        ui.set_fold_body(false);
        ui.set_fold_responses(false);
        ui.set_fold_security(false);
        ui.set_fold_servers(false);
        ui.set_operation_body_expanded(false);
        ui.set_operation_body_schema_expanded(-1);
        ui.set_operation_parameter_expanded(-1);
        ui.set_operation_response_expanded(-1);
        ui.set_operation_schema_response_expanded(-1);
        ui.set_operation_schema_media_expanded(-1);
        ui.set_docs_error("".into());
    }
    ui.set_selected_kind(kind);
    ui.set_selected_name(app.ws.name().unwrap_or("").into());
    let selected_project = app.ws.sel.and_then(|sel| app.ws.projects.get(sel.project));
    let openapi = selected_project.and_then(|project| project.openapi.as_ref());
    ui.set_has_contract(openapi.is_some());
    let info = |key| {
        openapi
            .and_then(|doc| doc.pointer(key))
            .and_then(Value::as_str)
            .unwrap_or("")
    };
    ui.set_openapi_api_title(info("/info/title").into());
    ui.set_openapi_api_version(info("/info/version").into());
    ui.set_openapi_operation_count(openapi.map_or(0, |doc| openapi::operations(doc).len() as i32));
    let bound = app.ws.sel.zip(selected_project).and_then(|(sel, project)| {
        let requests = match sel.folder {
            Some(folder) => project.folders.get(folder).map(|f| &f.requests),
            None => Some(&project.requests),
        };
        let request = sel.request.zip(requests).and_then(|(r, list)| list.get(r));
        request
            .and_then(|r| r.openapi_operation.as_deref())
            .zip(openapi)
            .and_then(|(pointer, doc)| Some((doc, doc.pointer(pointer)?)))
    });
    ui.set_openapi_bound_request(bound.is_some());
    ui.set_contract_body_sample(bound.is_some_and(|(doc, operation)| openapi::body_sample(doc, operation).is_some()));
    if reload {
        ui.set_delete_error("".into());
        // Whatever was opened starts on its first tab: Params for a request, Auth for a folder or project (the
        // only tabs they have are Headers and Auth). A request without params but with a body opens on Body.
        let mut tab = if kind == 2 { 0 } else { 3 };
        if let Some(node) = app.ws.current() {
            if let Node::Request(r) = &node
                && !r.query.iter().any(|kv| !kv.key.is_empty())
                && r.body != Body::None
            {
                tab = 2;
            }
            editor::load(ui, &c.tables, &c.methods, node);
        }
        // Every request body shares one undo history, and the editor cannot always tell that its text changed hands.
        ui.global::<CodeEditing>().invoke_reset(0);
        ui.set_tab(tab);
    }
    refresh_envs(ui, &app.ws);
    let tr = ui.global::<Tr>();
    ui.set_project_options(list(app.ws.projects.iter().map(|project| {
        tr.invoke_project_label(project.name.as_str().into(), project.openapi.is_some())
    })));
    ui.set_project_index(app.ws.sel.map_or(0, |s| s.project as i32));
    ui.set_tree_selected(rows.iter().position(|r| r.selected).map_or(-1, |i| i as i32));
    drop(app);
    sync_tree(&c.tree, rows);
    openapi_session::refresh_controls(ui, c);
    if reload {
        reset_request_view(ui, c);
        if ui.global::<ContractState>().get_view() == 0 {
            contract_view::focus_selection(ui, c);
        }
        contract_view::load(ui, c);
    }
}

/// Updates the rows in place instead of replacing them all: a reset would destroy the row under the pointer, and
/// with it the context menu that a right click has just opened on it.
fn sync_tree(model: &VecModel<TreeRow>, rows: Vec<TreeRow>) {
    for (i, row) in rows.iter().enumerate() {
        match model.row_data(i) {
            Some(old) if old == *row => {}
            Some(_) => model.set_row_data(i, row.clone()),
            None => model.push(row.clone()),
        }
    }
    while model.row_count() > rows.len() {
        model.remove(model.row_count() - 1);
    }
}

/// The model of a drop-down list. A new one each time, never `set_vec` on a shared one: a ComboBox keeps its own copy
/// of the selected text, and only a new model makes it read that text again. With the same model, a rename (or a
/// delete that leaves the same index) kept showing the old name.
fn list(items: impl IntoIterator<Item = impl Into<SharedString>>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        items.into_iter().map(Into::into).collect::<Vec<SharedString>>(),
    ))
}

/// The environment lists follow the selected project.
fn refresh_envs(ui: &Main, ws: &Workspace) {
    let names = ws.env_names();
    let mut options = vec![ui.global::<Tr>().invoke_no_environment()];
    options.extend(names.iter().map(|n| SharedString::from(n.as_str())));
    ui.set_env_options(list(options));
    ui.set_env_names(list(names.iter().cloned()));
    ui.set_env_active_index(ws.active_env_index().map_or(0, |i| i as i32 + 1));
    set_var_names(ui, ws);
    ui.set_env_edit_index(ui.get_env_edit_index().clamp(0, names.len().saturating_sub(1) as i32));
}

fn set_var_names(ui: &Main, ws: &Workspace) {
    ui.set_var_names(list(ws.var_names()));
}

fn load_env_text(ui: &Main, ws: &Workspace) {
    let spaces = if ui.get_indent_spaces() == 2 { 2 } else { 4 };
    let text = ws.env_text(ui.get_env_edit_index().max(0) as usize, spaces);
    ui.set_env_text(text.unwrap_or_default().into());
    // Undo must not bring in the text of the environment edited before.
    ui.global::<CodeEditing>().invoke_reset(2);
    ui.set_env_error_kind(-1);
    ui.set_env_dirty(false);
}

fn show_env_error(ui: &Main, e: EnvError) {
    match e {
        EnvError::Invalid(detail) => {
            ui.set_env_error_kind(1);
            ui.set_env_error_detail(detail.into());
        }
        EnvError::NotObject => ui.set_env_error_kind(2),
    }
}

/// Prepares the environment editor: it opens on the active environment.
fn open_envs(ui: &Main, c: &Ctx) {
    let app = c.app.borrow();
    ui.set_env_edit_index(app.ws.active_env_index().map_or(0, |i| i as i32));
    load_env_text(ui, &app.ws);
}

fn reset_request_view(ui: &Main, c: &Ctx) {
    c.generation.fetch_add(1, Ordering::SeqCst);
    c.dialogs.cancel();
    if matches!(ui.get_prompt_kind(), 8 | 9) {
        ui.set_prompt_open(false);
    }
    ui.set_open_error("".into());
    render_request_view(ui, c);
    show_readiness(ui, c);
}

/// Judges the selected case as the editor holds it, without saving, against the applied contract Send uses. Only the
/// selected one: doing this for every tree row would cost on every click.
fn show_readiness(ui: &Main, c: &Ctx) {
    let reasons = {
        let session = c.openapi_session.borrow();
        let app = c.app.borrow();
        session
            .draft
            .as_ref()
            .map(|draft| (&draft.project, vec![], &draft.project.requests[0]))
            .or_else(|| app.ws.request_parts())
            .and_then(|(project, folders, saved)| {
                saved.openapi_operation.as_ref()?;
                project.openapi.as_ref()?;
                let mut request = saved.clone();
                editor::store(ui, &c.tables, &c.methods, Node::Request(&mut request));
                session.configure(
                    openapi_session::draft_owner(&session, project),
                    project,
                    &folders,
                    &mut request,
                );
                ui.set_effective_url(request.url.as_str().into());
                Some(openapi::readiness(project, &folders, &request))
            })
    };
    let Some(reasons) = reasons else {
        ui.set_case_state(-1);
        ui.set_case_reasons("".into());
        ui.set_query_issues(list(std::iter::empty::<String>()));
        return;
    };
    let (state, lines) = readiness_lines(ui, &reasons);
    let tr = ui.global::<Tr>();
    if reasons.iter().any(|reason| matches!(reason, Reason::QueryArray(_))) {
        ui.set_query_issues(list(c.tables[0].iter().map(|row| {
            if row.enabled
                && reasons
                    .iter()
                    .any(|reason| matches!(reason, Reason::QueryArray(name) if name == row.key.as_str()))
            {
                tr.invoke_case_reason(12, row.key)
            } else {
                "".into()
            }
        })));
    } else {
        ui.set_query_issues(list(std::iter::empty::<String>()));
    }
    ui.set_case_state(state);
    ui.set_case_reasons(lines.into());
}

/// The state number (0 ready, 1 needs values, 2 cannot send) and the reasons in words.
fn readiness_lines(ui: &Main, reasons: &[Reason]) -> (i32, String) {
    let tr = ui.global::<Tr>();
    let lines: Vec<String> = reasons
        .iter()
        .map(|reason| {
            let (kind, name) = match reason {
                Reason::OperationGone => (0, ""),
                Reason::Body => (1, ""),
                Reason::Security => (2, ""),
                Reason::ServerVariables => (3, ""),
                Reason::Url => (4, ""),
                Reason::Parameter(name) => (5, name.as_str()),
                Reason::Server => (6, ""),
                Reason::PathValue(name) => (7, name.as_str()),
                Reason::QueryValue(name) => (8, name.as_str()),
                Reason::HeaderValue(name) => (9, name.as_str()),
                Reason::ClientCertificate => (10, ""),
                Reason::Variable(name) => (11, name.as_str()),
                Reason::QueryArray(name) => (12, name.as_str()),
            };
            tr.invoke_case_reason(kind, name.into()).into()
        })
        .collect();
    let state = if reasons.iter().any(Reason::blocks) {
        2
    } else {
        i32::from(!reasons.is_empty())
    };
    (state, lines.join("\n"))
}

fn clear_live_progress(ui: &Main, c: &Ctx) {
    let mut state = c.send_state.lock().unwrap();
    for send in state.sends.values() {
        send.context.fetch_add(1, Ordering::SeqCst);
    }
    state.sends.clear();
    drop(state);
    c.progress_timer.borrow().stop();
    clear_live_progress_fields(ui);
}

fn clear_live_progress_fields(ui: &Main) {
    ui.set_sending(false);
    ui.set_send_phase(0);
    ui.set_send_method("".into());
    ui.set_send_host("".into());
    ui.set_send_elapsed_ms(0);
}

fn render_request_view(ui: &Main, c: &Ctx) {
    let (key, any_active) = {
        let app = c.app.borrow();
        let state = c.send_state.lock().unwrap();
        let key = c
            .openapi_session
            .borrow()
            .draft
            .as_ref()
            .map(openapi_session::Draft::key)
            .or_else(|| app.ws.sel.and_then(|sel| request_key(&app, sel)));
        (key, !state.sends.is_empty())
    };
    *c.view_key.lock().unwrap() = key.clone();
    if let Some(key) = key.as_ref() {
        render_request_key(ui, &mut c.send_state.lock().unwrap(), key);
    } else {
        clear_live_progress_fields(ui);
        highlight::clear_response(ui);
        ui.set_request_log("".into());
        ui.set_error_kind(-1);
        ui.set_warning_vars("".into());
        ui.set_truncated(false);
    }
    refresh_progress_timer(ui, c, any_active);
}

fn render_request_key(ui: &Main, state: &mut SendState, key: &RequestKey) {
    let active = state.sends.get(key).map(|send| {
        (
            send.started,
            send.phase,
            send.method.clone(),
            send.host.clone(),
            send.request_log.clone(),
            send.warning_vars.clone(),
        )
    });
    let saved = take_cached_response(state, key);
    if let Some((started, phase, method, host, request_log, warning_vars)) = active {
        highlight::clear_response(ui);
        ui.set_error_kind(-1);
        ui.set_request_log(request_log.into());
        ui.set_warning_vars(warning_vars.into());
        ui.set_sending(true);
        ui.set_send_phase(phase);
        ui.set_send_method(method.into());
        ui.set_send_host(host.into());
        ui.set_send_elapsed_ms(started.elapsed().as_millis().min(i32::MAX as u128) as i32);
    } else if let Some((outcome, request_log, warning_vars)) = saved {
        clear_live_progress_fields(ui);
        ui.set_error_kind(-1);
        ui.set_request_log(request_log.into());
        ui.set_warning_vars(warning_vars.into());
        match outcome {
            Ok(response) => show_response(ui, &response),
            Err(error) => {
                highlight::clear_response(ui);
                ui.set_truncated(false);
                show_error(ui, error);
            }
        }
    } else {
        clear_live_progress_fields(ui);
        highlight::clear_response(ui);
        ui.set_request_log("".into());
        ui.set_error_kind(-1);
        ui.set_warning_vars("".into());
        ui.set_truncated(false);
    }
}

fn refresh_progress_timer(ui: &Main, c: &Ctx, any_active: bool) {
    if !any_active {
        c.progress_timer.borrow().stop();
        return;
    }
    let (weak, app, state, timer) = (
        ui.as_weak(),
        c.app.clone(),
        c.send_state.clone(),
        Rc::downgrade(&c.progress_timer),
    );
    c.progress_timer
        .borrow_mut()
        .start(slint::TimerMode::Repeated, Duration::from_millis(100), move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let key = {
                let app = app.borrow();
                app.ws.sel.and_then(|sel| request_key(&app, sel))
            };
            let (active, any_active) = {
                let state = state.lock().unwrap();
                (
                    key.as_ref()
                        .and_then(|key| state.sends.get(key))
                        .map(|send| send.started.elapsed().as_millis().min(i32::MAX as u128) as i32),
                    !state.sends.is_empty(),
                )
            };
            if let Some(elapsed) = active {
                ui.set_send_elapsed_ms(elapsed);
            } else if !any_active && let Some(timer) = timer.upgrade() {
                timer.borrow().stop();
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn publish_send_phase(
    weak: &slint::Weak<Main>,
    state: &Arc<std::sync::Mutex<SendState>>,
    view_key: &Arc<std::sync::Mutex<Option<RequestKey>>>,
    key: &RequestKey,
    serial: u64,
    context: &Arc<AtomicU64>,
    context_generation: u64,
    phase: i32,
    method: String,
    host: String,
) {
    let (weak, state, view_key, key, context) = (
        weak.clone(),
        state.clone(),
        view_key.clone(),
        key.clone(),
        context.clone(),
    );
    let _ = slint::invoke_from_event_loop(move || {
        if context.load(Ordering::SeqCst) != context_generation {
            return;
        }
        let mut state = state.lock().unwrap();
        let Some(send) = state.sends.get_mut(&key).filter(|send| send.serial == serial) else {
            return;
        };
        send.phase = phase;
        send.method = method.clone();
        send.host = host.clone();
        drop(state);
        if *view_key.lock().unwrap() == Some(key)
            && let Some(ui) = weak.upgrade()
        {
            ui.set_send_phase(phase);
            ui.set_send_method(method.into());
            ui.set_send_host(host.into());
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn publish_send_details(
    weak: &slint::Weak<Main>,
    state: &Arc<std::sync::Mutex<SendState>>,
    view_key: &Arc<std::sync::Mutex<Option<RequestKey>>>,
    key: &RequestKey,
    serial: u64,
    context: &Arc<AtomicU64>,
    context_generation: u64,
    request_log: String,
    warning_vars: String,
) {
    let (weak, state, view_key, key, context) = (
        weak.clone(),
        state.clone(),
        view_key.clone(),
        key.clone(),
        context.clone(),
    );
    let _ = slint::invoke_from_event_loop(move || {
        if context.load(Ordering::SeqCst) != context_generation {
            return;
        }
        let mut state = state.lock().unwrap();
        let Some(send) = state.sends.get_mut(&key).filter(|send| send.serial == serial) else {
            return;
        };
        send.request_log = request_log.clone();
        send.warning_vars = warning_vars.clone();
        drop(state);
        if *view_key.lock().unwrap() == Some(key)
            && let Some(ui) = weak.upgrade()
        {
            ui.set_request_log(request_log.into());
            ui.set_warning_vars(warning_vars.into());
        }
    });
}

/// Refresh environment lists without reloading the request's unsaved editor values.
fn env_op(ui: &Main, c: &Ctx, op: impl FnOnce(&mut Workspace, usize) -> Option<usize>) {
    let edit = ui.get_env_edit_index().max(0) as usize;
    let changed_project = {
        let mut app = c.app.borrow_mut();
        let project = op(&mut app.ws, edit);
        if let Some(i) = project.filter(|_| app.persist) {
            save(ui, &mut app, i);
        }
        project.map(|i| app.ws.projects[i].id.clone())
    };
    if let Some(project) = changed_project {
        invalidate_project_responses(c, &project);
        reset_request_view(ui, c);
    }
    refresh_envs(ui, &c.app.borrow().ws);
}

fn is_web_url(url: &str) -> bool {
    let url = url.to_ascii_lowercase();
    url.starts_with("http://") || url.starts_with("https://")
}

fn open_url(url: String) {
    // Waiting in a thread reaps the child; a dropped `Child` would stay a zombie until exit.
    std::thread::spawn(move || {
        if let Err(e) = std::process::Command::new("xdg-open").arg(url).status() {
            eprintln!("cannot open the link: {e}");
        }
    });
}

fn wire(ui: &Main, c: &Ctx, settings: Settings) {
    ui.on_filter_edited({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || refresh(&weak.unwrap(), &c, false)
    });

    ui.on_select({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |project, folder, request, operation| {
            let ui = weak.unwrap();
            let sel = Sel {
                project: project as usize,
                folder: usize::try_from(folder).ok(),
                request: usize::try_from(request).ok(),
            };
            let operation = usize::try_from(operation).ok();
            {
                let app = c.app.borrow();
                if !ui.get_testing_draft()
                    && operation.is_none()
                    && app.ws.operation().is_none()
                    && app.ws.sel == Some(sel)
                {
                    let state = ui.global::<ContractState>();
                    if !state.get_draft_only_operation().is_empty() {
                        contract_view::focus_selection(&ui, &c);
                    }
                    state.set_jump_offset(-1);
                    state.set_view(0);
                    return;
                }
            }
            select_tree_row(&ui, &c, sel, operation);
        }
    });
    ui.on_new_case({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            {
                let mut app = c.app.borrow_mut();
                let Some(i) = app.ws.add_case() else { return };
                forget_response_values(&c, &app.ws.projects[i].id);
                save(&ui, &mut app, i);
            }
            refresh(&ui, &c, true);
        }
    });
    ui.on_fill_body({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || fill_body(&weak.unwrap(), &c)
    });
    ui.on_add_contract({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            flush(&ui, &c);
            {
                let mut app = c.app.borrow_mut();
                let Some(i) = app.ws.sel.map(|s| s.project) else { return };
                // The menu offers this only without a contract, so the one refusal left is a draft being there.
                if bind::new_contract(&mut app.ws.projects[i]).is_err() {
                    return;
                }
                app.ws.select_project(i);
                save(&ui, &mut app, i);
            }
            refresh(&ui, &c, true);
        }
    });
    ui.on_preview_docs({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            flush(&ui, &c);
            // A draft is what the user sees, so it is what gets previewed, marked as one; never the older contract.
            let html = {
                let app = c.app.borrow();
                let Some(project) = app.ws.sel.and_then(|s| app.ws.projects.get(s.project)) else {
                    return;
                };
                match (&project.openapi_draft, &project.openapi) {
                    (Some(draft), _) => contract::parse(draft).map(|(doc, _)| openapi_html::render_draft(&doc)),
                    (None, Some(doc)) => Ok(openapi_html::render(doc)),
                    (None, None) => return,
                }
            };
            let error = html
                .and_then(|html| external::open_docs(&html).map_err(|e| e.to_string()))
                .err();
            ui.set_docs_error(error.unwrap_or_default().into());
        }
    });
    // Up/Down in the tree: the row above or below the selected one, in the order shown.
    ui.on_step({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |delta| {
            let ui = weak.unwrap();
            let target = {
                let app = c.app.borrow();
                let mut tree = app.ws.filtered_tree(&ui.get_request_filter());
                // Contract headings are not selectable.
                tree.retain(|t| !matches!(t.kind, Kind::Tag | Kind::Unbound));
                let at = match tree.iter().position(|t| t.selected) {
                    // Up from the first row lands on the pinned project row.
                    Some(0) if delta < 0 => {
                        drop(app);
                        ui.invoke_global_config();
                        return;
                    }
                    // With the project itself open (no row highlighted), Down goes to the first row.
                    None => (delta > 0).then_some(0),
                    Some(at) => usize::try_from(at as i32 + delta).ok(),
                };
                at.and_then(|i| tree.get(i)).map(|t| (t.sel, t.operation))
            };
            let Some((sel, operation)) = target else { return };
            select_tree_row(&ui, &c, sel, operation);
        }
    });
    ui.on_project_activated({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |index| {
            let ui = weak.unwrap();
            if c.app.borrow().ws.sel.map(|s| s.project as i32) == Some(index) {
                return;
            }
            flush(&ui, &c);
            if c.app.borrow_mut().ws.select_project(index.max(0) as usize) {
                ui.set_request_filter("".into());
                refresh(&ui, &c, true);
            }
        }
    });
    ui.on_new_project({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |name| {
            // The prompt only creates on Enter or Create; an empty name creates nothing.
            let name = name.trim();
            if name.is_empty() {
                return;
            }
            let ui = weak.unwrap();
            flush(&ui, &c);
            {
                let mut app = c.app.borrow_mut();
                let i = app.ws.add_project(name);
                if app.persist {
                    save(&ui, &mut app, i);
                }
            }
            refresh(&ui, &c, true);
        }
    });
    ui.on_new_folder({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |name| {
            let name = name.trim();
            if name.is_empty() {
                return;
            }
            let ui = weak.unwrap();
            flush(&ui, &c);
            {
                let mut app = c.app.borrow_mut();
                if let Some(i) = app.ws.add_folder(name) {
                    forget_response_values(&c, &app.ws.projects[i].id);
                    if app.persist {
                        save(&ui, &mut app, i);
                    }
                }
            }
            refresh(&ui, &c, true);
        }
    });
    ui.on_new_request({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |name| {
            let name = name.trim();
            if name.is_empty() {
                return;
            }
            let ui = weak.unwrap();
            flush(&ui, &c);
            {
                let mut app = c.app.borrow_mut();
                if let Some(i) = app.ws.add_request(name) {
                    forget_response_values(&c, &app.ws.projects[i].id);
                    if app.persist {
                        save(&ui, &mut app, i);
                    }
                }
            }
            refresh(&ui, &c, true);
        }
    });
    ui.on_duplicate_request({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |name| {
            let name = name.trim();
            if name.is_empty() {
                return;
            }
            let ui = weak.unwrap();
            flush(&ui, &c);
            {
                let mut app = c.app.borrow_mut();
                if let Some(i) = app.ws.duplicate_request(name) {
                    forget_response_values(&c, &app.ws.projects[i].id);
                    if app.persist {
                        save(&ui, &mut app, i);
                    }
                }
            }
            refresh(&ui, &c, true);
        }
    });
    ui.on_rename({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |name| {
            let ui = weak.unwrap();
            flush(&ui, &c);
            {
                let mut app = c.app.borrow_mut();
                if let Some(i) = app.ws.rename(&name) {
                    forget_response_values(&c, &app.ws.projects[i].id);
                    if app.persist {
                        save(&ui, &mut app, i);
                    }
                }
            }
            refresh(&ui, &c, false);
            reset_request_view(&ui, &c);
        }
    });
    ui.on_rename_project({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |name| {
            let ui = weak.unwrap();
            {
                let mut app = c.app.borrow_mut();
                if let Some(i) = app.ws.rename_project(&name).filter(|_| app.persist) {
                    forget_response_values(&c, &app.ws.projects[i].id);
                    save(&ui, &mut app, i);
                }
            }
            refresh(&ui, &c, false);
        }
    });
    ui.on_delete_project({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            // No flush: the editor holds a node of the project that is about to disappear.
            {
                let mut app = c.app.borrow_mut();
                if !delete_project(&ui, &mut app, &c) {
                    return;
                }
            }
            refresh(&ui, &c, true);
        }
    });
    // Opens the project details; the project itself has no row in the tree.
    ui.on_global_config({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            let Some(project) = c.app.borrow().ws.sel.map(|s| s.project) else {
                return;
            };
            flush(&ui, &c);
            if c.app.borrow_mut().ws.select_project(project) {
                let has_openapi = c
                    .app
                    .borrow()
                    .ws
                    .projects
                    .get(project)
                    .is_some_and(|p| p.openapi.is_some());
                refresh(&ui, &c, true);
                if has_openapi {
                    ui.global::<ContractState>().set_pointer("/info".into());
                    ui.global::<ContractState>().invoke_open(1);
                }
            }
        }
    });
    ui.on_rename_field({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |name| contract_view::rename(&weak.unwrap(), &c, &name)
    });
    contract_view::wire(ui, c);
    openapi_session::wire(ui, c);
    step_view::wire(ui, c);
    ui.on_delete_selected({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            // No flush: the editor holds the node that is about to disappear.
            {
                let mut app = c.app.borrow_mut();
                // An operation's selection is the project itself, which must not go with it.
                if app.ws.operation().is_some() {
                    return;
                }
                if app.ws.sel.is_some_and(|s| s.kind() == Kind::Project) {
                    if !delete_project(&ui, &mut app, &c) {
                        return;
                    }
                } else {
                    let project = app
                        .ws
                        .sel
                        .and_then(|sel| app.ws.projects.get(sel.project))
                        .map(|project| project.id.clone());
                    if let Some(project) = project {
                        invalidate_project_responses(&c, &project);
                    }
                    if let Some(Deleted::Part(i)) = app.ws.delete()
                        && app.persist
                    {
                        save(&ui, &mut app, i);
                    }
                }
            }
            refresh(&ui, &c, true);
        }
    });
    ui.on_env_activated({
        let (weak, c) = (ui.as_weak(), c.clone());
        // Index 0 is "no environment", so the real ones are shifted by one.
        move |i| {
            env_op(&weak.unwrap(), &c, |ws, _| {
                ws.set_active_env(usize::try_from(i - 1).ok())
            })
        }
    });
    ui.on_manage_envs({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || open_envs(&weak.unwrap(), &c)
    });
    ui.on_env_picked({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |i| {
            let ui = weak.unwrap();
            ui.set_env_edit_index(i);
            load_env_text(&ui, &c.app.borrow().ws);
        }
    });
    // Typing only checks the text; nothing is stored until the Save button (`env_save`).
    ui.on_env_edited({
        let weak = ui.as_weak();
        move |text| {
            let ui = weak.unwrap();
            match Environment::parse(&text) {
                Ok(_) => ui.set_env_error_kind(-1),
                Err(e) => show_env_error(&ui, e),
            }
        }
    });
    ui.on_env_save({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |text| {
            let ui = weak.unwrap();
            match Environment::parse(&text) {
                Ok(values) => {
                    let edit = ui.get_env_edit_index().max(0) as usize;
                    let same_values = {
                        let app = c.app.borrow();
                        let project = app.ws.sel.and_then(|s| app.ws.projects.get(s.project));
                        project
                            .and_then(|p| p.environments.get(edit))
                            .is_some_and(|e| e.values == values)
                    };
                    if same_values {
                        // Only comments can differ: save them without cancelling Sends or forgetting responses.
                        let mut app = c.app.borrow_mut();
                        if let Some(i) = app.ws.set_env_values(edit, values, &text).filter(|_| app.persist) {
                            save(&ui, &mut app, i);
                        }
                    } else {
                        env_op(&ui, &c, |ws, edit| ws.set_env_values(edit, values, &text));
                    }
                    // Shows what was saved (re-indented unless it has comments), and clears the unsaved mark.
                    load_env_text(&ui, &c.app.borrow().ws);
                }
                Err(e) => show_env_error(&ui, e),
            }
        }
    });
    ui.on_env_add({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |name| {
            let ui = weak.unwrap();
            env_op(&ui, &c, |ws, _| ws.add_env(&name));
            // The new one is the last, and the active one.
            ui.set_env_edit_index(ui.get_env_names().row_count() as i32 - 1);
            load_env_text(&ui, &c.app.borrow().ws);
        }
    });
    ui.on_env_rename({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |name| env_op(&weak.unwrap(), &c, |ws, i| ws.rename_env(i, &name))
    });
    ui.on_env_delete({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            env_op(&ui, &c, |ws, i| ws.delete_env(i));
            load_env_text(&ui, &c.app.borrow().ws);
        }
    });
    code_host::wire(ui);
    let validation_timer = slint::Timer::default();
    ui.on_validate_body({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_body_validation(Validation::default());
            let weak = weak.clone();
            validation_timer.start(slint::TimerMode::SingleShot, Duration::from_millis(250), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_body_validation(validation::check(&ui.get_body_text(), ui.get_body_type()));
                }
            });
        }
    });
    let var_assist = ui.global::<VarAssist>();
    var_assist.on_matches(|names, text, caret, all| {
        let names: Vec<String> = names.iter().map(String::from).collect();
        list(editor::var_matches(&names, &text, caret.max(0) as usize, all))
    });
    var_assist.on_insert(|text, caret, name| editor::var_insert(&text, caret.max(0) as usize, &name).0.into());
    var_assist.on_insert_caret(|text, caret, name| editor::var_insert(&text, caret.max(0) as usize, &name).1 as i32);
    var_assist.on_caret(|old, new| editor::caret_after_edit(&old, &new) as i32);
    ui.on_transfer_prepare({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |mode| transfer::prepare(&weak.unwrap(), &c, mode)
    });
    ui.on_export_toggled({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |index, on| transfer::toggled(&weak.unwrap(), &c, index, on)
    });
    ui.on_transfer_browse({
        let weak = ui.as_weak();
        move || transfer::browse(&weak.unwrap())
    });
    ui.on_transfer_open_html({
        let weak = ui.as_weak();
        move || transfer::open_html(&weak.unwrap())
    });
    ui.on_transfer_run({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || transfer::run(&weak.unwrap(), &c)
    });
    ui.on_transfer_complete({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |result| transfer::complete(&weak.unwrap(), &c, &result)
    });
    ui.on_kv_edited({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |table, index, row| {
            let t = &c.tables[table as usize];
            if (index as usize) < t.row_count() {
                t.set_row_data(index as usize, row);
                ensure_blank(t);
                show_readiness(&weak.unwrap(), &c);
            }
        }
    });
    ui.on_kv_removed({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |table, index| {
            let t = &c.tables[table as usize];
            if (index as usize) < t.row_count() {
                t.remove(index as usize);
                ensure_blank(t);
                show_readiness(&weak.unwrap(), &c);
            }
        }
    });
    ui.on_path_edited({
        let (weak, c) = (ui.as_weak(), c.clone());
        move |index, value| {
            let t = &c.tables[3];
            if let Some(mut row) = t.row_data(index as usize) {
                row.value = value;
                t.set_row_data(index as usize, row);
                show_readiness(&weak.unwrap(), &c);
            }
        }
    });
    ui.on_preview_url({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            let session = c.openapi_session.borrow();
            let (mut project, mut request, key) = {
                let app = c.app.borrow();
                if let Some(draft) = &session.draft {
                    (draft.project.clone(), draft.project.requests[0].clone(), draft.key())
                } else {
                    let Some((project, _, request)) = app.ws.request_parts() else {
                        return;
                    };
                    let Some(key) = app.ws.sel.and_then(|sel| request_key(&app, sel)) else {
                        return;
                    };
                    (project.clone(), request.clone(), key)
                }
            };
            editor::store(&ui, &c.tables, &c.methods, Node::Request(&mut request));
            let requests = key
                .folder
                .map_or(&mut project.requests, |i| &mut project.folders[i].requests);
            requests[key.request] = request.clone();
            let folders = key.folder.map_or_else(Vec::new, |index| project.folder_chain(index));
            let folders: Vec<_> = folders.into_iter().map(|i| &project.folders[i]).collect();
            session.configure(
                openapi_session::draft_owner(&session, &project),
                &project,
                &folders,
                &mut request,
            );
            let cache = session.draft.as_ref().map_or(&c.responses, |draft| &draft.responses);
            let preview = http::preview_url(&project, &request, cache);
            ui.set_url_preview(preview.url.into());
            ui.set_url_preview_missing(preview.missing.join(", ").into());
            ui.set_url_preview_open(true);
        }
    });
    ui.on_send({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let ui = weak.unwrap();
            if ui.get_sending() || ui.global::<ContractState>().get_view() != 0 {
                return;
            }
            flush(&ui, &c);
            let job = {
                let session = c.openapi_session.borrow();
                let app = c.app.borrow();
                if let Some(draft) = &session.draft {
                    let project = &draft.project;
                    let mut request = project.requests[0].clone();
                    let remote = session.configure(
                        openapi_session::draft_owner(&session, project),
                        project,
                        &[],
                        &mut request,
                    );
                    Some((
                        draft.key(),
                        project.clone(),
                        vec![],
                        request,
                        draft.responses.clone(),
                        remote,
                        true,
                    ))
                } else {
                    app.ws.sel.and_then(|sel| {
                        let key = request_key(&app, sel)?;
                        let (project, folders, saved) = app.ws.request_parts()?;
                        let mut request = saved.clone();
                        let remote = session.configure(&project.id, project, &folders, &mut request);
                        // Dependency refreshes use the saved definition and its own credentials.
                        let cache_response = request == *saved;
                        Some((
                            key,
                            project.clone(),
                            folders.into_iter().cloned().collect::<Vec<Folder>>(),
                            request,
                            c.responses.clone(),
                            remote,
                            cache_response,
                        ))
                    })
                }
            };
            let Some((key, project, folders, request, responses, remote, cache_for_chaining)) = job else {
                return;
            };
            // It was about the response this Send replaces.
            ui.set_open_error("".into());
            let cache_epoch = project_cache_epoch(&c, &project.id);
            let cache_generation = cache_epoch.load(Ordering::SeqCst);
            let epoch = cache_epoch.clone();
            let (serial, context, context_generation, cancel) = {
                let mut state = c.send_state.lock().unwrap();
                if state.sends.contains_key(&key) {
                    return;
                }
                state.next_send = state.next_send.wrapping_add(1);
                let serial = state.next_send;
                let context = Arc::new(AtomicU64::new(0));
                let cancel = http::CancelHandle::default();
                let context_generation = context.load(Ordering::SeqCst);
                state.sends.insert(
                    key.clone(),
                    ActiveSend {
                        serial,
                        started: Instant::now(),
                        phase: 1,
                        method: String::new(),
                        host: String::new(),
                        request_log: String::new(),
                        warning_vars: String::new(),
                        context: context.clone(),
                        cancel: cancel.clone(),
                    },
                );
                (serial, context, context_generation, cancel)
            };
            let (weak, view_generation, dialogs, state, view_key) = (
                weak.clone(),
                c.generation.clone(),
                c.dialogs.clone(),
                c.send_state.clone(),
                c.view_key.clone(),
            );
            let started_view = view_generation.load(Ordering::SeqCst);
            render_request_view(&ui, &c);
            // Blocking work stays off the UI thread; the result comes back through the event loop.
            std::thread::spawn(move || {
                let responses = responses
                    .for_send(cache_epoch, cache_generation)
                    .for_send_with(context.clone(), context_generation);
                let result = chain::prepare_interactive_with_cancel(
                    &project,
                    &folders.iter().collect::<Vec<_>>(),
                    &request,
                    &responses,
                    &mut |spec| {
                        publish_send_phase(
                            &weak,
                            &state,
                            &view_key,
                            &key,
                            serial,
                            &context,
                            context_generation,
                            2,
                            String::new(),
                            String::new(),
                        );
                        dialogs.ask(&weak, &view_generation, started_view, &project.id, spec.clone(), false)
                    },
                    &mut |prepared| {
                        if context.load(Ordering::SeqCst) != context_generation {
                            return Err(Error::Cancelled);
                        }
                        if let http::Payload::File(path) = &prepared.payload {
                            publish_send_phase(
                                &weak,
                                &state,
                                &view_key,
                                &key,
                                serial,
                                &context,
                                context_generation,
                                3,
                                String::new(),
                                String::new(),
                            );
                            dialogs.ask(
                                &weak,
                                &view_generation,
                                started_view,
                                &project.id,
                                fastapiclient_core::resolve::Prompt {
                                    label: path.display().to_string(),
                                    description: prepared.host(),
                                    default: String::new(),
                                },
                                true,
                            )?;
                        }
                        if context.load(Ordering::SeqCst) != context_generation {
                            return Err(Error::Cancelled);
                        }
                        publish_send_phase(
                            &weak,
                            &state,
                            &view_key,
                            &key,
                            serial,
                            &context,
                            context_generation,
                            4,
                            prepared.method.clone(),
                            prepared.host(),
                        );
                        Ok(())
                    },
                    &mut || {
                        publish_send_phase(
                            &weak,
                            &state,
                            &view_key,
                            &key,
                            serial,
                            &context,
                            context_generation,
                            1,
                            String::new(),
                            String::new(),
                        )
                    },
                    &cancel,
                )
                .and_then(|prepared| {
                    let (log, missing) = (http::request_log(&prepared), prepared.missing.join(", "));
                    publish_send_details(
                        &weak,
                        &state,
                        &view_key,
                        &key,
                        serial,
                        &context,
                        context_generation,
                        log,
                        missing,
                    );
                    responses.invalidate(&project, &request.name)?;
                    http::send_cancellable_at_remote(prepared, &cancel, remote.as_deref())
                })
                .inspect(|r| {
                    // Names can repeat: only the request `$response` would fetch may own the cached value.
                    if cache_for_chaining && project.owns_response_name(&request) {
                        responses.store(&project, &request.name, r);
                    }
                });
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(ui) = weak.upgrade() else { return };
                    if context.load(Ordering::SeqCst) != context_generation {
                        return;
                    }
                    let mut state = state.lock().unwrap();
                    let Some(send) = state.sends.remove(&key).filter(|send| send.serial == serial) else {
                        return;
                    };
                    // A `Cancelled` that reaches here is either a dismissed prompt (nothing was sent, so the earlier
                    // response stays) or an edit that moved the project on while this ran, which must be said.
                    let result = match result {
                        Err(Error::Cancelled) if epoch.load(Ordering::SeqCst) != cache_generation => {
                            Err(Error::ProjectChanged)
                        }
                        other => other,
                    };
                    if !matches!(result, Err(Error::Cancelled)) {
                        cache_response(&mut state, key.clone(), result, send.request_log, send.warning_vars);
                    }
                    if *view_key.lock().unwrap() == Some(key.clone()) {
                        render_request_key(&ui, &mut state, &key);
                    }
                });
            });
        }
    });
    ui.on_send_prompt_reply({
        let c = c.clone();
        move |accepted, text| {
            c.dialogs
                .reply(c.generation.load(Ordering::SeqCst), accepted.then(|| text.to_string()))
        }
    });
    ui.on_cancel_send({
        let (weak, c) = (ui.as_weak(), c.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let key = c.view_key.lock().unwrap().clone();
            let send = key
                .as_ref()
                .and_then(|key| c.send_state.lock().unwrap().sends.remove(key));
            if let Some(send) = send {
                send.context.fetch_add(1, Ordering::SeqCst);
                send.cancel.cancel();
                c.dialogs.cancel();
                if matches!(ui.get_prompt_kind(), 8 | 9) {
                    ui.set_prompt_open(false);
                }
                render_request_view(&ui, &c);
            }
        }
    });
    ui.on_send_confirmed({
        let c = c.clone();
        move || {
            c.dialogs
                .reply(c.generation.load(Ordering::SeqCst), Some(String::new()))
        }
    });
    ui.on_find(|hay, needle, from, backward| {
        fastapiclient_core::find::find(&hay, &needle, from.max(0) as usize, backward)
            .map(|f| Found {
                start: f.start as i32,
                end: f.end as i32,
                index: f.index as i32,
                total: f.total as i32,
            })
            .unwrap_or_default()
    });
    ui.on_open_external({
        let weak = ui.as_weak();
        move |text| {
            let error = external::open_external(&text)
                .err()
                .map_or_else(String::new, |e| e.to_string());
            if let Some(ui) = weak.upgrade() {
                ui.set_open_error(error.into());
            }
        }
    });
    ui.on_open_website(|| open_url(env!("CARGO_PKG_REPOSITORY").into()));
    // A description comes from whoever wrote the contract: only web pages, never `file:` or another handler.
    ui.on_open_link(|url| {
        if is_web_url(&url) {
            open_url(url.into());
        }
    });
    let settings = Rc::new(RefCell::new(settings));
    // Saved as soon as it changes: a killed session would otherwise lose the choice.
    ui.on_theme_changed({
        let (weak, c, settings) = (ui.as_weak(), c.clone(), settings.clone());
        move |i| {
            let theme = THEMES.get(i as usize).copied().unwrap_or_default();
            let mut s = settings.borrow_mut();
            // Also fires once at start-up; saving then would rewrite the file for nothing.
            if s.theme != theme && c.app.borrow().persist {
                s.theme = theme.into();
                if let Some(ui) = weak.upgrade() {
                    save_settings(&ui, &s);
                }
            }
        }
    });
    // The language applies at once and is saved like the theme.
    ui.on_language_changed({
        let (weak, c, settings) = (ui.as_weak(), c.clone(), settings.clone());
        move |i| {
            let code = LANGUAGES.get(i as usize).copied().unwrap_or("");
            {
                let mut s = settings.borrow_mut();
                if s.language != code && c.app.borrow().persist {
                    s.language = code.into();
                    if let Some(ui) = weak.upgrade() {
                        save_settings(&ui, &s);
                    }
                }
            }
            let chosen = Settings {
                language: code.into(),
                ..Settings::default()
            };
            // An unbundled system locale returns Err and would keep the old language; fall back to the source strings.
            let _ = slint::select_bundled_translation(&language(&chosen))
                .or_else(|_| slint::select_bundled_translation(""));
            // Text built in Rust (the environment list) is still in the old language until it is built again.
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &c, false);
            }
        }
    });
    ui.on_indent_spaces_changed({
        let (weak, c, settings) = (ui.as_weak(), c.clone(), settings.clone());
        move |spaces| {
            let spaces = if spaces == 2 { 2 } else { 4 };
            if let Some(ui) = weak.upgrade() {
                ui.set_indent_spaces(spaces);
            }
            let mut settings = settings.borrow_mut();
            if settings.indent_spaces != spaces as u8 && c.app.borrow().persist {
                settings.indent_spaces = spaces as u8;
                if let Some(ui) = weak.upgrade() {
                    save_settings(&ui, &settings);
                }
            }
        }
    });
    // Window size and selection are remembered for the next start.
    ui.window().on_close_requested({
        let (weak, c, settings) = (ui.as_weak(), c.clone(), settings.clone());
        move || {
            c.generation.fetch_add(1, Ordering::SeqCst);
            c.dialogs.cancel();
            if let Some(ui) = weak.upgrade() {
                clear_live_progress(&ui, &c);
                if matches!(ui.get_prompt_kind(), 8 | 9) {
                    ui.set_prompt_open(false);
                }
                flush(&ui, &c);
                let app = c.app.borrow();
                if !app.dirty.is_empty() {
                    return slint::CloseRequestResponse::KeepWindowShown;
                }
                if app.persist {
                    let mut settings = settings.borrow_mut();
                    settings.maximized = ui.window().is_maximized();
                    if let Some((w, h, x, y)) = instance::normal_geometry(ui.window()) {
                        (settings.width, settings.height, settings.x, settings.y) = (w, h, Some(x), Some(y));
                    }
                    let sel = app.ws.sel;
                    settings.last_project = sel
                        .and_then(|s| app.ws.projects.get(s.project))
                        .map(|p| p.id.clone())
                        .unwrap_or_default();
                    (settings.last_folder, settings.last_request) =
                        (sel.and_then(|s| s.folder), sel.and_then(|s| s.request));
                    settings.auto_beautify = ui.get_auto_beautify();
                    settings.indent_spaces = if ui.get_indent_spaces() == 2 { 2 } else { 4 };
                    settings.sidebar_width = ui.get_sidebar_width();
                    settings.request_split = ui.get_request_split();
                    settings.source_findings_height = ui.get_source_findings_height();
                    settings.theme = THEMES
                        .get(ui.get_color_scheme_index() as usize)
                        .copied()
                        .unwrap_or_default()
                        .into();
                    settings.language = LANGUAGES
                        .get(ui.get_language_index() as usize)
                        .copied()
                        .unwrap_or_default()
                        .into();
                    // The window is closing, so stderr is all that is left; a size or selection is not worth blocking it.
                    if let Err(e) = settings.save() {
                        eprintln!("cannot save settings: {e}");
                    }
                }
            }
            slint::CloseRequestResponse::HideWindow
        }
    });
    {
        let s = settings.borrow();
        instance::place(ui.window(), (s.width, s.height), s.x.zip(s.y), s.maximized);
    }
}

fn show_response(ui: &Main, r: &Response) {
    ui.set_status(r.status.into());
    ui.set_reason(r.reason.clone().into());
    ui.set_time_ms(r.elapsed.as_millis().min(i32::MAX as u128) as i32);
    ui.set_size_bytes(r.body.len() as i32);
    ui.set_truncated(r.truncated);
    let body = String::from_utf8_lossy(&r.body);
    let content_type = r
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_str())
        .unwrap_or("");
    ui.set_has_response(true);
    highlight::response(ui, &body, content_type);
    let headers: Vec<String> = r.headers.iter().map(|(k, v)| format!("{k}: {v}")).collect();
    ui.set_response_headers(headers.join("\n").into());
    ui.set_has_response(true);
}

/// Only the kind and the raw detail go to the UI; the wording is `Tr.error` in main.slint.
fn show_error(ui: &Main, e: Error) {
    // `extra` is the name of the request a `$response` needed.
    let (kind, detail, extra) = match e {
        Error::Cancelled => return,
        Error::ProjectChanged => (10, String::new(), String::new()),
        Error::NeedsInput => (11, String::new(), String::new()),
        Error::Url => (0, String::new(), String::new()),
        Error::Method => (1, String::new(), String::new()),
        Error::Header(h) => (2, h, String::new()),
        Error::BodyFile(d) => (3, d, String::new()),
        Error::OAuthPending => (4, String::new(), String::new()),
        Error::OpenApiUnsupported => (12, String::new(), String::new()),
        Error::OpenApiValues => (13, String::new(), String::new()),
        Error::Network(d) => (5, d, String::new()),
        Error::Dependency(name, d) => (6, d, name),
        Error::DependencyJson(name) => (8, String::new(), name),
        Error::CacheLimit => (9, String::new(), String::new()),
        Error::Cycle(name) => (7, String::new(), name),
    };
    ui.set_error_kind(kind);
    ui.set_error_detail(detail.into());
    ui.set_error_extra(extra.into());
}

/// `settings.theme` for each entry of the Appearance list: system, light, dark.
const THEMES: [&str; 3] = ["", "light", "dark"];

/// The Appearance list index of a `settings.theme` value; anything unknown follows the system.
fn theme_index(theme: &str) -> i32 {
    THEMES.iter().position(|t| *t == theme).unwrap_or(0) as i32
}

/// `settings.language` for each entry of the Language list: the system's, English, Português.
const LANGUAGES: [&str; 3] = ["", "en", "pt_BR"];

/// `settings.language`, or the system locale (`LC_ALL`/`LC_MESSAGES`/`LANGUAGE`/`LANG`, minus `.UTF-8`).
fn language(settings: &Settings) -> String {
    if !settings.language.is_empty() {
        return settings.language.clone();
    }
    ["LC_ALL", "LC_MESSAGES", "LANGUAGE", "LANG"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|v| !v.is_empty())
        .map(|v| v.split(['.', ':']).next().unwrap_or("").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_and_their_indexes_agree() {
        for (i, t) in THEMES.iter().enumerate() {
            assert_eq!(theme_index(t), i as i32);
        }
        assert_eq!(theme_index("bogus"), 0);
    }
}
