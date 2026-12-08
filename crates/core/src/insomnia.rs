//! Import of an Insomnia v5 export (`collection.insomnia.rest/5.x` or `spec.insomnia.rest/5.x`, YAML). The file is
//! read as loose data (`serde_json::Value`) on purpose: Insomnia's schema has a dozen auth kinds and several request
//! kinds, and only a handful of fields map onto this app, so typed structs would mostly be ignored fields.
use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::exchange::ImportError;
use crate::model::{Auth, Basic, Body, Environment, Folder, Grant, KeyValue, OAuth2, Project, Request};

/// A value as text; null is empty, a number or bool is written out.
fn text(v: &Value) -> String {
    match v {
        Value::String(x) => x.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The text of a field; a missing one is empty.
fn s(v: &Value, key: &str) -> String {
    v.get(key).map_or_else(String::new, text)
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// Insomnia's display order. Missing keys sort last, and the sort is stable, so those keep their file order.
fn sorted(items: &[Value]) -> Vec<&Value> {
    let key = |v: &Value| v.pointer("/meta/sortKey").and_then(Value::as_f64).unwrap_or(f64::MAX);
    let mut out: Vec<&Value> = items.iter().collect();
    out.sort_by(|a, b| key(a).total_cmp(&key(b)));
    out
}

/// `{{ _.name }}` becomes `{{name}}` (Insomnia's root-variable prefix). Anything else, including `{% tags %}`, stays.
fn tpl(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(start) = rest.find("{{") {
        let Some(len) = crate::resolve::expression_end(&rest[start + 2..]) else {
            break;
        };
        let inner = &rest[start + 2..start + 2 + len];
        out.push_str(&rest[..start]);
        match inner.trim().strip_prefix("_.") {
            Some(name) => out.push_str(&format!("{{{{{name}}}}}")),
            None => out.push_str(&rest[start..start + 2 + len + 2]),
        }
        rest = &rest[start + 2 + len + 2..];
    }
    out.push_str(rest);
    out
}

fn pairs(items: &[Value]) -> Vec<KeyValue> {
    items
        .iter()
        .map(|p| KeyValue {
            key: tpl(&s(p, "name")),
            value: tpl(&s(p, "value")),
            description: s(p, "description"),
            enabled: !flag(p, "disabled"),
        })
        .collect()
}

fn body(b: &Value) -> Body {
    let mime = s(b, "mimeType");
    let text = tpl(&s(b, "text"));
    // shortcut: file fields of a multipart body are dropped (FormData has none); upgrade when the model gets them.
    let fields = || -> Vec<Value> {
        list(b, "params")
            .iter()
            .filter(|p| s(p, "type") != "file" && s(p, "fileName").is_empty())
            .cloned()
            .collect()
    };
    if mime.starts_with("multipart/form-data") {
        Body::FormData(pairs(&fields()))
    } else if mime == "application/x-www-form-urlencoded" {
        Body::FormUrl(pairs(&fields()))
    } else if !s(b, "fileName").is_empty() {
        // A file body is never imported: a shared collection must not be able to point Send at a local file
        // (an SSH key) and a foreign host. The user can pick the file again in the request.
        Body::None
    } else if text.is_empty() {
        Body::None
    } else if mime.contains("json") || mime == "application/graphql" {
        Body::Json(text)
    } else {
        // Sent byte for byte; `Json` would strip `//` comments from plain text.
        Body::Xml(text)
    }
}

fn auth(a: &Value) -> Auth {
    let kind = s(a, "type");
    if kind.is_empty() {
        return Auth::Inherit;
    }
    if flag(a, "disabled") {
        return Auth::None;
    }
    match kind.as_str() {
        // shortcut: a custom bearer `prefix` is dropped, the header is always `Bearer`.
        "bearer" => Auth::Bearer(tpl(&s(a, "token"))),
        "basic" => Auth::Basic(Basic {
            username: tpl(&s(a, "username")),
            password: tpl(&s(a, "password")),
        }),
        "oauth2" => {
            let grant = match s(a, "grantType").as_str() {
                "client_credentials" => Grant::ClientCredentials,
                "password" => Grant::Password,
                "authorization_code" => Grant::AuthorizationCode,
                _ => return Auth::None,
            };
            Auth::OAuth2(OAuth2 {
                grant,
                auth_url: tpl(&s(a, "authorizationUrl")),
                token_url: tpl(&s(a, "accessTokenUrl")),
                client_id: tpl(&s(a, "clientId")),
                client_secret: tpl(&s(a, "clientSecret")),
                scope: tpl(&s(a, "scope")),
                username: tpl(&s(a, "username")),
                password: tpl(&s(a, "password")),
            })
        }
        // An API key is a header or a query parameter here, not an Auth kind; see `api_key`.
        _ => Auth::None,
    }
}

/// An `apikey` auth as a header, or as a query parameter when the flag is true.
fn api_key(a: &Value) -> Option<(KeyValue, bool)> {
    if s(a, "type") != "apikey" || flag(a, "disabled") {
        return None;
    }
    let kv = KeyValue::new(&tpl(&s(a, "key")), &tpl(&s(a, "value")));
    Some((kv, s(a, "addTo") == "queryParams"))
}

fn request(item: &Value) -> Request {
    let a = item.get("authentication").unwrap_or(&Value::Null);
    let (mut headers, mut query) = (pairs(list(item, "headers")), pairs(list(item, "parameters")));
    match api_key(a) {
        Some((kv, true)) => query.push(kv),
        Some((kv, false)) => headers.push(kv),
        None => {}
    }
    let mime = item.get("body").map(|b| s(b, "mimeType")).unwrap_or_default();
    if !mime.is_empty()
        && !mime.starts_with("multipart/form-data")
        && !headers
            .iter()
            .any(|h| h.enabled && h.key.eq_ignore_ascii_case("content-type"))
    {
        headers.push(KeyValue::new("Content-Type", &mime));
    }
    Request {
        name: s(item, "name"),
        method: s(item, "method").to_ascii_uppercase(),
        url: tpl(&s(item, "url")),
        query,
        headers,
        auth: if api_key(a).is_some() { Auth::None } else { auth(a) },
        body: item.get("body").map_or(Body::None, body),
        openapi_operation: None,
        openapi_path_parameters: vec![],
        openapi_path_values: vec![],
        openapi_server_required: false,
    }
}

fn folder(item: &Value, parent: Option<usize>) -> Folder {
    let a = item.get("authentication").unwrap_or(&Value::Null);
    let mut headers = pairs(list(item, "headers"));
    // shortcut: an API key in the query string has nowhere to go on a folder; only the header form is kept.
    if let Some((kv, false)) = api_key(a) {
        headers.push(kv);
    }
    Folder {
        name: s(item, "name"),
        parent,
        headers,
        auth: if api_key(a).is_some() { Auth::None } else { auth(a) },
        requests: vec![],
    }
}

fn is_folder(item: &Value) -> bool {
    item.get("children").is_some_and(Value::is_array)
}

/// An HTTP request: WebSocket, Socket.IO and gRPC items are not.
fn is_request(item: &Value) -> bool {
    item.get("method").is_some()
        && item.get("reflectionApi").is_none()
        && !s(item.get("meta").unwrap_or(&Value::Null), "id").starts_with("greq_")
}

/// 1 when `item` has a login of a kind this app lacks, which `auth` turns into "None".
fn dropped_login(item: &Value) -> usize {
    let a = item.get("authentication").unwrap_or(&Value::Null);
    usize::from(
        !matches!(s(a, "type").as_str(), "" | "none" | "apikey") && !flag(a, "disabled") && auth(a) == Auth::None,
    )
}

/// Folders and requests of one level, in Insomnia's order. Other items are skipped. Returns the logins dropped.
fn items(project: &mut Project, level: &[Value], parent: Option<usize>) -> usize {
    let mut dropped = 0;
    for item in sorted(level) {
        if is_folder(item) {
            project.folders.push(folder(item, parent));
            let index = project.folders.len() - 1;
            dropped += dropped_login(item) + items(project, list(item, "children"), Some(index));
        } else if is_request(item) {
            let requests = parent.map_or(&mut project.requests, |i| &mut project.folders[i].requests);
            requests.push(request(item));
            dropped += dropped_login(item);
        }
    }
    dropped
}

/// Object values merge key by key, anything else is replaced, as Insomnia resolves a sub-environment over its base.
fn merge(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                merge(b.entry(k).or_insert(Value::Null), v);
            }
        }
        (b, o) => *b = o.clone(),
    }
}

/// The environment's own data plus its enabled key/value rows (the "kv" editor mode).
fn env_data(env: &Value) -> Value {
    let mut data = env.get("data").cloned().unwrap_or(Value::Null);
    if !data.is_object() {
        data = Value::Object(Map::new());
    }
    for row in list(env, "kvPairData") {
        if row.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
            data[s(row, "name")] = row.get("value").cloned().unwrap_or(Value::Null);
        }
    }
    // Literal headers merge without case; template variable names must retain their spelling.
    if let Some(Value::Object(headers)) = data.get_mut("GLOBAL_HEADERS") {
        *headers = std::mem::take(headers)
            .into_iter()
            .map(|(key, value)| {
                let key = if key.contains("{{") {
                    tpl(&key)
                } else {
                    key.to_ascii_lowercase()
                };
                (key, value)
            })
            .collect();
    }
    data
}

/// Moves Insomnia's `GLOBAL_HEADERS` convention (headers a plugin sent on every request there) out of an
/// environment's values. Compare effective environments before promoting them to shared headers.
fn take_global_headers(values: &mut Value) -> Vec<KeyValue> {
    let Some(Value::Object(globals)) = values.as_object_mut().and_then(|o| o.remove("GLOBAL_HEADERS")) else {
        return vec![];
    };
    let headers: Vec<_> = globals
        .into_iter()
        .map(|(key, value)| KeyValue::new(&key, &tpl(&text(&value))))
        .collect();
    crate::resolve::merge_headers(&[&headers])
}

/// Every sub-environment becomes one holding base + its own values, so each is complete on its own. With no
/// sub-environments the base itself is the only one. `GLOBAL_HEADERS` is not kept in them: see
/// `take_global_headers`.
fn environments(project: &mut Project, root: &Value) -> Result<(), ImportError> {
    let Some(env) = root.get("environments").filter(|e| e.is_object()) else {
        return Ok(());
    };
    let base = env_data(env);
    let subs = sorted(list(env, "subEnvironments"));
    let mut all: Vec<Environment> = subs
        .iter()
        .map(|sub| {
            let own = env_data(sub);
            let mut values = base.clone();
            merge(&mut values, &own);
            Environment {
                name: s(sub, "name"),
                values,
                source: String::new(),
            }
        })
        .collect();
    if all.is_empty() && base.as_object().is_some_and(|o| !o.is_empty()) {
        let name = s(env, "name");
        all.push(Environment {
            name: if name.is_empty() { "Base".into() } else { name },
            values: base,
            source: String::new(),
        });
    }
    let mut shared = None;
    for environment in &mut all {
        let headers = take_global_headers(&mut environment.values);
        if shared.as_ref().is_some_and(|previous| previous != &headers) {
            return Err(ImportError::EnvironmentHeaders);
        }
        shared = Some(headers);
    }
    project.headers = crate::resolve::merge_headers(&[&shared.unwrap_or_default(), &project.headers]);
    project.environments = all;
    project.normalize_environments();
    project.active_env = project.environments.first().map(|e| e.name.clone()).unwrap_or_default();
    Ok(())
}

/// Standard base64, no validation beyond the alphabet; `None` on anything else or non-UTF-8 output.
fn b64_decode(s: &str) -> Option<String> {
    let (mut out, mut bits, mut n) = (vec![], 0u32, 0);
    for c in s.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        (bits, n) = (bits << 6 | u32::from(v), n + 6);
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
            bits &= (1 << n) - 1;
        }
    }
    String::from_utf8(out).ok()
}

/// One `{% response 'body', 'req_id', 'b64::<JSONPath>::46b', 'when-expired', max_age %}` as our
/// `$response('Request', '$.path', max_age)`. `None` (so the tag stays as written) for anything else: another
/// attribute, an XPath filter, a request that is not in the file.
fn response_tag(tag: &str, ids: &HashMap<String, String>) -> Option<String> {
    let a = crate::resolve::args(&format!("t({})", tag.trim().strip_prefix("response")?), "t")?;
    let (kind, id, filter, behavior) = (a.first()?, a.get(1)?, a.get(2)?, a.get(3)?);
    let name = ids.get(id).filter(|n| !n.contains(['\'', '\\']))?;
    let path = b64_decode(filter.strip_prefix("b64::")?.split("::").next()?)?;
    if kind != "body" || !path.starts_with('$') || path.contains(['\'', '\\']) {
        return None;
    }
    // Insomnia's max age is often `_.variable`; ours names the environment variable the same way, without `_.`.
    let expiry = match behavior.as_str() {
        "when-expired" => a.get(4).map(|e| e.strip_prefix("_.").unwrap_or(e)),
        "always" => Some("0"),
        _ => None,
    };
    Some(match expiry {
        Some(e) => format!("{{{{ $response('{name}', '{path}', '{e}') }}}}"),
        None => format!("{{{{ $response('{name}', '{path}') }}}}"),
    })
}

/// Insomnia orders these as title, label, default, storage key, mask, default-to-last.
fn prompt_tag(tag: &str) -> Option<String> {
    let inner = tag.trim().strip_prefix("prompt")?;
    if !inner.starts_with(char::is_whitespace) {
        return None;
    }
    let a = crate::resolve::arguments(inner)?;
    if !(1..=6).contains(&a.len())
        || a.iter()
            .take(3)
            .any(|(v, quoted)| !quoted || v.contains("{{") || v.contains("{%"))
        || a[0].0.trim().is_empty()
        || a.get(3).is_some_and(|(v, quoted)| !quoted || !v.is_empty())
        || a.get(4).is_some_and(|(v, quoted)| *quoted || v != "false")
        || a.get(5).is_some_and(|(v, quoted)| *quoted || v != "true")
    {
        return None;
    }
    let strings: Vec<_> = a
        .iter()
        .take(3)
        .map(|(v, _)| format!("'{}'", v.replace('\\', "\\\\").replace('\'', "\\'")))
        .collect();
    Some(format!("{{{{ $prompt({}) }}}}", strings.join(", ")))
}

/// Rewrites every `{% response ... %}` in the strings of the file.
fn convert_tags(v: &mut Value, ids: &HashMap<String, String>) {
    match v {
        Value::String(t) if t.contains("{%") => {
            let (mut out, mut rest) = (String::new(), t.as_str());
            while let Some(start) = rest.find("{%") {
                let Some(len) = rest[start + 2..].find("%}") else { break };
                let end = start + 2 + len + 2;
                out.push_str(&rest[..start]);
                let tag = &rest[start + 2..end - 2];
                match response_tag(tag, ids).or_else(|| prompt_tag(tag)) {
                    Some(c) => out.push_str(&c),
                    None => out.push_str(&rest[start..end]),
                }
                rest = &rest[end..];
            }
            out.push_str(rest);
            *t = out;
        }
        Value::Array(items) => items.iter_mut().for_each(|i| convert_tags(i, ids)),
        Value::Object(map) => map.values_mut().for_each(|i| convert_tags(i, ids)),
        _ => {}
    }
}

/// `meta.id` → name of every item that has both, so a tag's `req_...` can become a request name.
fn request_ids(v: &Value, out: &mut HashMap<String, String>) {
    if let (Some(id), Some(name)) = (
        v.pointer("/meta/id").and_then(Value::as_str),
        v.get("name").and_then(Value::as_str),
    ) {
        out.insert(id.into(), name.into());
    }
    match v {
        Value::Array(items) => items.iter().for_each(|i| request_ids(i, out)),
        Value::Object(map) => map.values().for_each(|i| request_ids(i, out)),
        _ => {}
    }
}

/// Tests that only care about the project.
#[cfg(test)]
pub(crate) fn import(text: &str) -> Result<Project, ImportError> {
    import_counting(text).map(|(project, _)| project)
}

/// Insomnia v5 exports are one project per file. The project gets a fresh id; with it comes the number of logins that
/// became "None" because this app has no such kind.
pub fn import_counting(text: &str) -> Result<(Project, usize), ImportError> {
    let mut root: Value = serde_yaml_ng::from_str(text).map_err(|e| ImportError::Invalid(e.to_string()))?;
    let mut ids = HashMap::new();
    request_ids(&root, &mut ids);
    convert_tags(&mut root, &ids);
    let kind = s(&root, "type");
    if !(kind.starts_with("collection.insomnia.rest/5") || kind.starts_with("spec.insomnia.rest/5")) {
        return Err(ImportError::NotAProject);
    }
    let name = s(&root, "name");
    let mut project = Project::new(if name.is_empty() { "Insomnia" } else { &name });
    let dropped = items(&mut project, list(&root, "collection"), None);
    environments(&mut project, &root)?;
    Ok((project, dropped))
}

#[cfg(test)]
mod tests {
    #[test]
    fn logins_without_a_kind_here_are_counted() {
        let login = |a: serde_json::Value| serde_json::json!({"name": "r", "method": "GET", "authentication": a});
        let file = serde_json::json!({"type": "collection.insomnia.rest/5.0", "collection": [
            login(serde_json::json!({"type": "digest"})),
            login(serde_json::json!({"type": "oauth2", "grantType": "implicit"})),
            {"name": "f", "authentication": {"type": "iam"}, "children": [
                login(serde_json::json!({"type": "ntlm", "disabled": true})),
                login(serde_json::json!({"type": "bearer", "token": "t"})),
                login(serde_json::json!({"type": "apikey"})),
                login(serde_json::json!({"type": "none"})),
                login(serde_json::json!({})),
                // A WebSocket item is not imported, so its login is not counted.
                {"name": "ws", "authentication": {"type": "digest"}},
            ]},
        ]});
        assert_eq!(super::import_counting(&file.to_string()).unwrap().1, 3);
    }

    #[test]
    fn global_header_templates_keep_variable_case_and_convert_insomnia_names() {
        use super::*;
        let file = serde_json::json!({"type":"collection.insomnia.rest/5.0",
            "collection":[{"name":"Get","method":"GET","url":"http://unused"}],
            "environments":{"data":{"HeaderName":"X-One","headerName":"X-Two",
                "GLOBAL_HEADERS":{"{{ _.HeaderName }}":"base","{{ _.headerName }}":"second","Accept":"base"}},
                "subEnvironments":[{"name":"Dev","data":{"GLOBAL_HEADERS":{
                    "{{ _.HeaderName }}":"child","accept":"child"}}}]}});
        let project = import(&file.to_string()).unwrap();
        let prepared = crate::http::prepare(&project, &[], &project.requests[0]).unwrap();
        assert!(prepared.missing.is_empty(), "{:?}", prepared.missing);
        for (name, value) in [("X-One", "child"), ("X-Two", "second"), ("accept", "child")] {
            assert!(
                prepared.headers.contains(&(name.into(), value.into())),
                "{:?}",
                prepared.headers
            );
        }
        assert_eq!(
            prepared
                .headers
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case("accept"))
                .count(),
            1
        );
    }

    #[test]
    fn environment_names_are_repaired_before_selecting_the_first_imported_one() {
        let file = r#"{"type":"collection.insomnia.rest/5.0","environments":{"subEnvironments":[{"name":"","data":{"host":"first"}},{"name":"Shared","data":{"host":"second"}},{"name":"Shared","data":{"host":"third"}}]}}"#;
        let p = super::import(file).unwrap();
        assert_eq!(
            p.environments.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["1", "Shared", "Shared 2"]
        );
        assert_eq!(p.active_env, "1");
        assert_eq!(p.active_values()["host"], "first");
    }

    #[test]
    fn imported_media_types_survive_preparation() {
        use super::*;
        for mime in ["text/plain", "application/merge-patch+json", "application/graphql"] {
            let file = serde_json::json!({
                "type": "collection.insomnia.rest/5.0",
                "collection": [{"name": "Post", "method": "POST", "url": "http://unused",
                    "body": {"mimeType": mime, "text": "hello"}}]
            });
            let project = import(&file.to_string()).unwrap();
            let prepared = crate::http::prepare(&project, &[], &project.requests[0]).unwrap();
            assert_eq!(
                prepared
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                    .unwrap()
                    .1,
                mime
            );
            assert_eq!(prepared.payload, crate::http::Payload::Bytes(b"hello".to_vec()));
            let mut explicit = file.clone();
            explicit["collection"][0]["headers"] =
                serde_json::json!([{"name": "content-type", "value": "custom/type"}]);
            let project = import(&explicit.to_string()).unwrap();
            let prepared = crate::http::prepare(&project, &[], &project.requests[0]).unwrap();
            assert_eq!(
                prepared
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                    .unwrap()
                    .1,
                "custom/type"
            );
        }
    }

    #[test]
    fn conflicting_environment_headers_are_rejected_but_shared_templates_work() {
        use super::*;
        let mut file = serde_json::json!({"type": "collection.insomnia.rest/5.0",
            "environments": {"data": {"GLOBAL_HEADERS": {"Authorization": "Bearer {{token}}"}},
                "subEnvironments": [{"name": "Dev", "data": {"token": "dev"}},
                    {"name": "Prod", "data": {"token": "prod"}}]},
            "collection": [{"name": "Get", "method": "GET", "url": "http://unused"}]});
        let mut project = import(&file.to_string()).unwrap();
        for (name, token) in [("Dev", "Bearer dev"), ("Prod", "Bearer prod")] {
            project.active_env = name.into();
            let prepared = crate::http::prepare(&project, &[], &project.requests[0]).unwrap();
            assert_eq!(
                prepared
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                    .unwrap()
                    .1,
                token
            );
        }
        file["environments"]["subEnvironments"][0]["data"]["GLOBAL_HEADERS"] =
            serde_json::json!({"Authorization": "Bearer dev"});
        assert_eq!(import(&file.to_string()), Err(ImportError::EnvironmentHeaders));
        file["environments"]["data"]["GLOBAL_HEADERS"] = serde_json::json!({"authorization": "Bearer prod"});
        file["environments"]["subEnvironments"][0]["data"]["GLOBAL_HEADERS"] =
            serde_json::json!({"Authorization": "Bearer dev"});
        assert_eq!(import(&file.to_string()), Err(ImportError::EnvironmentHeaders));
        file["environments"]["subEnvironments"][0]["data"]["GLOBAL_HEADERS"] =
            serde_json::json!({"X-Only-Dev": "value"});
        assert_eq!(import(&file.to_string()), Err(ImportError::EnvironmentHeaders));
    }

    #[test]
    fn literal_prompts_convert_and_unsupported_options_stay_unchanged() {
        use super::*;
        use crate::resolve::Prompt;
        for tag in [
            "prompt 'Title'",
            "prompt 'Title', 'Description', 'Default'",
            "prompt 'Title', 'Description', 'Default', '', false, true",
            r#"prompt '猫, café', 'Say \'yes\'', 'C:\\tmp'"#,
        ] {
            let converted = prompt_tag(tag).unwrap();
            assert!(Prompt::parse(converted.trim_start_matches("{{").trim_end_matches("}}").trim()).is_some());
        }
        for tag in [
            "prompt 'Title', 'Label', 'Default', 'remember'",
            "prompt 'Title', '', '', '', true",
            "prompt 'Title', '', '', '', false, false",
            "prompt _.title",
            "prompt ''",
            "prompt 'Title', _.label",
            "prompt 'Title' + 'Other'",
            "prompt 'Title', '', '{{dynamic}}'",
            "prompt 'unclosed",
            "prompt 'Title', '', '', '', false, true, 1",
            "prompt 'Title', '', '', '', f alse",
        ] {
            let source = format!("{{% {tag} %}}");
            let mut value = Value::String(source.clone());
            convert_tags(&mut value, &HashMap::new());
            assert_eq!(value, Value::String(source), "{tag}");
        }
    }
    use serde_json::json;

    use super::*;

    #[test]
    fn a_file_body_is_not_imported() {
        let b = json!({ "mimeType": "application/octet-stream", "fileName": "/home/u/.ssh/id_rsa" });
        assert_eq!(body(&b), Body::None);
    }

    const SAMPLE: &str = r#"
type: collection.insomnia.rest/5.0
schema_version: "5.1"
name: Shop
collection:
  - name: Root
    meta: { sortKey: 2 }
    headers:
      - { name: X-Team, value: "{{ _.team }}" }
    authentication: { type: bearer, token: "{{ _.token }}" }
    children:
      - name: Inner
        meta: { sortKey: 1 }
        children:
          - url: "{{ _.base }}/deep"
            name: Deep
            method: post
            meta: { id: req_1, sortKey: 1 }
            authentication: { type: none }
            body:
              mimeType: multipart/form-data
              params:
                - { name: a, value: "1" }
                - { name: f, type: file, fileName: /tmp/x }
                - { name: off, value: z, disabled: true }
      - url: "{{_.base}}/health"
        name: Health
        method: GET
        meta: { id: req_2, sortKey: 5 }
        parameters:
          - { name: q, value: "{% prompt 'a', 'b' %}" }
        authentication: { type: basic, username: u, password: p }
        body: { mimeType: application/json, text: '{"a": "{{ _.base }}"}' }
  - name: Socket
    url: ws://x
    meta: { id: ws-req_1 }
  - name: First
    url: http://x
    method: GET
    meta: { id: req_3, sortKey: 0 }
    authentication: { type: apikey, key: X-Key, value: k, addTo: queryParams }
environments:
  name: Base Environment
  data: { team: core, base: "http://base", GLOBAL_HEADERS: { Accept: "*/*", X-Y: "1" } }
  subEnvironments:
    - { name: Prod, meta: { sortKey: 2 }, data: { base: "http://prod" } }
    - { name: Dev, meta: { sortKey: 1 }, data: { base: "http://dev" } }
"#;

    #[test]
    fn folders_nest_and_requests_land_in_their_folder() {
        let p = import(SAMPLE).unwrap();
        assert_eq!(p.name, "Shop");
        let names: Vec<_> = p.folders.iter().map(|f| (f.name.as_str(), f.parent)).collect();
        assert_eq!(names, [("Root", None), ("Inner", Some(0))]);
        assert_eq!(p.folders[1].requests[0].name, "Deep");
        assert_eq!(p.folders[0].requests[0].name, "Health");
        let root: Vec<_> = p.requests.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(root, ["First"], "the WebSocket item is skipped");
    }

    #[test]
    fn templates_auth_and_bodies_map() {
        let p = import(SAMPLE).unwrap();
        let (root, deep, health) = (&p.folders[0], &p.folders[1].requests[0], &p.folders[0].requests[0]);
        assert_eq!(root.headers[0].value, "{{team}}");
        assert_eq!(root.auth, Auth::Bearer("{{token}}".into()));
        assert_eq!((deep.url.as_str(), deep.method.as_str()), ("{{base}}/deep", "POST"));
        assert_eq!(deep.auth, Auth::None);
        let Body::FormData(fields) = &deep.body else {
            panic!("{:?}", deep.body)
        };
        assert_eq!(fields.len(), 2, "the file field is dropped");
        assert!(!fields[1].enabled, "a disabled row stays, switched off");
        assert_eq!(health.url, "{{base}}/health");
        assert_eq!(
            health.query[0].value, "{{ $prompt('a', 'b') }}",
            "literal prompt tags are converted"
        );
        assert!(matches!(&health.auth, Auth::Basic(b) if b.username == "u" && b.password == "p"));
        assert_eq!(health.body, Body::Json(r#"{"a": "{{base}}"}"#.into()));
        let first = &p.requests[0];
        assert_eq!((first.query[0].key.as_str(), first.auth.clone()), ("X-Key", Auth::None));
    }

    #[test]
    fn response_tags_become_response_functions() {
        let tag = |filter: &str, rest: &str| format!("{{% response 'body', 'req_1', '{filter}', {rest} %}}");
        let file = |value: &str| {
            format!(
                "type: collection.insomnia.rest/5.0\nname: P\ncollection:\n  - name: Token request\n    meta: {{id: req_1}}\n    method: POST\n  - name: Use\n    meta: {{id: req_2}}\n    method: GET\n    authentication: {{type: bearer, token: \"{value}\"}}\n"
            )
        };
        let token = |v: &str| match import(&file(v)).unwrap().requests[1].auth.clone() {
            Auth::Bearer(t) => t,
            a => panic!("{a:?}"),
        };
        let f = "b64::JC5hY2Nlc3NfdG9rZW4=::46b"; // $.access_token
        assert_eq!(
            token(&tag(f, "'when-expired', _.token_expires")),
            "{{ $response('Token request', '$.access_token', 'token_expires') }}"
        );
        assert_eq!(
            token(&format!("Bearer {}", tag(f, "'when-expired', 60"))),
            "Bearer {{ $response('Token request', '$.access_token', '60') }}"
        );
        assert_eq!(
            token(&tag(f, "'never', 0")),
            "{{ $response('Token request', '$.access_token') }}"
        );
        assert_eq!(
            token(&tag(f, "'always', 0")),
            "{{ $response('Token request', '$.access_token', '0') }}"
        );
        // XPath ('/a' in base64), an unknown request and other tags stay as written.
        let xpath = tag("b64::L2E=::46b", "'never', 0");
        assert_eq!(token(&xpath), xpath);
        let unknown = tag(f, "'never', 0").replace("req_1", "req_9");
        assert_eq!(token(&unknown), unknown);
    }

    #[test]
    fn a_request_name_ending_in_a_backslash_leaves_the_tag_as_written() {
        let tag = "{% response 'body', 'req_1', 'b64::JC5h::46b', 'never', 0 %}";
        let file = format!(
            "type: collection.insomnia.rest/5.0\nname: P\ncollection:\n  - name: 'Old\\'\n    meta: {{id: req_1}}\n    method: POST\n  - name: Use\n    meta: {{id: req_2}}\n    method: GET\n    authentication: {{type: bearer, token: \"{tag}\"}}\n"
        );
        assert_eq!(import(&file).unwrap().requests[1].auth, Auth::Bearer(tag.into()));
    }

    #[test]
    fn base64_decodes_with_and_without_padding() {
        assert_eq!(b64_decode("JC5hY2Nlc3NfdG9rZW4=").as_deref(), Some("$.access_token"));
        assert_eq!(b64_decode("YQ==").as_deref(), Some("a"));
        assert_eq!(b64_decode("YWI").as_deref(), Some("ab"));
        assert_eq!(b64_decode("a$"), None);
    }

    #[test]
    fn sub_environments_hold_base_plus_their_own_values() {
        let p = import(SAMPLE).unwrap();
        let names: Vec<_> = p.environments.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Dev", "Prod"], "in Insomnia's order");
        assert_eq!(p.active_env, "Dev");
        let dev = &p.environments[0].values;
        assert_eq!(
            (dev["base"].as_str(), dev["team"].as_str()),
            (Some("http://dev"), Some("core"))
        );
        assert!(
            dev.get("GLOBAL_HEADERS").is_none(),
            "global headers are not kept as variables"
        );
        // They become project headers with their literal values.
        let headers: Vec<_> = p.headers.iter().map(|h| (h.key.as_str(), h.value.as_str())).collect();
        assert_eq!(headers, [("accept", "*/*"), ("x-y", "1")]);
    }

    #[test]
    fn other_files_are_refused() {
        assert_eq!(
            import("type: environment.insomnia.rest/5.0"),
            Err(ImportError::NotAProject)
        );
        assert_eq!(import("[1, 2]"), Err(ImportError::NotAProject));
        assert_eq!(import("just text"), Err(ImportError::NotAProject));
        assert!(matches!(import("a: [unclosed"), Err(ImportError::Invalid(_))));
        let minimal = import("type: spec.insomnia.rest/5.0\nname: x").unwrap();
        assert!(minimal.requests.is_empty() && minimal.environments.is_empty());
    }
}

#[cfg(test)]
mod real_export {
    use super::*;

    #[test]
    fn folded_multiline_tag_in_a_folder() {
        let y = r#"
type: collection.insomnia.rest/5.0
name: P
collection:
  - name: Auth
    meta: { id: fld_1, sortKey: 1 }
    children:
      - url: https://admin.rac{{ _.totvs_environment
          }}.totvs.app/totvs.rac/connect/token
        name: Token de acesso
        method: POST
        meta:
          id: req_65ddc6742e9d4c33930acf2c6a6dfc20
          sortKey: -1678872614560.75
  - name: Use
    method: GET
    url: http://x
    meta: { id: req_2 }
    authentication:
      type: bearer
      token: "{% response 'body', 'req_65ddc6742e9d4c33930acf2c6a6dfc20',
        'b64::JC5hY2Nlc3NfdG9rZW4=::46b', 'when-expired',
        _.token_expires %}"
      prefix: ""
"#;
        let p = import(y).unwrap();
        assert_eq!(
            p.requests[0].auth,
            Auth::Bearer("{{ $response('Token de acesso', '$.access_token', 'token_expires') }}".into())
        );
    }
}
