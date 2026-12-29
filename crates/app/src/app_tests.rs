use super::*;
use std::sync::mpsc::Receiver;

// Slint has one process-wide event-loop proxy: share the response test's deterministic queue.
pub fn send_and_filter(events: &Receiver<Box<dyn FnOnce() + Send>>) {
    let ui = Main::new().unwrap();
    let c = Ctx {
        app: Rc::new(RefCell::new(App {
            ws: fixtures::workspace(2),
            persist: false,
            dirty: HashSet::new(),
        })),
        tables: std::array::from_fn(|_| Rc::new(VecModel::default())),
        methods: Rc::new(VecModel::default()),
        tree: Rc::new(VecModel::default()),
        export_rows: Rc::new(VecModel::default()),
        generation: Arc::default(),
        responses: Arc::default(),
        dialogs: Arc::default(),
        progress_timer: Rc::new(RefCell::new(slint::Timer::default())),
        send_state: Arc::default(),
        view_key: Arc::default(),
        cache_epochs: Arc::default(),
        openapi_session: Rc::default(),
    };
    ui.set_tree_rows(c.tree.clone().into());
    wire(&ui, &c, Settings::default());
    refresh(&ui, &c, true);
    ui.set_body_text("unsaved body".into());
    let selected = c.app.borrow().ws.sel;
    let generation = c.generation.load(Ordering::SeqCst);
    ui.set_request_filter("no match".into());
    ui.invoke_filter_edited();
    assert_eq!(c.tree.row_count(), 0);
    assert_eq!(c.app.borrow().ws.sel, selected);
    assert_eq!(ui.get_body_text(), "unsaved body");
    assert_eq!(c.generation.load(Ordering::SeqCst), generation);
    ui.set_request_filter("request 3".into());
    ui.invoke_filter_edited();
    assert_eq!(c.tree.row_count(), 2);
    ui.invoke_step(1); // hidden selection -> first visible row (folder)
    ui.invoke_step(1); // visible request
    assert_eq!(ui.get_selected_name(), "Request 3");
    ui.set_request_filter("".into());
    ui.invoke_filter_edited();
    assert!(c.tree.row_count() > 2);
    ui.set_request_filter("request".into());
    ui.invoke_project_activated(1);
    assert!(ui.get_request_filter().is_empty());
    assert_eq!(c.tree.row_count(), 1);

    native_transfer(&ui, &c, events);
    creation(&ui, &c);
    contract_drafts(&ui, &c);
    operation_tabs(&ui, &c, events);
    docs_editing(&ui, &c);
    docs_detail_editing(&ui, &c);
    docs_response_references(&ui, &c);
    openapi_workspace(&ui, &c, events);
    remote_follows_project(&ui, &c);
    case_values(&ui, &c);
    contract_steps(&ui, &c);
    contract_body(&ui, &c);
    save_recovery(&ui, &c);
    deletion_failures(&ui, &c);
    failed_manual_refresh(&ui, &c, events);
    environment_changes(&ui, &c, events);

    let mut project = Project::new("Prompts");
    project.requests = vec![
        fastapiclient_core::model::Request {
            name: "Upload".into(),
            url: "{{ $prompt('Host', '', 'http://localhost:9') }}/upload".into(),
            body: Body::File("{{ $prompt('Path') }}".into()),
            ..Default::default()
        },
        fastapiclient_core::model::Request::default(),
    ];
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    c.app.borrow_mut().ws.select(Sel {
        project: 0,
        folder: None,
        request: Some(0),
    });
    refresh(&ui, &c, true);
    assert!(!ui.get_prompt_open(), "editing must never prompt");
    let pump = |done: &dyn Fn() -> bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !done() {
            events
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("Send worker event")();
        }
    };
    let pump_send_done = |key: &RequestKey| {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while c.send_state.lock().unwrap().sends.contains_key(key) {
            events
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("cancelled Send completion")();
        }
    };
    ui.invoke_send();
    pump(&|| ui.get_prompt_open());
    assert_eq!(ui.get_prompt_kind(), 9);
    assert_eq!(ui.get_send_prompt_title(), "Host");
    assert_eq!(ui.get_prompt_text(), "http://localhost:9");
    ui.set_prompt_open(false);
    ui.invoke_send_prompt_reply(true, "http://localhost:9".into());
    pump(&|| ui.get_prompt_open());
    assert_eq!(ui.get_send_prompt_title(), "Path");
    ui.set_prompt_open(false);
    ui.invoke_send_prompt_reply(true, "/tmp/example-body".into());
    pump(&|| ui.get_prompt_open());
    assert_eq!(ui.get_prompt_kind(), 8);
    assert_eq!(ui.get_send_file_path(), "/tmp/example-body");
    assert_eq!(ui.get_send_file_host(), "localhost:9");
    ui.set_prompt_open(false);
    ui.invoke_send_prompt_reply(false, "".into());
    pump(&|| !ui.get_sending());
    assert_eq!(ui.get_error_kind(), -1);

    ui.invoke_send();
    pump(&|| ui.get_prompt_open());
    assert_eq!(ui.get_send_prompt_title(), "Host", "new Send must forget answers");
    ui.invoke_select(0, -1, 1, -1);
    assert!(!ui.get_prompt_open());
    assert!(!ui.get_sending());
    ui.invoke_send_prompt_reply(true, "stale".into());
    let first = RequestKey {
        project: c.app.borrow().ws.projects[0].id.clone(),
        folder: None,
        request: 0,
    };
    pump_send_done(&first);
    assert_eq!(ui.get_error_kind(), -1);

    // A prompt publication already queued when selection changes must never open its dialog.
    ui.invoke_select(0, -1, 0, -1);
    ui.invoke_send();
    let queued = events.recv_timeout(Duration::from_secs(10)).expect("queued prompt");
    ui.invoke_select(0, -1, 1, -1);
    queued();
    pump_send_done(&first);
    assert!(!ui.get_prompt_open());
    assert_eq!(ui.get_error_kind(), -1);

    ui.invoke_select(0, -1, 0, -1);
    assert_eq!(
        ui.get_error_kind(),
        11,
        "a question that was never shown must be reported"
    );
    ui.invoke_send();
    for _ in 0..2 {
        events
            .recv_timeout(Duration::from_secs(10))
            .expect("preparing and prompt phases")();
    }
    let queued = events.recv_timeout(Duration::from_secs(10)).expect("queued prompt");
    ui.invoke_cancel_send();
    queued();
    assert!(!ui.get_prompt_open());
    assert!(!ui.get_sending());
    events
        .recv_timeout(Duration::from_secs(10))
        .expect("cancelled send completion")();

    ui.invoke_send();
    pump(&|| ui.get_prompt_open());
    let generation = c.generation.load(Ordering::SeqCst);
    ui.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert!(c.generation.load(Ordering::SeqCst) > generation);
    assert!(c.send_state.lock().unwrap().sends.is_empty());
    url_preview_uses_unsaved_editor_without_flushing();
}

fn url_preview_uses_unsaved_editor_without_flushing() {
    let ui = Main::new().unwrap();
    let mut project = Project::new("Preview");
    project.environments.push(Environment {
        name: "local".into(),
        values: serde_json::json!({ "host": "https://preview.example" }),
        ..Default::default()
    });
    project.active_env = "local".into();
    project.requests.push(fastapiclient_core::model::Request {
        name: "Draft".into(),
        url: "http://stored.example".into(),
        ..Default::default()
    });
    let project_snapshot = project.clone();
    let mut ws = Workspace::new(vec![project]);
    ws.sel = Some(Sel {
        project: 0,
        folder: None,
        request: Some(0),
    });
    let c = Ctx {
        app: Rc::new(RefCell::new(App {
            ws,
            persist: false,
            dirty: HashSet::new(),
        })),
        tables: std::array::from_fn(|_| Rc::new(VecModel::default())),
        methods: Rc::new(VecModel::default()),
        tree: Rc::new(VecModel::default()),
        export_rows: Rc::new(VecModel::default()),
        generation: Arc::default(),
        responses: Arc::default(),
        dialogs: Arc::default(),
        progress_timer: Rc::new(RefCell::new(slint::Timer::default())),
        send_state: Arc::default(),
        view_key: Arc::default(),
        cache_epochs: Arc::default(),
        openapi_session: Rc::default(),
    };
    ui.set_tree_rows(c.tree.clone().into());
    wire(&ui, &c, Settings::default());
    refresh(&ui, &c, true);
    let cached_response = Response {
        status: 200,
        reason: "OK".into(),
        headers: vec![],
        body: br#"{"token":"kept"}"#.to_vec(),
        truncated: false,
        elapsed: Duration::ZERO,
    };
    assert!(c.responses.store(&project_snapshot, "Cached", &cached_response));

    let generation = c.generation.load(Ordering::SeqCst);
    ui.set_url("{{host}}/draft".into());
    c.tables[0].set_row_data(
        0,
        KeyValueRow {
            enabled: true,
            key: "q".into(),
            value: "draft value".into(),
            description: "".into(),
        },
    );
    ui.invoke_preview_url();

    assert!(ui.get_url_preview_open());
    assert_eq!(ui.get_url_preview(), "https://preview.example/draft?q=draft%20value");
    let app = c.app.borrow();
    let request = &app.ws.projects[0].requests[0];
    assert_eq!(request.url, "http://stored.example");
    assert!(request.query.is_empty());
    assert!(app.dirty.is_empty());
    drop(app);
    assert_eq!(c.generation.load(Ordering::SeqCst), generation);
    assert!(c.send_state.lock().unwrap().sends.is_empty());
    assert!(!ui.get_prompt_open());
    assert!(matches!(
        c.responses.lookup(&project_snapshot, "$response('Cached', '$.token')", true),
        fastapiclient_core::chain::Lookup::Value(value) if value == "kept"
    ));
}

pub fn request_switch_keeps_responses(events: &Receiver<Box<dyn FnOnce() + Send>>) {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::mpsc,
    };

    let ui = Main::new().unwrap();
    let c = Ctx {
        app: Rc::new(RefCell::new(App {
            ws: Workspace::new(vec![]),
            persist: false,
            dirty: HashSet::new(),
        })),
        tables: std::array::from_fn(|_| Rc::new(VecModel::default())),
        methods: Rc::new(VecModel::default()),
        tree: Rc::new(VecModel::default()),
        export_rows: Rc::new(VecModel::default()),
        generation: Arc::default(),
        responses: Arc::default(),
        dialogs: Arc::default(),
        progress_timer: Rc::new(RefCell::new(slint::Timer::default())),
        send_state: Arc::default(),
        view_key: Arc::default(),
        cache_epochs: Arc::default(),
        openapi_session: Rc::default(),
    };
    wire(&ui, &c, Settings::default());

    let start_server = |body: &'static str| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (started, accepted) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            socket.read_exact(&mut [0; 1]).unwrap();
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).unwrap();
        });
        (format!("http://{address}"), accepted, release, worker)
    };
    let (url_a, accepted_a, release_a, server_a) = start_server(r#"{"id":"A"}"#);
    let (url_b, accepted_b, release_b, server_b) = start_server(r#"{"id":"B"}"#);
    let mut project = Project::new("History");
    project.environments = vec![Environment {
        name: "Local".into(),
        values: serde_json::json!({"host":"localhost"}),
        ..Default::default()
    }];
    project.active_env = "Local".into();
    project.requests = [url_a, url_b]
        .into_iter()
        .map(|url| fastapiclient_core::model::Request {
            name: "Same name".into(),
            url,
            ..Default::default()
        })
        .collect();
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    c.app.borrow_mut().ws.select(Sel {
        project: 0,
        folder: None,
        request: Some(0),
    });
    refresh(&ui, &c, true);
    let key_a = RequestKey {
        project: c.app.borrow().ws.projects[0].id.clone(),
        folder: None,
        request: 0,
    };
    let key_b = RequestKey {
        request: 1,
        ..key_a.clone()
    };

    ui.invoke_send();
    accepted_a
        .recv_timeout(Duration::from_secs(10))
        .expect("request A started");
    ui.invoke_select(0, -1, 1, -1);
    ui.invoke_send();
    accepted_b
        .recv_timeout(Duration::from_secs(10))
        .expect("request B started concurrently");
    release_b.send(()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while c.send_state.lock().unwrap().sends.contains_key(&key_b) {
        events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("request B completion")();
    }
    assert!(ui.get_has_response());
    assert!(ui.get_response_body().contains("B"));

    ui.invoke_select(0, -1, 0, -1);
    assert!(ui.get_sending(), "returning to A restores its active Send");
    release_a.send(()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while c.send_state.lock().unwrap().sends.contains_key(&key_a) {
        events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("request A completion")();
    }
    assert!(ui.get_has_response());
    assert!(ui.get_response_body().contains("A"));

    ui.invoke_select(0, -1, 1, -1);
    assert!(ui.get_has_response());
    assert!(ui.get_response_body().contains("B"));
    ui.invoke_env_activated(0);
    assert!(
        !ui.get_has_response(),
        "changing environments invalidates saved responses"
    );
    ui.invoke_env_activated(1);
    assert!(
        !ui.get_has_response(),
        "switching back does not revive an invalidated response"
    );
    ui.set_url("http://changed.example/".into());
    flush(&ui, &c);
    assert!(
        !ui.get_has_response(),
        "editing a request invalidates its saved response"
    );
    server_a.join().unwrap();
    server_b.join().unwrap();

    // A Send that needs a slow dependency, while the user does other things.
    let (url_token, accepted_token, release_token, server_token) = start_server(r#"{"id":"T"}"#);
    let request = |name: &str, url: &str| fastapiclient_core::model::Request {
        name: name.into(),
        url: url.into(),
        ..Default::default()
    };
    let mut project = Project::new("Background");
    project.requests = vec![
        request("Needs", "http://localhost:9/{{ $response('Token', '$.id') }}"),
        request("Token", &url_token),
        request("Other", "http://localhost:9"),
    ];
    let needs = RequestKey {
        project: project.id.clone(),
        folder: None,
        request: 0,
    };
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    ui.invoke_select(0, -1, 0, -1);
    ui.invoke_send();
    accepted_token
        .recv_timeout(Duration::from_secs(10))
        .expect("dependency started");
    ui.invoke_new_request("Added".into());
    assert!(
        c.send_state.lock().unwrap().sends.contains_key(&needs),
        "creating a request cancelled a running Send"
    );
    ui.invoke_select(0, -1, 2, -1);
    ui.set_url("http://localhost:9/edited".into());
    flush(&ui, &c);
    release_token.send(()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while c.send_state.lock().unwrap().sends.contains_key(&needs) {
        events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("stopped Send completion")();
    }
    server_token.join().unwrap();
    assert_eq!(ui.get_error_kind(), -1, "another request's outcome was shown here");
    ui.invoke_select(0, -1, 0, -1);
    assert_eq!(ui.get_error_kind(), 10, "the stopped Send was not reported");
    assert!(!ui.get_has_response());
    ui.invoke_new_folder("Later".into());
    ui.invoke_select(0, -1, 0, -1);
    assert_eq!(
        ui.get_error_kind(),
        10,
        "creating a folder forgot the request's outcome"
    );

    ui.set_transfer_include(true);
    ui.invoke_transfer_prepare(0);
    assert!(
        !ui.get_transfer_include(),
        "an export carried over the choice to include secrets"
    );

    let editing = ui.global::<crate::CodeEditing>();
    let editor = ui.global::<crate::EditorHost>();
    // How many changes the person made to a slot's text: undo that does something counts as one.
    let edits = |slot| editing.get_edits().row_data(slot).unwrap_or(0);
    let undo = |slot: i32| editor.invoke_key(slot, "z".into(), true, false, false);
    editor.invoke_typed(0, "x".into());
    let typed = edits(0);
    undo(0);
    assert_eq!(edits(0), typed + 1, "typing cannot be undone");
    editor.invoke_typed(0, "x".into());
    ui.invoke_select(0, -1, 2, -1);
    let before = edits(0);
    undo(0);
    assert_eq!(edits(0), before, "undo carried over to another request");
    editor.invoke_typed(2, "x".into());
    ui.invoke_manage_envs();
    let before = edits(2);
    undo(2);
    assert_eq!(edits(2), before, "undo carried over to another environment");
}

fn environment_changes(ui: &Main, c: &Ctx, events: &Receiver<Box<dyn FnOnce() + Send>>) {
    use fastapiclient_core::model::{Environment, Request};
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::mpsc,
    };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut project = Project::new("Environments");
    project.environments = ["Development", "Production"]
        .map(|name| Environment {
            name: name.into(),
            values: serde_json::json!({"host":"unused"}),
            ..Default::default()
        })
        .into();
    project.active_env = "Development".into();
    project.requests.push(Request {
        name: "Read".into(),
        url: format!("http://{}", listener.local_addr().unwrap()),
        ..Request::default()
    });
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    c.app.borrow_mut().ws.select(Sel {
        project: 0,
        folder: None,
        request: Some(0),
    });
    refresh(ui, c, true);
    let (accepted, ready) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.read_exact(&mut [0; 1]).unwrap();
        accepted.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(10)).unwrap();
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
    });
    ui.invoke_send();
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
    events.recv_timeout(Duration::from_secs(10)).expect("request log")();
    ui.set_url("unsaved request draft".into());
    let started = c.generation.load(Ordering::SeqCst);
    ui.invoke_env_activated(2);
    assert!(c.generation.load(Ordering::SeqCst) > started);
    assert!(!ui.get_sending());
    assert!(ui.get_request_log().is_empty());
    assert_eq!(ui.get_url(), "unsaved request draft");
    release.send(()).unwrap();
    worker.join().unwrap();
    events
        .recv_timeout(Duration::from_secs(10))
        .expect("cancelled response")();
    assert!(!ui.get_has_response(), "old environment's response was published");

    // A comment changes no value: nothing is cancelled or forgotten, and the comment is kept.
    let values = c.app.borrow().ws.projects[0].environments[1].values.clone();
    let commented = format!("// note\n{values}");
    ui.set_has_response(true);
    let started = c.generation.load(Ordering::SeqCst);
    ui.set_env_edit_index(1);
    ui.invoke_env_save(commented.as_str().into());
    assert_eq!(c.generation.load(Ordering::SeqCst), started);
    assert!(ui.get_has_response());
    assert_eq!(ui.get_env_text(), commented.as_str());

    ui.set_has_response(true);
    let started = c.generation.load(Ordering::SeqCst);
    ui.set_env_edit_index(1);
    ui.invoke_env_save(r#"{"host":"changed"}"#.into());
    assert!(c.generation.load(Ordering::SeqCst) > started);
    assert!(!ui.get_has_response());
    assert_eq!(ui.get_url(), "unsaved request draft");
    let started = c.generation.load(Ordering::SeqCst);
    ui.invoke_env_activated(2);
    assert_eq!(
        c.generation.load(Ordering::SeqCst),
        started,
        "unchanged environment cancelled Send"
    );
}

fn failed_manual_refresh(ui: &Main, c: &Ctx, events: &Receiver<Box<dyn FnOnce() + Send>>) {
    use fastapiclient_core::chain::Lookup;
    use std::{io::Read, net::TcpListener};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut project = Project::new("Refresh");
    project.requests.push(fastapiclient_core::model::Request {
        name: "Token".into(),
        url: format!("http://{}", listener.local_addr().unwrap()),
        ..Default::default()
    });
    project.requests.push(project.requests[0].clone());
    let response = Response {
        status: 200,
        reason: "OK".into(),
        headers: vec![],
        body: br#"{"access_token":"old"}"#.to_vec(),
        truncated: false,
        elapsed: Duration::ZERO,
    };
    c.responses.store(&project, "Token", &response);
    c.responses.store(&project, "Other", &response);
    c.app.borrow_mut().ws = Workspace::new(vec![project.clone()]);
    c.app.borrow_mut().ws.select(Sel {
        project: 0,
        folder: None,
        request: Some(1),
    });
    refresh(ui, c, true);
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let _ = socket.read(&mut [0; 1]);
        // Close without an HTTP response to exercise a network failure, rather than a non-2xx answer.
    });
    ui.invoke_send();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while ui.get_sending() {
        events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("manual refresh completion")();
    }
    server.join().unwrap();
    assert!(!ui.get_has_response());
    assert_ne!(ui.get_error_kind(), -1);
    assert!(matches!(
        c.responses.lookup(&project, "$response('Token', '$.access_token')", true),
        Lookup::Value(value) if value == "old"
    ));
    c.app.borrow_mut().ws.select(Sel {
        project: 0,
        folder: None,
        request: Some(0),
    });
    refresh(ui, c, true);
    ui.invoke_send();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while ui.get_sending() {
        events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("owner refresh completion")();
    }
    assert_ne!(ui.get_error_kind(), -1);
    assert!(matches!(
        c.responses
            .lookup(&project, "$response('Token', '$.access_token')", true),
        Lookup::Stale(_)
    ));
    assert!(matches!(
        c.responses.lookup(&project, "$response('Other', '$.access_token')", true),
        Lookup::Value(value) if value == "old"
    ));
}

fn native_transfer(ui: &Main, c: &Ctx, events: &Receiver<Box<dyn FnOnce() + Send>>) {
    let dir = std::env::temp_dir().join(format!("fac-native-{}", fastapiclient_core::model::new_id()));
    std::fs::create_dir(&dir).unwrap();
    let original = std::mem::replace(&mut c.app.borrow_mut().ws, Workspace::new(vec![Project::new("Backup")]));
    refresh(ui, c, true);
    ui.invoke_transfer_prepare(0);
    ui.set_transfer_open(true);
    ui.set_transfer_path(dir.to_string_lossy().as_ref().into());
    ui.invoke_transfer_run();
    assert_eq!(ui.get_transfer_kind(), 1);
    let file = dir.join("Backup.fastapiclient.json");

    ui.invoke_transfer_prepare(1);
    ui.set_transfer_path(file.to_string_lossy().as_ref().into());
    ui.invoke_transfer_run();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while ui.get_transfer_picking() {
        events
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("native import completion")();
    }
    assert_eq!(ui.get_transfer_kind(), 2);
    assert_eq!(c.app.borrow().ws.projects.len(), 2);
    std::fs::remove_file(&file).unwrap();

    let mut project = Project::new("Oversized");
    project.requests.push(fastapiclient_core::model::Request {
        url: "x".repeat(16 * 1024 * 1024),
        ..Default::default()
    });
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    refresh(ui, c, true);
    ui.invoke_transfer_prepare(0);
    ui.set_transfer_path(dir.to_string_lossy().as_ref().into());
    ui.invoke_transfer_run();
    assert_eq!(ui.get_transfer_kind(), 27);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::remove_dir(&dir).unwrap();
    ui.set_transfer_open(false);
    c.app.borrow_mut().ws = original;
    refresh(ui, c, true);
}

fn creation(ui: &Main, c: &Ctx) {
    let default_name = |ui: &Main, kind: i32| ui.global::<Tr>().invoke_default_name(kind);
    c.app.borrow_mut().ws = fixtures::workspace(1);
    refresh(ui, c, true);
    ui.set_body_text("unsaved body".into());
    let before = c.app.borrow().ws.projects.clone();
    let selected = c.app.borrow().ws.sel;
    for folder in [false, true] {
        ui.invoke_ask_create(folder);
        assert!(ui.get_prompt_open());
        assert_eq!(ui.get_prompt_kind(), if folder { 10 } else { 11 });
        assert_eq!(ui.get_prompt_text(), default_name(ui, if folder { 1 } else { 2 }));
        assert_eq!(c.app.borrow().ws.projects, before);
        assert_eq!(c.app.borrow().ws.sel, selected);
        assert_eq!(ui.get_body_text(), "unsaved body");
        ui.set_prompt_open(false);
        if folder {
            ui.invoke_new_folder(" \t\n ".into());
        } else {
            ui.invoke_new_request(" \t\n ".into());
        }
        assert_eq!(c.app.borrow().ws.projects, before);
        assert_eq!(c.app.borrow().ws.sel, selected);
        assert_eq!(ui.get_body_text(), "unsaved body");
    }
    ui.invoke_new_request(default_name(ui, 2));
    assert_eq!(c.app.borrow().ws.projects[0].requests.len(), 2);
    assert_eq!(
        c.app.borrow().ws.projects[0].requests[0].body,
        Body::Json("unsaved body".into())
    );
    assert_eq!(ui.get_selected_name(), default_name(ui, 2));
    ui.invoke_select(0, -1, -1, -1);
    ui.invoke_new_folder(default_name(ui, 1));
    assert_eq!(c.app.borrow().ws.projects[0].folders.len(), 1);
    assert_eq!(c.app.borrow().ws.projects[0].folders[0].parent, None);
    ui.invoke_new_folder("  Nested  ".into());
    assert_eq!(c.app.borrow().ws.projects[0].folders.len(), 2);
    assert_eq!(c.app.borrow().ws.projects[0].folders[1].parent, Some(0));
    assert_eq!(ui.get_selected_name(), "Nested");
    for folder in [0, 1] {
        ui.invoke_select(0, folder, -1, -1);
        ui.invoke_new_request("  Custom  ".into());
        let app = c.app.borrow();
        let requests = &app.ws.projects[0].folders[folder as usize].requests;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].name, "Custom");
        assert_eq!(app.ws.sel.unwrap().folder, Some(folder as usize));
    }
    ui.invoke_rename("Renamed".into());
    assert_eq!(ui.get_selected_name(), "Renamed");
    ui.invoke_delete_selected();
    assert!(c.app.borrow().ws.projects[0].folders[1].requests.is_empty());
    ui.invoke_select(0, -1, -1, -1);
    ui.invoke_new_request("  Root  ".into());
    assert_eq!(c.app.borrow().ws.projects[0].requests.len(), 3);
    assert_eq!(ui.get_selected_name(), "Root");
}

/// Typing in Source only dirties the project; drafts and unsupported versions block export.
fn contract_drafts(ui: &Main, c: &Ctx) {
    let mut project = Project::new("Contract");
    let valid = serde_json::json!({"openapi": "3.1.0", "info": {"title": "T", "version": "1"}, "paths": {}});
    project.openapi = Some(valid.clone());
    project.openapi_format = "json".into();
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    c.app.borrow_mut().ws.select_project(0);
    refresh(ui, c, true);
    let state = ui.global::<ContractState>();
    state.invoke_open(2);

    let generation = c.generation.load(Ordering::SeqCst);
    c.app.borrow_mut().persist = true;
    state.invoke_edited("{".into());
    assert_eq!(c.app.borrow().dirty.len(), 1);
    assert_eq!(c.app.borrow().ws.projects[0].openapi_draft.as_deref(), Some("{"));
    assert_eq!(c.generation.load(Ordering::SeqCst), generation);
    c.app.borrow_mut().persist = false;
    c.app.borrow_mut().dirty.clear();

    let dir = std::env::temp_dir().join(format!("fastapiclient-gate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    ui.set_transfer_mode(0);
    ui.set_transfer_format(2);
    ui.set_transfer_path(dir.display().to_string().into());
    c.export_rows.set_vec(vec![ExportRow {
        name: "Contract".into(),
        checked: true,
    }]);
    transfer::run(ui, c);
    assert_eq!(ui.get_transfer_kind(), 25);
    {
        let project = &mut c.app.borrow_mut().ws.projects[0];
        project.openapi_draft = None;
        project.openapi = Some(serde_json::json!({"openapi": "3.1.0"}));
    }
    transfer::run(ui, c);
    assert_eq!(ui.get_transfer_kind(), 1);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

    c.app.borrow_mut().ws.projects[0].openapi = Some(serde_json::json!({"openapi": "2.0"}));
    ui.set_transfer_format(1);
    transfer::run(ui, c);
    assert_eq!(ui.get_transfer_kind(), 26);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

    c.app.borrow_mut().ws.projects[0].openapi = Some(valid);
    ui.set_transfer_format(3);
    transfer::run(ui, c);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    std::fs::remove_dir_all(dir).unwrap();

    contract_view::check_rejects_stale_results(ui);
}

/// An operation is read and edited on the Docs page: a block opens in place, the page is held back while it is
/// open, and Done shows the draft marked against the applied contract.
fn docs_editing(ui: &Main, c: &Ctx) {
    use slint::Model;
    let document = serde_json::json!({
        "openapi": "3.1.0",
        "info": {"title": "Docs editing", "version": "1"},
        "paths": {"/a": {"get": {
            "summary": "List",
            "parameters": [{"name": "q", "in": "query"}],
            "responses": {"200": {"description": "OK"}}
        }}}
    });
    let project = openapi::import(&document.to_string()).unwrap().0;
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    c.app.borrow_mut().ws.select_operation(0, 0);
    refresh(ui, c, true);
    let state = ui.global::<ContractState>();
    let operation = "/paths/~1a/get";
    let parameter = format!("{operation}/parameters/0");
    assert_eq!(state.get_view(), 0);
    assert_eq!(ui.get_operation_mark(), 0);
    let row = |ui: &Main| ui.get_operation_parameters().row_data(0).unwrap();
    assert_eq!(
        (row(ui).name.as_str(), row(ui).pointer.as_str()),
        ("q", parameter.as_str())
    );

    // Typing in an open block changes the draft, but the page is not rebuilt under the caret.
    state.invoke_edit_block(parameter.as_str().into());
    state.invoke_page_set(parameter.as_str().into(), "name".into(), "query".into());
    assert!(state.get_draft());
    assert_eq!(row(ui).name, "q");
    assert_eq!(state.get_op_params().row_data(0).unwrap().name, "query");
    state.invoke_edit_done();
    assert_eq!(
        (state.get_editing().as_str(), row(ui).name.as_str(), row(ui).mark),
        ("", "query", 1)
    );

    state.invoke_edit_block(parameter.as_str().into());
    state.invoke_page_set(parameter.as_str().into(), "name".into(), "discarded".into());
    state.invoke_edit_cancel();
    assert_eq!(state.get_op_params().row_data(0).unwrap().name, "query");

    let accepted_draft = state.get_text();
    let response = format!("{operation}/responses/200");
    state.invoke_edit_block(response.as_str().into());
    state.invoke_page_set_status(response.as_str().into(), "203".into());
    assert_eq!(state.get_editing(), format!("{operation}/responses/203"));
    assert_eq!(state.get_editing_row(), response);
    state.invoke_edit_cancel();
    assert_eq!(state.get_text(), accepted_draft);
    assert_eq!(ui.get_operation_responses().row_data(0).unwrap().status, "200");

    state.invoke_edit_block(format!("{operation}#route").into());
    state.invoke_rename_endpoint("/renamed".into(), false);
    assert_eq!(state.get_operation_route(), "/renamed");
    assert!(!c.app.borrow().ws.projects[0].openapi_moves.is_empty());
    state.invoke_edit_cancel();
    assert_eq!(state.get_text(), accepted_draft);
    assert_eq!(state.get_operation_pointer(), operation);
    assert_eq!(ui.get_operation_path(), "/a");
    assert!(c.app.borrow().ws.projects[0].openapi_moves.is_empty());

    ui.set_fold_parameters(true);
    state.invoke_add_block(0, 1);
    assert!(!ui.get_fold_parameters());
    assert_eq!(state.get_editing(), format!("{operation}/parameters/1"));
    state.invoke_edit_cancel();
    assert_eq!(ui.get_operation_parameters().row_count(), 1);

    ui.set_fold_body(true);
    state.invoke_add_block(2, 0);
    assert!(!ui.get_fold_body());
    assert_eq!(state.get_editing(), format!("{operation}/requestBody"));
    state.invoke_edit_cancel();
    assert!(!ui.get_operation_has_body());

    // A new response opens even when folded, and Cancel removes it after a status rename.
    ui.set_fold_responses(true);
    state.invoke_add_block(1, 0);
    assert!(!ui.get_fold_responses());
    let responses = ui.get_operation_responses();
    assert_eq!(responses.row_count(), 2);
    let added = responses.row_data(1).unwrap();
    assert_eq!((added.mark, state.get_editing().as_str()), (2, added.pointer.as_str()));
    state.invoke_page_set_status(added.pointer.clone(), "202".into());
    assert_eq!(state.get_editing(), format!("{operation}/responses/202"));
    state.invoke_edit_cancel();
    assert_eq!(
        (state.get_editing().as_str(), ui.get_operation_responses().row_count()),
        ("", 1)
    );
    assert_eq!(state.get_text(), accepted_draft);

    // A parameter added to the draft and one removed from it both show; the removed one cannot be edited.
    state.invoke_page_remove(parameter.as_str().into());
    let marks: Vec<_> = ui.get_operation_parameters().iter().map(|p| p.mark).collect();
    assert_eq!(marks, [3]);

    // The operation is Docs; what it points to, and the raw tree, are Design.
    state.invoke_go("/info".into());
    assert_eq!(state.get_view(), 1);
    state.invoke_go(operation.into());
    assert_eq!(state.get_view(), 0);
    state.invoke_discard();
    assert_eq!(
        (ui.get_operation_parameters().row_count(), ui.get_operation_mark()),
        (1, 0)
    );
}

fn docs_detail_editing(ui: &Main, c: &Ctx) {
    use operation_page::{CALLBACKS, DESCRIPTION, EXAMPLES, EXTENSIONS, HEADERS, LINKS};
    use slint::Model;
    let document = serde_json::json!({
        "openapi": "3.1.0", "info": {"title": "Details", "version": "1"},
        "paths": {"/details": {"post": {
            "parameters": [{"name": "q", "in": "query", "example": "saved"}],
            "requestBody": {"content": {"application/json": {}}},
            "responses": {"200": {"description": "OK", "content": {"application/json": {}}},
                          "404": {"$ref": "#/components/responses/Missing"}}
        }}},
        "components": {"responses": {"Missing": {"description": "Not found"}}}
    });
    let project = openapi::import(&document.to_string()).unwrap().0;
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    c.app.borrow_mut().ws.select_operation(0, 0);
    refresh(ui, c, true);
    let state = ui.global::<ContractState>();
    let operation = "/paths/~1details/post";
    let parameter = format!("{operation}/parameters/0");
    let body = format!("{operation}/requestBody");
    let response = format!("{operation}/responses/200");
    let property = |pointer: &str| {
        let doc = fastapiclient_core::contract::parse(&state.get_text()).unwrap().0;
        doc.pointer(pointer).cloned()
    };

    let revision = state.get_detail_revision();
    assert!(state.invoke_response_examples_editable(response.as_str().into(), revision));
    assert!(!state.invoke_response_examples_editable(format!("{operation}/responses/404").into(), revision));

    let original = state.get_text();
    state.invoke_detail_open(parameter.as_str().into(), DESCRIPTION, "".into());
    state.invoke_detail_close();
    assert_eq!(state.get_text(), original);
    for owner in [&parameter, &body] {
        state.invoke_detail_open(owner.as_str().into(), DESCRIPTION, "".into());
        state.invoke_detail_save("".into(), "Details\nwith Markdown".into(), false);
        assert_eq!(
            property(&format!("{owner}/description")).unwrap(),
            "Details\nwith Markdown"
        );
    }

    state.invoke_edit_block(parameter.as_str().into());
    state.invoke_detail_open(parameter.as_str().into(), EXAMPLES, "".into());
    state.invoke_detail_save("default".into(), "value: new".into(), false);
    assert_eq!(
        property(&format!("{parameter}/examples/default2/value")).unwrap(),
        "saved"
    );
    assert!(property(&format!("{parameter}/example")).is_none());
    state.invoke_edit_cancel();
    assert_eq!(property(&format!("{parameter}/example")).unwrap(), "saved");

    let body_media = format!("{body}/content/application~1json");
    let response_media = format!("{response}/content/application~1json");
    for (owner, kind, group, first, renamed, value) in [
        (
            parameter.as_str(),
            EXAMPLES,
            "examples/",
            "sample/~",
            "next",
            r##"{"$ref":"#/components/examples/One"}"##,
        ),
        (
            body_media.as_str(),
            EXAMPLES,
            "examples/",
            "sample/~",
            "next",
            r#"{"value":false}"#,
        ),
        (
            response_media.as_str(),
            EXAMPLES,
            "examples/",
            "sample/~",
            "next",
            r#"{"value":null}"#,
        ),
        (
            response.as_str(),
            HEADERS,
            "headers/",
            "X-Trace",
            "X-Request",
            r#"{"schema":{"type":"string"}}"#,
        ),
        (
            response.as_str(),
            LINKS,
            "links/",
            "link/~",
            "next",
            r#"{"operationId":"next"}"#,
        ),
        (
            operation,
            CALLBACKS,
            "callbacks/",
            "hook/~",
            "next",
            r#"{"{$request.body#/url}":{}}"#,
        ),
        (operation, EXTENSIONS, "", "x-data/~", "x-next", "[1, false]"),
    ] {
        let before = state.get_text();
        state.invoke_detail_open(owner.into(), kind, "".into());
        assert_eq!(state.get_detail_owner(), owner);
        state.invoke_detail_save(first.into(), "{[".into(), false);
        assert_eq!(state.get_detail_error(), 1);
        assert_eq!(state.get_text(), before);
        state.invoke_detail_save(first.into(), value.into(), false);
        assert!(state.get_detail_owner().is_empty());
        let first_path = format!("{owner}/{group}{}", fastapiclient_core::contract::escape(first));
        let original = property(&first_path).unwrap();
        if kind == HEADERS {
            assert_eq!(ui.get_operation_responses().row_data(0).unwrap().mark, 1);
            state.invoke_detail_open(owner.into(), kind, "".into());
            state.invoke_detail_save("x-trace".into(), "{}".into(), false);
            assert_eq!(state.get_detail_error(), 2);
            state.invoke_detail_close();
        }
        if kind == CALLBACKS || kind == EXTENSIONS {
            assert_eq!(ui.get_operation_mark(), 1);
        }
        state.invoke_detail_open(owner.into(), kind, first.into());
        state.invoke_detail_save(renamed.into(), value.into(), false);
        assert!(property(&first_path).is_none());
        let path = format!("{owner}/{group}{renamed}");
        assert_eq!(property(&path), Some(original));
        state.invoke_detail_open(owner.into(), kind, renamed.into());
        state.invoke_detail_save("".into(), "".into(), true);
        assert!(property(&path).is_none());
    }
    state.invoke_detail_open(format!("{operation}/responses/404").into(), LINKS, "".into());
    assert!(state.get_detail_owner().is_empty());
    assert_eq!(
        property(&format!("{operation}/responses/404/$ref")).unwrap(),
        "#/components/responses/Missing"
    );
    state.invoke_open(2);
    assert!(state.get_source_text().contains("with Markdown"));
}

fn docs_response_references(ui: &Main, c: &Ctx) {
    use fastapiclient_core::contract::{self, Edit};
    let document = serde_json::json!({
        "openapi": "3.1.0", "info": {"title": "Response references", "version": "1"},
        "paths": {"/details": {"get": {"responses": {
            "400": {"$ref": "#/components/responses/BadRequest", "x-note": "preserve"},
            "404": {"$ref": "BadRequest"}
        }}}},
        "components": {"responses": {
            "InvalidInput": {"description": "Invalid input", "content": {"application/json": {
                "schema": {"type": "string"}, "example": "choose a value"
            }}},
            "Alias": {"$ref": "#/components/responses/BadRequest"},
            "BadRequest": {"description": "Bad request"}
        }}
    });
    let project = openapi::import(&document.to_string()).unwrap().0;
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    c.app.borrow_mut().ws.select_operation(0, 0);
    refresh(ui, c, true);
    let state = ui.global::<ContractState>();
    let original = state.get_text();
    let response: SharedString = "/paths/~1details/get/responses/400".into();
    let renamed: SharedString = "/paths/~1details/get/responses/422".into();
    let external: SharedString = "/paths/~1details/get/responses/404".into();
    let target = "/components/responses/InvalidInput";
    let row = |pointer: &SharedString| {
        state
            .get_op_responses()
            .iter()
            .find(|row| row.pointer == *pointer)
            .unwrap()
    };

    let available = row(&response);
    assert_eq!(available.reference_index, 0);
    assert_eq!(
        available.reference_options.iter().collect::<Vec<_>>(),
        ["BadRequest", "InvalidInput"]
    );
    let unavailable = row(&external);
    assert_eq!(unavailable.reference_index, 0);
    assert_eq!(
        unavailable.reference_options.row_data(0).unwrap(),
        unavailable.reference
    );
    let replacement = unavailable.reference_options.row_data(1).unwrap();
    assert_eq!(replacement, "#/components/responses/BadRequest");
    state.invoke_edit_block(external.clone());
    state.invoke_page_set_response_reference(external.clone(), replacement.clone());
    assert_eq!(row(&external).reference, replacement);
    state.invoke_edit_cancel();
    assert_eq!(row(&external).reference, unavailable.reference);

    state.invoke_edit_block(response.clone());
    state.invoke_page_set_response_reference(external.clone(), "InvalidInput".into());
    state.invoke_page_set_response_reference(response.clone(), "BadRequest".into());
    assert_eq!(state.get_text(), original);
    state.invoke_page_set_status(response.clone(), "422".into());
    state.invoke_page_set_response_reference(response.clone(), "InvalidInput".into());
    assert_eq!(state.get_editing(), renamed);
    assert_eq!(row(&renamed).reference_pointer, target);
    assert_eq!(row(&renamed).reference_index, 1);
    state.invoke_edit_cancel();
    assert_eq!(state.get_text(), original);
    assert_eq!(row(&response).reference_index, 0);

    state.invoke_edit_block(response.clone());
    state.invoke_page_set_response_reference(response.clone(), "InvalidInput".into());
    assert!(!ui.get_operation_responses().row_data(0).unwrap().has_examples);
    state.invoke_edit_done();
    let shown = ui.get_operation_responses().row_data(0).unwrap();
    let media = shown.media.row_data(0).unwrap();
    assert!(media.schema.row_count() > 0);
    assert_eq!(media.examples.row_data(0).unwrap().value_text, "\"choose a value\"");
    let (draft, _) = contract::parse(&state.get_text()).unwrap();
    assert_eq!(draft.pointer(&format!("{response}/x-note")).unwrap(), "preserve");
    assert_eq!(draft["components"], document["components"]);
    assert_eq!(c.app.borrow().ws.projects[0].openapi.as_ref().unwrap(), &document);
    state.invoke_go(row(&response).reference_pointer);
    assert_eq!(state.get_view(), 1);
    assert_eq!(state.get_pointer(), target);

    state.invoke_go("/paths/~1details/get".into());
    state.invoke_edit_block(external.clone());
    contract::edit(
        &mut c.app.borrow_mut().ws.projects[0],
        "/components/responses",
        Edit::Remove,
    )
    .unwrap();
    state.invoke_page_set_response_reference(external.clone(), "InvalidInput".into());
    assert_eq!(
        contract::parse(&contract::text(&c.app.borrow().ws.projects[0]))
            .unwrap()
            .0
            .pointer(&format!("{external}/$ref"))
            .unwrap(),
        &document["paths"]["/details"]["get"]["responses"]["404"]["$ref"]
    );
    state.invoke_edit_done();
    state.invoke_open(0);
    assert_eq!(row(&external).reference_options.row_count(), 0);
}

fn operation_tabs(ui: &Main, c: &Ctx, events: &Receiver<Box<dyn FnOnce() + Send>>) {
    let document = serde_json::json!({
        "openapi": "3.1.0",
        "info": {"title": "Operations", "version": "1"},
        "paths": {
            "/a/{id}": {"get": {"responses": {"200": {"description": "OK"}}}},
            "/b": {"get": {"responses": {"200": {"description": "OK"}}}}
        }
    });
    let project = openapi::import(&document.to_string()).unwrap().0;
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    c.app.borrow_mut().ws.select_project(0);
    refresh(ui, c, true);
    let state = ui.global::<ContractState>();
    state.invoke_open(1);
    ui.invoke_select(0, -1, -1, 1);
    assert_eq!(state.get_view(), 0);
    assert_eq!(ui.get_operation_path(), "/b");
    ui.invoke_select(0, -1, -1, -1);
    state.invoke_open(1);
    state.invoke_pick_endpoint(0);
    assert_eq!(state.get_view(), 0);
    assert_eq!(ui.get_operation_path(), "/a/{id}");
    state.invoke_edit_operation();
    assert_eq!(state.get_view(), 1);
    assert_eq!(state.get_pointer(), "/paths/~1a~1{id}/get");
    state.invoke_go("/info".into());
    assert_eq!(state.get_operation_route(), "/a/{id}");
    state.invoke_open(2);
    assert_eq!(state.get_source_mode(), 1);
    assert!(!state.get_source_text().contains("\"openapi\""));
    assert!(!state.get_source_text().contains("\"/b\""));
    let first_path = state.get_source_text();
    state.invoke_edited(first_path.replace("OK", "First path").into());
    let draft = fastapiclient_core::contract::parse(&state.get_text()).unwrap().0;
    assert_eq!(
        draft["paths"]["/a/{id}"]["get"]["responses"]["200"]["description"],
        "First path"
    );
    assert_eq!(draft["paths"]["/b"], document["paths"]["/b"]);
    ui.invoke_select(0, -1, -1, 1);
    assert_eq!(state.get_view(), 2);
    assert_eq!(state.get_operation_route(), "/b");
    assert!(state.get_source_text().contains("OK"));
    state.invoke_source_root();
    assert_eq!(state.get_source_mode(), 0);
    assert!(state.get_source_text().contains("\"openapi\""));
    assert_eq!(state.get_text(), state.get_source_text());
    state.invoke_open(1);
    state.invoke_pick_endpoint(0);
    assert_eq!(state.get_view(), 0);
    assert_eq!(state.get_operation_route(), "/a/{id}");
    assert_eq!(ui.get_operation_path(), "/a/{id}");
    state.invoke_source_root();
    state.invoke_edited(document.to_string().replace("/{id}", "/{petId}").into());
    ui.invoke_select(0, -1, -1, 0);
    state.invoke_open(3);
    assert_eq!(state.get_operation_route(), "/a/{petId}");
    assert_eq!(ui.get_operation_path(), "/a/{petId}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while state.get_status() == 3 || state.get_operation_checking() {
        assert!(Instant::now() < deadline, "operation validation");
        slint::platform::update_timers_and_animations();
        if let Ok(event) = events.recv_timeout(Duration::from_millis(20)) {
            event();
        }
    }
    assert!(state.get_scoped_problems());
    let scoped = state.get_problem_count();
    assert!(scoped > 0);
    state.set_all_problems(true);
    assert!(state.get_problem_count() > scoped);
    state.invoke_open(2);
    state.invoke_edited("{".into());
    assert_eq!(state.get_source_text(), "{");
    state.invoke_open(3);
    assert!(state.get_operation_missing());
    assert!(!state.get_scoped_problems());
    state.invoke_open(2);
    assert_eq!(state.get_source_mode(), 1);
    assert_eq!(state.get_source_text(), "{");
    state.invoke_discard();
    assert_eq!(state.get_operation_route(), "/a/{id}");
    state.invoke_open(1);
    state.invoke_add_endpoint("/draft-only".into(), 0);
    assert!(!state.get_draft_only_operation().is_empty());
    state.invoke_open(0);
    assert_eq!(state.get_operation_route(), "/draft-only");
    state.invoke_edit_operation();
    state.invoke_apply(false);
    assert!(state.get_draft_only_operation().is_empty());
    assert_eq!(ui.get_operation_path(), "/draft-only");
}

fn openapi_workspace(ui: &Main, c: &Ctx, events: &Receiver<Box<dyn FnOnce() + Send>>) {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let remote = format!("http://{}/api", listener.local_addr().unwrap());
    let document = serde_json::json!({
        "openapi": "3.0.0",
        "info": {"title": "Workspace", "version": "1"},
        "servers": [{"url": "https://example.test/api"}, {"url": &remote}],
        "security": [{"Bearer": []}],
        "components": {"securitySchemes": {"Bearer": {"type": "http", "scheme": "bearer"}}},
        "paths": {"/pets": {"post": {
            "parameters": [{"in": "query", "name": "ids", "explode": false, "schema": {
                "type": "array", "items": {"type": "integer"}
            }}],
            "requestBody": {"required": true, "content": {"application/json": {"example": {"name": "cat"}}}},
            "responses": {"200": {"description": "OK"}}
        }}}
    });
    let project = openapi::import(&document.to_string()).unwrap().0;
    c.app.borrow_mut().ws = Workspace::new(vec![project.clone()]);
    c.app.borrow_mut().ws.select_operation(0, 0);
    refresh(ui, c, true);
    assert_eq!(ui.get_project_options().row_data(0).unwrap(), "Workspace (OpenAPI)");
    assert_eq!(ui.get_remote_value(), "https://example.test/api");
    assert_eq!(ui.get_remote_options().row_data(1).unwrap(), remote.as_str());

    ui.invoke_try_endpoint();
    assert_eq!(ui.get_selected_kind(), 2);
    assert_eq!(c.app.borrow().ws.projects[0].requests.len(), 1);
    ui.invoke_endpoint_docs();
    let state = ui.global::<ContractState>();
    state.invoke_open(1);
    state.invoke_rename_endpoint("/draft".into(), false);
    assert_eq!(state.get_endpoint_route(), "/draft");
    state.invoke_endpoint_section("parameters".into());
    state.invoke_go("/paths/~1draft/post/parameters/0".into());
    state.invoke_endpoint_field("name".into(), "itemIds".into());
    ui.invoke_try_draft();
    assert!(ui.get_testing_draft());
    assert_eq!(ui.get_effective_url(), "https://example.test/api/draft");
    let draft_key = c.openapi_session.borrow().draft.as_ref().unwrap().key();
    assert_ne!(draft_key.project, project.id);
    ui.invoke_set_remote(remote.as_str().into());
    ui.invoke_set_authorization("test.session-token".into());
    assert!(ui.get_authorized());
    let mut row = c.tables[0].row_data(0).unwrap();
    assert_eq!(row.key, "itemIds");
    row.value = "not an array".into();
    ui.invoke_kv_edited(0, 0, row.clone());
    assert!(ui.get_query_issues().row_data(0).unwrap().contains("JSON array"));
    row.value = "[1,2]".into();
    ui.invoke_kv_edited(0, 0, row);
    assert_eq!(ui.get_case_state(), 0);
    ui.set_body_text(r#"{"name":"draft-only"}"#.into());
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut input = BufReader::new(&mut socket);
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            assert!(input.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            headers.push_str(&line);
        }
        let mut body = vec![
            0;
            headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")?
                        .trim()
                        .parse()
                        .ok()
                })
                .unwrap()
        ];
        input.read_exact(&mut body).unwrap();
        assert!(headers.starts_with("POST /api/draft?itemIds=1,2 HTTP/1.1"));
        assert!(
            headers
                .to_ascii_lowercase()
                .contains("authorization: bearer test.session-token")
        );
        assert_eq!(body, br#"{"name":"draft-only"}"#);
        // This location shares the origin but belongs to a different remote.
        socket
            .write_all(b"HTTP/1.1 302 Found\r\nLocation: /outside\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    ui.invoke_send();
    let deadline = Instant::now() + Duration::from_secs(10);
    while ui.get_sending() {
        events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("draft Send completion")();
    }
    server.join().unwrap();
    assert!(ui.get_request_log().contains("[redacted]"));
    assert!(!ui.get_request_log().contains("test.session-token"));
    assert!(ui.get_has_response());
    {
        let app = c.app.borrow();
        assert_eq!(app.ws.projects[0].openapi, project.openapi);
        assert_eq!(app.ws.projects[0].requests, project.requests);
        assert!(!fastapiclient_core::exchange::export(&app.ws.projects[0], true).contains("test.session-token"));
    }
    ui.invoke_leave_draft();
    assert!(!ui.get_testing_draft());
    assert_eq!(ui.get_remote_value(), "https://example.test/api");
    assert!(
        c.send_state
            .lock()
            .unwrap()
            .responses
            .iter()
            .all(|saved| saved.key != draft_key)
    );
    state.invoke_apply(false);
    assert!(c.app.borrow().ws.projects[0].requests[0].url.ends_with("/draft"));
    state.invoke_open(0);
    ui.invoke_try_endpoint();
    assert!(!ui.get_has_response());
    assert_eq!(ui.get_url(), "https://example.test/api/draft");
}

fn remote_follows_project(ui: &Main, c: &Ctx) {
    let ok = serde_json::json!({"200": {"description": "OK"}});
    let document = serde_json::json!({
        "openapi": "3.1.0", "info": {"title": "Remotes", "version": "1"},
        "servers": [{"url": "https://production.test"}, {"url": "https://sandbox.test"}],
        "paths": {
            "/a": {"get": {"responses": ok.clone()}},
            "/b": {"get": {"responses": ok.clone()}},
            "/c": {"get": {"servers": [{"url": "https://files.test/v3"}], "responses": ok.clone()}},
            "/d": {"get": {"servers": [{"url": "https://files.test/v3"}], "responses": ok}}
        }
    });
    let project = openapi::import(&document.to_string()).unwrap().0;
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    let pick = |operation, remote: Option<&str>| {
        c.app.borrow_mut().ws.select_operation(0, operation);
        refresh(ui, c, true);
        if let Some(remote) = remote {
            ui.invoke_set_remote(remote.into());
        }
        ui.get_remote_value().to_string()
    };
    pick(0, Some("https://sandbox.test"));
    assert_eq!(pick(1, None), "https://sandbox.test");
    let project = c.app.borrow().ws.projects[0].clone();
    let mut case = project.requests[1].clone();
    c.openapi_session
        .borrow()
        .configure(&project.id, &project, &[], &mut case);
    assert_eq!(case.url, "https://sandbox.test/b");
    pick(1, Some("http://localhost:8080"));
    assert_eq!(pick(0, None), "http://localhost:8080");
    assert_eq!(pick(2, None), "https://files.test/v3");
    pick(2, Some("http://localhost:8080/v3"));
    assert_eq!(pick(3, None), "http://localhost:8080/v3");
    assert_eq!(pick(0, None), "http://localhost:8080");
}

/// The state follows the editor before anything is saved, and a path value stays with its case.
fn case_values(ui: &Main, c: &Ctx) {
    let source = r#"{"openapi":"3.1.0","info":{"title":"T","version":"1"},"servers":[{"url":"https://e.test"}],"paths":{"/a/{id}":{"get":{"parameters":[{"name":"id","in":"path","required":true,"schema":{"type":"string"}}]}}}}"#;
    let project = openapi::import(source).unwrap().0;
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    c.app.borrow_mut().ws.add_project("Other");
    c.app.borrow_mut().ws.select(Sel {
        project: 0,
        folder: None,
        request: Some(0),
    });
    refresh(ui, c, true);
    assert_eq!(ui.get_case_state(), 1);
    // Saving the environment that supplies the value updates the state too.
    ui.invoke_env_add("local".into());
    ui.set_env_edit_index(0);
    ui.invoke_env_save(r#"{"id":"from-env"}"#.into());
    assert_eq!(ui.get_case_state(), 0);
    ui.invoke_env_save("{}".into());
    assert_eq!(ui.get_case_state(), 1);
    ui.invoke_path_edited(0, "7".into());
    assert_eq!(ui.get_case_state(), 0);
    assert!(c.app.borrow().ws.projects[0].requests[0].openapi_path_values.is_empty());
    flush(ui, c);
    assert_eq!(
        c.app.borrow().ws.projects[0].requests[0].openapi_path_values[0].value,
        "7"
    );
    // Another selection must not inherit the rows or the state.
    c.app.borrow_mut().ws.select_project(1);
    refresh(ui, c, true);
    assert_eq!(ui.get_case_state(), -1);
}

/// "Fill from contract" fills only an empty body.
fn contract_body(ui: &Main, c: &Ctx) {
    let source = r#"{"openapi":"3.1.0","info":{"title":"B","version":"1"},"servers":[{"url":"https://e.test"}],"paths":{"/a":{"post":{"requestBody":{"content":{"application/json":{"example":{"n":1}}}}}}}}"#;
    let mut project = openapi::import(source).unwrap().0;
    project.requests[0].body = Body::None;
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    c.app.borrow_mut().ws.select(Sel {
        project: 0,
        folder: None,
        request: Some(0),
    });
    refresh(ui, c, true);
    assert!(ui.get_contract_body_sample());
    ui.invoke_fill_body();
    assert_eq!(ui.get_body_type(), 3);
    assert!(ui.get_body_text().contains("\"n\": 1"));
    // Typed text is never replaced.
    ui.set_body_text("mine".into());
    ui.invoke_fill_body();
    assert_eq!(ui.get_body_text(), "mine");
}

/// Nothing changes until the review is confirmed; the editor's unsaved text is what moves.
fn contract_steps(ui: &Main, c: &Ctx) {
    let mut project = Project::new("Loose");
    project.requests = vec![fastapiclient_core::model::Request {
        name: "Read".into(),
        url: "https://e.test/a".into(),
        ..Default::default()
    }];
    c.app.borrow_mut().ws = Workspace::new(vec![project]);
    c.app.borrow_mut().ws.select(Sel {
        project: 0,
        folder: None,
        request: Some(0),
    });
    refresh(ui, c, true);
    let step = ui.global::<StepState>();
    ui.set_url("https://e.test/things/9".into());
    step.invoke_open(2);
    assert_eq!(step.get_route(), "/things/9");
    assert!(step.get_can_confirm());
    assert!(c.app.borrow().ws.projects[0].openapi.is_none());
    step.set_route("nope".into());
    step.invoke_changed();
    assert!(!step.get_can_confirm());
    step.set_route("/things/{id}".into());
    step.invoke_changed();
    step.invoke_confirm();
    assert_eq!(step.get_kind(), 0);
    assert!(ui.get_has_contract() && ui.get_openapi_bound_request());
    assert_eq!(ui.get_url(), "https://e.test/things/{{id}}");
    assert_eq!(ui.get_case_state(), 0);

    c.app.borrow_mut().ws.select_operation(0, 0);
    refresh(ui, c, true);
    step.invoke_open(3);
    step.set_index(1);
    step.invoke_changed();
    assert_eq!(c.app.borrow().ws.projects[0].requests.len(), 1);
    step.invoke_confirm();
    assert!(c.app.borrow().ws.projects[0].requests.is_empty());
    assert!(c.app.borrow().ws.operation().is_none());
    assert_eq!(ui.get_selected_kind(), 0);

    // From scratch: the menu adds the contract, then opens Design, which must survive the refresh.
    c.app.borrow_mut().ws = Workspace::new(vec![Project::new("Empty")]);
    c.app.borrow_mut().ws.select_project(0);
    refresh(ui, c, true);
    ui.invoke_add_contract();
    ui.global::<ContractState>().invoke_open(1);
    assert!(ui.get_has_contract());
    assert_eq!(ui.global::<ContractState>().get_view(), 1);
    assert_eq!(ui.get_openapi_api_title(), "Empty");
    assert!(is_web_url("HTTPS://a.test") && !is_web_url("file:///etc/passwd") && !is_web_url("mailto:a@b.test"));
}

fn save_recovery(ui: &Main, c: &Ctx) {
    let mut app = App {
        ws: fixtures::workspace(2),
        persist: true,
        dirty: HashSet::new(),
    };
    // Pending projects may no longer be selected when the timer retries them.
    app.dirty.extend(app.ws.projects.iter().map(|p| p.id.clone()));
    let first = app.ws.projects[0].id.clone();
    assert!(!retry_saves(ui, &mut app, |project| {
        if project.id == first {
            Err(std::io::Error::other("disk full"))
        } else {
            Ok(())
        }
    }));
    assert_eq!(app.dirty.len(), 1);
    assert_eq!(ui.get_save_error(), "disk full");
    let mut retried = 0;
    assert!(retry_saves(ui, &mut app, |project| {
        assert_eq!(project.id, first);
        retried += 1;
        Ok(())
    }));
    assert_eq!(retried, 1);
    assert!(ui.get_save_error().is_empty());
    app.dirty.insert("deleted-project".into());
    assert!(retry_saves(ui, &mut app, |_| panic!(
        "a removed project must not be written"
    )));

    c.app.borrow_mut().ws = fixtures::workspace(1);
    c.app.borrow_mut().ws.projects[0].id = "../invalid".into();
    refresh(ui, c, true);
    c.app.borrow_mut().persist = true;
    ui.set_url("http://edited".into());
    flush(ui, c); // invalid id injects a real store failure without writing a file
    assert_eq!(c.app.borrow().dirty.len(), 1);
    assert!(!ui.get_save_error().is_empty());
    flush(ui, c); // unchanged editor must still retry
    assert_eq!(c.app.borrow().dirty.len(), 1);
    ui.show().unwrap();
    for kind in [8, 9] {
        ui.set_sending(true);
        ui.set_prompt_kind(kind);
        ui.set_prompt_open(true);
        ui.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
        assert!(ui.window().is_visible(), "failed saves must prevent silent close");
        assert!(!ui.get_sending(), "a refused close must leave Send usable");
        assert!(!ui.get_prompt_open(), "cancelled send dialogs must close too");
    }
    assert!(retry_saves(ui, &mut c.app.borrow_mut(), |_| Ok(())));
    c.app.borrow_mut().persist = false;
    ui.hide().unwrap();
}

fn deletion_failures(ui: &Main, c: &Ctx) {
    c.app.borrow_mut().ws = fixtures::workspace(1);
    c.app.borrow_mut().ws.projects[0].id = "../invalid".into();
    c.app.borrow_mut().persist = true;
    c.app.borrow_mut().dirty.insert("../invalid".into());
    refresh(ui, c, true);
    let project = c.app.borrow().ws.projects[0].clone();
    let cached = Response {
        status: 200,
        reason: "OK".into(),
        headers: vec![],
        body: br#"{"token":"old"}"#.to_vec(),
        truncated: false,
        elapsed: Duration::ZERO,
    };
    assert!(c.responses.store(&project, "Token", &cached));
    ui.set_url("http://unsaved-draft".into());
    let selected = c.app.borrow().ws.sel;
    ui.invoke_delete_project();
    assert!(!ui.get_delete_error().is_empty());
    assert_eq!(c.app.borrow().ws.projects.len(), 1);
    assert_eq!(c.app.borrow().ws.sel, selected);
    assert_eq!(ui.get_url(), "http://unsaved-draft");
    assert!(c.app.borrow().dirty.contains("../invalid"));
    assert!(matches!(
        c.responses.lookup(&project, "$response('Token', '$.token')", true),
        fastapiclient_core::chain::Lookup::Value(_)
    ));

    c.app.borrow_mut().ws.select_project(0);
    refresh(ui, c, true);
    ui.invoke_delete_selected();
    assert!(!ui.get_delete_error().is_empty());
    assert_eq!(c.app.borrow().ws.projects.len(), 1);
    c.app.borrow_mut().persist = false;
    let old = c
        .responses
        .for_send(c.generation.clone(), c.generation.load(Ordering::SeqCst));
    ui.invoke_delete_selected();
    assert!(ui.get_delete_error().is_empty());
    assert!(c.app.borrow().ws.projects.is_empty());
    assert!(c.app.borrow().dirty.is_empty());
    assert!(!old.store(&project, "Token", &cached));
    assert!(matches!(
        c.responses.lookup(&project, "$response('Token', '$.token')", true),
        fastapiclient_core::chain::Lookup::Stale(_)
    ));
}
