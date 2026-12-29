//! Canned data for `scripts/ui-snapshot.sh` (`FASTAPICLIENT_FIXTURES=empty|single|many|error`): every page can be
//! rendered with zero, one or many projects, rows and a response, without touching the disk or the network.
//! `FASTAPICLIENT_SELECT=project|folder|other` opens a project, a folder or the second project instead of a request.
use fastapiclient_core::{
    model::{Auth, Basic, Body, Environment, Folder, KeyValue, Project, Request},
    openapi,
    workspace::{Sel, Workspace},
};

use slint::ComponentHandle;

use crate::Main;

/// Design and Source on the `openapi-project` contract. `mode` is empty 0, single 1, many 2.
pub fn contract(ui: &Main, page: &str, mode: u8) {
    let state = ui.global::<crate::ContractState>();
    let step = ui.global::<crate::StepState>();
    match page {
        "docs-details-expanded" => {
            ui.set_operation_response_expanded(match mode {
                1 => 1,
                2 => 0,
                _ => -1,
            });
        }
        "unbound" => {}
        // Empty: no operation has the request's method. Single and many: a review that can be confirmed.
        "attach" => step.invoke_open(1),
        // Empty: the proposed route already exists. Single and many: a new operation.
        "promote" => {
            step.invoke_open(2);
            if mode != 0 {
                step.set_route("/pets/{petId}/photos/{photoId}".into());
                step.invoke_changed();
            }
        }
        "delete-operation" => {
            step.invoke_open(3);
            step.set_index(i32::from(mode == 2));
            step.invoke_changed();
        }
        // The summary and description of the operation open for editing, above the read-only rest. Empty has nothing
        // documented, single one parameter and two responses, many everything.
        "docs-edit-header" => state.invoke_edit_block("/paths/~1pets~1{petId}/get".into()),
        "docs-edit-response-reference" => state.invoke_edit_block("/paths/~1pets~1{petId}/get/responses/400".into()),
        "docs-edit-entry" => state.invoke_detail_open(
            "/paths/~1pets~1{petId}/get".into(),
            crate::operation_page::CALLBACKS,
            if mode == 0 { "" } else { "catalogUpdated" }.into(),
        ),
        // One parameter open for editing with its schema under it; the others stay as they read.
        "docs-edit-param" => {
            let parameter = "/paths/~1pets~1{petId}/get/parameters/0";
            state.invoke_edit_block(parameter.into());
            state.invoke_page_open(parameter.into(), format!("{parameter}/schema").into(), "schema".into());
        }
        // Edits that make the draft differ from what is applied: a changed header, a new response, a removed parameter.
        // Empty has no parameter to remove.
        "docs-overlay" => {
            let operation = "/paths/~1pets~1{petId}/get";
            state.invoke_page_set(operation.into(), "summary".into(), "Fetch a pet".into());
            state.invoke_page_add_response();
            state.invoke_page_set(
                format!("{operation}/responses/200").into(),
                "description".into(),
                "Found".into(),
            );
            if mode != 0 {
                state.invoke_page_remove(format!("{operation}/parameters/0").into());
            }
        }
        // An operation that only the draft has: it reads like any other, marked new, with Try and New case unavailable.
        "docs-draft-only" => {
            state.set_pointer("/paths".into());
            state.invoke_open(1);
            state.invoke_add_endpoint("/pets/{petId}/photos".into(), 0);
            state.invoke_open(0);
        }
        // The confirmation before an operation leaves the draft.
        "design-remove" => state.invoke_ask_remove(),
        // The pages above the operations; the way back to the operation shows at the top.
        "design-project" => {
            state.set_pointer(["/components", "/info", "/servers"][mode as usize % 3].into());
            state.invoke_open(1);
        }
        "problems" => state.invoke_open(3),
        "draft-try" => {
            state.invoke_open(2);
            edit_path_fixture(&state);
            state.invoke_open(1);
            ui.invoke_try_draft();
        }
        "authorize" => ui.set_authorize_prompt(true),
        "source" => state.invoke_open(2),
        "source-find" => {
            state.invoke_open(2);
            state.set_source_find_query("e".into());
            state.set_source_find_open(true);
        }
        "source-clean" => {
            state.invoke_source_root();
            state.invoke_edited(
                r#"{"openapi":"3.1.0","info":{"title":"Clean API","version":"1","contact":{"name":"API team","url":"https://example.test"}},"paths":{"/ping":{"get":{"operationId":"ping","description":"Ping the service.","responses":{"200":{"description":"OK"}}}}}}"#
                    .into(),
            );
        }
        "source-syntax" => {
            state.invoke_source_root();
            state.invoke_edited("{\n  \"openapi\": \"3.1.0\",\n  \"info\": {,\n}".into());
        }
        "source-errors" => {
            state.invoke_source_root();
            let broken = [
                "{\"openapi\": \"3.1.0\"}",
                "{\"openapi\": \"3.1.0\", \"info\": {}, \"paths\": {}}",
            ];
            let many = "openapi: 3.1.0\ninfo:\n  title: Validation sample\n  version: '1'\npaths:\n  /a/{id}:\n    get:\n      parameters:\n        - name: id\n          in: path\n          required: true\n          schema: {type: string}\n        - name: id\n          in: path\n          required: true\n          schema: {type: string}\n      responses:\n        '200': {description: OK, content: {application/json: {schema: {$ref: 'https://schemas.example.test/sample.json'}, example: {}}}}\ncomponents:\n  schemas:\n    Unused: {type: object}\n";
            state.invoke_edited(broken.get(mode as usize).copied().unwrap_or(many).into());
        }
        // A draft without the operation that has a case: Apply asks what to do with the case.
        "reconcile" => {
            state.invoke_source_root();
            state.invoke_edited(
                "{\"openapi\": \"3.1.0\", \"info\": {\"title\": \"Pet Store\", \"version\": \"3\"}, \"paths\": {}}"
                    .into(),
            );
            state.invoke_apply(false);
        }
        _ => {
            state.invoke_open(2);
            edit_path_fixture(&state);
            state.invoke_open(0);
        }
    }
}

fn edit_path_fixture(state: &crate::ContractState) {
    let mut path: serde_json::Value = serde_json::from_str(&state.get_source_text()).expect("fixture path source");
    path["x-fixture-draft"] = true.into();
    state.invoke_edited(serde_json::to_string_pretty(&path).unwrap().into());
}

pub fn prompt(ui: &Main) {
    ui.set_send_prompt_title("Deployment label".into());
    ui.set_send_prompt_description("Enter the label to include in this request.".into());
    ui.set_prompt_text("staging".into());
    ui.set_prompt_kind(9);
    ui.set_prompt_open(true);
}

/// 0 empty, 1 single, 2 many, 3 error; `None` when the variable is unset or unknown.
pub fn mode() -> Option<usize> {
    match std::env::var("FASTAPICLIENT_FIXTURES").ok()?.as_str() {
        "empty" => Some(0),
        "single" => Some(1),
        "many" => Some(2),
        "error" => Some(3),
        _ => None,
    }
}

fn kv(i: usize, key: &str) -> KeyValue {
    match i {
        // Long texts to check truncation, and one disabled row to check the checkbox.
        1 => KeyValue {
            key: format!("{key}-with-a-very-long-name-that-should-be-cut-off"),
            value: "a value that is also far too long to fit in its column on one line of the table".into(),
            description: "a long description that should be cut off instead of stretching the row".into(),
            enabled: true,
        },
        2 => KeyValue {
            enabled: false,
            ..KeyValue::new(&format!("{key}3"), "off")
        },
        _ => KeyValue {
            description: if i.is_multiple_of(2) {
                "what it does".into()
            } else {
                String::new()
            },
            ..KeyValue::new(&format!("{key}{}", i + 1), &format!("value {}", i + 1))
        },
    }
}

fn kvs(n: usize, key: &str) -> Vec<KeyValue> {
    (0..n).map(|i| kv(i, key)).collect()
}

fn request(name: &str, method: &str, n: usize) -> Request {
    Request {
        name: name.into(),
        method: method.into(),
        url: "https://api.example.com/users".into(),
        query: kvs(n, "param"),
        headers: kvs(n, "Header-"),
        ..Request::default()
    }
}

/// The projects of each mode; the first request found is the one that gets opened.
fn projects(mode: usize) -> Vec<Project> {
    let mut one = Project::new("Sample API");
    match mode {
        0 => return vec![],
        1 => {
            one.environments = vec![Environment {
                name: "Local".into(),
                values: serde_json::json!({ "host": "http://localhost:8080", "token": "dev-token" }),
                source: "{\n    \"host\": \"http://localhost:8080\",\n    // \"token\": \"old-token\",\n    \"token\": \"dev-token\"\n}".into(),
            }];
            one.active_env = "Local".into();
            one.headers = kvs(1, "Accept-");
            one.requests.push(Request {
                body: Body::Json(
                    "{\n  // jsonc is accepted\n  \"name\": \"Ana\",\n  \"tags\": [\"a\", \"b\"]\n}".into(),
                ),
                auth: Auth::Bearer("secret-token".into()),
                ..request("List users", "GET", 1)
            });
        }
        3 => {
            one.requests.push(Request {
                url: "http://localhost:9".into(),
                body: Body::Xml("<user><name>Ana</name></user>".into()),
                auth: Auth::None,
                ..request("Unreachable", "POST", 1)
            });
        }
        _ => {
            one.name = "Payments".into();
            // The second one is active; the last has a long name and a long, nested value to check the editor.
            one.environments = ["Local", "HML", "Production with a very long environment name"]
                .iter()
                .map(|name| Environment {
                    name: (*name).into(),
                    values: serde_json::json!({
                        "host": format!("https://{}.example.com", name.split(' ').next().unwrap_or("").to_lowercase()),
                        "db": { "port": 5432, "options": ["a", "b"] },
                        "token": "a-long-token-value-that-should-scroll-instead-of-stretching-the-editor-sideways-0123456789",
                    }),
                    source: String::new(),
                })
                .collect();
            one.active_env = "HML".into();
            one.headers = kvs(12, "Header-");
            one.auth = Auth::Basic(Basic {
                username: "ana".into(),
                password: "hunter2".into(),
            });
            let mut customers = Folder {
                name: "Customers".into(),
                headers: kvs(3, "X-Customer-"),
                ..Folder::default()
            };
            for (i, m) in [
                "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "PURGE", "GET", "GET", "GET", "GET",
            ]
            .iter()
            .enumerate()
            {
                let name = if i == 1 {
                    "A very long request name that should be cut off instead of stretching the sidebar".to_string()
                } else {
                    format!("Request {}", i + 1)
                };
                customers.requests.push(Request {
                    url: "https://api.example.com/v1/organizations/1234567890/projects/abcdefghij/environments/production/requests?verbose=true".into(),
                    body: Body::FormData(kvs(12, "field")),
                    auth: Auth::Basic(Basic {
                        username: "ana".into(),
                        password: "hunter2".into(),
                    }),
                    ..request(&name, m, 12)
                });
            }
            one.folders.push(customers);
            one.folders.push(Folder {
                name: "Invoices".into(),
                requests: vec![request("Create invoice", "POST", 1)],
                ..Folder::default()
            });
            // Two levels down, to see the indentation of nested folders.
            one.folders.push(Folder {
                name: "Archived customers".into(),
                parent: Some(0),
                requests: vec![request("Restore customer", "POST", 1)],
                ..Folder::default()
            });
            one.folders.push(Folder {
                name: "A folder three levels deep with a long name".into(),
                parent: Some(2),
                requests: vec![request("Purge", "DELETE", 0)],
                ..Folder::default()
            });
            one.requests.push(request("Ping", "GET", 0));
            let mut other = Project::new("A very long project name that should be cut off in the sidebar");
            other.requests.push(request("Only request", "DELETE", 1));
            return vec![one, other];
        }
    }
    vec![one]
}

pub fn workspace(mode: usize) -> Workspace {
    let mut ws = Workspace::new(projects(mode));
    let page = std::env::var("FASTAPICLIENT_PAGE").unwrap_or_default();
    let contract_page = [
        "docs-edit-header",
        "docs-edit-response-reference",
        "docs-details",
        "docs-details-expanded",
        "docs-edit-entry",
        "docs-edit-param",
        "docs-overlay",
        "docs-draft-only",
        "design-project",
        "design-remove",
        "source",
        "source-find",
        "source-clean",
        "source-syntax",
        "source-errors",
        "reconcile",
        "docs-draft",
        "problems",
        "draft-try",
        "authorize",
    ];
    let step_page = ["unbound", "attach", "promote", "delete-operation"];
    if ["openapi-project", "openapi-docs", "try", "fill-body"].contains(&page.as_str())
        || contract_page.contains(&page.as_str())
        || step_page.contains(&page.as_str())
    {
        if ws.projects.is_empty() {
            ws.add_project("Pet Store");
        }
        let project = &mut ws.projects[0];
        project.name = "Pet Store".into();
        // Empty: one undocumented operation without cases. Many: tags, several operations, unbound requests.
        if mode != 2 {
            project.folders.clear();
            project.requests.clear();
        }
        let mut document = serde_json::json!({
            "openapi": "3.1.0",
            "info": {"title": "Pet Store", "version": "2.4", "description": "Manage pets in the public catalog."},
            "servers": [{"url": "https://api.example.test/v1"}, {"url": "https://staging.example.test/v1"}],
            "paths": {"/pets/{petId}": {"get": {}}}
        });
        if mode != 0 {
            document["paths"]["/pets/{petId}"]["get"] = serde_json::json!({
                "summary": "Get pet",
                "description": "Fetch a pet by its **catalog identifier**. See the [guide](https://example.test/guide).\n\n- Uses `petId`\n- Returns *one* pet\n\n| Field | Type | Description |\n| --- | --- | --- |\n| id | integer | Stable identifier |\n\n![private image](file:///etc/passwd)",
                "parameters": [{"name": "petId", "in": "path", "required": true, "schema": {"type": "string"}, "example": "cat/one"}],
                "responses": {"200": {"description": "The pet record."}, "404": {"description": "No matching pet."}}
            });
        }
        if mode == 2 {
            document["info"]["title"] = "Pet Store with a very long public API title that has to be cut off".into();
            let get = &mut document["paths"]["/pets/{petId}"]["get"];
            get["tags"] = serde_json::json!(["Pets"]);
            get["description"] = format!(
                "{}\n\n- **Bold** item\n- [Link](https://example.test/guide)\n\n| Field | Type | Meaning |\n| --- | --- | --- |\n| id | integer | A long meaning that has to wrap inside its cell, because the column is narrow. |\n| reply.not_applicable | boolean | true when the reply was marked as not applicable. |\n| `competency` | object | Competency answered. |\n| `competency.id` | integer | Competency ID. |\n| `competency.type` | integer | Type of the competency:<br>- `1`: behavioral.<br>- `2`: results. |\n| `reply.not_applicable` | boolean | `true` when the reply was marked as not applicable. |\n| created_at | datetime or null | Creation date of the reply; not necessarily the submission date. ISO 8601 with time zone; null when missing or invalid. |\n| `deadlines.participant_appraisal_at` | datetime or null | Deadline of the participant's own appraisal. ISO 8601 with time zone; null when missing or invalid. |\n| `deadlines.manager_appraisal_at` | datetime or null | Deadline of the manager's appraisal. ISO 8601 with time zone; null when missing or invalid. |\n| `deadlines.stakeholder_appraisal_at` | datetime or null | Deadline of the other appraisers' appraisals. ISO 8601 with time zone; null when missing or invalid. |\n| `deadlines.final_at` | datetime or null | Final deadline of the appraisal. ISO 8601 with time zone; null when missing or invalid. |\n| `deadlines.calibration_at` | datetime or null | Deadline of the calibration meeting, when the company uses one. ISO 8601 with time zone; null when missing or invalid. |\n| `deadlines.feedback_at` | datetime or null | Deadline of the feedback conversation between manager and participant. ISO 8601 with time zone; null when missing or invalid. |\n\nExample request\n\n```bash\ncurl --request GET 'https://sandbox.feedz.example.test/v3/integration/appraisals/123/replies?page=1' \\\n  --header 'Authorization: Bearer $API_TOKEN' \\\n  --header 'Accept: application/json'\n```\n\nTo reproduce the 400 on paging, send `page=0`.",
                "Fetch a pet by its catalog identifier. A long description has to wrap inside the page. ".repeat(4)
            )
            .into();
            get["responses"]["200"]["content"] =
                serde_json::json!({"application/json": {"schema": {"$ref": "https://schemas.example.test/pet.json"}}});
            document["paths"]["/stores/{storeId}/inventory/items/{itemId}/availability"] = serde_json::json!({"delete": {"tags": ["Stores"]}, "post": {"tags": ["Stores"], "requestBody": {"content": {}}}, "parameters": [{"name": "storeId", "in": "path", "required": true, "schema": {"type": "string"}}, {"name": "itemId", "in": "path", "required": true, "schema": {"type": "string"}}]});
            document["paths"]["/health"] = serde_json::json!({"get": {}});
        }
        if page == "openapi-docs" && mode != 0 {
            document["components"] = serde_json::json!({
                "securitySchemes": {"bearer": {"type": "http", "scheme": "bearer"}},
                "schemas": {"Pet": {"type": "object", "properties": {
                    "id": {"type": "integer"}, "name": {"type": "string"}
                }}}
            });
            document["servers"][0]["description"] = "Sandbox".into();
            let get = &mut document["paths"]["/pets/{petId}"]["get"];
            get["operationId"] = serde_json::json!("getPet");
            get["parameters"].as_array_mut().unwrap().push(serde_json::json!({
                "name": "include", "in": "query", "description": "Optional related data to include.",
                "schema": {"type": "string", "default": "owner"},
                "examples": {
                    "owner": {"summary": "Include the owner", "value": "owner"},
                    "none": {"summary": "No related data", "value": ""}
                }
            }));
            get["security"] = serde_json::json!([{"bearer": []}]);
            get["responses"] = serde_json::json!({
                "200": {"description": "The pet record.",
                    "content": {"application/json": {
                        "schema": {"$ref": "#/components/schemas/Pet"},
                        "example": {"id": 42, "name": "Milo"}
                    }}},
                "401": {"description": "The token is missing, invalid or not registered for this user, the user is not an administrator, or the company is inactive. A malformed token can return `400` or `422` instead of `401`, so check both."},
                "404": {"description": "No pet exists with this identifier."},
                "default": {"description": "Any other failure."}
            });
            if mode == 2 {
                get["responses"]["429"] = serde_json::json!({"description": "Too many requests. Try again later."});
                get["responses"]["500"] = serde_json::json!({"description": "Unexpected server error."});
                get["responses"]["200"]["content"]["application/json"]["examples"] = serde_json::json!({
                    "compact": {"summary": "Compact record", "value": {"id": 42, "name": "Milo"}},
                    "with-owner": {"summary": "With owner", "value": {"id": 42, "name": "Milo", "owner": {"id": 8}}}
                });
                get["requestBody"] = serde_json::json!({
                    "description": "Optional filter settings.",
                    "content": {"application/json": {
                        "example": {"includeInactive": false},
                        "schema": {"type": "object", "properties": {"includeInactive": {"type": "boolean"}}}
                    }}
                });
            }
        }
        if matches!(
            page.as_str(),
            "docs-details" | "docs-details-expanded" | "docs-edit-entry"
        ) && mode != 0
        {
            let get = &mut document["paths"]["/pets/{petId}"]["get"];
            get["description"] = "Look up a pet by its catalog ID.".into();
            get["parameters"][0]["description"] = "The ID from the pet catalog.".into();
            get["callbacks"] = serde_json::json!({"catalogUpdated": {"{$request.body#/callbackUrl}": {
                "post": {"requestBody":{"content":{"application/json":{"schema":{"type":"object"}}}},
                         "responses":{"204":{"description":"Acknowledged"}}}
            }}});
            if page != "docs-edit-entry" {
                get["responses"]["200"]["content"] = if mode == 2 {
                    serde_json::json!({
                        "application/json": {
                            "schema": {"type": "object"},
                            "examples": {"withOwner": {"summary": "With owner", "value": {"id": 42, "owner": "Ana"}}}
                        },
                        "text/plain": {"example": "Milo"}
                    })
                } else {
                    serde_json::json!({"application/json": {"schema": {"type": "object"}}})
                };
                get["responses"]["404"]["content"] =
                    serde_json::json!({"application/json": {"example": {"message": "No matching pet"}}});
            }
            if mode == 2 {
                get["parameters"][0].as_object_mut().unwrap().remove("example");
                get["parameters"][0]["examples"] =
                    serde_json::json!({"arrival": {"value": "p-109"}, "adopted": {"value": "p-423"}});
                get["requestBody"] = serde_json::json!({"description": "Optional filter settings.", "content":{
                    "application/json":{"examples":{"withOwner":{"value":{"includeOwner":true}}}}
                }});
                get["responses"]["200"]["headers"] =
                    serde_json::json!({"X-Catalog-Revision":{"schema":{"type":"string"}}});
                get["responses"]["200"]["links"] = serde_json::json!({"owner":{"operationId":"getOwner"}});
                get["x-catalog"] = serde_json::json!({"visibility":"public"});
            }
        }
        if matches!(page.as_str(), "docs-edit-header" | "docs-edit-param" | "docs-overlay") && mode == 2 {
            document["components"] = serde_json::json!({"parameters": {"Trace": {"name": "trace", "in": "header", "schema": {"type": "string"}}}});
            document["paths"]["/pets/{petId}"]["parameters"] =
                serde_json::json!([{"name": "tenant", "in": "header", "schema": {"type": "string"}}]);
            let get = &mut document["paths"]["/pets/{petId}"]["get"];
            get["operationId"] = "getPet".into();
            let parameters = get["parameters"].as_array_mut().unwrap();
            parameters.push(serde_json::json!({"name": "limit", "in": "query", "schema": {"type": "integer"}}));
            parameters.push(serde_json::json!({"$ref": "#/components/parameters/Trace"}));
            get["requestBody"] = serde_json::json!({"required": true, "content": {
                "application/json": {"schema": {"type": "object", "properties": {"name": {"type": "string"}}}},
                "application/xml": {}
            }});
            get["responses"]["default"] = serde_json::json!({"$ref": "#/components/responses/Error"});
        }
        if page == "docs-edit-response-reference" {
            document["paths"]["/pets/{petId}"]["get"] = serde_json::json!({
                "summary": "Get pet",
                "responses": {
                    "200": {"description": "The pet record."},
                    "400": {"$ref": if mode == 2 { "https://example.test/responses.json#/InvalidInput" }
                        else { "#/components/responses/BadRequest" }}
                }
            });
            if mode != 0 {
                document["components"]["responses"] = serde_json::json!({
                    "BadRequest": {"description": "The query is invalid."},
                    "InvalidInput": {"description": "A catalog ID is required.", "content": {
                        "application/json": {"schema": {"type": "object"}, "example": {"message": "Missing catalog ID"}}
                    }}
                });
            }
        }
        if page == "problems" && mode == 1 {
            document["paths"]["/pets/{petId}"]["get"]["operationId"] = "getPet".into();
        }
        project.openapi = Some(document.clone());
        project.openapi_source = serde_json::to_string_pretty(&document).unwrap();
        project.openapi_format = "json".into();
        project.environments = vec![Environment {
            name: "OpenAPI".into(),
            values: serde_json::json!({"petId": "cat/one"}),
            ..Environment::default()
        }];
        project.active_env = "OpenAPI".into();
        if mode != 0 {
            project.requests.insert(
                0,
                Request {
                    name: "Get pet".into(),
                    method: "GET".into(),
                    url: "https://api.example.test/v1/pets/{{petId}}".into(),
                    openapi_operation: Some("/paths/~1pets~1{petId}/get".into()),
                    openapi_path_parameters: vec!["petId".into()],
                    ..Request::default()
                },
            );
        }
        // A hand-written request beside the contract, and the dialogs that move work in and out of it.
        if step_page.contains(&page.as_str()) && page != "delete-operation" {
            project.requests.push(Request {
                name: "Photo of a pet".into(),
                method: if mode == 0 && page == "attach" { "PUT" } else { "GET" }.into(),
                url: if mode == 2 {
                    "{{host}}/a/very/long/base/path/that/goes/on/pets/42?size=large&token={{token}}".into()
                } else if mode == 0 {
                    "{{host}}/pets/{{petId}}".into()
                } else if page == "promote" {
                    "https://staging.example.test/pets/42/photos/7".into()
                } else {
                    "https://staging.example.test/pets/42".into()
                },
                ..Request::default()
            });
            let last = project.requests.len() - 1;
            ws.select(Sel {
                project: 0,
                folder: None,
                request: Some(last),
            });
            return ws;
        }
        if page == "delete-operation" {
            ws.select_operation(0, 0);
            return ws;
        }
        // The Body tab of a case. Empty and single: the button offering the sample. Many: the sample filled in.
        if page == "fill-body" {
            let document = project.openapi.as_mut().unwrap();
            document["paths"]["/pets/{petId}"]["get"]["requestBody"] = serde_json::json!({"content": {"application/json": {
                "schema": {"type": "object", "properties": {"name": {"type": "string"}, "age": {"type": "integer"},
                    "tags": {"type": "array", "items": {"type": "string"}}}}}}});
            let document = document.clone();
            let mut case = Request {
                name: "Get pet".into(),
                url: "https://api.example.test/v1/pets/{{petId}}".into(),
                openapi_operation: Some("/paths/~1pets~1{petId}/get".into()),
                openapi_path_parameters: vec!["petId".into()],
                ..Request::default()
            };
            if mode == 2 {
                openapi::fill_body(&document, &mut case);
            }
            project.requests = vec![case];
            ws.select(Sel {
                project: 0,
                folder: None,
                request: Some(0),
            });
            return ws;
        }
        // The Try states. Empty: values missing. Single: ready. Many: several reasons and path parameters.
        if page == "try" {
            if mode == 0 {
                project.environments[0].values = serde_json::json!({});
                project.requests = vec![Request {
                    name: "Get pet".into(),
                    url: "https://api.example.test/v1/pets/{{petId}}".into(),
                    openapi_operation: Some("/paths/~1pets~1{petId}/get".into()),
                    openapi_path_parameters: vec!["petId".into()],
                    ..Request::default()
                }];
                let document = project.openapi.as_mut().unwrap();
                document["paths"]["/pets/{petId}"]["get"]["parameters"] =
                    serde_json::json!([{"name": "petId", "in": "path", "required": true}]);
            } else if mode == 2 {
                let names = [
                    "petId",
                    "ownerId",
                    "aVeryLongPathParameterNameThatMustBeElided",
                    "visitId",
                ];
                let document = project.openapi.as_mut().unwrap();
                document["components"] = serde_json::json!({"securitySchemes": {"key": {"type": "mutualTLS"}}});
                let get = &mut document["paths"]["/pets/{petId}"]["get"];
                get["requestBody"] = serde_json::json!({"required": true, "content": {}});
                get["security"] = serde_json::json!([{"key": []}]);
                get["parameters"] = names
                    .iter()
                    .map(|name| serde_json::json!({"name": name, "in": "path", "required": true}))
                    .collect();
                project.requests[0].openapi_path_parameters = names.map(String::from).to_vec();
                project.requests[0].openapi_path_values = vec![KeyValue::new("ownerId", "{{owner}}")];
            } else {
                project.requests[0].openapi_path_values = vec![KeyValue::new("petId", "cat/two")];
            }
            ws.select(Sel {
                project: 0,
                folder: None,
                request: Some(0),
            });
        } else if page == "openapi-project" {
            ws.select_project(0);
        } else if matches!(
            page.as_str(),
            "openapi-docs"
                | "docs-draft"
                | "docs-edit-header"
                | "docs-edit-response-reference"
                | "docs-details"
                | "docs-details-expanded"
                | "docs-edit-entry"
                | "docs-edit-param"
                | "docs-overlay"
                | "docs-draft-only"
                | "design-remove"
                | "draft-try"
                | "authorize"
                | "source"
                | "source-find"
                | "problems"
        ) || mode == 0
        {
            let index = openapi::operations(project.openapi.as_ref().unwrap())
                .iter()
                .position(|operation| operation.pointer == "/paths/~1pets~1{petId}/get")
                .unwrap();
            ws.select_operation(0, index);
        } else {
            ws.select(Sel {
                project: 0,
                folder: None,
                request: Some(0),
            });
        }
        return ws;
    }
    if std::env::var("FASTAPICLIENT_PAGE").as_deref() == Ok("folder-menu") {
        if ws.projects.is_empty() {
            ws.add_project("Sample API");
        }
        if ws.projects[0].folders.is_empty() {
            ws.add_folder("Sample folder");
        }
    }
    let first_request = ws.projects.first().map(|p| {
        // Many: the first request of the first folder; otherwise the first one directly under the project.
        let folder = (!p.folders.is_empty()).then_some(0);
        Sel {
            project: 0,
            folder,
            request: Some(0),
        }
    });
    match std::env::var("FASTAPICLIENT_SELECT").as_deref() {
        Ok("project") => {}
        // The second project (long name), to see that the tree only shows the active one.
        Ok("other") => {
            ws.select_project(1);
        }
        Ok("folder") => {
            ws.select(Sel {
                project: 0,
                folder: Some(0),
                request: None,
            });
        }
        _ => {
            if let Some(s) = first_request {
                ws.select(s);
            }
        }
    }
    ws
}

/// The export or import dialog after an attempt: a success, a long path, or a failure, depending on the fixture mode.
/// `dialog`: 0 export, 1 import, 2 import with Insomnia, 3 import with OpenAPI, 4 HTML export.
pub fn transfer(ui: &Main, mode: usize, dialog: i32) {
    let (kind, detail) = match (mode, dialog) {
        (1, 4) => (1, "/home/ana/Sample_API.html"),
        (2, 4) => (13, "/home/ana/documents/work/projects/pets/documentation/2026"),
        (3, 4) => (14, "Payments_with_a_very_long_project_name.html"),
        (1, 0) => (1, "/home/ana/Sample_API.fastapiclient.json"),
        (1, 5) => (1, "/home/ana/Sample_API.openapi.yaml"),
        (2, 5) => (13, "/home/ana/documents/work/projects/pets/contracts/2026"),
        (1, 3) => (20, "Pet Store"),
        (3, 3) => (19, "2.0.0"),
        (2, 3) => (20, "Pet Store"),
        (1, _) => (2, "Sample API"),
        (2, 0) => (
            13,
            "/home/ana/documents/work/projects/payments/exports/2026/a-very-long-folder-name",
        ),
        (2, 1) => (12, "3"),
        (2, _) => (10, ""),
        (3, 0) => (14, "Payments_with_a_very_long_project_name.fastapiclient.json"),
        (3, 1) => (8, "expected value at line 1 column 1"),
        (3, _) => (11, "mapping values are not allowed in this context at line 3 column 7"),
        _ => (-1, ""),
    };
    ui.set_transfer_count(3);
    ui.set_transfer_ready(5);
    ui.set_transfer_unsupported(1);
    ui.set_transfer_kind(kind);
    ui.set_transfer_detail(detail.into());
    if dialog == 4 {
        match mode {
            1 => ui.set_transfer_html_path(detail.into()),
            2 => ui.set_transfer_html_path(
                "/home/ana/documents/work/projects/pets/documentation/2026/Pet_Store.html".into(),
            ),
            _ => {}
        }
    }
}

/// The environment editor with a half-typed value, to see the validation message.
pub fn env_error(ui: &Main) {
    ui.set_env_text("{\n  \"host\": ".into());
    ui.set_env_dirty(true);
    ui.set_env_error_kind(1);
    ui.set_env_error_detail("EOF while parsing a value at line 2 column 10".into());
}

/// Payload validation states without reading files or resolving variables.
pub fn payload(ui: &Main, mode: usize, page: &str) {
    ui.set_tab(2);
    if page == "payload-empty" {
        ui.set_body_type(if mode == 2 { 4 } else { 3 });
        ui.set_body_text("".into());
        return;
    }
    if mode == 0 {
        return;
    }
    if page == "validation-limit" {
        ui.set_body_type(3);
        ui.set_body_text(format!("[0]{}", " ".repeat(fastapiclient_core::http::AUTO_TEXT_LIMIT)).into());
        return;
    }
    if matches!(page, "highlight-json" | "highlight-xml" | "highlight-limit") {
        let (kind, text) = if page == "highlight-json" {
            (3, "{\n    \"user\": {\"猫\\\"key\": \"value: \\\"café\\\"\"},\n    \"count\": 12.5,\n    \"flags\": [true, false, null]\n}\n".to_string())
        } else if page == "highlight-xml" {
            (
                4,
                "<root>\n\t<!-- first\nsecond -->\n\t<user name=\"猫\">na\u{303}o &amp; café</user>\n</root>\n"
                    .to_string(),
            )
        } else {
            let size = fastapiclient_core::http::AUTO_TEXT_LIMIT + usize::from(mode == 2);
            let text = format!("[0]{}", " ".repeat(size - 3));
            (3, text)
        };
        ui.set_body_type(kind);
        ui.set_body_text(text.clone().into());
        ui.set_has_response(true);
        crate::highlight::response(ui, &text, "");
        ui.set_search_open(false);
        ui.set_has_response(true);
        ui.set_request_log(SAMPLE_LOG.into());
        return;
    }
    if page == "payload-lines" {
        let lines = if mode == 1 { 10 } else { 100 };
        let mut text = String::from("{\n");
        for n in 2..lines - 1 {
            text.push_str(&format!("    \"line{n}\": {n},\n"));
        }
        text.push_str(&format!("    \"long\": \"{}\"\n}}", "abcdef0123456789".repeat(18)));
        ui.set_body_type(3);
        ui.set_body_text(text.into());
        return;
    }
    let (kind, text) = match (page, mode) {
        ("validation-json", 1) => (3, "{\n    // A comment is accepted\n    \"name\": \"Ana\"\n}"),
        ("validation-json", 2) => (3, "{\n    \"name\": \"Ana\",\n}"),
        ("validation-json", _) => (3, "{\n    \"count\": {{count}}\n}"),
        ("payload-errors", 1) => (3, "{\n    \"name\": \"Ana”\n}"),
        ("payload-errors", 2) => (3, "{\n    \"name\": \"Ana\tSilva\"\n}"),
        ("payload-errors", _) => (3, "{\n    \"name\": ”Ana”\n}"),
        ("validation-xml", 1) => (4, "<user>\n    <name>Ana</name>\n</user>"),
        ("validation-xml", 2) => (4, "<user>\n    <name>Ana</user>"),
        ("validation-xml", _) => (4, "<user>{{name}}</user>"),
        _ => (4, "<!DOCTYPE user SYSTEM \"user.dtd\">\n<user/>"),
    };
    ui.set_body_type(kind);
    ui.set_body_text(text.into());
}

const SAMPLE_LOG: &str = "> POST https://api.shop.com/users?id=1\n> Authorization: Bearer t0k\n> Content-Type: application/json\n> Content-Length: 15\n\n{\"name\":\"Ana\"}";

/// The response panel is not part of the model, so it is filled on its own.
pub fn response(ui: &Main, mode: usize) {
    match mode {
        1 => {
            ui.set_has_response(true);
            ui.set_status(200);
            ui.set_reason("OK".into());
            ui.set_time_ms(87);
            ui.set_size_bytes(143);
            let compact = r#"{"id":1,"data":"Ops, n\u00e3o foi poss\u00edvel realizar essa a\u00e7\u00e3o, tente novamente.","name":"Ana","tags":["a","b"],"address":{"city":"Recife","zip":null}}"#;
            crate::highlight::response(ui, compact, "application/json");
            ui.set_search_text("a".into());
            ui.set_search_open(true);
            ui.set_request_log(SAMPLE_LOG.into());
            ui.set_response_headers("content-type: application/json\ncontent-length: 143".into());
        }
        2 => {
            ui.set_has_response(true);
            ui.set_status(404);
            ui.set_reason("Not Found".into());
            ui.set_time_ms(1234);
            ui.set_size_bytes(1_048_576);
            ui.set_truncated(true);
            ui.set_warning_vars("host, token".into());
            ui.set_request_log(SAMPLE_LOG.into());
            let lines: Vec<String> = (1..=80)
                .map(|n| format!("line {n}: not found, and a long tail to check wrapping of text that does not fit"))
                .collect();
            crate::highlight::response(ui, &lines.join("\n"), "text/plain");
            let headers: Vec<String> = (1..=15).map(|n| format!("x-header-{n}: value {n}")).collect();
            ui.set_response_headers(headers.join("\n").into());
        }
        3 => {
            ui.set_error_kind(5);
            ui.set_error_detail("Connection refused (os error 111)".into());
            ui.set_request_log(SAMPLE_LOG.into());
        }
        _ => {}
    }
}
