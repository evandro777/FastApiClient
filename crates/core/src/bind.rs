//! Moves work between loose requests and the contract: attach a request to an operation, create an operation from
//! one, or delete an operation. Only names and shapes ever enter the contract, never the request's values.
use serde_json::{Map, Value, json};

use crate::{
    contract::{self, ApplyError, Edit},
    model::{Body, KeyValue, Project, Request},
    openapi,
};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// An unapplied draft would be applied along with this change, or bring the old state back later.
    Draft,
    /// The request or operation is not there any more.
    Missing,
    /// The request's method differs from the operation's, or is not one OpenAPI has.
    Method,
    /// Not a route: it must start with `/` and hold only literal text and `{name}` segments.
    Route,
    /// The contract already has this operation.
    Exists,
    /// The contract has errors, listed in Source.
    Invalid,
}

/// Where a request lives in its project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub folder: Option<usize>,
    pub request: usize,
}

pub fn request(project: &Project, slot: Slot) -> Option<&Request> {
    match slot.folder {
        Some(f) => project.folders.get(f)?.requests.get(slot.request),
        None => project.requests.get(slot.request),
    }
}

fn request_mut(project: &mut Project, slot: Slot) -> Option<&mut Request> {
    match slot.folder {
        Some(f) => project.folders.get_mut(f)?.requests.get_mut(slot.request),
        None => project.requests.get_mut(slot.request),
    }
}

struct Url {
    base: String,
    /// Segments after the base, without empty ones.
    segments: Vec<String>,
    trailing_slash: bool,
    query: String,
}

/// Position of the first `wanted` outside `{{…}}`.
fn outside(text: &str, wanted: &[char]) -> Option<usize> {
    let mut depth = 0usize;
    let bytes = text.as_bytes();
    for (i, c) in text.char_indices() {
        match c {
            '{' if bytes.get(i + 1) == Some(&b'{') => depth += 1,
            '}' if i > 0 && bytes[i - 1] == b'}' => depth = depth.saturating_sub(1),
            _ if depth == 0 && wanted.contains(&c) => return Some(i),
            _ => {}
        }
    }
    None
}

/// `None` for text with no recognizable base: neither `http(s)://`, a leading template nor `/`.
fn split(url: &str) -> Option<Url> {
    let url = url.trim();
    let url = outside(url, &['#']).map_or(url, |i| &url[..i]);
    let (url, query) = outside(url, &['?']).map_or((url, ""), |i| (&url[..i], &url[i + 1..]));
    let start = if let Some(rest) = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")) {
        url.len() - rest.len()
    } else if url.starts_with("{{") {
        url.find("}}")? + 2
    } else if url.starts_with('/') {
        0
    } else {
        return None;
    };
    let end = outside(&url[start..], &['/']).map_or(url.len(), |i| start + i);
    let mut path = &url[end..];
    let trailing_slash = path.len() > 1 && path.ends_with('/');
    let mut segments = vec![];
    while !path.is_empty() {
        let next = outside(path, &['/']).unwrap_or(path.len());
        if next > 0 {
            segments.push(path[..next].to_owned());
        }
        path = path.get(next + 1..).unwrap_or("");
    }
    Some(Url {
        base: url[..end].to_owned(),
        segments,
        trailing_slash,
        query: query.to_owned(),
    })
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let hex = |b: u8| (b as char).to_digit(16);
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if let (b'%', Some(&high), Some(&low)) = (bytes[i], bytes.get(i + 1), bytes.get(i + 2))
            && let (Some(high), Some(low)) = (hex(high), hex(low))
        {
            out.push((high * 16 + low) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// `{name}` of a route segment.
fn parameter(segment: &str) -> Option<&str> {
    segment.strip_prefix('{')?.strip_suffix('}')
}

/// The route a request's URL suggests: `{{id}}` segments become `{id}`, literal ones stay for the user to edit.
pub fn propose_route(url: &str) -> Option<String> {
    let url = split(url)?;
    let mut route = String::new();
    for segment in &url.segments {
        route.push('/');
        if let Some(name) = segment.strip_prefix("{{").and_then(|s| s.strip_suffix("}}")) {
            let name = name.trim();
            if !openapi::safe_parameter_name(name) || name.contains(['{', '}', '(', ' ']) {
                return None;
            }
            route.push_str(&format!("{{{name}}}"));
        } else if segment.contains(['{', '}']) {
            return None;
        } else {
            route.push_str(segment);
        }
    }
    if route.is_empty() || url.trailing_slash {
        route.push('/');
    }
    Some(route)
}

/// Binds a loose request to an operation. The route comes from the operation; the base address, query, headers,
/// body and auth stay the request's own, and literal path segments become its path values.
pub fn attach(project: &mut Project, slot: Slot, pointer: &str) -> Result<(), Error> {
    if project.openapi_draft.is_some() {
        return Err(Error::Draft);
    }
    let document = project.openapi.as_ref().ok_or(Error::Missing)?;
    let operation = openapi::operations(document)
        .into_iter()
        .find(|o| o.pointer == pointer)
        .ok_or(Error::Missing)?;
    let old = request(project, slot).ok_or(Error::Missing)?;
    if !old.method.eq_ignore_ascii_case(operation.method) {
        return Err(Error::Method);
    }
    let derived = openapi::case(project, document, &operation);
    let names = derived.openapi_path_parameters;
    let route = openapi::templated(operation.path, &names);
    let wanted: Vec<&str> = operation.path.split('/').filter(|s| !s.is_empty()).collect();
    let mut values = vec![];
    let mut query = old.query.clone();
    let base = match split(&old.url) {
        Some(url) => {
            for pair in url.query.split('&').filter(|p| !p.is_empty()) {
                let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                query.push(KeyValue::new(&decode(key), &decode(value)));
            }
            // The route is the tail of the old path; whatever precedes it is part of the base.
            let from = url.segments.len().checked_sub(wanted.len());
            let fits = from.is_some_and(|from| {
                (wanted.iter().zip(&url.segments[from..])).all(|(w, s)| parameter(w).is_some() || w == s)
            });
            match from {
                Some(from) if fits => {
                    for (w, segment) in wanted.iter().zip(&url.segments[from..]) {
                        let Some(name) = parameter(w) else { continue };
                        if segment != &format!("{{{{{name}}}}}") {
                            let value = if segment.contains("{{") {
                                segment.clone()
                            } else {
                                decode(segment)
                            };
                            values.push(KeyValue::new(name, &value));
                        }
                    }
                    let prefix: String = url.segments[..from].iter().map(|s| format!("/{s}")).collect();
                    format!("{}{prefix}", url.base)
                }
                _ => url.base,
            }
        }
        None => derived.url.strip_suffix(&route).unwrap_or_default().to_owned(),
    };
    let target = request_mut(project, slot).ok_or(Error::Missing)?;
    target.url = format!("{base}{route}");
    target.query = query;
    target.openapi_operation = Some(pointer.to_owned());
    target.openapi_path_parameters = names;
    target.openapi_path_values = values;
    target.openapi_server_required = base.starts_with("{{_openapi_server}}");
    Ok(())
}

/// The names the new operation declares. Values stay in the request.
fn declared(request: &Request, route: &str) -> Result<Vec<Value>, Error> {
    let mut parameters = vec![];
    for segment in route.split('/').filter(|s| !s.is_empty()) {
        match parameter(segment) {
            Some(name) if openapi::safe_parameter_name(name) && !name.contains(['{', '}']) => {
                parameters.push(json!({"name": name, "in": "path", "required": true, "schema": {"type": "string"}}));
            }
            None if !segment.contains(['{', '}']) => {}
            _ => return Err(Error::Route),
        }
    }
    let url_query = split(&request.url).map(|u| u.query).unwrap_or_default();
    let from_url = url_query.split('&').map(|p| decode(p.split('=').next().unwrap_or("")));
    let query = request.query.iter().filter(|p| p.enabled).map(|p| p.key.clone());
    let headers = request.headers.iter().filter(|p| p.enabled).map(|p| p.key.clone());
    let mut seen = std::collections::HashSet::new();
    for (name, location) in query
        .chain(from_url)
        .map(|n| (n, "query"))
        .chain(headers.map(|n| (n, "header")))
    {
        // The body, Auth settings and cookies own these.
        let owned = location == "header"
            && ["accept", "content-type", "authorization", "cookie", "content-length"]
                .iter()
                .any(|h| name.eq_ignore_ascii_case(h));
        if !owned && openapi::safe_parameter_name(&name) && seen.insert((name.to_ascii_lowercase(), location)) {
            parameters.push(json!({"name": name, "in": location, "schema": {"type": "string"}}));
        }
    }
    Ok(parameters)
}

fn media_type(body: &Body) -> Option<&'static str> {
    match body {
        Body::None => None,
        Body::Json(_) => Some("application/json"),
        Body::Xml(_) => Some("application/xml"),
        Body::FormUrl(_) => Some("application/x-www-form-urlencoded"),
        Body::FormData(_) => Some("multipart/form-data"),
        Body::File(_) => Some("application/octet-stream"),
    }
}

/// Creates the operation this request exercises at `route` and attaches the request to it. A project without a
/// contract gets a minimal one. Returns the operation's pointer; on error the project is untouched.
pub fn promote(project: &mut Project, slot: Slot, route: &str) -> Result<String, Error> {
    if project.openapi_draft.is_some() {
        return Err(Error::Draft);
    }
    let old = request(project, slot).ok_or(Error::Missing)?;
    let method = old.method.to_ascii_lowercase();
    if !openapi::METHODS.contains(&method.as_str()) {
        return Err(Error::Method);
    }
    let route = route.trim();
    if !route.starts_with('/') || route.contains(['?', '#']) || route.chars().any(|c| c.is_whitespace()) {
        return Err(Error::Route);
    }
    let mut operation = Map::new();
    operation.insert("summary".into(), old.name.clone().into());
    let parameters = declared(old, route)?;
    if !parameters.is_empty() {
        operation.insert("parameters".into(), parameters.into());
    }
    if let Some(media) = media_type(&old.body) {
        operation.insert("requestBody".into(), json!({"content": {media: {}}}));
    }
    // OpenAPI 3.0 requires at least one response.
    operation.insert("responses".into(), json!({"default": {"description": "Response"}}));

    let mut next = project.clone();
    let document = next.openapi.get_or_insert_with(|| {
        next.openapi_format = "json".into();
        minimal(&next.name)
    });
    let mut changed = document.clone();
    let root = changed.as_object_mut().ok_or(Error::Invalid)?;
    let paths = root.entry("paths").or_insert_with(|| json!({}));
    let item = paths
        .as_object_mut()
        .ok_or(Error::Invalid)?
        .entry(route)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(Error::Invalid)?;
    if item.contains_key(&method) {
        return Err(Error::Exists);
    }
    item.insert(method.clone(), operation.into());
    let text = openapi::write(&changed, &next.openapi_format).ok_or(Error::Invalid)?;
    contract::set_text(&mut next, &text);
    apply(&mut next)?;
    let pointer = format!("/paths/{}/{method}", contract::escape(route));
    attach(&mut next, slot, &pointer)?;
    *project = next;
    Ok(pointer)
}

fn minimal(title: &str) -> Value {
    json!({"openapi": "3.1.0", "info": {"title": title, "version": "1.0.0"}, "paths": {}})
}

/// Gives a project without a contract an empty one, to design from scratch. On error the project is untouched.
pub fn new_contract(project: &mut Project) -> Result<(), Error> {
    if project.openapi_draft.is_some() {
        return Err(Error::Draft);
    }
    if project.openapi.is_some() {
        return Err(Error::Exists);
    }
    let mut next = project.clone();
    next.openapi_format = "json".into();
    let text = openapi::write(&minimal(&next.name), &next.openapi_format).ok_or(Error::Invalid)?;
    contract::set_text(&mut next, &text);
    apply(&mut next)?;
    *project = next;
    Ok(())
}

fn apply(project: &mut Project) -> Result<(), Error> {
    contract::apply(project, true).map_err(|e| match e {
        ApplyError::Unparsed(_) | ApplyError::Invalid(_) | ApplyError::Orphaned(_) => Error::Invalid,
    })
}

/// Removes the operation from the contract, with its cases or leaving them unbound. On error nothing changes.
pub fn delete_operation(project: &mut Project, pointer: &str, delete_cases: bool) -> Result<(), Error> {
    if project.openapi_draft.is_some() {
        return Err(Error::Draft);
    }
    let document = project.openapi.as_ref().ok_or(Error::Missing)?;
    if !openapi::operations(document).iter().any(|o| o.pointer == pointer) {
        return Err(Error::Missing);
    }
    let mut next = project.clone();
    if delete_cases {
        let bound = |r: &Request| r.openapi_operation.as_deref() == Some(pointer);
        next.requests.retain(|r| !bound(r));
        for folder in &mut next.folders {
            folder.requests.retain(|r| !bound(r));
        }
    }
    contract::edit(&mut next, pointer, Edit::Remove).map_err(|_| Error::Invalid)?;
    // A path with no operation left would be an empty shell in the contract.
    let path = pointer.rsplit_once('/').map_or("", |p| p.0);
    let draft = contract::parse(&contract::text(&next)).map_err(|_| Error::Invalid)?.0;
    let empty = draft
        .pointer(path)
        .and_then(Value::as_object)
        .is_some_and(|item| !openapi::METHODS.iter().any(|m| item.contains_key(*m)) && !item.contains_key("$ref"));
    if empty {
        contract::edit(&mut next, path, Edit::Remove).map_err(|_| Error::Invalid)?;
    }
    apply(&mut next)?;
    *project = next;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        http,
        model::{Auth, Environment, Folder},
        workspace::{Sel, Workspace},
    };

    const ROOT: Slot = Slot {
        folder: None,
        request: 0,
    };

    #[test]
    fn a_new_contract_is_valid_applied_and_only_added_once() {
        let mut p = Project::new("Mine");
        new_contract(&mut p).unwrap();
        assert!(p.openapi_draft.is_none() && contract::text(&p).contains("\"Mine\""));
        let document = p.openapi.clone().unwrap();
        assert!(contract::validate(&document).errors.is_empty());
        let reloaded: Project = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(reloaded.openapi, Some(document));
        assert_eq!(new_contract(&mut p), Err(Error::Exists));
    }

    fn collection() -> Project {
        let mut p = Project::new("Mine");
        p.environments = vec![Environment {
            name: "local".into(),
            values: json!({"host": "https://internal.example", "k": "s3cret-key"}),
            ..Environment::default()
        }];
        p.active_env = "local".into();
        p.requests = vec![Request {
            name: "Update user".into(),
            method: "POST".into(),
            url: "{{host}}/v1/users/4%202?trace=s3cret-trace".into(),
            query: vec![KeyValue::new("api_key", "{{k}}")],
            headers: vec![
                KeyValue::new("X-Tenant", "s3cret-tenant"),
                KeyValue::new("Authorization", "Bearer s3cret-token"),
            ],
            auth: Auth::Bearer("s3cret-auth".into()),
            body: Body::Json(r#"{"password":"s3cret-password"}"#.into()),
            ..Request::default()
        }];
        p
    }

    #[test]
    fn promoting_publishes_names_only_and_the_request_still_goes_to_the_same_place() {
        let mut p = collection();
        let before = http::prepare(&p, &[], &p.requests[0]).unwrap().url;
        assert_eq!(propose_route(&p.requests[0].url).unwrap(), "/v1/users/4%202");
        let pointer = promote(&mut p, ROOT, "/users/{userId}").unwrap();

        let published = openapi::export(&p, "json").unwrap();
        for private in ["s3cret", "internal.example", "4%202", "4 2", "{{"] {
            assert!(!published.contains(private), "{private} in {published}");
        }
        for name in ["userId", "api_key", "trace", "X-Tenant", "application/json"] {
            assert!(published.contains(name), "{name} in {published}");
        }
        assert!(!published.contains("Authorization"));

        let case = &p.requests[0];
        assert_eq!(case.openapi_operation.as_deref(), Some(pointer.as_str()));
        assert_eq!(case.url, "{{host}}/v1/users/{{userId}}");
        assert_eq!(case.openapi_path_values, [KeyValue::new("userId", "4 2")]);
        assert!(openapi::readiness(&p, &[], case).is_empty());
        let after = http::prepare(&p, &[], case).unwrap().url;
        assert!(after.starts_with("https://internal.example/v1/users/4%202?"), "{after}");
        assert!(before.contains("api_key=s3cret-key") && after.contains("api_key=s3cret-key"));
        assert_eq!(promote(&mut p, ROOT, "/users/{userId}"), Err(Error::Exists));
    }

    #[test]
    fn promote_refuses_what_it_cannot_describe() {
        let mut p = collection();
        for route in ["users", "/a?b", "/a b", "/{x}.json", "/{{x}}"] {
            assert_eq!(promote(&mut p, ROOT, route), Err(Error::Route), "{route}");
        }
        assert_eq!(p, {
            let mut fresh = collection();
            fresh.id = p.id.clone();
            fresh
        });
        assert_eq!(propose_route("{{host}}/a/{{ $prompt('x/y') }}"), None);
        assert_eq!(propose_route("{{host}}/a/{{id}}/").unwrap(), "/a/{id}/");
    }

    fn contract_project() -> Project {
        openapi::import(
            r#"{"openapi":"3.0.3","info":{"title":"D","version":"1"},"servers":[{"url":"https://e.test/v1"}],"paths":{"/pets/{petId}":{"get":{"parameters":[{"name":"petId","in":"path","required":true,"schema":{"type":"string"}}],"responses":{"200":{"description":"ok"}}}}}}"#,
        )
        .unwrap()
        .0
    }

    const GET: &str = "/paths/~1pets~1{petId}/get";

    #[test]
    fn attaching_keeps_the_base_and_values_and_leaves_other_cases_alone() {
        let mut p = contract_project();
        let other = p.requests[0].clone();
        p.requests.push(Request {
            name: "Mine".into(),
            url: "https://staging.test/api/pets/7".into(),
            ..Request::default()
        });
        let slot = Slot {
            folder: None,
            request: 1,
        };
        attach(&mut p, slot, GET).unwrap();
        assert_eq!(p.requests[1].url, "https://staging.test/api/pets/{{petId}}");
        assert_eq!(p.requests[1].openapi_path_values, [KeyValue::new("petId", "7")]);
        assert_eq!(p.requests[0], other);
        assert!(openapi::readiness(&p, &[], &p.requests[1]).is_empty());

        // Apply renames the route of both, and moves only the case still on the contract's server.
        let text = contract::text(&p)
            .replace("/pets/{petId}", "/animals/{petId}")
            .replace("https://e.test/v1", "https://new.test");
        contract::set_text(&mut p, &text);
        contract::apply(&mut p, true).unwrap();
        // A route renamed only in the text is a removal plus an addition with another shape.
        assert_eq!(p.requests[1].openapi_operation, None);

        let mut p = contract_project();
        p.requests.push(Request {
            url: "https://staging.test/api/pets/7".into(),
            ..Request::default()
        });
        attach(&mut p, slot, GET).unwrap();
        let text = contract::text(&p).replace("https://e.test/v1", "https://new.test");
        contract::set_text(&mut p, &text);
        contract::apply(&mut p, false).unwrap();
        assert_eq!(p.requests[0].url, "https://new.test/pets/{{petId}}");
        assert_eq!(p.requests[1].url, "https://staging.test/api/pets/{{petId}}");

        p.requests[1].method = "PUT".into();
        p.requests[1].openapi_operation = None;
        assert_eq!(attach(&mut p, slot, GET), Err(Error::Method));
        p.openapi_draft = Some("{".into());
        assert_eq!(attach(&mut p, slot, GET), Err(Error::Draft));
        assert_eq!(delete_operation(&mut p, GET, true), Err(Error::Draft));
    }

    #[test]
    fn deleting_the_last_case_leaves_the_operation() {
        let p = contract_project();
        let contract = p.openapi.clone();
        let mut ws = Workspace::new(vec![p]);
        ws.select(Sel {
            project: 0,
            folder: None,
            request: Some(0),
        });
        ws.delete();
        assert!(ws.projects[0].requests.is_empty());
        assert_eq!(ws.projects[0].openapi, contract);
    }

    #[test]
    fn deleting_an_operation_keeps_or_deletes_its_cases() {
        for delete_cases in [false, true] {
            let mut p = contract_project();
            p.folders = vec![Folder {
                requests: vec![p.requests[0].clone()],
                ..Folder::default()
            }];
            delete_operation(&mut p, GET, delete_cases).unwrap();
            let left: Vec<_> = p.requests.iter().chain(&p.folders[0].requests).collect();
            assert_eq!(left.len(), if delete_cases { 0 } else { 2 });
            assert!(left.iter().all(|r| r.openapi_operation.is_none()));
            assert_eq!(p.openapi.as_ref().unwrap()["paths"], json!({}));
            assert_eq!((&p.openapi_draft, p.openapi_moves.len()), (&None, 0));
        }
    }
}
